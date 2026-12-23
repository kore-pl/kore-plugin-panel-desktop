# kore 桌面管理面板 GUI（Slint 骨架）

`kore-plugin-panel-desktop` 的桌面表现层：Rust + [Slint](https://slint.dev/) 1.19.1，
纯 Slint 组件（不引 Material ZIP，OQ-9 未决），设计令牌来自
`kore/spec/panel-ui/v1/tokens.json`。

本卡只交付**可构建、可渲染的 UI 骨架**：不接 HTTP、不做认证、不读写钥匙串。

## 结构

```text
gui/
├── Cargo.toml          # slint / slint-build 1.19.1，release 体积达标配置
├── build.rs            # 编译 ui/main.slint
├── src/main.rs         # GUI 入口 + --render-frame 无头取证模式
└── ui/
    ├── tokens.slint    # 设计令牌（唯一允许出现颜色字面量的文件）
    ├── components.slint# 图标、字段、按钮、导航项等基础组件
    ├── login.slint     # 登录屏（服务器 / 账号 / 口令 / 验证码 / 二次验证）
    ├── pages.slint     # 7 个桌面支持页的占位骨架
    ├── shell.slint     # 顶栏 + 侧边导航 + 内容区 + 账户菜单
    └── main.slint      # AppWindow：登录屏 / 主壳切换
```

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
cargo run --release -- --render-frame /tmp/frame.png
cargo run --release -- --render-frame /tmp/frame-390.png --render-size 390x844 --render-view shell --render-page 3
```

渲染走 Slint 官方 `MinimalSoftwareWindow` + 软件渲染器，不需要 Wayland / X11 显示会话；
正常 GUI 模式只启用 Wayland 后端（项目硬约束）。

## 令牌

`ui/tokens.slint` 是 `kore/spec/panel-ui/v1/tokens.json` 的手工投影：颜色（深 / 浅两套）、
间距、字号、圆角、顶栏 / 行高 / 触控尺寸、动效时长。除该文件外，任何 `.slint` 不得出现颜色字面量。

生成器（`tokens.json` -> `tokens.slint`）尚未落地；令牌变更时必须同步真源与本文件。

## 明确未做

- HTTP / 会话 / CSRF / 验证码 / TOTP 的真实调用（登录按钮只做本地空口令校验后切主壳）。
- 钥匙串、多服务器分区、URL scheme 启动。
- 输入法（IME）、无障碍（a11y）运行时验证、多平台构建。
- Material 组件库（OQ-9 未决）。
