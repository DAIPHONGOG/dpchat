//! Bộ mã hoá & giải mã Apache Thrift Compact Protocol (TCompactProtocol — protocol_id 0x82)
//! viết thuần Rust cho giao tiếp trực tiếp với máy chủ LINE (`https://legy.line-apps.com`).

use std::collections::BTreeMap;

/// Giá trị một trường trong cấu trúc Thrift Compact.
#[derive(Clone, Debug, PartialEq)]
pub enum TVal {
    Bool(bool),
    I8(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    Double(f64),
    Bytes(Vec<u8>),
    Str(String),
    Struct(BTreeMap<i16, TVal>),
    List(u8, Vec<TVal>),
    Set(u8, Vec<TVal>),
    Map(u8, u8, Vec<(TVal, TVal)>),
}

// Mã kiểu phần tử trong Compact Protocol
pub const CT_STOP: u8 = 0;
pub const CT_BOOL_TRUE: u8 = 1;
pub const CT_BOOL_FALSE: u8 = 2;
pub const CT_BYTE: u8 = 3;
pub const CT_I16: u8 = 4;
pub const CT_I32: u8 = 5;
pub const CT_I64: u8 = 6;
pub const CT_DOUBLE: u8 = 7;
pub const CT_BINARY: u8 = 8;
pub const CT_LIST: u8 = 9;
pub const CT_SET: u8 = 10;
pub const CT_MAP: u8 = 11;
pub const CT_STRUCT: u8 = 12;

impl TVal {
    pub fn struct_from(fields: impl IntoIterator<Item = (i16, TVal)>) -> Self {
        TVal::Struct(fields.into_iter().collect())
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            TVal::Str(s) => Some(s.as_str()),
            TVal::Bytes(b) => std::str::from_utf8(b).ok(),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            TVal::Bytes(b) => Some(b.as_slice()),
            TVal::Str(s) => Some(s.as_bytes()),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            TVal::I8(v) => Some(*v as i64),
            TVal::I16(v) => Some(*v as i64),
            TVal::I32(v) => Some(*v as i64),
            TVal::I64(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            TVal::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_struct(&self) -> Option<&BTreeMap<i16, TVal>> {
        match self {
            TVal::Struct(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[TVal]> {
        match self {
            TVal::List(_, v) | TVal::Set(_, v) => Some(v.as_slice()),
            _ => None,
        }
    }

    pub fn field(&self, id: i16) -> Option<&TVal> {
        self.as_struct()?.get(&id)
    }
}

/// Đóng gói một lời gọi RPC Thrift Compact (`CALL`, seq_id = 0).
pub fn encode_call(method: &str, args: &BTreeMap<i16, TVal>) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    // Protocol ID (0x82) + (MessageType::CALL=1 << 5 | Version=1) = 0x21
    out.push(0x82);
    out.push(0x21);
    write_varint_u32(&mut out, 0); // seq_id = 0
    write_varint_u32(&mut out, method.len() as u32);
    out.extend_from_slice(method.as_bytes());
    write_struct(&mut out, args);
    out
}

/// Giải mã phản hồi RPC Thrift Compact (`REPLY` / `EXCEPTION`).
/// Trả về `(method_name, msg_type, body_fields)`.
pub fn decode_reply(data: &[u8]) -> Result<(String, u8, BTreeMap<i16, TVal>), String> {
    if data.len() < 4 {
        return Err(format!("Phản hồi Thrift quá ngắn ({} bytes)", data.len()));
    }
    let mut pos = 0usize;
    let proto = data[pos];
    pos += 1;
    if proto != 0x82 {
        return Err(format!("Không phải Thrift Compact (header=0x{proto:02x})"));
    }
    let ver_type = data[pos];
    pos += 1;
    let msg_type = (ver_type >> 5) & 0x07;
    let _seq_id = read_varint_u32(data, &mut pos)?;
    let name_len = read_varint_u32(data, &mut pos)? as usize;
    if pos + name_len > data.len() {
        return Err("Tên hàm phản hồi Thrift vượt quá độ dài buffer".into());
    }
    let method = String::from_utf8_lossy(&data[pos..pos + name_len]).to_string();
    pos += name_len;
    let body = read_struct(data, &mut pos)?;
    Ok((method, msg_type, body))
}

/// Giải mã một cấu trúc Thrift Compact thuần (không có RPC header — dùng cho E2EE Keychain).
pub fn decode_struct(data: &[u8]) -> Result<BTreeMap<i16, TVal>, String> {
    let mut pos = 0usize;
    read_struct(data, &mut pos)
}

fn write_varint_u32(out: &mut Vec<u8>, mut n: u32) {
    loop {
        if (n & !0x7f) == 0 {
            out.push(n as u8);
            return;
        }
        out.push(((n & 0x7f) as u8) | 0x80);
        n >>= 7;
    }
}

fn write_varint_u64(out: &mut Vec<u8>, mut n: u64) {
    loop {
        if (n & !0x7f) == 0 {
            out.push(n as u8);
            return;
        }
        out.push(((n & 0x7f) as u8) | 0x80);
        n >>= 7;
    }
}

fn zigzag_i32(n: i32) -> u32 {
    ((n << 1) ^ (n >> 31)) as u32
}

fn zigzag_i64(n: i64) -> u64 {
    ((n << 1) ^ (n >> 63)) as u64
}

fn unzigzag_i32(n: u32) -> i32 {
    ((n >> 1) as i32) ^ -((n & 1) as i32)
}

fn unzigzag_i64(n: u64) -> i64 {
    ((n >> 1) as i64) ^ -((n & 1) as i64)
}

fn field_compact_type(v: &TVal) -> u8 {
    match v {
        TVal::Bool(true) => CT_BOOL_TRUE,
        TVal::Bool(false) => CT_BOOL_FALSE,
        TVal::I8(_) => CT_BYTE,
        TVal::I16(_) => CT_I16,
        TVal::I32(_) => CT_I32,
        TVal::I64(_) => CT_I64,
        TVal::Double(_) => CT_DOUBLE,
        TVal::Bytes(_) | TVal::Str(_) => CT_BINARY,
        TVal::List(_, _) => CT_LIST,
        TVal::Set(_, _) => CT_SET,
        TVal::Map(_, _, _) => CT_MAP,
        TVal::Struct(_) => CT_STRUCT,
    }
}

fn write_struct(out: &mut Vec<u8>, fields: &BTreeMap<i16, TVal>) {
    let mut last_id: i16 = 0;
    for (&fid, val) in fields {
        let ct = field_compact_type(val);
        let delta = fid - last_id;
        if delta > 0 && delta <= 15 {
            out.push(((delta as u8) << 4) | (ct & 0x0f));
        } else {
            out.push(ct & 0x0f);
            write_varint_u32(out, zigzag_i32(fid as i32));
        }
        last_id = fid;
        if !matches!(val, TVal::Bool(_)) {
            write_value(out, val);
        }
    }
    out.push(CT_STOP);
}

fn write_value(out: &mut Vec<u8>, val: &TVal) {
    match val {
        TVal::Bool(b) => out.push(if *b { 1 } else { 0 }),
        TVal::I8(v) => out.push(*v as u8),
        TVal::I16(v) => write_varint_u32(out, zigzag_i32(*v as i32)),
        TVal::I32(v) => write_varint_u32(out, zigzag_i32(*v)),
        TVal::I64(v) => write_varint_u64(out, zigzag_i64(*v)),
        TVal::Double(v) => out.extend_from_slice(&v.to_le_bytes()),
        TVal::Bytes(b) => {
            write_varint_u32(out, b.len() as u32);
            out.extend_from_slice(b);
        }
        TVal::Str(s) => {
            write_varint_u32(out, s.len() as u32);
            out.extend_from_slice(s.as_bytes());
        }
        TVal::Struct(m) => write_struct(out, m),
        TVal::List(elem_t, items) | TVal::Set(elem_t, items) => {
            let n = items.len();
            if n < 15 {
                out.push(((n as u8) << 4) | (elem_t & 0x0f));
            } else {
                out.push(0xf0 | (elem_t & 0x0f));
                write_varint_u32(out, n as u32);
            }
            for item in items {
                write_value(out, item);
            }
        }
        TVal::Map(kt, vt, entries) => {
            if entries.is_empty() {
                out.push(0);
            } else {
                write_varint_u32(out, entries.len() as u32);
                out.push(((kt & 0x0f) << 4) | (vt & 0x0f));
                for (k, v) in entries {
                    write_value(out, k);
                    write_value(out, v);
                }
            }
        }
    }
}

fn read_u8(data: &[u8], pos: &mut usize) -> Result<u8, String> {
    if *pos >= data.len() {
        return Err("Đọc quá giới hạn buffer Thrift".into());
    }
    let b = data[*pos];
    *pos += 1;
    Ok(b)
}

fn read_varint_u32(data: &[u8], pos: &mut usize) -> Result<u32, String> {
    let mut res: u32 = 0;
    let mut shift: u32 = 0;
    loop {
        let b = read_u8(data, pos)?;
        res |= ((b & 0x7f) as u32) << shift;
        if (b & 0x80) == 0 {
            return Ok(res);
        }
        shift += 7;
        if shift >= 35 {
            return Err("Varint u32 Thrift không hợp lệ".into());
        }
    }
}

fn read_varint_u64(data: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut res: u64 = 0;
    let mut shift: u32 = 0;
    loop {
        let b = read_u8(data, pos)?;
        res |= ((b & 0x7f) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok(res);
        }
        shift += 7;
        if shift >= 70 {
            return Err("Varint u64 Thrift không hợp lệ".into());
        }
    }
}

fn read_struct(data: &[u8], pos: &mut usize) -> Result<BTreeMap<i16, TVal>, String> {
    let mut out = BTreeMap::new();
    let mut last_id: i16 = 0;
    loop {
        let b = read_u8(data, pos)?;
        if b == CT_STOP {
            break;
        }
        let delta = (b >> 4) as i16;
        let ftype = b & 0x0f;
        let fid = if delta != 0 {
            last_id + delta
        } else {
            unzigzag_i32(read_varint_u32(data, pos)?) as i16
        };
        last_id = fid;
        let val = match ftype {
            CT_BOOL_TRUE => TVal::Bool(true),
            CT_BOOL_FALSE => TVal::Bool(false),
            _ => read_value(data, pos, ftype)?,
        };
        out.insert(fid, val);
    }
    Ok(out)
}

fn read_value(data: &[u8], pos: &mut usize, ftype: u8) -> Result<TVal, String> {
    match ftype {
        CT_BOOL_TRUE | CT_BOOL_FALSE => Ok(TVal::Bool(read_u8(data, pos)? != 0)),
        CT_BYTE => Ok(TVal::I8(read_u8(data, pos)? as i8)),
        CT_I16 => Ok(TVal::I16(unzigzag_i32(read_varint_u32(data, pos)?) as i16)),
        CT_I32 => Ok(TVal::I32(unzigzag_i32(read_varint_u32(data, pos)?))),
        CT_I64 => Ok(TVal::I64(unzigzag_i64(read_varint_u64(data, pos)?))),
        CT_DOUBLE => {
            if *pos + 8 > data.len() {
                return Err("Đọc Double quá giới hạn Thrift".into());
            }
            let mut arr = [0u8; 8];
            arr.copy_from_slice(&data[*pos..*pos + 8]);
            *pos += 8;
            Ok(TVal::Double(f64::from_le_bytes(arr)))
        }
        CT_BINARY => {
            let len = read_varint_u32(data, pos)? as usize;
            if *pos + len > data.len() {
                return Err("Đọc Binary/String quá giới hạn Thrift".into());
            }
            let slice = &data[*pos..*pos + len];
            *pos += len;
            match std::str::from_utf8(slice) {
                Ok(s) => Ok(TVal::Str(s.to_string())),
                Err(_) => Ok(TVal::Bytes(slice.to_vec())),
            }
        }
        CT_LIST | CT_SET => {
            let hdr = read_u8(data, pos)?;
            let mut size = (hdr >> 4) as usize;
            let elem_t = hdr & 0x0f;
            if size == 15 {
                size = read_varint_u32(data, pos)? as usize;
            }
            let mut items = Vec::with_capacity(size.min(4096));
            for _ in 0..size {
                items.push(read_value(data, pos, elem_t)?);
            }
            if ftype == CT_LIST {
                Ok(TVal::List(elem_t, items))
            } else {
                Ok(TVal::Set(elem_t, items))
            }
        }
        CT_MAP => {
            let size = read_varint_u32(data, pos)? as usize;
            if size == 0 {
                return Ok(TVal::Map(0, 0, Vec::new()));
            }
            let kv = read_u8(data, pos)?;
            let kt = kv >> 4;
            let vt = kv & 0x0f;
            let mut entries = Vec::with_capacity(size.min(4096));
            for _ in 0..size {
                let k = read_value(data, pos, kt)?;
                let v = read_value(data, pos, vt)?;
                entries.push((k, v));
            }
            Ok(TVal::Map(kt, vt, entries))
        }
        CT_STRUCT => Ok(TVal::Struct(read_struct(data, pos)?)),
        other => Err(format!("Kiểu trường Thrift Compact không hỗ trợ: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_call_and_nested_struct_roundtrip() {
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([
                (1, TVal::Str("session_abc".into())),
                (2, TVal::I64(1_700_000_000_000)),
                (4, TVal::Bool(true)),
            ]),
        );
        let bytes = encode_call("qrCodeLoginV2", &args);
        let (method, msg_type, decoded) = decode_reply(&bytes).expect("decode");
        assert_eq!(method, "qrCodeLoginV2");
        assert_eq!(msg_type, 1);
        let req = decoded.get(&1).unwrap();
        assert_eq!(req.field(1).and_then(TVal::as_str), Some("session_abc"));
        assert_eq!(req.field(2).and_then(TVal::as_i64), Some(1_700_000_000_000));
        assert_eq!(req.field(4).and_then(TVal::as_bool), Some(true));
    }
}
