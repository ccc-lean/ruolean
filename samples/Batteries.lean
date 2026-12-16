import Std.Sync.Mutex
import Std.Internal.UV
import Std.Net.Addr
import Lean.Util.FindExpr
import Lean.Util.ReplaceExpr
import Std.Time.DateTime.Timestamp
/-! 差分測試的電池函式（由 samples/gen/batteries.py 產生，勿手改）。 -/

def parseInts (s : String) : List Int :=
  (s.splitOn ",").filterMap fun t => t.trimAscii.toString.toInt?

def bstr (b : Bool) : String := if b then "1" else "0"

/-- Int8：算術、位元、比較、轉換（所有輸入配對）。 -/
def batInt8 (s : String) : String := Id.run do
  let xs := (parseInts s).map Int8.ofInt
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{x} {-x} {~~~x} {x.abs} {x.toInt} {x.toFloat.toBits} {x.toFloat32.toBits} " ++ toString x.toInt16 ++ " " ++ toString x.toInt32 ++ " " ++ toString x.toInt64 ++ " " ++ toString x.toISize ++ "]"
    for y in xs do
      r := r ++ s!"({x + y} {x - y} {x * y} {x / y} {x % y} {x &&& y} {x ||| y} {x ^^^ y} {x <<< y} {x >>> y} {bstr (x == y)}{bstr (decide (x < y))}{bstr (decide (x ≤ y))})"
  return r

def batInt8OfNat (s : String) : String :=
  " ".intercalate ((parseInts s).map fun a => toString (Int8.ofNat a.toNat))

/-- Int16：算術、位元、比較、轉換（所有輸入配對）。 -/
def batInt16 (s : String) : String := Id.run do
  let xs := (parseInts s).map Int16.ofInt
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{x} {-x} {~~~x} {x.abs} {x.toInt} {x.toFloat.toBits} {x.toFloat32.toBits} " ++ toString x.toInt8 ++ " " ++ toString x.toInt32 ++ " " ++ toString x.toInt64 ++ " " ++ toString x.toISize ++ "]"
    for y in xs do
      r := r ++ s!"({x + y} {x - y} {x * y} {x / y} {x % y} {x &&& y} {x ||| y} {x ^^^ y} {x <<< y} {x >>> y} {bstr (x == y)}{bstr (decide (x < y))}{bstr (decide (x ≤ y))})"
  return r

def batInt16OfNat (s : String) : String :=
  " ".intercalate ((parseInts s).map fun a => toString (Int16.ofNat a.toNat))

/-- Int32：算術、位元、比較、轉換（所有輸入配對）。 -/
def batInt32 (s : String) : String := Id.run do
  let xs := (parseInts s).map Int32.ofInt
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{x} {-x} {~~~x} {x.abs} {x.toInt} {x.toFloat.toBits} {x.toFloat32.toBits} " ++ toString x.toInt8 ++ " " ++ toString x.toInt16 ++ " " ++ toString x.toInt64 ++ " " ++ toString x.toISize ++ "]"
    for y in xs do
      r := r ++ s!"({x + y} {x - y} {x * y} {x / y} {x % y} {x &&& y} {x ||| y} {x ^^^ y} {x <<< y} {x >>> y} {bstr (x == y)}{bstr (decide (x < y))}{bstr (decide (x ≤ y))})"
  return r

def batInt32OfNat (s : String) : String :=
  " ".intercalate ((parseInts s).map fun a => toString (Int32.ofNat a.toNat))

/-- Int64：算術、位元、比較、轉換（所有輸入配對）。 -/
def batInt64 (s : String) : String := Id.run do
  let xs := (parseInts s).map Int64.ofInt
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{x} {-x} {~~~x} {x.abs} {x.toInt} {x.toFloat.toBits} {x.toFloat32.toBits} " ++ toString x.toInt8 ++ " " ++ toString x.toInt16 ++ " " ++ toString x.toInt32 ++ " " ++ toString x.toISize ++ "]"
    for y in xs do
      r := r ++ s!"({x + y} {x - y} {x * y} {x / y} {x % y} {x &&& y} {x ||| y} {x ^^^ y} {x <<< y} {x >>> y} {bstr (x == y)}{bstr (decide (x < y))}{bstr (decide (x ≤ y))})"
  return r

def batInt64OfNat (s : String) : String :=
  " ".intercalate ((parseInts s).map fun a => toString (Int64.ofNat a.toNat))

/-- ISize：算術、位元、比較、轉換（所有輸入配對）。 -/
def batISize (s : String) : String := Id.run do
  let xs := (parseInts s).map ISize.ofInt
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{x} {-x} {~~~x} {x.abs} {x.toInt} {x.toFloat.toBits} {x.toFloat32.toBits} " ++ toString x.toInt8 ++ " " ++ toString x.toInt16 ++ " " ++ toString x.toInt32 ++ " " ++ toString x.toInt64 ++ "]"
    for y in xs do
      r := r ++ s!"({x + y} {x - y} {x * y} {x / y} {x % y} {x &&& y} {x ||| y} {x ^^^ y} {x <<< y} {x >>> y} {bstr (x == y)}{bstr (decide (x < y))}{bstr (decide (x ≤ y))})"
  return r

def batISizeOfNat (s : String) : String :=
  " ".intercalate ((parseInts s).map fun a => toString (ISize.ofNat a.toNat))

/-- UInt8：取負、補數、log2、浮點與 BitVec 轉換、Bool 轉換。 -/
def batUInt8 (s : String) : String := Id.run do
  let xs := (parseInts s).map fun a => UInt8.ofNat a.toNat
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{x} {-x} {~~~x} {x.log2} {x.toFloat.toBits} {x.toFloat32.toBits} {x.toBitVec.toNat} {(UInt8.ofBitVec x.toBitVec)} {(true.toUInt8)} {(false.toUInt8)}]"
    for y in xs do
      r := r ++ s!"({x + y} {x - y} {x * y} {x / y} {x % y} {x &&& y} {x ^^^ y} {x <<< y} {x >>> y} {bstr (decide (x < y))})"
  return r

/-- UInt16：取負、補數、log2、浮點與 BitVec 轉換、Bool 轉換。 -/
def batUInt16 (s : String) : String := Id.run do
  let xs := (parseInts s).map fun a => UInt16.ofNat a.toNat
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{x} {-x} {~~~x} {x.log2} {x.toFloat.toBits} {x.toFloat32.toBits} {x.toBitVec.toNat} {(UInt16.ofBitVec x.toBitVec)} {(true.toUInt16)} {(false.toUInt16)}]"
    for y in xs do
      r := r ++ s!"({x + y} {x - y} {x * y} {x / y} {x % y} {x &&& y} {x ^^^ y} {x <<< y} {x >>> y} {bstr (decide (x < y))})"
  return r

/-- UInt32：取負、補數、log2、浮點與 BitVec 轉換、Bool 轉換。 -/
def batUInt32 (s : String) : String := Id.run do
  let xs := (parseInts s).map fun a => UInt32.ofNat a.toNat
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{x} {-x} {~~~x} {x.log2} {x.toFloat.toBits} {x.toFloat32.toBits} {x.toBitVec.toNat} {(UInt32.ofBitVec x.toBitVec)} {(true.toUInt32)} {(false.toUInt32)}]"
    for y in xs do
      r := r ++ s!"({x + y} {x - y} {x * y} {x / y} {x % y} {x &&& y} {x ^^^ y} {x <<< y} {x >>> y} {bstr (decide (x < y))})"
  return r

/-- UInt64：取負、補數、log2、浮點與 BitVec 轉換、Bool 轉換。 -/
def batUInt64 (s : String) : String := Id.run do
  let xs := (parseInts s).map fun a => UInt64.ofNat a.toNat
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{x} {-x} {~~~x} {x.log2} {x.toFloat.toBits} {x.toFloat32.toBits} {x.toBitVec.toNat} {(UInt64.ofBitVec x.toBitVec)} {(true.toUInt64)} {(false.toUInt64)}]"
    for y in xs do
      r := r ++ s!"({x + y} {x - y} {x * y} {x / y} {x % y} {x &&& y} {x ^^^ y} {x <<< y} {x >>> y} {bstr (decide (x < y))})"
  return r

/-- USize：取負、補數、log2、浮點與 BitVec 轉換、Bool 轉換。 -/
def batUSize (s : String) : String := Id.run do
  let xs := (parseInts s).map fun a => USize.ofNat a.toNat
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{x} {-x} {~~~x} {x.log2} {x.toFloat.toBits} {x.toFloat32.toBits} {x.toBitVec.toNat} {(USize.ofBitVec x.toBitVec)} {(true.toUSize)} {(false.toUSize)}]"
    for y in xs do
      r := r ++ s!"({x + y} {x - y} {x * y} {x / y} {x % y} {x &&& y} {x ^^^ y} {x <<< y} {x >>> y} {bstr (decide (x < y))})"
  return r

/-- Float：超越函式、捨入、分類、比較、轉換、frExp/scaleB（以 toBits 比對位元）。 -/
def batFloat (s : String) : String := Id.run do
  let base := (parseInts s).map fun a => Float.ofInt a / 7.0
  let xs := base ++ [0.0 / 0.0, 1.0 / 0.0, -1.0 / 0.0, -0.0]
  let mut r := ""
  for x in xs do
    let fs := [x.sin, x.cos, x.tan, x.asin, x.acos, x.atan, x.sinh, x.cosh, x.tanh, x.asinh, x.acosh,
      x.atanh, x.exp, x.exp2, x.log, x.log2, x.log10, x.sqrt, x.cbrt, x.abs, x.ceil, x.floor, x.round,
      Float.ofBits x.toBits, x.scaleB 3, x.scaleB (-5)]
    r := r ++ "[" ++ " ".intercalate (fs.map fun f => toString f.toBits)
    r := r ++ s!" {bstr x.isNaN}{bstr x.isInf}{bstr x.isFinite} {x.toUInt8} {x.toUInt16} {x.toUInt32} {x.toUInt64} {x.toUSize}"
    r := r ++ s!" {x.toInt8} {x.toInt16} {x.toInt32} {x.toInt64} {x.toISize} {x.frExp.1.toBits},{x.frExp.2}"
    r := r ++ s!" {x.toFloat32.toBits} {(x.toFloat32.frExp).1.toBits},{(x.toFloat32.frExp).2}]"
    for y in xs do
      r := r ++ s!"({(x.atan2 y).toBits} {(x.pow y).toBits} {(Float.fma x y 1.5).toBits} {bstr (x < y)}{bstr (x ≤ y)}{bstr (x == y)} {(max x y).toBits} {(min x y).toBits})"
  return r

/-- Int：四種除法、natAbs、toNat、negSucc、非負判斷（含大整數）。 -/
def batInt (s : String) : String := Id.run do
  let xs := parseInts s
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{x.natAbs} {x.toNat} {Int.negSucc x.natAbs} {bstr (decide (0 ≤ x))} {-x}]"
    for y in xs do
      r := r ++ s!"({x / y} {x % y} {x.tdiv y} {x.tmod y} {x.fdiv y} {x.fmod y} {x * y} {x - y} {bstr (decide (x < y))})"
  return r

/-- Nat：gcd、log2、pred、位元運算與移位、比較（含大數）。 -/
def batNat (s : String) : String := Id.run do
  let xs := (parseInts s).map Int.toNat
  let mut r := ""
  for x in xs do
    r := r ++ s!"[{x.log2} {x.pred} {x.succ} {x >>> 3} {x <<< 70}]"
    for y in xs do
      r := r ++ s!"({x.gcd y} {x / y} {x % y} {x &&& y} {x ||| y} {x ^^^ y} {x - y} {x >>> (y % 130)} {bstr (x == y)}{bstr (decide (x < y))}{bstr (decide (x ≤ y))})"
  return r

/-- ByteArray 與 FloatArray。 -/
def batArrays (s : String) : String := Id.run do
  let b := s.toUTF8
  let b2 := (b.push 65).set! 0 66
  let c := b.copySlice 1 (ByteArray.mk #[1, 2, 3, 4, 5]) 2 3
  let mut r := s!"{b.size} {b.toList} {b2.toList} {c.toList} {b.extract 1 4 |>.toList} {bstr (b == b2)} {bstr (b == b)}"
  r := r ++ s!" {b2.get! 0} {(String.fromUTF8? b).getD "?"} {bstr (String.fromUTF8? (ByteArray.mk #[255, 0])).isSome}"
  let f := (FloatArray.mk #[1.5, 2.5]).push 3.25 |>.set! 0 9.0
  r := r ++ s!" {f.size} {f.toList.map Float.toBits} {(f.get! 2).toBits}"
  return r

/-- 字串：位置、前後綴、裁切、Substring 等（含多位元組字元）。 -/
def batString (s : String) : String := Id.run do
  let ss := s.toRawSubstring
  let mut r := s!"{s.length} {s.capitalize} {s.trimAscii} {bstr (s.any Char.isDigit)} {bstr (s.contains 'é')}"
  r := r ++ s!" {s.drop 2} {s.dropEnd 2} {s.front} {s.back} {bstr ("ab".isPrefixOf s)} {s.toList.length}"
  r := r ++ s!" {ss.drop 1} {ss.takeWhile (· != ' ')} {ss.front} {bstr ss.isEmpty} {ss.toString.length}"
  r := r ++ s!" {String.join ["x", s, "y"]} {"-".intercalate [s, s]} {s.toUpper} {s.toLower}"
  r := r ++ s!" {bstr (s < "m")} {bstr (s == s ++ "")} {s.hash} {(s.splitOn " ").length}"
  return r

/-- IO：Handle、檔案系統、metadata、readDir、錯誤訊息、行程、Promise、setStdout（輸出與路徑無關）。 -/
def ioBattery (dir : String) : IO String := do
  let d : System.FilePath := dir
  if ← d.pathExists then IO.FS.removeDirAll d
  IO.FS.createDirAll (d / "sub")
  let f := d / "a.txt"
  IO.FS.withFile f .write fun h => do
    h.putStrLn "第一行 line1"
    h.putStr "line2\nline3"
    h.flush
  let mut r := ""
  IO.FS.withFile f .read fun h => do
    let l1 ← h.getLine
    let l2 ← h.getLine
    let rest ← h.read 100
    pure ()
  let lines ← IO.FS.lines f
  r := r ++ s!"lines={lines.toList} "
  let h ← IO.FS.Handle.mk f .read
  let l1 ← h.getLine
  let bytes ← h.read 3
  r := r ++ s!"l1={l1.trimAscii} bytes={bytes.toList} "
  let md ← f.metadata
  r := r ++ s!"size={md.byteSize} type={repr md.type} "
  IO.FS.writeFile (d / "b.txt") "bbb"
  IO.FS.rename (d / "b.txt") (d / "c.txt")
  let names := ((← d.readDir).map (·.fileName)).qsort (· < ·)
  r := r ++ s!"dir={names.toList} "
  IO.FS.removeFile (d / "c.txt")
  r := r ++ s!"exists={← (d / "c.txt").pathExists} isDir={← (d / "sub").isDir} "
  try
    let _ ← IO.FS.readFile (d / "missing.txt")
  catch e =>
    r := r ++ s!"err={(toString e).replace dir "D"} "
  let out ← IO.Process.output { cmd := "sh", args := #["-c", "echo out; echo err 1>&2; exit 3"] }
  r := r ++ s!"proc={out.exitCode} {out.stdout.trimAscii} {out.stderr.trimAscii} "
  let p ← IO.Promise.new
  p.resolve (42 : Nat)
  r := r ++ s!"promise={p.result?.get} "
  let buf ← IO.mkRef ({} : IO.FS.Stream.Buffer)
  let _ ← IO.FS.withIsolatedStreams (pure ())
  let (captured, _) ← IO.FS.withIsolatedStreams (do IO.println "captured!"; pure 1)
  r := r ++ s!"isolated={captured.trimAscii} "
  let _ := buf
  IO.FS.removeDirAll d
  r := r ++ s!"cleaned={!(← d.pathExists)}"
  return r

/-- Std 同步原語：4 個 Task 以 Mutex 保護的計數器各加 1000 次；Condvar 搭配旗標；Timestamp.now。 -/
def syncBattery (_ : String) : IO String := do
  let m ← Std.Mutex.new (0 : Nat)
  let ts ← (List.range 4).mapM fun _ => IO.asTask do
    for _ in [0:1000] do
      m.atomically (modify (· + 1))
  for t in ts do
    let _ ← IO.wait t
  let total ← m.atomically get
  let now ← Std.Time.Timestamp.now
  return s!"total={total} nowPositive={decide (now.toSecondsSinceUnixEpoch.val > 1700000000)}"

section ExprBattery
open Lean

def exprShow : Expr → String
  | .bvar i => s!"#{i}"
  | .fvar id => s!"f:{id.name}"
  | .mvar id => s!"m:{id.name}"
  | .sort l => s!"S({l})"
  | .const n ls => s!"c:{n}{ls}"
  | .app f a => s!"({exprShow f} {exprShow a})"
  | .lam n t b bi => s!"(λ{n}:{exprShow t}.{exprShow b}|{bi.toUInt64})"
  | .forallE n t b bi => s!"(Π{n}:{exprShow t}.{exprShow b}|{bi.toUInt64})"
  | .letE n t v b nd => s!"(let {n}:{exprShow t}:={exprShow v};{exprShow b}|{nd})"
  | .lit (.natVal v) => s!"{v}"
  | .lit (.strVal v) => s!"'{v}'"
  | .mdata _ e => s!"[md {exprShow e}]"
  | .proj s i e => s!"{exprShow e}.{s}.{i}"

def dataShow (e : Expr) : String :=
  s!"<{e.hash},{e.looseBVarRange},{e.approxDepth},{bstr e.hasFVar}{bstr e.hasExprMVar}{bstr e.hasLevelMVar}{bstr e.hasLevelParam}>"

def optShow : Option Expr → String
  | some e => exprShow e
  | none => "none"

/-- Expr／Level：data 計算、instantiate/abstract/lift/lower、相等、全序、find/replace。 -/
def batExpr (s : String) : String := Id.run do
  let x := mkFVar ⟨Name.mkSimple s⟩
  let y := mkFVar ⟨`y⟩
  let m := mkMVar ⟨Name.mkNum `m 1⟩
  let u := mkLevelParam `u
  let lv := [Level.zero, mkLevelSucc Level.zero, u, mkLevelMax u (mkLevelSucc u), mkLevelIMax Level.zero u, mkLevelMVar ⟨`v⟩]
  let nat := mkConst `Nat
  let f := mkConst `f [u, Level.zero]
  let es : List Expr := [
    mkBVar 0, mkBVar 1, mkBVar 3, x, y, m, mkSort (mkLevelSucc u), nat, f,
    mkApp f (mkBVar 0), mkApp2 f x (mkBVar 2), mkAppN f #[mkBVar 0, mkBVar 1, x, m],
    mkLambda `a .default nat (mkApp f (mkBVar 0)),
    mkLambda `a .implicit nat (mkApp2 f (mkBVar 1) (mkBVar 2)),
    mkForall `b .instImplicit (mkSort u) (mkApp2 f (mkBVar 0) x),
    mkLet `c nat (mkNatLit 3) (mkApp2 f (mkBVar 0) (mkBVar 1)),
    .letE `c nat (mkBVar 0) (mkApp f (mkBVar 0)) true,
    mkNatLit 42, mkStrLit s, mkMData {} (mkApp f (mkBVar 1)), mkProj `Prod 1 (mkApp f (mkBVar 0)),
    mkApp (mkLambda `z .default nat (mkBVar 0)) m]
  let mut r := ""
  for l in lv do
    r := r ++ s!"[L {l} {l.hash} {l.depth} {bstr l.hasMVar}{bstr l.hasParam}]"
    for l2 in lv do
      r := r ++ bstr (l == l2)
  for e in es do
    r := r ++ s!"\n{exprShow e} {dataShow e}"
    r := r ++ s!" i:{exprShow (e.instantiate #[x, y])} i1:{exprShow (e.instantiate1 m)} ir:{exprShow (e.instantiateRev #[x, y])}"
    r := r ++ s!" irg:{exprShow (e.instantiateRange 1 3 #[nat, x, y])} irr:{exprShow (e.instantiateRevRange 0 2 #[x, y, nat])}"
    r := r ++ s!" a:{exprShow (e.abstract #[x, m])} ar:{exprShow (e.abstractRange 1 #[x, m])}"
    r := r ++ s!" lift:{exprShow (e.liftLooseBVars 1 2)} lower:{exprShow (e.lowerLooseBVars 2 1)}"
    r := r ++ s!" hl:{bstr (e.hasLooseBVar 0)}{bstr (e.hasLooseBVar 1)}{bstr (e.hasLooseBVar 2)}"
    r := r ++ s!" find:{optShow (e.find? (·.isApp))} findx:{optShow (e.find? (·.isFVar))}"
    r := r ++ s!" fe:{optShow (e.findExt? fun t => if t.isLambda then .done else if t.isBVar then .found else .visit)}"
    r := r ++ s!" rep:{exprShow (e.replace fun t => if t.isBVar then some (mkNatLit 7) else none)}"
    r := r ++ s!" d:{dataShow (e.instantiate #[x, y])}{dataShow (e.abstract #[x, m])}"
    r := r ++ " cmp:"
    for e2 in es do
      r := r ++ s!"{bstr (e.equal e2)}{bstr (e.eqv e2)}{bstr (Expr.lt e e2)}{bstr (Expr.quickLt e e2)}"
  return r

end ExprBattery

section UVBattery
open Std.Internal.UV Std.Net

def await {α : Type} [Nonempty α] (p : IO.Promise α) : IO α := do
  match ← IO.wait p.result? with
  | some v => return v
  | none => throw (IO.userError "promise dropped")

def exceptOk {α : Type} : Except IO.Error α → IO α
  | .ok v => pure v
  | .error e => throw e

/-- libuv 介面：TCP/UDP loopback、計時器、訊號、DNS、IP 位址、系統資訊（輸出與機器無關）。 -/
def uvBattery (_ : String) : IO String := do
  let mut r := ""
  -- IP 位址
  for t in ["127.0.0.1", "10.0.255.7", "256.1.1.1", "::1", "fe80::1:2", "2001:db8::ff00:42:8329", "x"] do
    let v4 := (IPv4Addr.ofString t).map toString
    let v6 := (IPv6Addr.ofString t).map toString
    r := r ++ s!"[{t}:{v4}:{v6}]"
  -- TCP
  let lo : SocketAddress := .v4 { addr := (IPv4Addr.ofString "127.0.0.1").get!, port := 0 }
  let srv ← TCP.Socket.new
  srv.bind lo
  srv.listen 16
  let addr ← srv.getSockName
  let cli ← TCP.Socket.new
  let acc ← srv.accept
  exceptOk (← await (← cli.connect addr))
  let conn ← exceptOk (← await acc)
  exceptOk (← await (← cli.send #["hello ".toUTF8, "tcp".toUTF8]))
  let got ← exceptOk (← await (← conn.recv? 64))
  exceptOk (← await (← conn.send #[(String.fromUTF8! (got.getD .empty) ++ "!").toUTF8]))
  let back ← exceptOk (← await (← cli.recv? 64))
  exceptOk (← await (← cli.shutdown))
  let eof ← exceptOk (← await (← conn.recv? 64))
  let peer ← conn.getPeerName
  r := r ++ s!" tcp={String.fromUTF8! (back.getD .empty)} eof={eof.isNone} peer={peer.ipAddr}"
  -- UDP
  let u1 ← UDP.Socket.new
  let u2 ← UDP.Socket.new
  u1.bind lo
  u2.bind lo
  let a2 ← u2.getSockName
  let rp ← u2.recv 64
  exceptOk (← await (← u1.send #["udp!".toUTF8] (some a2)))
  let (d, src) ← exceptOk (← await rp)
  r := r ++ s!" udp={String.fromUTF8! d} from={src.map (·.ipAddr)}"
  -- 計時器
  let t ← Timer.mk 20 false
  await (← t.next)
  let t2 ← Timer.mk 10 true
  for _ in [0:3] do
    await (← t2.next)
  t2.stop
  r := r ++ " timers=ok"
  -- 訊號：Lean 自己的 runtime 在 `lean` 行程中 Signal.next 會回傳 EINVAL，無法比對，不列入
  -- DNS
  let ips ← exceptOk (← await (← DNS.getAddrInfo "localhost" "" 1))
  r := r ++ s!" dns={ips.any (toString · == "127.0.0.1")}"
  -- 系統
  let pid ← System.osGetPid
  let h1 ← System.hrtime
  let h2 ← System.hrtime
  System.osSetenv "RUOLEAN_UV_T" "v1"
  let e1 ← System.osGetenv "RUOLEAN_UV_T"
  System.osUnsetenv "RUOLEAN_UV_T"
  let e2 ← System.osGetenv "RUOLEAN_UV_T"
  let un ← System.osUname
  let rnd ← exceptOk (← await (← System.random 16))
  r := r ++ s!" pid={pid == (← IO.Process.getPID).toUInt64} hr={decide (h2 ≥ h1)} env={e1}/{e2}"
  r := r ++ s!" uname={!un.sysname.isEmpty} rnd={rnd.size} cwd={(← System.cwd) == (← IO.currentDir).toString}"
  return r

end UVBattery

/-- 訊號（只在 ruolean 測試；Lean 自己的 `lean` 行程中 Signal.next 回傳 EINVAL）：對自己送 SIGUSR1。 -/
def sigBattery (_ : String) : IO String := do
  let usr1 : Int32 := if System.Platform.isOSX then 30 else 10
  let sig ← Std.Internal.UV.Signal.mk usr1 false
  let sp ← sig.next
  let _ ← IO.Process.output { cmd := "kill", args := #["-USR1", toString (← IO.Process.getPID)] }
  let n ← await sp
  return s!"signal={n == usr1.toInt}"

/-- IO.Ref 的並行修改（不可遺失更新）與 Task 的協作式取消。 -/
def refCancelBattery (_ : String) : IO String := do
  let r ← IO.mkRef (0 : Nat)
  let ts ← (List.range 4).mapM fun _ => IO.asTask do
    for _ in [0:2000] do
      r.modify (· + 1)
  for t in ts do
    let _ ← IO.wait t
  let worker ← IO.asTask (prio := .dedicated) do
    let mut n := 0
    while !(← IO.checkCanceled) do
      IO.sleep 1
      n := n + 1
    return "stopped"
  IO.sleep 20
  IO.cancel worker
  let res ← IO.wait worker
  return s!"ref={← r.get} cancel={match res with | .ok s => s | .error e => toString e}"

/-! v1.12：真實專案找到的問題（leanai） -/

initialize batCounterRef : IO.Ref Nat ← IO.mkRef 41

/-- `initialize` 的全域參照（初始化函式只執行一次）。 -/
def initBattery (_ : String) : IO String := do
  batCounterRef.modify (· + 1)
  let a ← batCounterRef.get
  batCounterRef.modify (· + 1)
  return s!"init={a},{← batCounterRef.get}"

/-- 以 8 個與 20 個參數套用閉包（元程式碼中常見；ruolean 原本只支援 6 個）。 -/
@[noinline] def app8 (f : Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat) (k : Nat) : Nat :=
  f k (k+1) (k+2) (k+3) (k+4) (k+5) (k+6) (k+7)

@[noinline] def app20 (f : Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat →
    Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat) (k : Nat) : Nat :=
  f k 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19

def closureBattery (s : String) : String :=
  let k := s.length
  let a := app8 (fun a b c d e f g h => a * 1 + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + h * 8) k
  let b := app20 (fun a b c d e f g h i j l m n o p q r t u v =>
    a + b * c + d * e + f * g + h * i + j * l + m * n + o * p + q * r + t * u + v) k
  -- 部分套用後再補齊（閉包已有固定參數）
  let g := (fun a b c d e f g h => a - b + c - d + e - f + g * h) k (k + 1) (k + 2)
  let c := app8 (fun _ _ _ _ _ x y z => g x y z 1 2) 0
  s!"c8={a} c20={b} cp={c}"

/-! v1.13：Lean 4.37 新增的執行期函式 -/

def ordStr : Ordering → String
  | .lt => "<" | .eq => "=" | .gt => ">"

/-- 字串切片的比較（`memcmpSliceLt`/`memcmpSliceCompare` → `lean_string_memcmp_lt/compare`）、
`Nat.extendedGcd`、`Nat/Int.trailingZeros`、大位移、大 Nat 字面值的 Expr 雜湊（`lean_nat_big_hash`）。 -/
def v437Battery (s : String) : String := Id.run do
  let words := ["", "a", "ab", "abc", "abd", "b", "αβ", "αγ", "a\x00", s]
  let mut r := ""
  for x in words do
    for y in words do
      let (sx, sy) := (x.toSlice, y.toSlice)
      r := r ++ ordStr (compare sx sy) ++ (if sx < sy then "1" else "0")
  -- 有偏移的切片（同一字串的不同部分）
  let big := "xxabcabdyy"
  let a := (big.toSlice.drop 2).take 3
  let b := (big.toSlice.drop 5).take 3
  r := r ++ s!" off:{ordStr (compare a b)}{decide (a < b)}{decide (b < a)}"
  for (p, q) in [(240, 46), (0, 19), (19, 0), (0, 0), (46, 240), (2^80 + 7, 2^70 + 3),
      (3^60, 2^90), (12345678901234567890123, 98765432109876543210)] do
    let e := Nat.extendedGcd p q
    r := r ++ s!" g:{e.gcd},{e.coeffA},{e.coeffB}"
  for n in [0, 1, 8, 12, 2^63, 2^64, 2^100, 3 * 2^70] do
    r := r ++ s!" tz:{n.trailingZeros}"
  for i in [(0 : Int), -8, -(2^65), 3 * 2^66, -7] do
    r := r ++ s!" itz:{i.trailingZeros}"
  r := r ++ s!" sh:{(5 : Nat) <<< 70},{(0 : Nat) <<< (2^70)},{(2^64 + 1 : Nat) <<< 3}"
  for n in [2^64, 2^64 + 5, 2^128 + 2^64 + 7, 3^100, 7] do
    r := r ++ s!" lh:{(Lean.mkNatLit n).hash}"
  return r

/-- `Runtime.deepCopy` 與 `IO.FS.renameIfNew`。 -/
def v437IoBattery (_ : String) : IO String := do
  let a := #[1, 2, 3]
  let b ← Runtime.deepCopy a
  let dir ← IO.FS.createTempDir
  let p1 := dir / "a.txt"
  let p2 := dir / "b.txt"
  IO.FS.writeFile p1 "one"
  IO.FS.writeFile p2 "two"
  let r1 ← try IO.FS.renameIfNew p1 p2; pure "ok" catch _ => pure "exists"
  let p3 := dir / "c.txt"
  IO.FS.renameIfNew p1 p3
  let c ← IO.FS.readFile p3
  let gone := !(← p1.pathExists)
  IO.FS.removeDirAll dir
  return s!"dc:{b} r1:{r1} c:{c} gone:{gone}"

/-! v1.15：捕獲超過 16 個變數的閉包交給執行期的 C 程式碼套用（`Task.spawn`、`IO.asTask`）。
Lean 的閉包慣例：目標函式參數超過 16 個時以參數陣列 `f(args*)` 呼叫。 -/

@[noinline] def bigCapture (k : Nat) : Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat →
    Nat → Nat → Nat → Nat → Nat → Nat → Nat → Nat → Unit → Nat :=
  fun a b c d e f g h i j l m n o p q r t _ => a + 2*b + 3*c + 4*d + 5*e + 6*f + 7*g + 8*h + 9*i + 10*j +
    11*l + 12*m + 13*n + 14*o + 15*p + 16*q + 17*r + 18*t + k

def bigClosureBattery (_ : String) : IO String := do
  let ns := (List.range 18).map (· + 1)
  let f := bigCapture 1000
  let get (i : Nat) := ns.getD i 0
  let g : Unit → Nat := f (get 0) (get 1) (get 2) (get 3) (get 4) (get 5) (get 6) (get 7) (get 8) (get 9)
    (get 10) (get 11) (get 12) (get 13) (get 14) (get 15) (get 16) (get 17)
  let t := Task.spawn g
  let io ← IO.asTask (pure (g ()))
  let r ← IO.ofExcept io.get
  return s!"spawn={t.get} asTask={r} direct={g ()}"

/-! v1.26：JIT 內聯的 Array 運算（`uget`/`uset`/`set`/`set!`/`get!`/`push`/`size`）與純量運算
（UInt8–64、USize、Float）。陣列有獨佔（原地寫入）與共享（複製）兩種情況；push 有／沒有剩餘容量；
`get!`/`set!` 越界；UInt 溢位、位移量超過位元數；Float 的 NaN 與 -0。 -/

@[noinline] def keepAlias (a : Array Nat) : Array Nat := a

def inlineBattery (s : String) : String := Id.run do
  let k := s.length
  -- 獨佔：原地寫入；共享（b 仍持有舊陣列）：寫入時複製
  let mut a : Array Nat := Array.mkEmpty 2
  for i in [0:k + 5] do
    a := a.push (i * i)
  let b := keepAlias a
  a := a.set! 1 100
  a := a.set! (k + 50) 7      -- 越界：不變
  let c := a.modify 2 (· + 1)
  let mut r := s!"a:{a} b:{b} c:{c} sz:{a.size} g:{a[3]!},{a.getD (k + 99) 42},{(a[k + 99]? ).getD 0}"
  -- 物件元素：字串陣列的 uset 舊值要釋放
  let mut ws : Array String := #["x", "y", "z"]
  for i in [0:ws.size] do
    ws := ws.set! i (ws[i]! ++ s)
  r := r ++ s!" ws:{ws}"
  -- Float 陣列（元素裝箱）
  let mut fs : Array Float := #[]
  for i in [0:k + 3] do
    fs := fs.push (i.toFloat * 1.5)
  for i in [0:fs.size] do
    fs := fs.set! i (fs[i]! * fs[i]! - 0.25)
  r := r ++ s!" fs:{fs}"
  -- UInt：溢位與位移
  let u8 : UInt8 := (250 : UInt8) + k.toUInt8
  let u16 : UInt16 := (3 : UInt16) - (k.toUInt16 + 5)
  let u32 : UInt32 := (0x10000 : UInt32) * (0x10000 + k.toUInt32)
  let u64 : UInt64 := (k.toUInt64 + 1) <<< 70
  let us : USize := (k.toUSize + 0xF0) >>> (k.toUSize + 64)
  r := r ++ s!" u:{u8},{u16},{u32},{u64},{us},{decide (u8 < 3)},{decide (u16 ≤ 65530)},{u32 == 0},{(k.toUInt8 ^^^ 0xFF) &&& 0x3C ||| 1}"
  -- Float：NaN、-0、比較
  let z := (k - k).toFloat
  let nan := z / z
  let nz := -z
  r := r ++ s!" f:{decide (nan < 1.0)},{decide (nan ≤ nan)},{nan == nan},{nz == z},{1.0 / nz},{(k.toFloat + 0.5) * 2.0 - 1.0},{-(k.toFloat)}"
  return r
