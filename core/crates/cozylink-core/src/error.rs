use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("邀请码不合法：{0}")]
    InvalidCode(String),

    #[error("邀请码长度需在 {min}~{max} 之间，当前 {actual}")]
    CodeLength {
        min: usize,
        max: usize,
        actual: usize,
    },

    #[error("密钥派生失败：{0}")]
    Kdf(String),

    #[error("加解密失败：{0}")]
    Crypto(String),

    #[error("数据库错误：{0}")]
    Db(#[from] rusqlite::Error),

    #[error("数据格式错误：{0}")]
    Codec(String),
    /// 对端明确拒绝（附件回源时的 SOURCE_MISSING / HASH_MISMATCH 等）。
    /// 单独一类是因为这些是**给用户看的业务结论**，不该带"数据格式错误"这种内部前缀。
    #[error("{0}")]
    Rejected(String),

    #[error("io 错误：{0}")]
    Io(#[from] std::io::Error),

    #[error("发现服务错误：{0}")]
    Discovery(String),

    #[error("hex 解码失败：{0}")]
    Hex(#[from] hex::FromHexError),
}
