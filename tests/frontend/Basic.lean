def fib : Nat → Nat
  | 0 => 0
  | 1 => 1
  | n + 2 => fib n + fib (n + 1)

theorem fib_pos : 0 < fib 5 := by decide

structure Point where
  x : Nat
  y : Nat
deriving Repr, BEq

#eval fib 20
#eval ({ x := 1, y := 2 } : Point)
#check @List.map
example (a b : Nat) : a + b = b + a := by omega
theorem bad : 1 = 2 := by simp
