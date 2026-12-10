import Lean

/-! v1.15：Lean 編譯器前端的驅動程式（同 `lean` 執行檔的主要工作）。
`leandriver <檔案.lean> [輸出.olean]`：解析並展開檔案、印出訊息，可選擇寫出 olean。
原生版本（`lake build leandriver`）是 ruolean 以 JIT 執行時的比對基準。 -/

open Lean Elab

unsafe def main (args : List String) : IO UInt32 := do
  let file :: rest := args
    | IO.eprintln "用法: leandriver <檔案.lean> [輸出.olean]"; return 2
  let input ← IO.FS.readFile file
  Lean.initSearchPath (← Lean.findSysroot)
  Lean.enableInitializersExecution
  -- 循序展開（不用背景 Task），讓訊息順序固定
  let opts := Elab.async.set {} false
  let olean? := rest.head?.map System.FilePath.mk
  let env? ← runFrontend input opts file `Main (oleanFileName? := olean?)
  return if env?.isSome then 0 else 1
