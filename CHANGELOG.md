# Changelog

本文件记录本仓的版本变更。格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [SemVer](https://semver.org/lang/zh-CN/)。

## [Unreleased]

## [0.1.1] - 2026-12-24

### 变更

- 抬 `requires_kore` 上界至 `<0.3.0`，兼容内核 0.2.0；按 RELEASE.md §1 因 `info.json` 改变 dist sha 做 patch bump。

## [0.1.0] - 2026-12-23

### 新增

- L3 协议插件骨架（`kore.plugin.v1`，生命周期 `lazy`，`idle_timeout_s: 300`）。
- 方法面：`panel-desktop.manifest`、`panel-desktop.tokens`、`panel-desktop.messages`、
  `panel-desktop.config.get`、`panel-desktop.config.set`、`panel-desktop.health`、
  `panel-desktop.client.info`。
- `panel.ui.v1` 契约按版本 vendor 到 `contract/panel-ui/v1/`（`ia.json` / `unsupported.json` /
  `tokens.json` / `messages/zh-CN.json`），并以 `go:embed` 打入二进制；`manifest` / `health`
  返回契约文件原始字节的 sha256。
- `manifest` 返回桌面声明子集：7 页 + 登录 / 连接，38 页不支持（原因 + Web 回退 hash）。
- `messages` 返回中文主表的桌面页子集；`tokens` 返回全局设计令牌的显式模型。
- `panel-desktop.config.*` 只读写 `KORE_PLUGIN_DATA` 下的 `config.json`（0600，原子写），
  字段白名单为 `theme` / `density` / `default_page` / `servers`；**不接收、不保存**
  口令、会话 token 或私钥。
- `panel-desktop.client.info` 返回桌面 GUI 版本与各平台产物元数据；v1 产物表为空并说明原因。
- `make dist` 产出 `info.json` 首条目、含 `manifest.json` / `bin/panel-desktop` / `contract/` /
  `SHA256SUMS` 的可复现 tar.gz。
- 开源资产与 CI：MIT LICENSE、README、CONTRIBUTING、CODE_OF_CONDUCT、SECURITY、
  GitHub 手动触发 CI 与 Gitea 版本 tag 触发 CI。

### 说明

- Slint GUI 未随本切片交付；`client.info.artifacts` 因此为空数组（下一张卡实现 GUI 后登记）。
- `depth_level: production` 按 ADR-0081 §4.1.1 声明；故障注入（`tests/fault/`）与边界用例
  （`tests/boundary/`）尚未随本骨架交付，进商店前必须补齐（G-20）。

[Unreleased]: https://github.com/kore-pl/kore-plugin-panel-desktop/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/kore-pl/kore-plugin-panel-desktop/releases/tag/v0.1.0
