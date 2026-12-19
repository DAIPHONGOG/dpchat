//! Bộ mật mã LINE E2EE Letter Sealing (v1 & v2) thuần Rust:
//! - Sinh cặp khoá X25519 (RFC 7748) cho phiên đăng nhập QR.
//! - Giải mã `e2eeInfo.encryptedKeyChain` khi hoàn tất đăng nhập QR để lưu các thế hệ khoá E2EE.
//! - Mở bọc khoá nhóm `unwrapE2EEGroupSharedKey` (X25519 + AES-256-CBC).
//! - Giải mã tin nhắn chữ/dữ liệu E2EE v2 (AES-256-GCM + AAD) và v1 (AES-256-CBC).
//! - Mã hoá tin nhắn chữ E2EE v2 (AES-256-GCM + AAD) để gửi vào phòng chat bật Letter Sealing.
//! - Giải mã media/ảnh E2EE từ OBS bằng `keyMaterial` (HKDF-SHA256 + HMAC-SHA256 + AES-256-CTR).

use aes::cipher::{block_padding::NoPadding, block_padding::Pkcs7, BlockDecryptMut, KeyIvInit, StreamCipher};
use aes::Aes256;
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::Engine as _;
use curve25519_dalek::montgomery::MontgomeryPoint;
use curve25519_dalek::scalar::Scalar;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};

use crate::thrift::{self, TVal};

type Aes256CbcDec = cbc::Decryptor<Aes256>;
type Aes256Ctr = ctr::Ctr128BE<Aes256>;
type HmacSha256 = Hmac<Sha256>;

const MEDIA_TAG_CHUNK: usize = 128 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct E2eeKeyPair {
    pub key_id: i32,
    pub pub_key: [u8; 32],
    pub priv_key: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct E2eeGroupKey {
    pub key_id: i32,
    pub priv_key: [u8; 32],
}

/// Clamp khoá bí mật X25519 theo chuẩn RFC 7748.
pub fn clamp_x25519(mut key: [u8; 32]) -> [u8; 32] {
    key[0] &= 248;
    key[31] &= 127;
    key[31] |= 64;
    key
}

fn is_clamped(key: &[u8; 32]) -> bool {
    (key[0] & 7) == 0 && (key[31] & 192) == 64
}

/// Sinh cặp khoá X25519 thật `(priv_key, pub_key)` (32 byte mỗi khoá).
pub fn generate_x25519_keypair() -> ([u8; 32], [u8; 32]) {
    let mut raw = [0u8; 32];
    let _ = SystemRandom::new().fill(&mut raw);
    let priv_key = clamp_x25519(raw);
    let pub_key = MontgomeryPoint::mul_base_clamped(priv_key).to_bytes();
    (priv_key, pub_key)
}

/// Tính ECDH X25519 giữa `priv_key` và `pub_key`.
/// Với khoá nhóm cũ chưa clamp (`unclamped = true`), nhân thẳng scalar không clamp giống app LINE.
pub fn x25519_shared_secret(
    priv_key: &[u8; 32],
    pub_key: &[u8; 32],
    unclamped: bool,
) -> [u8; 32] {
    let point = MontgomeryPoint(*pub_key);
    if unclamped && !is_clamped(priv_key) {
        let scalar = Scalar::from_bytes_mod_order(*priv_key);
        (scalar * point).to_bytes()
    } else {
        point.mul_clamped(*priv_key).to_bytes()
    }
}

fn sha256_parts(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    let out = h.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

/// XOR nửa đầu và nửa sau của SHA-256 (32 bytes -> 16 bytes IV theo chuẩn LINE).
fn xor_half_16(buf: &[u8; 32]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = buf[i] ^ buf[i + 16];
    }
    out
}

pub fn generate_aad(
    to: &str,
    from: &str,
    sender_key_id: i32,
    receiver_key_id: i32,
    spec_version: i32,
    content_type: i32,
) -> Vec<u8> {
    let mut aad = Vec::with_capacity(to.len() + from.len() + 16);
    aad.extend_from_slice(to.as_bytes());
    aad.extend_from_slice(from.as_bytes());
    aad.extend_from_slice(&sender_key_id.to_be_bytes());
    aad.extend_from_slice(&receiver_key_id.to_be_bytes());
    aad.extend_from_slice(&spec_version.to_be_bytes());
    aad.extend_from_slice(&content_type.to_be_bytes());
    aad
}

pub fn bytes_to_i32_be(b: &[u8]) -> Option<i32> {
    if b.len() < 4 {
        return None;
    }
    Some(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Giải mã `e2eeInfo.encryptedKeyChain` từ phản hồi `qrCodeLoginV2ForSecure`
/// bằng khoá bí mật X25519 của phiên QR vừa tạo.
pub fn decode_e2ee_keychain(
    peer_pub_b64: &str,
    qr_priv_key: &[u8; 32],
    enc_keychain_b64: &str,
) -> Result<Vec<E2eeKeyPair>, String> {
    let peer_pub_vec = base64::engine::general_purpose::STANDARD
        .decode(peer_pub_b64.trim())
        .map_err(|e| format!("Lỗi base64 publicKey trong e2eeInfo: {e}"))?;
    let peer_pub: [u8; 32] = peer_pub_vec
        .try_into()
        .map_err(|_| "publicKey trong e2eeInfo không đủ 32 bytes".to_string())?;
    let mut cipher_bytes = base64::engine::general_purpose::STANDARD
        .decode(enc_keychain_b64.trim())
        .map_err(|e| format!("Lỗi base64 encryptedKeyChain: {e}"))?;
    if cipher_bytes.is_empty() || cipher_bytes.len() % 16 != 0 {
        return Err(format!(
            "encryptedKeyChain có độ dài không hợp lệ ({} bytes)",
            cipher_bytes.len()
        ));
    }

    let shared = x25519_shared_secret(qr_priv_key, &peer_pub, false);
    let aes_key = sha256_parts(&[&shared, b"Key"]);
    let aes_iv = xor_half_16(&sha256_parts(&[&shared, b"IV"]));

    let plain = Aes256CbcDec::new(&aes_key.into(), &aes_iv.into())
        .decrypt_padded_mut::<NoPadding>(&mut cipher_bytes)
        .map_err(|e| format!("Giải mã AES-256-CBC keychain E2EE thất bại: {e:?}"))?;

    let root = thrift::decode_struct(plain)
        .map_err(|e| format!("Giải mã Thrift Struct keychain E2EE thất bại: {e}"))?;
    let entries = root
        .get(&1)
        .and_then(TVal::as_list)
        .ok_or_else(|| "Keychain E2EE không có danh sách khoá (field 1)".to_string())?;

    let mut out = Vec::new();
    for entry in entries {
        let Some(key_id) = entry.field(2).and_then(TVal::as_i64) else {
            continue;
        };
        let Some(pub_b) = entry.field(4).and_then(TVal::as_bytes) else {
            continue;
        };
        let Some(priv_b) = entry.field(5).and_then(TVal::as_bytes) else {
            continue;
        };
        if pub_b.len() == 32 && priv_b.len() == 32 {
            let mut pub_key = [0u8; 32];
            let mut priv_key = [0u8; 32];
            pub_key.copy_from_slice(pub_b);
            priv_key.copy_from_slice(priv_b);
            out.push(E2eeKeyPair {
                key_id: key_id as i32,
                pub_key,
                priv_key,
            });
        }
    }
    if out.is_empty() {
        return Err("Không trích xuất được cặp khoá E2EE hợp lệ nào từ keychain".into());
    }
    Ok(out)
}

/// Mở bọc khoá dùng chung của nhóm (`E2EEGroupSharedKey.encryptedSharedKey`).
pub fn unwrap_group_shared_key(
    self_priv_key: &[u8; 32],
    creator_pub_key: &[u8; 32],
    encrypted_shared_key: &[u8],
    group_key_id: i32,
) -> Result<E2eeGroupKey, String> {
    let shared = x25519_shared_secret(self_priv_key, creator_pub_key, false);
    let aes_key = sha256_parts(&[&shared, b"Key"]);
    let aes_iv = xor_half_16(&sha256_parts(&[&shared, b"IV"]));

    let mut buf = encrypted_shared_key.to_vec();
    let plain = match Aes256CbcDec::new(&aes_key.into(), &aes_iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
    {
        Ok(p) => p.to_vec(),
        Err(_) => {
            let mut buf2 = encrypted_shared_key.to_vec();
            Aes256CbcDec::new(&aes_key.into(), &aes_iv.into())
                .decrypt_padded_mut::<NoPadding>(&mut buf2)
                .map_err(|e| format!("Giải mã khoá nhóm E2EE thất bại: {e:?}"))?
                .to_vec()
        }
    };
    if plain.len() < 32 {
        return Err(format!("Khoá nhóm E2EE sau giải mã quá ngắn ({} bytes)", plain.len()));
    }
    let mut priv_key = [0u8; 32];
    priv_key.copy_from_slice(&plain[..32]);
    Ok(E2eeGroupKey {
        key_id: group_key_id,
        priv_key,
    })
}

/// Giải mã tin nhắn Letter Sealing v2 (`AES-256-GCM` + AAD).
#[allow(clippy::too_many_arguments)]
pub fn decrypt_message_v2(
    to: &str,
    from: &str,
    chunks: &[Vec<u8>],
    priv_key: &[u8; 32],
    pub_key: &[u8; 32],
    spec_version: i32,
    content_type: i32,
    is_group: bool,
) -> Result<serde_json::Value, String> {
    if chunks.len() < 5 {
        return Err(format!("Số lượng chunks E2EE không đủ ({})", chunks.len()));
    }
    let salt = &chunks[0];
    let ciphertext = &chunks[1];
    let nonce_bytes = &chunks[2];
    let sender_key_id = bytes_to_i32_be(&chunks[3]).ok_or("senderKeyId không hợp lệ")?;
    let receiver_key_id = bytes_to_i32_be(&chunks[4]).ok_or("receiverKeyId không hợp lệ")?;
    if nonce_bytes.len() != 12 {
        return Err(format!("Nonce GCM không đủ 12 bytes ({})", nonce_bytes.len()));
    }
    let aad = generate_aad(to, from, sender_key_id, receiver_key_id, spec_version, content_type);

    // Thử giải mã với shared secret chuẩn (hoặc unclamped trước cho group key cũ)
    let try_once = |unclamped: bool| -> Result<serde_json::Value, String> {
        let shared = x25519_shared_secret(priv_key, pub_key, unclamped);
        let gcm_key = sha256_parts(&[&shared, salt, b"Key"]);
        let cipher = Aes256Gcm::new_from_slice(&gcm_key)
            .map_err(|e| format!("Khởi tạo AES-256-GCM lỗi: {e}"))?;
        let nonce = Nonce::from_slice(nonce_bytes);
        let plain = cipher
            .decrypt(
                nonce,
                Payload {
                    msg: ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| "Xác thực AES-256-GCM E2EE v2 thất bại".to_string())?;
        serde_json::from_slice(&plain)
            .map_err(|e| format!("JSON nội dung E2EE v2 không hợp lệ: {e}"))
    };

    if is_group && !is_clamped(priv_key) {
        try_once(true).or_else(|_| try_once(false))
    } else {
        try_once(false)
    }
}

/// Giải mã tin nhắn Letter Sealing v1 (`AES-256-CBC`).
pub fn decrypt_message_v1(
    chunks: &[Vec<u8>],
    priv_key: &[u8; 32],
    pub_key: &[u8; 32],
    is_group: bool,
) -> Result<serde_json::Value, String> {
    if chunks.len() < 2 {
        return Err("Chunks E2EE v1 quá ngắn".into());
    }
    let salt = &chunks[0];
    let ciphertext = &chunks[1];

    let try_once = |unclamped: bool| -> Result<serde_json::Value, String> {
        let shared = x25519_shared_secret(priv_key, pub_key, unclamped);
        let aes_key = sha256_parts(&[&shared, salt, b"Key"]);
        let aes_iv = xor_half_16(&sha256_parts(&[&shared, salt, b"IV"]));
        let mut buf = ciphertext.clone();
        let plain = match Aes256CbcDec::new(&aes_key.into(), &aes_iv.into())
            .decrypt_padded_mut::<Pkcs7>(&mut buf)
        {
            Ok(p) => p.to_vec(),
            Err(_) => {
                let mut buf2 = ciphertext.clone();
                Aes256CbcDec::new(&aes_key.into(), &aes_iv.into())
                    .decrypt_padded_mut::<NoPadding>(&mut buf2)
                    .map_err(|e| format!("Giải mã AES-256-CBC v1 lỗi: {e:?}"))?
                    .to_vec()
            }
        };
        let trimmed = plain
            .iter()
            .rposition(|&b| b == b'}')
            .map(|end| &plain[..=end])
            .unwrap_or(&plain);
        serde_json::from_slice(trimmed)
            .map_err(|e| format!("JSON nội dung E2EE v1 không hợp lệ: {e}"))
    };

    if is_group && !is_clamped(priv_key) {
        try_once(true).or_else(|_| try_once(false))
    } else {
        try_once(false)
    }
}

/// Mã hoá payload JSON E2EE theo chuẩn Letter Sealing v2 (`AES-256-GCM` + AAD) cho mọi loại nội dung
/// (`content_type`: 0=Text, 1=Image, 2=Video, 3=Audio, 14=File).
#[allow(clippy::too_many_arguments)]
pub fn encrypt_payload_v2(
    sender_key_id: i32,
    receiver_key_id: i32,
    shared_secret: &[u8; 32],
    spec_version: i32,
    content_type: i32,
    payload_json: &str,
    to: &str,
    from: &str,
) -> Result<Vec<Vec<u8>>, String> {
    let rng = SystemRandom::new();
    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; 12];
    rng.fill(&mut salt).map_err(|_| "Lỗi sinh salt ngẫu nhiên")?;
    rng.fill(&mut nonce_bytes)
        .map_err(|_| "Lỗi sinh nonce ngẫu nhiên")?;

    let gcm_key = sha256_parts(&[shared_secret, &salt, b"Key"]);
    let aad = generate_aad(
        to,
        from,
        sender_key_id,
        receiver_key_id,
        spec_version,
        content_type,
    );

    let cipher = Aes256Gcm::new_from_slice(&gcm_key)
        .map_err(|e| format!("Khởi tạo AES-256-GCM lỗi: {e}"))?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: payload_json.as_bytes(),
                aad: &aad,
            },
        )
        .map_err(|_| "Mã hoá AES-256-GCM E2EE v2 thất bại".to_string())?;

    Ok(vec![
        salt.to_vec(),
        ciphertext,
        nonce_bytes.to_vec(),
        sender_key_id.to_be_bytes().to_vec(),
        receiver_key_id.to_be_bytes().to_vec(),
    ])
}

/// Mã hoá tin nhắn chữ theo chuẩn Letter Sealing v2 (`AES-256-GCM` + AAD).
#[allow(clippy::too_many_arguments)]
pub fn encrypt_text_v2(
    sender_key_id: i32,
    receiver_key_id: i32,
    shared_secret: &[u8; 32],
    spec_version: i32,
    text: &str,
    to: &str,
    from: &str,
) -> Result<Vec<Vec<u8>>, String> {
    let payload_json = serde_json::json!({ "text": text }).to_string();
    encrypt_payload_v2(
        sender_key_id,
        receiver_key_id,
        shared_secret,
        spec_version,
        0,
        &payload_json,
        to,
        from,
    )
}

/// Mã hoá tệp media E2EE để tải lên LINE OBS (`emi`/`emv`/`emf`).
/// - `key_material_opt`: truyền `None` để sinh mới 32 byte ngẫu nhiên, hoặc truyền khoá gốc khi mã hoá `__ud-preview`.
/// - `chunked`: bật `true` cho Video (`emv`) để tính HMAC trên nối tiếp SHA-256 từng khối 128 KiB và trả về `chunk_digests` cho `__ud-hash`.
/// Trả về `(key_material_b64, encrypted_with_tag, chunk_digests)`.
pub fn encrypt_media_by_key_material(
    raw_data: &[u8],
    key_material_opt: Option<&[u8]>,
    chunked: bool,
) -> Result<(String, Vec<u8>, Vec<u8>), String> {
    let km: Vec<u8> = if let Some(existing) = key_material_opt {
        existing.to_vec()
    } else {
        let rng = SystemRandom::new();
        let mut buf = [0u8; 32];
        rng.fill(&mut buf)
            .map_err(|_| "Lỗi sinh keyMaterial ngẫu nhiên".to_string())?;
        buf.to_vec()
    };

    let hk = Hkdf::<Sha256>::new(Some(&[]), &km);
    let mut derived = [0u8; 76];
    hk.expand(b"FileEncryption", &mut derived)
        .map_err(|_| "HKDF FileEncryption thất bại".to_string())?;

    let enc_key = &derived[0..32];
    let mac_key = &derived[32..64];
    let mut iv = [0u8; 16];
    iv[..12].copy_from_slice(&derived[64..76]);

    let mut enc_data = raw_data.to_vec();
    let mut cipher = Aes256Ctr::new(enc_key.into(), &iv.into());
    cipher.apply_keystream(&mut enc_data);

    let mut chunk_digests = Vec::new();
    let tag_input: &[u8] = if chunked {
        for chunk in enc_data.chunks(MEDIA_TAG_CHUNK) {
            chunk_digests.extend_from_slice(&sha256_parts(&[chunk]));
        }
        &chunk_digests
    } else {
        &enc_data
    };

    let mut mac = <HmacSha256 as Mac>::new_from_slice(mac_key)
        .map_err(|_| "Khởi tạo HMAC media thất bại".to_string())?;
    mac.update(tag_input);
    let tag = mac.finalize().into_bytes();

    let mut encrypted_with_tag = Vec::with_capacity(enc_data.len() + tag.len());
    encrypted_with_tag.extend_from_slice(&enc_data);
    encrypted_with_tag.extend_from_slice(&tag);

    let key_material_b64 = base64::engine::general_purpose::STANDARD.encode(&km);
    Ok((key_material_b64, encrypted_with_tag, chunk_digests))
}

/// Giải mã ảnh/tệp E2EE tải từ LINE OBS bằng `keyMaterial` (base64):
/// HKDF-SHA256(ikm=keyMaterial, salt="", info="FileEncryption", len=76)
/// -> encKey[0..32], macKey[32..64], nonce[64..76] || [0;4], HMAC-SHA256 + AES-256-CTR.
pub fn decrypt_media_by_key_material(
    raw_data: &[u8],
    key_material_b64: &str,
) -> Result<Vec<u8>, String> {
    if raw_data.len() < 33 {
        return Err("Dữ liệu media E2EE quá ngắn".into());
    }
    let km = base64::engine::general_purpose::STANDARD
        .decode(key_material_b64.trim())
        .map_err(|e| format!("Lỗi base64 keyMaterial: {e}"))?;
    let hk = Hkdf::<Sha256>::new(Some(&[]), &km);
    let mut derived = [0u8; 76];
    hk.expand(b"FileEncryption", &mut derived)
        .map_err(|_| "HKDF FileEncryption thất bại".to_string())?;

    let enc_key = &derived[0..32];
    let mac_key = &derived[32..64];
    let mut iv = [0u8; 16];
    iv[..12].copy_from_slice(&derived[64..76]);

    let enc_data = &raw_data[..raw_data.len() - 32];
    let tag = &raw_data[raw_data.len() - 32..];

    let mut mac_full = <HmacSha256 as Mac>::new_from_slice(mac_key)
        .map_err(|_| "Khởi tạo HMAC thất bại".to_string())?;
    mac_full.update(enc_data);
    let ok_full = mac_full.verify_slice(tag).is_ok();
    if !ok_full {
        // Thử chunked HMAC (video/media chia khối 128KiB)
        let mut digests = Vec::new();
        for chunk in enc_data.chunks(MEDIA_TAG_CHUNK) {
            digests.extend_from_slice(&sha256_parts(&[chunk]));
        }
        let mut mac_chunk = <HmacSha256 as Mac>::new_from_slice(mac_key)
            .map_err(|_| "Khởi tạo HMAC chunked thất bại".to_string())?;
        mac_chunk.update(&digests);
        if mac_chunk.verify_slice(tag).is_err() {
            return Err("Xác thực HMAC media E2EE thất bại (sai keyMaterial hoặc dữ liệu hỏng)".into());
        }
    }

    let mut out = enc_data.to_vec();
    let mut cipher = Aes256Ctr::new(enc_key.into(), &iv.into());
    cipher.apply_keystream(&mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncryptMut;
    use std::collections::BTreeMap;

    type Aes256CbcEnc = cbc::Encryptor<Aes256>;

    #[test]
    fn x25519_keypair_and_ecdh_symmetry() {
        let (priv_a, pub_a) = generate_x25519_keypair();
        let (priv_b, pub_b) = generate_x25519_keypair();
        let sa = x25519_shared_secret(&priv_a, &pub_b, false);
        let sb = x25519_shared_secret(&priv_b, &pub_a, false);
        assert_eq!(sa, sb);
        assert_ne!(sa, [0u8; 32]);
    }

    #[test]
    fn e2ee_v2_encrypt_and_decrypt_roundtrip() {
        let (priv_a, pub_a) = generate_x25519_keypair();
        let (priv_b, pub_b) = generate_x25519_keypair();
        let shared = x25519_shared_secret(&priv_a, &pub_b, false);

        let chunks = encrypt_text_v2(
            1001,
            2002,
            &shared,
            2,
            "Xin chào DPChat E2EE tiếng Việt!",
            "u_receiver",
            "u_sender",
        )
        .expect("encrypt v2");
        assert_eq!(chunks.len(), 5);

        let dec = decrypt_message_v2(
            "u_receiver",
            "u_sender",
            &chunks,
            &priv_b,
            &pub_a,
            2,
            0,
            false,
        )
        .expect("decrypt v2");
        assert_eq!(
            dec.get("text").and_then(|v| v.as_str()),
            Some("Xin chào DPChat E2EE tiếng Việt!")
        );
    }

    #[test]
    fn decode_keychain_and_unwrap_group_key_roundtrip() {
        let (qr_priv, qr_pub) = generate_x25519_keypair();
        let (phone_priv, phone_pub) = generate_x25519_keypair();
        let (self_priv, self_pub) = generate_x25519_keypair();

        // Đóng gói giả lập Thrift Compact Struct của Keychain: field 1 = List<Struct { 2: keyId, 4: pub, 5: priv }>
        let entry = TVal::struct_from([
            (2, TVal::I32(5458379)),
            (4, TVal::Bytes(self_pub.to_vec())),
            (5, TVal::Bytes(self_priv.to_vec())),
        ]);
        let mut root = BTreeMap::new();
        root.insert(1, TVal::List(thrift::CT_STRUCT, vec![entry]));
        let raw_call = thrift::encode_call("x", &root);
        // Bỏ RPC header: 0x82, 0x21, 0x00, 0x01, 'x' (5 bytes đầu)
        let mut raw_struct = raw_call[5..].to_vec();
        // Đệm 0 đến bội của 16 cho NoPadding giống LINE keychain
        while raw_struct.len() % 16 != 0 {
            raw_struct.push(0);
        }

        let shared = x25519_shared_secret(&phone_priv, &qr_pub, false);
        let aes_key = sha256_parts(&[&shared, b"Key"]);
        let aes_iv = xor_half_16(&sha256_parts(&[&shared, b"IV"]));
        let enc_len = raw_struct.len();
        let enc = Aes256CbcEnc::new(&aes_key.into(), &aes_iv.into())
            .encrypt_padded_mut::<NoPadding>(&mut raw_struct, enc_len)
            .unwrap()
            .to_vec();

        let decoded = decode_e2ee_keychain(
            &base64::engine::general_purpose::STANDARD.encode(phone_pub),
            &qr_priv,
            &base64::engine::general_purpose::STANDARD.encode(enc),
        )
        .expect("decode keychain");
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].key_id, 5458379);
        assert_eq!(decoded[0].priv_key, self_priv);
        assert_eq!(decoded[0].pub_key, self_pub);

        // Kiểm thử unwrap_group_shared_key (PKCS7)
        let (grp_priv, _) = generate_x25519_keypair();
        let (creator_priv, creator_pub) = generate_x25519_keypair();
        let g_shared = x25519_shared_secret(&creator_priv, &self_pub, false);
        let g_key = sha256_parts(&[&g_shared, b"Key"]);
        let g_iv = xor_half_16(&sha256_parts(&[&g_shared, b"IV"]));
        let mut g_buf = [0u8; 48];
        g_buf[..32].copy_from_slice(&grp_priv);
        let g_enc = Aes256CbcEnc::new(&g_key.into(), &g_iv.into())
            .encrypt_padded_mut::<Pkcs7>(&mut g_buf, 32)
            .unwrap()
            .to_vec();

        let unwrapped = unwrap_group_shared_key(&self_priv, &creator_pub, &g_enc, 182476042)
            .expect("unwrap group key");
        assert_eq!(unwrapped.key_id, 182476042);
        assert_eq!(unwrapped.priv_key, grp_priv);
    }

    #[test]
    fn decrypt_media_by_key_material_roundtrip() {
        let km = [42u8; 32];
        let km_b64 = base64::engine::general_purpose::STANDARD.encode(km);
        let plain = b"fake-jpeg-image-payload-for-line-e2ee";

        let hk = Hkdf::<Sha256>::new(Some(&[]), &km);
        let mut derived = [0u8; 76];
        hk.expand(b"FileEncryption", &mut derived).unwrap();
        let enc_key = &derived[0..32];
        let mac_key = &derived[32..64];
        let mut iv = [0u8; 16];
        iv[..12].copy_from_slice(&derived[64..76]);

        let mut enc = plain.to_vec();
        let mut cipher = Aes256Ctr::new(enc_key.into(), &iv.into());
        cipher.apply_keystream(&mut enc);
        let mut mac = <HmacSha256 as Mac>::new_from_slice(mac_key).unwrap();
        mac.update(&enc);
        let tag = mac.finalize().into_bytes();
        enc.extend_from_slice(&tag);

        let dec = decrypt_media_by_key_material(&enc, &km_b64).expect("decrypt media");
        assert_eq!(dec, plain);
    }

    #[test]
    fn encrypt_and_decrypt_media_full_and_chunked_roundtrip() {
        let plain: Vec<u8> = (0..300_000).map(|i| (i % 251) as u8).collect();

        // Full HMAC (image / file)
        let (km1, enc1, digests1) =
            encrypt_media_by_key_material(&plain[..4096], None, false).expect("enc full");
        assert!(digests1.is_empty());
        let dec1 = decrypt_media_by_key_material(&enc1, &km1).expect("dec full");
        assert_eq!(dec1, &plain[..4096]);

        // Chunked HMAC (video >= 2 chunks 128KiB)
        let (km2, enc2, digests2) =
            encrypt_media_by_key_material(&plain, None, true).expect("enc chunked");
        assert_eq!(digests2.len(), 3 * 32);
        let dec2 = decrypt_media_by_key_material(&enc2, &km2).expect("dec chunked");
        assert_eq!(dec2, plain);
    }
}
