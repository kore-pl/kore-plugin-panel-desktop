# kore 桌面管理面板 GUI（Slint）

`kore-plugin-panel-desktop` 的桌面表现层：Rust + [Slint](https://slint.dev/) 1.19.1，
纯 Slint 组件（不引 Material ZIP，OQ-9 未决），设计令牌来自
`kore/spec/panel-ui/v1/tokens.json`。

本卡范围：**登录 + 概览 + ADR-0081 桌面 v1 子集其余六页**（插件 / 商店 / 监控 / 日志 / 设置 / 健康），
全部接真实 API。登录直接复用 kore Web 登录（账号 + 口令 + 验证码挑战 + TOTP），
会话 cookie 持久化到 0600 文件；写操作只有两项：插件启用/停用与商店安装，均先弹确认框。

## 页面与数据源

| 页 | 数据源 | 写操作 |
| --- | --- | --- |
| 概览 | `GET /api/v1/system/info`、`/plugins`、`/alerts`、`/system/metrics` | 无 |
| 插件 | `GET /api/v1/plugins`、`GET /api/v1/plugins/{id}` | `POST /api/v1/plugins/{id}/enable` / `disable`（确认后） |
| 商店 | `GET /api/v1/store/plugins`、`/store/presets`、`/plugins`（已安装标记） | `POST /api/v1/store/install`（确认后；`download=true` 或本地 `package_path`） |
| 监控 | `GET /api/v1/system/metrics` + `POST /api/v1/invoke/monitor/monitor.system` | 无 |
| 日志 | `POST /api/v1/invoke/logs/logs.sources`、`logs.tail` | 无 |
| 设置 | `GET /api/v1/auth/session`、`POST /api/v1/auth/password`、`POST /api/v1/auth/logout` | 改密 / 登出 |
| 健康 | `GET /api/v1/system/info` + `/plugins` | 无 |

每页都有加载 / 空 / 错误（白话 + 怎么办）/ 插件未装或未启用态；错误 401 统一回登录页。
2FA 与会话设备管理不在桌面子集内，设置页明确写「暂不支持，请去 Web 面板」。

## 结构

```text
gui/
├── Cargo.toml          # slint 1.19.1 + ureq/serde_json/base64/png
├── build.rs            # 编译 ui/main.slint
├── src/
│   ├── main.rs         # GUI 入口、后台工作线程、--render-frame 取证模式
│   ├── api.rs          # 阻塞 HTTP 封装：cookie jar、CSRF、错误归一化、超时、客户端分叉
│   ├── auth.rs         # 登录挑战、登出、manifest 契约校验、概览数据
│   ├── pages.rs        # 六页数据层：插件/商店/监控/日志/设置/健康 + 格式化
│   ├── prefs.rs        # 主题偏好的本机 0600 持久化
│   └── session.rs      # kore_session/kore_csrf 的 0600 文件持久化
└── ui/
    ├── state.slint     # 全局运行期状态与行模型（Rust 读写）
    ├── tokens.slint    # 设计令牌（唯一允许出现颜色字面量的文件）
    ├── components.slint# 图标、字段、按钮、导航项等基础组件
    ├── login.slint     # 登录屏（服务器 / 账号 / 口令 / 验证码 / 二次验证）
    ├── pages.slint     # 7 个桌面支持页（全部接真实数据）
    ├── shell.slint     # 顶栏 + 侧边导航 + 内容区 + 账户菜单 + 确认框
    └── main.slint      # AppWindow：登录屏 / 主壳切换
```

## 线程与取消

- 所有 HTTP 请求都在后台线程；UI 线程只做属性赋值（`invoke_from_event_loop`）。
- 页面读取在工作线程之外再开独立线程，各自持有同一 origin / cookie 快照的 HTTP 客户端。
- 切页时共享 epoch 自增；过期线程的结果**直接丢弃**，不写入 UI（同步阻塞的 socket 本身
  无法中断，但旧页数据永远不会覆盖新页）。

## 构建与运行

Linux 需要 Slint 的系统依赖（Ubuntu 24.04）：

```bash
sudo apt-get install -y gcc libfontconfig1-dev libxkbcommon-dev libwayland-dev \
  wayland-protocols libgl1-mesa-dev libegl1-mesa-dev fonts-noto-cjk
cargo build --release
cargo run --release
```

无显示环境（CI / 临时 VM）渲染帧 PNG：

```bash
# 纯静态帧（不联网）
./target/release/kore-panel-desktop --render-frame /tmp/frame.png
./target/release/kore-panel-desktop --render-frame /tmp/frame-390.png --render-size 390x844 --render-view shell --render-page 3

# 对真实实例登录，逐页加载并渲染 7 帧（/tmp/all-p0.png … all-p6.png）
KORE_PANEL_PASSWORD='***' ./target/release/kore-panel-desktop \
  --render-frame /tmp/all.png --render-all-pages --server http://127.0.0.1:8787 --demo-login

# 用已保存的 0600 会话恢复并渲染单页
./target/release/kore-panel-desktop --render-frame /tmp/store.png --restore-session --render-page 2

# 日志空态 / 错误态取证（--logs-source 选来源）
./target/release/kore-panel-desktop --render-frame /tmp/logs-empty.png --restore-session --render-page 4 --logs-source empty

# 只打开写操作确认框（不执行）
./target/release/kore-panel-desktop --render-frame /tmp/confirm.png --restore-session --render-page 1 --render-confirm echo:off

# 写操作取证（命令行参数即确认；交互式 GUI 走确认框）
./target/release/kore-panel-desktop --render-frame /tmp/toggle.png --restore-session --render-page 1 --plugin-toggle echo:off
./target/release/kore-panel-desktop --render-frame /tmp/install.png --restore-session --render-page 2 --store-install echo@0.1.7@/tmp/echo-0.1.7.tar.gz

# 登出并删除会话文件
./target/release/kore-panel-desktop --logout
```

渲染走 Slint 官方 `MinimalSoftwareWindow` + 软件渲染器，不需要 Wayland / X11 显示会话；
正常 GUI 模式只启用 Wayland 后端（项目硬约束）。

CLI：`--render-frame <out.png>`、`--render-size <宽>x<高>`、`--render-view <login|shell>`、
`--render-page <0-6>`、`--render-all-pages`、`--render-theme <dark|light>`、`--server <url>`、
`--demo-login`、`--login-user <name>`、`--restore-session`、`--logout`、`--logs-source <name>`、
`--render-confirm <id:on|off>`、`--plugin-toggle <id:on|off>`、`--store-install <id>@<ver>[@<本地包>]`、
`-h/--help`。

## 令牌

`ui/tokens.slint` 是 `kore/spec/panel-ui/v1/tokens.json` 的手工投影：颜色（深 / 浅两套）、
间距、字号、圆角、顶栏 / 行高 / 触控尺寸、动效时长。除该文件外，任何 `.slint` 不得出现颜色字面量。

生成器（`tokens.json` -> `tokens.slint`）尚未落地；令牌变更时必须同步真源与本文件。

## 依赖

只引入轻量栈：`ureq`（阻塞 HTTP + rustls）、`serde` / `serde_json`、`base64`，
以及已有的 `png`。**不引 tokio / reqwest。**

## 明确未做

- 钥匙串（OS keychain）、多服务器分区、URL scheme / 托盘启动。
- TOTP 的真实成功路径（只接 UI 与错误分支）。
- 远程 HTTPS 的真实反代连接（只验证 http 回环）。
- 输入法（IME）、无障碍（a11y）运行时验证、多平台构建。
- 2FA 管理、会话设备管理（设置页明确提示去 Web 面板）。
- 商店安装的 SSE 进度流：`/store/jobs/{id}` 未实现时降级为同步安装结果。
- Material 组件库（OQ-9 未决）。
