//! 认证与会话业务：登录挑战（验证码 / 两步验证 / 限速）、登出、面板契约校验
//! 与概览数据拉取。
//!
//! 流程与 `kore` Web 主壳一致（ADR-0081 Q4）：复用 `POST /api/v1/auth/login`，
//! 不引入桌面专用身份。L3 面板插件不参与认证，也永远看不到用户口令。

use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::{ApiClient, ApiError};
use crate::session::{SessionError, SessionStore, StoredSession};

/// 本客户端实现的 UI 契约版本（与 `kore/spec/panel-ui/v1` 对齐）。
pub const UI_CONTRACT: &str = "panel.ui.v1";

const LOGIN_PATH: &str = "/api/v1/auth/login";
const LOGOUT_PATH: &str = "/api/v1/auth/logout";
const CAPTCHA_PATH: &str = "/api/v1/auth/captcha";
const MANIFEST_PATH: &str = "/api/v1/invoke/panel-desktop/panel-desktop.manifest";
const SYSTEM_INFO_PATH: &str = "/api/v1/system/info";
const PLUGINS_PATH: &str = "/api/v1/plugins";
const ALERTS_PATH: &str = "/api/v1/alerts?limit=100";
const METRICS_PATH: &str = "/api/v1/system/metrics";

/// 图形验证码挑战（`GET /api/v1/auth/captcha`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptchaChallenge {
    /// 一次性 challenge id，登录时原样回传。
    pub id: String,
    /// `data:image/png;base64,...` 图形验证码。
    pub image: String,
    /// 文本加法替代题面。
    pub question: String,
    /// 剩余有效秒数。
    pub expires_in: u64,
}

/// `captchaBody` 的 JSON 投影。
#[derive(Debug, Deserialize, Default)]
struct CaptchaBody {
    #[serde(default)]
    captcha_id: String,
    #[serde(default)]
    image: String,
    #[serde(default)]
    text_question: String,
    #[serde(default)]
    expires_in: u64,
}

/// 一次登录尝试的结果；429 / 428 / 401 / 2FA 都是可区分状态，不折叠成一句话。
#[derive(Debug, Clone)]
pub enum LoginOutcome {
    /// 登录成功，会话 cookie 已写入客户端（并按配置持久化）。
    Success { username: String },
    /// 需要图形验证码（428，或首次口令错误后的 401）。
    CaptchaRequired {
        message: String,
        captcha: CaptchaChallenge,
    },
    /// 验证码错误 / 过期：已刷新一张新图。
    CaptchaInvalid {
        message: String,
        captcha: CaptchaChallenge,
    },
    /// 需要两步验证码（口令已正确）。
    OtpRequired { message: String },
    /// 两步验证码错误。
    OtpInvalid { message: String },
    /// 被限速：携带 `Retry-After` 秒数，客户端只倒计时、绝不自动重试。
    RateLimited { message: String, retry_after: u64 },
    /// 账号或口令错误。
    Credentials { message: String },
    /// 其它失败（网络 / 服务器错误 / 未预期状态）。
    Failed { message: String },
}

impl LoginOutcome {
    /// 稳定的结果类别名，供日志与 VM 证据行使用（不含敏感信息）。
    pub fn kind(&self) -> &'static str {
        match self {
            LoginOutcome::Success { .. } => "success",
            LoginOutcome::CaptchaRequired { .. } => "captcha-required",
            LoginOutcome::CaptchaInvalid { .. } => "captcha-invalid",
            LoginOutcome::OtpRequired { .. } => "otp-required",
            LoginOutcome::OtpInvalid { .. } => "otp-invalid",
            LoginOutcome::RateLimited { .. } => "rate-limited",
            LoginOutcome::Credentials { .. } => "credentials",
            LoginOutcome::Failed { .. } => "failed",
        }
    }

    /// 面向用户的消息（成功时为空）。
    pub fn message(&self) -> &str {
        match self {
            LoginOutcome::Success { .. } => "",
            LoginOutcome::CaptchaRequired { message, .. }
            | LoginOutcome::CaptchaInvalid { message, .. }
            | LoginOutcome::OtpRequired { message }
            | LoginOutcome::OtpInvalid { message }
            | LoginOutcome::RateLimited { message, .. }
            | LoginOutcome::Credentials { message }
            | LoginOutcome::Failed { message } => message,
        }
    }

    /// 附带的新验证码（如有）。
    pub fn captcha(&self) -> Option<&CaptchaChallenge> {
        match self {
            LoginOutcome::CaptchaRequired { captcha, .. }
            | LoginOutcome::CaptchaInvalid { captcha, .. } => Some(captcha),
            _ => None,
        }
    }

    /// 是否登录成功。
    pub fn is_success(&self) -> bool {
        matches!(self, LoginOutcome::Success { .. })
    }
}

/// 面板插件 `manifest` 方法的关键字段。
#[derive(Debug, Clone, Default)]
pub struct ManifestInfo {
    pub ui_contract: String,
    pub api_contract: String,
    pub min_client_version: String,
    pub pages: usize,
    pub unsupported: usize,
}

/// 概览页需要的全部真实数据（一次拉取，UI 只读）。
#[derive(Debug, Clone, Default)]
pub struct Overview {
    pub kore_version: String,
    pub os: String,
    pub arch: String,
    pub kernel: String,
    pub plugin_count: usize,
    pub enabled_plugins: usize,
    pub resident_plugins: usize,
    pub alert_count: usize,
    pub alert_unread: usize,
    pub cpu_pct: f64,
    pub rss_kib: u64,
    pub disk_used_kib: u64,
    pub disk_total_kib: u64,
    pub load1: f64,
    pub uptime_sec: u64,
    /// 部分端点不可用时的可读说明（概览仍展示已拿到的数据）。
    pub warnings: Vec<String>,
}

/// 认证 + 会话 + 概览的业务封装。持有 HTTP 客户端（含 cookie jar）。
pub struct AuthService {
    client: ApiClient,
    store: Option<SessionStore>,
    captcha_id: Option<String>,
}

impl AuthService {
    /// 新建服务；`store` 为 None 时只在内存保存会话（渲染取证 / 测试）。
    pub fn new(server: &str, store: Option<SessionStore>) -> Result<Self, ApiError> {
        Ok(Self {
            client: ApiClient::new(server)?,
            store,
            captcha_id: None,
        })
    }

    /// 用已保存的会话恢复客户端（不重新登录）。
    pub fn from_saved(
        saved: &StoredSession,
        store: Option<SessionStore>,
    ) -> Result<Self, ApiError> {
        let mut client = ApiClient::new(&saved.origin)?;
        client.set_session(&saved.session, &saved.csrf);
        Ok(Self {
            client,
            store,
            captcha_id: None,
        })
    }

    /// 当前 base URL。
    pub fn server(&self) -> &str {
        self.client.base_url()
    }

    /// 供同 crate 的页面模块复用 HTTP 客户端（cookie jar / CSRF 全在客户端内）。
    pub(crate) fn http(&mut self) -> &mut ApiClient {
        &mut self.client
    }

    /// 克隆一个独立客户端（相同 origin 与 cookie 快照），供页面读取在独立线程执行。
    /// 不复制会话存储与验证码挑战：分叉只用于只读请求。
    pub(crate) fn fork(&self) -> Self {
        Self {
            client: self.client.fork(),
            store: None,
            captcha_id: None,
        }
    }

    /// 读入当前会话是否仍有效（`GET /api/v1/system/info`）。
    pub fn probe_session(&mut self) -> Result<Value, ApiError> {
        self.client.get(SYSTEM_INFO_PATH)
    }

    /// 登录一次。验证码 id 由上一次 `refresh_captcha` 保存在服务内。
    pub fn login(
        &mut self,
        username: &str,
        password: &str,
        captcha_answer: &str,
        otp: &str,
    ) -> LoginOutcome {
        let body = json!({
            "username": username,
            "password": password,
            "otp": otp,
            "captcha_id": self.captcha_id.clone().unwrap_or_default(),
            "captcha_answer": captcha_answer,
        });
        match self.client.post_json_no_csrf(LOGIN_PATH, &body) {
            Ok(_) => {
                self.captcha_id = None;
                self.persist(username);
                LoginOutcome::Success {
                    username: username.to_string(),
                }
            }
            Err(error) => self.classify_login_error(error),
        }
    }

    /// 把登录错误映射成可区分的 UI 状态；需要验证码时顺手拉一张新图。
    fn classify_login_error(&mut self, error: ApiError) -> LoginOutcome {
        let message = error.user_message();
        match error.code.as_str() {
            "E_CAPTCHA_REQUIRED" => match self.refresh_captcha() {
                Ok(captcha) => LoginOutcome::CaptchaRequired { message, captcha },
                Err(captcha_error) => LoginOutcome::Failed {
                    message: format!("{}；验证码加载失败：{}", message, captcha_error.user_message()),
                },
            },
            "E_CAPTCHA_INVALID" => match self.refresh_captcha() {
                Ok(captcha) => LoginOutcome::CaptchaInvalid { message, captcha },
                Err(captcha_error) => LoginOutcome::Failed {
                    message: format!("{}；验证码刷新失败：{}", message, captcha_error.user_message()),
                },
            },
            "E_2FA_REQUIRED" => LoginOutcome::OtpRequired { message },
            "E_2FA_INVALID" => LoginOutcome::OtpInvalid { message },
            _ if error.status == 429 => LoginOutcome::RateLimited {
                message: if error.retry_after.is_some() {
                    format!("尝试太频繁：{message}")
                } else {
                    message
                },
                retry_after: error.retry_after.unwrap_or(5),
            },
            _ if error.status == 401 => {
                // 首次口令错误时后端文案含「验证码」：应展开验证码而不是说账号错。
                if message.contains("验证码") {
                    match self.refresh_captcha() {
                        Ok(captcha) => LoginOutcome::CaptchaRequired { message, captcha },
                        Err(captcha_error) => LoginOutcome::Failed {
                            message: format!(
                                "{}；验证码加载失败：{}",
                                message,
                                captcha_error.user_message()
                            ),
                        },
                    }
                } else {
                    LoginOutcome::Credentials { message }
                }
            }
            _ => LoginOutcome::Failed { message },
        }
    }

    /// 拉取一张新验证码并记住 challenge id。
    pub fn refresh_captcha(&mut self) -> Result<CaptchaChallenge, ApiError> {
        let value = self.client.get(CAPTCHA_PATH)?;
        let body: CaptchaBody = serde_json::from_value(value).map_err(|error| ApiError {
            code: crate::api::CODE_PROTOCOL.to_string(),
            message: format!("验证码响应格式不正确：{error}"),
            status: 200,
            detail: String::new(),
            hint: String::new(),
            retry_after: None,
        })?;
        self.captcha_id = Some(body.captcha_id.clone());
        Ok(CaptchaChallenge {
            id: body.captcha_id,
            image: body.image,
            question: body.text_question,
            expires_in: body.expires_in,
        })
    }

    /// 登出：通知服务端吊销会话，随后无论成败都清本地 cookie 与持久化。
    pub fn logout(&mut self) -> Result<(), ApiError> {
        let result = self.client.post_no_body_no_csrf(LOGOUT_PATH);
        self.client.clear_cookies();
        self.captcha_id = None;
        if let Some(store) = &self.store {
            if let Err(error) = store.clear() {
                eprintln!("清除本机会话失败：{}", error.user_message());
            }
        }
        result.map(|_| ())
    }

    /// 调 `panel-desktop.manifest` 并读出契约版本。
    pub fn fetch_manifest(&mut self) -> Result<ManifestInfo, ApiError> {
        let value = self.client.post_json(MANIFEST_PATH, &json!({}))?;
        Ok(ManifestInfo {
            ui_contract: string_field(&value, "ui_contract"),
            api_contract: string_field(&value, "api_contract"),
            min_client_version: string_field(&value, "min_client_version"),
            pages: value
                .get("pages")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0),
            unsupported: value
                .get("unsupported")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0),
        })
    }

    /// 校验面板契约：版本不兼容时返回可操作的人话错误。
    pub fn check_contract(&self, manifest: &ManifestInfo) -> Result<(), String> {
        if manifest.ui_contract != UI_CONTRACT {
            return Err(format!(
                "面板契约不兼容：服务器提供 {}，本客户端实现 {}。请升级桌面面板（或安装匹配版本的 panel-desktop 插件）。",
                if manifest.ui_contract.is_empty() {
                    "（未声明）"
                } else {
                    manifest.ui_contract.as_str()
                },
                UI_CONTRACT
            ));
        }
        let client_version = env!("CARGO_PKG_VERSION");
        if !version_at_least(client_version, &manifest.min_client_version) {
            return Err(format!(
                "桌面面板版本过低：插件要求客户端 ≥ {}，当前 {}。请从服务器插件详情或官网下载新版桌面面板。",
                manifest.min_client_version, client_version
            ));
        }
        Ok(())
    }

    /// 拉取概览页真实数据：system/info + plugins + alerts + system/metrics。
    ///
    /// system/info 是会话有效性的判据，失败即整体失败；其余端点失败只记 warning，
    /// 概览展示已拿到的部分，不把整页变成错误页。
    pub fn fetch_overview(&mut self) -> Result<Overview, ApiError> {
        let info = self.client.get(SYSTEM_INFO_PATH)?;
        let mut overview = Overview {
            kore_version: string_field(&info, "version"),
            os: string_field(&info, "os"),
            arch: string_field(&info, "arch"),
            kernel: string_field(&info, "kernel"),
            ..Overview::default()
        };

        match self.client.get(PLUGINS_PATH) {
            Ok(value) => {
                let plugins = value
                    .get("plugins")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                overview.plugin_count = plugins.len();
                overview.enabled_plugins = plugins
                    .iter()
                    .filter(|plugin| plugin.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                    .count();
                overview.resident_plugins = plugins
                    .iter()
                    .filter(|plugin| {
                        matches!(
                            plugin.get("state").and_then(Value::as_str),
                            Some("ready" | "starting" | "draining")
                        )
                    })
                    .count();
            }
            Err(error) => overview.warnings.push(format!(
                "插件列表不可用（{}）：{}",
                error.code,
                error.user_message()
            )),
        }

        match self.client.get(ALERTS_PATH) {
            Ok(value) => {
                overview.alert_count = value
                    .get("count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                overview.alert_unread = value
                    .get("unread")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
            }
            Err(error) => overview.warnings.push(format!(
                "告警中心不可用（{}）：{}",
                error.code,
                error.user_message()
            )),
        }

        match self.client.get(METRICS_PATH) {
            Ok(value) => {
                overview.cpu_pct = value.get("cpu_pct").and_then(Value::as_f64).unwrap_or(0.0);
                overview.rss_kib = value.get("rss_kib").and_then(Value::as_u64).unwrap_or(0);
                overview.disk_used_kib =
                    value.get("disk_used_kib").and_then(Value::as_u64).unwrap_or(0);
                overview.disk_total_kib =
                    value.get("disk_total_kib").and_then(Value::as_u64).unwrap_or(0);
                overview.load1 = value.get("load1").and_then(Value::as_f64).unwrap_or(0.0);
                overview.uptime_sec = value.get("uptime_sec").and_then(Value::as_u64).unwrap_or(0);
            }
            Err(error) => overview.warnings.push(format!(
                "系统指标不可用（{}）：{}",
                error.code,
                error.user_message()
            )),
        }

        Ok(overview)
    }

    /// 登录成功后把 cookie 写入 0600 会话文件；失败只提示不打断登录。
    fn persist(&mut self, username: &str) {
        let (Some(store), Some(session), Some(csrf)) = (
            self.store.as_ref(),
            self.client.session_token().map(str::to_string),
            self.client.csrf_token().map(str::to_string),
        ) else {
            return;
        };
        let origin = self.client.base_url().to_string();
        let saved = StoredSession {
            origin,
            session,
            csrf,
            username: username.to_string(),
            saved_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0),
        };
        if let Err(error) = store.save(&saved) {
            eprintln!("保存本机会话失败：{}", error.user_message());
        }
    }
}

/// 读取已保存会话；会话文件不存在返回 Ok(None)，损坏 / 权限错误返回 Err。
pub fn load_saved_session(store: &SessionStore) -> Result<Option<StoredSession>, SessionError> {
    store.load()
}

/// 从 JSON 对象取字符串字段；缺失或非字符串返回空串。
fn string_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// 语义化版本比较：`candidate >= minimum`（只支持 MAJOR.MINOR.PATCH）。
fn version_at_least(candidate: &str, minimum: &str) -> bool {
    let parse = |raw: &str| -> Option<(u64, u64, u64)> {
        let core = raw.trim().split('-').next().unwrap_or("");
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().ok()?;
        let patch = parts.next().unwrap_or("0").parse().ok()?;
        Some((major, minor, patch))
    };
    let Some(minimum) = parse(minimum) else {
        return true; // 服务器没给最低版本：不拦。
    };
    match parse(candidate) {
        Some(candidate) => candidate >= minimum,
        None => false,
    }
}

/// 判断错误是否表示「未登录 / 会话过期」。
pub fn is_session_expired(error: &ApiError) -> bool {
    error.is_unauthorized()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert!(version_at_least("0.1.0", "0.1.0"));
        assert!(version_at_least("0.2.0", "0.1.9"));
        assert!(!version_at_least("0.1.0", "0.1.1"));
        assert!(version_at_least("0.1.0", "")); // 空最低版本不拦
        assert!(!version_at_least("", "0.1.0"));
    }

    #[test]
    fn contract_mismatch_is_actionable() {
        let service = AuthService::new("http://127.0.0.1:1", None).unwrap();
        let manifest = ManifestInfo {
            ui_contract: "panel.ui.v2".to_string(),
            min_client_version: "0.1.0".to_string(),
            ..ManifestInfo::default()
        };
        let error = service.check_contract(&manifest).unwrap_err();
        assert!(error.contains("panel.ui.v2"));
        assert!(error.contains(UI_CONTRACT));
        assert!(error.contains("升级"));
    }

    #[test]
    fn login_outcome_kinds_are_stable() {
        let outcome = LoginOutcome::Credentials {
            message: "账号或口令错误".to_string(),
        };
        assert_eq!(outcome.kind(), "credentials");
        assert_eq!(outcome.message(), "账号或口令错误");
        assert!(outcome.captcha().is_none());
    }
}
