#!/bin/bash
# leanai 的端對端比對（v1.27）：原生 Lean 與 ruolean 的結果要相同。
#
#   scripts/leanai-check.sh [build] [run] [ffi] [exe] [par] [apps] [tests]      （預設全部都做）
#
#   build：Lake 以 ruolean（混合模式）從頭建置 leanai，產物與原生建置逐檔比較
#   run  ：`lean --run` 測試腳本與純 Lean 執行檔（`ruolean run`）的輸出比較
#   ffi  ：建置 leanai 的 Rust/C 後端（TLS、DB、ffmpeg、IR/Metal），以 leanffi 包成 dylib，
#          `ruolean run --native` 執行需要 FFI 的執行檔並比較
#   exe  ：（v1.34）同樣的執行檔改用 `ruolean exe --lake <名稱>`：根模組與 FFI 都取自 Lake 的連結設定，
#          不需要手寫的 leanffi 參數
#   par  ：（v1.39）多個 ruolean 同時冷啟動（空的機器碼快取）：每個的輸出都要與原生相同，
#          之後再執行一次要全部從快取載入（快取沒有損壞）
#   apps ：（v1.40）其餘的執行檔以 `ruolean exe --lake` 執行：批次型比較輸出，網頁伺服器比較各路徑的回應。
#          不測的：guihello、guiprogress（需要另外建置的 GUI shim）；mnist、irnnmnist、llm（需要另外下載的資料）
#   tests：（v1.40）leanai 所有 `tests/` 下有 `main` 的檔案，原生 `lean --run` 與 `ruolean lean --run` 比較
#          （包括因缺資料檔而失敗的：錯誤訊息與結束碼也要相同）
#
# 環境變數：LEANAI（leanai 原始碼，預設 ../leanai）、WORK（工作目錄，預設 target/leanai-check）。
# 只複製 leanai 的 git 檔案到 WORK，不修改原本的專案。依序執行，同一時間最多一個原生加一個 ruolean 行程
# （lake 建置時為 Lake 的平行數；混合模式每個行程約 350 MB）。
set -u
here=$(cd "$(dirname "$0")/.." && pwd)
LEANAI=${LEANAI:-"$here/../leanai"}
WORK=${WORK:-"$here/target/leanai-check"}
R="$here/target/release/ruolean"
TC="$HOME/.elan/toolchains/leanprover--lean4---v4.37.0"
steps=${*:-build run ffi exe par apps tests}
fails=0
pass() { echo "  通過  $*"; }
fail() { echo "  失敗  $*"; fails=$((fails + 1)); }
to() { local t=$1; shift; perl -e 'alarm shift; exec @ARGV' "$t" "$@"; }

[ -x "$R" ] || { echo "先 cargo build --release" >&2; exit 1; }
mkdir -p "$WORK"
copy() { # copy <目錄>：leanai 的 git 檔案
  rm -rf "$1"; mkdir -p "$1"
  (cd "$LEANAI" && git ls-files | tar cf - -T -) | (cd "$1" && tar xf -)
}
if [ ! -d "$WORK/native/.lake/build/lib/lean" ]; then
  echo "== 原生建置 leanai（基準）"
  copy "$WORK/native"
  (cd "$WORK/native" && lake build >"$WORK/native.log" 2>&1) || { echo "原生建置失敗，見 $WORK/native.log"; exit 1; }
fi
N="$WORK/native"

# ───────── build ─────────
if [[ " $steps " == *" build "* ]]; then
  echo "== Lake 以 ruolean 建置 leanai"
  sys=$("$here/scripts/ruolean-sysroot.sh" "$WORK/sysroot")
  copy "$WORK/ruolean"
  t0=$(date +%s)
  if (cd "$WORK/ruolean" && LAKE_OVERRIDE_LEAN=1 LEAN_SYSROOT="$sys" lake build >"$WORK/ruolean.log" 2>&1); then
    pass "lake build（$(( $(date +%s) - t0 )) s）"
  else
    fail "lake build（見 $WORK/ruolean.log）"
  fi
  total=0; diffs=()
  while read -r f; do
    total=$((total + 1))
    cmp -s "$N/.lake/build/$f" "$WORK/ruolean/.lake/build/$f" || diffs+=("$f")
  done < <(cd "$WORK/ruolean/.lake/build" && find lib ir -type f \( -name '*.olean' -o -name '*.ilean' -o -name '*.c' \) | sort)
  # 以 ruolean 建置的產物為準（原生目錄之後的步驟會另外建執行檔，產物比較多）
  # Lean 自己在平行建置下的不確定性：不同的模組單獨重新編譯，原生 lean 與 ruolean 的結果要相同
  bad=0
  for f in "${diffs[@]}"; do
    case $f in lib/lean/*.olean) ;; *) bad=$((bad + 1)); echo "    不同：$f"; continue ;; esac
    m=${f#lib/lean/}; m=${m%.olean}
    src=$(cd "$N" && find . -path ./.lake -prune -o -path "*/$m.lean" -print | head -1)
    setup="$N/.lake/build/ir/$m.setup.json"
    (cd "$N" && LEAN_PATH=.lake/build/lib/lean "$TC/bin/lean" "$src" -o "$WORK/a.olean" --setup "$setup" >/dev/null 2>&1)
    (cd "$N" && LEAN_PATH=.lake/build/lib/lean RUOLEAN_JIT_TOOLCHAIN=0 "$R" lean "$src" -o "$WORK/b.olean" --setup "$setup" >/dev/null 2>&1)
    cmp -s "$WORK/a.olean" "$WORK/b.olean" || { bad=$((bad + 1)); echo "    單獨編譯仍不同：$f"; }
  done
  if [ $bad -eq 0 ]; then pass "產物 $total 個（${#diffs[@]} 個 olean 因平行建置而異，單獨編譯相同）"; else fail "產物 $bad 個不同"; fi
fi

# ───────── run ─────────
cmp_out() { # cmp_out <名稱> <原生指令…> -- <ruolean 指令…>
  local name=$1; shift
  local a=() b=() side=a
  for x in "$@"; do if [ "$x" = -- ]; then side=b; elif [ $side = a ]; then a+=("$x"); else b+=("$x"); fi; done
  local oa ob ra rb
  oa=$(cd "$N" && to 300 "${a[@]}" 2>&1 </dev/null); ra=$?
  ob=$(cd "$N" && to 600 "${b[@]}" 2>&1 </dev/null); rb=$?
  # 排除含計時或記憶體位址的行
  local f='matmul 512×512|^\[libx264 @'
  if [ $ra = $rb ] && [ "$(grep -Ev "$f" <<<"$oa")" = "$(grep -Ev "$f" <<<"$ob")" ]; then pass "$name"; else
    fail "$name（結束碼 $ra/$rb）"; diff <(echo "$oa") <(echo "$ob") | head -6; fi
}
if [[ " $steps " == *" run "* ]]; then
  echo "== lean --run 測試腳本"
  export LEAN_PATH="$N/.lake/build/lib/lean"
  # tests/ 下的測試在 tests 步驟
  for s in sci/tensor/examples/Demo.lean util/lib/examples/RngDemo.lean util/lib/examples/ZipDemo.lean; do
    [ -f "$N/$s" ] || { fail "$s 不存在"; continue; }
    cmp_out "$s" "$TC/bin/lean" --run "$s" -- env RUOLEAN_JIT_TOOLCHAIN=0 "$R" lean --run "$s"
  done
  unset LEAN_PATH
  echo "== 純 Lean 執行檔（ruolean run）"
  (cd "$N" && lake build clidemo optdemo ctnpdemo milpdemo iterdemo world >/dev/null 2>&1)
  O=.lake/build/lib/lean
  for spec in "clidemo examples/CliDemo --help" "optdemo OptDemo" "ctnpdemo NpDemo" "milpdemo MilpDemo" \
      "iterdemo IterToolsDemo" "world examples/WorldMain --episodes 3 --seed 7"; do
    read -r e root args <<<"$spec"
    # shellcheck disable=SC2086
    cmp_out "$e" ./.lake/build/bin/$e $args -- "$R" run $O/$root.olean main $args
  done
fi

# ───────── ffi ─────────
if [[ " $steps " == *" ffi "* ]]; then
  echo "== 需要 FFI 的執行檔（leanffi＋ruolean run --native）"
  (cd "$N" && sh web/framework/tls/build.sh >/dev/null && sh util/db/build.sh >/dev/null && sh util/ir/build.sh >/dev/null) \
    || { fail "建置 Rust/C 後端"; exit 1; }
  (cd "$N" && lake build dbtest dbdemo agent frozenlake cartpole ffmpegtest irnntest irnndemo >/dev/null 2>&1)
  mkdir -p "$WORK/mps" && rm -f "$WORK/mps/libmpsmm.a" && ar rcs "$WORK/mps/libmpsmm.a" "$N/util/ir/metal/build/mps_matmul.o"
  ffi() { # ffi <目標目錄> <C shims> <libs> <link args> [cflags]
    (cd "$here/leanffi" && CARGO_TARGET_DIR="$1" RUOLEAN_FFI_GUI=0 RUOLEAN_FFI_C="$2" RUOLEAN_FFI_LIBS="$3" \
      RUOLEAN_FFI_LINK_ARGS="$4" RUOLEAN_FFI_CFLAGS="${5:-}" cargo build --release --quiet) && echo "$1/release/libruolean_leanffi.dylib"
  }
  D1=$(ffi "$WORK/ffi-app" "$N/web/framework/tls/c/leanweb_tls.c:$N/util/db/c/leanai_db.c:$N/util/ffmpeg/c/leanai_ffmpeg_shim.c" \
    "$N/web/framework/tls/target/release=leantls:$N/util/db/rs/target/release=leanai_db_rs" \
    "-framework Security -framework CoreFoundation -framework SystemConfiguration -L/opt/homebrew/lib -lavformat -lavcodec -lswscale -lswresample -lavfilter -lavutil" \
    "-I/opt/homebrew/include") || { fail "leanffi（TLS/DB/ffmpeg）"; exit 1; }
  D2=$(ffi "$WORK/ffi-ir" "$N/util/ir/c/leanai_ir.c:$N/util/ir/metal/mps_shim.c" \
    "$N/util/ir/rs/target/release=leanai_ir_rs:$WORK/mps=mpsmm" \
    "-framework Metal -framework MetalPerformanceShaders -framework Foundation -lc++ -lobjc") || { fail "leanffi（IR）"; exit 1; }
  O=.lake/build/lib/lean
  cmp_out dbtest ./.lake/build/bin/dbtest -- "$R" run --native "$D1" $O/examples/DbTestMain.olean main
  cmp_out dbdemo ./.lake/build/bin/dbdemo -- "$R" run --native "$D1" $O/examples/DbMain.olean main
  cmp_out "agent --help" ./.lake/build/bin/agent --help -- "$R" run --native "$D1" $O/examples/AgentMain.olean main --help
  cmp_out ffmpegtest ./.lake/build/bin/ffmpegtest -- "$R" run --native "$D1" $O/examples/FfmpegTestMain.olean main
  cmp_out irnntest ./.lake/build/bin/irnntest -- "$R" run --native "$D2" $O/examples/IrnnTestMain.olean main
  cmp_out irnndemo ./.lake/build/bin/irnndemo -- "$R" run --native "$D2" $O/examples/IrnnDemo.olean main
  # human 模式的網頁伺服器：首頁要相同
  for spec in "frozenlake examples/FrozenLakeMain 18797" "cartpole examples/CartPoleMain 18798"; do
    read -r e root port <<<"$spec"
    (cd "$N" && exec ./.lake/build/bin/$e --mode human --port $((port + 100)) >/dev/null 2>&1) & a=$!
    (cd "$N" && exec "$R" run --native "$D1" $O/$root.olean main --mode human --port "$port" >/dev/null 2>&1) & b=$!
    for _ in $(seq 1 60); do curl -sf "http://127.0.0.1:$port/" >/dev/null && curl -sf "http://127.0.0.1:$((port + 100))/" >/dev/null && break; sleep 1; done
    x=$(curl -sf "http://127.0.0.1:$((port + 100))/" | md5); y=$(curl -sf "http://127.0.0.1:$port/" | md5)
    if [ -n "$x" ] && [ "$x" = "$y" ] && [ "$x" != d41d8cd98f00b204e9800998ecf8427e ]; then pass "$e（human 模式首頁）"; else fail "$e（human 模式首頁）"; fi
    pkill -9 -P $a 2>/dev/null; pkill -9 -P $b 2>/dev/null; kill -9 $a $b 2>/dev/null; wait $a $b 2>/dev/null
  done
fi

# ───────── exe ─────────
if [[ " $steps " == *" exe "* ]]; then
  echo "== ruolean exe --lake（Lake 的執行檔設定）"
  (cd "$N" && sh web/framework/tls/build.sh >/dev/null && sh util/db/build.sh >/dev/null && sh util/ir/build.sh >/dev/null) \
    || { fail "建置 Rust/C 後端"; exit 1; }
  (cd "$N" && lake build clidemo optdemo iterdemo world dbtest dbdemo agent frozenlake cartpole ffmpegtest irnntest irnndemo >/dev/null 2>&1)
  # 第一次使用時建置共用的 FFI 執行期（會印一行提示），先做掉，不算在比較裡
  (cd "$N" && "$R" exe --lake dbtest >/dev/null 2>&1)
  for spec in "clidemo --help" "optdemo" "iterdemo" "world --episodes 3 --seed 7" "dbtest" "dbdemo" "agent --help" \
      "ffmpegtest" "irnntest" "irnndemo"; do
    read -r e args <<<"$spec"
    # shellcheck disable=SC2086
    cmp_out "exe $e" ./.lake/build/bin/$e $args -- "$R" exe --lake "$e" $args
  done
  for spec in "frozenlake 18897" "cartpole 18898"; do
    read -r e port <<<"$spec"
    (cd "$N" && exec ./.lake/build/bin/$e --mode human --port $((port + 100)) >/dev/null 2>&1) & a=$!
    (cd "$N" && exec "$R" exe --lake "$e" --mode human --port "$port" >/dev/null 2>&1) & b=$!
    for _ in $(seq 1 90); do curl -sf "http://127.0.0.1:$port/" >/dev/null && curl -sf "http://127.0.0.1:$((port + 100))/" >/dev/null && break; sleep 1; done
    x=$(curl -sf "http://127.0.0.1:$((port + 100))/" | md5); y=$(curl -sf "http://127.0.0.1:$port/" | md5)
    if [ -n "$x" ] && [ "$x" = "$y" ] && [ "$x" != d41d8cd98f00b204e9800998ecf8427e ]; then pass "exe $e（human 模式首頁）"; else fail "exe $e（human 模式首頁）"; fi
    pkill -9 -P $a 2>/dev/null; pkill -9 -P $b 2>/dev/null; kill -9 $a $b 2>/dev/null; wait $a $b 2>/dev/null
  done
fi

# ───────── par ─────────
if [[ " $steps " == *" par "* ]]; then
  echo "== 多個 ruolean 同時冷啟動（機器碼快取的鎖）"
  (cd "$N" && lake build iterdemo world >/dev/null 2>&1)
  cc=$(mktemp -d)
  for spec in "iterdemo" "world --episodes 3 --seed 7"; do
    read -r e args <<<"$spec"
    # shellcheck disable=SC2086
    (cd "$N" && ./.lake/build/bin/$e $args >"$cc/$e.native" 2>/dev/null)
    pids=()
    for i in 1 2 3; do
      # shellcheck disable=SC2086
      (cd "$N" && RUOLEAN_CODE_CACHE="$cc/code" exec "$R" exe --lake "$e" $args >"$cc/$e.$i" 2>/dev/null) & pids+=($!)
    done
    wait "${pids[@]}"
    ok=1
    for i in 1 2 3; do cmp -s "$cc/$e.native" "$cc/$e.$i" || ok=0; done
    # shellcheck disable=SC2086
    warm=$(cd "$N" && RUOLEAN_CODE_CACHE="$cc/code" RUOLEAN_TIMING=1 "$R" exe --lake "$e" $args 2>&1 >"$cc/$e.w" | grep -c "新編譯 0 個")
    cmp -s "$cc/$e.native" "$cc/$e.w" || ok=0
    if [ $ok = 1 ] && [ "$warm" = 1 ]; then pass "par $e（3 個同時冷啟動，之後全部從快取載入）"; else fail "par $e"; fi
  done
  rm -rf "$cc"
fi

# ───────── apps ─────────
if [[ " $steps " == *" apps "* ]]; then
  echo "== 其餘執行檔（ruolean exe --lake）"
  (cd "$N" && sh web/framework/tls/build.sh >/dev/null && sh util/db/build.sh >/dev/null && sh util/ir/build.sh >/dev/null) \
    || { fail "建置 Rust/C 後端"; exit 1; }
  batch=(gomoku leanrepl colabkernel gymenv videomlp guiprotocoltest irtest irnnconnect4 world_ppo irnngpt imgtool graphdrawdemo)
  web=(snakedemo phaserdemo threedemo snakeonline rubixdemo tetrisdemo notebookdemo colabapp frameworkdemo astardemo)
  (cd "$N" && lake build "${batch[@]}" "${web[@]}" >/dev/null 2>&1) || { fail "原生建置執行檔"; exit 1; }
  (cd "$N" && "$R" exe --lake irtest >/dev/null 2>&1) # FFI 執行期的建置訊息不算在比較裡
  # repl.in 也當成「已存在的檔案」：irnnconnect4 train 拒絕覆寫，main 的 IO 錯誤訊息與結束碼要相同
  printf '#eval 1 + 1\n#eval "ab".length\n' >"$WORK/repl.in"
  cmp_out "exe leanrepl" sh -c './.lake/build/bin/leanrepl <"$0"' "$WORK/repl.in" -- \
    sh -c '"$1" exe --lake leanrepl <"$0"' "$WORK/repl.in" "$R"
  for spec in "colabkernel" "gymenv --env CartPole-v1 --episodes 20 --seed 3" "videomlp" "guiprotocoltest" "irtest" \
      "irnnconnect4 selftest" "irnnconnect4 train --out $WORK/repl.in" "world_ppo --selftest" "irnngpt data/corpus/gpt-zh.txt 30 $WORK/irnngpt.bin" \
      "imgtool hist util/gui/native/icons/icon.png" "graphdrawdemo" "gomoku c c"; do
    read -r e args <<<"$spec"
    # shellcheck disable=SC2086
    cmp_out "exe $e" ./.lake/build/bin/$e $args -- "$R" exe --lake "$e" $args
  done
  # 網頁伺服器：原生在 port+100，各路徑的回應要相同（PORT 換成實際的 port）
  for spec in "snakedemo 18801 PORT|/" "phaserdemo 18802 PORT nobrowser|/" "threedemo 18803 PORT nobrowser|/" \
      "snakeonline 18804 PORT nobrowser|/" "rubixdemo 18805 PORT nobrowser|/" "tetrisdemo 18806 PORT nobrowser|/" \
      "notebookdemo 18807 --port PORT|/" "colabapp 18808 --port PORT|/" "frameworkdemo 18809 PORT|/ /items /openapi.json" \
      "astardemo 18810 PORT|/ /?m=1 /?m=2"; do
    IFS='|' read -r head paths <<<"$spec"
    read -r e port args <<<"$head"
    (cd "$N" && exec ./.lake/build/bin/$e ${args//PORT/$((port + 100))} >/dev/null 2>&1 </dev/null) & a=$!
    (cd "$N" && exec "$R" exe --lake "$e" ${args//PORT/$port} >/dev/null 2>&1 </dev/null) & b=$!
    for _ in $(seq 1 120); do curl -s -o /dev/null "http://127.0.0.1:$port/" && curl -s -o /dev/null "http://127.0.0.1:$((port + 100))/" && break; sleep 1; done
    bad=""
    for p in $paths; do
      x=$(curl -s "http://127.0.0.1:$((port + 100))$p" | md5); y=$(curl -s "http://127.0.0.1:$port$p" | md5)
      [ "$x" = "$y" ] && [ "$x" != d41d8cd98f00b204e9800998ecf8427e ] || bad="$bad $p"
    done
    if [ -z "$bad" ]; then pass "exe $e（網頁：$paths）"; else fail "exe $e（網頁：$bad 不同）"; fi
    pkill -9 -P $a 2>/dev/null; pkill -9 -P $b 2>/dev/null; kill -9 $a $b 2>/dev/null; wait $a $b 2>/dev/null
  done
fi

# ───────── tests ─────────
if [[ " $steps " == *" tests "* ]]; then
  echo "== leanai 的 tests（lean --run）"
  (cd "$N" && lake build Mc Anim Office >/dev/null 2>&1) || { fail "建置測試需要的函式庫"; exit 1; }
  # TypedCheck 要先手動編譯 examples/TypedModels（見該檔的說明）
  mkdir -p "$WORK/typednn/examples"
  (cd "$N" && LEAN_PATH=.lake/build/lib/lean "$TC/bin/lean" --root=ai/nn -o "$WORK/typednn/examples/TypedModels.olean" \
    ai/nn/examples/TypedModels.lean >/dev/null 2>&1) || fail "編譯 examples/TypedModels"
  export LEAN_PATH="$WORK/typednn:$N/.lake/build/lib/lean"
  while read -r s; do
    grep -q '^def main' "$N/$s" || continue # 沒有 main 的在編譯時檢查（build 步驟）
    cmp_out "$s" "$TC/bin/lean" --run "$s" -- env RUOLEAN_JIT_TOOLCHAIN=0 "$R" lean --run "$s"
  done < <(cd "$N" && find . -path ./.lake -prune -o -path '*/tests/*.lean' -print | sed 's|^\./||' | sort)
  unset LEAN_PATH
fi

echo "== 失敗 $fails 項"
[ $fails -eq 0 ]
