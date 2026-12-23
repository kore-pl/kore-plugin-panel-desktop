# kore-plugin-panel-desktop 构建入口：build / dist / check / race / clean。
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

.PHONY: build dist check race clean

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
