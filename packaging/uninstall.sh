#!/usr/bin/env bash
# kore 桌面面板 · 用户级卸载（与 install.sh 对应，不需要 root）。
#
# 幂等：文件不存在时跳过；重复执行不报错。
# 只删除 install.sh 安装的三类文件与 kore-panel:// 的默认关联，不动其它应用与 kore 安装目录。
set -euo pipefail

BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
DESKTOP_ID="kore-panel.desktop"
SCHEME="x-scheme-handler/kore-panel"

REMOVED=0
remove_file() {
  local path=$1 label=$2
  if [ -e "$path" ]; then
    rm -f -- "$path"
    echo "[$label] 已删除：$path"
    REMOVED=$((REMOVED + 1))
  else
    echo "[$label] 不存在，跳过：$path"
  fi
}

echo "== kore 桌面面板 · 用户级卸载 =="

echo
echo "[1/5] 删除可执行文件"
remove_file "$BIN_DIR/kore-panel" "1/5"

echo
echo "[2/5] 删除应用菜单条目"
remove_file "$APP_DIR/$DESKTOP_ID" "2/5"

echo
echo "[3/5] 删除图标"
remove_file "$ICON_DIR/kore-panel.svg" "3/5"

echo
echo "[4/5] 解除 kore-panel:// URL scheme 默认关联"
for mimeapps in "${XDG_CONFIG_HOME:-$HOME/.config}/mimeapps.list" \
                 "$APP_DIR/mimeapps.list"; do
  if [ -f "$mimeapps" ] && grep -qxF "$SCHEME=$DESKTOP_ID" "$mimeapps"; then
    # 只删精确匹配的那一行，保留用户的其它关联。
    sed -i "\\|^$SCHEME=$DESKTOP_ID\$|d" "$mimeapps"
    echo "  已从 $mimeapps 移除：$SCHEME=$DESKTOP_ID"
  else
    echo "  无需处理：$mimeapps"
  fi
done

echo
echo "[5/5] 刷新桌面数据库"
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APP_DIR" && echo "  update-desktop-database：完成"
else
  echo "  [跳过] 未找到 update-desktop-database"
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor" >/dev/null 2>&1 \
    && echo "  gtk-update-icon-cache：完成" \
    || echo "  [提示] gtk-update-icon-cache 未成功（不影响卸载）"
fi

echo
echo "卸载完成（本次删除 $REMOVED 个文件）。"
