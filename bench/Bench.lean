/-! ruolean 效能基準：與 `leanc` 編譯的原生執行檔比較。 -/

def isPrime (n : Nat) : Bool := Id.run do
  if n < 2 then return false
  let mut d := 2
  while d * d ≤ n do
    if n % d == 0 then return false
    d := d + 1
  return true

/-- 純數值迴圈（Nat 運算、分支）。 -/
def countPrimes (limit : Nat) : Nat := Id.run do
  let mut c := 0
  for n in [0:limit] do
    if isPrime n then c := c + 1
  return c

/-- 配置密集（List、String、閉包）。 -/
def listWork (n : Nat) : Nat :=
  let xs := (List.range n).map (fun i => toString (i * 7 % 1000))
  let ys := xs.filter (fun s => s.length == 3)
  (String.intercalate "," ys).length

/-- 規模從環境變數讀入（避免 Lean 在編譯期把常數輸入的結果預先算好）。 -/
def main : IO Unit := do
  let n := ((← IO.getEnv "BENCH_N").bind String.toNat?).getD 300000
  let t0 ← IO.monoMsNow
  let p := countPrimes n
  let t1 ← IO.monoMsNow
  let l := listWork n
  let t2 ← IO.monoMsNow
  IO.println s!"countPrimes {p} {t1 - t0} ms"
  IO.println s!"listWork {l} {t2 - t1} ms"
