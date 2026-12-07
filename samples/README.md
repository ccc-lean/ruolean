# samples

ruolean 測試用的 Lean 函式（由 `tests/run.rs` 等透過 olean 執行）。

    cd samples && lake build      # 產生 .lake/build/lib/lean/Samples.olean

ruolean 的測試預設讀取 `samples/.lake/build/lib/lean/Samples.olean`，可用環境變數 `RUOLEAN_SAMPLES_OLEAN` 覆蓋。
