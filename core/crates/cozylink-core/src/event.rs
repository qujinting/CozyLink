//! 事件构造与规范化编码。
//!
//! 事件是唯一事实来源。`id` 由规范化字节算出，**必须**包含密文，
//! 否则同一明文在不同空间会得到相同 id。

use prost::Message;

use crate::crypto::{self, DeviceIdentity};
use crate::error::{Error, Result};
use crate::proto::v1::{Event, EventType, MsgPayload, MsgText};

/// 规范化编码的版本前缀，改动编码规则时必须同时改这里
const CANON_TAG: &[u8] = b"czl/ev/v1";

fn push_field(buf: &mut Vec<u8>, v: &[u8]) {
    buf.extend_from_slice(&(v.len() as u32).to_be_bytes());
    buf.extend_from_slice(v);
}

/// 参与签名的规范化字节。字段顺序固定，禁止随意调整。
pub fn canonical(
    space_id: &[u8],
    segment_id: &[u8],
    author_device: &[u8],
    author_home: &[u8],
    lamport: u64,
    ts_ms: i64,
    etype: i32,
    ciphertext: &[u8],
    nonce: &[u8],
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(128 + ciphertext.len());
    buf.extend_from_slice(CANON_TAG);
    push_field(&mut buf, space_id);
    push_field(&mut buf, segment_id);
    push_field(&mut buf, author_device);
    push_field(&mut buf, author_home);
    buf.extend_from_slice(&lamport.to_be_bytes());
    buf.extend_from_slice(&ts_ms.to_be_bytes());
    buf.extend_from_slice(&etype.to_be_bytes());
    push_field(&mut buf, ciphertext);
    push_field(&mut buf, nonce);
    buf
}

pub fn event_id(canon: &[u8]) -> [u8; 16] {
    let h = blake3::hash(canon);
    let mut id = [0u8; 16];
    id.copy_from_slice(&h.as_bytes()[..16]);
    id
}

/// 构造事件所需的一切
pub struct EventDraft<'a> {
    pub space_id: &'a [u8],
    pub segment_id: &'a [u8],
    pub home_id: &'a [u8],
    pub lamport: u64,
    pub ts_ms: i64,
    pub etype: EventType,
    pub payload: MsgPayload,
    pub parents: Vec<Vec<u8>>,
}

/// 加密 payload → 计算 id → 签名 → 产出可入库的事件
pub fn build(space_key: &[u8; 32], ident: &DeviceIdentity, d: EventDraft<'_>) -> Result<Event> {
    if d.space_id.is_empty() {
        return Err(Error::Codec("space_id 不能为空".into()));
    }
    if d.segment_id.is_empty() {
        return Err(Error::Codec("segment_id 不能为空".into()));
    }

    let plain = d.payload.encode_to_vec();
    // aad 绑定空间：同一个 payload 换到别的空间必然解密失败
    let (ct, nonce) = crypto::encrypt(space_key, &plain, d.space_id)?;

    let device_id = ident.device_id();
    let etype = d.etype as i32;
    let canon = canonical(
        d.space_id,
        d.segment_id,
        &device_id,
        d.home_id,
        d.lamport,
        d.ts_ms,
        etype,
        &ct,
        &nonce,
    );
    let id = event_id(&canon);
    let sig = ident.sign(&canon);

    Ok(Event {
        id: id.to_vec(),
        space_id: d.space_id.to_vec(),
        segment_id: d.segment_id.to_vec(),
        author_device: device_id.to_vec(),
        author_home: d.home_id.to_vec(),
        lamport: d.lamport,
        parents: d.parents,
        r#type: etype,
        payload: ct,
        nonce,
        sig,
        ts_ms: d.ts_ms,
    })
}

/// 解密并解析 payload
pub fn open_payload(space_key: &[u8; 32], ev: &Event) -> Result<MsgPayload> {
    let plain = crypto::decrypt(space_key, &ev.payload, &ev.nonce, &ev.space_id)?;
    MsgPayload::decode(&plain[..]).map_err(|e| Error::Codec(format!("payload 解析失败：{e}")))
}

/// 校验事件自洽性：id 与签名都对得上
pub fn verify_event(ev: &Event, author_pubkey: &[u8]) -> bool {
    let canon = canonical(
        &ev.space_id,
        &ev.segment_id,
        &ev.author_device,
        &ev.author_home,
        ev.lamport,
        ev.ts_ms,
        ev.r#type,
        &ev.payload,
        &ev.nonce,
    );
    if event_id(&canon).to_vec() != ev.id {
        return false;
    }
    crypto::verify(author_pubkey, &canon, &ev.sig)
}

/// 便捷构造：纯文本消息
pub fn text_payload(body: &str, reply_to: Option<Vec<u8>>) -> MsgPayload {
    MsgPayload {
        body: Some(crate::proto::v1::msg_payload::Body::Text(MsgText {
            body: body.to_string(),
            reply_to: reply_to.unwrap_or_default(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::space::derive;

    fn draft<'a>(space: &'a [u8], seg: &'a [u8], home: &'a [u8]) -> EventDraft<'a> {
        EventDraft {
            space_id: space,
            segment_id: seg,
            home_id: home,
            lamport: 1,
            ts_ms: 1_700_000_000_000,
            etype: EventType::EventMessage,
            payload: text_payload("今晚吃火锅", None),
            parents: vec![],
        }
    }

    #[test]
    fn build_then_open_roundtrip() {
        let s = derive("K7M9XD4B").unwrap();
        let ident = DeviceIdentity::generate();
        let home = [9u8; 8];
        let ev = build(&s.space_key, &ident, draft(&s.space_id, b"seg-1", &home)).unwrap();

        let payload = open_payload(&s.space_key, &ev).unwrap();
        match payload.body.unwrap() {
            crate::proto::v1::msg_payload::Body::Text(t) => assert_eq!(t.body, "今晚吃火锅"),
            _ => panic!("类型不对"),
        }

        // 换空间密钥必然解不开（aad 也绑定 space_id）
        let other = derive("K7M9XD4C").unwrap();
        assert!(open_payload(&other.space_key, &ev).is_err());
    }

    #[test]
    fn event_is_signed_and_verifiable() {
        let s = derive("K7M9XD4B").unwrap();
        let ident = DeviceIdentity::generate();
        let ev = build(
            &s.space_key,
            &ident,
            draft(&s.space_id, b"seg-1", b"home0001"),
        )
        .unwrap();
        assert!(verify_event(&ev, &ident.public_key()));

        // 篡改一个字节必须失败
        let mut bad = ev.clone();
        bad.payload[0] ^= 0xFF;
        assert!(!verify_event(&bad, &ident.public_key()));
    }
}
