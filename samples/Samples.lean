def sumList : List Nat → Nat
  | []      => 0
  | x :: xs => x + sumList xs

def sumListAcc (acc : Nat) : List Nat → Nat
  | []      => acc
  | x :: xs => sumListAcc (acc + x) xs

def addOne : List Nat → List Nat
  | []      => []
  | x :: xs => (x + 1) :: addOne xs

def headOr (xs : List Nat) : Nat :=
  let k := match xs with
    | []     => 0
    | x :: _ => x
  k + 100

def addN (n x : Nat) : Nat := n + x

@[noinline] def applyTwice (f : Nat → Nat) (x : Nat) : Nat := f (f x)

def useClosure (y : Nat) : Nat := applyTwice (addN y) 1

def buildArr : Nat → Array Nat → Array Nat
  | 0, a   => a
  | n+1, a => buildArr n (a.push n)

def arrLen (a : Array Nat) : Nat := a.size

def greet (s : String) : String := "hello, " ++ s

def strLen (s : String) : Nat := s.length

def sumTo : Nat → Nat
  | 0   => 0
  | n+1 => (n+1) + sumTo n

def subSat (a b : Nat) : Nat := if a < b then 0 else a - b

def mulTwo (a : Nat) : Nat := a * 2

def helloIO : IO Unit := IO.println "hello"

def countIO (n : Nat) : IO Unit := do
  IO.println s!"n = {n}"
  IO.println "done"

def mainIO : IO Unit := do
  helloIO
  countIO 3
  IO.println s!"sum = {sumList [1, 2, 3]}"

def echoIO : IO Unit := do
  let stdin ← IO.getStdin
  let line ← stdin.getLine
  IO.print s!"got: {line}"

def errIO : IO Unit := do
  let err ← IO.getStderr
  err.putStrLn "oops"

structure Pt where
  x : UInt32
  y : UInt8
  tag : Nat

def mkPt (n : Nat) : Pt := { x := n.toUInt32, y := 7, tag := n }

def ptSum (p : Pt) : Nat := p.x.toNat + p.y.toNat + p.tag

def bumpY (p : Pt) : Pt := { p with y := p.y + 1 }

def wrap8 (a : UInt8) : UInt8 := a + 250

def mixU64 (a b : UInt64) : UInt64 := (a * b) ^^^ (a >>> 3)

def fmath (x y : Float) : Float := (x + y) * 2.0 - Float.sqrt x
def fstr (x : Float) : String := toString x
def fcmp (x y : Float) : Bool := x < y
def fneg (x : Float) : Float := -x
def ffloor (x : Float) : Float := x.floor
def ftoU (x : Float) : UInt64 := x.toUInt64
def fofNat (n : Nat) : Float := n.toFloat
def failIO : IO Unit := throw (IO.userError "boom")

def showF : IO Unit := IO.println (toString (fmath 3.0 4.0))

def bigAdd (n : Nat) : Nat := n + 18446744073709551616
def bigMul (a b : Nat) : Nat := a * b
def factBig : Nat → Nat
  | 0 => 1
  | n + 1 => (n + 1) * factBig n
def bigShl (n : Nat) : Nat := n <<< 70
def bigDiv (a b : Nat) : Nat := a / b
def bigMod (a b : Nat) : Nat := a % b
def bigSub (a b : Nat) : Nat := a - b
def bigRepr (n : Nat) : String := toString n

def powHuge (e : Nat) : Nat := 2 ^ e
def powIO (e : Nat) : IO Unit := IO.println (toString (2 ^ e))

def ptRound (n : Nat) : Nat := ptSum (bumpY (mkPt n))

-- 核心 List / String 函式的包裝（差分測試用：參數格式無法表示閉包，所以由 Lean 端建立）
def mapAdd1L (xs : List Nat) : List Nat := xs.map (· + 1)
def filterOddL (xs : List Nat) : List Nat := xs.filter (fun x => x % 2 == 1)
def foldSumL (xs : List Nat) : Nat := xs.foldl (· + ·) 0
def appendL (xs ys : List Nat) : List Nat := xs ++ ys
def lengthL (xs : List Nat) : Nat := xs.length
def rangeL (n : Nat) : List Nat := List.range n
-- @[noinline] 且函式以參數傳入：編譯器無法內聯或特化，呼叫會保留為對 Init extern 的呼叫
@[noinline] def zipSumVia (z : List Nat → List Nat → List (Nat × Nat)) (xs ys : List Nat) : List Nat :=
  (z xs ys).map (fun p => p.1 + p.2)
def zipSumL (xs ys : List Nat) : List Nat := zipSumVia List.zip xs ys
def splitComma (s : String) : List String := s.splitOn ","
def joinWords (xs : List String) : String := ", ".intercalate xs
def concatAll (xs : List String) : String := String.join xs
@[noinline] def mapCharsWith (f : Char → Char) (s : String) : String := String.map f s
def upperStr (s : String) : String := mapCharsWith Char.toUpper s
def digitsStr (n : Nat) : String := String.ofList (Nat.toDigits 10 n)
def charsOf (s : String) : List Char := s.toList
def showNatList (xs : List Nat) : String := toString xs
def showStrList (xs : List String) : String := toString xs
def splitBy (s sep : String) : List String := s.splitOn sep

-- v0.3：try/catch 能否攔截純函式的執行期錯誤（Nat.pow 指數過大）
def tryPow (e : Nat) : IO Unit :=
  try
    IO.println (toString (2 ^ e))
  catch err =>
    IO.println s!"caught: {err}"

def tryThenContinue (e : Nat) : IO Unit := do
  tryPow e
  IO.println "after"

-- fallback 測試：try 的 handler 使用了錯誤點與 try 之間定義的變數 s，攔截必須放棄（向上傳播）
def tryFallback (e : Nat) : IO Unit := do
  let big := 2 ^ e
  let s := toString big
  try
    IO.println s
  catch err =>
    IO.println s!"caught {err} len={s.length}"

-- v0.6：Float32（golden 以 toBits 的十進位做位元級比對）
def f32add (a b : Float32) : Float32 := a + b
def f32sub (a b : Float32) : Float32 := a - b
def f32mul (a b : Float32) : Float32 := a * b
def f32div (a b : Float32) : Float32 := a / b
def f32neg (a : Float32) : Float32 := -a
def f32sqrt (a : Float32) : Float32 := a.sqrt
def f32abs (a : Float32) : Float32 := a.abs
def f32floor (a : Float32) : Float32 := a.floor
def f32ceil (a : Float32) : Float32 := a.ceil
def f32round (a : Float32) : Float32 := a.round
def f32bits (a : Float32) : UInt32 := a.toBits
def f32lt (a b : Float32) : Bool := a < b
def f32le (a b : Float32) : Bool := a ≤ b
def f32eq (a b : Float32) : Bool := a == b
def f32ofnat (n : Nat) : Float32 := Float32.ofNat n
def f32scale (a : Float32) (n : Int) : Float32 := a.scaleB n
def f32maxN (a b : Float32) : Float32 := a.maximumNumber b
def f32minN (a b : Float32) : Float32 := a.minimumNumber b
def f32max (a b : Float32) : Float32 := max a b
def f32min (a b : Float32) : Float32 := min a b
def f32str (a : Float32) : String := a.toString
def f32sin (a : Float32) : Float32 := Float32.sin a
def f32cos (a : Float32) : Float32 := Float32.cos a
def f32exp (a : Float32) : Float32 := Float32.exp a
def f32log (a : Float32) : Float32 := Float32.log a
def f32pow (a b : Float32) : Float32 := Float32.pow a b
def f32fma (a b c : Float32) : Float32 := Float32.fma a b c

-- v1.4：Task API、IO.sleep、IO.FS.readFile
def sumTo' (n : Nat) : Nat := Id.run do
  let mut s := 0
  for i in [0:n+1] do s := s + i
  return s

/-- 4 個背景 Task 各算一段，IO.wait 收集結果。 -/
def taskSum (n : Nat) : IO Nat := do
  let ts ← (List.range 4).mapM fun k => IO.asTask (prio := .dedicated) do
    IO.sleep 10
    return sumTo' (n * (k + 1))
  let mut total := 0
  for t in ts do
    match ← IO.wait t with
    | .ok v => total := total + v
    | .error e => throw e
  return total

/-- 純 Task：spawn / map / bind / get。 -/
def taskPure (n : Nat) : Nat :=
  let t := Task.spawn fun _ => sumTo' n
  let u := t.map (· + 1)
  let w := u.bind fun x => Task.spawn fun _ => x * 2
  w.get

/-- Task 中拋出的錯誤轉成 Except.error。 -/
def taskError : IO String := do
  let t ← IO.asTask (throw (IO.userError "boom") : IO Nat)
  match ← IO.wait t with
  | .ok _ => return "ok?"
  | .error e => return s!"caught {e}"

/-- 讀檔（長度）。 -/
def readLen (path : String) : IO Nat := do
  return (← IO.FS.readFile path).length

-- v1.5：String.Slice（.ir 的本體）
def sliceDrop (s : String) : String := (s.toSlice.drop 2).toString
def sliceWords (s : String) : String := ", ".intercalate ((s.split ' ').toList.map (·.toString))
def sliceTakeWhile (s : String) : String := (s.toSlice.takeWhile Char.isDigit).toString
def sliceReplace (s : String) : String := s.replace "a" "xy"
def sliceStarts (s : String) : Bool := s.startsWith "ab"
