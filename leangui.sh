#!/bin/sh
# 以 ruolean JIT 執行 leangui 的範例。
# 用法：./leangui.sh [範例名稱（預設 Hello）] [--debug]
#   LEANGUI_DIR：leangui 專案目錄（預設 /Users/Shared/ccc/lean/leangui）
#   LEAN_LIB   ：Lean 的 lib/lean（預設為 leangui 的 lean-toolchain 指定的 elan 工具鏈）
#   RUOLEAN_FFI：nativert（預設，手寫 Rust 膠水層）或 leanffi（通用 lean.h 相容層 + 原本的 C shim）
set -e
EXAMPLE=${1:-Hello}
PROFILE=release
[ "$2" = "--debug" ] && PROFILE=debug
CARGO_FLAGS=$([ "$PROFILE" = release ] && echo --release || true)

ROOT=$(cd "$(dirname "$0")" && pwd)
LEANGUI_DIR=${LEANGUI_DIR:-/Users/Shared/ccc/lean/leangui}
# 預設用 leangui 專案自己的工具鏈（lean-toolchain）
TC=$(sed 's|leanprover/lean4:|leanprover--lean4---|' "$LEANGUI_DIR/lean-toolchain")
LEAN_LIB=${LEAN_LIB:-$HOME/.elan/toolchains/$TC/lib/lean}
P=$LEANGUI_DIR/.lake/build/lib/lean
case "$(uname)" in Darwin) EXT=dylib ;; *) EXT=so ;; esac

FFI=${RUOLEAN_FFI:-nativert}
case "$FFI" in
  leanffi) LIB="$ROOT/leanffi/target/$PROFILE/libruolean_leanffi.$EXT" ;;
  *) LIB="$ROOT/nativert/target/$PROFILE/libruolean_compat.$EXT" ;;
esac
(cd "$ROOT" && cargo build -q $CARGO_FLAGS)
(cd "$ROOT/$FFI" && cargo build -q $CARGO_FLAGS)

# 範例以專案根目錄為工作目錄（Progress 會讀 examples/progress/page.html）；
# 依賴（GUI、Init、Lean.Data.Json …）由 olean 的 import 自動載入
cd "$LEANGUI_DIR"
export LEAN_LIB
exec "$ROOT/target/$PROFILE/ruolean" run --native "$LIB" \
  "$P/examples/$EXAMPLE.olean" main
