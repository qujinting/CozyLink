//! 传输层：TLS 1.3 over TCP。
//!
//! 安全模型：**不用 CA，只认指纹**。
//!   - 设备证书自签，密钥就是设备身份本身的 Ed25519 私钥
//!   - 校验方只有一个判据：对端证书 DER 的 BLAKE3 是否等于预期值
//!   - 预期值来自配对（SAS）或"同一空间码"，而不是任何根证书
//!
//! 为什么强制 TLS 1.3：省掉一套 1.2 的签名校验分支，也避免降级协商。

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, SignatureScheme};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{client::TlsStream as ClientTlsStream, server::TlsStream as ServerTlsStream};

use crate::error::{Error, Result};

/// TLS 配置的公开别名：上层不必直接依赖 rustls
pub type ServerCfg = Arc<rustls::ServerConfig>;
pub type ClientCfg = Arc<rustls::ClientConfig>;

/// 证书指纹：BLAKE3(证书 DER)。用于展示与比对，不含密钥材料。
pub type CertFingerprint = [u8; 32];

pub fn fingerprint_of(cert_der: &[u8]) -> CertFingerprint {
    *blake3::hash(cert_der).as_bytes()
}

/// 对端信任判据
#[derive(Clone, Debug)]
pub enum PeerPin {
    /// 只接受这个指纹（生产路径）
    Fingerprint(CertFingerprint),
    /// 接受"证书里那把公钥推导出的 device_id 等于它"的证书。
    ///
    /// 这是 mDNS 自动发现用的判据：广播里能拿到对端 device_id，但拿不到指纹。
    /// 安全性等价——没有私钥就伪造不出同 device_id 的证书；差别只是多一次 DER 解析。
    DeviceId([u8; 8]),
    /// 接受任何证书，仅用于本机回环调试，会在日志里大声警告
    InsecureAny,
}

impl PeerPin {
    fn check(&self, cert_der: &[u8]) -> std::result::Result<(), rustls::Error> {
        match self {
            PeerPin::InsecureAny => Ok(()),
            PeerPin::Fingerprint(expect) => {
                let got = fingerprint_of(cert_der);
                if &got == expect {
                    Ok(())
                } else {
                    Err(rustls::Error::InvalidCertificate(
                        rustls::CertificateError::ApplicationVerificationFailure,
                    ))
                }
            }
            PeerPin::DeviceId(expect) => {
                let spki = extract_spki(cert_der).ok_or(rustls::Error::InvalidCertificate(
                    rustls::CertificateError::BadEncoding,
                ))?;
                let id = device_id_of_pubkey(&spki);
                if &id == expect {
                    Ok(())
                } else {
                    Err(rustls::Error::InvalidCertificate(
                        rustls::CertificateError::ApplicationVerificationFailure,
                    ))
                }
            }
        }
    }
}

/// device_id = BLAKE3(公钥)[0..8]，与 [`crate::crypto::DeviceIdentity::device_id`] 同一规则
pub fn device_id_of_pubkey(pubkey: &[u8; 32]) -> [u8; 8] {
    let h = blake3::hash(pubkey);
    let mut id = [0u8; 8];
    id.copy_from_slice(&h.as_bytes()[..8]);
    id
}

/// 设备在传输层用的身份：自签证书 + 对应私钥
pub struct TlsIdentity {
    pub device_id: [u8; 8],
    cert_der: CertificateDer<'static>,
    key_der: PrivateKeyDer<'static>,
}

impl TlsIdentity {
    /// 由种子（即设备 Ed25519 私钥）构造自签证书。
    /// Ed25519 的 PKCS#8 结构固定为 16 字节前缀 + 32 字节种子（RFC 8410）。
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self> {
        let pkcs8 = ed25519_pkcs8(seed);
        let key_der_in = rustls::pki_types::PrivatePkcs8KeyDer::from(pkcs8);
        let key_pair =
            rcgen::KeyPair::from_pkcs8_der_and_sign_algo(&key_der_in, &rcgen::PKCS_ED25519)
                .map_err(|e| Error::Crypto(format!("构造 TLS 私钥失败：{e}")))?;

        let mut params = rcgen::CertificateParams::new(vec!["cozylink.local".to_string()])
            .map_err(|e| Error::Crypto(format!("证书参数失败：{e}")))?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "CozyLink Device");
        // 有效期给足：局域网场景没有续期机制，过期即失联
        params.not_before = rcgen::date_time_ymd(2024, 1, 1);
        params.not_after = rcgen::date_time_ymd(2099, 1, 1);

        let cert = params
            .self_signed(&key_pair)
            .map_err(|e| Error::Crypto(format!("自签失败：{e}")))?;

        let cert_der = cert.der().clone();
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pair.serialize_der()));

        // device_id 与证书同源：都来自这把 Ed25519 公钥
        let pubkey = key_pair.public_key_raw().to_vec();
        let mut pk = [0u8; 32];
        pk.copy_from_slice(&pubkey);
        let device_id = device_id_of_pubkey(&pk);

        Ok(Self {
            device_id,
            cert_der,
            key_der,
        })
    }

    pub fn generate() -> Result<Self> {
        use rand::RngCore;
        let mut seed = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut seed);
        Self::from_seed(&seed)
    }

    pub fn fingerprint(&self) -> CertFingerprint {
        fingerprint_of(self.cert_der.as_ref())
    }

    pub fn fingerprint_hex(&self) -> String {
        hex::encode(&self.fingerprint()[..8])
    }

    /// 服务端配置：要求客户端出示证书，并按其指纹校验
    pub fn server_config(&self, pin: PeerPin) -> Result<Arc<rustls::ServerConfig>> {
        let provider = rustls::crypto::aws_lc_rs::default_provider();

        let cfg = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| Error::Crypto(format!("TLS 配置失败：{e}")))?
            .with_client_cert_verifier(Arc::new(PinnedClientVerifier { pin }))
            .with_single_cert(vec![self.cert_der.clone()], self.key_der.clone_key())
            .map_err(|e| Error::Crypto(format!("服务端证书装载失败：{e}")))?;

        Ok(Arc::new(cfg))
    }

    /// 客户端配置：用指纹校验服务端，同时出示自己的证书
    pub fn client_config(&self, pin: PeerPin) -> Result<Arc<rustls::ClientConfig>> {
        let provider = rustls::crypto::aws_lc_rs::default_provider();

        let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| Error::Crypto(format!("TLS 配置失败：{e}")))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedServerVerifier { pin }))
            .with_client_auth_cert(vec![self.cert_der.clone()], self.key_der.clone_key())
            .map_err(|e| Error::Crypto(format!("客户端证书装载失败：{e}")))?;

        Ok(Arc::new(cfg))
    }
}

/// Ed25519 私钥的 PKCS#8 编码（固定 48 字节）
fn ed25519_pkcs8(seed: &[u8; 32]) -> Vec<u8> {
    const PREFIX: [u8; 16] = [
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    let mut v = Vec::with_capacity(48);
    v.extend_from_slice(&PREFIX);
    v.extend_from_slice(seed);
    v
}

// ---------------------------------------------------------------- 校验器

#[derive(Debug)]
struct PinnedServerVerifier {
    pin: PeerPin,
}

impl ServerCertVerifier for PinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        self.pin.check(end_entity.as_ref())?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

#[derive(Debug)]
struct PinnedClientVerifier {
    pin: PeerPin,
}

impl ClientCertVerifier for PinnedClientVerifier {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> std::result::Result<ClientCertVerified, rustls::Error> {
        self.pin.check(end_entity.as_ref())?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// TLS 1.3 握手签名校验：证书是自签的，这里只验"证书确实由自己的私钥签出"，
/// 身份归属由指纹 pin 保证。
fn verify_tls13(
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
    if dss.scheme != SignatureScheme::ED25519 {
        return Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ));
    }
    let spki = extract_spki(cert.as_ref()).ok_or(rustls::Error::InvalidCertificate(
        rustls::CertificateError::BadEncoding,
    ))?;
    if crate::crypto::verify(&spki, message, dss.signature()) {
        Ok(HandshakeSignatureValid::assertion())
    } else {
        Err(rustls::Error::InvalidCertificate(
            rustls::CertificateError::BadSignature,
        ))
    }
}

/// 从自签证书里取出 Ed25519 公钥。
///
/// 用 x509-parser 而不是手写扫描：证书结构一旦有扩展字段，
/// 靠字节模式匹配就可能匹配到错误位置。这里取错会直接导致握手失败（安全侧失败）。
fn extract_spki(der: &[u8]) -> Option<[u8; 32]> {
    use x509_parser::prelude::*;
    let (_, cert) = X509Certificate::from_der(der).ok()?;
    let raw = cert.tbs_certificate.subject_pki.subject_public_key.data;
    let raw = raw.as_ref();
    if raw.len() != 32 {
        return None;
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(raw);
    Some(out)
}

// ---------------------------------------------------------------- 建连

pub async fn accept(
    listener: &TcpListener,
    cfg: Arc<rustls::ServerConfig>,
) -> Result<ServerTlsStream<TcpStream>> {
    let (sock, _addr) = listener.accept().await?;
    accept_stream(sock, cfg).await
}

/// 对已经 accept 的连接做 TLS 握手（监听循环里每个连接各起一个任务时用这个）
pub async fn accept_stream(
    sock: TcpStream,
    cfg: Arc<rustls::ServerConfig>,
) -> Result<ServerTlsStream<TcpStream>> {
    sock.set_nodelay(true).ok();
    let acceptor = tokio_rustls::TlsAcceptor::from(cfg);
    let tls = tokio::time::timeout(std::time::Duration::from_secs(10), acceptor.accept(sock))
        .await
        .map_err(|_| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "TLS 握手超时",
            ))
        })?
        .map_err(|e| Error::Crypto(format!("TLS 握手失败：{e}")))?;
    Ok(tls)
}

pub async fn connect(
    addr: &str,
    cfg: Arc<rustls::ClientConfig>,
) -> Result<ClientTlsStream<TcpStream>> {
    let sock = tokio::time::timeout(std::time::Duration::from_secs(5), TcpStream::connect(addr))
        .await
        .map_err(|_| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "连接超时",
            ))
        })??;
    sock.set_nodelay(true).ok();

    let name = ServerName::try_from("cozylink.local").expect("固定常量");
    let connector = tokio_rustls::TlsConnector::from(cfg);
    let tls = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        connector.connect(name, sock),
    )
    .await
    .map_err(|_| {
        Error::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "TLS 握手超时",
        ))
    })?
    .map_err(|e| Error::Crypto(format!("TLS 握手失败：{e}")))?;
    Ok(tls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::DeviceIdentity;

    #[test]
    fn cert_and_device_id_share_one_key() {
        let id = DeviceIdentity::generate();
        let tls = TlsIdentity::from_seed(&id.seed()).unwrap();
        assert_eq!(tls.device_id, id.device_id(), "证书身份必须等于设备身份");
    }

    #[test]
    fn spki_extraction_matches_public_key() {
        let id = DeviceIdentity::generate();
        let tls = TlsIdentity::from_seed(&id.seed()).unwrap();
        let spki = extract_spki(tls.cert_der.as_ref()).expect("应能取出 SPKI");
        assert_eq!(spki, id.public_key());
    }

    #[test]
    fn fingerprint_is_stable() {
        let id = DeviceIdentity::generate();
        let a = TlsIdentity::from_seed(&id.seed()).unwrap();
        let b = TlsIdentity::from_seed(&id.seed()).unwrap();
        assert_eq!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn device_id_pin_accepts_only_the_right_one() {
        let a = TlsIdentity::generate().unwrap();
        let b = TlsIdentity::generate().unwrap();

        assert!(PeerPin::DeviceId(b.device_id)
            .check(b.cert_der.as_ref())
            .is_ok());
        assert!(
            PeerPin::DeviceId(b.device_id)
                .check(a.cert_der.as_ref())
                .is_err(),
            "别的设备的证书必须被拒"
        );
        assert_eq!(b.device_id.len(), 8);
    }

    #[tokio::test]
    async fn handshake_with_matching_pin() {
        let a = TlsIdentity::generate().unwrap();
        let b = TlsIdentity::generate().unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        // 双方互相 pin 对方指纹，模拟已完成配对
        let server_cfg = a
            .server_config(PeerPin::Fingerprint(b.fingerprint()))
            .unwrap();
        let client_cfg = b
            .client_config(PeerPin::Fingerprint(a.fingerprint()))
            .unwrap();

        let srv = tokio::spawn(async move {
            let mut s = accept(&listener, server_cfg).await.unwrap();
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buf = [0u8; 5];
            s.read_exact(&mut buf).await.unwrap();
            s.write_all(&buf).await.unwrap();
        });

        let mut c = connect(&addr, client_cfg).await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        c.write_all(b"hello").await.unwrap();
        let mut buf = [0u8; 5];
        c.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hello");
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn handshake_rejected_on_wrong_pin() {
        let a = TlsIdentity::generate().unwrap();
        let b = TlsIdentity::generate().unwrap();
        let other = TlsIdentity::generate().unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        // 服务端只信任 b 的指纹，连上来的是 other
        let server_cfg = a
            .server_config(PeerPin::Fingerprint(b.fingerprint()))
            .unwrap();
        let attacker_cfg = other
            .client_config(PeerPin::Fingerprint(a.fingerprint()))
            .unwrap();

        let srv = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            // 注意 TLS 1.3 语义：客户端可能在收到 alert 前就认为握手完成，
            // 因此服务端必须自己读一次，才会触发对客户端证书的拒绝。
            match accept(&listener, server_cfg).await {
                Ok(mut s) => {
                    let mut buf = [0u8; 4];
                    matches!(s.read_exact(&mut buf).await, Err(_))
                }
                Err(_) => true,
            }
        });

        let client = connect(&addr, attacker_cfg).await;
        let exchanged = match client {
            Ok(mut c) => {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let wrote = c.write_all(b"ping").await.is_ok();
                let mut buf = [0u8; 4];
                let read =
                    tokio::time::timeout(std::time::Duration::from_secs(2), c.read_exact(&mut buf))
                        .await;
                wrote && matches!(read, Ok(Ok(_)))
            }
            Err(_) => false,
        };

        assert!(!exchanged, "指纹不匹配时不应完成一次有效往返");
        assert!(srv.await.unwrap(), "服务端必须拒绝该客户端证书");
    }
}
