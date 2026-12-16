import Lean
import Lean.Shell

/-! Lean 編譯器前端的驅動程式，命令列與 `lean` 執行檔相同（v1.26 起）。

Lean 4.37 的 `lean` 執行檔只在 C++ 裡用 `getopt_long` 切開參數，其餘全部交給 `Lean.Shell`
（`ShellOptions.process` 處理每個選項，`shellMain` 執行）。這裡用 Lean 重寫那一層參數切分，
所以 Lake 傳給 `lean` 的參數（`-o -i -c --setup --json`、`--githash` 等）都能直接使用。
原生版本（`lake build leandriver`）是 ruolean 以 JIT 執行時的比對基準。

選項與 `lean` 完全相同（包括預設的平行展開 `Elab.async=true`，寫出的 olean 與 `lean` 逐位元組相同）。 -/

open Lean

/-- `Lean.ShellOptions`（`Lean.Shell` 是 module 系統的私有宣告，只能經由它匯出的 C 符號使用；
仍要 import 它，全部 JIT 時這些 extern 才會連到 JIT 的版本，而不是 libleanshared 的原生版本）。 -/
opaque ShellOpts : NonemptyType
instance : Nonempty ShellOpts.type := ShellOpts.property

@[extern "lean_shell_options_mk"] opaque shellOptionsMk : Unit → ShellOpts.type
@[extern "lean_shell_options_process"]
opaque shellOptionsProcess : ShellOpts.type → Char → Option String → EIO UInt32 ShellOpts.type
@[extern "lean_shell_main"] opaque shellMain : List String → ShellOpts.type → IO UInt32

/-- 長選項：名稱 → (選項字元, 是否需要參數)。與 `lean --help` 及 `Lean.Shell` 的 `process` 對應。 -/
def longOpts : List (String × Char × Bool) := [
  ("help", 'h', false), ("features", 'f', false), ("version", 'v', false),
  ("short-version", 'V', false), ("githash", 'g', false), ("run", 'r', false),
  ("o", 'o', true), ("i", 'i', true), ("c", 'c', true), ("bc", 'b', true),
  ("stdin", 'I', false), ("root", 'R', true), ("trust", 't', true), ("quiet", 'q', false),
  ("memory", 'M', true), ("timeout", 'T', true), ("threads", 'j', true), ("tstack", 's', true),
  ("server", 'S', false), ("worker", 'W', false), ("plugin", 'p', true),
  ("load-dynlib", 'l', true), ("setup", 'u', true), ("json", 'J', false), ("error", 'E', true),
  ("deps", 'd', false), ("src-deps", 'O', false), ("deps-json", 'N', false),
  ("print-prefix", 'x', false), ("print-libdir", 'L', false), ("profile", 'P', false),
  ("stats", 'a', false), ("debug", 'B', true), ("incr-save", 'Y', true),
  ("incr-load", 'Z', true), ("incr-header-save", 'H', true)]

/-- 需要參數的短選項。 -/
def shortWithArg : List Char := ['o', 'i', 'c', 'b', 'R', 't', 'M', 'T', 'j', 's', 'p', 'l', 'E', 'D', 'B']

/-- 短選項（含不需要參數的）。 -/
def shortOpts : List Char := shortWithArg ++ ['h', 'v', 'V', 'g', 'q', 'e']

/-- 切分命令列：回傳 (選項, 位置參數)。`--run` 之後第一個位置參數（檔名）以後的全部交給程式。 -/
partial def splitArgs (args : List String) : Except String (Array (Char × Option String) × List String) :=
  go args #[] #[] false
where
  go : List String → Array (Char × Option String) → Array String → Bool →
      Except String (Array (Char × Option String) × List String)
    | [], opts, pos, _ => .ok (opts, pos.toList)
    | a :: rest, opts, pos, run =>
      if run && !pos.isEmpty then .ok (opts, pos.toList ++ a :: rest)
      else if a == "--" then .ok (opts, pos.toList ++ rest)
      else if a.startsWith "--" then
        let body := (a.drop 2).copy
        let (name, val?) := match body.splitOn "=" with
          | [n] => (n, none)
          | n :: vs => (n, some ("=".intercalate vs))
          | [] => (body, none)
        match longOpts.find? (·.1 == name) with
        | none => .error s!"unknown option '--{name}'"
        | some (_, c, needs) =>
          if needs then
            match val?, rest with
            | some v, _ => go rest (opts.push (c, some v)) pos (run || c == 'r')
            | none, v :: rest' => go rest' (opts.push (c, some v)) pos (run || c == 'r')
            | none, [] => .error s!"option '--{name}' requires an argument"
          else if val?.isSome then .error s!"option '--{name}' doesn't allow an argument"
          else go rest (opts.push (c, none)) pos (run || c == 'r')
      else if a.startsWith "-" && a.length > 1 then
        let c := String.Pos.Raw.get a ⟨1⟩
        if !shortOpts.contains c then .error s!"invalid option -- '{c}'"
        else if shortWithArg.contains c then
          if a.length > 2 then go rest (opts.push (c, some (a.drop 2).copy)) pos run
          else match rest with
            | v :: rest' => go rest' (opts.push (c, some v)) pos run
            | [] => .error s!"option requires an argument -- '{c}'"
        else if a.length > 2 then .error s!"invalid option '{a}'"
        else go rest (opts.push (c, none)) pos run
      else go rest opts (pos.push a) run

unsafe def main (args : List String) : IO UInt32 := do
  let (opts, pos) ← match splitArgs args with
    | .ok r => pure r
    | .error e => do IO.eprintln s!"lean: {e}"; return 1
  -- 搜尋路徑：LEAN_PATH 加上工具鏈（同 C++ shell 的 `init_search_path`）
  Lean.initSearchPath (← Lean.findSysroot)
  Lean.enableInitializersExecution
  let mut sopts := shellOptionsMk ()
  for (c, arg?) in opts do
    match ← (shellOptionsProcess sopts c arg?).toBaseIO with
    | Except.ok o => sopts := o
    | Except.error code => return code
  shellMain pos sopts
