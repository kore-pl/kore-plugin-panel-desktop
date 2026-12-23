#!/usr/bin/env bash
# 确定性打包 panel-desktop 插件包（由 `make dist` 调用，先决条件：bin/panel-desktop 已构建）。
#
# 包内固定条目顺序：info.json 首位（安装器先读它）→ manifest.json → bin/<id> →
# contract/ → SHA256SUMS。位级可复现的归一化清单：
#   1. 成员顺序：显式条目顺序固定 + 目录递归 --sort=name
#   2. 时间戳：--mtime=@0
#   3. 属主：--owner=0 --group=0 --numeric-owner
#   4. 权限：stage 显式 chmod 后用 tar --mode='u+rwX,go+rX' 二次归一（消除 umask 差异）
#   5. 压缩：gzip -9n（不写原名与时间戳）
#
# size_bytes 收敛：每轮从**包内** info.json 读回声明值，与实际包体字节数相差 ≤2 即收口
# （gzip 对数字位变化的长度抖动为 ±数字节）。先迭代（上限 10 轮），2-周期打转时在实测
# 包体 ±24 字节窗口内搜固定点（优先精确相等）。收口值写回仓库 info.json，故重复执行幂等。
set -euo pipefail
cd "$(dirname "$0")/.."

ID=panel-desktop
DIST=dist
STAGE="$DIST/stage"
VERSION="$(sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' info.json | head -n 1)"
PACKAGE="$DIST/$ID-$VERSION.tar.gz"
CONTRACT_SRC=contract/panel-ui/v1
CONTRACT_DST="$STAGE/contract/panel-ui/v1"

[ -n "$VERSION" ] || { echo "[FAIL] info.json 缺 version" >&2; exit 1; }
[ -x "bin/$ID" ] || { echo "[FAIL] 缺 bin/$ID：先 make build" >&2; exit 1; }

rm -rf "$STAGE" "$PACKAGE" "$PACKAGE.sha256" "$DIST/info.json.next"
mkdir -p "$STAGE/bin" "$CONTRACT_DST/messages"
cp "bin/$ID" "$STAGE/bin/$ID"
cp manifest.json "$STAGE/manifest.json"
cp "$CONTRACT_SRC/ia.json" "$CONTRACT_SRC/tokens.json" "$CONTRACT_SRC/unsupported.json" "$CONTRACT_DST/"
cp "$CONTRACT_SRC/messages/zh-CN.json" "$CONTRACT_DST/messages/"

# manifest.json 是握手内嵌清单：id / version / protocol / requires_kore / capabilities
# 必须与 info.json 一致，漂移即拒绝出包。
python3 - <<'PY'
import json, sys
info = json.load(open("info.json"))
manifest = json.load(open("manifest.json"))
keys = ("id", "version", "protocol", "requires_kore", "capabilities")
bad = [key for key in keys if info.get(key) != manifest.get(key)]
if bad:
    sys.exit("manifest.json 与 info.json 不一致: " + ",".join(bad))
PY

# mkpkg <size_bytes>：用给定声明值打一次包，输出实际包体字节数。
mkpkg() {
  local size="$1"
  sed "s/\"size_bytes\": [0-9]*/\"size_bytes\": $size/" info.json > "$STAGE/info.json"
  (
    cd "$STAGE"
    {
      sha256sum info.json manifest.json "bin/$ID"
      find contract -type f | LC_ALL=C sort | xargs sha256sum
    } > SHA256SUMS
  )
  chmod 0755 "$STAGE" "$STAGE/bin"
  find "$STAGE/contract" -type d -exec chmod 0755 {} +
  find "$STAGE/contract" -type f -exec chmod 0644 {} +
  chmod 0755 "$STAGE/bin/$ID"
  chmod 0644 "$STAGE/info.json" "$STAGE/manifest.json" "$STAGE/SHA256SUMS"
  tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --mode='u+rwX,go+rX' \
    -cf - -C "$STAGE" info.json manifest.json bin contract SHA256SUMS | gzip -9n > "$PACKAGE"
  stat -c%s "$PACKAGE"
}

x="$(sed -n 's/.*"size_bytes"[[:space:]]*:[[:space:]]*\([0-9]*\).*/\1/p' info.json | head -n 1)"
[ -n "$x" ] || x=0
chosen=""
actual=""
for _ in 1 2 3 4 5 6 7 8 9 10; do
  actual="$(mkpkg "$x")"
  delta=$((actual - x))
  [ "$delta" -lt 0 ] && delta=$((0 - delta))
  if [ "$delta" -le 2 ]; then
    chosen="$x"
    break
  fi
  x="$actual"
done
if [ -z "$chosen" ]; then
  best=""
  best_delta=99
  for candidate in $(seq $((actual - 24)) $((actual + 24))); do
    value="$(mkpkg "$candidate")"
    delta=$((value - candidate))
    [ "$delta" -lt 0 ] && delta=$((0 - delta))
    if [ "$delta" -eq 0 ]; then
      best="$candidate"
      best_delta=0
      break
    fi
    if [ "$delta" -le 2 ] && [ "$best_delta" -gt 2 ]; then
      best="$candidate"
      best_delta="$delta"
    fi
  done
  chosen="$best"
fi
[ -n "$chosen" ] || { echo "[FAIL] size_bytes 在 ±24 字节窗口内无 ≤2 固定点，拒绝出包" >&2; exit 1; }

actual="$(mkpkg "$chosen")"
sed "s/\"size_bytes\": [0-9]*/\"size_bytes\": $chosen/" info.json > "$DIST/info.json.next"
mv "$DIST/info.json.next" info.json

declared="$(tar -xOzf "$PACKAGE" info.json | sed -n 's/.*"size_bytes"[[:space:]]*:[[:space:]]*\([0-9]*\).*/\1/p')"
[ "$declared" = "$chosen" ] || { echo "[FAIL] 包内 size_bytes=$declared 与收口值 $chosen 不一致" >&2; exit 1; }
delta=$((actual - declared))
[ "$delta" -lt 0 ] && delta=$((0 - delta))
[ "$delta" -le 2 ] || { echo "[FAIL] size_bytes 收敛失败：包内=$declared 实际=$actual 偏差=$delta > 2" >&2; exit 1; }

entries="$DIST/entries.txt"
tar -tzf "$PACKAGE" > "$entries"
first="$(sed -n '1p' "$entries")"
[ "$first" = "info.json" ] || { echo "[FAIL] 包首条目是 $first，必须是 info.json" >&2; exit 1; }
for member in manifest.json "bin/$ID" SHA256SUMS contract/panel-ui/v1/ia.json contract/panel-ui/v1/tokens.json \
  contract/panel-ui/v1/unsupported.json contract/panel-ui/v1/messages/zh-CN.json; do
  grep -qxF "$member" "$entries" || { echo "[FAIL] 包内缺 $member" >&2; exit 1; }
done
rm -f "$entries"

( cd "$DIST" && sha256sum "$ID-$VERSION.tar.gz" > "$ID-$VERSION.tar.gz.sha256" )
rm -rf "$STAGE" "$DIST/info.json.next"
echo "打包完成: $PACKAGE sha256=$(cut -d' ' -f1 "$DIST/$ID-$VERSION.tar.gz.sha256") size_bytes=$declared 实际=$actual"
