LEAN_LIB="$HOME/.elan/toolchains/leanprover--lean4---v4.36.0/lib/lean"
P=/Users/Shared/ccc/lean/leangui/.lake/build/lib/lean
./target/debug/ruolean run --native nativert/target/debug/libruolean_compat.dylib \
  "$LEAN_LIB/Init" "$P/GUI/Native.olean" "$P/GUI.olean" "$P/examples/Hello.olean" main
