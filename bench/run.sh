#!/bin/sh
# 效能基準：同一個 Lean 程式，ruolean（release JIT）vs leanc 編譯的原生執行檔。
# 用法：bench/run.sh
set -e
ROOT=$(cd "$(dirname "$0")/.." && pwd)
TC=${LEAN_TOOLCHAIN:-$HOME/.elan/toolchains/leanprover--lean4---v4.37.0-rc2}
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
cp "$ROOT/bench/Bench.lean" "$TMP/"
cd "$TMP"
"$TC/bin/lean" -o Bench.olean -c Bench.c Bench.lean
"$TC/bin/leanc" -O3 Bench.c -o bench-native 2>/dev/null
(cd "$ROOT" && cargo build -q --release)
echo "== 原生（leanc -O3）"
./bench-native
echo "== ruolean（JIT，含載入與編譯）"
START=$(python3 -c 'import time;print(time.time())')
LEAN_LIB="$TC/lib/lean" "$ROOT/target/release/ruolean" run Bench.olean main
END=$(python3 -c 'import time;print(time.time())')
python3 -c "print(f'ruolean 總時間（含載入/編譯）{($END-$START)*1000:.0f} ms')"
