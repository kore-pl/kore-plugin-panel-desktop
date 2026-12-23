# kore-plugin-panel-desktop · 桌面管理面板

> kore 的桌面管理面板插件（id `panel-desktop`）：L3 协议插件（`kore.plugin.v1`），
> 向桌面 GUI 提供 [`panel.ui.v1`](https://github.com/kore-pl/kore/blob/main/spec/panel-ui/v1/README.md)
> 契约方法（manifest / tokens / messages / config / health / client.info）。
> Slint GUI 是同一仓库的后续切片，在用户会话运行；本仓当前切片只交付 Go 插件与仓库骨架。

- 协议：`kore.plugin.v1` · `requires_kore: >=0.1.20 <0.2.0` · 生命周期 `lazy`（`idle_timeout_s: 300`）
- 能力：只有自有能力 `panel-desktop:ui`；**不持有** 6 项特权能力、**不代理**任何管理 API、**不读写宿主文件**
- 依赖：只依赖 [`kore/pkg/pluginapi`](https://github.com/kore-pl/kore/tree/main/pkg/pluginapi) 与 Go 标准库
- 数据：面板偏好（主题 / 密度 / 默认页 / 服务器显示偏好）只写在 `KORE_PLUGIN_DATA` 指向的插件数据目录；**不存口令 / 会话 token / 私钥**（凭据属 GUI 的 OS 钥匙串，ADR-0081 Q4）

## 方法表

调用路径固定 `POST /api/v1/invoke/panel-desktop/<method>`，方法名一律带插件域前缀。

| 方法 | 用途 | 读写 | 结果 |
| --- | --- | --- | --- |
| `panel-desktop.manifest` | 契约版本、桌面页子集、不支持页、资产哈希 | 读 | `ui_contract` / `api_contract` / `min_client_version` / `pages[]` / `unsupported[]` / `tokens_hash` / `messages_hash` |
| `panel-desktop.tokens` | 设计令牌 | 读 | `panel.ui.v1` 的 `tokens.json` 显式模型（全局令牌，桌面子集 = 全集） |
| `panel-desktop.messages` | 文案表 | 读 | `{locale, entries:[{key,text}]}`（中文主表的桌面页子集，按 key 排序） |
| `panel-desktop.config.get` | 读面板偏好 | 读 | `{theme, density, default_page, servers[]}` |
| `panel-desktop.config.set` | 写面板偏好 | 写 | 合并后的完整偏好；空串 / 省略 `servers` = 保持，`servers: []` = 清空 |
| `panel-desktop.health` | 健康与版本 | 读 | 版本、契约版本、子集版本、资产哈希、就绪状态（不含密钥 / 路径） |
| `panel-desktop.client.info` | 桌面 GUI 版本与产物元数据 | 读 | `{plugin_id, latest_version, channel, requires_kore, min_plugin_version, artifacts[], note}` |

协议保留方法 `kore.hello` / `kore.ping` / `kore.reload` / `kore.shutdown` 由内核约定，不在上表。

### `client.info` 的 v1 口径

`artifacts[]` 每项形如 `{platform, download_url, sha256, size_bytes}`，是**仓库内静态表**
（`panel.go` 的 `desktopClientArtifacts`）。v1 尚未发布桌面 GUI 产物（Slint GUI 为下一张卡），
因此返回**空数组 + note 说明**：空数组是明确的「暂无产物」，不是错误，也不下载任何东西。
发布后逐条登记，并同步 `kore-plugins/index/panel-clients.json`（ADR-0081 OQ-8）。

## 桌面子集（`panel.ui.v1`）

桌面 v1 支持 **7 页 + 登录 / 服务器连接**，其余 **38 页**逐项声明不支持：

| 支持 | 页面 |
| --- | --- |
| 登录 / 连接 | 账号 + 口令 + 验证码挑战 + TOTP；多服务器分区（活动，不是 45 页 IA 中的页面） |
| 页面 | `dashboard` / `plugins` / `store` / `monitor` / `logs` / `settings` / `health` |

不支持的 38 页在 `manifest.unsupported[]` 里带 `reasons`（原因 id）、`reason_text`（人话原因）
与 `web_path`（Web 面板回退 hash 路由，如 `#/sites/sites?section=sites`）。GUI 必须显示原因与
「在 Web 面板中打开」，**不静默隐藏**。子集清单的唯一真源是 `contract/panel-ui/v1/unsupported.json`。

## 契约来源

`contract/panel-ui/v1/` 是 kore 仓 `spec/panel-ui/v1/` 的**按版本 vendor 副本**（ADR-0081 §4 Q3）：

| 文件 | 用途 | sha256 |
| --- | --- | --- |
| `ia.json` | 10 个一级导航 / 45 个页面 | `659c3974a46235b1cc2cf0d6854f9fe3970c4a0c67ef58031309e6185aa427f2` |
| `unsupported.json` | 桌面子集：7 页 + 登录，38 页不支持与 Web 回退 | `5efe6f55fd65789b1c05747c6d4e60a04632515aa6ab4761ec4ab4e08f0e0141` |
| `tokens.json` | 设计令牌（深浅两套） | `32dabe3a11f4c09e7221bfb5db028315f3c3c5aec32e377d385385197d675999` |
| `messages/zh-CN.json` | 中文主表 | `26b26fba18b2f096753c8ba81264e220be87d7498b92ae55a7a1855b07623c53` |

契约是唯一真源，**本仓副本只读**：改契约先改 `kore` 仓再重新 vendor。
`manifest` / `health` 返回的哈希是**契约文件原始字节**的 sha256，客户端据此做兼容检查。
`contract_test.go` 在 kore 源码可达时（`KORE_SPEC_DIR` 或同级 `../kore`）逐字节比对，漂移即失败。

## 构建与验证

| 命令 | 作用 |
| --- | --- |
| `make build` | 产出 `bin/panel-desktop`（`CGO_ENABLED=0` + `GOWORK=off` + `GOAMD64=v1` + `-trimpath -buildvcs=false -s -w`） |
| `make check` | gofmt（有输出即失败）→ `go vet` → `go test` → race 段（无 `tests/boundary` 时 SKIP） |
| `make race` | 只对 `./tests/boundary/...` 跑 `-race`；当前无边界用例 → SKIP |
| `make dist` | 打包 `dist/panel-desktop-0.1.0.tar.gz` + `.sha256`；包内首条目 `info.json`，含 `manifest.json` / `bin/panel-desktop` / `contract/` / `SHA256SUMS` |
| `make package` | 构建 `gui/`（`cargo build --release --locked`）并打包桌面 GUI：`dist/kore-panel-<版本>-<平台>.tar.gz` + `.sha256` |
| `make deb` | 构建 `gui/` 并生成 Debian/Ubuntu 安装包：`dist/kore-panel_<版本>_amd64.deb` + `.sha256`（需 `dpkg-deb`） |
| `make appimage` | 构建 `gui/` 并生成单文件 AppImage：`dist/kore-panel-<版本>-x86_64.AppImage` + `.sha256`（appimagetool 临时下载，不 vendor） |
| `make clean` | 删除 `bin/` / `dist/` / `go.work.sum` |

`make dist` 位级可复现：条目固定、mtime / owner / group / mode 归一、`gzip -9n`；同一源码连跑两次 sha256 必须一致。

开发期跨仓联调用 `go.work`（指向同级 `../kore/pkg/pluginapi`），**不提交**（G-17：`go.mod` 里没有任何跨仓 `replace`）。
需要显式使用 workspace 时给 Makefile 传 `GOWORK=<abs path>`（默认 `off`）。

## 桌面 GUI 分发与安装（`packaging/`）

`make package` 先在 `gui/` 里 `cargo build --release --locked`，再把 GUI 二进制、桌面条目、图标、安装/卸载脚本、`LICENSE` 与 `README.md` 打成**中性 tar.gz**（`.deb` / AppImage 见下两节）：

```text
dist/kore-panel-0.1.0-linux-x86_64.tar.gz
dist/kore-panel-0.1.0-linux-x86_64.tar.gz.sha256
```

版本取 `gui/Cargo.toml` 的 `version`，平台取 `uname -s` / `uname -m`（小写 `<os>-<arch>`）。包内结构：

```text
kore-panel-0.1.0-linux-x86_64/
├── kore-panel          # GUI 二进制（release，已 strip）
├── kore-panel.desktop  # 应用菜单条目 + kore-panel:// URL scheme 声明
├── kore-panel.svg      # 图标（hicolor scalable）
├── install.sh          # 用户级安装（幂等、失败回滚）
├── uninstall.sh        # 用户级卸载（幂等）
├── LICENSE
└── README.md
```

打包是确定性的：条目排序、mtime / owner / group / mode 归一、`gzip -9n`；同一源码连跑两次 sha256 一致。

### 安装 / 卸载（用户级，不需要 root）

```bash
tar -xzf kore-panel-0.1.0-linux-x86_64.tar.gz
cd kore-panel-0.1.0-linux-x86_64
./install.sh     # 重复执行安全；任一步失败自动回滚
./uninstall.sh   # 重复执行安全；只删自己装的文件
```

安装落点（尊重 `XDG_BIN_HOME` / `XDG_DATA_HOME`）：

| 文件 | 落点 |
| --- | --- |
| 可执行文件 | `~/.local/bin/kore-panel` |
| 菜单条目 | `~/.local/share/applications/kore-panel.desktop` |
| 图标 | `~/.local/share/icons/hicolor/scalable/apps/kore-panel.svg` |

不写 `/etc`、不建系统用户、不碰 kore 安装目录（G-31 精神）。

### `kore-panel://` URL scheme 注册

桌面条目声明 `MimeType=x-scheme-handler/kore-panel;` 与 `Exec=kore-panel %u`。`install.sh` 已执行注册；手工注册 / 排查：

```bash
# 指定默认处理程序
xdg-mime default kore-panel.desktop x-scheme-handler/kore-panel

# 让菜单数据库索引到桌面条目的 MimeType 声明
update-desktop-database ~/.local/share/applications

# 验证（期望输出 kore-panel.desktop）
xdg-mime query default x-scheme-handler/kore-panel
```

浏览器 / 主壳里的 `kore-panel://` 链接会由 OS 拉起已安装的 GUI。**当前 GUI 尚未解析 URL 参数**（深链参数处理是 GUI 后续切片），带参数启动会报「未知参数」；`Exec` 的 `%u` 已为后续接线预留。

### Debian / Ubuntu 安装包（`make deb`）

`packaging/deb/` 维护 deb 元数据（`DEBIAN/control.in`）与维护脚本（`postinst` / `prerm` / `postrm`）。`make deb` 先构建 GUI，再组装 staging 并用 `dpkg-deb --build --root-owner-group` 生成：

```text
dist/kore-panel_0.1.0_amd64.deb
dist/kore-panel_0.1.0_amd64.deb.sha256
```

安装布局：

| 文件 | 落点 |
| --- | --- |
| 可执行文件 | `/usr/bin/kore-panel` |
| 菜单条目 + URL scheme 声明 | `/usr/share/applications/kore-panel.desktop` |
| 图标 | `/usr/share/icons/hicolor/scalable/apps/kore-panel.svg` |
| 版权 / 说明 | `/usr/share/doc/kore-panel/{copyright,README}` |

`postinst` 刷新桌面数据库与图标缓存（`update-desktop-database` / `gtk-update-icon-cache`），并关联 `kore-panel://`；`prerm` / `postrm` 做反向清理。所有维护脚本幂等，工具缺失或失败都不阻断 dpkg。

```bash
sudo dpkg -i dist/kore-panel_0.1.0_amd64.deb
xdg-mime query default x-scheme-handler/kore-panel   # kore-panel.desktop
kore-panel --render-frame /tmp/frame.png
sudo dpkg -r kore-panel
```

打包是确定性的：staging 全量 mtime / mode 归一 + `SOURCE_DATE_EPOCH` + `dpkg-deb -Zxz`；同一源码连跑两次 sha256 一致。

### 单文件 AppImage（`make appimage`）

`packaging/appimage/` 维护 AppRun 入口与构建脚本。`make appimage` 先构建 GUI，再组装临时 AppDir，并用 `appimagetool` 生成单文件产物（appimagetool 只在构建时下载到临时目录，**不 vendor 进仓**）：

```text
dist/kore-panel-0.1.0-x86_64.AppImage
dist/kore-panel-0.1.0-x86_64.AppImage.sha256
```

AppDir 结构：

```text
AppDir/
├── AppRun                                  # 入口：exec usr/bin/kore-panel "$@"
├── kore-panel.desktop                      # 桌面条目（根，AppImage 规范要求）
├── kore-panel.svg                          # 图标（根）
├── kore-panel.png                          # 图标 PNG（.DirIcon 规范要求 PNG）
├── .DirIcon -> kore-panel.png
└── usr/
    ├── bin/kore-panel                      # GUI 二进制
    └── share/
        ├── applications/kore-panel.desktop
        └── icons/hicolor/scalable/apps/kore-panel.svg
```

使用（单文件、免安装、任意发行版可执行）：

```bash
chmod +x dist/kore-panel-0.1.0-x86_64.AppImage
./dist/kore-panel-0.1.0-x86_64.AppImage                      # 直接运行（需要 FUSE）
APPIMAGE_EXTRACT_AND_RUN=1 ./dist/kore-panel-0.1.0-x86_64.AppImage   # 无 FUSE 的机器
./dist/kore-panel-0.1.0-x86_64.AppImage --appimage-extract  # 解包检查 squashfs-root/
```

`appimagetool` 默认从 GitHub releases 的 `continuous` 通道下载，可用 `APPIMAGETOOL=/path` 指向已有副本（离线 / 受限网络）；它还会下载 type2 runtime，可用 `APPIMAGE_RUNTIME_FILE=/path/runtime-x86_64` 复用已下载的 runtime。可复现性：AppDir 条目 mtime 归一 + `mksquashfs -all-time` 固定，同一 appimagetool / runtime 下连跑两次 sha256 一致（已验证）；换 appimagetool 版本不保证一致。

## 目录

```text
kore-plugin-panel-desktop/
├── main.go / run.go / serve.go / handshake.go   # 协议进程：hello → 会话循环
├── methods.go / panel.go                        # 方法表与实现（含 client.info、偏好读写）
├── contract.go                                  # go:embed 契约 + 显式模型 + 子集/哈希
├── config.go / logger.go                        # 运行期配置与日志（stderr）
├── contract/panel-ui/v1/                        # kore 契约的 vendor 副本（只读）
├── packaging/                                   # 桌面 GUI 分发：desktop 条目 / 图标 / 安装卸载脚本 / deb / AppImage
├── scripts/package.sh                           # 确定性打包（make dist 调用）
├── info.json / manifest.json                    # 安装期声明 / 握手内嵌清单
├── Makefile                                     # build / dist / check / package / race / clean
└── *_test.go                                    # 契约、方法、配置、info.json 自检
```

## 边界

- 本插件是桌面 GUI 的契约与配置来源，不是第二个 `/api/v1/invoke`：任何跨插件聚合、代理、转发都不在方法表里（ADR-0081 §4.1.2、ADR-0050）。
- 管理操作由 GUI 以用户会话直接调用内核 API；插件看不到用户口令，也不参与认证（ADR-0081 Q4）。
- GUI 不是 L3 插件进程：它由用户启动（应用菜单 / 托盘），并注册 `kore-panel://` URL scheme（OQ-13 = A+B）。插件进程不拉起 GUI。
- 面板失败不影响主壳：插件 `lazy` 启动，空闲 300s 后退出。

<!-- oss:begin -->
## 开源与贡献

[![CI](https://github.com/kore-pl/kore-plugin-panel-desktop/actions/workflows/ci.yml/badge.svg)](https://github.com/kore-pl/kore-plugin-panel-desktop/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Go 1.26](https://img.shields.io/badge/Go-1.26-00ADD8?logo=go&logoColor=white)](go.mod)

本仓库是 **kore** 的 `桌面管理面板`（id `panel-desktop`），独立仓库、独立版本线、独立 CI：GitHub Actions 只手动触发（`workflow_dispatch`），按版本 tag 自动触发在 Gitea Actions（`.gitea/workflows/ci.yml`，push `v*` + 手动）。内核与协议见 [kore](https://github.com/kore-pl/kore)。

- **许可**：MIT（inbound = outbound，不要求 CLA）；提交用 `git commit -s` 签 DCO。
- **贡献**：[CONTRIBUTING.md](CONTRIBUTING.md)（构建、门禁、发版、边界）。
- **安全**：[SECURITY.md](SECURITY.md)——漏洞不要开公开 issue。
- **行为准则**：[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)。
- **兼容性**：`protocol: kore.plugin.v1` · `requires_kore: >=0.1.20 <0.2.0` · `lifecycle: lazy` · 深度等级 `production`。
- **验证方式**：本地 `make check` 优先（GitHub CI 只手动触发，Gitea CI 按版本 tag 触发；发布前 `make dist` 连跑两次核对 sha 一致）。
- **发布产物**：`make dist` → `dist/panel-desktop-0.1.0.tar.gz` + `.sha256`（位级可复现，连跑两次 sha 相同）。
- **相关仓库**：[索引 kore-plugins](https://github.com/kore-pl/kore-plugins) · [协议文档](https://github.com/kore-pl/kore/blob/main/docs/PLUGIN-PROTOCOL.md) · [SDK 指南](https://github.com/kore-pl/kore/blob/main/docs/PLUGIN-SDK.md)

<!-- oss:end -->
