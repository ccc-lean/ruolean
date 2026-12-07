//! Lean 的雜湊函式（與 Lean runtime 的 `hash.h`、`lean_string_hash` 相同）。
//!
//! `Name` 的雜湊是 computed field，存在建構子的純量區（8 位元組）：
//! - anonymous：1723
//! - str p s：mixHash(hash p, String.hash s)
//! - num p n：mixHash(hash p, UInt64.ofNat n)

/// MurmurHash64A，種子 11（`lean_string_hash` 使用的方式）。
pub fn murmur_hash64a(bytes: &[u8], seed: u64) -> u64 {
    const M: u64 = 0xc6a4a7935bd1e995;
    const R: u32 = 47;
    let len = bytes.len();
    let mut h: u64 = seed ^ (len as u64).wrapping_mul(M);
    let blocks = len / 8;
    for i in 0..blocks {
        let mut k = u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().expect("8 bytes"));
        k = k.wrapping_mul(M);
        k ^= k >> R;
        k = k.wrapping_mul(M);
        h ^= k;
        h = h.wrapping_mul(M);
    }
    let tail = &bytes[blocks * 8..];
    if !tail.is_empty() {
        for (i, b) in tail.iter().enumerate().rev() {
            h ^= (*b as u64) << (8 * i);
        }
        h = h.wrapping_mul(M);
    }
    h ^= h >> R;
    h = h.wrapping_mul(M);
    h ^= h >> R;
    h
}

/// `String.hash`
pub fn string_hash(s: &str) -> u64 {
    murmur_hash64a(s.as_bytes(), 11)
}

/// `mixHash`（即 `lean_uint64_mix_hash`，以反組譯 libleanshared 確認）。
pub fn mix_hash(a1: u64, a2: u64) -> u64 {
    const M: u64 = 0xc6a4a7935bd1e995;
    let k = a2.wrapping_mul(M);
    let h = a1 ^ k;
    let t = (k >> 47) ^ h ^ M;
    t.wrapping_mul(M)
}

/// anonymous 的雜湊
pub const ANONYMOUS_HASH: u64 = 1723;
