//! Криптографическое ядро менеджера паролей Violet.
//!
//! Примитивы и гарантии безопасности:
//! - CSPRNG: системный Windows CNG `BCryptGenRandom` (`BCRYPT_USE_SYSTEM_PREFERRED_RNG`).
//! - KDF: Argon2id (RFC 9106) на базе BLAKE2b (RFC 7693) — устойчив к GPU/ASIC-перебору
//!   и атакам по сторонним каналам; параметры по умолчанию `m = 64 MiB, t = 3, p = 1`.
//! - Шифрование: аппаратно-ускоренный AES-256-GCM (NIST SP 800-38D) через Windows CNG.
//! - Защита от повторного использования nonce: на каждое сохранение генерируются новый
//!   32-байтный `save_salt` (из которого через keyed BLAKE2b-256 и `master_key` выводится
//!   независимый 256-битный ключ шифрования) и новый 96-битный случайный `nonce`.
//! - Полная аутентификация заголовка: все 100 байт бинарного заголовка `VLT1` (включая
//!   назначение файла, параметры KDF, соли и nonce) передаются в AES-GCM как AAD.
//! - Скрытие точного размера хранилища: открытый текст дополняется (padding) до кратности 512 байт.
//! - Память: `SecretBytes` / `SecretString` затираются через `write_volatile` + барьер
//!   компилятора (`compiler_fence`) при `Drop`; сравнение тегов — за постоянное время.
//! - Защищённый буфер обмена Windows: при копировании пароля выставляются флаги
//!   `CanIncludeInClipboardHistory = 0`, `CanUploadToCloudClipboard = 0` и
//!   `ExcludeClipboardContentFromMonitorProcessing = 0` (пароль не попадает в Win+V и облако).

use std::fmt;
use std::ptr;
use std::sync::atomic::{Ordering, compiler_fence};

#[cfg(target_os = "windows")]
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HLOCAL, LocalFree};
#[cfg(target_os = "windows")]
use windows::Win32::Security::Cryptography::{
    BCRYPT_AES_ALGORITHM, BCRYPT_ALG_HANDLE, BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO,
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION, BCRYPT_CHAIN_MODE_GCM, BCRYPT_CHAINING_MODE,
    BCRYPT_FLAGS, BCRYPT_HANDLE, BCRYPT_KEY_HANDLE, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS,
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptCloseAlgorithmProvider, BCryptDecrypt,
    BCryptDestroyKey, BCryptEncrypt, BCryptGenRandom, BCryptGenerateSymmetricKey,
    BCryptOpenAlgorithmProvider, BCryptSetProperty, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN,
    CryptProtectData, CryptUnprotectData,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
#[cfg(target_os = "windows")]
use windows::Win32::System::Ole::CF_UNICODETEXT;
#[cfg(target_os = "windows")]
use windows_core::PCWSTR;

// ─────────── Безопасная память и постоянное время ───────────

/// Надёжное затирание памяти, которое оптимизатор LLVM не может выкинуть.
#[inline(never)]
pub fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { ptr::write_volatile(b, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

#[inline(never)]
pub fn zeroize_u64s(buf: &mut [u64]) {
    for w in buf.iter_mut() {
        unsafe { ptr::write_volatile(w, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

/// Затирает всю выделенную ёмкость `Vec<u8>` (включая неиспользуемый хвост) и очищает вектор.
pub fn zeroize_vec(v: &mut Vec<u8>) {
    let cap = v.capacity();
    if cap > 0 {
        let ptr = v.as_mut_ptr();
        for i in 0..cap {
            unsafe { ptr::write_volatile(ptr.add(i), 0) };
        }
        compiler_fence(Ordering::SeqCst);
    }
    v.clear();
}

/// Затирает всю выделенную ёмкость `String` и очищает строку.
pub fn zeroize_string(s: &mut String) {
    // Безопасно: после зануления байтов мы сразу делаем clear(), возвращая валидный пустой UTF-8.
    let v = unsafe { s.as_mut_vec() };
    zeroize_vec(v);
}

/// Сравнение байтовых срезов за постоянное время (при одинаковой длине).
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 32-байтный секретный ключ с автоматическим затиранием при уничтожении.
#[derive(Clone)]
pub struct SecretKey([u8; 32]);

impl SecretKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl Drop for SecretKey {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.0);
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey([REDACTED])")
    }
}

/// Секретная строка (пароль, мастер-пароль) с автоматическим затиранием всей ёмкости на `Drop`.
#[derive(Clone, Default)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(s: String) -> Self {
        Self(s)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        zeroize_string(&mut self.0);
    }

    pub fn push_str(&mut self, s: &str) {
        // При росте буфера `String` может переаллоцироваться: безопасно переносим и затираем старый буфер.
        if self.0.len() + s.len() > self.0.capacity() {
            let mut next = String::with_capacity((self.0.len() + s.len()).max(32) * 2);
            next.push_str(&self.0);
            next.push_str(s);
            zeroize_string(&mut self.0);
            self.0 = next;
        } else {
            self.0.push_str(s);
        }
    }

    pub fn pop_char(&mut self) {
        if let Some(ch) = self.0.pop() {
            // Затираем освободившиеся байты последнего символа в хвосте буфера.
            let len = self.0.len();
            let n = ch.len_utf8();
            let ptr = self.0.as_mut_ptr();
            for i in 0..n {
                unsafe { ptr::write_volatile(ptr.add(len + i), 0) };
            }
            compiler_fence(Ordering::SeqCst);
        }
    }

    pub fn pop_word(&mut self) {
        let trimmed = self.0.trim_end().len();
        let target = self.0[..trimmed].rfind(' ').map_or(0, |i| i + 1);
        let old_len = self.0.len();
        self.0.truncate(target);
        let ptr = self.0.as_mut_ptr();
        for i in target..old_len {
            unsafe { ptr::write_volatile(ptr.add(i), 0) };
        }
        compiler_fence(Ordering::SeqCst);
    }
}

impl From<&str> for SecretString {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for SecretString {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl PartialEq for SecretString {
    fn eq(&self, other: &Self) -> bool {
        ct_eq(self.0.as_bytes(), other.0.as_bytes())
    }
}

impl Eq for SecretString {}

impl Drop for SecretString {
    fn drop(&mut self) {
        zeroize_string(&mut self.0);
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString([REDACTED])")
    }
}

// ─────────── CSPRNG (Windows CNG / macOS getentropy) ───────────

/// Заполняет буфер криптографически стойкими случайными байтами ОС.
pub fn random_bytes(out: &mut [u8]) -> Result<(), String> {
    if out.is_empty() {
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        let status = unsafe { BCryptGenRandom(None, out, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        if status.is_ok() {
            Ok(())
        } else {
            Err(format!("BCryptGenRandom failed: {:#x}", status.0 as u32))
        }
    }
    #[cfg(target_os = "macos")]
    {
        for chunk in out.chunks_mut(256) {
            let rc = unsafe { libc::getentropy(chunk.as_mut_ptr().cast(), chunk.len()) };
            if rc != 0 {
                return Err("getentropy failed".into());
            }
        }
        Ok(())
    }
}

pub fn random_array<const N: usize>() -> Result<[u8; N], String> {
    let mut buf = [0u8; N];
    random_bytes(&mut buf)?;
    Ok(buf)
}

// ─────────── BLAKE2b (RFC 7693) ───────────

const BLAKE2B_IV: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];

const BLAKE2B_SIGMA: [[usize; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

struct Blake2b {
    h: [u64; 8],
    t: u128,
    buf: [u8; 128],
    buf_len: usize,
    out_len: usize,
}

impl Blake2b {
    fn new(out_len: usize, key: &[u8]) -> Self {
        assert!((1..=64).contains(&out_len));
        assert!(key.len() <= 64);
        let mut h = BLAKE2B_IV;
        h[0] ^= 0x0101_0000 ^ ((key.len() as u64) << 8) ^ (out_len as u64);
        let mut st = Self { h, t: 0, buf: [0u8; 128], buf_len: 0, out_len };
        if !key.is_empty() {
            let mut block = [0u8; 128];
            block[..key.len()].copy_from_slice(key);
            st.update(&block);
            zeroize_bytes(&mut block);
        }
        st
    }

    #[inline(always)]
    fn g(v: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize, x: u64, y: u64) {
        v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
        v[d] = (v[d] ^ v[a]).rotate_right(32);
        v[c] = v[c].wrapping_add(v[d]);
        v[b] = (v[b] ^ v[c]).rotate_right(24);
        v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
        v[d] = (v[d] ^ v[a]).rotate_right(16);
        v[c] = v[c].wrapping_add(v[d]);
        v[b] = (v[b] ^ v[c]).rotate_right(63);
    }

    fn compress(&mut self, block: &[u8; 128], last: bool) {
        let mut m = [0u64; 16];
        for (i, chunk) in block.chunks_exact(8).enumerate() {
            m[i] = u64::from_le_bytes(chunk.try_into().unwrap());
        }
        let mut v = [0u64; 16];
        v[..8].copy_from_slice(&self.h);
        v[8..].copy_from_slice(&BLAKE2B_IV);
        v[12] ^= self.t as u64;
        v[13] ^= (self.t >> 64) as u64;
        if last {
            v[14] = !v[14];
        }
        for round in 0..12 {
            let s = &BLAKE2B_SIGMA[round % 10];
            Self::g(&mut v, 0, 4, 8, 12, m[s[0]], m[s[1]]);
            Self::g(&mut v, 1, 5, 9, 13, m[s[2]], m[s[3]]);
            Self::g(&mut v, 2, 6, 10, 14, m[s[4]], m[s[5]]);
            Self::g(&mut v, 3, 7, 11, 15, m[s[6]], m[s[7]]);
            Self::g(&mut v, 0, 5, 10, 15, m[s[8]], m[s[9]]);
            Self::g(&mut v, 1, 6, 11, 12, m[s[10]], m[s[11]]);
            Self::g(&mut v, 2, 7, 8, 13, m[s[12]], m[s[13]]);
            Self::g(&mut v, 3, 4, 9, 14, m[s[14]], m[s[15]]);
        }
        for i in 0..8 {
            self.h[i] ^= v[i] ^ v[i + 8];
        }
        zeroize_u64s(&mut m);
        zeroize_u64s(&mut v);
    }

    fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            if self.buf_len == 128 {
                self.t += 128;
                let block = self.buf;
                self.compress(&block, false);
                self.buf_len = 0;
            }
            let take = data.len().min(128 - self.buf_len);
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
        }
    }

    fn finalize(mut self, out: &mut [u8]) {
        assert_eq!(out.len(), self.out_len);
        self.t += self.buf_len as u128;
        self.buf[self.buf_len..].fill(0);
        let block = self.buf;
        self.compress(&block, true);
        let mut full = [0u8; 64];
        for (i, &w) in self.h.iter().enumerate() {
            full[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        out.copy_from_slice(&full[..self.out_len]);
        zeroize_bytes(&mut full);
    }
}

impl Drop for Blake2b {
    fn drop(&mut self) {
        zeroize_u64s(&mut self.h);
        zeroize_bytes(&mut self.buf);
    }
}

/// Keyed BLAKE2b-256 (используется для деривации ключей и безопасных отпечатков).
pub fn blake2b_256_keyed(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Blake2b::new(32, key);
    for p in parts {
        hasher.update(p);
    }
    let mut out = [0u8; 32];
    hasher.finalize(&mut out);
    out
}

/// Обычный BLAKE2b-256.
pub fn blake2b_256(data: &[u8]) -> [u8; 32] {
    blake2b_256_keyed(&[], &[data])
}

// ─────────── Argon2id (RFC 9106) ───────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Argon2Params {
    /// Объём памяти в КиБ (по умолчанию 65536 = 64 МиБ)
    pub m_cost: u32,
    /// Число проходов (по умолчанию 3)
    pub t_cost: u32,
    /// Параллелизм / число линий (по умолчанию 1)
    pub p_cost: u32,
}

impl Argon2Params {
    /// Параметры по умолчанию (OWASP / RFC 9106): 64 МиБ RAM, 3 прохода, 1 линия.
    pub const DEFAULT: Self = Self { m_cost: 65_536, t_cost: 3, p_cost: 1 };

    /// Безопасные границы параметров (защита от DoS/OOM при импорте вредоносного файла).
    pub const MIN_M_COST: u32 = 8;
    pub const MAX_M_COST: u32 = 524_288; // 512 МиБ
    pub const MIN_T_COST: u32 = 1;
    pub const MAX_T_COST: u32 = 64;
    pub const MIN_P_COST: u32 = 1;
    pub const MAX_P_COST: u32 = 16;

    pub fn validate(self) -> Result<(), String> {
        if self.p_cost < Self::MIN_P_COST || self.p_cost > Self::MAX_P_COST {
            return Err("Некорректный параметр параллелизма Argon2id".into());
        }
        let min_m = Self::MIN_M_COST.max(8 * self.p_cost);
        if self.m_cost < min_m || self.m_cost > Self::MAX_M_COST {
            return Err("Некорректный объём памяти Argon2id".into());
        }
        if self.t_cost < Self::MIN_T_COST || self.t_cost > Self::MAX_T_COST {
            return Err("Некорректное число итераций Argon2id".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Argon2Kind {
    D = 0,
    I = 1,
    Id = 2,
}

const ARGON2_VERSION: u32 = 0x13;
const ARGON2_SYNC_POINTS: usize = 4;

#[derive(Clone, Copy)]
struct Block([u64; 128]);

impl Block {
    const ZERO: Self = Self([0u64; 128]);

    fn from_bytes(bytes: &[u8; 1024]) -> Self {
        let mut words = [0u64; 128];
        for (i, chunk) in bytes.chunks_exact(8).enumerate() {
            words[i] = u64::from_le_bytes(chunk.try_into().unwrap());
        }
        Self(words)
    }

    fn to_bytes(&self) -> [u8; 1024] {
        let mut out = [0u8; 1024];
        for (i, &w) in self.0.iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        out
    }

    fn xor_assign(&mut self, other: &Self) {
        for (a, &b) in self.0.iter_mut().zip(other.0.iter()) {
            *a ^= b;
        }
    }
}

#[inline(always)]
fn f_blamka(x: u64, y: u64) -> u64 {
    let xy = (x as u32 as u64).wrapping_mul(y as u32 as u64);
    x.wrapping_add(y).wrapping_add(xy.wrapping_shl(1))
}

#[inline(always)]
fn blamka_g(a: &mut u64, b: &mut u64, c: &mut u64, d: &mut u64) {
    *a = f_blamka(*a, *b);
    *d = (*d ^ *a).rotate_right(32);
    *c = f_blamka(*c, *d);
    *b = (*b ^ *c).rotate_right(24);
    *a = f_blamka(*a, *b);
    *d = (*d ^ *a).rotate_right(16);
    *c = f_blamka(*c, *d);
    *b = (*b ^ *c).rotate_right(63);
}

#[inline(always)]
fn blamka_round(v: &mut [u64; 16]) {
    macro_rules! g {
        ($a:expr, $b:expr, $c:expr, $d:expr) => {{
            let (mut a, mut b, mut c, mut d) = (v[$a], v[$b], v[$c], v[$d]);
            blamka_g(&mut a, &mut b, &mut c, &mut d);
            v[$a] = a;
            v[$b] = b;
            v[$c] = c;
            v[$d] = d;
        }};
    }
    g!(0, 4, 8, 12);
    g!(1, 5, 9, 13);
    g!(2, 6, 10, 14);
    g!(3, 7, 11, 15);
    g!(0, 5, 10, 15);
    g!(1, 6, 11, 12);
    g!(2, 7, 8, 13);
    g!(3, 4, 9, 14);
}

/// Функция сжатия Argon2 `G(X, Y)` (RFC 9106 §3.5).
fn argon2_compress(x: &Block, y: &Block) -> Block {
    let mut r = Block::ZERO;
    for i in 0..128 {
        r.0[i] = x.0[i] ^ y.0[i];
    }
    let mut q = r;

    // 8 строк по 16 слов (64-битных)
    for row in 0..8 {
        let base = row * 16;
        let mut s = [0u64; 16];
        s.copy_from_slice(&q.0[base..base + 16]);
        blamka_round(&mut s);
        q.0[base..base + 16].copy_from_slice(&s);
    }

    // 8 столбцов по 16 слов (по 2 слова из каждой из 8 строк)
    for col in 0..8 {
        let mut s = [0u64; 16];
        for row in 0..8 {
            let base = row * 16 + col * 2;
            s[row * 2] = q.0[base];
            s[row * 2 + 1] = q.0[base + 1];
        }
        blamka_round(&mut s);
        for row in 0..8 {
            let base = row * 16 + col * 2;
            q.0[base] = s[row * 2];
            q.0[base + 1] = s[row * 2 + 1];
        }
    }

    for i in 0..128 {
        q.0[i] ^= r.0[i];
    }
    q
}

/// Переменная хэш-функция `H'` (RFC 9106 §3.3).
fn argon2_h_prime(out: &mut [u8], parts: &[&[u8]]) {
    let t = out.len();
    let t_le = (t as u32).to_le_bytes();
    if t <= 64 {
        let mut h = Blake2b::new(t, &[]);
        h.update(&t_le);
        for p in parts {
            h.update(p);
        }
        h.finalize(out);
        return;
    }

    let r = t.div_ceil(32) - 2;
    let mut v = [0u8; 64];
    {
        let mut h = Blake2b::new(64, &[]);
        h.update(&t_le);
        for p in parts {
            h.update(p);
        }
        h.finalize(&mut v);
    }
    out[..32].copy_from_slice(&v[..32]);

    for i in 1..r {
        let mut next = [0u8; 64];
        let mut h = Blake2b::new(64, &[]);
        h.update(&v);
        h.finalize(&mut next);
        out[i * 32..(i + 1) * 32].copy_from_slice(&next[..32]);
        v = next;
    }

    let rem = t - r * 32;
    let mut h = Blake2b::new(rem, &[]);
    h.update(&v);
    h.finalize(&mut out[r * 32..]);
    zeroize_bytes(&mut v);
}

fn argon2_core(
    kind: Argon2Kind,
    params: Argon2Params,
    password: &[u8],
    salt: &[u8],
    secret: &[u8],
    ad: &[u8],
    out: &mut [u8],
) -> Result<(), String> {
    params.validate()?;
    if out.len() < 4 {
        return Err("Слишком короткий ключ Argon2".into());
    }

    let p = params.p_cost as usize;
    let t = params.t_cost as usize;
    let m_prime = 4 * p * ((params.m_cost as usize) / (4 * p));
    let q = m_prime / p;
    let seg_len = q / ARGON2_SYNC_POINTS;

    // H0 (64 байта)
    let mut h0 = [0u8; 64];
    {
        let mut h = Blake2b::new(64, &[]);
        h.update(&params.p_cost.to_le_bytes());
        h.update(&(out.len() as u32).to_le_bytes());
        h.update(&params.m_cost.to_le_bytes());
        h.update(&params.t_cost.to_le_bytes());
        h.update(&ARGON2_VERSION.to_le_bytes());
        h.update(&(kind as u32).to_le_bytes());
        h.update(&(password.len() as u32).to_le_bytes());
        h.update(password);
        h.update(&(salt.len() as u32).to_le_bytes());
        h.update(salt);
        h.update(&(secret.len() as u32).to_le_bytes());
        h.update(secret);
        h.update(&(ad.len() as u32).to_le_bytes());
        h.update(ad);
        h.finalize(&mut h0);
    }

    // Выделяем матрицу блоков: p линий × q блоков (по 1024 байта)
    let mut mem = vec![Block::ZERO; m_prime];

    // Заполнение первых двух блоков каждой линии
    let mut init_bytes = [0u8; 1024];
    for lane in 0..p {
        let lane_le = (lane as u32).to_le_bytes();
        argon2_h_prime(&mut init_bytes, &[&h0, &0u32.to_le_bytes(), &lane_le]);
        mem[lane * q] = Block::from_bytes(&init_bytes);
        argon2_h_prime(&mut init_bytes, &[&h0, &1u32.to_le_bytes(), &lane_le]);
        mem[lane * q + 1] = Block::from_bytes(&init_bytes);
    }
    zeroize_bytes(&mut init_bytes);
    zeroize_bytes(&mut h0);

    // Основной цикл проходов и слайсов
    for pass in 0..t {
        for slice in 0..ARGON2_SYNC_POINTS {
            let data_independent =
                kind == Argon2Kind::I || (kind == Argon2Kind::Id && pass == 0 && slice < 2);
            for lane in 0..p {
                let mut addr_input = Block::ZERO;
                let mut addr_block = Block::ZERO;
                let mut addr_counter = 0u64;
                if data_independent {
                    addr_input.0[0] = pass as u64;
                    addr_input.0[1] = lane as u64;
                    addr_input.0[2] = slice as u64;
                    addr_input.0[3] = m_prime as u64;
                    addr_input.0[4] = t as u64;
                    addr_input.0[5] = kind as u64;
                }

                let start_idx = if pass == 0 && slice == 0 { 2 } else { 0 };
                for idx in start_idx..seg_len {
                    let curr_col = slice * seg_len + idx;
                    let prev_col = if curr_col == 0 { q - 1 } else { curr_col - 1 };

                    let (j1, j2) = if data_independent {
                        let slot = idx % 128;
                        if slot == 0 || (pass == 0 && slice == 0 && idx == 2) {
                            addr_counter += 1;
                            addr_input.0[6] = addr_counter;
                            let mid = argon2_compress(&Block::ZERO, &addr_input);
                            addr_block = argon2_compress(&Block::ZERO, &mid);
                        }
                        let w = addr_block.0[slot];
                        (w as u32, (w >> 32) as u32)
                    } else {
                        let w = mem[lane * q + prev_col].0[0];
                        (w as u32, (w >> 32) as u32)
                    };

                    let ref_lane = if pass == 0 && slice == 0 { lane } else { (j2 as usize) % p };
                    let ref_area = if pass == 0 {
                        if slice == 0 {
                            idx - 1
                        } else if ref_lane == lane {
                            slice * seg_len + idx - 1
                        } else {
                            slice * seg_len - usize::from(idx == 0)
                        }
                    } else if ref_lane == lane {
                        q - seg_len + idx - 1
                    } else {
                        q - seg_len - usize::from(idx == 0)
                    };

                    let mut rel = j1 as u64;
                    rel = (rel * rel) >> 32;
                    rel = (ref_area as u64) - 1 - (((ref_area as u64) * rel) >> 32);

                    let start_pos = if pass == 0 || slice == ARGON2_SYNC_POINTS - 1 {
                        0
                    } else {
                        (slice + 1) * seg_len
                    };
                    let ref_col = (start_pos + rel as usize) % q;

                    let compressed =
                        argon2_compress(&mem[lane * q + prev_col], &mem[ref_lane * q + ref_col]);
                    if pass == 0 {
                        mem[lane * q + curr_col] = compressed;
                    } else {
                        mem[lane * q + curr_col].xor_assign(&compressed);
                    }
                }
            }
        }
    }

    // Финальный блок = XOR последних блоков всех линий
    let mut final_block = mem[q - 1];
    for lane in 1..p {
        final_block.xor_assign(&mem[lane * q + q - 1]);
    }
    let mut final_bytes = final_block.to_bytes();
    argon2_h_prime(out, &[&final_bytes]);

    // Затираем всю рабочую память Argon2 перед освобождением
    zeroize_bytes(&mut final_bytes);
    zeroize_u64s(&mut final_block.0);
    for blk in &mut mem {
        zeroize_u64s(&mut blk.0);
    }
    Ok(())
}

/// Выводит 256-битный мастер-ключ из пароля и 32-байтной соли по алгоритму Argon2id (RFC 9106).
pub fn derive_master_key(
    password: &[u8],
    salt: &[u8],
    params: Argon2Params,
) -> Result<SecretKey, String> {
    let mut key = [0u8; 32];
    argon2_core(Argon2Kind::Id, params, password, salt, &[], &[], &mut key)?;
    Ok(SecretKey::from_bytes(key))
}

// ─────────── AES-256-GCM (Windows CNG / RustCrypto на macOS) ───────────

#[cfg(target_os = "windows")]
struct AlgHandle(BCRYPT_ALG_HANDLE);
#[cfg(target_os = "windows")]
impl Drop for AlgHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = BCryptCloseAlgorithmProvider(self.0, 0);
        }
    }
}

#[cfg(target_os = "windows")]
struct KeyHandle(BCRYPT_KEY_HANDLE);
#[cfg(target_os = "windows")]
impl Drop for KeyHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = BCryptDestroyKey(self.0);
        }
    }
}

#[cfg(target_os = "windows")]
fn open_aes_gcm() -> Result<AlgHandle, String> {
    let mut alg = BCRYPT_ALG_HANDLE::default();
    let st = unsafe {
        BCryptOpenAlgorithmProvider(
            &mut alg,
            BCRYPT_AES_ALGORITHM,
            PCWSTR::null(),
            BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
        )
    };
    if !st.is_ok() {
        return Err(format!("BCryptOpenAlgorithmProvider(AES): {:#x}", st.0 as u32));
    }
    let handle = AlgHandle(alg);

    // ChainingMode = "ChainingModeGCM\0" (UTF-16LE)
    let mode_w: Vec<u16> = "ChainingModeGCM\0".encode_utf16().collect();
    let mode_bytes =
        unsafe { std::slice::from_raw_parts(mode_w.as_ptr() as *const u8, mode_w.len() * 2) };
    let _ = BCRYPT_CHAIN_MODE_GCM; // документированное имя свойства
    let st = unsafe {
        BCryptSetProperty(BCRYPT_HANDLE(handle.0.0), BCRYPT_CHAINING_MODE, mode_bytes, 0)
    };
    if !st.is_ok() {
        return Err(format!("BCryptSetProperty(GCM): {:#x}", st.0 as u32));
    }
    Ok(handle)
}

/// Шифрование AES-256-GCM с 96-битным nonce, AAD и 128-битным тегом аутентификации.
#[cfg(target_os = "windows")]
pub fn aes_256_gcm_encrypt(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<(Vec<u8>, [u8; 16]), String> {
    let alg = open_aes_gcm()?;
    let mut raw_key = BCRYPT_KEY_HANDLE::default();
    let st = unsafe { BCryptGenerateSymmetricKey(alg.0, &mut raw_key, None, key, 0) };
    if !st.is_ok() {
        return Err(format!("BCryptGenerateSymmetricKey: {:#x}", st.0 as u32));
    }
    let key_handle = KeyHandle(raw_key);

    let mut nonce_copy = *nonce;
    let mut tag = [0u8; 16];
    let mut info = BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
        cbSize: std::mem::size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32,
        dwInfoVersion: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION,
        pbNonce: nonce_copy.as_mut_ptr(),
        cbNonce: nonce_copy.len() as u32,
        pbAuthData: if aad.is_empty() { ptr::null_mut() } else { aad.as_ptr() as *mut u8 },
        cbAuthData: aad.len() as u32,
        pbTag: tag.as_mut_ptr(),
        cbTag: tag.len() as u32,
        ..Default::default()
    };

    let mut ciphertext = vec![0u8; plaintext.len()];
    let mut written = 0u32;
    let st = unsafe {
        BCryptEncrypt(
            key_handle.0,
            Some(plaintext),
            Some(&mut info as *mut _ as *const _),
            None,
            Some(&mut ciphertext),
            &mut written,
            BCRYPT_FLAGS(0),
        )
    };
    zeroize_bytes(&mut nonce_copy);
    if !st.is_ok() {
        return Err(format!("BCryptEncrypt(AES-GCM): {:#x}", st.0 as u32));
    }
    ciphertext.truncate(written as usize);
    Ok((ciphertext, tag))
}

/// Расшифровка и проверка тега AES-256-GCM. При несовпадении ключа, AAD или любого бита возвращает `Err`.
#[cfg(target_os = "windows")]
pub fn aes_256_gcm_decrypt(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext: &[u8],
    tag: &[u8; 16],
) -> Result<Vec<u8>, String> {
    let alg = open_aes_gcm()?;
    let mut raw_key = BCRYPT_KEY_HANDLE::default();
    let st = unsafe { BCryptGenerateSymmetricKey(alg.0, &mut raw_key, None, key, 0) };
    if !st.is_ok() {
        return Err(format!("BCryptGenerateSymmetricKey: {:#x}", st.0 as u32));
    }
    let key_handle = KeyHandle(raw_key);

    let mut nonce_copy = *nonce;
    let mut tag_copy = *tag;
    let mut info = BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
        cbSize: std::mem::size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32,
        dwInfoVersion: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION,
        pbNonce: nonce_copy.as_mut_ptr(),
        cbNonce: nonce_copy.len() as u32,
        pbAuthData: if aad.is_empty() { ptr::null_mut() } else { aad.as_ptr() as *mut u8 },
        cbAuthData: aad.len() as u32,
        pbTag: tag_copy.as_mut_ptr(),
        cbTag: tag_copy.len() as u32,
        ..Default::default()
    };

    let mut plaintext = vec![0u8; ciphertext.len()];
    let mut written = 0u32;
    let st = unsafe {
        BCryptDecrypt(
            key_handle.0,
            Some(ciphertext),
            Some(&mut info as *mut _ as *const _),
            None,
            Some(&mut plaintext),
            &mut written,
            BCRYPT_FLAGS(0),
        )
    };
    zeroize_bytes(&mut nonce_copy);
    zeroize_bytes(&mut tag_copy);
    if !st.is_ok() {
        zeroize_vec(&mut plaintext);
        return Err("Неверный пароль или повреждённый файл".into());
    }
    plaintext.truncate(written as usize);
    Ok(plaintext)
}

#[cfg(target_os = "macos")]
pub fn aes_256_gcm_encrypt(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<(Vec<u8>, [u8; 16]), String> {
    use aes_gcm::aead::AeadInPlace;
    use aes_gcm::{Aes256Gcm, Key, KeyInit, Nonce};

    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let mut buf = plaintext.to_vec();
    let tag = cipher
        .encrypt_in_place_detached(Nonce::from_slice(nonce), aad, &mut buf)
        .map_err(|_| "AES-256-GCM encryption failed".to_string())?;
    let mut tag_arr = [0u8; 16];
    tag_arr.copy_from_slice(&tag);
    Ok((buf, tag_arr))
}

#[cfg(target_os = "macos")]
pub fn aes_256_gcm_decrypt(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext: &[u8],
    tag: &[u8; 16],
) -> Result<Vec<u8>, String> {
    use aes_gcm::aead::AeadInPlace;
    use aes_gcm::{Aes256Gcm, Key, KeyInit, Nonce, Tag};

    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let mut buf = ciphertext.to_vec();
    if cipher
        .decrypt_in_place_detached(Nonce::from_slice(nonce), aad, &mut buf, Tag::from_slice(tag))
        .is_err()
    {
        zeroize_vec(&mut buf);
        return Err("Неверный пароль или повреждённый файл".into());
    }
    Ok(buf)
}

// ─────────── Системная защита ключа (Windows DPAPI / macOS Keychain) ───────────

fn dpapi_entropy(salt: &[u8; 32]) -> [u8; 32] {
    blake2b_256_keyed(b"violet-vlt1-winhello-dpapi-v1", &[salt])
}

/// Шифрует секретный ключ через Windows DPAPI с привязкой к текущей учётной записи пользователя
/// и дополнительной энтропией приложения.
#[cfg(target_os = "windows")]
pub fn dpapi_protect(plaintext: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: plaintext.len() as u32,
        pbData: plaintext.as_ptr() as *mut u8,
    };
    let ent_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    let desc: Vec<u16> = "Violet Password Vault\0".encode_utf16().collect();
    unsafe {
        CryptProtectData(
            &in_blob,
            PCWSTR(desc.as_ptr()),
            Some(&ent_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| format!("CryptProtectData: {e}"))?;
        if out_blob.pbData.is_null() || out_blob.cbData == 0 {
            return Err("CryptProtectData вернул пустой буфер".into());
        }
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let res = slice.to_vec();
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut _)));
        Ok(res)
    }
}

/// Расшифровывает буфер Windows DPAPI и немедленно затирает временную память ОС перед `LocalFree`.
#[cfg(target_os = "windows")]
pub fn dpapi_unprotect(ciphertext: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: ciphertext.len() as u32,
        pbData: ciphertext.as_ptr() as *mut u8,
    };
    let ent_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            Some(&ent_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|_| "Не удалось расшифровать ключ хранилища через Windows DPAPI".to_string())?;
        if out_blob.pbData.is_null() || out_blob.cbData == 0 {
            return Err("CryptUnprotectData вернул пустой буфер".into());
        }
        let slice = std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize);
        let res = slice.to_vec();
        zeroize_bytes(slice);
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut _)));
        Ok(res)
    }
}

#[cfg(target_os = "macos")]
fn mac_wrapping_key() -> Result<SecretKey, String> {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    use std::sync::OnceLock;

    static CACHE: OnceLock<SecretKey> = OnceLock::new();
    if let Some(k) = CACHE.get() {
        return Ok(k.clone());
    }

    const SERVICE: &str = "dev.violet.browser.vault";
    const ACCOUNT: &str = "device-wrap-key";

    let decode_hex32 = |s: &str| -> Option<[u8; 32]> {
        let hex = s.trim();
        if hex.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        for i in 0..32 {
            out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(out)
    };
    let encode_hex32 = |b: &[u8; 32]| -> String {
        b.iter().map(|v| format!("{v:02x}")).collect()
    };

    // 1. Пытаемся прочитать ключ из системной Связки ключей macOS (Keychain)
    if let Ok(out) = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-w", "-s", SERVICE, "-a", ACCOUNT])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        && out.status.success()
        && let Ok(s) = String::from_utf8(out.stdout)
        && let Some(arr) = decode_hex32(&s)
    {
        let k = SecretKey::from_bytes(arr);
        let _ = CACHE.set(k.clone());
        return Ok(k);
    }

    // 2. Fallback-файл (0600) на случай headless CI без разблокированной связки ключей
    let fallback_path = crate::platform::data_file(".vault_wrap.key");
    if let Some(p) = fallback_path.as_deref()
        && let Ok(s) = std::fs::read_to_string(p)
        && let Some(arr) = decode_hex32(&s)
    {
        let k = SecretKey::from_bytes(arr);
        let _ = CACHE.set(k.clone());
        return Ok(k);
    }

    // 3. Генерируем новый 256-битный ключ и сохраняем в Keychain (или 0600 fallback)
    let raw = random_array::<32>()?;
    let hex = encode_hex32(&raw);
    let saved_keychain = Command::new("/usr/bin/security")
        .args(["add-generic-password", "-U", "-s", SERVICE, "-a", ACCOUNT, "-w", &hex])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|st| st.success());
    if !saved_keychain
        && let Some(p) = fallback_path.as_deref()
    {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, &hex);
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600));
    }
    let k = SecretKey::from_bytes(raw);
    let _ = CACHE.set(k.clone());
    Ok(k)
}

#[cfg(target_os = "macos")]
pub fn dpapi_protect(plaintext: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
    let wrap = mac_wrapping_key()?;
    let nonce = random_array::<12>()?;
    let (ct, tag) = aes_256_gcm_encrypt(wrap.as_bytes(), &nonce, entropy, plaintext)?;
    let mut out = Vec::with_capacity(12 + ct.len() + 16);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out.extend_from_slice(&tag);
    Ok(out)
}

#[cfg(target_os = "macos")]
pub fn dpapi_unprotect(ciphertext: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
    if ciphertext.len() < 12 + 16 {
        return Err("Повреждённый защищённый ключ".into());
    }
    let wrap = mac_wrapping_key()?;
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&ciphertext[..12]);
    let ct = &ciphertext[12..ciphertext.len() - 16];
    let mut tag = [0u8; 16];
    tag.copy_from_slice(&ciphertext[ciphertext.len() - 16..]);
    aes_256_gcm_decrypt(wrap.as_bytes(), &nonce, entropy, ct, &tag)
        .map_err(|_| "Не удалось расшифровать ключ хранилища через Связку ключей macOS".to_string())
}

// ─────────── Формат зашифрованного контейнера VLT1 ───────────

pub const CONTAINER_MAGIC: [u8; 4] = *b"VLT1";
const FORMAT_VERSION: u8 = 1;
const KDF_ARGON2ID: u8 = 1;
const KDF_WIN_HELLO: u8 = 2;
const CIPHER_AES_256_GCM: u8 = 1;
const HEADER_LEN: usize = 100;
const TAG_LEN: usize = 16;
const MAX_WRAPPED_KEY_LEN: usize = 8192;
/// Выравнивание открытого текста до кратности 512 байт скрывает точный размер хранилища.
const PAD_BLOCK: usize = 512;

/// Способ защиты локального хранилища паролей.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum VaultAuth {
    #[default]
    MasterPassword,
    WindowsHello,
}

/// Разделение доменов: локальное хранилище vs портативный зашифрованный экспорт.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum ContainerPurpose {
    Vault = 1,
    Export = 2,
}

impl ContainerPurpose {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Vault),
            2 => Some(Self::Export),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ContainerHeader {
    pub auth: VaultAuth,
    pub purpose: ContainerPurpose,
    pub params: Argon2Params,
    pub kdf_salt: [u8; 32],
    pub save_salt: [u8; 32],
    pub nonce: [u8; 12],
    pub wrapped_key_len: usize,
}

/// Быстро определяет способ защиты контейнера по первым байтам заголовка `VLT1` (минимум 8 байт).
pub fn peek_container_auth(prefix: &[u8]) -> Option<VaultAuth> {
    if prefix.len() < 8
        || prefix[0..4] != CONTAINER_MAGIC
        || prefix[4] != FORMAT_VERSION
        || prefix[7] != CIPHER_AES_256_GCM
    {
        return None;
    }
    match prefix[6] {
        KDF_ARGON2ID => Some(VaultAuth::MasterPassword),
        KDF_WIN_HELLO => Some(VaultAuth::WindowsHello),
        _ => None,
    }
}

impl ContainerHeader {
    fn encode(&self) -> [u8; HEADER_LEN] {
        let mut h = [0u8; HEADER_LEN];
        h[0..4].copy_from_slice(&CONTAINER_MAGIC);
        h[4] = FORMAT_VERSION;
        h[5] = self.purpose as u8;
        h[7] = CIPHER_AES_256_GCM;
        match self.auth {
            VaultAuth::MasterPassword => {
                h[6] = KDF_ARGON2ID;
                h[8..12].copy_from_slice(&self.params.m_cost.to_le_bytes());
                h[12..16].copy_from_slice(&self.params.t_cost.to_le_bytes());
                h[16..20].copy_from_slice(&self.params.p_cost.to_le_bytes());
            }
            VaultAuth::WindowsHello => {
                h[6] = KDF_WIN_HELLO;
                h[8..12].copy_from_slice(&(self.wrapped_key_len as u32).to_le_bytes());
            }
        }
        h[20..24].copy_from_slice(&0u32.to_le_bytes()); // зарезервированные флаги (в AAD)
        h[24..56].copy_from_slice(&self.kdf_salt);
        h[56..88].copy_from_slice(&self.save_salt);
        h[88..100].copy_from_slice(&self.nonce);
        h
    }

    pub fn decode(data: &[u8]) -> Result<Self, String> {
        if data.len() < HEADER_LEN + TAG_LEN + 4 {
            return Err("Файл слишком короткий или повреждён".into());
        }
        if data[0..4] != CONTAINER_MAGIC {
            return Err("Неизвестный формат файла (ожидается VLT1)".into());
        }
        if data[4] != FORMAT_VERSION {
            return Err(format!("Неподдерживаемая версия формата: {}", data[4]));
        }
        let purpose = ContainerPurpose::from_u8(data[5])
            .ok_or_else(|| "Некорректный тип контейнера".to_string())?;
        if data[7] != CIPHER_AES_256_GCM {
            return Err("Неподдерживаемый алгоритм шифрования".into());
        }
        let (auth, params, wrapped_key_len) = match data[6] {
            KDF_ARGON2ID => {
                let params = Argon2Params {
                    m_cost: u32::from_le_bytes(data[8..12].try_into().unwrap()),
                    t_cost: u32::from_le_bytes(data[12..16].try_into().unwrap()),
                    p_cost: u32::from_le_bytes(data[16..20].try_into().unwrap()),
                };
                params.validate()?;
                (VaultAuth::MasterPassword, params, 0usize)
            }
            KDF_WIN_HELLO => {
                if purpose != ContainerPurpose::Vault {
                    return Err("Экспортный файл не может использовать привязку к Windows Hello".into());
                }
                let wk_len = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
                if wk_len == 0 || wk_len > MAX_WRAPPED_KEY_LEN {
                    return Err("Некорректный размер защищённого ключа Windows Hello".into());
                }
                if data[12..20].iter().any(|&b| b != 0) {
                    return Err("Неподдерживаемые поля заголовка Windows Hello".into());
                }
                (VaultAuth::WindowsHello, Argon2Params::DEFAULT, wk_len)
            }
            _ => return Err("Неподдерживаемый алгоритм шифрования".into()),
        };
        let flags = u32::from_le_bytes(data[20..24].try_into().unwrap());
        if flags != 0 {
            return Err("Неподдерживаемые флаги контейнера".into());
        }
        let aad_len = HEADER_LEN + wrapped_key_len;
        if data.len() < aad_len + TAG_LEN + 4 {
            return Err("Файл слишком короткий или повреждён".into());
        }
        let mut kdf_salt = [0u8; 32];
        let mut save_salt = [0u8; 32];
        let mut nonce = [0u8; 12];
        kdf_salt.copy_from_slice(&data[24..56]);
        save_salt.copy_from_slice(&data[56..88]);
        nonce.copy_from_slice(&data[88..100]);
        Ok(Self { auth, purpose, params, kdf_salt, save_salt, nonce, wrapped_key_len })
    }
}

fn derive_save_key(master_key: &SecretKey, purpose: ContainerPurpose, save_salt: &[u8; 32]) -> SecretKey {
    let p = [purpose as u8];
    let k = blake2b_256_keyed(master_key.as_bytes(), &[b"violet-vlt1-aead-key", &p, save_salt]);
    SecretKey::from_bytes(k)
}

fn pad_payload(plaintext: &[u8]) -> Vec<u8> {
    let raw_len = 4 + plaintext.len();
    let padded_len = raw_len.div_ceil(PAD_BLOCK) * PAD_BLOCK;
    let mut out = vec![0u8; padded_len];
    out[0..4].copy_from_slice(&(plaintext.len() as u32).to_le_bytes());
    out[4..4 + plaintext.len()].copy_from_slice(plaintext);
    out
}

fn unpad_payload(padded: &[u8]) -> Result<Vec<u8>, String> {
    if padded.len() < 4 {
        return Err("Повреждённая структура данных".into());
    }
    let len = u32::from_le_bytes(padded[0..4].try_into().unwrap()) as usize;
    if 4 + len > padded.len() {
        return Err("Повреждённая длина данных".into());
    }
    // Проверяем, что весь padding нулевой (защита от аномальной модификации)
    if padded[4 + len..].iter().any(|&b| b != 0) {
        return Err("Повреждённое дополнение данных".into());
    }
    Ok(padded[4..4 + len].to_vec())
}

/// Шифрует данные уже выведенным `master_key`, генерируя свежие `save_salt` и `nonce`.
pub fn seal_with_master_key(
    master_key: &SecretKey,
    kdf_salt: [u8; 32],
    params: Argon2Params,
    purpose: ContainerPurpose,
    plaintext: &[u8],
) -> Result<Vec<u8>, String> {
    let save_salt = random_array::<32>()?;
    let nonce = random_array::<12>()?;
    let header = ContainerHeader {
        auth: VaultAuth::MasterPassword,
        purpose,
        params,
        kdf_salt,
        save_salt,
        nonce,
        wrapped_key_len: 0,
    };
    let header_bytes = header.encode();
    let enc_key = derive_save_key(master_key, purpose, &save_salt);

    let mut padded = pad_payload(plaintext);
    let (ct, tag) = aes_256_gcm_encrypt(enc_key.as_bytes(), &nonce, &header_bytes, &padded)?;
    zeroize_vec(&mut padded);

    let mut out = Vec::with_capacity(HEADER_LEN + ct.len() + TAG_LEN);
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(&ct);
    out.extend_from_slice(&tag);
    Ok(out)
}

/// Шифрует локальное хранилище в режиме ПИН-кода Windows (Windows Hello + DPAPI),
/// аутентифицируя в AAD и заголовок, и DPAPI-обёрнутый ключ.
pub fn seal_with_win_hello_key(
    master_key: &SecretKey,
    kdf_salt: [u8; 32],
    wrapped_key: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, String> {
    if wrapped_key.is_empty() || wrapped_key.len() > MAX_WRAPPED_KEY_LEN {
        return Err("Некорректный ключ Windows Hello".into());
    }
    let save_salt = random_array::<32>()?;
    let nonce = random_array::<12>()?;
    let header = ContainerHeader {
        auth: VaultAuth::WindowsHello,
        purpose: ContainerPurpose::Vault,
        params: Argon2Params::DEFAULT,
        kdf_salt,
        save_salt,
        nonce,
        wrapped_key_len: wrapped_key.len(),
    };
    let header_bytes = header.encode();
    let mut aad = Vec::with_capacity(HEADER_LEN + wrapped_key.len());
    aad.extend_from_slice(&header_bytes);
    aad.extend_from_slice(wrapped_key);

    let enc_key = derive_save_key(master_key, ContainerPurpose::Vault, &save_salt);
    let mut padded = pad_payload(plaintext);
    let (ct, tag) = aes_256_gcm_encrypt(enc_key.as_bytes(), &nonce, &aad, &padded)?;
    zeroize_vec(&mut padded);

    let mut out = Vec::with_capacity(aad.len() + ct.len() + TAG_LEN);
    out.extend_from_slice(&aad);
    out.extend_from_slice(&ct);
    out.extend_from_slice(&tag);
    Ok(out)
}

/// Создаёт новое локальное хранилище с защитой ПИН-кодом Windows (случайный 256-битный ключ + DPAPI).
/// Возвращает `(байты_контейнера, master_key, kdf_salt, wrapped_key)`.
pub fn create_with_win_hello(plaintext: &[u8]) -> Result<(Vec<u8>, SecretKey, [u8; 32], Vec<u8>), String> {
    let raw_key = random_array::<32>()?;
    let master_key = SecretKey::from_bytes(raw_key);
    let kdf_salt = random_array::<32>()?;
    let mut entropy = dpapi_entropy(&kdf_salt);
    let wrapped_key = dpapi_protect(master_key.as_bytes(), &entropy);
    zeroize_bytes(&mut entropy);
    let wrapped_key = wrapped_key?;
    let bytes = seal_with_win_hello_key(&master_key, kdf_salt, &wrapped_key, plaintext)?;
    Ok((bytes, master_key, kdf_salt, wrapped_key))
}

/// Расшифровывает локальное хранилище режима Windows Hello (вызывать только после успешной
/// проверки `UserConsentVerifier` или в явном сценарии восстановления при отключённом ПИН-коде).
pub fn open_with_win_hello(data: &[u8]) -> Result<(Vec<u8>, SecretKey, [u8; 32], Vec<u8>), String> {
    let header = ContainerHeader::decode(data)?;
    if header.auth != VaultAuth::WindowsHello || header.purpose != ContainerPurpose::Vault {
        return Err("Этот файл не защищён ПИН-кодом Windows".into());
    }
    let aad_len = HEADER_LEN + header.wrapped_key_len;
    let aad = &data[..aad_len];
    let wrapped_key = &data[HEADER_LEN..aad_len];
    let mut entropy = dpapi_entropy(&header.kdf_salt);
    let mut raw_key = dpapi_unprotect(wrapped_key, &entropy)?;
    zeroize_bytes(&mut entropy);
    if raw_key.len() != 32 {
        zeroize_vec(&mut raw_key);
        return Err("Повреждённый ключ хранилища Windows Hello".into());
    }
    let mut key_arr = [0u8; 32];
    key_arr.copy_from_slice(&raw_key);
    zeroize_vec(&mut raw_key);
    let master_key = SecretKey::from_bytes(key_arr);
    zeroize_bytes(&mut key_arr);

    let enc_key = derive_save_key(&master_key, header.purpose, &header.save_salt);
    let ct = &data[aad_len..data.len() - TAG_LEN];
    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(&data[data.len() - TAG_LEN..]);

    let mut padded = aes_256_gcm_decrypt(enc_key.as_bytes(), &header.nonce, aad, ct, &tag)?;
    let plaintext = unpad_payload(&padded);
    zeroize_vec(&mut padded);
    let plaintext = plaintext?;
    Ok((plaintext, master_key, header.kdf_salt, wrapped_key.to_vec()))
}

/// Создаёт новый зашифрованный контейнер по паролю (генерирует свежую `kdf_salt`).
/// Возвращает `(байты_контейнера, master_key, kdf_salt)`.
pub fn seal_with_password(
    password: &[u8],
    params: Argon2Params,
    purpose: ContainerPurpose,
    plaintext: &[u8],
) -> Result<(Vec<u8>, SecretKey, [u8; 32]), String> {
    let kdf_salt = random_array::<32>()?;
    let master_key = derive_master_key(password, &kdf_salt, params)?;
    let bytes = seal_with_master_key(&master_key, kdf_salt, params, purpose, plaintext)?;
    Ok((bytes, master_key, kdf_salt))
}

/// Расшифровывает контейнер `VLT1` по паролю.
/// `allowed_purposes` проверяет домен (например, только `Vault` для локальной БД).
pub fn open_with_password(
    data: &[u8],
    password: &[u8],
    allowed_purposes: &[ContainerPurpose],
) -> Result<(Vec<u8>, SecretKey, ContainerHeader), String> {
    let header = ContainerHeader::decode(data)?;
    if !allowed_purposes.contains(&header.purpose) {
        return Err("Этот файл не соответствует ожидаемому типу хранилища".into());
    }
    if header.auth != VaultAuth::MasterPassword {
        return Err("Этот файл защищён ПИН-кодом Windows и не открывается паролем".into());
    }
    let master_key = derive_master_key(password, &header.kdf_salt, header.params)?;
    let enc_key = derive_save_key(&master_key, header.purpose, &header.save_salt);
    let header_bytes = &data[..HEADER_LEN];
    let ct = &data[HEADER_LEN..data.len() - TAG_LEN];
    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(&data[data.len() - TAG_LEN..]);

    let mut padded = aes_256_gcm_decrypt(enc_key.as_bytes(), &header.nonce, header_bytes, ct, &tag)?;
    let plaintext = unpad_payload(&padded);
    zeroize_vec(&mut padded);
    let plaintext = plaintext?;
    Ok((plaintext, master_key, header))
}

// ─────────── Защищённый буфер обмена (Windows Win+V / macOS Concealed NSPasteboard) ───────────

#[cfg(target_os = "windows")]
fn alloc_global(bytes: &[u8]) -> Result<HGLOBAL, String> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| format!("GlobalAlloc: {e}"))?;
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(h));
            return Err("GlobalLock returned null".into());
        }
        ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(h);
        Ok(h)
    }
}

#[cfg(target_os = "windows")]
fn set_clipboard_dword_flag(name: &str, value: u32) {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let fmt = unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) };
    if fmt == 0 {
        return;
    }
    if let Ok(h) = alloc_global(&value.to_le_bytes()) {
        let res = unsafe { SetClipboardData(fmt, Some(HANDLE(h.0))) };
        if res.is_err() {
            unsafe {
                let _ = GlobalFree(Some(h));
            }
        }
    }
}

/// Копирует секрет в буфер обмена ОС с запретом попадания в историю и облачную синхронизацию.
/// Возвращает BLAKE2b-256 отпечаток скопированного текста (для безопасной автоочистки).
#[cfg(target_os = "windows")]
pub fn copy_secret_to_clipboard(secret: &str) -> Result<[u8; 32], String> {
    let fingerprint = blake2b_256(secret.as_bytes());
    let mut wide: Vec<u16> = secret.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
    let h_text = alloc_global(bytes)?;
    for w in &mut wide {
        unsafe { ptr::write_volatile(w, 0) };
    }
    compiler_fence(Ordering::SeqCst);

    unsafe {
        if OpenClipboard(None).is_err() {
            let _ = GlobalFree(Some(h_text));
            return Err("Не удалось открыть буфер обмена".into());
        }
        let _ = EmptyClipboard();
        let set_ok = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(h_text.0))).is_ok();
        if !set_ok {
            let _ = GlobalFree(Some(h_text));
            let _ = CloseClipboard();
            return Err("Не удалось записать пароль в буфер обмена".into());
        }
        set_clipboard_dword_flag("CanIncludeInClipboardHistory", 0);
        set_clipboard_dword_flag("CanUploadToCloudClipboard", 0);
        set_clipboard_dword_flag("ExcludeClipboardContentFromMonitorProcessing", 0);
        let _ = CloseClipboard();
    }
    Ok(fingerprint)
}

/// Очищает буфер обмена ОС ТОЛЬКО если его текущее содержимое совпадает с отпечатком секрета.
#[cfg(target_os = "windows")]
pub fn clear_clipboard_if_matches(expected_fingerprint: &[u8; 32]) -> bool {
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let mut cleared = false;
        if let Ok(handle) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
            let h = HGLOBAL(handle.0);
            let p = GlobalLock(h) as *const u16;
            if !p.is_null() {
                let mut len = 0usize;
                while len < 65_536 && *p.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(p, len);
                let mut text = String::from_utf16_lossy(slice);
                let fp = blake2b_256(text.as_bytes());
                zeroize_string(&mut text);
                let _ = GlobalUnlock(h);
                if ct_eq(&fp, expected_fingerprint) {
                    let _ = EmptyClipboard();
                    cleared = true;
                }
            }
        }
        let _ = CloseClipboard();
        cleared
    }
}

#[cfg(target_os = "macos")]
pub fn copy_secret_to_clipboard(secret: &str) -> Result<[u8; 32], String> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    use objc2_foundation::{NSData, NSString};

    let fingerprint = blake2b_256(secret.as_bytes());
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let ns_secret = NSString::from_str(secret);
    let ok = unsafe { pb.setString_forType(&ns_secret, NSPasteboardTypeString) };
    if !ok {
        return Err("Не удалось записать пароль в буфер обмена".into());
    }
    // Помечаем секрет как скрытый и временный (стандарт macOS для менеджеров паролей и Universal Clipboard)
    let empty = NSData::new();
    let concealed = NSString::from_str("org.nspasteboard.ConcealedType");
    let transient = NSString::from_str("org.nspasteboard.TransientType");
    let auto_gen = NSString::from_str("org.nspasteboard.AutoGeneratedType");
    let _ = pb.setData_forType(Some(&empty), &concealed);
    let _ = pb.setData_forType(Some(&empty), &transient);
    let _ = pb.setData_forType(Some(&empty), &auto_gen);
    Ok(fingerprint)
}

#[cfg(target_os = "macos")]
pub fn clear_clipboard_if_matches(expected_fingerprint: &[u8; 32]) -> bool {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};

    let pb = NSPasteboard::generalPasteboard();
    let Some(ns_text) = (unsafe { pb.stringForType(NSPasteboardTypeString) }) else {
        return false;
    };
    let mut text = ns_text.to_string();
    let fp = blake2b_256(text.as_bytes());
    zeroize_string(&mut text);
    if ct_eq(&fp, expected_fingerprint) {
        pb.clearContents();
        true
    } else {
        false
    }
}

// ─────────── Генератор паролей (CSPRNG без modulo bias) и оценка стойкости ───────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GenOptions {
    pub length: usize,
    pub upper: bool,
    pub lower: bool,
    pub digits: bool,
    pub symbols: bool,
}

impl Default for GenOptions {
    fn default() -> Self {
        Self { length: 20, upper: true, lower: true, digits: true, symbols: true }
    }
}

const CHARS_UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZIO"; // полный латинский алфавит A-Z
const CHARS_LOWER: &[u8] = b"abcdefghijkmnopqrstuvwxyzl"; // полный a-z
const CHARS_DIGITS: &[u8] = b"0123456789";
const CHARS_SYMBOLS: &[u8] = b"!@#$%^&*()-_=+[]{}|;:,.<>?";

/// Несмещённое случайное число в диапазоне `0..bound` (rejection sampling на `BCryptGenRandom`).
fn random_below(bound: usize) -> Result<usize, String> {
    assert!(bound > 0 && bound <= 256);
    let limit = (256 / bound) * bound;
    let mut b = [0u8; 16];
    loop {
        random_bytes(&mut b)?;
        for &v in &b {
            if (v as usize) < limit {
                return Ok((v as usize) % bound);
            }
        }
    }
}

/// Генерирует криптографически стойкий пароль с гарантированным включением всех выбранных классов
/// символов и несмещённым перемешиванием Фишера–Йейтса.
pub fn generate_password(opts: GenOptions) -> Result<SecretString, String> {
    let len = opts.length.clamp(8, 64);
    let mut classes: Vec<&[u8]> = Vec::with_capacity(4);
    if opts.upper {
        classes.push(CHARS_UPPER);
    }
    if opts.lower {
        classes.push(CHARS_LOWER);
    }
    if opts.digits {
        classes.push(CHARS_DIGITS);
    }
    if opts.symbols {
        classes.push(CHARS_SYMBOLS);
    }
    if classes.is_empty() {
        classes.push(CHARS_LOWER);
        classes.push(CHARS_DIGITS);
    }

    let mut pool = Vec::with_capacity(96);
    for c in &classes {
        pool.extend_from_slice(c);
    }

    let mut out = Vec::with_capacity(len);
    // Гарантируем минимум по 1 символу каждого включённого класса
    for c in &classes {
        if out.len() < len {
            let idx = random_below(c.len())?;
            out.push(c[idx]);
        }
    }
    while out.len() < len {
        let idx = random_below(pool.len())?;
        out.push(pool[idx]);
    }
    // Перемешивание Фишера–Йейтса (чтобы гарантированные символы не стояли в начале)
    for i in (1..out.len()).rev() {
        let j = random_below(i + 1)?;
        out.swap(i, j);
    }
    let s = String::from_utf8(out).map_err(|_| "UTF-8 error".to_string())?;
    Ok(SecretString::new(s))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Strength {
    Empty,
    Weak,
    Fair,
    Good,
    Strong,
}

#[derive(Clone, Copy, Debug)]
pub struct PasswordScore {
    pub strength: Strength,
    pub entropy_bits: u32,
}

const COMMON_WEAK: &[&str] = &[
    "password", "123456", "12345678", "123456789", "qwerty", "qwerty123", "admin", "letmein",
    "welcome", "111111", "000000", "abc123", "iloveyou", "monkey", "dragon", "passw0rd",
    "пароль", "йцукен",
];

/// Оценивает энтропию (в битах) и практическую стойкость пароля.
pub fn assess_password(pw: &str) -> PasswordScore {
    let chars: Vec<char> = pw.chars().collect();
    let len = chars.len();
    if len == 0 {
        return PasswordScore { strength: Strength::Empty, entropy_bits: 0 };
    }
    let lower_pw = pw.to_lowercase();
    if COMMON_WEAK.iter().any(|&w| lower_pw == w || (len <= 10 && lower_pw.contains(w))) {
        return PasswordScore { strength: Strength::Weak, entropy_bits: 12 };
    }

    let mut has_lower = false;
    let mut has_upper = false;
    let mut has_digit = false;
    let mut has_sym = false;
    let mut has_unicode = false;
    for &c in &chars {
        if c.is_ascii_lowercase() {
            has_lower = true;
        } else if c.is_ascii_uppercase() {
            has_upper = true;
        } else if c.is_ascii_digit() {
            has_digit = true;
        } else if c.is_ascii() {
            has_sym = true;
        } else {
            has_unicode = true;
        }
    }
    let mut pool: f64 = 0.0;
    if has_lower {
        pool += 26.0;
    }
    if has_upper {
        pool += 26.0;
    }
    if has_digit {
        pool += 10.0;
    }
    if has_sym {
        pool += 32.0;
    }
    if has_unicode {
        pool += 64.0;
    }

    // Штрафуем повторы одного и того же символа и простые последовательности (1234 / abcd)
    let mut unique = chars.clone();
    unique.sort_unstable();
    unique.dedup();
    let diversity = (unique.len() as f64 / len as f64).clamp(0.25, 1.0);
    let mut seq_runs = 0usize;
    for w in chars.windows(3) {
        let (a, b, c) = (w[0] as i32, w[1] as i32, w[2] as i32);
        if (b - a == 1 && c - b == 1) || (b - a == -1 && c - b == -1) || (a == b && b == c) {
            seq_runs += 1;
        }
    }
    let eff_len = (len as f64 - seq_runs as f64 * 0.7).max(1.0) * (0.4 + 0.6 * diversity);
    let bits = (eff_len * pool.max(2.0).log2()).round() as u32;

    let strength = if len < 8 || bits < 36 {
        Strength::Weak
    } else if bits < 55 {
        Strength::Fair
    } else if bits < 75 {
        Strength::Good
    } else {
        Strength::Strong
    };
    PasswordScore { strength, entropy_bits: bits }
}

// ─────────── Тесты (официальные векторы RFC 7693, RFC 9106, NIST SP 800-38D) ───────────

#[cfg(test)]
mod tests {
    use super::*;

    fn to_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn from_hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn blake2b_matches_rfc7693_vectors() {
        // RFC 7693 Appendix A: BLAKE2b-512("abc")
        let mut out = [0u8; 64];
        let mut h = Blake2b::new(64, &[]);
        h.update(b"abc");
        h.finalize(&mut out);
        assert_eq!(
            to_hex(&out),
            "ba80a53f981c4d0d6a2797b69f12f6e94c212f14685ac4b74b12bb6fdbffa2d1\
             7d87c5392aab792dc252d5de4533cc9518d38aa8dbf1925ab92386edd4009923"
        );

        // Пустой ввод BLAKE2b-512("")
        let mut empty = [0u8; 64];
        Blake2b::new(64, &[]).finalize(&mut empty);
        assert_eq!(
            to_hex(&empty),
            "786a02f742015903c6c6fd852552d272912f4740e15847618a86e217f71f5419\
             d25e1031afee585313896444934eb04b903a685b1448b755d56f701afe9be2ce"
        );

        // Keyed BLAKE2b-512 с ключом [0..64] и пустым сообщением (официальный вектор BLAKE2)
        let key: Vec<u8> = (0u8..64).collect();
        let mut keyed = [0u8; 64];
        Blake2b::new(64, &key).finalize(&mut keyed);
        assert_eq!(
            to_hex(&keyed),
            "10ebb67700b1868efb4417987acf4690ae9d972fb7a590c2f02871799aaa4786\
             b5e996e8f0f4eb981fc214b005f42d2ff4233499391653df7aefcbc13fc51568"
        );
    }

    #[test]
    fn argon2_matches_rfc9106_section5_vectors() {
        // RFC 9106 Section 5.1 (Argon2d), 5.2 (Argon2i), 5.3 (Argon2id)
        let params = Argon2Params { m_cost: 32, t_cost: 3, p_cost: 4 };
        let pwd = [0x01u8; 32];
        let salt = [0x02u8; 16];
        let secret = [0x03u8; 8];
        let ad = [0x04u8; 12];

        let mut out_d = [0u8; 32];
        argon2_core(Argon2Kind::D, params, &pwd, &salt, &secret, &ad, &mut out_d).unwrap();
        assert_eq!(
            to_hex(&out_d),
            "512b391b6f1162975371d30919734294f868e3be3984f3c1a13a4db9fabe4acb"
        );

        let mut out_i = [0u8; 32];
        argon2_core(Argon2Kind::I, params, &pwd, &salt, &secret, &ad, &mut out_i).unwrap();
        assert_eq!(
            to_hex(&out_i),
            "c814d9d1dc7f37aa13f0d77f2494bda1c8de6b016dd388d29952a4c4672b6ce8"
        );

        let mut out_id = [0u8; 32];
        argon2_core(Argon2Kind::Id, params, &pwd, &salt, &secret, &ad, &mut out_id).unwrap();
        assert_eq!(
            to_hex(&out_id),
            "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659"
        );
    }

    #[test]
    fn aes_256_gcm_matches_nist_sp800_38d_vector_and_rejects_tamper() {
        // NIST SP 800-38D Test Case 16 (AES-256-GCM, 96-bit IV, AAD)
        let key: [u8; 32] = from_hex(
            "feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308",
        )
        .try_into()
        .unwrap();
        let nonce: [u8; 12] = from_hex("cafebabefacedbaddecaf888").try_into().unwrap();
        let pt = from_hex(
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
             1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
        );
        let aad = from_hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let expected_ct = from_hex(
            "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa\
             8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662",
        );
        let expected_tag: [u8; 16] =
            from_hex("76fc6ece0f4e1768cddf8853bb2d551b").try_into().unwrap();

        let (ct, tag) = aes_256_gcm_encrypt(&key, &nonce, &aad, &pt).unwrap();
        assert_eq!(ct, expected_ct);
        assert_eq!(tag, expected_tag);

        let dec = aes_256_gcm_decrypt(&key, &nonce, &aad, &ct, &tag).unwrap();
        assert_eq!(dec, pt);

        // Искажение 1 бита в шифртексте, AAD, теге или ключе обязано проваливать проверку
        let mut bad_ct = ct.clone();
        bad_ct[0] ^= 0x01;
        assert!(aes_256_gcm_decrypt(&key, &nonce, &aad, &bad_ct, &tag).is_err());

        let mut bad_aad = aad.clone();
        bad_aad[0] ^= 0x80;
        assert!(aes_256_gcm_decrypt(&key, &nonce, &bad_aad, &ct, &tag).is_err());

        let mut bad_tag = tag;
        bad_tag[15] ^= 0x01;
        assert!(aes_256_gcm_decrypt(&key, &nonce, &aad, &ct, &bad_tag).is_err());

        let mut bad_key = key;
        bad_key[31] ^= 0x01;
        assert!(aes_256_gcm_decrypt(&bad_key, &nonce, &aad, &ct, &tag).is_err());
    }

    #[test]
    fn container_roundtrips_authenticates_header_and_separates_domains() {
        let fast = Argon2Params { m_cost: 64, t_cost: 2, p_cost: 1 };
        let payload = b"{\"entries\":[{\"u\":\"alice\",\"p\":\"s3cr3t!\"}]}";
        let (sealed, master_key, kdf_salt) =
            seal_with_password(b"MyStrongMaster!42", fast, ContainerPurpose::Vault, payload).unwrap();

        // Скрытие размера: шифртекст кратен PAD_BLOCK
        assert_eq!((sealed.len() - HEADER_LEN - TAG_LEN) % PAD_BLOCK, 0);

        // Успешная расшифровка правильным паролем
        let (opened, mk2, hdr) =
            open_with_password(&sealed, b"MyStrongMaster!42", &[ContainerPurpose::Vault]).unwrap();
        assert_eq!(opened, payload);
        assert_eq!(mk2.as_bytes(), master_key.as_bytes());
        assert_eq!(hdr.kdf_salt, kdf_salt);

        // Неверный пароль → отказ
        assert!(open_with_password(&sealed, b"WrongPassword", &[ContainerPurpose::Vault]).is_err());

        // Разделение доменов: локальное хранилище нельзя открыть как экспорт, если запрещено
        assert!(open_with_password(&sealed, b"MyStrongMaster!42", &[ContainerPurpose::Export]).is_err());

        // Подмена любого байта заголовка (например, понижение t_cost в AAD) → отказ
        let mut tampered = sealed.clone();
        tampered[12] ^= 0x01;
        assert!(open_with_password(&tampered, b"MyStrongMaster!42", &[ContainerPurpose::Vault]).is_err());

        // Повторное сохранение тем же master_key использует новые save_salt и nonce
        let sealed2 =
            seal_with_master_key(&master_key, kdf_salt, fast, ContainerPurpose::Vault, payload).unwrap();
        assert_ne!(&sealed[56..100], &sealed2[56..100]);
        let (opened2, _, _) =
            open_with_password(&sealed2, b"MyStrongMaster!42", &[ContainerPurpose::Vault]).unwrap();
        assert_eq!(opened2, payload);
    }

    #[test]
    fn generator_and_strength_meter_work_correctly() {
        let opts = GenOptions { length: 24, upper: true, lower: true, digits: true, symbols: true };
        let p1 = generate_password(opts).unwrap();
        let p2 = generate_password(opts).unwrap();
        assert_eq!(p1.as_str().len(), 24);
        assert_ne!(p1.as_str(), p2.as_str());
        assert!(p1.as_str().chars().any(|c| c.is_ascii_uppercase()));
        assert!(p1.as_str().chars().any(|c| c.is_ascii_lowercase()));
        assert!(p1.as_str().chars().any(|c| c.is_ascii_digit()));
        assert!(p1.as_str().chars().any(|c| !c.is_ascii_alphanumeric()));

        assert_eq!(assess_password(p1.as_str()).strength, Strength::Strong);
        assert_eq!(assess_password("123456").strength, Strength::Weak);
        assert_eq!(assess_password("password").strength, Strength::Weak);
        assert_eq!(assess_password("").strength, Strength::Empty);
    }

    #[test]
    fn win_hello_dpapi_container_roundtrips_and_rejects_tamper() {
        let payload = b"{\"version\":1,\"entries\":[{\"u\":\"user\",\"p\":\"WinHello!42\"}]}";
        let (sealed, master_key, kdf_salt, wrapped_key) = create_with_win_hello(payload).unwrap();

        assert_eq!(peek_container_auth(&sealed), Some(VaultAuth::WindowsHello));
        assert!(!sealed.windows(8).any(|w| w == b"WinHello"));

        // Расшифровка в режиме Windows Hello
        let (opened, mk2, salt2, wk2) = open_with_win_hello(&sealed).unwrap();
        assert_eq!(opened, payload);
        assert_eq!(mk2.as_bytes(), master_key.as_bytes());
        assert_eq!(salt2, kdf_salt);
        assert_eq!(wk2, wrapped_key);

        // Повторное сохранение тем же ключом генерирует свежие save_salt и nonce
        let sealed2 = seal_with_win_hello_key(&master_key, kdf_salt, &wrapped_key, payload).unwrap();
        assert_ne!(&sealed[56..100], &sealed2[56..100]);
        let (opened2, _, _, _) = open_with_win_hello(&sealed2).unwrap();
        assert_eq!(opened2, payload);

        // Контейнер Windows Hello нельзя открыть паролем
        assert!(open_with_password(&sealed, b"anypassword", &[ContainerPurpose::Vault]).is_err());

        // Подмена 1 бита в заголовке или DPAPI-ключе обязана проваливать расшифровку
        let mut bad_hdr = sealed.clone();
        bad_hdr[24] ^= 0x01;
        assert!(open_with_win_hello(&bad_hdr).is_err());

        let mut bad_wk = sealed.clone();
        bad_wk[HEADER_LEN] ^= 0x01;
        assert!(open_with_win_hello(&bad_wk).is_err());

        // Проверка прямого DPAPI с неверной энтропией
        let ent = [0x11u8; 32];
        let bad_ent = [0x22u8; 32];
        let blob = dpapi_protect(&[0xAB; 32], &ent).unwrap();
        assert_eq!(dpapi_unprotect(&blob, &ent).unwrap(), vec![0xAB; 32]);
        assert!(dpapi_unprotect(&blob, &bad_ent).is_err());
    }
}
