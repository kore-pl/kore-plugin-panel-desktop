# kore-plugin-panel-desktop 构建入口：build / dist / check / package / deb / race / clean。
#
# 位级可复现（dist）：同一源码在任意干净 clone、任意 umask 下重打包，sha256 必须一致。
# 手段：条目固定 + 全量归一（排序 / mtime / owner / group / mode）+ gzip -9n。
SHELL := /bin/bash

ID := panel-desktop
BIN := bin/$(ID)
DIST := dist
VERSION := $(shell sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' info.json | head -n 1)
PACKAGE := $(DIST)/$(ID)-$(VERSION).tar.gz

# 默认 GOWORK=off 隔离开发者本地 go.work；VM / 跨仓联调可显式传 GOWORK=<abs path>。
GOWORK ?= off

.PHONY: build dist check package deb appimage gui-build race clean

# 静态构建：G-16 兼容性基线（CGO_ENABLED=0 + GOWORK 隔离 + GOAMD64=v1 + trimpath + -s -w）。
build:
	CGO_ENABLED=0 GOWORK=$(GOWORK) GOAMD64=v1 go build -trimpath -buildvcs=false -ldflags="-s -w" -o $(BIN) .

# 确定性打包：info.json（回填 size_bytes）+ manifest.json + bin/<id> + contract/ + SHA256SUMS。
dist: build
	@bash scripts/package.sh

# 门禁：gofmt（有输出即失败）→ go vet → go test → race 段。
check:
	@out="$$(gofmt -l .)"; if [ -n "$$out" ]; then echo "gofmt 需要格式化："; echo "$$out"; exit 1; fi; echo "gofmt: clean"
	GOWORK=$(GOWORK) go vet ./...
	GOWORK=$(GOWORK) go test -timeout 200s ./...
	@$(MAKE) --no-print-directory race

# ---- 桌面 GUI 分发产物（packaging/，中性 tar.gz）----
# 版本取自 gui/Cargo.toml；平台 = uname 的 <os>-<arch>；产物 dist/kore-panel-<版本>-<平台>.tar.gz + .sha256。
# 可复现：条目排序、mtime/owner/group/mode 归一、gzip -9n；同一源码连跑两次 sha256 必须一致。
GUI_DIR := gui
GUI_BIN := $(GUI_DIR)/target/release/kore-panel-desktop
GUI_VERSION := $(shell sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' $(GUI_DIR)/Cargo.toml | head -n 1)
GUI_PLATFORM ?= $(shell uname -s | tr '[:upper:]' '[:lower:]')-$(shell uname -m)
GUI_PKG_NAME := kore-panel-$(GUI_VERSION)-$(GUI_PLATFORM)
GUI_STAGE := $(DIST)/$(GUI_PKG_NAME)
PACKAGE_EPOCH ?= 1700000000

gui-build:
	@echo "== 构建桌面 GUI（$(GUI_DIR)，release，版本 $(GUI_VERSION)）=="
	cd $(GUI_DIR) && cargo build --release --locked

package: gui-build
	@test -x $(GUI_BIN) || { echo "缺少 GUI 二进制：$(GUI_BIN)"; exit 1; }
	@echo "== 暂存分发包内容 =="
	rm -rf $(GUI_STAGE) && mkdir -p $(GUI_STAGE)
	install -m 755 $(GUI_BIN) $(GUI_STAGE)/kore-panel
	install -m 644 packaging/kore-panel.desktop $(GUI_STAGE)/
	install -m 644 packaging/kore-panel.svg $(GUI_STAGE)/
	install -m 755 packaging/install.sh $(GUI_STAGE)/
	install -m 755 packaging/uninstall.sh $(GUI_STAGE)/
	install -m 644 LICENSE $(GUI_STAGE)/
	install -m 644 README.md $(GUI_STAGE)/
	@echo "== 确定性打包（排序 / mtime / owner / mode 归一 + gzip -9n）=="
	find $(GUI_STAGE) -exec touch -d @$(PACKAGE_EPOCH) {} +
	chmod 755 $(GUI_STAGE)
	tar --sort=name --mtime=@$(PACKAGE_EPOCH) --owner=0 --group=0 --numeric-owner -C $(DIST) -cf - $(GUI_PKG_NAME) | gzip -9n > $(GUI_STAGE).tar.gz
	cd $(DIST) && sha256sum $(GUI_PKG_NAME).tar.gz > $(GUI_PKG_NAME).tar.gz.sha256
	@echo "== 产物 =="
	@cat $(GUI_STAGE).tar.gz.sha256
	@ls -l $(GUI_STAGE).tar.gz
	rm -rf $(GUI_STAGE)

# ---- Debian/Ubuntu .deb 安装包（packaging/deb/）----
# 版本取 gui/Cargo.toml；产物 dist/kore-panel_<版本>_amd64.deb + .sha256。
# 可复现：staging 全量 mtime/mode 归一 + SOURCE_DATE_EPOCH + dpkg-deb -Zxz（单线程定级）。
# Depends 按 GUI 实际动态库核对（VM 内 ldd + dpkg -S，见 packaging/deb/DEBIAN/control.in）。
DEB_ARCH := amd64
DEB_STAGE := $(DIST)/deb/kore-panel
DEB_FILE := $(DIST)/kore-panel_$(GUI_VERSION)_$(DEB_ARCH).deb
DEB_EPOCH ?= 1700000000

deb: gui-build
	@test -x $(GUI_BIN) || { echo "缺少 GUI 二进制：$(GUI_BIN)"; exit 1; }
	@echo "== 组装 deb staging（$(DEB_STAGE)）=="
	mkdir -p $(DIST)
	rm -rf $(DIST)/deb && mkdir -p $(DEB_STAGE)/DEBIAN
	install -D -m 755 $(GUI_BIN) $(DEB_STAGE)/usr/bin/kore-panel
	install -D -m 644 packaging/kore-panel.desktop $(DEB_STAGE)/usr/share/applications/kore-panel.desktop
	install -D -m 644 packaging/kore-panel.svg $(DEB_STAGE)/usr/share/icons/hicolor/scalable/apps/kore-panel.svg
	install -D -m 644 packaging/deb/copyright $(DEB_STAGE)/usr/share/doc/kore-panel/copyright
	install -D -m 644 README.md $(DEB_STAGE)/usr/share/doc/kore-panel/README
	install -m 755 packaging/deb/DEBIAN/postinst $(DEB_STAGE)/DEBIAN/postinst
	install -m 755 packaging/deb/DEBIAN/prerm $(DEB_STAGE)/DEBIAN/prerm
	install -m 755 packaging/deb/DEBIAN/postrm $(DEB_STAGE)/DEBIAN/postrm
	@echo "== 生成 DEBIAN/control =="
	@installed_size=$$(find $(DEB_STAGE)/usr -type f -printf '%s\n' | awk '{s+=$$1} END {print int((s+1023)/1024)}'); \
	sed -e 's|@VERSION@|$(GUI_VERSION)|' -e "s|@INSTALLED_SIZE@|$$installed_size|" \
	    packaging/deb/DEBIAN/control.in > $(DEB_STAGE)/DEBIAN/control
	chmod 644 $(DEB_STAGE)/DEBIAN/control
	@echo "== 归一 mtime / mode（确定性）=="
	find $(DEB_STAGE) -type d -exec chmod 755 {} +
	find $(DEB_STAGE) -type f -exec chmod 644 {} +
	chmod 755 $(DEB_STAGE)/usr/bin/kore-panel $(DEB_STAGE)/DEBIAN/postinst $(DEB_STAGE)/DEBIAN/prerm $(DEB_STAGE)/DEBIAN/postrm
	find $(DEB_STAGE) -exec touch -h -d @$(DEB_EPOCH) {} +
	@echo "== dpkg-deb 构建（SOURCE_DATE_EPOCH=$(DEB_EPOCH)，xz，root:root）=="
	SOURCE_DATE_EPOCH=$(DEB_EPOCH) dpkg-deb --build --root-owner-group -Zxz -z6 $(DEB_STAGE) $(DEB_FILE)
	cd $(DIST) && sha256sum $(notdir $(DEB_FILE)) > $(notdir $(DEB_FILE)).sha256
	@echo "== 产物 =="
	@cat $(DEB_FILE).sha256
	@ls -l $(DEB_FILE)
	rm -rf $(DIST)/deb

# ---- AppImage 单文件分发（packaging/appimage/）----
# 版本取 gui/Cargo.toml；产物 dist/kore-panel-<版本>-<架构>.AppImage + .sha256。
# appimagetool 由构建脚本临时下载，不 vendor 进仓；无 FUSE 时自动用 --appimage-extract-and-run。
APPIMAGE_ARCH ?= x86_64
APPIMAGE_FILE := $(DIST)/kore-panel-$(GUI_VERSION)-$(APPIMAGE_ARCH).AppImage

appimage: gui-build
	APPIMAGE_ARCH=$(APPIMAGE_ARCH) bash packaging/appimage/build.sh
	cd $(DIST) && sha256sum $(notdir $(APPIMAGE_FILE)) > $(notdir $(APPIMAGE_FILE)).sha256
	@echo "== 产物 =="
	@cat $(APPIMAGE_FILE).sha256
	@ls -l $(APPIMAGE_FILE)

clean:
	rm -rf bin dist
	rm -f go.work.sum

# >>> race target (rendered by kore/scripts/race-gate-sync.sh; do not edit) >>>
# ── race 门禁（唯一真源：kore/scripts/plugin-templates/plugin-repo/Makefile.race.mk）──
# 由 kore/scripts/race-gate-sync.sh 渲染进各插件仓 Makefile；改这里，不要手改 24 份。
#
# 为什么只对 ./tests/boundary/ 加 -race：
#   并发断言集中在边界用例里；-race 通常让测试慢 2–10 倍，全仓 go test -race 会把
#   每个仓的 make check 拖长数倍，日常反馈不可接受。边界面是"数据竞争必须被抓"的面。
#   判据不放宽：race 段与 check 同属阻断级（失败即 make check 失败），无 tests/boundary
#   时只 SKIP 不假装通过；新增边界用例后无需再改 Makefile，race 自动生效。
# 环境：-race 需要 cgo（linux/amd64 用 gcc）——CI 的 ubuntu-latest 自带；本地缺编译器时
#   报错原文会直接暴露（"-race requires cgo"），不静默降级。
RACE_PKG ?= ./tests/boundary/...

race: ## -race 跑并发边界用例（无 tests/boundary 时 SKIP）
	@if [ ! -d tests/boundary ]; then echo "[SKIP] 无 tests/boundary：race 门禁无目标（新增边界用例后自动生效）"; exit 0; fi; \
	echo "[RUN ] race: CGO_ENABLED=1 go test -race -count=1 -timeout 300s $(RACE_PKG)"; \
	CGO_ENABLED=1 GOWORK=off go test -race -count=1 -timeout 300s $(RACE_PKG)
# <<< race target (rendered by kore/scripts/race-gate-sync.sh; do not edit) <<<
