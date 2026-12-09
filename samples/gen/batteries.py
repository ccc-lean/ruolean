#!/usr/bin/env python3
"""產生 samples/Batteries.lean：差分測試用的「電池」函式（String → String）。

每個函式把輸入解析成數值清單，對所有組合跑一族運算，結果串成字串；
golden 由 Lean 官方執行環境產生（DiffGen.lean），ruolean 必須逐字相同。
"""
SIGNED = [("Int8", 8), ("Int16", 16), ("Int32", 32), ("Int64", 64), ("ISize", 64)]
UNSIGNED = [("UInt8", 8), ("UInt16", 16), ("UInt32", 32), ("UInt64", 64), ("USize", 64)]

out = ['''/-! 差分測試的電池函式（由 samples/gen/batteries.py 產生，勿手改）。 -/

def parseInts (s : String) : List Int :=
  (s.splitOn ",").filterMap fun t => t.trimAscii.toString.toInt?

def bstr (b : Bool) : String := if b then "1" else "0"
''']

for T, w in SIGNED:
    others = [o for o, _ in SIGNED if o != T]
    conv = " ++ \" \" ++ ".join(f"toString x.to{o}" for o in others if not (T == "ISize" and o == "ISize"))
    out.append(f'''
/-- {T}：算術、位元、比較、轉換（所有輸入配對）。 -/
def bat{T} (s : String) : String := Id.run do
  let xs := (parseInts s).map {T}.ofInt
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{{x}} {{-x}} {{~~~x}} {{x.abs}} {{x.toInt}} {{x.toFloat.toBits}} {{x.toFloat32.toBits}} " ++ {conv} ++ "]"
    for y in xs do
      r := r ++ s!"({{x + y}} {{x - y}} {{x * y}} {{x / y}} {{x % y}} {{x &&& y}} {{x ||| y}} {{x ^^^ y}} {{x <<< y}} {{x >>> y}} {{bstr (x == y)}}{{bstr (decide (x < y))}}{{bstr (decide (x ≤ y))}})"
  return r
''')
    out.append(f'''
def bat{T}OfNat (s : String) : String :=
  " ".intercalate ((parseInts s).map fun a => toString ({T}.ofNat a.toNat))
''')

for T, w in UNSIGNED:
    out.append(f'''
/-- {T}：取負、補數、log2、浮點與 BitVec 轉換、Bool 轉換。 -/
def bat{T} (s : String) : String := Id.run do
  let xs := (parseInts s).map fun a => {T}.ofNat a.toNat
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{{x}} {{-x}} {{~~~x}} {{x.log2}} {{x.toFloat.toBits}} {{x.toFloat32.toBits}} {{x.toBitVec.toNat}} {{({T}.ofBitVec x.toBitVec)}} {{(true.to{T})}} {{(false.to{T})}}]"
    for y in xs do
      r := r ++ s!"({{x + y}} {{x - y}} {{x * y}} {{x / y}} {{x % y}} {{x &&& y}} {{x ^^^ y}} {{x <<< y}} {{x >>> y}} {{bstr (decide (x < y))}})"
  return r
''')

open("samples/Batteries.lean", "w").write("".join(out))
print("寫入 samples/Batteries.lean")
