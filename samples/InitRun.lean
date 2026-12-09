module

/-! v1.14：`ruolean run` 在 main 之前依序執行模組初始化（模組系統的專案，例如 Mathlib，項目在 `.ir`）。 -/

initialize counter : IO.Ref Nat ← IO.mkRef 10

-- 沒有名稱的 `initialize`：宣告本身是要執行的 IO 動作
initialize do counter.modify (· + 5)

-- 初始化期間 IO.initializing 為 true
initialize do
  if (← IO.initializing) then counter.modify (· * 2)

public def main : IO Unit := do
  IO.println s!"counter={← counter.get} initializing={← IO.initializing}"
