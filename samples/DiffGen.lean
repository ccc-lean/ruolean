import Samples

/-!
差分測試的期望值產生器。以 Lean 官方執行環境對每個案例求值，輸出 TSV：
  id, 函式名, 結果種類, 期望字串, 參數...
參數格式：n:<自然數> s:<字串> l:<自然數,...> a:<自然數,...> u:<UInt> f:<Float> b:<0|1>
這個檔案不參與一般測試；只在需要重新產生 golden 檔時執行（見 README）。
-/

def esc (s : String) : String :=
  (s.replace "\\" "\\\\").replace "\t" "\\t" |>.replace "\n" "\\n"

def emit (id fn rk exp : String) (args : List String) : IO Unit :=
  IO.println ("\t".intercalate ([id, fn, rk, esc exp] ++ args))

def csv (xs : List Nat) : String := ",".intercalate (xs.map toString)

def main : IO Unit := pure ()

#eval show IO Unit from do
  -- sumList / sumListAcc
  for n in [0:12] do
    let xs := (List.range n).map (· * 3 + 1)
    emit s!"sumList_{n}" "sumList" "nat" (toString (sumList xs)) [s!"l:{csv xs}"]
    emit s!"sumListAcc_{n}" "sumListAcc" "nat" (toString (sumListAcc 7 xs)) [s!"n:7", s!"l:{csv xs}"]
    emit s!"addOne_{n}" "addOne" "listnat" (toString (addOne xs)) [s!"l:{csv xs}"]
  -- headOr
  emit "headOr_nil" "headOr" "nat" (toString (headOr [])) ["l:"]
  for x in [0, 5, 99] do
    emit s!"headOr_{x}" "headOr" "nat" (toString (headOr [x, 6])) [s!"l:{x},6"]
  -- 閉包
  for n in [0:10] do
    emit s!"useClosure_{n}" "useClosure" "nat" (toString (useClosure n)) [s!"n:{n}"]
  -- 陣列
  for n in [0:8] do
    emit s!"buildArr_{n}" "buildArr" "arrnat" (toString (buildArr n #[])) [s!"n:{n}", "a:"]
  -- Pt（純量欄位）
  for n in [0, 1, 5, 255, 256, 1000] do
    emit s!"ptRound_{n}" "ptRound" "nat" (toString (ptRound n)) [s!"n:{n}"]
  -- UInt
  emit "wrap8_10" "wrap8" "uint" (toString (wrap8 10)) ["u:10"]
  emit "wrap8_250" "wrap8" "uint" (toString (wrap8 250)) ["u:250"]
  emit "mixU64_a" "mixU64" "uint" (toString (mixU64 12 5)) ["u:12", "u:5"]
  emit "mixU64_big" "mixU64" "uint" (toString (mixU64 9223372036854775808 2)) ["u:9223372036854775808", "u:2"]
  -- 字串
  emit "greet_world" "greet" "str" (greet "world") ["s:world"]
  emit "greet_empty" "greet" "str" (greet "") ["s:"]
  emit "strLen_unicode" "strLen" "nat" (toString (strLen "héllo")) ["s:héllo"]
  -- Nat
  for n in [0, 1, 10, 100] do
    emit s!"sumTo_{n}" "sumTo" "nat" (toString (sumTo n)) [s!"n:{n}"]
  for (a, b) in [(3, 10), (10, 3), (0, 0), (5, 5)] do
    emit s!"subSat_{a}_{b}" "subSat" "nat" (toString (subSat a b)) [s!"n:{a}", s!"n:{b}"]
  emit "mulTwo_21" "mulTwo" "nat" (toString (mulTwo 21)) ["n:21"]
  -- Float
  emit "fmath_3_4" "fmath" "float" (toString (fmath 3.0 4.0)) ["f:3.0", "f:4.0"]
  -- 大數
  for n in [0, 5, 18446744073709551615] do
    emit s!"bigAdd_{n}" "bigAdd" "nat" (toString (bigAdd n)) [s!"n:{n}"]
  for n in [0, 10, 25, 30] do
    emit s!"factBig_{n}" "factBig" "nat" (toString (factBig n)) [s!"n:{n}"]
  emit "bigMul_2_64" "bigMul" "nat" (toString (bigMul 18446744073709551616 18446744073709551616))
    ["n:18446744073709551616", "n:18446744073709551616"]
  emit "bigSub_2_64_1" "bigSub" "nat" (toString (bigSub 18446744073709551616 1)) ["n:18446744073709551616", "n:1"]
  emit "bigSub_1_2_64" "bigSub" "nat" (toString (bigSub 1 18446744073709551616)) ["n:1", "n:18446744073709551616"]
  emit "bigDiv_2_64_3" "bigDiv" "nat" (toString (bigDiv 18446744073709551616 3)) ["n:18446744073709551616", "n:3"]
  emit "bigMod_2_64p1_10" "bigMod" "nat" (toString (bigMod 18446744073709551617 10)) ["n:18446744073709551617", "n:10"]
  emit "bigShl_1" "bigShl" "nat" (toString (bigShl 1)) ["n:1"]
  emit "bigRepr_2_128" "bigRepr" "str" (toString (bigRepr 340282366920938463463374607431768211456))
    ["n:340282366920938463463374607431768211456"]
