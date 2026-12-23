//! HTTP 请求封装：base URL、cookie jar、CSRF 双提交、错误体归一化与超时。
//!
//! 错误契约与 `kore/internal/core/httpapi` 的 `errorBody` 对齐：
//! `{ code, message, detail?, hint?, requires_restart? }`。本模块把它归一成
//! [`ApiError`]，HTTP 状态与业务 code 永不丢（428 / 429 / 401 原样保留），
//! `Retry-After` 解析成秒数供登录倒计时使用。
//!
//! 依赖刻意保持精简：`ureq`（阻塞 HTTP + rustls）+ `serde` / `serde_json`，
//! 不引入 tokio / reqwest 异步栈。

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

/// 普通 API 请求的默认超时。
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
/// 登录 / 验证码请求的超时：口令校验是 PBKDF2 单飞，允许慢一点但不无限等。
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(12);

/// 网络错误（请求没到达服务端）使用的本地错误码。
pub const CODE_NETWORK: &str = "E_NETWORK";
/// 超时使用的本地错误码。
pub const CODE_TIMEOUT: &str = "E_TIMEOUT";
/// 响应不是合法 JSON 时使用的本地错误码。
pub const CODE_PROTOCOL: &str = "E_PROTOCOL";

const CSRF_COOKIE: &str = "kore_csrf";
const CSRF_HEADER: &str = "X-Kore-CSRF";
const SESSION_COOKIE: &str = "kore_session";

/// 归一化后的 API 错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// 后端错误码（`E_UNAUTHORIZED` / `E_CAPTCHA_REQUIRED` …）或本地码（`E_NETWORK` …）。
    pub code: String,
    /// 面向用户的消息。
    pub message: String,
    /// HTTP 状态码；0 表示请求没有到达服务端（网络错误 / 超时）。
    pub status: u16,
    /// 面向排查的细节（可能为空）。
    pub detail: String,
    /// 可操作提示（可能为空）。
    pub hint: String,
    /// `Retry-After` 解析出的秒数。
    pub retry_after: Option<u64>,
}

impl ApiError {
    fn local(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            status: 0,
            detail: String::new(),
            hint: String::new(),
            retry_after: None,
        }
    }

    /// 会话失效（401）：调用方据此清会话并回登录页。
    pub fn is_unauthorized(&self) -> bool {
        self.status == 401
    }

    /// 面向用户的完整文案：有 hint 时追加「（怎么办）」。
    pub fn user_message(&self) -> String {
        if self.hint.is_empty() {
            self.message.clone()
        } else {
            format!("{}（{}）", self.message, self.hint)
        }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ApiError {}

/// Go `errorBody` 的 JSON 投影；所有字段可选，缺字段时用状态码兜底文案。
#[derive(Debug, Deserialize, Default)]
struct ErrorBody {
    code: Option<String>,
    message: Option<String>,
    detail: Option<Value>,
    hint: Option<String>,
}

/// 把 `detail`（字符串 / 对象 / 数组）压成可读字符串；空值返回空串。
fn detail_text(detail: &Option<Value>) -> String {
    match detail {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// 按状态码给「怎么办」式兜底文案（后端不可达 / 非 JSON 时使用）。
fn fallback_message(status: u16) -> &'static str {
    match status {
        400 => "请求参数不正确，请检查后重试",
        401 => "未登录或会话已过期，请重新登录",
        403 => "没有权限执行该操作",
        404 => "接口不存在或资源已删除",
        408 => "请求超时，请稍后重试",
        428 => "需要先完成额外验证（验证码或两步验证）",
        429 => "操作太频繁，请稍后再试",
        500..=599 => "服务器内部错误，请稍后重试或查看服务器日志",
        _ => "请求失败，请稍后重试",
    }
}

/// 解析 `Retry-After`：支持 delta-seconds；HTTP-date 形态不在本客户端范围（返回 None）。
pub fn parse_retry_after(raw: Option<&str>) -> Option<u64> {
    let value = raw?.trim();
    if value.is_empty() {
        return None;
    }
    value.parse::<u64>().ok()
}

/// 从一个 `Set-Cookie` 头解析 `name=value` 与会话生命周期线索。
fn parse_set_cookie(raw: &str) -> Option<(String, String, bool)> {
    let first = raw.split(';').next()?.trim();
    let (name, value) = first.split_once('=')?;
    let name = name.trim().to_string();
    if name.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    // Max-Age=0 或空值是删除 cookie 的标准写法。
    let deleted = value.trim().is_empty() || lower.contains("max-age=0");
    Some((name, value.trim().to_string(), deleted))
}

/// 把 base URL 归一化为「scheme://host[:port]」，结尾不带 `/`。
fn normalize_base(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(ApiError::local(
            "E_INVALID",
            "服务器地址不能为空，例如 http://127.0.0.1:8787",
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(ApiError::local(
            "E_INVALID",
            "服务器地址必须以 http:// 或 https:// 开头，例如 http://127.0.0.1:8787",
        ));
    }
    Ok(trimmed.to_string())
}

/// 阻塞 HTTP 客户端：持有 base URL 与内存 cookie jar（不落盘，持久化在 `session`）。
pub struct ApiClient {
    base_url: String,
    agent: ureq::Agent,
    cookies: BTreeMap<String, String>,
}

impl ApiClient {
    /// 新建客户端；base 形如 `http://127.0.0.1:8787`。
    pub fn new(base: &str) -> Result<Self, ApiError> {
        Ok(Self {
            base_url: normalize_base(base)?,
            agent: ureq::AgentBuilder::new().timeout(DEFAULT_TIMEOUT).build(),
            cookies: BTreeMap::new(),
        })
    }

    /// 归一化后的 base URL。
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// 注入已保存的会话 cookie（启动恢复会话时使用）。
    pub fn set_session(&mut self, session: &str, csrf: &str) {
        if !session.is_empty() {
            self.cookies
                .insert(SESSION_COOKIE.to_string(), session.to_string());
        }
        if !csrf.is_empty() {
            self.cookies
                .insert(CSRF_COOKIE.to_string(), csrf.to_string());
        }
    }

    /// 读取指定 cookie。
    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.cookies.get(name).map(String::as_str)
    }

    /// 当前 `kore_session`。
    pub fn session_token(&self) -> Option<&str> {
        self.cookie(SESSION_COOKIE)
    }

    /// 当前 `kore_csrf`（双提交头的值）。
    pub fn csrf_token(&self) -> Option<&str> {
        self.cookie(CSRF_COOKIE)
    }

    /// 清空全部 cookie（登出 / 会话过期）。
    pub fn clear_cookies(&mut self) {
        self.cookies.clear();
    }

    /// 克隆连接参数与 cookie 快照；cookie jar 独立，供页面读取在独立线程并发执行
    /// （并发请求各自吸收 Set-Cookie，不互相覆盖）。
    pub fn fork(&self) -> Self {
        Self {
            base_url: self.base_url.clone(),
            agent: self.agent.clone(),
            cookies: self.cookies.clone(),
        }
    }

    /// GET 一个 JSON 端点。
    pub fn get(&mut self, path: &str) -> Result<Value, ApiError> {
        self.request("GET", path, None, false, DEFAULT_TIMEOUT)
    }

    /// POST 一个 JSON 端点（带 CSRF 双提交头）。
    pub fn post_json(&mut self, path: &str, body: &Value) -> Result<Value, ApiError> {
        let raw = serde_json::to_string(body)
            .map_err(|err| ApiError::local("E_INTERNAL", format!("请求序列化失败：{err}")))?;
        self.request("POST", path, Some(raw), true, DEFAULT_TIMEOUT)
    }

    /// POST 一个 JSON 端点，不带 CSRF（登录 / 登出等豁免路径）。
    pub fn post_json_no_csrf(&mut self, path: &str, body: &Value) -> Result<Value, ApiError> {
        let raw = serde_json::to_string(body)
            .map_err(|err| ApiError::local("E_INTERNAL", format!("请求序列化失败：{err}")))?;
        self.request("POST", path, Some(raw), false, LOGIN_TIMEOUT)
    }

    /// POST 一个无请求体、无 CSRF 的端点（登出等豁免路径）。
    pub fn post_no_body_no_csrf(&mut self, path: &str) -> Result<Value, ApiError> {
        self.request("POST", path, None, false, DEFAULT_TIMEOUT)
    }

    /// 统一的请求入口：拼 URL、带 cookie / CSRF、吸收 Set-Cookie、归一化错误。
    fn request(
        &mut self,
        method: &str,
        path: &str,
        body: Option<String>,
        csrf: bool,
        timeout: Duration,
    ) -> Result<Value, ApiError> {
        let url = format!("{}{}", self.base_url, path);
        let mut request = self
            .agent
            .request(method, &url)
            .timeout(timeout)
            .set("Accept", "application/json")
            .set(
                "User-Agent",
                &format!("kore-panel-desktop/{} (linux)", env!("CARGO_PKG_VERSION")),
            );
        if let Some(cookie) = self.cookie_header() {
            request = request.set("Cookie", &cookie);
        }
        if csrf {
            if let Some(token) = self.cookies.get(CSRF_COOKIE) {
                request = request.set(CSRF_HEADER, token);
            }
        }

        let response = match body {
            Some(raw) => request
                .set("Content-Type", "application/json")
                .send_string(&raw),
            None => request.call(),
        };

        match response {
            Ok(response) => {
                self.absorb_cookies(&response);
                let status = response.status();
                let raw = response.into_string().map_err(|err| {
                    ApiError::local(CODE_NETWORK, format!("读取响应失败：{err}"))
                })?;
                parse_success(status, &raw)
            }
            Err(ureq::Error::Status(status, response)) => {
                self.absorb_cookies(&response);
                let retry_after = parse_retry_after(response.header("Retry-After"));
                let raw = response.into_string().unwrap_or_default();
                Err(parse_error(status, &raw, retry_after))
            }
            Err(ureq::Error::Transport(transport)) => {
                let text = transport.to_string();
                let timed_out = text.to_ascii_lowercase().contains("timed out")
                    || text.to_ascii_lowercase().contains("timeout");
                if timed_out {
                    Err(ApiError::local(
                        CODE_TIMEOUT,
                        "请求超时：服务器没有在限定时间内响应，请检查服务器负载或网络后重试",
                    ))
                } else {
                    Err(ApiError::local(
                        CODE_NETWORK,
                        format!("无法连接到服务器：{text}。请确认服务器地址正确、kore 正在运行，且本机可访问该地址。"),
                    ))
                }
            }
        }
    }

    /// 组装 `Cookie` 请求头；没有 cookie 时返回 None。
    fn cookie_header(&self) -> Option<String> {
        if self.cookies.is_empty() {
            return None;
        }
        Some(
            self.cookies
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    /// 吸收响应里的全部 `Set-Cookie`（含删除语义）。
    fn absorb_cookies(&mut self, response: &ureq::Response) {
        for value in response.all("set-cookie") {
            if let Some((cookie, cookie_value, deleted)) = parse_set_cookie(value) {
                if deleted {
                    self.cookies.remove(&cookie);
                } else {
                    self.cookies.insert(cookie, cookie_value);
                }
            }
        }
    }
}

/// 解析 2xx 响应体：空体返回 Null，否则必须是 JSON。
fn parse_success(status: u16, raw: &str) -> Result<Value, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(trimmed).map_err(|err| ApiError {
        code: CODE_PROTOCOL.to_string(),
        message: format!("服务器返回了无法解析的响应（HTTP {status}）：{err}"),
        status,
        detail: trimmed.chars().take(200).collect(),
        hint: String::new(),
        retry_after: None,
    })
}

/// 解析非 2xx 响应体为 [`ApiError`]。
fn parse_error(status: u16, raw: &str, retry_after: Option<u64>) -> ApiError {
    let trimmed = raw.trim();
    let parsed: Option<ErrorBody> = if trimmed.is_empty() {
        None
    } else {
        serde_json::from_str(trimmed).ok()
    };
    match parsed {
        Some(body) => ApiError {
            code: body
                .code
                .filter(|code| !code.is_empty())
                .unwrap_or_else(|| format!("HTTP_{status}")),
            message: body
                .message
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| fallback_message(status).to_string()),
            status,
            detail: detail_text(&body.detail),
            hint: body.hint.unwrap_or_default(),
            retry_after,
        },
        None => ApiError {
            code: format!("HTTP_{status}"),
            message: fallback_message(status).to_string(),
            status,
            detail: trimmed.chars().take(200).collect(),
            hint: String::new(),
            retry_after,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_requires_scheme_and_trims_slash() {
        assert_eq!(
            normalize_base("http://127.0.0.1:8787/").unwrap(),
            "http://127.0.0.1:8787"
        );
        assert!(normalize_base("127.0.0.1:8787").is_err());
        assert!(normalize_base("  ").is_err());
    }

    #[test]
    fn error_body_is_normalized() {
        let error = parse_error(
            428,
            r#"{"code":"E_CAPTCHA_REQUIRED","message":"需要验证码","detail":"captcha_required","hint":"请填写验证码"}"#,
            Some(3),
        );
        assert_eq!(error.code, "E_CAPTCHA_REQUIRED");
        assert_eq!(error.status, 428);
        assert_eq!(error.detail, "captcha_required");
        assert_eq!(error.hint, "请填写验证码");
        assert_eq!(error.retry_after, Some(3));
        assert_eq!(error.user_message(), "需要验证码（请填写验证码）");
    }

    #[test]
    fn non_json_error_falls_back_to_status_message() {
        let error = parse_error(401, "<html>nope</html>", None);
        assert_eq!(error.code, "HTTP_401");
        assert_eq!(error.status, 401);
        assert!(error.message.contains("会话"));
    }

    #[test]
    fn set_cookie_parsing_handles_delete() {
        assert_eq!(
            parse_set_cookie("kore_session=abc; Path=/; HttpOnly"),
            Some(("kore_session".to_string(), "abc".to_string(), false))
        );
        assert_eq!(
            parse_set_cookie("kore_csrf=xyz; Max-Age=0"),
            Some(("kore_csrf".to_string(), "xyz".to_string(), true))
        );
        assert_eq!(parse_set_cookie("broken"), None);
    }

    #[test]
    fn retry_after_parses_seconds_only() {
        assert_eq!(parse_retry_after(Some("7")), Some(7));
        assert_eq!(parse_retry_after(Some("")), None);
        assert_eq!(parse_retry_after(Some("Wed, 21 Oct 2015 07:28:00 GMT")), None);
    }
}
