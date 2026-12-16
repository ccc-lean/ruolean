#!/bin/sh
# 建立一個「bin/lean 換成 ruolean」的 Lean 工具鏈目錄，讓 Lake 用 ruolean 編譯（v1.26）。
#
#   scripts/ruolean-sysroot.sh [輸出目錄] [工具鏈目錄]
#   LAKE_OVERRIDE_LEAN=1 LEAN_SYSROOT=<輸出目錄> lake build
#
# 其餘檔案（lib、include、lake、leanc…）都連結到原本的工具鏈。
# 預設工具鏈是 elan 的 v4.37.0；ruolean 是本 repo 的 target/release/ruolean（RUOLEAN 可覆蓋）。
# 編譯模式：預設是混合模式（RUOLEAN_JIT_TOOLCHAIN=0：工具鏈呼叫 libleanshared 的原生程式碼，
# 每個行程約 350 MB，與原生 lean 相近）；RUOLEAN_JIT_TOOLCHAIN=1 改為全部 JIT（每個行程約 1.7 GB，
# Lake 會平行執行多個，記憶體小的機器不要用）。
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-"$here/target/ruolean-sysroot"}
toolchain=${2:-"$HOME/.elan/toolchains/leanprover--lean4---v4.37.0"}
ruolean=${RUOLEAN:-"$here/target/release/ruolean"}

[ -x "$toolchain/bin/lean" ] || { echo "找不到工具鏈：$toolchain" >&2; exit 1; }
[ -x "$ruolean" ] || { echo "找不到 ruolean：$ruolean（先 cargo build --release）" >&2; exit 1; }

rm -rf "$out"
mkdir -p "$out/bin"
for f in "$toolchain"/*; do
  [ "$(basename "$f")" = bin ] || ln -s "$f" "$out/"
done
for f in "$toolchain"/bin/*; do
  [ "$(basename "$f")" = lean ] || ln -s "$f" "$out/bin/"
done
cat > "$out/bin/lean" <<EOF
#!/bin/sh
RUOLEAN_JIT_TOOLCHAIN=\${RUOLEAN_JIT_TOOLCHAIN:-0} exec "$ruolean" lean "\$@"
EOF
chmod +x "$out/bin/lean"
echo "$out"
