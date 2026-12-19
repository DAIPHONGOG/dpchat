//! Build script cho `telegram-app`:
//! - Đọc tùy chọn `DPCHAT_TG_API_ID` và `DPCHAT_TG_API_HASH` từ biến môi trường lúc build (ngoài Git).
//! - Xáo trộn XOR các byte trước khi ghi vào `$OUT_DIR/embedded_tg_api.rs` để không lộ chuỗi thô trong binary.
//! - Khi build không có biến môi trường (dev/CI), tự sinh cấu hình rỗng (`HAS_EMBEDDED_TG_API = false`) nên không lỗi.

use std::env;
use std::fs;
use std::path::PathBuf;

fn derive_xor_key(api_id: u32) -> [u8; 16] {
    let mut state: u64 = (api_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD9C4_A71E_5B38_2F61;
    let mut key = [0u8; 16];
    for chunk in key.chunks_exact_mut(8) {
        // SplitMix64 nhẹ để tạo khoá xáo trộn cố định theo api_id
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        chunk.copy_from_slice(&z.to_le_bytes());
    }
    key
}

fn main() {
    println!("cargo:rerun-if-env-changed=DPCHAT_TG_API_ID");
    println!("cargo:rerun-if-env-changed=DPCHAT_TG_API_HASH");
    println!("cargo:rerun-if-env-changed=DPCHAT_APP_VERSION");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR phải tồn tại khi chạy build.rs"));
    let out_file = out_dir.join("embedded_tg_api.rs");

    let parsed_id = env::var("DPCHAT_TG_API_ID")
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .filter(|&id| id > 0);
    let parsed_hash = env::var("DPCHAT_TG_API_HASH")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| s.len() >= 16 && s.is_ascii());

    let generated = if let (Some(api_id), Some(api_hash)) = (parsed_id, parsed_hash) {
        let key = derive_xor_key(api_id as u32);
        let id_mask = u32::from_le_bytes([key[0], key[5], key[10], key[15]]) ^ 0x5A3C_96E1;
        let masked_id = (api_id as u32) ^ id_mask;
        let obf_bytes: Vec<u8> = api_hash
            .as_bytes()
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ key[i % key.len()] ^ ((i as u8).wrapping_mul(37)))
            .collect();

        let key_lit = key
            .iter()
            .map(|b| format!("0x{b:02x}"))
            .collect::<Vec<_>>()
            .join(", ");
        let hash_lit = obf_bytes
            .iter()
            .map(|b| format!("0x{b:02x}"))
            .collect::<Vec<_>>()
            .join(", ");

        format!(
            "pub(crate) const HAS_EMBEDDED_TG_API: bool = true;\n\
             pub(crate) const EMBEDDED_TG_API_MASKED_ID: u32 = 0x{masked_id:08x};\n\
             pub(crate) const EMBEDDED_TG_API_XOR_KEY: [u8; 16] = [{key_lit}];\n\
             pub(crate) const EMBEDDED_TG_API_HASH_OBF: &[u8] = &[{hash_lit}];\n"
        )
    } else {
        "pub(crate) const HAS_EMBEDDED_TG_API: bool = false;\n\
         pub(crate) const EMBEDDED_TG_API_MASKED_ID: u32 = 0;\n\
         pub(crate) const EMBEDDED_TG_API_XOR_KEY: [u8; 16] = [0; 16];\n\
         pub(crate) const EMBEDDED_TG_API_HASH_OBF: &[u8] = &[];\n"
            .to_string()
    };

    fs::write(&out_file, generated).expect("ghi embedded_tg_api.rs vào OUT_DIR");
}
