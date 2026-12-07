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
