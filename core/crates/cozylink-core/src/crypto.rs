//! 设备身份与事件加解密。
//!
//! 两层加密：
//!   1. 传输层 TLS（证书指纹 = device_id），在 transport 模块实现
//!   2. 应用层 XChaCha20-Poly1305，密钥来自邀请码派生
//!
//! 应用层必须有：否则换设备/离线补发的历史无法保证只有持码者能读。

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

use crate::error::{Error, Result};

pub const NONCE_LEN: usize = 24;

/// 设备身份：Ed25519 密钥对。私钥应存系统安全存储（后续接 DPAPI / Keystore）
pub struct DeviceIdentity {
    signing: SigningKey,
}

impl DeviceIdentity {
    /// 从 32 字节种子恢复（持久化路径）
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self {
            signing: SigningKey::from_bytes(seed),
        }
    }

    /// 生成新身份（首次启动）
    pub fn generate() -> Self {
        use rand::RngCore;
        let mut seed = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut seed);
        Self::from_seed(&seed)
    }

    pub fn seed(&self) -> [u8; 32] {
        self.signing.to_bytes()
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    /// device_id = BLAKE3(pubkey)[0..8]
    pub fn device_id(&self) -> [u8; 8] {
        let h = blake3::hash(&self.public_key());
        let mut id = [0u8; 8];
        id.copy_from_slice(&h.as_bytes()[..8]);
        id
    }

    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.signing.sign(msg).to_bytes().to_vec()
    }
}

/// 验证事件签名。pubkey 来自设备证书，不来自事件自身。
pub fn verify(pubkey: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let Ok(pk) = <[u8; 32]>::try_from(pubkey) else {
        return false;
    };
    let Ok(vk) = VerifyingKey::from_bytes(&pk) else {
        return false;
    };
    let Ok(sig) = Signature::from_slice(sig) else {
        return false;
    };
    vk.verify_strict(msg, &sig).is_ok()
}

/// 加密：返回 (密文, nonce)。aad 绑定 space_id，防止跨空间重放。
pub fn encrypt(key: &[u8; 32], plaintext: &[u8], aad: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    use rand::RngCore;
    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|e| Error::Crypto(format!("初始化失败：{e}")))?;

    let mut nonce_bytes = [0u8; NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = XNonce::from_slice(&nonce_bytes);

    let ct = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|e| Error::Crypto(format!("加密失败：{e}")))?;

    Ok((ct, nonce_bytes.to_vec()))
}

pub fn decrypt(key: &[u8; 32], ciphertext: &[u8], nonce: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    if nonce.len() != NONCE_LEN {
        return Err(Error::Crypto("nonce 长度错误".into()));
    }
    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|e| Error::Crypto(format!("初始化失败：{e}")))?;

    cipher
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| Error::Crypto("解密失败：密钥不匹配或数据被篡改".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypt_decrypt_roundtrip() {
        let key = [7u8; 32];
        let (ct, nonce) = encrypt(&key, b"hello", b"space").unwrap();
        assert_ne!(&ct[..5], b"hello");
        let pt = decrypt(&key, &ct, &nonce, b"space").unwrap();
        assert_eq!(pt, b"hello");
    }

    #[test]
    fn wrong_aad_fails() {
        let key = [7u8; 32];
        let (ct, nonce) = encrypt(&key, b"hello", b"space-a").unwrap();
        assert!(decrypt(&key, &ct, &nonce, b"space-b").is_err());
    }

    #[test]
    fn sign_verify_roundtrip() {
        let id = DeviceIdentity::generate();
        let msg = b"canonical-bytes";
        let sig = id.sign(msg);
        assert!(verify(&id.public_key(), msg, &sig));
        assert!(!verify(&id.public_key(), b"other", &sig));
    }
}
