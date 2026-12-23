//! 会话 cookie 的本地持久化。
//!
//! 只保存 `kore_session` / `kore_csrf` 两个 cookie（外加 origin 与账号名），
//! 不保存口令、OTP 或任何 API token。位置：
//! `$XDG_CONFIG_HOME/kore/panel-desktop/session.json`（缺省 `~/.config/...`），
//! 文件权限固定 0600，读取时校验权限，过宽即拒绝。
//!
//! 钥匙串（OS keychain）是 ADR-0081 Q4 的首选存储；本卡未接钥匙串依赖，
//! 使用 ADR 允许的 0600 文件兜底，并在 UI / 报告里明确说明。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 配置目录内的相对路径。
const SESSION_RELATIVE: &str = "kore/panel-desktop/session.json";
/// 会话文件格式版本。
const SESSION_FORMAT_VERSION: u32 = 1;
/// 会话文件权限：仅属主可读写。
const SESSION_MODE: u32 = 0o600;

/// 一个已保存的会话：按服务器 origin 分区，不跨服务器复用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSession {
    /// 服务器 origin（如 `http://127.0.0.1:8787`）。
    pub origin: String,
    /// `kore_session` cookie 值（HttpOnly 会话凭据）。
    pub session: String,
    /// `kore_csrf` cookie 值（双提交头 `X-Kore-CSRF` 的值）。
    pub csrf: String,
    /// 登录账号（只用于 UI 显示，不是凭据）。
    pub username: String,
    /// 保存时刻（Unix 秒）。
    pub saved_at: u64,
}

/// 磁盘上的会话文件。
#[derive(Debug, Serialize, Deserialize)]
struct SessionFile {
    version: u32,
    session: Option<StoredSession>,
}

/// 会话存储错误；每条都带可操作提示。
#[derive(Debug)]
pub enum SessionError {
    /// 文件系统错误。
    Io(String),
    /// 文件权限过宽（含实际 mode 与路径）。
    Permissions { path: PathBuf, mode: u32 },
    /// 内容损坏 / 字段缺失。
    Corrupt(String),
}

impl SessionError {
    /// 面向用户的完整文案。
    pub fn user_message(&self) -> String {
        match self {
            SessionError::Io(message) => format!("读取本机会话失败：{message}"),
            SessionError::Permissions { path, mode } => format!(
                "会话文件权限过宽（{:o}）：已拒绝读取 {}。请执行 chmod 600 {} 后重试。",
                mode,
                path.display(),
                path.display()
            ),
            SessionError::Corrupt(message) => {
                format!("会话文件内容损坏：{message}。删除后重新登录即可。")
            }
        }
    }
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.user_message())
    }
}

impl std::error::Error for SessionError {}

impl From<std::io::Error> for SessionError {
    fn from(error: std::io::Error) -> Self {
        SessionError::Io(error.to_string())
    }
}

/// 0600 会话文件存储。
#[derive(Debug, Clone)]
pub struct SessionStore {
    path: PathBuf,
}

impl SessionStore {
    /// 按 XDG 规则定位默认会话文件。
    pub fn from_env() -> Self {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
            .unwrap_or_else(|| PathBuf::from(".config"));
        Self::new(base.join(SESSION_RELATIVE))
    }

    /// 指定路径（测试 / 隔离实例使用）。
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 会话文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 读取已保存会话；文件不存在返回 `Ok(None)`。
    pub fn load(&self) -> Result<Option<StoredSession>, SessionError> {
        let metadata = match fs::symlink_metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(SessionError::Corrupt(format!(
                "{} 不是普通文件（拒绝符号链接 / 目录）",
                self.path.display()
            )));
        }
        let mode = file_mode(&metadata);
        // 只允许属主访问；组 / 其他人有任何权限位都拒绝。
        if mode & 0o077 != 0 {
            return Err(SessionError::Permissions {
                path: self.path.clone(),
                mode,
            });
        }
        let raw = fs::read_to_string(&self.path)?;
        let file: SessionFile = serde_json::from_str(&raw)
            .map_err(|error| SessionError::Corrupt(error.to_string()))?;
        if file.version != SESSION_FORMAT_VERSION {
            return Err(SessionError::Corrupt(format!(
                "不支持的会话文件版本 {}（期望 {}）",
                file.version, SESSION_FORMAT_VERSION
            )));
        }
        match file.session {
            Some(session) if !session.origin.is_empty() && !session.session.is_empty() => {
                Ok(Some(session))
            }
            Some(_) => Err(SessionError::Corrupt(
                "会话条目缺少 origin 或 session 字段".to_string(),
            )),
            None => Ok(None),
        }
    }

    /// 原子写入会话（0600）。父目录不存在时以 0700 创建。
    pub fn save(&self, session: &StoredSession) -> Result<(), SessionError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
            // 会话目录只允许属主访问；已存在且过宽时收紧。
            set_mode(parent, 0o700)?;
        }
        let payload = SessionFile {
            version: SESSION_FORMAT_VERSION,
            session: Some(session.clone()),
        };
        let raw = serde_json::to_vec_pretty(&payload)
            .map_err(|error| SessionError::Corrupt(error.to_string()))?;
        let temp = self.path.with_extension(format!("json.tmp.{}", std::process::id()));
        {
            let mut file = open_private(&temp)?;
            file.write_all(&raw)?;
            file.sync_all()?;
        }
        fs::rename(&temp, &self.path)?;
        // 回读校验：确保最终文件确实是 0600。
        let mode = file_mode(&fs::symlink_metadata(&self.path)?);
        if mode & 0o077 != 0 {
            return Err(SessionError::Permissions {
                path: self.path.clone(),
                mode,
            });
        }
        Ok(())
    }

    /// 删除会话文件（登出 / 会话过期）；不存在视为成功。
    pub fn clear(&self) -> Result<(), SessionError> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

/// 设置路径权限（仅 Unix 有意义；其它平台是无操作）。
#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), SessionError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), SessionError> {
    Ok(())
}

#[cfg(unix)]
fn open_private(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(SESSION_MODE)
        .open(path)
}

#[cfg(not(unix))]
fn open_private(path: &Path) -> std::io::Result<std::fs::File> {
    OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)
}

/// 文件权限位；非 Unix 平台返回 0600（不做权限门禁）。
#[cfg(unix)]
fn file_mode(metadata: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn file_mode(_metadata: &fs::Metadata) -> u32 {
    SESSION_MODE
}

#[cfg(all(unix, test))]
fn permissions(mode: u32) -> std::fs::Permissions {
    use std::os::unix::fs::PermissionsExt;
    std::fs::Permissions::from_mode(mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(tag: &str) -> SessionStore {
        let dir = std::env::temp_dir().join(format!(
            "kore-panel-session-test-{}-{}-{}",
            std::process::id(),
            tag,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        SessionStore::new(dir.join("session.json"))
    }

    fn sample(origin: &str) -> StoredSession {
        StoredSession {
            origin: origin.to_string(),
            session: "session-token".to_string(),
            csrf: "csrf-token".to_string(),
            username: "admin".to_string(),
            saved_at: 1,
        }
    }

    #[test]
    fn save_load_clear_roundtrip_and_mode() {
        let store = temp_store("roundtrip");
        assert_eq!(store.load().unwrap(), None);
        store.save(&sample("http://127.0.0.1:8787")).unwrap();
        assert_eq!(
            store.load().unwrap(),
            Some(sample("http://127.0.0.1:8787"))
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(store.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        store.clear().unwrap();
        assert_eq!(store.load().unwrap(), None);
        store.clear().unwrap();
        let _ = fs::remove_dir_all(store.path().parent().unwrap());
    }

    #[test]
    fn overly_permissive_file_is_rejected() {
        let store = temp_store("perm");
        store.save(&sample("http://127.0.0.1:8787")).unwrap();
        #[cfg(unix)]
        {
            fs::set_permissions(store.path(), permissions(0o644)).unwrap();
            match store.load() {
                Err(SessionError::Permissions { mode, .. }) => assert_eq!(mode, 0o644),
                other => panic!("expected permissions error, got {other:?}"),
            }
        }
        let _ = fs::remove_dir_all(store.path().parent().unwrap());
    }

    #[test]
    fn corrupt_file_is_reported() {
        let store = temp_store("corrupt");
        fs::create_dir_all(store.path().parent().unwrap()).unwrap();
        fs::write(store.path(), b"{not json").unwrap();
        #[cfg(unix)]
        fs::set_permissions(store.path(), permissions(0o600)).unwrap();
        assert!(matches!(store.load(), Err(SessionError::Corrupt(_))));
        let _ = fs::remove_dir_all(store.path().parent().unwrap());
    }
}
