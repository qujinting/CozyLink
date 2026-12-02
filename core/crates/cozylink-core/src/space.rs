//! 邀请码 = 群身份 + 群密钥。
//!
//! 设计要点：密钥由码**确定性派生**，因此任何持有码的设备都能独立加解密，
//! 不需要在线放行、不需要密钥分发、不需要任何人在场。
//!
//! 用 Argon2id 而不是 HKDF 做拉伸：短码（8 位 ≈ 40 bit）在 HKDF 下可被
//! 离线抓包后暴力破解，Argon2id 把每次猜测拉到 ~200 ms，使其不可行。

use argon2::{Algorithm, Argon2, Params, Version};

use crate::error::{Error, Result};

/// 默认码长（已与产品确认）
pub const DEFAULT_LEN: usize = 8;
pub const MIN_LEN: usize = 4;
pub const MAX_LEN: usize = 32;

/// Crockford Base32：去掉 I / L / O / U，避免手抄看错
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Argon2id 参数：64 MiB / 3 轮 / 1 并行，输出 32 字节
const ARGON_M_COST_KIB: u32 = 64 * 1024;
const ARGON_T_COST: u32 = 3;
const ARGON_P_COST: u32 = 1;
const SALT_PREFIX: &str = "czl/salt/v1";

#[derive(Clone)]
pub struct DerivedSpace {
    /// 空间标识，可公开（mDNS TXT 里放的就是它）
    pub space_id: [u8; 8],
    /// 空间密钥，永不外传
    pub space_key: [u8; 32],
    /// 归一化后的码，入库时需加密存储
    pub normalized: String,
}

impl DerivedSpace {
    /// 用于 UI / 日志的短指纹，不含密钥材料
    pub fn key_fingerprint(&self) -> String {
        let h = blake3::hash(&self.space_key);
        hex::encode(&h.as_bytes()[..4])
    }

    pub fn space_id_hex(&self) -> String {
        hex::encode(self.space_id)
    }
}

/// 归一化：全角转半角、转大写、去掉分隔符，并修正易混字符
pub fn normalize(raw: &str) -> Result<String> {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        // 全角 → 半角（U+FF01..U+FF5E 与 ASCII 相差 0xFEE0）
        let c = if ('\u{FF01}'..='\u{FF5E}').contains(&ch) {
            char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch)
        } else {
            ch
        };

        match c {
            '-' | ' ' | '\t' | '_' => continue, // 分隔符一律忽略，方便手输
            'I' | 'i' | 'L' | 'l' => out.push('1'), // Crockford 纠错
            'O' | 'o' => out.push('0'),
            'U' | 'u' => {
                return Err(Error::InvalidCode("字符 U 不在允许的字母表内".into()));
            }
            _ => {
                let up = c.to_ascii_uppercase();
                if !ALPHABET.contains(&(up as u8)) {
                    return Err(Error::InvalidCode(format!("非法字符 '{ch}'")));
                }
                out.push(up);
            }
        }
    }

    if out.len() < MIN_LEN || out.len() > MAX_LEN {
        return Err(Error::CodeLength {
            min: MIN_LEN,
            max: MAX_LEN,
            actual: out.len(),
        });
    }
    Ok(out)
}

/// 由用户输入的码派生 space_id 与 space_key
pub fn derive(raw: &str) -> Result<DerivedSpace> {
    let normalized = normalize(raw)?;
    Ok(derive_normalized(&normalized))
}

/// 已经归一化过的码（入库后读出来的路径）
pub fn derive_normalized(normalized: &str) -> DerivedSpace {
    // space_id 只需抗碰撞，用快的 BLAKE3
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"czl/space/v1");
    hasher.update(normalized.as_bytes());
    // 注意：内部发生错误时会返回全 0 的 hasher 值，正常路径不会触发
    let digest = hasher.finalize();
    let mut space_id = [0u8; 8];
    space_id.copy_from_slice(&digest.as_bytes()[..8]);

    // 密钥用 Argon2id 拉伸，抵御离线穷举
    let salt = format!("{SALT_PREFIX}{}", hex::encode(space_id));
    let params = Params::new(ARGON_M_COST_KIB, ARGON_T_COST, ARGON_P_COST, Some(32))
        .expect("Argon2 参数非法");
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);

    let mut space_key = [0u8; 32];
    argon
        .hash_password_into(normalized.as_bytes(), salt.as_bytes(), &mut space_key)
        .expect("Argon2id 派生失败");

    DerivedSpace {
        space_id,
        space_key,
        normalized: normalized.to_string(),
    }
}

/// 生成一个随机码（新建空间时用）
pub fn random_code(len: usize) -> String {
    use rand::Rng;
    let len = len.clamp(MIN_LEN, MAX_LEN);
    let mut rng = rand::thread_rng();
    (0..len)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect()
}

/// 把码按 4 字符分组显示，便于口头/手抄
pub fn pretty(code: &str) -> String {
    code.as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).unwrap_or("").to_string())
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_handles_case_and_separators() {
        assert_eq!(normalize("k7m9 xd4b").unwrap(), "K7M9XD4B");
        assert_eq!(normalize("K7M9-XD4B").unwrap(), "K7M9XD4B");
        // 全角输入
        assert_eq!(normalize("Ｋ７Ｍ９ＸＤ４Ｂ").unwrap(), "K7M9XD4B");
        // Crockford 纠错：I/L → 1，O → 0
        assert_eq!(normalize("IOL-K72M").unwrap(), "101K72M");
    }

    #[test]
    fn normalize_rejects_bad_input() {
        assert!(normalize("abc").is_err(), "太短应报错");
        assert!(normalize("K7M9!XD4B").is_err(), "非法字符应报错");
    }

    #[test]
    fn derive_is_deterministic() {
        let a = derive("K7M9-XD4B").unwrap();
        let b = derive("k7m9xd4b").unwrap();
        assert_eq!(a.space_id, b.space_id);
        assert_eq!(a.space_key, b.space_key);
    }

    #[test]
    fn different_codes_differ() {
        let a = derive("K7M9XD4B").unwrap();
        let b = derive("K7M9XD4C").unwrap();
        assert_ne!(a.space_id, b.space_id);
        assert_ne!(a.space_key, b.space_key);
    }

    #[test]
    fn pretty_groups_by_four() {
        assert_eq!(pretty("K7M9XD4B"), "K7M9-XD4B");
    }
}
