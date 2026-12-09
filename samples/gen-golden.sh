#!/usr/bin/env bash
# 以目前的 lean 重新產生差分測試的期望值（tests/golden/samples.tsv）。
# 用法：cd samples && ./gen-golden.sh
set -euo pipefail
cd "$(dirname "$0")"
lake build                                   # 產生 Samples.olean（使用 lean-toolchain 指定的版本）
# lean 會把警告印到 stdout；只保留 TSV 行（含 tab 的行；BSD grep 沒有 -P，改用 awk）
LEAN_PATH=".lake/build/lib/lean" lean DiffGen.lean | awk '/\t/' > ../tests/golden/samples.tsv
echo "寫入 $(wc -l < ../tests/golden/samples.tsv) 個案例到 tests/golden/samples.tsv"
echo "Lean 版本: $(lean --version)"
echo "注意：tests/golden/samples.linux.tsv 是 Linux（glibc libm）上的平台相依覆蓋，以 scripts/linux-test.sh 產生"
