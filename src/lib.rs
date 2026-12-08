//! ruolean：讀取 Lean 4 的 `.olean` 檔案、解碼 IR，並以 Cranelift JIT 執行程式碼。

// 執行期模擬 lean.h 的 C ABI，unsafe 函式安全性由呼叫端（降階器）保證
#![allow(clippy::missing_safety_doc)]

pub mod ext;
pub mod hash;
pub mod ir;
pub mod jit;
pub mod lower;
pub mod module;
pub mod name;
pub mod native;
pub mod olean;
pub mod prim;
pub mod rt;
pub mod task;
