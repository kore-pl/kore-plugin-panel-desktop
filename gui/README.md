# kore 桌面管理面板 GUI（Slint）

`kore-plugin-panel-desktop` 的桌面表现层：Rust + [Slint](https://slint.dev/) 1.19.1，
纯 Slint 组件（不引 Material ZIP，OQ-9 未决），设计令牌来自
`kore/spec/panel-ui/v1/tokens.json`。

本卡范围：**登录 + 概览页真实数据**。登录直接复用 kore Web 登录
（账号 + 口令 + 验证码挑战 + TOTP），会话 cookie 持久化到 0600 文件；
概览页读取 `/api/v1/system/info`、`/api/v1/plugins`、`/api/v1/alerts`、
`/api/v1/system/metrics`。其余页面仍是下一张卡的占位骨架。

## 结构

```text
gui/
├── Cargo.toml          # slint 1.19.1 + ureq/serde_json/base64/png
├── build.rs            # 编译 ui/main.slint
├── src/
│   ├── main.rs         # GUI 入口、后台登录线程、--render-frame 取证模式
│   ├── api.rs          # 阻塞 HTTP 封装：cookie jar、CSRF、错误归一化、超时
│   ├── auth.rs         # 登录挑战、登出、manifest 契约校验、概览数据
│   └── session.rs      # kore_session/kore_csrf 的 0600 文件持久化
└── ui/
    ├── state.slint     # 全局运行期状态（Rust 读写）
    ├── tokens.slint    # 设计令牌（唯一允许出现颜色字面量的文件）
    ├── components.slint# 图标、字段、按钮、导航项等基础组件
    ├── login.slint     # 登录屏（服务器 / 账号 / 口令 / 验证码 / 二次验证）
    ├── pages.slint     # 7 个桌面支持页；概览页已接真实数据
    ├── shell.slint     # 顶栏 + 侧边导航 + 内容区 + 账户菜单
    └── main.slint      # AppWindow：登录屏 / 主壳切换
```

## 认证与会话（ADR-0081 Q4）

- 登录：`POST /api/v1/auth/login {username,password,captcha_id,captcha_answer,otp}`。
- `428 E_CAPTCHA_REQUIRED` / `401 E_CAPTCHA_INVALID` → `GET /api/v1/auth/captcha`
  取图并在登录屏显示，重新提交。
- `401` 且文案含「验证码」→ 首次口令错误，展开验证码。
- `E_2FA_REQUIRED` / `E_2FA_INVALID` → 显示二次验证码输入框。
- `429` → 只显示 `Retry-After` 倒计时，**绝不自动重试**。
- 成功后保存 `kore_session` + `kore_csrf`；写请求带 `X-Kore-CSRF`（值 = `kore_csrf` cookie）。
- 桌面 cookie 存 `$XDG_CONFIG_HOME/kore/panel-desktop/session.json`（0600，读取时校验权限）。
  **钥匙串（OS keychain）本卡未接**：VM 内无 secret service，按 ADR-0081 允许的
  0600 文件兜底实现；登录屏底部有明确提示。
- 远程连接：客户端只做 HTTPS（rustls）；v1 本机优先，远程走 HTTPS 反代 / 隧道。

## 构建与运行

Linux 需要 Slint 的系统依赖（Ubuntu 24.04）：

```bash
sudo apt-get install -y gcc libfontconfig1-dev libxkbcommon-dev libwayland-dev \
  wayland-protocols libgl1-mesa-dev libegl1-mesa-dev fonts-noto-cjk
cargo build --release
cargo run --release
```

无显示环境（CI / 临时 VM）渲染一帧 PNG：

```bash
# 纯静态帧（不联网）
./target/release/kore-panel-desktop --render-frame /tmp/frame.png
./target/release/kore-panel-desktop --render-frame /tmp/frame-390.png --render-size 390x844 --render-view shell --render-page 3

# 对真实实例登录后渲染概览（口令只走环境变量）
KORE_PANEL_PASSWORD='***' ./target/release/kore-panel-desktop \
  --render-frame /tmp/login.png --demo-login --server http://127.0.0.1:18897

# 用已保存的 0600 会话恢复并渲染概览
./target/release/kore-panel-desktop --render-frame /tmp/restored.png --restore-session

# 登出并删除会话文件
./target/release/kore-panel-desktop --logout
```

渲染走 Slint 官方 `MinimalSoftwareWindow` + 软件渲染器，不需要 Wayland / X11 显示会话；
正常 GUI 模式只启用 Wayland 后端（项目硬约束）。

CLI：`--render-frame <out.png>`、`--render-size <宽>x<高>`、`--render-view <login|shell>`、
`--render-page <0-6>`、`--render-theme <dark|light>`、`--server <url>`、`--demo-login`、
`--login-user <name>`、`--restore-session`、`--logout`、`-h/--help`。

## 令牌

`ui/tokens.slint` 是 `kore/spec/panel-ui/v1/tokens.json` 的手工投影：颜色（深 / 浅两套）、
间距、字号、圆角、顶栏 / 行高 / 触控尺寸、动效时长。除该文件外，任何 `.slint` 不得出现颜色字面量。

生成器（`tokens.json` -> `tokens.slint`）尚未落地；令牌变更时必须同步真源与本文件。

## 依赖

只引入轻量栈：`ureq`（阻塞 HTTP + rustls）、`serde` / `serde_json`、`base64`，
以及已有的 `png`。**不引 tokio / reqwest。**

## 明确未做

- 钥匙串（OS keychain）、多服务器分区、URL scheme / 托盘启动。
- TOTP 的真实成功路径（本卡只接 UI 与错误分支；VM 未开启 2FA）。
- 远程 HTTPS 的真实反代连接（只验证 http 回环）。
- 输入法（IME）、无障碍（a11y）运行时验证、多平台构建。
- 除概览外的页面数据（插件 / 商店 / 监控 / 日志 / 设置 / 健康）。
- Material 组件库（OQ-9 未决）。
