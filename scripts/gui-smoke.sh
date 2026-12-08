#!/bin/sh
# GUI 煙霧測試：開啟 leangui 的 Hello 視窗，頁面載入後以 JS 自動點擊 N 次
#（+1 與問候交替），檢查每次回呼的結果，並確認行程沒有崩潰。
# 需要 macOS（或 Linux + WebKitGTK）的圖形環境、Lean 4.36 與已建置的 leangui。
# 環境變數 RUOLEAN_FFI=nativert（預設，手寫 Rust 膠水層）或 leanffi（通用 lean.h 相容層）。
# 用法：scripts/gui-smoke.sh [點擊輪數，預設 30]
set -e
N=${1:-30}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
LEAN_LIB=${LEAN_LIB:-$HOME/.elan/toolchains/leanprover--lean4---v4.36.0/lib/lean}
LEANGUI_DIR=${LEANGUI_DIR:-/Users/Shared/ccc/lean/leangui}
P=$LEANGUI_DIR/.lake/build/lib/lean
case "$(uname)" in Darwin) EXT=dylib ;; *) EXT=so ;; esac
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

# 1. 產生自動點擊版的 Hello（只編譯到暫存目錄，不動 leangui 專案）
CLICK="setTimeout(async()=>{for(let i=0;i<$N;i++){document.getElementById('inc').click();await new Promise(r=>setTimeout(r,80));document.getElementById('name').value='n'+i;document.getElementById('greet').click();await new Promise(r=>setTimeout(r,80));}},1000);"
sed -e "s|^</script></body></html>\"|$CLICK\n</script></body></html>\"|" "$LEANGUI_DIR/examples/Hello.lean" > "$TMP/AutoHello.lean"
(cd "$LEANGUI_DIR" && lake env lean --root="$TMP" -o "$TMP/AutoHello.olean" "$TMP/AutoHello.lean")

# 2. 建置並執行；點擊完成後由逾時結束視窗
# 原生層：RUOLEAN_FFI=leanffi 改用通用 lean.h 相容層（連結 leangui 原本的 C shim）
FFI=${RUOLEAN_FFI:-nativert}
case "$FFI" in
  leanffi) NATIVE="$ROOT/leanffi/target/debug/libruolean_leanffi.$EXT" ;;
  *) NATIVE="$ROOT/nativert/target/debug/libruolean_compat.$EXT" ;;
esac
(cd "$ROOT" && cargo build -q && cd "$FFI" && cargo build -q)
SECS=$((N / 4 + 8))
set +e
RUOLEAN_TRACE_CALLBACK=1 timeout "$SECS" "$ROOT/target/debug/ruolean" run \
  --native "$NATIVE" \
  "$LEAN_LIB/Init" "$P/GUI/Native.olean" "$P/GUI.olean" "$TMP/AutoHello.olean" main \
  2>"$TMP/err.txt" >/dev/null
CODE=$?
set -e

# 3. 檢查：逾時結束（124）而非崩潰、回呼次數與結果正確
grep '^\[ruolean_compat\]' "$TMP/err.txt" > "$TMP/trace.txt" || true
CALLS=$(wc -l < "$TMP/trace.txt" | tr -d ' ')
LAST=$(grep '"inc\\t"' "$TMP/trace.txt" | tail -1 | sed 's/.*-> "\(.*\)"/\1/')
OKS=$(grep -c -- '-> "ok"' "$TMP/trace.txt" || true)
echo "exit=$CODE calls=$CALLS last_inc=$LAST greet_ok=$OKS"
if [ "$CODE" -ne 124 ]; then
  echo "失敗：行程異常結束（exit $CODE）"; tail -20 "$TMP/err.txt"; exit 1
fi
if [ "$CALLS" -ne $((2 * N)) ] || [ "$LAST" != "$N" ] || [ "$OKS" -ne "$N" ]; then
  echo "失敗：預期 $((2 * N)) 次回呼、最後計數 $N、問候 $N 次 ok"; tail -5 "$TMP/trace.txt"; exit 1
fi
echo "通過"
