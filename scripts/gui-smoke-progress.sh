#!/bin/sh
# GUI 煙霧測試（Progress 範例）：JSON 協定 + 背景 Task + onMain 派送 + 資源目錄。
# 在暫存目錄複製 examples/progress（注入自動點擊與回報），執行後檢查進度 0..100 與素數個數。
# 環境變數 RUOLEAN_FFI=nativert（預設，手寫 Rust 膠水層）或 leanffi（通用 lean.h 相容層）。
# 用法：scripts/gui-smoke-progress.sh
set -e
ROOT=$(cd "$(dirname "$0")/.." && pwd)
LEANGUI_DIR=${LEANGUI_DIR:-/Users/Shared/ccc/lean/leangui}
case "$(uname)" in Darwin) EXT=dylib ;; *) EXT=so ;; esac
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

mkdir -p "$TMP/examples" && cp -R "$LEANGUI_DIR/examples/progress" "$TMP/examples/"
python3 - "$TMP/examples/progress/page.html" <<'PY'
import sys
p = sys.argv[1]; s = open(p).read()
s = s.replace('</body>', '''<script>
const _sp = setProgress, _sr = setResult;
setProgress = (p) => { _sp(p); leanJson('report', {progress: p}); };
setResult = (n) => { _sr(n); leanJson('report', {result: n}); };
setTimeout(() => document.getElementById('start').click(), 1000);
</script></body>''')
open(p, 'w').write(s)
PY

# 原生層：RUOLEAN_FFI=leanffi 改用通用 lean.h 相容層（連結 leangui 原本的 C shim）
FFI=${RUOLEAN_FFI:-nativert}
case "$FFI" in
  leanffi) NATIVE="$ROOT/leanffi/target/debug/libruolean_leanffi.$EXT" ;;
  *) NATIVE="$ROOT/nativert/target/debug/libruolean_compat.$EXT" ;;
esac
(cd "$ROOT" && cargo build -q && cd "$FFI" && cargo build -q)
cd "$TMP"
set +e
RUOLEAN_TRACE_CALLBACK=1 timeout 60 "$ROOT/target/debug/ruolean" run \
  --native "$NATIVE" \
  "$LEANGUI_DIR/.lake/build/lib/lean/examples/Progress.olean" main 2>"$TMP/err.txt" >/dev/null &
PID=$!
# 等到結果回報（或逾時）
for _ in $(seq 1 120); do
  grep -q '\\"result\\"' "$TMP/err.txt" 2>/dev/null && break
  kill -0 $PID 2>/dev/null || break
  sleep 0.5
done
kill $PID 2>/dev/null; wait $PID 2>/dev/null
set -e

PROG=$(grep -c '\\"progress\\"' "$TMP/err.txt" || true)
RESULT=$(grep -o '\\"result\\":[0-9]*' "$TMP/err.txt" | grep -o '[0-9]*$' || true)
echo "progress_reports=$PROG result=$RESULT"
if [ "$PROG" -ne 21 ] || [ "$RESULT" != "17984" ]; then
  echo "失敗：預期 21 次進度回報（0..100）與 17984 個素數"; grep -v '^20..-' "$TMP/err.txt" | tail -15; exit 1
fi
echo "通過"
