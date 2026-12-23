#!/usr/bin/env bash
# 构建单文件 AppImage（任意发行版可执行的分发形态）。
#
# AppDir 结构（暂存目录，不提交）：
#   AppDir/AppRun                              入口脚本（转交 usr/bin/kore-panel）
#   AppDir/kore-panel.desktop                  桌面条目（AppDir 根，AppImage 规范要求）
#   AppDir/kore-panel.svg                      图标（AppDir 根）
#   AppDir/kore-panel.png                      图标 PNG（.DirIcon 规范要求 PNG）
#   AppDir/.DirIcon -> kore-panel.png
#   AppDir/usr/bin/kore-panel                  GUI 二进制
#   AppDir/usr/share/applications/kore-panel.desktop
#   AppDir/usr/share/icons/hicolor/scalable/apps/kore-panel.svg
#   AppDir/LICENSE
#
# appimagetool 只在构建时下载到临时目录，绝不 vendor 进仓库。
# 无 FUSE 的环境（容器 / 精简 VM）自动改用 --appimage-extract-and-run。
set -Eeuo pipefail

APPIMAGE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$APPIMAGE_DIR/../.." && pwd)"

GUI_BIN="${GUI_BIN:-$ROOT/gui/target/release/kore-panel-desktop}"
DIST="${DIST:-$ROOT/dist}"
VERSION="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$ROOT/gui/Cargo.toml" | head -n 1)"

ARCH="${APPIMAGE_ARCH:-$(uname -m)}"
case "$ARCH" in
  amd64) ARCH=x86_64 ;;
  arm64) ARCH=aarch64 ;;
esac
OUT="${OUT:-$DIST/kore-panel-$VERSION-$ARCH.AppImage}"
APPIMAGETOOL_URL="${APPIMAGETOOL_URL:-https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-$ARCH.AppImage}"
# 固定 mtime 基线；同一 appimagetool 版本下尽力让产物可复现。
EPOCH="${SOURCE_DATE_EPOCH:-1700000000}"

[ -x "$GUI_BIN" ] || { echo "缺少 GUI 二进制：$GUI_BIN（先 make gui-build）" >&2; exit 1; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/kore-panel-appimage.XXXXXX")"
trap 'rm -rf -- "$WORK"' EXIT INT TERM

APPDIR="$WORK/AppDir"
install -d -m 755 \
  "$APPDIR/usr/bin" \
  "$APPDIR/usr/share/applications" \
  "$APPDIR/usr/share/icons/hicolor/scalable/apps"

install -m 755 "$GUI_BIN" "$APPDIR/usr/bin/kore-panel"
install -m 755 "$APPIMAGE_DIR/AppRun" "$APPDIR/AppRun"
install -m 644 "$APPIMAGE_DIR/kore-panel.desktop" "$APPDIR/kore-panel.desktop"
install -m 644 "$APPIMAGE_DIR/kore-panel.desktop" "$APPDIR/usr/share/applications/kore-panel.desktop"
install -m 644 "$APPIMAGE_DIR/kore-panel.svg" "$APPDIR/kore-panel.svg"
install -m 644 "$APPIMAGE_DIR/kore-panel.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/kore-panel.svg"
# .DirIcon 必须是 PNG（SVG 会让 appimagetool 告警、未来版本直接拒绝）。
install -m 644 "$APPIMAGE_DIR/kore-panel.png" "$APPDIR/kore-panel.png"
install -m 644 "$ROOT/LICENSE" "$APPDIR/LICENSE"
ln -sf kore-panel.png "$APPDIR/.DirIcon"

# 归一 mtime 与权限：AppImage 的 squashfs 会记录条目时间。
find "$APPDIR" -exec touch -h -d "@$EPOCH" {} +
find "$APPDIR" -type d -exec chmod 755 {} +
find "$APPDIR" -type f -exec chmod 644 {} +
chmod 755 "$APPDIR/AppRun" "$APPDIR/usr/bin/kore-panel"

# 取得 appimagetool：默认下载到本次临时目录；可用 APPIMAGETOOL 指向已有副本（离线 / 受限网络）。
TOOL="${APPIMAGETOOL:-$WORK/appimagetool-$ARCH.AppImage}"
if [ ! -f "$TOOL" ]; then
  echo "== 下载 appimagetool（$ARCH）=="
  curl -fL --retry 3 --connect-timeout 20 -o "$TOOL" "$APPIMAGETOOL_URL"
fi
chmod +x "$TOOL"

mkdir -p "$DIST"

# 已下载的 runtime 可复用（离线 / 受限网络；appimagetool 默认每次联网下载）。
RUNTIME_ARGS=()
if [ -n "${APPIMAGE_RUNTIME_FILE:-}" ]; then
  RUNTIME_ARGS=(--runtime-file "$APPIMAGE_RUNTIME_FILE")
fi

# 有 FUSE 就直接跑；没有（或显式要求）就用 AppImage runtime 的解包模式。
# -all-time 抵消 appimagetool 生成 .DirIcon 时写入的当前时间，否则两次构建 sha 不一致。
run_appimagetool() {
  if [ -n "${APPIMAGE_EXTRACT_AND_RUN:-}" ] || [ ! -e /dev/fuse ]; then
    ARCH="$ARCH" "$TOOL" --appimage-extract-and-run --no-appstream "${RUNTIME_ARGS[@]}" --mksquashfs-opt -all-time --mksquashfs-opt "$EPOCH" "$@"
  elif ARCH="$ARCH" "$TOOL" --no-appstream "${RUNTIME_ARGS[@]}" --mksquashfs-opt -all-time --mksquashfs-opt "$EPOCH" "$@"; then
    return 0
  else
    echo "== 直接运行 appimagetool 失败，改用 --appimage-extract-and-run 重试 ==" >&2
    ARCH="$ARCH" "$TOOL" --appimage-extract-and-run --no-appstream "${RUNTIME_ARGS[@]}" --mksquashfs-opt -all-time --mksquashfs-opt "$EPOCH" "$@"
  fi
}

echo "== 生成 AppImage：$OUT（版本 $VERSION，架构 $ARCH）=="
run_appimagetool "$APPDIR" "$OUT"
chmod 755 "$OUT"

echo "== 产物 =="
ls -l "$OUT"
