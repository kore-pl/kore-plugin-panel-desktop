//! 本机偏好（主题）持久化。
//!
//! ADR-0081 Q3 允许面板偏好存插件 config 或本地；桌面 GUI 在未接插件 config 前
//! 用本地 0600 JSON 兜底：`$XDG_CONFIG_HOME/kore/panel-desktop/preferences.json`。
//! 只存 UI 偏好，不存任何凭据。

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 配置目录内的相对路径。
const PREFS_RELATIVE: &str = "kore/panel-desktop/preferences.json";

/// 磁盘上的偏好文件。
#[derive(Debug, Default, Serialize, Deserialize)]
struct PrefsFile {
    /// 深色主题；缺省时跟随系统默认（深色）。
    theme: Option<String>,
}

/// 偏好存储（路径可注入，便于测试）。
#[derive(Debug, Clone)]
pub struct PrefsStore {
    path: PathBuf,
}

impl PrefsStore {
    /// 按 XDG 规则定位默认偏好文件。
    pub fn from_env() -> Self {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
            .unwrap_or_else(|| PathBuf::from(".config"));
        Self {
            path: base.join(PREFS_RELATIVE),
        }
    }

    /// 指定路径（测试用）。
    #[cfg(test)]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 偏好文件路径（测试用）。
    #[cfg(test)]
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// 读取主题：`Some(true)` 深色 / `Some(false)` 浅色 / `None` 未保存或损坏。
    /// 偏好损坏不影响启动，按未保存处理。
    pub fn load_theme(&self) -> Option<bool> {
        let raw = fs::read_to_string(&self.path).ok()?;
        let file: PrefsFile = serde_json::from_str(&raw).ok()?;
        match file.theme.as_deref() {
            Some("dark") => Some(true),
            Some("light") => Some(false),
            _ => None,
        }
    }

    /// 保存主题（0600，原子写）。
    pub fn save_theme(&self, dark: bool) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let payload = PrefsFile {
            theme: Some(if dark { "dark" } else { "light" }.to_string()),
        };
        let raw = serde_json::to_vec_pretty(&payload).map_err(|error| error.to_string())?;
        let temp = self.path.with_extension(format!("json.tmp.{}", std::process::id()));
        {
            let mut options = fs::OpenOptions::new();
            options.create(true).truncate(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temp).map_err(|error| error.to_string())?;
            file.write_all(&raw).map_err(|error| error.to_string())?;
            file.sync_all().map_err(|error| error.to_string())?;
        }
        fs::rename(&temp, &self.path).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(tag: &str) -> PrefsStore {
        let dir = std::env::temp_dir().join(format!(
            "kore-panel-prefs-{}-{}-{tag}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        PrefsStore::new(dir.join("preferences.json"))
    }

    #[test]
    fn theme_roundtrip_and_missing_file() {
        let store = temp_store("roundtrip");
        assert_eq!(store.load_theme(), None);
        store.save_theme(true).unwrap();
        assert_eq!(store.load_theme(), Some(true));
        store.save_theme(false).unwrap();
        assert_eq!(store.load_theme(), Some(false));
        let _ = fs::remove_dir_all(store.path().parent().unwrap());
    }

    #[test]
    fn corrupt_file_is_ignored() {
        let store = temp_store("corrupt");
        fs::create_dir_all(store.path().parent().unwrap()).unwrap();
        fs::write(store.path(), b"{not json").unwrap();
        assert_eq!(store.load_theme(), None);
        let _ = fs::remove_dir_all(store.path().parent().unwrap());
    }
}
