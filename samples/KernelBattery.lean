import Lean.Environment
import Lean.AddDecl
import Batteries

/-! Kernel 型別檢查（v1.10：Lean 執行期模式，呼叫 libleanshared 的 C++ kernel）。 -/

open Lean

def kAdd (env : Environment) (d : Declaration) : Except String Environment :=
  match env.addDeclCore (200000 * 1000).toUSize 512 d none with
  | .ok e => .ok e
  | .error _ => .error "rejected"

def mkDef (n : Name) (ty v : Expr) : Declaration :=
  .defnDecl { name := n, levelParams := [], type := ty, value := v, hints := ReducibilityHints.abbrev, safety := .safe }

def kernelBattery (_ : String) : IO String := do
  let env0 ← mkEmptyEnvironment
  let A := mkConst `A
  let decls := [
    Declaration.axiomDecl { name := `A, levelParams := [], type := mkSort levelOne, isUnsafe := false },
    Declaration.axiomDecl { name := `a, levelParams := [], type := A, isUnsafe := false },
    Declaration.axiomDecl { name := `f, levelParams := [], type := (mkForall `x BinderInfo.default A A), isUnsafe := false },
    mkDef `idA (mkForall `x BinderInfo.default A A) (mkLambda `x BinderInfo.default A (mkBVar 0)),
    mkDef `twice (mkForall `x BinderInfo.default A A) (mkLambda `x BinderInfo.default A (mkApp (mkConst `f) (mkApp (mkConst `f) (mkBVar 0))))]
  let mut env := env0
  let mut r := ""
  for d in decls do
    match kAdd env d with
    | .ok e => env := e; r := r ++ "+"
    | .error m => r := r ++ s!"[{m}]"
  let a := mkConst `a
  let e1 := mkApp (mkConst `idA) a
  let e2 := mkApp (mkConst `twice) (mkApp (mkConst `idA) a)
  let show? : Except Kernel.Exception Expr → String
    | .ok e => exprShow e
    | .error _ => "error"
  let showB : Except Kernel.Exception Bool → String
    | .ok b => toString b
    | .error _ => "error"
  r := r ++ s!" whnf1={show? (Kernel.whnf env {} e1)} whnf2={show? (Kernel.whnf env {} e2)}"
  r := r ++ s!" eq1={showB (Kernel.isDefEq env {} e1 a)} eq2={showB (Kernel.isDefEq env {} e2 (mkApp (mkConst `f) (mkApp (mkConst `f) a)))}"
  r := r ++ s!" neq={showB (Kernel.isDefEq env {} e1 (mkApp (mkConst `f) a))}"
  r := r ++ s!" check={show? (Kernel.check env {} e2)} checkBad={show? (Kernel.check env {} (mkApp a a))}"
  -- 型別錯誤的定義應被拒絕；不檢查時則接受
  let bad := mkDef `bad A (mkSort levelZero)
  r := r ++ s!" bad={match kAdd env bad with | .ok _ => "accepted" | .error m => m}"
  let unchecked : String := match Kernel.Environment.addDeclWithoutChecking env.toKernelEnv bad with
    | Except.ok e => toString (e.find? `bad).isSome
    | Except.error _ => "error"
  r := r ++ s!" unchecked={unchecked}"
  r := r ++ s!" contains={env.contains `twice}/{env.contains `nope}"
  return r
