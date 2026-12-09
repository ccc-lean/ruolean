#!/bin/sh
# 在 Docker 的 Linux 容器中建置並測試 ruolean（不改動主機上的工作目錄）。
# 用法：scripts/linux-test.sh [cargo test 的額外參數]
#   - 映像：官方 rust 映像（stable）＋ elan 安裝的 Lean（版本見 LEAN_TOOLCHAIN）
#   - 快取：docker volume ruolean-cargo（cargo registry）、ruolean-elan（Lean 工具鏈）、ruolean-target
set -e
ROOT=$(cd "$(dirname "$0")/.." && pwd)
docker run --rm \
  -v "$ROOT":/src:ro \
  -v ruolean-cargo:/usr/local/cargo/registry \
  -v ruolean-elan:/root/.elan \
  -v ruolean-target:/work/target \
  -e LEAN_TOOLCHAIN=leanprover/lean4:v4.37.0-rc2 \
  -e RUOLEAN_GEN_LINUX_GOLDEN \
  -e RUOLEAN_LEAN_RUNTIME \
  -v "${RUOLEAN_OUT:-/tmp}":/out \
  rust:1 sh -c '
set -e
export PATH=/root/.elan/bin:$PATH
if [ ! -x /root/.elan/bin/elan ]; then
  curl -sSf https://elan.lean-lang.org/elan-init.sh | sh -s -- -y --default-toolchain none >/dev/null
fi
elan toolchain install "$LEAN_TOOLCHAIN" >/dev/null 2>&1 || true
export LEAN_LIB=/root/.elan/toolchains/leanprover--lean4---v4.37.0-rc2/lib/lean
# 複製原始碼（排除主機的建置產物）
mkdir -p /work && cd /src && tar --exclude=./target --exclude=./samples/.lake --exclude=./nativert/target --exclude=./leanffi/target -cf - . | (cd /work && tar -xf -)
cd /work
echo "== rustc $(rustc --version | cut -d" " -f2), $(lean --version 2>/dev/null | head -1 || /root/.elan/toolchains/leanprover--lean4---v4.37.0-rc2/bin/lean --version)"
(cd samples && /root/.elan/toolchains/leanprover--lean4---v4.37.0-rc2/bin/lake build 2>&1 | tail -2)
# RUOLEAN_GEN_LINUX_GOLDEN=1：以 Linux 上的 Lean 產生 golden，寫到 /src 之外的 /out（由呼叫端掛載）
if [ -n "$RUOLEAN_GEN_LINUX_GOLDEN" ]; then
  cd samples && LEAN_PATH=.lake/build/lib/lean /root/.elan/toolchains/leanprover--lean4---v4.37.0-rc2/bin/lean DiffGen.lean | awk "/\t/" > /out/samples.linux.full.tsv
  echo "golden: $(wc -l < /out/samples.linux.full.tsv) 行"; exit 0
fi
(cd leanffi && RUOLEAN_FFI_C=/work/tests/ffi/test_shim.c RUOLEAN_FFI_LIBS= RUOLEAN_FFI_GUI=0 \
  LEAN_INCLUDE=/root/.elan/toolchains/leanprover--lean4---v4.37.0-rc2/include CARGO_TARGET_DIR=/work/target/leanffi-test cargo build -q 2>&1 | tail -3)
cargo test --release --no-fail-fast '"$*"' 2>&1
'
