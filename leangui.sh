#!/bin/sh
# 以 ruolean JIT 執行 leangui 的範例。
# 用法：./leangui.sh [範例名稱（預設 Hello）] [--debug]
#   LEANGUI_DIR：leangui 專案目錄（預設 /Users/Shared/ccc/lean/leangui）
#   LEAN_LIB   ：Lean 4.36 的 lib/lean（預設 elan 的 v4.36.0 工具鏈）
set -e
EXAMPLE=${1:-Hello}
PROFILE=release
[ "$2" = "--debug" ] && PROFILE=debug
CARGO_FLAGS=$([ "$PROFILE" = release ] && echo --release || true)

ROOT=$(cd "$(dirname "$0")" && pwd)
LEAN_LIB=${LEAN_LIB:-$HOME/.elan/toolchains/leanprover--lean4---v4.36.0/lib/lean}
LEANGUI_DIR=${LEANGUI_DIR:-/Users/Shared/ccc/lean/leangui}
P=$LEANGUI_DIR/.lake/build/lib/lean
case "$(uname)" in Darwin) EXT=dylib ;; *) EXT=so ;; esac

(cd "$ROOT" && cargo build -q $CARGO_FLAGS)
(cd "$ROOT/nativert" && cargo build -q $CARGO_FLAGS)

# 範例以專案根目錄為工作目錄（Progress 會讀 examples/progress/page.html）；
# 依賴（GUI、Init、Lean.Data.Json …）由 olean 的 import 自動載入
cd "$LEANGUI_DIR"
export LEAN_LIB
exec "$ROOT/target/$PROFILE/ruolean" run --native "$ROOT/nativert/target/$PROFILE/libruolean_compat.$EXT" \
  "$P/examples/$EXAMPLE.olean" main
