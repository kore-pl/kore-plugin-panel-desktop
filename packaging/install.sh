#!/usr/bin/env bash
# kore 桌面面板 · 用户级安装（不需要 root，不写 /etc，不碰 kore 安装目录）。
#
# 用法：在解包后的分发包目录里执行 ./install.sh
# 安装落点（全部在用户家目录，遵循 XDG 变量）：
#   ~/.local/bin/kore-panel                                 可执行文件
#   ~/.local/share/applications/kore-panel.desktop          应用菜单条目 + URL scheme 声明
#   ~/.local/share/icons/hicolor/scalable/apps/kore-panel.svg  图标
#
# 幂等：重复执行覆盖同名文件并重新注册。
# 可回滚：任一步失败会恢复被覆盖的旧文件、删除本次新建的文件，然后退出非零。
set -Eeuo pipefail

SOURCE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
DESKTOP_ID="kore-panel.desktop"
SCHEME="x-scheme-handler/kore-panel"

BACKUP_DIR="$(mktemp -d)"
INSTALLED=()   # 本次新建的文件（回滚时删除）
REPLACED=()    # 本次覆盖的文件（回滚时从备份恢复）

rollback() {
  local status=$?
  trap - ERR INT TERM
  echo
  echo "[回滚] 安装失败，恢复安装前状态……"
  local path
  for path in "${INSTALLED[@]}"; do
    rm -f -- "$path" && echo "  已删除新建文件：$path"
  done
  for path in "${REPLACED[@]}"; do
    cp -p -- "$BACKUP_DIR/$(basename "$path")" "$path" && echo "  已恢复原文件：$path"
  done
  rm -rf -- "$BACKUP_DIR"
  echo "[回滚] 完成（退出码 $status）"
  exit "$status"
}
trap rollback ERR INT TERM

install_file() {
  local src=$1 dst=$2 mode=$3 label=$4
  if [ ! -f "$src" ]; then
    echo "[错误] 缺少来源文件：$src" >&2
    return 1
  fi
  mkdir -p -- "$(dirname "$dst")"
  if [ -e "$dst" ]; then
    cp -p -- "$dst" "$BACKUP_DIR/$(basename "$dst")"
    REPLACED+=("$dst")
    echo "[$label] 覆盖已有文件：$dst"
  else
    INSTALLED+=("$dst")
    echo "[$label] 新建：$dst"
  fi
  install -m "$mode" -- "$src" "$dst"
}

echo "== kore 桌面面板 · 用户级安装 =="
echo "来源目录：$SOURCE_DIR"
echo "家目录：$HOME（不需要 root）"

echo
echo "[1/6] 检查分发包内容"
for f in kore-panel kore-panel.desktop kore-panel.svg; do
  [ -f "$SOURCE_DIR/$f" ] || { echo "[错误] 分发包缺少 $f（请在解包后的目录里运行 install.sh）" >&2; exit 1; }
  echo "  存在：$f"
done

echo
echo "[2/6] 安装可执行文件"
install_file "$SOURCE_DIR/kore-panel" "$BIN_DIR/kore-panel" 755 "2/6"

echo
echo "[3/6] 安装应用菜单条目（含 kore-panel:// URL scheme 声明）"
install_file "$SOURCE_DIR/kore-panel.desktop" "$APP_DIR/$DESKTOP_ID" 644 "3/6"

echo
echo "[4/6] 安装图标"
install_file "$SOURCE_DIR/kore-panel.svg" "$ICON_DIR/kore-panel.svg" 644 "4/6"

echo
echo "[5/6] 刷新桌面数据库与图标缓存"
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APP_DIR" && echo "  update-desktop-database：完成"
else
  echo "  [跳过] 未找到 update-desktop-database（desktop-file-utils）；菜单可能稍后才出现"
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor" >/dev/null 2>&1 \
    && echo "  gtk-update-icon-cache：完成" \
    || echo "  [提示] gtk-update-icon-cache 未成功（图标仍可直接按文件名加载，不影响使用）"
else
  echo "  [跳过] 未找到 gtk-update-icon-cache"
fi

echo
echo "[6/6] 注册 kore-panel:// URL scheme"
if command -v xdg-mime >/dev/null 2>&1; then
  xdg-mime default "$DESKTOP_ID" "$SCHEME"
  echo "  xdg-mime default $DESKTOP_ID $SCHEME"
  echo "  当前默认：$(xdg-mime query default "$SCHEME" || true)"
else
  echo "  [跳过] 未找到 xdg-mime；请手工执行：xdg-mime default $DESKTOP_ID $SCHEME"
fi

trap - ERR INT TERM
rm -rf -- "$BACKUP_DIR"

echo
echo "安装完成。"
echo "  启动：应用菜单搜索「kore 桌面面板」，或命令行 kore-panel"
echo "  URL scheme：kore-panel://（已声明在 $APP_DIR/$DESKTOP_ID）"
echo "  卸载：$SOURCE_DIR/uninstall.sh"
