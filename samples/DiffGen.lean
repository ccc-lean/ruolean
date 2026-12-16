import Samples
import Batteries
import KernelBattery

/-!
差分測試的期望值產生器。以 Lean 官方執行環境對每個案例求值，輸出 TSV：
  id, 函式名, 結果種類, 期望字串, 參數...
參數格式：n:<自然數> s:<字串> l:<自然數,...> a:<自然數,...> u:<UInt> f:<Float> b:<0|1>
這個檔案不參與一般測試；只在需要重新產生 golden 檔時執行（見 README）。
-/

def esc (s : String) : String :=
  ((s.replace "\\" "\\\\").replace "\t" "\\t" |>.replace "\n" "\\n").replace "\r" "\\r"

def emit (id fn rk exp : String) (args : List String) : IO Unit :=
  IO.println ("\t".intercalate ([id, fn, rk, esc exp] ++ args.map esc))

def csv (xs : List Nat) : String := ",".intercalate (xs.map toString)

def main : IO Unit := pure ()

#eval show IO Unit from do
  -- sumList / sumListAcc
  for n in [0:30] do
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
  for n in [0, 1, 5, 10, 25, 50, 100, 1000] do
    emit s!"sumTo_{n}" "sumTo" "nat" (toString (sumTo n)) [s!"n:{n}"]
  for (a, b) in [(3, 10), (10, 3), (0, 0), (5, 5), (1, 1), (100, 99), (99, 100), (1000, 7)] do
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

-- v0.2.2：核心 List / String 函式（經由 Samples 的包裝函式呼叫 Init 的 extern）
#eval show IO Unit from do
  let lists : List (List Nat) := [[], [7], [1, 2, 3], [0, 5, 6, 7, 8, 9, 10], (List.range 12).map (· * 3)]
  for xs in lists do
    emit s!"mapAdd1L_{xs.length}_{xs.foldl (· + ·) 0}" "mapAdd1L" "listnat" (toString (mapAdd1L xs)) [s!"l:{csv xs}"]
    emit s!"filterOddL_{xs.length}_{xs.foldl (· + ·) 0}" "filterOddL" "listnat" (toString (filterOddL xs)) [s!"l:{csv xs}"]
    emit s!"foldSumL_{xs.length}_{xs.foldl (· + ·) 0}" "foldSumL" "nat" (toString (foldSumL xs)) [s!"l:{csv xs}"]
    emit s!"lengthL_{xs.length}_{xs.foldl (· + ·) 0}" "lengthL" "nat" (toString (lengthL xs)) [s!"l:{csv xs}"]
    emit s!"showNatList_{xs.length}_{xs.foldl (· + ·) 0}" "showNatList" "str" (showNatList xs) [s!"l:{csv xs}"]
    for ys in lists do
      emit s!"appendL_{xs.length}_{ys.length}" "appendL" "listnat" (toString (appendL xs ys))
        [s!"l:{csv xs}", s!"l:{csv ys}"]
      emit s!"zipSumL_{xs.length}_{ys.length}" "zipSumL" "listnat" (toString (zipSumL xs ys))
        [s!"l:{csv xs}", s!"l:{csv ys}"]
  for n in [0, 1, 5, 12, 20] do
    emit s!"rangeL_{n}" "rangeL" "listnat" (toString (rangeL n)) [s!"n:{n}"]
    emit s!"digitsStr_{n}" "digitsStr" "str" (digitsStr n) [s!"n:{n}"]
  let strs : List String := ["", "a", "a,b,,c", "x", "hello,world", "one,two,three"]
  for s in strs do
    emit s!"splitComma_{s.length}" "splitComma" "liststr" (toString (splitComma s)) [s!"s:{s}"]
    emit s!"upperStr_{s.length}" "upperStr" "str" (upperStr s) [s!"s:{s}"]
    emit s!"charsOf_{s.length}" "charsOf" "charlist" (toString (charsOf s)) [s!"s:{s}"]
  for ss in [[], ["a"], ["a", "b", "c"], ["", "x"]] do
    emit s!"joinWords_{ss.length}" "joinWords" "str" (joinWords ss) [s!"ls:{",".intercalate ss}"]
    emit s!"concatAll_{ss.length}" "concatAll" "str" (concatAll ss) [s!"ls:{",".intercalate ss}"]
    emit s!"showStrList_{ss.length}" "showStrList" "str" (showStrList ss) [s!"ls:{",".intercalate ss}"]

-- v0.2.2：splitOn 的邊界情況（多字元分隔符會觸發部分匹配的回退）
#eval show IO Unit from do
  for (s, sep) in [("aaa", "aa"), ("abcab", "ab"), ("xyz", "q"), ("", ","), ("a,b", ""),
                   ("aaaa", "aa"), ("ababab", "aba"), ("x,,,y", ","), ("héllo wörld", "ö"), (",", ",")] do
    emit s!"splitBy_{s.length}_{sep.length}" "splitBy" "liststr" (toString (splitBy s sep))
      [s!"s:{s}", s!"s:{sep}"]


-- v0.6：Float32（回傳值以 toBits 的十進位做位元級比對）
#eval show IO Unit from do
  let pairs : List (Float32 × Float32) :=
    [(1.5, 2.5), (3.0, 4.0), (0.1, 0.2), (-2.5, 1.5), (1.0, 0.0), (0.0, 0.0), (100.25, 0.5)]
  for (a, b) in pairs do
    emit s!"f32add_{a}_{b}" "f32add" "f32bits" (toString (f32add a b).toBits) [s!"f:{a}", s!"f:{b}"]
    emit s!"f32sub_{a}_{b}" "f32sub" "f32bits" (toString (f32sub a b).toBits) [s!"f:{a}", s!"f:{b}"]
    emit s!"f32mul_{a}_{b}" "f32mul" "f32bits" (toString (f32mul a b).toBits) [s!"f:{a}", s!"f:{b}"]
    emit s!"f32div_{a}_{b}" "f32div" "f32bits" (toString (f32div a b).toBits) [s!"f:{a}", s!"f:{b}"]
    emit s!"f32lt_{a}_{b}" "f32lt" "bool" (toString (f32lt a b)) [s!"f:{a}", s!"f:{b}"]
    emit s!"f32le_{a}_{b}" "f32le" "bool" (toString (f32le a b)) [s!"f:{a}", s!"f:{b}"]
    emit s!"f32eq_{a}_{b}" "f32eq" "bool" (toString (f32eq a b)) [s!"f:{a}", s!"f:{b}"]
    emit s!"f32maxN_{a}_{b}" "f32maxN" "f32bits" (toString (f32maxN a b).toBits) [s!"f:{a}", s!"f:{b}"]
    emit s!"f32minN_{a}_{b}" "f32minN" "f32bits" (toString (f32minN a b).toBits) [s!"f:{a}", s!"f:{b}"]
    emit s!"f32max_{a}_{b}" "f32max" "f32bits" (toString (f32max a b).toBits) [s!"f:{a}", s!"f:{b}"]
    emit s!"f32min_{a}_{b}" "f32min" "f32bits" (toString (f32min a b).toBits) [s!"f:{a}", s!"f:{b}"]
  let singles : List Float32 := [2.0, 2.5, -3.7, 0.5, 100.125, 1e9, 0.0, -0.0]
  for a in singles do
    emit s!"f32neg_{a}" "f32neg" "f32bits" (toString (f32neg a).toBits) [s!"f:{a}"]
    emit s!"f32sqrt_{a}" "f32sqrt" "f32bits" (toString (f32sqrt a).toBits) [s!"f:{a}"]
    emit s!"f32abs_{a}" "f32abs" "f32bits" (toString (f32abs a).toBits) [s!"f:{a}"]
    emit s!"f32floor_{a}" "f32floor" "f32bits" (toString (f32floor a).toBits) [s!"f:{a}"]
    emit s!"f32ceil_{a}" "f32ceil" "f32bits" (toString (f32ceil a).toBits) [s!"f:{a}"]
    emit s!"f32round_{a}" "f32round" "f32bits" (toString (f32round a).toBits) [s!"f:{a}"]
    emit s!"f32bitsfn_{a}" "f32bits" "uint" (toString (f32bits a)) [s!"f:{a}"]
    emit s!"f32str_{a}" "f32str" "str" (f32str a) [s!"f:{a}"]
  for n in [0, 1, 7, 1000000, 4294967295] do
    emit s!"f32ofnat_{n}" "f32ofnat" "f32bits" (toString (f32ofnat n).toBits) [s!"n:{n}"]
  for (a, n) in [((1.5 : Float32), (3 : Int)), (1.5, -3), (2.0, 10), (3.5, 0)] do
    emit s!"f32scale_{a}_{n}" "f32scale" "f32bits" (toString (f32scale a n).toBits) [s!"f:{a}", s!"i:{n}"]
  -- 三角與超越函式（位元級比對）
  for a in [0.5, 1.0, 2.25] do
    emit s!"f32sin_{a}" "f32sin" "f32bits" (toString (f32sin a).toBits) [s!"f:{a}"]
    emit s!"f32cos_{a}" "f32cos" "f32bits" (toString (f32cos a).toBits) [s!"f:{a}"]
    emit s!"f32exp_{a}" "f32exp" "f32bits" (toString (f32exp a).toBits) [s!"f:{a}"]
    emit s!"f32log_{a}" "f32log" "f32bits" (toString (f32log a).toBits) [s!"f:{a}"]
  emit "f32pow_2_10" "f32pow" "f32bits" (toString (f32pow 2.0 10.0).toBits) ["f:2.0", "f:10.0"]
  emit "f32fma_1" "f32fma" "f32bits" (toString (f32fma 2.5 4.0 1.5).toBits) ["f:2.5", "f:4.0", "f:1.5"]

-- v0.6：UInt8/UInt64 邊界與大數運算
#eval show IO Unit from do
  for v in [0, 1, 127, 128, 255] do
    emit s!"wrap8_{v}b" "wrap8" "uint" (toString (wrap8 v)) [s!"u:{v}"]
  for (a, b) in [(0, 0), (1, 63), (63, 63), (32, 32)] do
    emit s!"mixU64_{a}_{b}" "mixU64" "uint" (toString (mixU64 a b)) [s!"u:{a}", s!"u:{b}"]
  for n in [36, 40, 100] do
    emit s!"bigAdd_{n}p" "bigAdd" "nat" (toString (bigAdd (2 ^ n))) [s!"n:{2 ^ n}"]
  for (a, b) in [(7, 3), (100, 33), (123456789, 987654321)] do
    emit s!"bigMul_{a}_{b}" "bigAdd" "nat" (toString (bigAdd (a * b))) [s!"n:{a * b}"]
  for s in ["a b", "  x  ", "「中文」", "tab\there"] do
    emit s!"greet_{s.length}_{(s.map fun c => c).length}" "greet" "str" (greet s) [s!"s:{s}"]
  for (s, sep) in [("a.b.c", "."), ("x", "."), ("...", "."), ("a,,b", ",")] do
    emit s!"splitBy_{s.length}_{sep.length}" "splitBy" "liststr" (toString (splitBy s sep)) [s!"s:{s}", s!"s:{sep}"]

-- v1.7：電池函式（Batteries.lean），覆蓋 lean.h inline 與執行期原語
def batInts : String :=
  "0,1,-1,2,-2,3,7,-7,100,-100,127,-128,128,-129,255,256,1000,-1000,32767,-32768,65535,65536," ++
  "2147483647,-2147483648,4294967295,4294967296,9223372036854775807,-9223372036854775808," ++
  "18446744073709551615,18446744073709551616,123456789012345678901234567890,-98765432109876543210"

#eval show IO Unit from do
  let fs : List (String × (String → String)) := [
    ("batInt8", batInt8), ("batInt16", batInt16), ("batInt32", batInt32), ("batInt64", batInt64), ("batISize", batISize),
    ("batInt8OfNat", batInt8OfNat), ("batInt16OfNat", batInt16OfNat), ("batInt32OfNat", batInt32OfNat),
    ("batInt64OfNat", batInt64OfNat), ("batISizeOfNat", batISizeOfNat),
    ("batUInt8", batUInt8), ("batUInt16", batUInt16), ("batUInt32", batUInt32), ("batUInt64", batUInt64), ("batUSize", batUSize),
    ("batFloat", batFloat), ("batInt", batInt), ("batNat", batNat)]
  for (n, f) in fs do
    emit n n "str" (f batInts) [s!"s:{batInts}"]
  for (t, i) in ["héllo wörld 123", "  Abc  ", "", "日本語テキスト", "ab cd", "x"].zipIdx do
    emit s!"batString_{i}" "batString" "str" (batString t) [s!"s:{t}"]
    emit s!"batArrays_{i}" "batArrays" "str" (batArrays t) [s!"s:{t}"]

#eval show IO Unit from do
  let dir := "/tmp/ruolean-iobattery"
  emit "ioBattery" "ioBattery" "iostr" (← ioBattery dir) [s!"s:{dir}"]

#eval show IO Unit from do
  emit "syncBattery" "syncBattery" "iostr" (← syncBattery "") ["s:"]

#eval show IO Unit from do
  for t in ["x", "αβ"] do
    emit s!"batExpr_{t}" "batExpr" "str" (batExpr t) [s!"s:{t}"]

#eval show IO Unit from do
  emit "uvBattery" "uvBattery" "iostr" (← uvBattery "") ["s:"]

#eval show IO Unit from do
  emit "kernelBattery" "kernelBattery" "iostr" (← kernelBattery "") ["s:"]

#eval show IO Unit from do
  emit "refCancelBattery" "refCancelBattery" "iostr" (← refCancelBattery "") ["s:"]

#eval show IO Unit from do
  emit "initBattery" "initBattery" "iostr" (← initBattery "") ["s:"]
  emit "closureBattery" "closureBattery" "str" (closureBattery "abcd") ["s:abcd"]

#eval show IO Unit from do
  emit "v437Battery" "v437Battery" "str" (v437Battery "abc") ["s:abc"]
  emit "v437IoBattery" "v437IoBattery" "iostr" (← v437IoBattery "") ["s:"]

#eval show IO Unit from do
  emit "inlineBattery" "inlineBattery" "str" (inlineBattery "abc") ["s:abc"]

#eval show IO Unit from do
  emit "bigClosureBattery" "bigClosureBattery" "iostr" (← bigClosureBattery "") ["s:"]
