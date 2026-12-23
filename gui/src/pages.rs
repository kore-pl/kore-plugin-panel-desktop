//! 桌面子集六个页面的数据层：只读聚合 + 两项已确认安全的写操作
//! （插件启用/停用、商店安装）。
//!
//! 所有请求都经 `AuthService` 的同一个 HTTP 客户端（会话 cookie + CSRF 双提交）。
//! 本模块只产出显式数据结构，不碰 Slint；UI 投影在 `main.rs`。

use serde_json::{json, Value};

use crate::api::ApiError;
use crate::auth::AuthService;

const PLUGINS: &str = "/api/v1/plugins";
const STORE_PLUGINS: &str = "/api/v1/store/plugins";
const STORE_PRESETS: &str = "/api/v1/store/presets";
const STORE_INSTALL: &str = "/api/v1/store/install";
const METRICS: &str = "/api/v1/system/metrics";
const SYSTEM_INFO: &str = "/api/v1/system/info";
const SESSION: &str = "/api/v1/auth/session";
const PASSWORD: &str = "/api/v1/auth/password";
const INVOKE_MONITOR: &str = "/api/v1/invoke/monitor/monitor.system";
const INVOKE_LOG_SOURCES: &str = "/api/v1/invoke/logs/logs.sources";
const INVOKE_LOG_TAIL: &str = "/api/v1/invoke/logs/logs.tail";

// ---------------------------------------------------------------------------
// 小工具：JSON 取值与人类可读格式
// ---------------------------------------------------------------------------

/// 取字符串字段；缺失 / 非字符串返回空串。
fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// 取数值字段（整数 / 浮点均可）；缺失返回 0。
fn number(value: &Value, key: &str) -> f64 {
    value.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// 取无符号整数字段；缺失返回 0。
fn uint(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// 取布尔字段；缺失返回 false。
fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// 数组字段的长度；缺失返回 0。
fn array_len(value: &Value, key: &str) -> usize {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0)
}

/// 数组字段里的字符串，用 `、` 连接；缺失返回空串。
fn join_strings(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("、")
        })
        .unwrap_or_default()
}

/// 对象字段的键，用 `、` 连接；缺失返回空串。
fn join_keys(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_object)
        .map(|map| map.keys().cloned().collect::<Vec<_>>().join("、"))
        .unwrap_or_default()
}

/// KiB → 人类可读（MiB / GiB）。
pub fn format_kib(kib: u64) -> String {
    if kib >= 1024 * 1024 {
        format!("{:.1} GiB", kib as f64 / (1024.0 * 1024.0))
    } else if kib >= 1024 {
        format!("{:.1} MiB", kib as f64 / 1024.0)
    } else {
        format!("{kib} KiB")
    }
}

/// 字节 → 人类可读。
pub fn format_bytes(bytes: i64) -> String {
    if bytes < 0 {
        return "—".to_string();
    }
    format_kib((bytes as u64) / 1024)
}

/// 秒 → 「N 天 N 小时 N 分」。
pub fn format_duration(seconds: u64) -> String {
    if seconds == 0 {
        return "—".to_string();
    }
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let minutes = (seconds % 3_600) / 60;
    if days > 0 {
        format!("{days} 天 {hours} 小时")
    } else if hours > 0 {
        format!("{hours} 小时 {minutes} 分")
    } else {
        format!("{minutes} 分")
    }
}

/// 自由文本进证据行前去掉控制字符与换行。
pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 把 0..=max 的数值序列映射成 100x40 viewbox 的折线路径（点数已在上游截断）。
/// 少于 2 个点无法成线，返回空串（UI 显示占位文案）。
pub fn polyline(values: &[f64], max: f64) -> String {
    const W: f64 = 100.0;
    const H: f64 = 40.0;
    if values.len() < 2 {
        return String::new();
    }
    let ceiling = if max > 0.0 { max } else { 100.0 };
    let step = W / (values.len() as f64 - 1.0);
    let mut path = String::new();
    for (index, value) in values.iter().enumerate() {
        let x = index as f64 * step;
        let y = H - (value.clamp(0.0, ceiling) / ceiling) * H;
        path.push_str(if index == 0 { "M" } else { " L" });
        path.push_str(&format!("{x:.1} {y:.1}"));
    }
    path
}

/// 统一把「插件方法不可用」翻译成可操作的人话。
fn invoke_hint(error: &ApiError, plugin: &str) -> String {
    if error.status == 404 || error.code == "E_NOTFOUND" {
        format!(
            "{plugin} 插件未安装或未启用。请在「插件」页安装并启用后再试；内核基础指标仍可用。"
        )
    } else if error.is_unauthorized() {
        "会话已失效，请重新登录。".to_string()
    } else if error.code == "E_UNSUPPORTED" {
        format!("{plugin} 插件当前版本不支持该功能，请升级插件或改用 Web 面板。")
    } else {
        format!("{plugin} 插件调用失败：{}", error.user_message())
    }
}

// ---------------------------------------------------------------------------
// 插件页
// ---------------------------------------------------------------------------

/// 已安装插件的一行（GET /api/v1/plugins）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginItem {
    pub id: String,
    pub name: String,
    pub version: String,
    pub latest: String,
    pub state: String,
    pub lifecycle: String,
    pub depth: String,
    pub enabled: bool,
    pub pid: i32,
    pub restarts: i32,
    pub crashes: i32,
    pub update: bool,
    pub privileged: bool,
}

impl PluginItem {
    fn from_json(value: &Value) -> Self {
        Self {
            id: text(value, "id"),
            name: text(value, "name"),
            version: text(value, "version"),
            latest: text(value, "latest_version"),
            state: text(value, "state"),
            lifecycle: text(value, "lifecycle"),
            depth: text(value, "depth_level"),
            enabled: flag(value, "enabled"),
            pid: uint(value, "pid") as i32,
            restarts: uint(value, "restarts") as i32,
            crashes: uint(value, "crashes") as i32,
            update: flag(value, "update_available"),
            privileged: flag(value, "requires_root") || array_len(value, "root_actions") > 0,
        }
    }

    /// 按名称 / id 过滤（大小写不敏感）。
    pub fn matches(&self, filter: &str) -> bool {
        let needle = filter.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return true;
        }
        self.name.to_ascii_lowercase().contains(&needle)
            || self.id.to_ascii_lowercase().contains(&needle)
    }
}

/// 插件页的一次完整读取。
#[derive(Debug, Clone, Default)]
pub struct PluginsData {
    pub items: Vec<PluginItem>,
    pub enabled: usize,
    pub running: usize,
    pub updates: usize,
}

impl PluginsData {
    /// 过滤后的条目（不改原始数据）。
    pub fn filtered(&self, filter: &str) -> Vec<PluginItem> {
        self.items
            .iter()
            .filter(|item| item.matches(filter))
            .cloned()
            .collect()
    }

    /// 列表摘要文案。
    pub fn summary(&self) -> String {
        format!(
            "共 {} 个插件 · 启用 {} · 运行中 {} · 可升级 {}",
            self.items.len(),
            self.enabled,
            self.running,
            self.updates
        )
    }
}

/// 插件详情（GET /api/v1/plugins/{id}，只读字段）。
#[derive(Debug, Clone, Default)]
pub struct PluginDetail {
    pub id: String,
    pub name: String,
    pub version: String,
    pub state: String,
    pub desired: String,
    pub lifecycle: String,
    pub depth: String,
    pub enabled: bool,
    pub pid: i32,
    pub restarts: i32,
    pub crashes: i32,
    pub granted: String,
    pub method_caps: String,
    pub root_actions: usize,
    pub requires_root: bool,
}

impl PluginDetail {
    fn from_json(value: &Value) -> Self {
        Self {
            id: text(value, "id"),
            name: text(value, "name"),
            version: text(value, "version"),
            state: text(value, "state"),
            desired: text(value, "desired"),
            lifecycle: text(value, "lifecycle"),
            depth: text(value, "depth_level"),
            enabled: flag(value, "enabled"),
            pid: uint(value, "pid") as i32,
            restarts: uint(value, "restarts") as i32,
            crashes: uint(value, "crashes") as i32,
            granted: {
                let joined = join_strings(value, "granted_capabilities");
                if joined.is_empty() {
                    "（无记录）".to_string()
                } else {
                    joined
                }
            },
            method_caps: {
                let joined = join_keys(value, "method_capabilities");
                if joined.is_empty() {
                    "（无）".to_string()
                } else {
                    joined
                }
            },
            root_actions: array_len(value, "root_actions"),
            requires_root: flag(value, "requires_root"),
        }
    }

    /// 提权摘要。
    pub fn root_summary(&self) -> String {
        if !self.requires_root && self.root_actions == 0 {
            "不需要提权".to_string()
        } else {
            format!(
                "需要 root · {} 个动作{}",
                self.root_actions,
                if self.requires_root { "" } else { "（仅声明动作）" }
            )
        }
    }
}

impl AuthService {
    /// GET /api/v1/plugins → 插件页数据。
    pub fn fetch_plugins(&mut self) -> Result<PluginsData, ApiError> {
        let value = self.http().get(PLUGINS)?;
        let items = value
            .get("plugins")
            .and_then(Value::as_array)
            .map(|rows| rows.iter().map(PluginItem::from_json).collect::<Vec<_>>())
            .unwrap_or_default();
        let mut data = PluginsData::default();
        data.enabled = items.iter().filter(|item| item.enabled).count();
        data.running = items
            .iter()
            .filter(|item| matches!(item.state.as_str(), "ready" | "starting" | "draining"))
            .count();
        data.updates = items.iter().filter(|item| item.update).count();
        data.items = items;
        Ok(data)
    }

    /// GET /api/v1/plugins/{id} → 详情。
    pub fn fetch_plugin_detail(&mut self, id: &str) -> Result<PluginDetail, ApiError> {
        let value = self.http().get(&format!("{PLUGINS}/{id}"))?;
        Ok(PluginDetail::from_json(&value))
    }

    /// POST /api/v1/plugins/{id}/enable|disable（写操作：调用方必须先确认）。
    pub fn set_plugin_enabled(&mut self, id: &str, enable: bool) -> Result<(), ApiError> {
        let action = if enable { "enable" } else { "disable" };
        self.http()
            .post_json(&format!("{PLUGINS}/{id}/{action}"), &json!({}))?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 商店页
// ---------------------------------------------------------------------------

/// 商店索引的一条。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoreItem {
    pub id: String,
    pub name: String,
    pub version: String,
    pub depth: String,
    pub lifecycle: String,
    pub size: String,
    pub installed: bool,
    pub installed_version: String,
    pub update: bool,
}

impl StoreItem {
    /// 按名称 / id 过滤。
    pub fn matches(&self, filter: &str) -> bool {
        let needle = filter.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return true;
        }
        self.name.to_ascii_lowercase().contains(&needle)
            || self.id.to_ascii_lowercase().contains(&needle)
    }
}

/// 预设元数据。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresetItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub count: usize,
    pub out_of_box: bool,
}

/// 商店页的一次完整读取；部分端点失败只记 warnings。
#[derive(Debug, Clone, Default)]
pub struct StoreData {
    pub plugins: Vec<StoreItem>,
    pub presets: Vec<PresetItem>,
    pub warnings: Vec<String>,
}

impl StoreData {
    /// 过滤后的商店条目。
    pub fn filtered(&self, filter: &str) -> Vec<StoreItem> {
        self.plugins
            .iter()
            .filter(|item| item.matches(filter))
            .cloned()
            .collect()
    }

    /// 摘要文案。
    pub fn summary(&self) -> String {
        format!(
            "索引 {} 个插件 · {} 个预设{}",
            self.plugins.len(),
            self.presets.len(),
            if self.warnings.is_empty() {
                String::new()
            } else {
                format!(" · {}", self.warnings.join("；"))
            }
        )
    }
}

/// 安装结果（POST /api/v1/store/install 的同步响应 + 可选任务查询）。
#[derive(Debug, Clone, Default)]
pub struct InstallOutcome {
    pub message: String,
    pub reload: String,
    pub enabled: bool,
    pub hint: String,
    pub job_id: String,
    pub job_state: String,
    pub progress_note: String,
}

impl InstallOutcome {
    /// 面向用户的一行结果。
    pub fn summary(&self) -> String {
        let mut parts = vec![self.message.clone()];
        if !self.reload.is_empty() {
            parts.push(format!("重载：{}", self.reload));
        }
        parts.push(if self.enabled {
            "已启用".to_string()
        } else {
            "安装后未启用，需要到插件页启用".to_string()
        });
        if !self.hint.is_empty() {
            parts.push(self.hint.clone());
        }
        if !self.job_state.is_empty() {
            parts.push(format!("任务状态：{}", self.job_state));
        }
        if !self.progress_note.is_empty() {
            parts.push(self.progress_note.clone());
        }
        parts.join(" · ")
    }
}

impl AuthService {
    /// GET /api/v1/store/plugins + /presets + 已装插件（用于「已安装」标记）。
    pub fn fetch_store(&mut self) -> Result<StoreData, ApiError> {
        let index = self.http().get(STORE_PLUGINS)?;
        let installed = match self.http().get(PLUGINS) {
            Ok(value) => value
                .get("plugins")
                .and_then(Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .map(|row| (text(row, "id"), text(row, "version")))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let mut data = StoreData::default();
        for entry in index
            .get("plugins")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let id = text(&entry, "id");
            let version = text(&entry, "version");
            let installed_version = installed
                .iter()
                .find(|(plugin, _)| plugin == &id)
                .map(|(_, ver)| ver.clone())
                .unwrap_or_default();
            data.plugins.push(StoreItem {
                id,
                name: text(&entry, "name"),
                version: version.clone(),
                depth: text(&entry, "depth_level"),
                lifecycle: text(&entry, "lifecycle"),
                size: format_bytes(uint(&entry, "size_bytes") as i64),
                installed: !installed_version.is_empty(),
                update: !installed_version.is_empty() && installed_version != version,
                installed_version,
            });
        }
        match self.http().get(STORE_PRESETS) {
            Ok(value) => {
                for preset in value
                    .get("presets")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    data.presets.push(PresetItem {
                        id: text(&preset, "id"),
                        name: text(&preset, "name"),
                        description: text(&preset, "description"),
                        count: array_len(&preset, "plugins"),
                        out_of_box: flag(&preset, "out_of_box"),
                    });
                }
            }
            Err(error) => data
                .warnings
                .push(format!("预设不可用：{}", error.user_message())),
        }
        Ok(data)
    }

    /// POST /api/v1/store/install {id,version,package_path}（本地包；写操作，调用方先确认）。
    /// 离线场景使用：包仍由 installer 校验摘要与清单。
    pub fn install_store_package(
        &mut self,
        id: &str,
        version: &str,
        package_path: &str,
    ) -> Result<InstallOutcome, ApiError> {
        let value = self.http().post_json(
            STORE_INSTALL,
            &json!({"id": id, "version": version, "package_path": package_path}),
        )?;
        Ok(self.install_outcome_from(value, id, version))
    }

    /// POST /api/v1/store/install {id,version,download:true}（写操作：调用方必须先确认）。
    ///
    /// 安装是同步 HTTP 请求：响应返回前 UI 显示「正在安装」；响应带任务 id 时再查一次
    /// `GET /api/v1/store/jobs/{id}`，该接口未实现（501）时如实降级为同步结果。
    pub fn install_store_plugin(
        &mut self,
        id: &str,
        version: &str,
    ) -> Result<InstallOutcome, ApiError> {
        let value = self.http().post_json(
            STORE_INSTALL,
            &json!({"id": id, "version": version, "download": true}),
        )?;
        let mut outcome = self.install_outcome_from(value, id, version);
        if !outcome.job_id.is_empty() {
            match self.http().get(&format!("/api/v1/store/jobs/{}", outcome.job_id)) {
                Ok(job) => {
                    outcome.job_state = text(&job, "state");
                }
                Err(error) => {
                    outcome.progress_note = format!(
                        "任务进度接口不可用（{}），已按同步安装结果显示。",
                        error.code
                    );
                }
            }
        }
        Ok(outcome)
    }
}

impl AuthService {
    /// 安装响应 → 结果视图（同步任务字段 + 可选任务查询）。
    fn install_outcome_from(&mut self, value: Value, id: &str, version: &str) -> InstallOutcome {
        let mut outcome = InstallOutcome {
            message: {
                let message = text(&value, "message");
                if message.is_empty() {
                    format!("{id} {version} 安装完成")
                } else {
                    message
                }
            },
            reload: text(&value, "reload"),
            enabled: flag(&value, "enabled"),
            hint: text(&value, "hint"),
            job_id: text(&value, "id"),
            job_state: text(&value, "state"),
            progress_note: String::new(),
        };
        if !outcome.job_id.is_empty() {
            match self.http().get(&format!("/api/v1/store/jobs/{}", outcome.job_id)) {
                Ok(job) => outcome.job_state = text(&job, "state"),
                Err(error) => {
                    outcome.progress_note = format!(
                        "任务进度接口不可用（{}），已按同步安装结果显示。",
                        error.code
                    );
                }
            }
        }
        outcome
    }
}

// ---------------------------------------------------------------------------
// 监控页
// ---------------------------------------------------------------------------

/// 监控页数据：内核 metrics 为主，monitor 插件补充历史曲线。
#[derive(Debug, Clone, Default)]
pub struct MonitorData {
    pub cpu_pct: f64,
    pub mem_pct: f64,
    pub mem_text: String,
    pub disk_pct: f64,
    pub disk_text: String,
    pub load1: f64,
    pub load5: f64,
    pub load15: f64,
    pub uptime_sec: u64,
    pub cores: u64,
    pub rss_kib: u64,
    pub goroutines: u64,
    pub fds: u64,
    pub cpu_path: String,
    pub mem_path: String,
    pub history_points: usize,
    pub note: String,
}

impl MonitorData {
    /// 负载明细。
    pub fn load_detail(&self) -> String {
        format!("{:.2} / {:.2} / {:.2}", self.load1, self.load5, self.load15)
    }
}

impl AuthService {
    /// GET /api/v1/system/metrics + invoke monitor.system（插件可用时）。
    ///
    /// 两个来源都失败才返回错误；单源失败写进 note，页面仍展示已有数据。
    pub fn fetch_monitor(&mut self) -> Result<MonitorData, ApiError> {
        let metrics = self.http().get(METRICS);
        let system = self
            .http()
            .post_json(INVOKE_MONITOR, &json!({"history_points": 60}));
        let mut data = MonitorData::default();
        let mut notes: Vec<String> = Vec::new();
        match (&metrics, &system) {
            (Err(error), Err(_)) => return Err(error.clone()),
            _ => {}
        }
        match metrics {
            Ok(value) => {
                data.cpu_pct = number(&value, "cpu_pct");
                data.rss_kib = uint(&value, "rss_kib");
                data.goroutines = uint(&value, "goroutines");
                data.fds = uint(&value, "fds");
                data.uptime_sec = uint(&value, "uptime_sec");
                data.load1 = number(&value, "load1");
                let used = uint(&value, "disk_used_kib");
                let total = uint(&value, "disk_total_kib");
                data.disk_pct = if total == 0 {
                    0.0
                } else {
                    used as f64 / total as f64 * 100.0
                };
                data.disk_text = format!("{} / {}", format_kib(used), format_kib(total));
                data.mem_text = format!("RSS {}", format_kib(data.rss_kib));
            }
            Err(error) => notes.push(format!("内核指标不可用：{}", error.user_message())),
        }
        match system {
            Ok(value) => {
                let cpu = value.get("cpu").cloned().unwrap_or(Value::Null);
                let memory = value.get("memory").cloned().unwrap_or(Value::Null);
                let load = value.get("load").cloned().unwrap_or(Value::Null);
                let uptime = value.get("uptime").cloned().unwrap_or(Value::Null);
                let history = value.get("history").cloned().unwrap_or(Value::Null);
                let plugin_cpu = number(&cpu, "usage_percent");
                if plugin_cpu > 0.0 || data.cpu_pct == 0.0 {
                    data.cpu_pct = plugin_cpu;
                }
                data.cores = uint(&cpu, "cores");
                data.mem_pct = number(&memory, "used_percent");
                let used_human = text(&memory, "used_human");
                let total_human = text(&memory, "total_human");
                if !used_human.is_empty() {
                    data.mem_text = format!("{used_human} / {total_human}");
                }
                if number(&load, "load1") > 0.0 {
                    data.load1 = number(&load, "load1");
                }
                data.load5 = number(&load, "load5");
                data.load15 = number(&load, "load15");
                if uint(&uptime, "uptime_s") > 0 {
                    data.uptime_sec = uint(&uptime, "uptime_s");
                }
                let root = value
                    .get("disks")
                    .and_then(Value::as_array)
                    .and_then(|disks| {
                        disks
                            .iter()
                            .find(|disk| text(disk, "mount") == "/")
                            .or_else(|| disks.first())
                    });
                if let Some(disk) = root {
                    data.disk_pct = number(disk, "used_percent");
                    let used = text(disk, "used_human");
                    let total = text(disk, "total_human");
                    if !used.is_empty() {
                        data.disk_text = format!("{used} / {total}");
                    }
                }
                let cpu_history = number_array(&history, "cpu_percent");
                let mem_history = number_array(&history, "memory_percent");
                data.history_points = cpu_history.len().min(60);
                let cpu_capped = cap(&cpu_history, 60);
                let mem_capped = cap(&mem_history, 60);
                data.cpu_path = polyline(&cpu_capped, 100.0);
                data.mem_path = polyline(&mem_capped, 100.0);
            }
            Err(error) => notes.push(invoke_hint(&error, "monitor")),
        }
        if !notes.is_empty() {
            data.note = notes.join("；");
        } else {
            data.note = "数据来源：内核 metrics + monitor 插件".to_string();
        }
        Ok(data)
    }
}

/// 数值数组字段（过滤非数值项）。
fn number_array(value: &Value, key: &str) -> Vec<f64> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default()
}

/// 只保留末尾 `limit` 个点。
fn cap(values: &[f64], limit: usize) -> Vec<f64> {
    if values.len() <= limit {
        values.to_vec()
    } else {
        values[values.len() - limit..].to_vec()
    }
}

// ---------------------------------------------------------------------------
// 日志页
// ---------------------------------------------------------------------------

/// 一个日志来源。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LogSource {
    pub name: String,
    pub file: String,
    pub kind: String,
    pub readable: bool,
    pub size_bytes: i64,
}

impl LogSource {
    /// 大小文案。
    pub fn size_text(&self) -> String {
        format_bytes(self.size_bytes)
    }
}

/// 一行日志。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LogLine {
    pub text: String,
    pub time: String,
    pub level: String,
}

/// logs.tail 的结果摘要。
#[derive(Debug, Clone, Default)]
pub struct LogsTailData {
    pub source: String,
    pub entries: Vec<LogLine>,
    pub requested: usize,
    pub position: i64,
    pub scanned_bytes: i64,
    pub truncated: bool,
    pub line_truncated: bool,
}

impl LogsTailData {
    /// 结果摘要。
    pub fn summary(&self) -> String {
        format!(
            "{} · 返回 {} / 请求 {} 行 · 扫描 {} · 偏移 {}{}{}",
            self.source,
            self.entries.len(),
            self.requested,
            format_bytes(self.scanned_bytes),
            self.position,
            if self.truncated { " · 已截断" } else { "" },
            if self.line_truncated { " · 单行超长已截断" } else { "" }
        )
    }
}

/// 日志页初始化结果：插件缺失时 sources 为空且 plugin_missing=true。
#[derive(Debug, Clone, Default)]
pub struct LogsSourcesData {
    pub sources: Vec<LogSource>,
    pub plugin_missing: bool,
    pub note: String,
}

impl AuthService {
    /// 读 /api/v1/plugins 判断 logs 插件是否已安装且启用。
    pub fn logs_plugin_ready(&mut self) -> Result<bool, ApiError> {
        let value = self.http().get(PLUGINS)?;
        let ready = value
            .get("plugins")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter().any(|row| {
                    text(row, "id") == "logs" && flag(row, "enabled")
                })
            })
            .unwrap_or(false);
        Ok(ready)
    }

    /// invoke logs.sources（只读）。
    pub fn fetch_log_sources(&mut self) -> Result<LogsSourcesData, ApiError> {
        let mut data = LogsSourcesData::default();
        if !self.logs_plugin_ready()? {
            data.plugin_missing = true;
            data.note = "logs 插件未安装或未启用".to_string();
            return Ok(data);
        }
        let value = self.http().post_json(INVOKE_LOG_SOURCES, &json!({}))?;
        data.sources = value
            .get("sources")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .map(|row| LogSource {
                        name: text(row, "name"),
                        file: text(row, "file"),
                        kind: text(row, "type"),
                        readable: flag(row, "readable"),
                        size_bytes: uint(row, "size_bytes") as i64,
                    })
                    .collect()
            })
            .unwrap_or_default();
        data.note = format!("{} 个来源", data.sources.len());
        Ok(data)
    }

    /// invoke logs.tail（只读；keyword 为空表示不过滤）。
    pub fn fetch_log_tail(
        &mut self,
        source: &str,
        lines: usize,
        keyword: &str,
    ) -> Result<LogsTailData, ApiError> {
        let value = self.http().post_json(
            INVOKE_LOG_TAIL,
            &json!({"source": source, "lines": lines, "keyword": keyword}),
        )?;
        Ok(LogsTailData {
            source: text(&value, "source"),
            entries: value
                .get("entries")
                .and_then(Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .map(|row| LogLine {
                            text: text(row, "text"),
                            time: text(row, "time"),
                            level: text(row, "level"),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            requested: uint(&value, "requested") as usize,
            position: value.get("position").and_then(Value::as_i64).unwrap_or(0),
            scanned_bytes: value.get("scanned_bytes").and_then(Value::as_i64).unwrap_or(0),
            truncated: flag(&value, "truncated"),
            line_truncated: flag(&value, "line_truncated"),
        })
    }
}

// ---------------------------------------------------------------------------
// 设置页 / 健康页
// ---------------------------------------------------------------------------

/// 会话信息（GET /api/v1/auth/session）。
#[derive(Debug, Clone, Default)]
pub struct SessionInfo {
    pub authenticated: bool,
    pub expires_at: String,
}

/// 健康页数据（system/info + plugins）。
#[derive(Debug, Clone, Default)]
pub struct HealthData {
    pub version: String,
    pub os: String,
    pub os_version: String,
    pub arch: String,
    pub kernel: String,
    pub cgroup: String,
    pub delegation: bool,
    pub systemd: bool,
    pub selinux: String,
    pub apparmor: bool,
    pub fs_type: String,
    pub demotion_enabled: bool,
    pub demotion_uid: i64,
    pub demotion_reason: String,
    pub supervisor_resident: u64,
    pub supervisor_max: u64,
    pub lazy_slots: u64,
    pub restarts: u64,
    pub state_dir: String,
    pub run_dir: String,
    pub log_dir: String,
    pub index_dir: String,
    pub plugin_dir: String,
    pub plugins_total: usize,
    pub plugins_enabled: usize,
    pub plugins_running: usize,
    pub plugins_failed: usize,
    pub warnings: Vec<String>,
}

impl HealthData {
    /// 操作系统一行。
    pub fn os_text(&self) -> String {
        if self.os_version.is_empty() {
            format!("{} / {}", self.os, self.arch)
        } else {
            format!("{} {} / {}", self.os, self.os_version, self.arch)
        }
    }

    /// cgroup 一行。
    pub fn cgroup_text(&self) -> String {
        format!(
            "{} · 委派{}",
            if self.cgroup.is_empty() { "未知" } else { &self.cgroup },
            if self.delegation { "可写" } else { "不可写" }
        )
    }

    /// 安全模块一行。
    pub fn security_text(&self) -> String {
        format!(
            "SELinux {} · AppArmor {} · systemd {}",
            if self.selinux.is_empty() { "未知" } else { &self.selinux },
            if self.apparmor { "可用" } else { "不可用" },
            if self.systemd { "可用" } else { "不可用" }
        )
    }

    /// 降权一行。
    pub fn demotion_text(&self) -> String {
        if self.demotion_enabled {
            "已生效".to_string()
        } else {
            "未生效（降级运行）".to_string()
        }
    }

    /// supervisor 一行。
    pub fn supervisor_text(&self) -> String {
        format!(
            "常驻 {} / 上限 {} · lazy 槽 {} · 重启 {}",
            self.supervisor_resident, self.supervisor_max, self.lazy_slots, self.restarts
        )
    }

    /// 插件健康一行。
    pub fn plugins_text(&self) -> String {
        format!(
            "共 {} · 启用 {} · 运行 {} · 异常 {}",
            self.plugins_total, self.plugins_enabled, self.plugins_running, self.plugins_failed
        )
    }

    /// 运行期路径一行。
    pub fn paths_text(&self) -> String {
        format!(
            "state={} · run={} · log={} · index={} · plugins={}",
            self.state_dir, self.run_dir, self.log_dir, self.index_dir, self.plugin_dir
        )
    }
}

impl AuthService {
    /// GET /api/v1/auth/session。
    pub fn fetch_session(&mut self) -> Result<SessionInfo, ApiError> {
        let value = self.http().get(SESSION)?;
        Ok(SessionInfo {
            authenticated: flag(&value, "authenticated"),
            expires_at: {
                let expires = text(&value, "expires_at");
                if expires.is_empty() {
                    "未知（服务端未返回）".to_string()
                } else {
                    expires
                }
            },
        })
    }

    /// POST /api/v1/auth/password {username,current_password,new_password}。
    /// 成功后服务端吊销全部会话，调用方必须回到登录页。
    pub fn change_password(
        &mut self,
        username: &str,
        current: &str,
        new_password: &str,
    ) -> Result<(), ApiError> {
        self.http().post_json(
            PASSWORD,
            &json!({
                "username": username,
                "current_password": current,
                "new_password": new_password,
            }),
        )?;
        Ok(())
    }

    /// GET /api/v1/system/info + /api/v1/plugins → 健康页。
    pub fn fetch_health(&mut self) -> Result<HealthData, ApiError> {
        let info = self.http().get(SYSTEM_INFO)?;
        let mut data = HealthData {
            version: text(&info, "version"),
            os: text(&info, "os"),
            os_version: text(&info, "os_version"),
            arch: text(&info, "arch"),
            kernel: text(&info, "kernel"),
            cgroup: text(&info, "cgroup_mode"),
            delegation: flag(&info, "delegation"),
            systemd: flag(&info, "systemd"),
            selinux: text(&info, "selinux"),
            apparmor: flag(&info, "apparmor"),
            fs_type: text(&info, "fs_type"),
            ..HealthData::default()
        };
        if let Some(demotion) = info.get("demotion") {
            data.demotion_enabled = flag(demotion, "enabled");
            data.demotion_uid = demotion.get("kernel_uid").and_then(Value::as_i64).unwrap_or(0);
            data.demotion_reason = text(demotion, "reason");
        }
        if let Some(supervisor) = info.get("supervisor") {
            data.supervisor_resident = uint(supervisor, "resident");
            data.supervisor_max = uint(supervisor, "resident_max");
            data.lazy_slots = uint(supervisor, "lazy_slots");
            data.restarts = uint(supervisor, "restarts");
        }
        if let Some(paths) = info.get("paths") {
            data.state_dir = text(paths, "state_dir");
            data.run_dir = text(paths, "run_dir");
            data.log_dir = text(paths, "log_dir");
            data.index_dir = text(paths, "index_dir");
            data.plugin_dir = text(paths, "plugin_dir");
        }
        data.warnings = info
            .get("warnings")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        match self.http().get(PLUGINS) {
            Ok(value) => {
                let rows = value
                    .get("plugins")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                data.plugins_total = rows.len();
                data.plugins_enabled = rows.iter().filter(|row| flag(row, "enabled")).count();
                data.plugins_running = rows
                    .iter()
                    .filter(|row| {
                        matches!(
                            text(row, "state").as_str(),
                            "ready" | "starting" | "draining"
                        )
                    })
                    .count();
                data.plugins_failed = rows
                    .iter()
                    .filter(|row| {
                        matches!(text(row, "state").as_str(), "failed" | "crashed" | "backoff")
                            || uint(row, "crashes") > 0
                    })
                    .count();
            }
            Err(error) => data
                .warnings
                .push(format!("插件健康摘要不可用：{}", error.user_message())),
        }
        Ok(data)
    }
}

// ---------------------------------------------------------------------------
// 通用：把接口错误翻成页面级「白话 + 怎么办」
// ---------------------------------------------------------------------------

/// 页面级错误文案：区分会话过期、未启用、未安装与普通失败。
pub fn page_error(error: &ApiError, page: &str) -> String {
    if error.is_unauthorized() {
        return "登录会话已过期。请重新登录后再打开本页。".to_string();
    }
    match error.code.as_str() {
        "E_UNSUPPORTED" => format!(
            "{page}所用的接口在当前版本未启用：{}。请升级 kore，或改用 Web 面板。",
            error.user_message()
        ),
        "E_NOTFOUND" => format!(
            "{page}所需插件或接口不存在：{}。请先在插件页安装并启用对应插件。",
            error.user_message()
        ),
        "E_NETWORK" | "E_TIMEOUT" => format!(
            "无法连接服务器：{}。请确认服务器地址、kore 是否在运行、本机网络是否可达。",
            error.user_message()
        ),
        "E_FORBIDDEN" => format!("没有权限：{}。请用管理员会话，或到 Web 面板检查授权。", error.user_message()),
        _ => format!("{page}加载失败：{}", error.user_message()),
    }
}

/// 商店索引错误可附带「索引未配置」的提示。
pub fn store_error(error: &ApiError) -> String {
    let base = page_error(error, "商店");
    if error.code == "E_UNSUPPORTED" {
        format!("{base}（商店后端由 kore 配置的索引提供）")
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polyline_scales_and_caps() {
        assert_eq!(polyline(&[], 100.0), "");
        assert_eq!(polyline(&[50.0], 100.0), "");
        let path = polyline(&[0.0, 50.0, 100.0], 100.0);
        assert!(path.starts_with("M0.0 40.0"));
        assert!(path.contains("L50.0 20.0"));
        assert!(path.ends_with("L100.0 0.0"));
    }

    #[test]
    fn format_helpers_are_stable() {
        assert_eq!(format_kib(512), "512 KiB");
        assert_eq!(format_kib(2048), "2.0 MiB");
        assert_eq!(format_kib(3 * 1024 * 1024), "3.0 GiB");
        assert_eq!(format_duration(0), "—");
        assert_eq!(format_duration(90), "1 分");
        assert_eq!(format_duration(3_700), "1 小时 1 分");
    }

    #[test]
    fn plugin_filter_matches_name_and_id() {
        let item = PluginItem {
            id: "panel-desktop".into(),
            name: "桌面管理面板".into(),
            ..PluginItem::default()
        };
        assert!(item.matches(""));
        assert!(item.matches("桌面"));
        assert!(item.matches("PANEL"));
        assert!(!item.matches("logs"));
    }

    #[test]
    fn sanitize_strips_controls() {
        assert_eq!(sanitize("a\nb\tc"), "a b c");
    }
}
