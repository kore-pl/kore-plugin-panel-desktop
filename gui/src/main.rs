//! kore 桌面管理面板 GUI 入口。
//!
//! 两种模式：
//! - 正常模式：启动 Slint 窗口，登录走后台线程（UI 线程不阻塞）。
//! - `--render-frame <out.png>`：无显示环境渲染一帧 PNG。可叠加
//!   `--demo-login`（对真实服务器登录并渲染概览）或 `--restore-session`
//!   （用已保存的 0600 会话文件恢复并渲染概览），用于 VM 内取证。

mod api;
mod auth;
mod pages;
mod prefs;
mod session;

use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{Platform, PlatformError, WindowAdapter};
use slint::Model;

use api::ApiError;
use auth::{AuthService, CaptchaChallenge, LoginOutcome, ManifestInfo, Overview};
use pages::{
    format_duration, format_kib, page_error, sanitize, store_error, HealthData, LogSource,
    LogsSourcesData, LogsTailData, MonitorData, PluginDetail, PluginsData, SessionInfo, StoreData,
};
use prefs::PrefsStore;
use session::SessionStore;

slint::include_modules!();

const USAGE: &str = "\
kore 桌面管理面板（Slint GUI）

用法：
  kore-panel-desktop                          启动 GUI
  kore-panel-desktop --render-frame <out.png>  无显示环境渲染一帧 PNG 后退出

连接选项：
  --server <url>         kore 服务器地址，默认 http://127.0.0.1:8787
  --demo-login           渲染前对 --server 真实登录（口令取 KORE_PANEL_PASSWORD）
  --login-user <name>    登录账号，默认 admin
  --restore-session      用已保存的 0600 会话文件恢复登录并渲染
  --logout               用已保存会话登出并删除会话文件后退出

渲染选项：
  --render-size <宽>x<高>     默认 1180x760（最小 390x320）
  --render-view <login|shell> 默认 login（demo-login / restore-session 强制 shell）
  --render-page <0-6>        shell 视图的页面，默认 0（概览）
  --render-all-pages         登录后逐页加载 0-6 并各渲染一帧（<out>-pN.png）
  --logs-source <name>       日志页预选来源（空态 / 错误态取证用）
  --render-confirm <id:on|off> 只打开写操作确认框、不执行（确认对话框取证）
  --plugin-toggle <id:on|off> 登录后启用/停用插件再渲染（写操作，命令行即确认）
  --store-install <id>@<ver>[@<本地包>]
                             登录后从商店安装插件再渲染（写操作，命令行即确认）
  --render-theme <dark|light> 默认 dark
  -h, --help                显示本帮助

说明：口令只从环境变量 KORE_PANEL_PASSWORD 读取，不接受命令行参数
（避免进入进程列表与 shell 历史）。
";

/// 无头渲染平台的适配器。
struct HeadlessPlatform {
    window: std::rc::Rc<MinimalSoftwareWindow>,
}

impl Platform for HeadlessPlatform {
    fn create_window_adapter(&self) -> Result<std::rc::Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Login,
    Shell,
}

/// 渲染前要执行的连接动作。
enum RenderAction {
    /// 纯静态渲染（不联网）。
    Static,
    /// 真实登录后渲染概览。
    DemoLogin {
        server: String,
        username: String,
        password: String,
    },
    /// 用已保存会话恢复后渲染概览。
    RestoreSession,
    /// 用已保存会话登出并删除会话文件后退出。
    Logout,
}

struct RenderOptions {
    out: Option<PathBuf>,
    width: usize,
    height: usize,
    view: View,
    page: i32,
    dark: bool,
    action: RenderAction,
    /// 登录后逐页加载并渲染全部 7 页（每页一帧）。
    all_pages: bool,
    /// 日志页预选来源；None 表示自动选第一个可读来源。
    logs_source: Option<String>,
    /// 登录后执行一次插件启用/停用（id, enable）。
    plugin_toggle: Option<(String, bool)>,
    /// 登录后执行一次商店安装（id, version, 可选本地包路径）。
    store_install: Option<(String, String, Option<String>)>,
    /// 只打开写操作确认框（不执行），用于取证确认对话框本身。
    render_confirm: Option<(String, bool)>,
}

struct GuiOptions {
    server: String,
}

enum Mode {
    Gui(GuiOptions),
    Render(RenderOptions),
    Help,
}

fn main() -> Result<(), Box<dyn Error>> {
    match parse_args(std::env::args().skip(1))? {
        Mode::Help => {
            println!("{USAGE}");
            Ok(())
        }
        Mode::Gui(options) => run_gui(options),
        Mode::Render(options) => run_render(options),
    }
}

// ---------------------------------------------------------------------------
// 参数解析
// ---------------------------------------------------------------------------

fn parse_args(args: impl Iterator<Item = String>) -> Result<Mode, Box<dyn Error>> {
    let args: Vec<String> = args.collect();
    let mut out: Option<PathBuf> = None;
    let mut width = 1180usize;
    let mut height = 760usize;
    let mut view = View::Login;
    let mut page = 0i32;
    let mut dark = true;
    let mut server = "http://127.0.0.1:8787".to_string();
    let mut demo_login = false;
    let mut restore_session = false;
    let mut logout = false;
    let mut login_user = "admin".to_string();
    let mut all_pages = false;
    let mut logs_source: Option<String> = None;
    let mut plugin_toggle: Option<(String, bool)> = None;
    let mut store_install: Option<(String, String, Option<String>)> = None;
    let mut render_confirm: Option<(String, bool)> = None;
    let mut index = 0;

    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => return Ok(Mode::Help),
            "--server" => {
                index += 1;
                server = args
                    .get(index)
                    .ok_or_else(|| invalid("--server 需要 URL，例如 http://127.0.0.1:8787"))?
                    .clone();
            }
            "--demo-login" => demo_login = true,
            "--render-all-pages" => all_pages = true,
            "--render-confirm" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| invalid("--render-confirm 需要 <id:on|off>"))?;
                let (id, mode) = value
                    .rsplit_once(':')
                    .ok_or_else(|| invalid("--render-confirm 的格式是 <id:on|off>"))?;
                let enable = match mode {
                    "on" | "enable" => true,
                    "off" | "disable" => false,
                    _ => return Err(invalid("--render-confirm 只接受 on / off")),
                };
                render_confirm = Some((id.to_string(), enable));
            }
            "--logs-source" => {
                index += 1;
                logs_source = Some(
                    args.get(index)
                        .ok_or_else(|| invalid("--logs-source 需要来源名"))?
                        .clone(),
                );
            }
            "--plugin-toggle" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| invalid("--plugin-toggle 需要 <id:on|off>"))?;
                let (id, mode) = value
                    .rsplit_once(':')
                    .ok_or_else(|| invalid("--plugin-toggle 的格式是 <id:on|off>"))?;
                let enable = match mode {
                    "on" | "enable" => true,
                    "off" | "disable" => false,
                    _ => return Err(invalid("--plugin-toggle 只接受 on / off")),
                };
                plugin_toggle = Some((id.to_string(), enable));
            }
            "--store-install" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| invalid("--store-install 需要 <id>@<version>[@<本地包路径>]"))?;
                let mut parts = value.splitn(3, '@');
                let id = parts.next().unwrap_or_default();
                let version = parts.next().unwrap_or_default();
                if id.is_empty() || version.is_empty() {
                    return Err(invalid("--store-install 的格式是 <id>@<version>[@<本地包路径>]"));
                }
                store_install = Some((id.to_string(), version.to_string(), parts.next().map(str::to_string)));
            }
            "--restore-session" => restore_session = true,
            "--logout" => logout = true,
            "--login-user" => {
                index += 1;
                login_user = args
                    .get(index)
                    .ok_or_else(|| invalid("--login-user 需要账号名"))?
                    .clone();
            }
            "--render-frame" => {
                index += 1;
                out = Some(PathBuf::from(args.get(index).ok_or_else(|| {
                    invalid("--render-frame 需要一个输出路径")
                })?));
            }
            "--render-size" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| invalid("--render-size 需要 <宽>x<高>"))?;
                let (w, h) = value
                    .split_once('x')
                    .ok_or_else(|| invalid("--render-size 的格式是 <宽>x<高>，例如 390x844"))?;
                width = w.parse()?;
                height = h.parse()?;
                if width < 390 || height < 320 {
                    return Err(invalid("--render-size 最小为 390x320"));
                }
            }
            "--render-view" => {
                index += 1;
                view = match args.get(index).map(String::as_str) {
                    Some("login") => View::Login,
                    Some("shell") => View::Shell,
                    _ => return Err(invalid("--render-view 只接受 login 或 shell")),
                };
            }
            "--render-page" => {
                index += 1;
                page = args
                    .get(index)
                    .ok_or_else(|| invalid("--render-page 需要 0-6"))?
                    .parse()?;
                if !(0..=6).contains(&page) {
                    return Err(invalid("--render-page 取值范围是 0-6"));
                }
            }
            "--render-theme" => {
                index += 1;
                dark = match args.get(index).map(String::as_str) {
                    Some("dark") => true,
                    Some("light") => false,
                    _ => return Err(invalid("--render-theme 只接受 dark 或 light")),
                };
            }
            other => return Err(invalid(&format!("未知参数：{other}"))),
        }
        index += 1;
    }

    if [demo_login, restore_session, logout].iter().filter(|flag| **flag).count() > 1 {
        return Err(invalid(
            "--demo-login / --restore-session / --logout 一次只能选一个",
        ));
    }

    let action = if demo_login {
        if out.is_none() {
            return Err(invalid("--demo-login 只能与 --render-frame 一起使用"));
        }
        let password = std::env::var("KORE_PANEL_PASSWORD").map_err(|_| {
            invalid("--demo-login 需要环境变量 KORE_PANEL_PASSWORD（口令不走命令行）")
        })?;
        RenderAction::DemoLogin {
            server: server.clone(),
            username: login_user,
            password,
        }
    } else if restore_session {
        if out.is_none() {
            return Err(invalid("--restore-session 只能与 --render-frame 一起使用"));
        }
        RenderAction::RestoreSession
    } else if logout {
        RenderAction::Logout
    } else {
        RenderAction::Static
    };

    if out.is_some() || !matches!(&action, RenderAction::Static) {
        if matches!(action, RenderAction::DemoLogin { .. } | RenderAction::RestoreSession) {
            // 连接类渲染展示登录后的主壳；页面由 --render-page / --render-all-pages 决定。
            view = View::Shell;
        }
        return Ok(Mode::Render(RenderOptions {
            out,
            width,
            height,
            view,
            page,
            dark,
            action,
            all_pages,
            logs_source,
            plugin_toggle,
            store_install,
            render_confirm,
        }));
    }
    Ok(Mode::Gui(GuiOptions { server }))
}

fn invalid(message: &str) -> Box<dyn Error> {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string()).into()
}

// ---------------------------------------------------------------------------
// 正常 GUI 模式
// ---------------------------------------------------------------------------

/// 后台线程收到的动作；串行处理，持有会话状态。
enum Command {
    Login {
        server: String,
        username: String,
        password: String,
        captcha: String,
        otp: String,
    },
    Restore,
    RetryOverview,
    Logout,
    /// 切页 / 刷新：读取指定页面。
    LoadPage { page: i32 },
    /// 打开插件详情。
    SelectPlugin { id: String },
    /// 请求启用 / 停用插件（先弹确认框）。
    TogglePlugin { id: String, enable: bool },
    /// 请求从商店安装插件（先弹确认框）。
    InstallStore { id: String, version: String },
    /// 选中日志来源并按当前行数 / 关键字读取。
    SelectLogSource { name: String, lines: usize, keyword: String },
    /// 日志搜索 / 换行数。
    TailLogs { source: String, lines: usize, keyword: String },
    /// 在线改口令（成功后回登录页）。
    ChangePassword { username: String, current: String, new_password: String },
    /// 列表过滤（纯本地，不发请求）。
    FilterChanged { page: i32, text: String },
    ConfirmAccepted,
    ConfirmCancelled,
}

/// 等待用户确认的写操作。
#[derive(Clone)]
enum PendingAction {
    TogglePlugin { id: String, enable: bool },
    Install { id: String, version: String },
}

/// 一次后台读取任务。
#[derive(Clone)]
enum LoadTask {
    Page(i32),
    PluginDetail(String),
    LogTail {
        source: String,
        lines: usize,
        keyword: String,
    },
}

impl LoadTask {
    /// 证据行里的任务名。
    fn name(&self) -> String {
        match self {
            LoadTask::Page(page) => format!("page-{page}"),
            LoadTask::PluginDetail(id) => format!("plugin-detail-{id}"),
            LoadTask::LogTail { source, .. } => format!("log-tail-{source}"),
        }
    }
}

/// 后台读取线程与工作线程共享的数据：取消 epoch + 最近一次列表快照（过滤用）。
#[derive(Clone, Default)]
struct SharedData {
    epoch: Arc<AtomicU64>,
    plugins: Arc<Mutex<PluginsData>>,
    store: Arc<Mutex<StoreData>>,
}

/// 一次后台读取的结果（在 UI 线程统一应用）。
enum LoadOutcome {
    Overview(Result<Overview, ApiError>),
    Plugins(Result<PluginsData, ApiError>),
    Store(Result<StoreData, ApiError>),
    Monitor(Result<MonitorData, ApiError>),
    Logs {
        sources: Result<LogsSourcesData, ApiError>,
        tail: Option<(String, Result<LogsTailData, ApiError>)>,
    },
    Session(Result<SessionInfo, ApiError>),
    Health(Result<HealthData, ApiError>),
    Detail(Result<PluginDetail, ApiError>),
    LogTail(String, Result<LogsTailData, ApiError>),
}

fn run_gui(options: GuiOptions) -> Result<(), Box<dyn Error>> {
    let ui = AppWindow::new()?;
    set_server_label(&ui, &options.server);
    if let Some(dark) = PrefsStore::from_env().load_theme() {
        ui.set_dark_mode(dark);
    }
    let store = SessionStore::from_env();
    let sender = spawn_worker(ui.as_weak(), store);

    {
        let sender = sender.clone();
        ui.on_login_requested(
            move |server, username, password, captcha, otp| {
                let _ = sender.send(Command::Login {
                    server: server.to_string(),
                    username: username.to_string(),
                    password: password.to_string(),
                    captcha: captcha.to_string(),
                    otp: otp.to_string(),
                });
            },
        );
    }
    {
        let sender = sender.clone();
        ui.on_logout_requested(move || {
            let _ = sender.send(Command::Logout);
        });
    }
    {
        let sender = sender.clone();
        ui.on_overview_retry(move || {
            let _ = sender.send(Command::RetryOverview);
        });
    }
    {
        let sender = sender.clone();
        ui.on_page_requested(move |page| {
            let _ = sender.send(Command::LoadPage { page });
        });
    }
    {
        let sender = sender.clone();
        ui.on_page_refresh(move |page| {
            let _ = sender.send(Command::LoadPage { page });
        });
    }
    {
        let sender = sender.clone();
        ui.on_navigate(move |page| {
            let _ = sender.send(Command::LoadPage { page });
        });
    }
    {
        let sender = sender.clone();
        ui.on_filter_changed(move |page, text| {
            let _ = sender.send(Command::FilterChanged {
                page,
                text: text.to_string(),
            });
        });
    }
    {
        let sender = sender.clone();
        ui.on_plugin_selected(move |id| {
            let _ = sender.send(Command::SelectPlugin { id: id.to_string() });
        });
    }
    {
        let sender = sender.clone();
        ui.on_plugin_toggle(move |id, enable| {
            let _ = sender.send(Command::TogglePlugin {
                id: id.to_string(),
                enable,
            });
        });
    }
    {
        let sender = sender.clone();
        ui.on_store_install(move |id, version| {
            let _ = sender.send(Command::InstallStore {
                id: id.to_string(),
                version: version.to_string(),
            });
        });
    }
    {
        let sender = sender.clone();
        ui.on_logs_source_selected(move |name, lines, keyword| {
            let _ = sender.send(Command::SelectLogSource {
                name: name.to_string(),
                lines: lines.max(1) as usize,
                keyword: keyword.to_string(),
            });
        });
    }
    {
        let sender = sender.clone();
        ui.on_logs_tail(move |source, lines, keyword| {
            let _ = sender.send(Command::TailLogs {
                source: source.to_string(),
                lines: lines.max(1) as usize,
                keyword: keyword.to_string(),
            });
        });
    }
    {
        let sender = sender.clone();
        ui.on_password_submit(move |username, current, new_password| {
            let _ = sender.send(Command::ChangePassword {
                username: username.to_string(),
                current: current.to_string(),
                new_password: new_password.to_string(),
            });
        });
    }
    {
        let sender = sender.clone();
        ui.on_confirm_accepted(move || {
            let _ = sender.send(Command::ConfirmAccepted);
        });
    }
    {
        let sender = sender.clone();
        ui.on_confirm_cancelled(move || {
            let _ = sender.send(Command::ConfirmCancelled);
        });
    }
    {
        // 主题偏好只写本地文件（无网络），直接在当前线程完成。
        let prefs = PrefsStore::from_env();
        ui.on_theme_changed(move |dark| {
            if let Err(error) = prefs.save_theme(dark) {
                eprintln!("保存主题偏好失败：{error}");
            }
        });
    }

    // 事件循环启动后再恢复会话：invoke_from_event_loop 需要运行中的循环。
    let restore_sender = sender.clone();
    slint::Timer::single_shot(Duration::from_millis(50), move || {
        let _ = restore_sender.send(Command::Restore);
    });

    ui.run()?;
    Ok(())
}

/// 创建工作线程并返回命令通道。工作线程持有 `AuthService`；页面读取另开线程执行，
/// 用共享 epoch 丢弃过期结果（切页即取消语义：过期响应永不写入 UI）。
fn spawn_worker(ui: slint::Weak<AppWindow>, store: SessionStore) -> Sender<Command> {
    let (sender, receiver) = mpsc::channel::<Command>();
    let shared = SharedData::default();
    thread::spawn(move || {
        let mut service: Option<AuthService> = None;
        let mut pending: Option<PendingAction> = None;
        while let Ok(command) = receiver.recv() {
            match command {
                Command::Login {
                    server,
                    username,
                    password,
                    captcha,
                    otp,
                } => {
                    // 服务器地址变化时重建客户端，避免把旧 cookie 发给新服务器。
                    if service.as_ref().map(AuthService::server) != Some(server.as_str()) {
                        match AuthService::new(&server, Some(store.clone())) {
                            Ok(created) => service = Some(created),
                            Err(error) => {
                                set_login_busy(&ui, false);
                                set_login_error(&ui, &error.user_message());
                                continue;
                            }
                        }
                    }
                    let Some(active) = service.as_mut() else {
                        continue;
                    };
                    set_login_busy(&ui, true);
                    set_login_error(&ui, "");
                    set_server_label_async(&ui, active.server());
                    let outcome = active.login(&username, &password, &captcha, &otp);
                    apply_login_outcome(&ui, &outcome);
                    set_login_busy(&ui, false);
                    if outcome.is_success() {
                        shared.epoch.fetch_add(1, Ordering::SeqCst);
                        set_server_label_async(&ui, active.server());
                        ui_call(&ui, |ui| ui.set_current_page(0));
                        after_login(&ui, active);
                    }
                }
                Command::Restore => match store.load() {
                    Ok(Some(saved)) => match AuthService::from_saved(&saved, Some(store.clone())) {
                        Ok(mut restored) => match restored.probe_session() {
                            Ok(_) => {
                                set_server_label_async(&ui, restored.server());
                                let username = saved.username.clone();
                                ui_call(&ui, move |ui| {
                                    ui.global::<PanelState>().set_logged_in(true);
                                    ui.global::<PanelState>()
                                        .set_account_label(username.as_str().into());
                                    ui.set_current_page(0);
                                });
                                service = Some(restored);
                                let Some(active) = service.as_mut() else {
                                    continue;
                                };
                                after_login(&ui, active);
                            }
                            Err(error) if auth::is_session_expired(&error) => {
                                let _ = store.clear();
                                set_login_error(&ui, "登录会话已过期，请重新输入账号与口令。");
                            }
                            Err(error) => {
                                set_login_error(&ui, &error.user_message());
                            }
                        },
                        Err(error) => set_login_error(&ui, &error.user_message()),
                    },
                    Ok(None) => {}
                    Err(error) => set_login_error(&ui, &error.user_message()),
                },
                Command::RetryOverview => {
                    if let Some(active) = service.as_mut() {
                        set_page_loading_async(&ui, 0, true);
                        spawn_load(
                            ui.clone(),
                            shared.clone(),
                            active.fork(),
                            LoadTask::Page(0),
                        );
                    } else {
                        set_overview_error(&ui, "会话不存在，请重新登录。");
                    }
                }
                Command::Logout => {
                    shared.epoch.fetch_add(1, Ordering::SeqCst);
                    if let Some(active) = service.as_mut() {
                        let _ = active.logout();
                    }
                    service = None;
                    pending = None;
                    ui_call(&ui, |ui| {
                        let state = ui.global::<PanelState>();
                        state.set_logged_in(false);
                        state.set_login_error("".into());
                        state.set_captcha_required(false);
                        state.set_otp_required(false);
                        state.set_overview_error("".into());
                        state.set_confirm_open(false);
                    });
                }
                Command::LoadPage { page } => {
                    if let Some(active) = service.as_mut() {
                        set_page_loading_async(&ui, page, true);
                        spawn_load(
                            ui.clone(),
                            shared.clone(),
                            active.fork(),
                            LoadTask::Page(page),
                        );
                    }
                }
                Command::SelectPlugin { id } => {
                    if let Some(active) = service.as_mut() {
                        spawn_load(
                            ui.clone(),
                            shared.clone(),
                            active.fork(),
                            LoadTask::PluginDetail(id),
                        );
                    }
                }
                Command::TogglePlugin { id, enable } => {
                    pending = Some(PendingAction::TogglePlugin {
                        id: id.clone(),
                        enable,
                    });
                    show_confirm(
                        &ui,
                        if enable {
                            format!("启用插件 {id}？")
                        } else {
                            format!("停用插件 {id}？")
                        },
                        if enable {
                            "启用后插件进程可能启动并占用服务器资源；操作会立即作用于服务器。"
                                .to_string()
                        } else {
                            "停用会停止该插件进程，依赖它的页面与功能将不可用。".to_string()
                        },
                        if enable { "启用" } else { "停用" },
                        !enable,
                    );
                }
                Command::InstallStore { id, version } => {
                    pending = Some(PendingAction::Install {
                        id: id.clone(),
                        version: version.clone(),
                    });
                    show_confirm(
                        &ui,
                        format!("安装插件 {id} {version}？"),
                        "将从已验签索引下载并安装到服务器；安装后默认不启用，需要再到插件页启用。"
                            .to_string(),
                        "安装",
                        false,
                    );
                }
                Command::SelectLogSource {
                    name,
                    lines,
                    keyword,
                } => {
                    if let Some(active) = service.as_mut() {
                        let selected = name.clone();
                        ui_call(&ui, move |ui| {
                            ui.global::<PanelState>().set_logs_selected(selected.into());
                        });
                        set_page_loading_async(&ui, 4, true);
                        spawn_load(
                            ui.clone(),
                            shared.clone(),
                            active.fork(),
                            LoadTask::LogTail {
                                source: name,
                                lines,
                                keyword,
                            },
                        );
                    }
                }
                Command::TailLogs {
                    source,
                    lines,
                    keyword,
                } => {
                    if let Some(active) = service.as_mut() {
                        set_page_loading_async(&ui, 4, true);
                        spawn_load(
                            ui.clone(),
                            shared.clone(),
                            active.fork(),
                            LoadTask::LogTail {
                                source,
                                lines,
                                keyword,
                            },
                        );
                    }
                }
                Command::ChangePassword {
                    username,
                    current,
                    new_password,
                } => {
                    let Some(active) = service.as_mut() else {
                        continue;
                    };
                    ui_call(&ui, |ui| {
                        let state = ui.global::<PanelState>();
                        state.set_password_busy(true);
                        state.set_password_error("".into());
                        state.set_password_notice("".into());
                    });
                    match active.change_password(&username, &current, &new_password) {
                        Ok(()) => {
                            // 服务端已吊销全部会话：本地也清干净并回登录页。
                            let _ = active.logout();
                            service = None;
                            shared.epoch.fetch_add(1, Ordering::SeqCst);
                            ui_call(&ui, |ui| {
                                let state = ui.global::<PanelState>();
                                state.set_password_busy(false);
                                state.set_logged_in(false);
                                state.set_captcha_required(false);
                                state.set_otp_required(false);
                                state.set_login_error(
                                    "口令已修改，请用新口令重新登录。".into(),
                                );
                            });
                        }
                        Err(error) => {
                            let message = error.user_message();
                            ui_call(&ui, move |ui| {
                                let state = ui.global::<PanelState>();
                                state.set_password_busy(false);
                                state.set_password_error(message.into());
                            });
                        }
                    }
                }
                Command::FilterChanged { page, text } => match page {
                    1 => {
                        let data = shared
                            .plugins
                            .lock()
                            .map(|guard| guard.clone())
                            .unwrap_or_default();
                        ui_call(&ui, move |ui| {
                            set_plugin_rows(&ui.global::<PanelState>(), &data, &text);
                        });
                    }
                    2 => {
                        let data = shared
                            .store
                            .lock()
                            .map(|guard| guard.clone())
                            .unwrap_or_default();
                        ui_call(&ui, move |ui| {
                            set_store_rows(&ui.global::<PanelState>(), &data, &text);
                        });
                    }
                    _ => {}
                },
                Command::ConfirmAccepted => {
                    let Some(action) = pending.take() else {
                        continue;
                    };
                    ui_call(&ui, |ui| {
                        ui.global::<PanelState>().set_confirm_open(false);
                    });
                    let Some(active) = service.as_mut() else {
                        continue;
                    };
                    match action {
                        PendingAction::TogglePlugin { id, enable } => {
                            match active.set_plugin_enabled(&id, enable) {
                                Ok(()) => {
                                    let data = active.fetch_plugins();
                                    if let Ok(value) = &data {
                                        if let Ok(mut guard) = shared.plugins.lock() {
                                            *guard = value.clone();
                                        }
                                    }
                                    let detail = active.fetch_plugin_detail(&id);
                                    let notice = format!(
                                        "插件 {id} 已{}",
                                        if enable { "启用" } else { "停用" }
                                    );
                                    ui_call(&ui, move |ui| {
                                        let state = ui.global::<PanelState>();
                                        state.set_plugins_notice_bad(false);
                                        state.set_plugins_notice(notice.into());
                                        if let Ok(data) = &data {
                                            apply_plugins(&state, data);
                                        }
                                        if let Ok(detail) = &detail {
                                            apply_plugin_detail(&state, detail);
                                        }
                                    });
                                }
                                Err(error) => {
                                    let message = page_error(&error, "插件操作");
                                    ui_call(&ui, move |ui| {
                                        let state = ui.global::<PanelState>();
                                        state.set_plugins_notice_bad(true);
                                        state.set_plugins_notice(message.into());
                                    });
                                }
                            }
                        }
                        PendingAction::Install { id, version } => {
                            let progress =
                                format!("正在从索引下载并安装 {id} {version}，请稍候…");
                            ui_call(&ui, move |ui| {
                                let state = ui.global::<PanelState>();
                                state.set_store_installing(true);
                                state.set_store_progress(progress.into());
                                state.set_store_notice("".into());
                            });
                            match active.install_store_plugin(&id, &version) {
                                Ok(outcome) => {
                                    let data = active.fetch_store();
                                    if let Ok(value) = &data {
                                        if let Ok(mut guard) = shared.store.lock() {
                                            *guard = value.clone();
                                        }
                                    }
                                    let summary = outcome.summary();
                                    ui_call(&ui, move |ui| {
                                        let state = ui.global::<PanelState>();
                                        state.set_store_installing(false);
                                        state.set_store_notice_bad(false);
                                        state.set_store_notice(summary.into());
                                        if let Ok(data) = &data {
                                            apply_store(&state, data);
                                        }
                                    });
                                }
                                Err(error) => {
                                    let message = store_error(&error);
                                    ui_call(&ui, move |ui| {
                                        let state = ui.global::<PanelState>();
                                        state.set_store_installing(false);
                                        state.set_store_notice_bad(true);
                                        state.set_store_notice(message.into());
                                    });
                                }
                            }
                        }
                    }
                }
                Command::ConfirmCancelled => {
                    pending = None;
                    ui_call(&ui, |ui| {
                        ui.global::<PanelState>().set_confirm_open(false);
                    });
                }
            }
        }
    });
    sender
}

/// 在独立线程执行一次读取；epoch 变化说明用户已切页，结果直接丢弃。
fn spawn_load(
    ui: slint::Weak<AppWindow>,
    shared: SharedData,
    mut service: AuthService,
    task: LoadTask,
) {
    let expected = shared.epoch.fetch_add(1, Ordering::SeqCst) + 1;
    thread::spawn(move || {
        let outcome = run_task(&mut service, &task);
        // 列表快照供「过滤」复用：过滤是纯本地操作，不重新发请求。
        match &outcome {
            LoadOutcome::Plugins(Ok(data)) => {
                if let Ok(mut guard) = shared.plugins.lock() {
                    *guard = data.clone();
                }
            }
            LoadOutcome::Store(Ok(data)) => {
                if let Ok(mut guard) = shared.store.lock() {
                    *guard = data.clone();
                }
            }
            _ => {}
        }
        if shared.epoch.load(Ordering::SeqCst) != expected {
            println!("LOAD_DISCARDED task={} reason=superseded", task.name());
            return;
        }
        ui_call(&ui, move |ui| apply_outcome(ui, outcome));
    });
}

/// 执行一次读取任务（后台线程与无头取证共用）。
fn run_task(service: &mut AuthService, task: &LoadTask) -> LoadOutcome {
    match task {
        LoadTask::Page(0) => LoadOutcome::Overview(service.fetch_overview()),
        LoadTask::Page(1) => LoadOutcome::Plugins(service.fetch_plugins()),
        LoadTask::Page(2) => LoadOutcome::Store(service.fetch_store()),
        LoadTask::Page(3) => LoadOutcome::Monitor(service.fetch_monitor()),
        LoadTask::Page(4) => {
            let sources = service.fetch_log_sources();
            let mut tail = None;
            if let Ok(data) = &sources {
                if !data.plugin_missing {
                    let pick = data
                        .sources
                        .iter()
                        .find(|source| source.readable)
                        .or_else(|| data.sources.first());
                    if let Some(source) = pick {
                        tail = Some((
                            source.name.clone(),
                            service.fetch_log_tail(&source.name, 200, ""),
                        ));
                    }
                }
            }
            LoadOutcome::Logs { sources, tail }
        }
        LoadTask::Page(5) => LoadOutcome::Session(service.fetch_session()),
        LoadTask::Page(6) => LoadOutcome::Health(service.fetch_health()),
        LoadTask::Page(_) => LoadOutcome::Overview(service.fetch_overview()),
        LoadTask::PluginDetail(id) => LoadOutcome::Detail(service.fetch_plugin_detail(id)),
        LoadTask::LogTail {
            source,
            lines,
            keyword,
        } => LoadOutcome::LogTail(
            source.clone(),
            service.fetch_log_tail(source, *lines, keyword),
        ),
    }
}

/// 把一次读取结果写进 Slint 状态（UI 线程）。
fn apply_outcome(ui: &AppWindow, outcome: LoadOutcome) {
    let state = ui.global::<PanelState>();
    match outcome {
        LoadOutcome::Overview(result) => match result {
            Ok(overview) => fill_state(&state, &overview),
            Err(error) => {
                set_page_error(&state, 0, &page_error(&error, "概览"));
                expire_session(ui, &error);
            }
        },
        LoadOutcome::Plugins(result) => match result {
            Ok(data) => apply_plugins(&state, &data),
            Err(error) => {
                set_page_error(&state, 1, &page_error(&error, "插件页"));
                expire_session(ui, &error);
            }
        },
        LoadOutcome::Store(result) => match result {
            Ok(data) => apply_store(&state, &data),
            Err(error) => {
                set_page_error(&state, 2, &store_error(&error));
                expire_session(ui, &error);
            }
        },
        LoadOutcome::Monitor(result) => match result {
            Ok(data) => apply_monitor(&state, &data),
            Err(error) => {
                set_page_error(&state, 3, &page_error(&error, "监控页"));
                expire_session(ui, &error);
            }
        },
        LoadOutcome::Logs { sources, tail } => match sources {
            Ok(data) => {
                apply_log_sources(&state, &data);
                if let Some((source, tail)) = tail {
                    state.set_logs_selected(source.clone().into());
                    match tail {
                        Ok(data) => apply_log_tail(&state, &data),
                        Err(error) => {
                            set_page_error(&state, 4, &page_error(&error, "日志页"));
                            expire_session(ui, &error);
                        }
                    }
                }
            }
            Err(error) => {
                set_page_error(&state, 4, &page_error(&error, "日志页"));
                expire_session(ui, &error);
            }
        },
        LoadOutcome::Session(result) => match result {
            Ok(info) => apply_session(&state, &info),
            Err(error) => {
                set_page_error(&state, 5, &page_error(&error, "设置页"));
                expire_session(ui, &error);
            }
        },
        LoadOutcome::Health(result) => match result {
            Ok(data) => apply_health(&state, &data),
            Err(error) => {
                set_page_error(&state, 6, &page_error(&error, "健康页"));
                expire_session(ui, &error);
            }
        },
        LoadOutcome::Detail(result) => match result {
            Ok(detail) => apply_plugin_detail(&state, &detail),
            Err(error) => {
                state.set_plugins_notice_bad(true);
                state.set_plugins_notice(page_error(&error, "插件详情").into());
                expire_session(ui, &error);
            }
        },
        LoadOutcome::LogTail(source, result) => match result {
            Ok(data) => {
                state.set_logs_selected(source.into());
                apply_log_tail(&state, &data);
            }
            Err(error) => {
                set_page_error(&state, 4, &page_error(&error, "日志页"));
                expire_session(ui, &error);
            }
        },
    }
}

/// 401：会话失效，回登录页并给一句人话。
fn expire_session(ui: &AppWindow, error: &ApiError) {
    if !error.is_unauthorized() {
        return;
    }
    let state = ui.global::<PanelState>();
    state.set_logged_in(false);
    state.set_captcha_required(false);
    state.set_otp_required(false);
    state.set_login_error("登录会话已过期，请重新输入账号与口令。".into());
}

/// 设置某一页的加载态。
fn set_page_loading(state: &PanelState, page: i32, loading: bool) {
    match page {
        0 => {
            state.set_overview_loading(loading);
            if loading {
                state.set_overview_error("".into());
            }
        }
        1 => {
            state.set_plugins_loading(loading);
            if loading {
                state.set_plugins_error("".into());
                state.set_plugins_notice("".into());
            }
        }
        2 => {
            state.set_store_loading(loading);
            if loading {
                state.set_store_error("".into());
            }
        }
        3 => {
            state.set_monitor_loading(loading);
            if loading {
                state.set_monitor_error("".into());
            }
        }
        4 => {
            state.set_logs_loading(loading);
            if loading {
                state.set_logs_error("".into());
            }
        }
        5 => {
            state.set_settings_loading(loading);
            if loading {
                state.set_settings_error("".into());
            }
        }
        6 => {
            state.set_health_loading(loading);
            if loading {
                state.set_health_error("".into());
            }
        }
        _ => {}
    }
}

/// 设置某一页的错误态（同时结束加载）。
fn set_page_error(state: &PanelState, page: i32, message: &str) {
    match page {
        0 => {
            state.set_overview_loading(false);
            state.set_overview_error(message.into());
        }
        1 => {
            state.set_plugins_loading(false);
            state.set_plugins_error(message.into());
        }
        2 => {
            state.set_store_loading(false);
            state.set_store_error(message.into());
        }
        3 => {
            state.set_monitor_loading(false);
            state.set_monitor_error(message.into());
        }
        4 => {
            state.set_logs_loading(false);
            state.set_logs_error(message.into());
            state.set_log_rows(std::rc::Rc::new(slint::VecModel::from(Vec::new())).into());
        }
        5 => {
            state.set_settings_loading(false);
            state.set_settings_error(message.into());
        }
        6 => {
            state.set_health_loading(false);
            state.set_health_error(message.into());
        }
        _ => {}
    }
}

/// 异步版加载态。
fn set_page_loading_async(ui: &slint::Weak<AppWindow>, page: i32, loading: bool) {
    ui_call(ui, move |ui| {
        set_page_loading(&ui.global::<PanelState>(), page, loading);
    });
}

/// 弹出确认框。
fn show_confirm(
    ui: &slint::Weak<AppWindow>,
    title: String,
    body: String,
    accept: &str,
    danger: bool,
) {
    let accept = accept.to_string();
    ui_call(ui, move |ui| {
        open_confirm(&ui, &title, &body, &accept, danger);
    });
}

/// 同步打开确认框（无事件循环的取证模式也用它）。
fn open_confirm(ui: &AppWindow, title: &str, body: &str, accept: &str, danger: bool) {
    let state = ui.global::<PanelState>();
    state.set_confirm_title(title.into());
    state.set_confirm_body(body.into());
    state.set_confirm_accept(accept.into());
    state.set_confirm_danger(danger);
    state.set_confirm_open(true);
}

/// 把插件数据投影到 Slint 行模型（按过滤词）。
fn set_plugin_rows(state: &PanelState, data: &PluginsData, filter: &str) {
    let rows: Vec<PluginRow> = data
        .filtered(filter)
        .iter()
        .map(plugin_row)
        .collect();
    state.set_plugin_rows(std::rc::Rc::new(slint::VecModel::from(rows)).into());
}

/// 把商店数据投影到 Slint 行模型（按过滤词）。
fn set_store_rows(state: &PanelState, data: &StoreData, filter: &str) {
    let rows: Vec<StoreRow> = data.filtered(filter).iter().map(store_row).collect();
    state.set_store_rows(std::rc::Rc::new(slint::VecModel::from(rows)).into());
}

/// 已安装插件 → Slint 行。
fn plugin_row(item: &pages::PluginItem) -> PluginRow {
    PluginRow {
        id: item.id.as_str().into(),
        name: item.name.as_str().into(),
        version: item.version.as_str().into(),
        latest: item.latest.as_str().into(),
        state: item.state.as_str().into(),
        lifecycle: item.lifecycle.as_str().into(),
        depth: item.depth.as_str().into(),
        enabled: item.enabled,
        pid: item.pid,
        restarts: item.restarts,
        crashes: item.crashes,
        update: item.update,
        privileged: item.privileged,
    }
}

/// 商店条目 → Slint 行。
fn store_row(item: &pages::StoreItem) -> StoreRow {
    StoreRow {
        id: item.id.as_str().into(),
        name: item.name.as_str().into(),
        version: item.version.as_str().into(),
        depth: item.depth.as_str().into(),
        lifecycle: item.lifecycle.as_str().into(),
        size: item.size.as_str().into(),
        installed: item.installed,
        installed_version: item.installed_version.as_str().into(),
        update: item.update,
    }
}

/// 日志来源 → Slint 行。
fn log_source_row(item: &LogSource) -> LogSourceRow {
    LogSourceRow {
        name: item.name.as_str().into(),
        file: item.file.as_str().into(),
        kind: item.kind.as_str().into(),
        readable: item.readable,
        size: item.size_text().into(),
    }
}

/// 日志行 → Slint 行。
fn log_line_row(item: &pages::LogLine) -> LogLineRow {
    LogLineRow {
        text: item.text.as_str().into(),
        time: item.time.as_str().into(),
        level: item.level.as_str().into(),
    }
}

/// 插件页应用：列表 + 摘要。
fn apply_plugins(state: &PanelState, data: &PluginsData) {
    state.set_plugins_loading(false);
    state.set_plugins_error("".into());
    state.set_plugins_summary(data.summary().into());
    set_plugin_rows(state, data, &state.get_plugins_filter());
}

/// 商店页应用：条目 + 预设 + 摘要。
fn apply_store(state: &PanelState, data: &StoreData) {
    state.set_store_loading(false);
    state.set_store_error("".into());
    state.set_store_summary(data.summary().into());
    set_store_rows(state, data, &state.get_store_filter());
    let presets: Vec<PresetRow> = data
        .presets
        .iter()
        .map(|preset| PresetRow {
            id: preset.id.as_str().into(),
            name: preset.name.as_str().into(),
            description: preset.description.as_str().into(),
            count: preset.count as i32,
            out_of_box: preset.out_of_box,
        })
        .collect();
    state.set_preset_rows(std::rc::Rc::new(slint::VecModel::from(presets)).into());
}

/// 插件详情应用。
fn apply_plugin_detail(state: &PanelState, detail: &PluginDetail) {
    state.set_plugin_detail_visible(true);
    state.set_plugin_detail_id(detail.id.as_str().into());
    state.set_plugin_detail_name(detail.name.as_str().into());
    state.set_plugin_detail_version(format!("v{}", detail.version).into());
    state.set_plugin_detail_state(detail.state.as_str().into());
    state.set_plugin_detail_desired(detail.desired.as_str().into());
    state.set_plugin_detail_lifecycle(detail.lifecycle.as_str().into());
    state.set_plugin_detail_depth(detail.depth.as_str().into());
    state.set_plugin_detail_pid(detail.pid.to_string().into());
    state.set_plugin_detail_restarts(detail.restarts.to_string().into());
    state.set_plugin_detail_crashes(detail.crashes.to_string().into());
    state.set_plugin_detail_capabilities(detail.method_caps.as_str().into());
    state.set_plugin_detail_granted(detail.granted.as_str().into());
    state.set_plugin_detail_root(detail.root_summary().into());
    state.set_plugin_detail_enabled(detail.enabled);
}

/// 监控页应用：指标 + 折线（点数上限 60，G-32 精神）。
fn apply_monitor(state: &PanelState, data: &MonitorData) {
    state.set_monitor_loading(false);
    state.set_monitor_error("".into());
    state.set_monitor_note(data.note.as_str().into());
    state.set_monitor_cpu_text(format!("{:.1}%", data.cpu_pct).into());
    state.set_monitor_cpu_ratio((data.cpu_pct / 100.0).clamp(0.0, 1.0) as f32);
    state.set_monitor_mem_text(format!("{:.1}%", data.mem_pct).into());
    state.set_monitor_mem_ratio((data.mem_pct / 100.0).clamp(0.0, 1.0) as f32);
    state.set_monitor_mem_detail(data.mem_text.as_str().into());
    state.set_monitor_disk_text(format!("{:.1}%", data.disk_pct).into());
    state.set_monitor_disk_ratio((data.disk_pct / 100.0).clamp(0.0, 1.0) as f32);
    state.set_monitor_disk_detail(data.disk_text.as_str().into());
    state.set_monitor_load_text(format!("{:.2}", data.load1).into());
    state.set_monitor_load_detail(data.load_detail().into());
    state.set_monitor_uptime_text(format_duration(data.uptime_sec).into());
    state.set_monitor_cpu_path(data.cpu_path.as_str().into());
    state.set_monitor_mem_path(data.mem_path.as_str().into());
    state.set_monitor_history_points(data.history_points as i32);
}

/// 日志来源应用。
fn apply_log_sources(state: &PanelState, data: &LogsSourcesData) {
    state.set_logs_loading(false);
    state.set_logs_plugin_missing(data.plugin_missing);
    state.set_logs_summary(data.note.as_str().into());
    let rows: Vec<LogSourceRow> = data.sources.iter().map(log_source_row).collect();
    state.set_log_sources(std::rc::Rc::new(slint::VecModel::from(rows)).into());
    state.set_logs_error("".into());
}

/// 日志尾部应用（展示行数上限 500，避免超长列表拖垮软件渲染）。
fn apply_log_tail(state: &PanelState, data: &LogsTailData) {
    state.set_logs_loading(false);
    state.set_logs_error("".into());
    state.set_logs_meta(data.summary().into());
    let rows: Vec<LogLineRow> = data.entries.iter().take(500).map(log_line_row).collect();
    state.set_log_rows(std::rc::Rc::new(slint::VecModel::from(rows)).into());
}

/// 设置页会话信息应用。
fn apply_session(state: &PanelState, info: &SessionInfo) {
    state.set_settings_loading(false);
    state.set_settings_error("".into());
    state.set_session_authenticated(info.authenticated);
    state.set_session_expires(info.expires_at.as_str().into());
}

/// 健康页应用。
fn apply_health(state: &PanelState, data: &HealthData) {
    state.set_health_loading(false);
    state.set_health_error("".into());
    state.set_health_version(data.version.as_str().into());
    state.set_health_os(data.os_text().into());
    state.set_health_kernel(data.kernel.as_str().into());
    state.set_health_cgroup(data.cgroup_text().into());
    state.set_health_security(data.security_text().into());
    state.set_health_fs(data.fs_type.as_str().into());
    state.set_health_demotion(data.demotion_text().into());
    state.set_health_demotion_reason(data.demotion_reason.as_str().into());
    state.set_health_supervisor(data.supervisor_text().into());
    state.set_health_plugins(data.plugins_text().into());
    state.set_health_paths(data.paths_text().into());
    state.set_health_warnings(data.warnings.join("；").into());
}

/// 登录成功后：调 manifest 契约校验，再拉概览真实数据。
fn after_login(ui: &slint::Weak<AppWindow>, service: &mut AuthService) {
    set_overview_loading(ui, true);
    let manifest = match service.fetch_manifest() {
        Ok(manifest) => manifest,
        Err(error) => {
            let message = if error.code == "E_NOTFOUND" {
                format!(
                    "桌面面板插件未安装或未启用（{}）。请在 kore 中安装并启用 panel-desktop 插件后点「重试」。",
                    error.user_message()
                )
            } else if error.is_unauthorized() {
                "会话已失效，请重新登录。".to_string()
            } else {
                format!("读取面板契约失败：{}", error.user_message())
            };
            set_overview_error(ui, &message);
            return;
        }
    };
    if let Err(message) = service.check_contract(&manifest) {
        set_overview_error(ui, &message);
        return;
    }
    update_manifest(ui, &manifest);

    match service.fetch_overview() {
        Ok(overview) => apply_overview(ui, &overview),
        Err(error) if auth::is_session_expired(&error) => {
            set_overview_error(ui, "会话已过期，请重新登录。");
            ui_call(ui, |ui| {
                let state = ui.global::<PanelState>();
                state.set_logged_in(false);
                state.set_login_error("登录会话已过期，请重新输入账号与口令。".into());
            });
        }
        Err(error) => set_overview_error(ui, &error.user_message()),
    }
}

/// 登录结果到 UI 的更新，全部拥有所有权（可安全跨线程）。
enum LoginUiUpdate {
    Success { username: String },
    Captcha {
        message: String,
        question: String,
        pixels: Option<(u32, u32, Vec<u8>)>,
    },
    Otp { message: String },
    RateLimited { message: String, retry_after: i32 },
    Error { message: String },
}

fn apply_login_outcome(ui: &slint::Weak<AppWindow>, outcome: &LoginOutcome) {
    // 图片解码留在工作线程（只产出字节），Slint 图片在 UI 线程构造。
    let update = match outcome {
        LoginOutcome::Success { username } => LoginUiUpdate::Success {
            username: username.clone(),
        },
        LoginOutcome::CaptchaRequired { message, captcha }
        | LoginOutcome::CaptchaInvalid { message, captcha } => LoginUiUpdate::Captcha {
            message: message.clone(),
            question: captcha.question.clone(),
            pixels: captcha_pixels(captcha),
        },
        LoginOutcome::OtpRequired { message } | LoginOutcome::OtpInvalid { message } => {
            LoginUiUpdate::Otp {
                message: message.clone(),
            }
        }
        LoginOutcome::RateLimited {
            message,
            retry_after,
        } => LoginUiUpdate::RateLimited {
            message: message.clone(),
            retry_after: *retry_after as i32,
        },
        LoginOutcome::Credentials { message } | LoginOutcome::Failed { message } => {
            LoginUiUpdate::Error {
                message: message.clone(),
            }
        }
    };
    ui_call(ui, move |ui| {
        let state = ui.global::<PanelState>();
        match update {
            LoginUiUpdate::Success { username } => {
                state.set_logged_in(true);
                state.set_login_error("".into());
                state.set_captcha_required(false);
                state.set_otp_required(false);
                state.set_retry_after(0);
                state.set_account_label(username.as_str().into());
            }
            LoginUiUpdate::Captcha {
                message,
                question,
                pixels,
            } => {
                state.set_login_error(message.as_str().into());
                state.set_captcha_required(true);
                if let Some((width, height, rgba)) = pixels {
                    state.set_captcha_image(rgba_image(width, height, &rgba));
                }
                state.set_captcha_question(question.as_str().into());
            }
            LoginUiUpdate::Otp { message } => {
                state.set_login_error(message.as_str().into());
                state.set_otp_required(true);
            }
            LoginUiUpdate::RateLimited {
                message,
                retry_after,
            } => {
                state.set_login_error(message.as_str().into());
                state.set_retry_after(retry_after);
            }
            LoginUiUpdate::Error { message } => {
                state.set_login_error(message.as_str().into());
            }
        }
    });
}

/// 在主线程执行 UI 更新；事件循环未运行时安静丢弃（窗口已关闭）。
fn ui_call(ui: &slint::Weak<AppWindow>, update: impl FnOnce(&AppWindow) + Send + 'static) {
    let ui = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui.upgrade() {
            update(&ui);
        }
    });
}

fn set_login_busy(ui: &slint::Weak<AppWindow>, busy: bool) {
    ui_call(ui, move |ui| {
        ui.global::<PanelState>().set_login_busy(busy);
    });
}

fn set_login_error(ui: &slint::Weak<AppWindow>, message: &str) {
    let message = message.to_string();
    ui_call(ui, move |ui| {
        ui.global::<PanelState>()
            .set_login_error(message.as_str().into());
    });
}

fn set_overview_loading(ui: &slint::Weak<AppWindow>, loading: bool) {
    ui_call(ui, move |ui| {
        let state = ui.global::<PanelState>();
        state.set_overview_loading(loading);
        if loading {
            state.set_overview_error("".into());
        }
    });
}

fn set_overview_error(ui: &slint::Weak<AppWindow>, message: &str) {
    let message = message.to_string();
    ui_call(ui, move |ui| {
        let state = ui.global::<PanelState>();
        state.set_overview_loading(false);
        state.set_overview_error(message.as_str().into());
    });
}

fn set_server_label(ui: &AppWindow, server: &str) {
    ui.global::<PanelState>()
        .set_server_label(server.trim_end_matches('/').into());
}

fn set_server_label_async(ui: &slint::Weak<AppWindow>, server: &str) {
    let server = server.trim_end_matches('/').to_string();
    ui_call(ui, move |ui| {
        ui.global::<PanelState>()
            .set_server_label(server.as_str().into());
    });
}

/// 契约摘要文案（概览页「面板契约」行）。
fn manifest_summary(manifest: &ManifestInfo) -> String {
    format!(
        "{} · 桌面页 {} / 不支持 {}",
        manifest.ui_contract, manifest.pages, manifest.unsupported
    )
}

fn update_manifest(ui: &slint::Weak<AppWindow>, manifest: &ManifestInfo) {
    let summary = manifest_summary(manifest);
    ui_call(ui, move |ui| {
        ui.global::<PanelState>()
            .set_contract_summary(summary.as_str().into());
    });
}

/// 把概览数据写进 Slint 全局状态。
fn apply_overview(ui: &slint::Weak<AppWindow>, overview: &Overview) {
    let overview = overview.clone();
    ui_call(ui, move |ui| {
        fill_state(&ui.global::<PanelState>(), &overview);
    });
}

/// 把概览数据写入全局状态（UI 线程；同步渲染与后台更新共用）。
fn fill_state(state: &PanelState, overview: &Overview) {
    state.set_kore_version(overview.kore_version.as_str().into());
    state.set_plugin_count(overview.plugin_count as i32);
    state.set_resident_count(overview.resident_plugins as i32);
    state.set_alert_count(overview.alert_unread as i32);
    state.set_cpu_text(format!("{:.1}%", overview.cpu_pct).into());
    state.set_cpu_ratio((overview.cpu_pct / 100.0).clamp(0.0, 1.0) as f32);
    state.set_memory_text(format_kib(overview.rss_kib).into());
    let disk_ratio = if overview.disk_total_kib == 0 {
        0.0
    } else {
        overview.disk_used_kib as f64 / overview.disk_total_kib as f64
    };
    state.set_disk_text(
        format!(
            "{} / {}",
            format_kib(overview.disk_used_kib),
            format_kib(overview.disk_total_kib)
        )
        .into(),
    );
    state.set_disk_ratio(disk_ratio.clamp(0.0, 1.0) as f32);
    state.set_load_text(format!("{:.2}", overview.load1).into());
    // 负载进度只是视觉刻度（按 8 核归一化），不是容量判据。
    state.set_load_ratio((overview.load1 / 8.0).clamp(0.0, 1.0) as f32);
    state.set_uptime_text(format_duration(overview.uptime_sec).into());
    state.set_overview_warnings(overview.warnings.join("；").into());
    state.set_overview_loading(false);
    state.set_overview_error("".into());
}

// ---------------------------------------------------------------------------
// 渲染取证模式
// ---------------------------------------------------------------------------

fn run_render(options: RenderOptions) -> Result<(), Box<dyn Error>> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    slint::platform::set_platform(Box::new(HeadlessPlatform {
        window: window.clone(),
    }))
    .map_err(|error| {
        io::Error::new(
            io::ErrorKind::Other,
            format!("初始化无头渲染平台失败：{error}"),
        )
    })?;

    let ui = AppWindow::new()?;
    ui.set_dark_mode(options.dark);
    match options.view {
        View::Login => ui.set_logged_in(false),
        View::Shell => {
            ui.set_logged_in(true);
            ui.set_current_page(options.page);
        }
    }

    // 登出不渲染：直接读会话文件、调登出、删除后退出。
    if matches!(&options.action, RenderAction::Logout) {
        return logout_saved_session();
    }

    let mut service = match &options.action {
        RenderAction::Static => None,
        RenderAction::DemoLogin {
            server,
            username,
            password,
        } => demo_login(&ui, server, username, password)?,
        RenderAction::RestoreSession => restore_session(&ui)?,
        RenderAction::Logout => unreachable!("登出已在渲染前处理"),
    };

    if let Some(active) = service.as_mut() {
        ui.set_logged_in(true);
        // 写操作：命令行参数即确认（交互式 GUI 走确认对话框）。
        if let Some((id, enable)) = &options.plugin_toggle {
            match active.set_plugin_enabled(id, *enable) {
                Ok(()) => {
                    ui.global::<PanelState>().set_plugins_notice_bad(false);
                    ui.global::<PanelState>().set_plugins_notice(
                        format!("插件 {id} 已{}", if *enable { "启用" } else { "停用" }).into(),
                    );
                    println!("WRITE_PLUGIN_TOGGLE=ok id={id} enable={enable}");
                }
                Err(error) => {
                    let message = page_error(&error, "插件操作");
                    ui.global::<PanelState>().set_plugins_notice_bad(true);
                    ui.global::<PanelState>().set_plugins_notice(message.as_str().into());
                    println!(
                        "WRITE_PLUGIN_TOGGLE=err id={id} code={} message={}",
                        error.code,
                        sanitize(&error.user_message())
                    );
                }
            }
        }
        if let Some((id, version, package)) = &options.store_install {
            let result = match package {
                Some(path) => active.install_store_package(id, version, path),
                None => active.install_store_plugin(id, version),
            };
            match result {
                Ok(outcome) => {
                    let summary = outcome.summary();
                    ui.global::<PanelState>().set_store_notice_bad(false);
                    ui.global::<PanelState>().set_store_notice(summary.as_str().into());
                    println!(
                        "WRITE_STORE_INSTALL=ok id={id} version={version} SUMMARY={}",
                        sanitize(&summary)
                    );
                }
                Err(error) => {
                    let message = store_error(&error);
                    ui.global::<PanelState>().set_store_notice_bad(true);
                    ui.global::<PanelState>().set_store_notice(message.as_str().into());
                    println!(
                        "WRITE_STORE_INSTALL=err id={id} version={version} code={} message={}",
                        error.code,
                        sanitize(&error.user_message())
                    );
                }
            }
        }

        if let Some((id, enable)) = &options.render_confirm {
            if *enable {
                open_confirm(
                    &ui,
                    &format!("启用插件 {id}？"),
                    "启用后插件进程可能启动并占用服务器资源；操作会立即作用于服务器。",
                    "启用",
                    false,
                );
            } else {
                open_confirm(
                    &ui,
                    &format!("停用插件 {id}？"),
                    "停用会停止该插件进程，依赖它的页面与功能将不可用。",
                    "停用",
                    true,
                );
            }
        }
        ui.show()?;
        if options.all_pages {
            let mut failures: Vec<String> = Vec::new();
            for page in 0..=6 {
                ui.set_current_page(page);
                load_page_sync(&ui, active, page, options.logs_source.as_deref());
                if let Some(reason) = check_page(&ui, page) {
                    println!("PAGE_CHECK page={page} FAIL reason={reason}");
                    failures.push(format!("page {page}: {reason}"));
                } else {
                    println!("PAGE_CHECK page={page} OK");
                }
                render_frame(&window, &options, Some(page))?;
            }
            if !failures.is_empty() {
                return Err(invalid(&format!("页面断言失败：{}", failures.join("；"))).into());
            }
            return Ok(());
        }
        ui.set_current_page(options.page);
        load_page_sync(&ui, active, options.page, options.logs_source.as_deref());
    } else if !matches!(&options.action, RenderAction::Static) {
        // 登录失败：回到登录屏显示错误帧（--render-view shell 只在成功后生效）。
        ui.set_logged_in(false);
        ui.show()?;
    } else {
        ui.show()?;
    }

    render_frame(&window, &options, None)
}

/// 渲染一帧并写 PNG；`page` 非空时输出 `<stem>-pN.png`（--render-all-pages）。
fn render_frame(
    window: &MinimalSoftwareWindow,
    options: &RenderOptions,
    page: Option<i32>,
) -> Result<(), Box<dyn Error>> {
    window.set_size(slint::PhysicalSize::new(
        options.width as u32,
        options.height as u32,
    ));
    slint::platform::update_timers_and_animations();
    window.request_redraw();

    let mut buffer = vec![Rgb565Pixel::default(); options.width * options.height];
    let drawn = window.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, options.width);
    });
    if !drawn {
        return Err(invalid("没有产生重绘：窗口未请求绘制").into());
    }
    let nonzero = buffer.iter().filter(|pixel| pixel.0 != 0).count();
    if nonzero == 0 {
        return Err(invalid("渲染帧全黑（像素全零）").into());
    }

    let out = options
        .out
        .as_ref()
        .ok_or_else(|| invalid("缺少 --render-frame 输出路径"))?;
    let path = frame_path(out, page);
    write_png(&path, &buffer, options.width, options.height)?;
    println!(
        "FRAME_WRITTEN={}x{} PATH={} NONZERO_PIXELS={}/{} PAGE={}",
        options.width,
        options.height,
        path.display(),
        nonzero,
        options.width * options.height,
        page.map(|value| value.to_string()).unwrap_or_else(|| "-".to_string())
    );
    Ok(())
}

/// 多页渲染时的输出路径：`all.png` → `all-p3.png`。
fn frame_path(out: &Path, page: Option<i32>) -> PathBuf {
    match page {
        None => out.to_path_buf(),
        Some(index) => {
            let stem = out.file_stem().and_then(|value| value.to_str()).unwrap_or("frame");
            let name = format!("{stem}-p{index}.png");
            match out.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
                _ => PathBuf::from(name),
            }
        }
    }
}

/// 同步加载一页（无头取证模式；无事件循环，直接写 UI 全局状态）。
fn load_page_sync(
    ui: &AppWindow,
    service: &mut AuthService,
    page: i32,
    logs_source: Option<&str>,
) {
    if page == 4 {
        match service.fetch_log_sources() {
            Ok(data) => {
                apply_log_sources(&ui.global::<PanelState>(), &data);
                let pick = logs_source.map(str::to_string).or_else(|| {
                    data.sources
                        .iter()
                        .find(|source| source.readable)
                        .or_else(|| data.sources.first())
                        .map(|source| source.name.clone())
                });
                if let Some(name) = pick {
                    let lines = ui.global::<PanelState>().get_logs_limit().max(1) as usize;
                    match service.fetch_log_tail(&name, lines, "") {
                        Ok(tail) => {
                            ui.global::<PanelState>().set_logs_selected(name.into());
                            apply_log_tail(&ui.global::<PanelState>(), &tail);
                        }
                        Err(error) => set_page_error(
                            &ui.global::<PanelState>(),
                            4,
                            &page_error(&error, "日志页"),
                        ),
                    }
                }
            }
            Err(error) => {
                set_page_error(&ui.global::<PanelState>(), 4, &page_error(&error, "日志页"));
            }
        }
    } else {
        let outcome = run_task(service, &LoadTask::Page(page));
        apply_outcome(ui, outcome);
    }
    print_page_evidence(ui, page);
}

/// 逐页证据行：UI 全局状态回读值（脚本据此断言帧里是真实数据）。
fn print_page_evidence(ui: &AppWindow, page: i32) {
    let state = ui.global::<PanelState>();
    match page {
        0 => println!(
            "PAGE dashboard VERSION={} PLUGINS={} ALERTS={} CPU={} WARNINGS={}",
            state.get_kore_version(),
            state.get_plugin_count(),
            state.get_alert_count(),
            state.get_cpu_text(),
            sanitize(&state.get_overview_warnings())
        ),
        1 => println!(
            "PAGE plugins ROWS={} SUMMARY={} DETAIL_VISIBLE={} ERROR={}",
            state.get_plugin_rows().row_count(),
            sanitize(&state.get_plugins_summary()),
            state.get_plugin_detail_visible(),
            sanitize(&state.get_plugins_error())
        ),
        2 => println!(
            "PAGE store ROWS={} PRESETS={} SUMMARY={} ERROR={}",
            state.get_store_rows().row_count(),
            state.get_preset_rows().row_count(),
            sanitize(&state.get_store_summary()),
            sanitize(&state.get_store_error())
        ),
        3 => println!(
            "PAGE monitor CPU={} MEM={} DISK={} LOAD={} HISTORY={} NOTE={} ERROR={}",
            state.get_monitor_cpu_text(),
            state.get_monitor_mem_text(),
            state.get_monitor_disk_text(),
            state.get_monitor_load_text(),
            state.get_monitor_history_points(),
            sanitize(&state.get_monitor_note()),
            sanitize(&state.get_monitor_error())
        ),
        4 => println!(
            "PAGE logs SOURCES={} LINES={} SELECTED={} META={} ERROR={} MISSING={}",
            state.get_log_sources().row_count(),
            state.get_log_rows().row_count(),
            state.get_logs_selected(),
            sanitize(&state.get_logs_meta()),
            sanitize(&state.get_logs_error()),
            state.get_logs_plugin_missing()
        ),
        5 => println!(
            "PAGE settings AUTH={} EXPIRES={} ERROR={}",
            state.get_session_authenticated(),
            state.get_session_expires(),
            sanitize(&state.get_settings_error())
        ),
        6 => println!(
            "PAGE health VERSION={} CGROUP={} DEMOTION={} PLUGINS={} WARNINGS={} ERROR={}",
            state.get_health_version(),
            sanitize(&state.get_health_cgroup()),
            sanitize(&state.get_health_demotion()),
            sanitize(&state.get_health_plugins()),
            sanitize(&state.get_health_warnings()),
            sanitize(&state.get_health_error())
        ),
        _ => {}
    }
}

/// 逐页真实数据断言（--render-all-pages）：返回失败原因。
fn check_page(ui: &AppWindow, page: i32) -> Option<String> {
    let state = ui.global::<PanelState>();
    let (ok, reason) = match page {
        0 => (
            state.get_kore_version() != "—",
            "概览没有内核版本".to_string(),
        ),
        1 => (
            state.get_plugin_rows().row_count() > 0,
            "插件列表为空".to_string(),
        ),
        2 => (
            state.get_store_rows().row_count() > 0,
            "商店索引为空".to_string(),
        ),
        3 => (
            !state.get_monitor_note().is_empty(),
            "监控没有数据来源说明".to_string(),
        ),
        4 => (
            state.get_log_sources().row_count() > 0 && state.get_log_rows().row_count() > 0,
            "日志没有来源或没有日志行".to_string(),
        ),
        5 => (
            state.get_session_authenticated(),
            "设置页会话未认证".to_string(),
        ),
        6 => (
            state.get_health_version() != "—",
            "健康页没有内核版本".to_string(),
        ),
        _ => (true, String::new()),
    };
    if ok {
        None
    } else {
        Some(reason)
    }
}

/// 真实登录 → 契约校验 → 概览数据 → 写 UI；成功返回服务（供后续页面取证）。
fn demo_login(
    ui: &AppWindow,
    server: &str,
    username: &str,
    password: &str,
) -> Result<Option<AuthService>, Box<dyn Error>> {
    let store = SessionStore::from_env();
    set_server_label(ui, server);
    let mut service = AuthService::new(server, Some(store.clone()))?;
    println!("AUTH_SERVER={}", service.server());
    println!("AUTH_USER={username}");

    let outcome = service.login(username, password, "", "");
    println!("LOGIN_OK={}", if outcome.is_success() { 1 } else { 0 });
    println!("LOGIN_KIND={}", outcome.kind());
    println!("LOGIN_MESSAGE={}", sanitize(outcome.message()));
    if let Some(captcha) = outcome.captcha() {
        apply_captcha(ui, captcha);
        if let Some((width, height, rgba)) = captcha_pixels(captcha) {
            println!("CAPTCHA_IMAGE={width}x{height} RGBA_BYTES={}", rgba.len());
        }
        println!("CAPTCHA_QUESTION={}", sanitize(&captcha.question));
    }
    if let LoginOutcome::RateLimited { retry_after, .. } = &outcome {
        ui.global::<PanelState>().set_retry_after(*retry_after as i32);
    }
    if let LoginOutcome::OtpRequired { .. } | LoginOutcome::OtpInvalid { .. } = &outcome {
        ui.global::<PanelState>().set_otp_required(true);
    }
    if !outcome.is_success() {
        ui.global::<PanelState>()
            .set_login_error(outcome.message().into());
        println!(
            "DISPLAYED_LOGIN_ERROR={}",
            sanitize(&ui.global::<PanelState>().get_login_error())
        );
        return Ok(None);
    }

    ui.global::<PanelState>().set_logged_in(true);
    ui.global::<PanelState>()
        .set_account_label(username.into());
    set_server_label(ui, service.server());
    print_session_file(&store)?;

    let manifest = service.fetch_manifest()?;
    service.check_contract(&manifest).map_err(|message| invalid(&message))?;
    println!("MANIFEST_UI_CONTRACT={}", manifest.ui_contract);
    println!("MANIFEST_API_CONTRACT={}", manifest.api_contract);
    println!("MANIFEST_MIN_CLIENT={}", manifest.min_client_version);
    println!("MANIFEST_PAGES={}", manifest.pages);
    println!("MANIFEST_UNSUPPORTED={}", manifest.unsupported);
    ui.global::<PanelState>()
        .set_contract_summary(manifest_summary(&manifest).into());

    let overview = service.fetch_overview()?;
    print_overview(&overview);
    apply_overview_sync(ui, &overview);
    Ok(Some(service))
}

/// 用保存的会话恢复 → 概览；验证 0600 文件读取路径。
fn restore_session(ui: &AppWindow) -> Result<Option<AuthService>, Box<dyn Error>> {
    let store = SessionStore::from_env();
    let saved = auth::load_saved_session(&store)
        .map_err(|error| invalid(&error.user_message()))?
        .ok_or_else(|| invalid("没有已保存的会话：先运行一次 --demo-login（或正常 GUI 登录）"))?;
    print_session_file(&store)?;
    println!("RESTORE_ORIGIN={}", saved.origin);
    let mut service = AuthService::from_saved(&saved, Some(store.clone()))?;
    service
        .probe_session()
        .map_err(|error| invalid(&format!("会话无效：{}", error.user_message())))?;
    ui.global::<PanelState>().set_logged_in(true);
    ui.global::<PanelState>()
        .set_account_label(saved.username.as_str().into());
    set_server_label(ui, service.server());

    let manifest = service.fetch_manifest()?;
    service.check_contract(&manifest).map_err(|message| invalid(&message))?;
    println!("MANIFEST_UI_CONTRACT={}", manifest.ui_contract);
    ui.global::<PanelState>()
        .set_contract_summary(manifest_summary(&manifest).into());
    let overview = service.fetch_overview()?;
    print_overview(&overview);
    apply_overview_sync(ui, &overview);
    println!("RESTORE_OK=1");
    Ok(Some(service))
}

/// 用保存的会话登出并删除会话文件。
fn logout_saved_session() -> Result<(), Box<dyn Error>> {
    let store = SessionStore::from_env();
    let saved = auth::load_saved_session(&store)
        .map_err(|error| invalid(&error.user_message()))?
        .ok_or_else(|| invalid("没有已保存的会话可登出"))?;
    let mut service = AuthService::from_saved(&saved, Some(store.clone()))?;
    match service.logout() {
        Ok(()) => println!("LOGOUT_OK=1"),
        Err(error) => println!("LOGOUT_OK=0 LOGOUT_ERROR={}", sanitize(&error.user_message())),
    }
    println!("SESSION_FILE_EXISTS={}", if store.path().exists() { 1 } else { 0 });
    Ok(())
}

/// 打印会话文件路径与权限，供 VM 证据断言。
fn print_session_file(store: &SessionStore) -> Result<(), Box<dyn Error>> {
    println!("SESSION_FILE={}", store.path().display());
    if let Ok(metadata) = std::fs::symlink_metadata(store.path()) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            println!("SESSION_MODE={:o}", metadata.permissions().mode() & 0o777);
        }
        #[cfg(not(unix))]
        println!("SESSION_MODE=unknown");
    }
    Ok(())
}

/// 同步版概览写入（渲染模式，无事件循环）。
fn apply_overview_sync(ui: &AppWindow, overview: &Overview) {
    let state = ui.global::<PanelState>();
    fill_state(&state, overview);
    // 回读 UI 状态并打印，作为「帧里确实是这些值」的断言依据。
    println!("DISPLAYED_VERSION={}", state.get_kore_version());
    println!("DISPLAYED_PLUGIN_COUNT={}", state.get_plugin_count());
    println!("DISPLAYED_ALERT_COUNT={}", state.get_alert_count());
    println!("DISPLAYED_CPU={}", state.get_cpu_text());
    println!("DISPLAYED_MEMORY={}", state.get_memory_text());
    println!("DISPLAYED_DISK={}", state.get_disk_text());
    println!("DISPLAYED_LOAD={}", state.get_load_text());
    println!("DISPLAYED_UPTIME={}", state.get_uptime_text());
}

/// 打印概览数据，供 VM 脚本与 API JSON 对照。
fn print_overview(overview: &Overview) {
    println!("OVERVIEW_KORE_VERSION={}", overview.kore_version);
    println!("OVERVIEW_OS={} ARCH={}", overview.os, overview.arch);
    println!("OVERVIEW_KERNEL={}", overview.kernel);
    println!("OVERVIEW_PLUGIN_COUNT={}", overview.plugin_count);
    println!("OVERVIEW_ENABLED_PLUGINS={}", overview.enabled_plugins);
    println!("OVERVIEW_RESIDENT_PLUGINS={}", overview.resident_plugins);
    println!("OVERVIEW_ALERT_COUNT={}", overview.alert_count);
    println!("OVERVIEW_ALERT_UNREAD={}", overview.alert_unread);
    println!("OVERVIEW_CPU_PCT={:.2}", overview.cpu_pct);
    println!("OVERVIEW_RSS_KIB={}", overview.rss_kib);
    println!("OVERVIEW_DISK_USED_KIB={}", overview.disk_used_kib);
    println!("OVERVIEW_DISK_TOTAL_KIB={}", overview.disk_total_kib);
    println!("OVERVIEW_LOAD1={:.2}", overview.load1);
    println!("OVERVIEW_UPTIME_SEC={}", overview.uptime_sec);
    println!("OVERVIEW_WARNINGS={}", sanitize(&overview.warnings.join("；")));
}

fn apply_captcha(ui: &AppWindow, captcha: &CaptchaChallenge) {
    let state = ui.global::<PanelState>();
    state.set_captcha_required(true);
    state.set_captcha_question(captcha.question.as_str().into());
    if let Some(image) = captcha_to_image(captcha) {
        state.set_captcha_image(image);
    }
}

/// 把验证码 data URL 解码成 RGBA 像素；失败返回 None（UI 保留占位）。
fn captcha_pixels(captcha: &CaptchaChallenge) -> Option<(u32, u32, Vec<u8>)> {
    use base64::Engine;
    let encoded = captcha.image.split(',').nth(1)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    decode_png_rgba(&bytes).ok()
}

/// 在 UI 线程把 RGBA 字节构造成 Slint 图片。
fn rgba_image(width: u32, height: u32, rgba: &[u8]) -> slint::Image {
    let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(width, height);
    for (pixel, chunk) in buffer.make_mut_slice().iter_mut().zip(rgba.chunks_exact(4)) {
        *pixel = slint::Rgba8Pixel {
            r: chunk[0],
            g: chunk[1],
            b: chunk[2],
            a: chunk[3],
        };
    }
    slint::Image::from_rgba8(buffer)
}

/// 把 `data:image/png;base64,...` 解码成 Slint 图片；失败返回 None（UI 保留占位）。
fn captcha_to_image(captcha: &CaptchaChallenge) -> Option<slint::Image> {
    captcha_pixels(captcha).map(|(width, height, rgba)| rgba_image(width, height, &rgba))
}

/// PNG → RGBA8 原始像素（支持 8/16-bit 的灰度、灰度+alpha、RGB、RGBA 与 8-bit 调色板）。
fn decode_png_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let decoder = png::Decoder::new(bytes);
    let mut reader = decoder.read_info().map_err(|error| error.to_string())?;
    // 调色板与透明表挂在 Info 上；next_frame 需要 &mut reader，先克隆出来。
    let palette = reader.info().palette.clone();
    let transparency = reader.info().trns.clone();
    let mut raw = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut raw).map_err(|error| error.to_string())?;
    let data = &raw[..info.buffer_size()];
    let (width, height) = (info.width, info.height);

    let bits = match info.bit_depth {
        png::BitDepth::Eight => 8,
        png::BitDepth::Sixteen => 16,
        other => return Err(format!("不支持的 PNG 位深：{other:?}")),
    };
    let bytes_per_sample = (bits / 8) as usize;
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::Rgb => 3,
        png::ColorType::Indexed => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgba => 4,
    };
    let stride = channels * bytes_per_sample;
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for pixel in data.chunks_exact(stride) {
        // 16-bit 采样是大端，取高字节即可映射到 8 位。
        let sample = |index: usize| pixel[index * bytes_per_sample];
        match info.color_type {
            png::ColorType::Grayscale => {
                let value = sample(0);
                out.extend_from_slice(&[value, value, value, 255]);
            }
            png::ColorType::GrayscaleAlpha => {
                let value = sample(0);
                out.extend_from_slice(&[value, value, value, sample(1)]);
            }
            png::ColorType::Rgb => out.extend_from_slice(&[sample(0), sample(1), sample(2), 255]),
            png::ColorType::Rgba => out.extend_from_slice(&[
                sample(0),
                sample(1),
                sample(2),
                sample(3),
            ]),
            png::ColorType::Indexed => {
                let index = pixel[0] as usize;
                let palette = palette
                    .as_ref()
                    .ok_or_else(|| "调色板 PNG 缺少 palette".to_string())?;
                let alpha = transparency
                    .as_ref()
                    .and_then(|table| table.get(index).copied())
                    .unwrap_or(255);
                let base = index * 3;
                out.extend_from_slice(&[
                    palette[base],
                    palette[base + 1],
                    palette[base + 2],
                    alpha,
                ]);
            }
        }
    }
    Ok((width, height, out))
}

fn write_png(
    path: &Path,
    buffer: &[Rgb565Pixel],
    width: usize,
    height: usize,
) -> Result<(), Box<dyn Error>> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let file = std::fs::File::create(path)?;
    let writer = io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder.write_header()?;

    // 软件渲染器只提供 RGB565；展开成 8 位 RGB 后写 PNG。
    let mut rgb = Vec::with_capacity(width * height * 3);
    for pixel in buffer {
        let value = pixel.0;
        let r5 = ((value >> 11) & 0x1f) as u8;
        let g6 = ((value >> 5) & 0x3f) as u8;
        let b5 = (value & 0x1f) as u8;
        rgb.push((r5 << 3) | (r5 >> 2));
        rgb.push((g6 << 2) | (g6 >> 4));
        rgb.push((b5 << 3) | (b5 >> 2));
    }

    png_writer.write_image_data(&rgb)?;
    png_writer.finish()?;
    Ok(())
}
