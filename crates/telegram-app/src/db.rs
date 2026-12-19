//! Kho dữ liệu SQLite cục bộ cho nền tảng Telegram (`data/platforms/telegram/telegram.db`).
//! Lưu hội thoại, thư mục chat (Chat Folders), tin nhắn và lịch sử chống xoá (Anti-Delete).

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramProfile {
    pub user_id: i64,
    pub first_name: String,
    pub last_name: String,
    pub username: String,
    pub phone: String,
}

impl TelegramProfile {
    pub fn display_name(&self) -> String {
        let full = format!("{} {}", self.first_name.trim(), self.last_name.trim())
            .trim()
            .to_string();
        if !full.is_empty() {
            full
        } else if !self.username.trim().is_empty() {
            format!("@{}", self.username.trim())
        } else if !self.phone.trim().is_empty() {
            self.phone.trim().to_string()
        } else {
            format!("Telegram {}", self.user_id)
        }
    }
}

/// Thư mục chat chuẩn Telegram Desktop PC (`messages.getDialogFilters`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramFolder {
    pub id: i32,
    pub title: String,
    pub emoticon: String,
    pub contacts: bool,
    pub non_contacts: bool,
    pub groups: bool,
    pub broadcasts: bool,
    pub bots: bool,
    pub exclude_muted: bool,
    pub exclude_read: bool,
    pub exclude_archived: bool,
    pub include_peer_ids: Vec<i64>,
    pub exclude_peer_ids: Vec<i64>,
    pub sort_order: i32,
}

impl TelegramFolder {
    /// Kiểm tra một hội thoại có nằm trong thư mục này theo đúng quy tắc bộ lọc Telegram PC không.
    pub fn matches(&self, d: &TelegramDialog) -> bool {
        if self.id == 0 {
            return !d.is_archived;
        }
        if self.exclude_peer_ids.contains(&d.peer_id) {
            return false;
        }
        if self.include_peer_ids.contains(&d.peer_id) {
            return true;
        }
        if self.exclude_archived && d.is_archived {
            return false;
        }
        if self.exclude_muted && d.is_muted {
            return false;
        }
        if self.exclude_read && d.unread_count == 0 {
            return false;
        }
        let kind_ok = (self.groups && d.is_group)
            || (self.broadcasts && d.is_channel)
            || (self.bots && d.is_bot)
            || ((self.contacts || self.non_contacts) && !d.is_group && !d.is_channel && !d.is_bot);
        kind_ok
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramDialog {
    pub peer_id: i64,
    /// `"user" | "group" | "channel"`
    pub peer_kind: String,
    pub access_hash: i64,
    pub title: String,
    pub username: String,
    pub phone: String,
    pub is_saved_messages: bool,
    pub is_verified: bool,
    pub is_bot: bool,
    pub is_group: bool,
    pub is_channel: bool,
    pub is_pinned: bool,
    pub is_muted: bool,
    pub is_archived: bool,
    pub unread_count: i32,
    pub unread_mentions: i32,
    pub last_msg_id: i32,
    pub last_text: String,
    pub last_sender: String,
    pub last_ts: i64,
    pub last_out: bool,
    pub last_read_outbox_id: i32,
    pub members_count: i32,
    pub draft_text: String,
    /// `true` nếu chỉ đang mở xem trước nhóm/kênh (chưa tham gia — hiện nút Vào phòng).
    #[serde(default)]
    pub is_left: bool,
    /// ID ảnh đại diện mới nhất từ Telegram (`0` = chưa có ảnh).
    #[serde(default)]
    pub photo_id: i64,
    /// Data Center chứa ảnh đại diện (`0` = dùng DC mặc định).
    #[serde(default)]
    pub photo_dc_id: i32,
    /// Nhãn trạng thái trực tuyến / truy cập gần nhất cho chat 1-1.
    #[serde(default)]
    pub status_text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramContact {
    pub user_id: i64,
    pub access_hash: i64,
    pub first_name: String,
    pub last_name: String,
    pub username: String,
    pub phone: String,
    pub mutual: bool,
}

impl TelegramContact {
    pub fn display_name(&self) -> String {
        let full = format!("{} {}", self.first_name.trim(), self.last_name.trim())
            .trim()
            .to_string();
        if !full.is_empty() {
            full
        } else if !self.username.trim().is_empty() {
            format!("@{}", self.username.trim())
        } else if !self.phone.trim().is_empty() {
            format!("+{}", self.phone.trim().trim_start_matches('+'))
        } else {
            format!("User {}", self.user_id)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramMember {
    pub user_id: i64,
    pub access_hash: i64,
    pub name: String,
    pub username: String,
    pub phone: String,
    /// `"creator"` | `"admin"` | `"member"`
    pub role: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramBotCommand {
    pub command: String,
    pub description: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramLinkItem {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramButtonItem {
    pub text: String,
    /// `"callback" | "url" | "copy" | "switch" | "reply"`
    pub kind: String,
    /// Dữ liệu đi kèm (base64 callback_data, URL, hoặc văn bản lệnh).
    pub value: String,
}

/// Thực thể định dạng văn bản giàu định dạng Telegram (`bold`, `italic`, `strike`, `underline`, `code`, `pre`, `spoiler`, `blockquote`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramTextEntity {
    pub kind: String,
    /// Vị trí byte UTF-8 bắt đầu trong `TelegramMessage::text`.
    pub start: usize,
    /// Vị trí byte UTF-8 kết thúc (exclusive) trong `TelegramMessage::text`.
    pub end: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramMessage {
    pub peer_id: i64,
    pub msg_id: i32,
    pub sender_id: i64,
    pub sender_name: String,
    pub outgoing: bool,
    pub text: String,
    /// `"text" | "photo" | "video" | "document" | "voice" | "sticker" | "service"`
    pub msg_type: String,
    pub media_path: String,
    pub file_name: String,
    pub file_size: i64,
    pub grouped_id: i64,
    pub reply_to_id: i32,
    pub forward_from: String,
    pub edited: bool,
    pub pinned: bool,
    pub ts: i64,
    pub deleted_remote: bool,
    pub trashed_local: bool,
    pub orig_text: String,
    pub reactions: String,
    /// Danh sách liên kết ẩn/hiện trích từ `MessageEntity` dạng JSON `Vec<TelegramLinkItem>`.
    #[serde(default)]
    pub links_json: String,
    /// Danh sách nút bấm Bot (Inline / Reply Keyboard) dạng JSON `Vec<Vec<TelegramButtonItem>>`.
    #[serde(default)]
    pub buttons_json: String,
    /// Danh sách thực thể định dạng chữ/Spoiler dạng JSON `Vec<TelegramTextEntity>`.
    #[serde(default)]
    pub entities_json: String,
}

pub struct TelegramDb {
    conn: Mutex<Connection>,
}

impl TelegramDb {
    pub fn open(db_path: &Path) -> Result<Self, String> {
        if let Some(parent) = db_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(db_path)
            .map_err(|e| format!("không mở được {}: {e}", db_path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA cache_size=-2000;
             PRAGMA journal_size_limit=16777216;
             CREATE TABLE IF NOT EXISTS tg_settings (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS tg_folders (
                 id INTEGER PRIMARY KEY,
                 title TEXT NOT NULL,
                 emoticon TEXT NOT NULL DEFAULT '',
                 json_payload TEXT NOT NULL,
                 sort_order INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS tg_dialogs (
                 peer_id INTEGER PRIMARY KEY,
                 peer_kind TEXT NOT NULL,
                 access_hash INTEGER NOT NULL DEFAULT 0,
                 title TEXT NOT NULL,
                 username TEXT NOT NULL DEFAULT '',
                 phone TEXT NOT NULL DEFAULT '',
                 is_saved_messages INTEGER NOT NULL DEFAULT 0,
                 is_verified INTEGER NOT NULL DEFAULT 0,
                 is_bot INTEGER NOT NULL DEFAULT 0,
                 is_group INTEGER NOT NULL DEFAULT 0,
                 is_channel INTEGER NOT NULL DEFAULT 0,
                 is_pinned INTEGER NOT NULL DEFAULT 0,
                 is_muted INTEGER NOT NULL DEFAULT 0,
                 is_archived INTEGER NOT NULL DEFAULT 0,
                 unread_count INTEGER NOT NULL DEFAULT 0,
                 unread_mentions INTEGER NOT NULL DEFAULT 0,
                 last_msg_id INTEGER NOT NULL DEFAULT 0,
                 last_text TEXT NOT NULL DEFAULT '',
                 last_sender TEXT NOT NULL DEFAULT '',
                 last_ts INTEGER NOT NULL DEFAULT 0,
                 last_out INTEGER NOT NULL DEFAULT 0,
                 last_read_outbox_id INTEGER NOT NULL DEFAULT 0,
                 members_count INTEGER NOT NULL DEFAULT 0,
                 draft_text TEXT NOT NULL DEFAULT '',
                 is_left INTEGER NOT NULL DEFAULT 0,
                 photo_id INTEGER NOT NULL DEFAULT 0,
                 photo_dc_id INTEGER NOT NULL DEFAULT 0,
                 status_text TEXT NOT NULL DEFAULT ''
             );
             CREATE INDEX IF NOT EXISTS idx_tg_dialogs_order ON tg_dialogs(is_archived, is_pinned DESC, last_ts DESC);
             CREATE TABLE IF NOT EXISTS tg_contacts (
                 user_id INTEGER PRIMARY KEY,
                 access_hash INTEGER NOT NULL DEFAULT 0,
                 first_name TEXT NOT NULL DEFAULT '',
                 last_name TEXT NOT NULL DEFAULT '',
                 username TEXT NOT NULL DEFAULT '',
                 phone TEXT NOT NULL DEFAULT '',
                 mutual INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS tg_messages (
                 peer_id INTEGER NOT NULL,
                 msg_id INTEGER NOT NULL,
                 sender_id INTEGER NOT NULL DEFAULT 0,
                 sender_name TEXT NOT NULL DEFAULT '',
                 outgoing INTEGER NOT NULL DEFAULT 0,
                 text TEXT NOT NULL DEFAULT '',
                 msg_type TEXT NOT NULL DEFAULT 'text',
                 media_path TEXT NOT NULL DEFAULT '',
                 file_name TEXT NOT NULL DEFAULT '',
                 file_size INTEGER NOT NULL DEFAULT 0,
                 grouped_id INTEGER NOT NULL DEFAULT 0,
                 reply_to_id INTEGER NOT NULL DEFAULT 0,
                 forward_from TEXT NOT NULL DEFAULT '',
                 edited INTEGER NOT NULL DEFAULT 0,
                 pinned INTEGER NOT NULL DEFAULT 0,
                 ts INTEGER NOT NULL DEFAULT 0,
                 deleted_remote INTEGER NOT NULL DEFAULT 0,
                 trashed_local INTEGER NOT NULL DEFAULT 0,
                 orig_text TEXT NOT NULL DEFAULT '',
                 reactions TEXT NOT NULL DEFAULT '',
                 links_json TEXT NOT NULL DEFAULT '',
                 buttons_json TEXT NOT NULL DEFAULT '',
                 entities_json TEXT NOT NULL DEFAULT '',
                 PRIMARY KEY (peer_id, msg_id)
             );
             CREATE INDEX IF NOT EXISTS idx_tg_msg_peer_ts ON tg_messages(peer_id, msg_id DESC);
             CREATE INDEX IF NOT EXISTS idx_tg_msg_deleted ON tg_messages(deleted_remote, ts DESC);",
        )
        .map_err(|e| format!("khởi tạo bảng telegram.db: {e}"))?;
        // Migration an toàn cho DB tạo từ bản cũ
        for ddl in [
            "ALTER TABLE tg_dialogs ADD COLUMN is_left INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE tg_dialogs ADD COLUMN photo_id INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE tg_dialogs ADD COLUMN photo_dc_id INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE tg_dialogs ADD COLUMN status_text TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE tg_messages ADD COLUMN file_name TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE tg_messages ADD COLUMN file_size INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE tg_messages ADD COLUMN trashed_local INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE tg_messages ADD COLUMN reactions TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE tg_messages ADD COLUMN links_json TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE tg_messages ADD COLUMN buttons_json TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE tg_messages ADD COLUMN entities_json TEXT NOT NULL DEFAULT ''",
        ] {
            let _ = conn.execute(ddl, []);
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Giải phóng bộ nhớ đệm SQLite & checkpoint WAL nhẹ cho `telegram.db`.
    pub fn shrink_memory(&self) {
        if let Ok(g) = self.conn.try_lock() {
            let _ = g.execute_batch("PRAGMA wal_checkpoint(PASSIVE); PRAGMA shrink_memory;");
        }
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        let Ok(c) = self.conn.lock() else { return None };
        c.query_row(
            "SELECT value FROM tg_settings WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .ok()
    }

    pub fn set_setting(&self, key: &str, val: &str) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "INSERT INTO tg_settings(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, val],
        );
    }

    pub fn save_profile(&self, prof: &TelegramProfile) {
        if let Ok(json) = serde_json::to_string(prof) {
            self.set_setting("me_profile", &json);
        }
    }

    pub fn load_profile(&self) -> Option<TelegramProfile> {
        let raw = self.setting("me_profile")?;
        serde_json::from_str(&raw).ok()
    }

    pub fn replace_folders(&self, folders: &[TelegramFolder]) {
        let Ok(mut c) = self.conn.lock() else { return };
        let Ok(tx) = c.transaction() else { return };
        let _ = tx.execute("DELETE FROM tg_folders", []);
        for f in folders {
            if let Ok(json) = serde_json::to_string(f) {
                let _ = tx.execute(
                    "INSERT INTO tg_folders(id, title, emoticon, json_payload, sort_order)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![f.id, f.title, f.emoticon, json, f.sort_order],
                );
            }
        }
        let _ = tx.commit();
    }

    pub fn list_folders(&self) -> Vec<TelegramFolder> {
        let Ok(c) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match c.prepare(
            "SELECT json_payload FROM tg_folders ORDER BY sort_order ASC, id ASC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map([], |r| r.get::<_, String>(0))
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|s| serde_json::from_str::<TelegramFolder>(&s).ok())
            .collect()
    }

    pub fn upsert_dialogs(&self, dialogs: &[TelegramDialog]) {
        let Ok(mut c) = self.conn.lock() else { return };
        let Ok(tx) = c.transaction() else { return };
        for d in dialogs {
            let _ = tx.execute(
                "INSERT INTO tg_dialogs (
                    peer_id, peer_kind, access_hash, title, username, phone,
                    is_saved_messages, is_verified, is_bot, is_group, is_channel,
                    is_pinned, is_muted, is_archived, unread_count, unread_mentions,
                    last_msg_id, last_text, last_sender, last_ts, last_out,
                    last_read_outbox_id, members_count, draft_text, is_left,
                    photo_id, photo_dc_id, status_text
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28)
                 ON CONFLICT(peer_id) DO UPDATE SET
                    peer_kind = excluded.peer_kind,
                    access_hash = CASE WHEN excluded.access_hash != 0 THEN excluded.access_hash ELSE tg_dialogs.access_hash END,
                    title = excluded.title,
                    username = excluded.username,
                    phone = excluded.phone,
                    is_saved_messages = excluded.is_saved_messages,
                    is_verified = excluded.is_verified,
                    is_bot = excluded.is_bot,
                    is_group = excluded.is_group,
                    is_channel = excluded.is_channel,
                    is_pinned = excluded.is_pinned,
                    is_muted = excluded.is_muted,
                    is_archived = excluded.is_archived,
                    unread_count = excluded.unread_count,
                    unread_mentions = excluded.unread_mentions,
                    last_msg_id = excluded.last_msg_id,
                    last_text = excluded.last_text,
                    last_sender = excluded.last_sender,
                    last_ts = excluded.last_ts,
                    last_out = excluded.last_out,
                    last_read_outbox_id = excluded.last_read_outbox_id,
                    members_count = CASE WHEN excluded.members_count > 0 THEN excluded.members_count ELSE tg_dialogs.members_count END,
                    draft_text = excluded.draft_text,
                    is_left = excluded.is_left,
                    photo_id = CASE WHEN excluded.photo_id != 0 THEN excluded.photo_id ELSE tg_dialogs.photo_id END,
                    photo_dc_id = CASE WHEN excluded.photo_dc_id != 0 THEN excluded.photo_dc_id ELSE tg_dialogs.photo_dc_id END,
                    status_text = CASE WHEN excluded.status_text != '' THEN excluded.status_text ELSE tg_dialogs.status_text END",
                params![
                    d.peer_id,
                    d.peer_kind,
                    d.access_hash,
                    d.title,
                    d.username,
                    d.phone,
                    d.is_saved_messages as i64,
                    d.is_verified as i64,
                    d.is_bot as i64,
                    d.is_group as i64,
                    d.is_channel as i64,
                    d.is_pinned as i64,
                    d.is_muted as i64,
                    d.is_archived as i64,
                    d.unread_count,
                    d.unread_mentions,
                    d.last_msg_id,
                    d.last_text,
                    d.last_sender,
                    d.last_ts,
                    d.last_out as i64,
                    d.last_read_outbox_id,
                    d.members_count,
                    d.draft_text,
                    d.is_left as i64,
                    d.photo_id,
                    d.photo_dc_id,
                    d.status_text,
                ],
            );
        }
        let _ = tx.commit();
    }

    pub fn list_dialogs(&self) -> Vec<TelegramDialog> {
        let Ok(c) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match c.prepare(
            "SELECT peer_id, peer_kind, access_hash, title, username, phone,
                    is_saved_messages, is_verified, is_bot, is_group, is_channel,
                    is_pinned, is_muted, is_archived, unread_count, unread_mentions,
                    last_msg_id, last_text, last_sender, last_ts, last_out,
                    last_read_outbox_id, members_count, draft_text, is_left,
                    photo_id, photo_dc_id, status_text
             FROM tg_dialogs
             ORDER BY is_archived ASC, is_pinned DESC, last_ts DESC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map([], |r| {
            Ok(TelegramDialog {
                peer_id: r.get(0)?,
                peer_kind: r.get(1)?,
                access_hash: r.get(2)?,
                title: r.get(3)?,
                username: r.get(4)?,
                phone: r.get(5)?,
                is_saved_messages: r.get::<_, i64>(6)? != 0,
                is_verified: r.get::<_, i64>(7)? != 0,
                is_bot: r.get::<_, i64>(8)? != 0,
                is_group: r.get::<_, i64>(9)? != 0,
                is_channel: r.get::<_, i64>(10)? != 0,
                is_pinned: r.get::<_, i64>(11)? != 0,
                is_muted: r.get::<_, i64>(12)? != 0,
                is_archived: r.get::<_, i64>(13)? != 0,
                unread_count: r.get(14)?,
                unread_mentions: r.get(15)?,
                last_msg_id: r.get(16)?,
                last_text: r.get(17)?,
                last_sender: r.get(18)?,
                last_ts: r.get(19)?,
                last_out: r.get::<_, i64>(20)? != 0,
                last_read_outbox_id: r.get(21)?,
                members_count: r.get(22)?,
                draft_text: r.get(23)?,
                is_left: r.get::<_, i64>(24)? != 0,
                photo_id: r.get(25).unwrap_or(0),
                photo_dc_id: r.get(26).unwrap_or(0),
                status_text: r.get(27).unwrap_or_default(),
            })
        })
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .collect()
    }

    pub fn total_unread(&self) -> i64 {
        let Ok(c) = self.conn.lock() else { return 0 };
        c.query_row(
            "SELECT COALESCE(SUM(unread_count), 0) FROM tg_dialogs WHERE is_archived = 0 AND is_muted = 0",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
    }

    pub fn upsert_messages(&self, msgs: &[TelegramMessage]) {
        let Ok(mut c) = self.conn.lock() else { return };
        let Ok(tx) = c.transaction() else { return };
        for m in msgs {
            let _ = tx.execute(
                "INSERT INTO tg_messages (
                    peer_id, msg_id, sender_id, sender_name, outgoing, text, msg_type,
                    media_path, file_name, file_size, grouped_id, reply_to_id, forward_from,
                    edited, pinned, ts, deleted_remote, trashed_local, orig_text, reactions,
                    links_json, buttons_json, entities_json
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)
                 ON CONFLICT(peer_id, msg_id) DO UPDATE SET
                    sender_name = CASE WHEN excluded.sender_name != '' THEN excluded.sender_name ELSE tg_messages.sender_name END,
                    orig_text = CASE
                        WHEN tg_messages.orig_text = '' AND tg_messages.text != '' AND tg_messages.text != excluded.text
                        THEN tg_messages.text
                        ELSE tg_messages.orig_text
                    END,
                    text = CASE WHEN tg_messages.deleted_remote = 0 THEN excluded.text ELSE tg_messages.text END,
                    msg_type = excluded.msg_type,
                    media_path = CASE WHEN excluded.media_path != '' THEN excluded.media_path ELSE tg_messages.media_path END,
                    file_name = CASE WHEN excluded.file_name != '' THEN excluded.file_name ELSE tg_messages.file_name END,
                    file_size = CASE WHEN excluded.file_size > 0 THEN excluded.file_size ELSE tg_messages.file_size END,
                    edited = excluded.edited,
                    pinned = excluded.pinned,
                    reactions = CASE WHEN excluded.reactions != '' THEN excluded.reactions ELSE tg_messages.reactions END,
                    links_json = CASE WHEN excluded.links_json != '' THEN excluded.links_json ELSE tg_messages.links_json END,
                    buttons_json = CASE WHEN excluded.buttons_json != '' THEN excluded.buttons_json ELSE tg_messages.buttons_json END,
                    entities_json = CASE WHEN excluded.entities_json != '' THEN excluded.entities_json ELSE tg_messages.entities_json END",
                params![
                    m.peer_id,
                    m.msg_id,
                    m.sender_id,
                    m.sender_name,
                    m.outgoing as i64,
                    m.text,
                    m.msg_type,
                    m.media_path,
                    m.file_name,
                    m.file_size,
                    m.grouped_id,
                    m.reply_to_id,
                    m.forward_from,
                    m.edited as i64,
                    m.pinned as i64,
                    m.ts,
                    m.deleted_remote as i64,
                    m.trashed_local as i64,
                    m.orig_text,
                    m.reactions,
                    m.links_json,
                    m.buttons_json,
                    m.entities_json,
                ],
            );
        }
        let _ = tx.commit();
    }

    fn row_to_msg(r: &rusqlite::Row<'_>) -> rusqlite::Result<TelegramMessage> {
        Ok(TelegramMessage {
            peer_id: r.get(0)?,
            msg_id: r.get(1)?,
            sender_id: r.get(2)?,
            sender_name: r.get(3)?,
            outgoing: r.get::<_, i64>(4)? != 0,
            text: r.get(5)?,
            msg_type: r.get(6)?,
            media_path: r.get(7)?,
            file_name: r.get(8)?,
            file_size: r.get(9)?,
            grouped_id: r.get(10)?,
            reply_to_id: r.get(11)?,
            forward_from: r.get(12)?,
            edited: r.get::<_, i64>(13)? != 0,
            pinned: r.get::<_, i64>(14)? != 0,
            ts: r.get(15)?,
            deleted_remote: r.get::<_, i64>(16)? != 0,
            trashed_local: r.get::<_, i64>(17)? != 0,
            orig_text: r.get(18)?,
            reactions: r.get(19)?,
            links_json: r.get(20)?,
            buttons_json: r.get(21)?,
            entities_json: r.get(22).unwrap_or_default(),
        })
    }

    pub fn messages_for(&self, peer_id: i64, limit: usize) -> Vec<TelegramMessage> {
        let Ok(c) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match c.prepare(
            "SELECT peer_id, msg_id, sender_id, sender_name, outgoing, text, msg_type,
                    media_path, file_name, file_size, grouped_id, reply_to_id, forward_from,
                    edited, pinned, ts, deleted_remote, trashed_local, orig_text, reactions, links_json, buttons_json, entities_json
             FROM tg_messages
             WHERE peer_id = ?1 AND trashed_local = 0
             ORDER BY msg_id DESC
             LIMIT ?2",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let mut list: Vec<TelegramMessage> = stmt
            .query_map(params![peer_id, limit as i64], Self::row_to_msg)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        list.reverse();
        list
    }

    pub fn list_deleted_messages(&self, limit: usize) -> Vec<TelegramMessage> {
        let Ok(c) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match c.prepare(
            "SELECT peer_id, msg_id, sender_id, sender_name, outgoing, text, msg_type,
                    media_path, file_name, file_size, grouped_id, reply_to_id, forward_from,
                    edited, pinned, ts, deleted_remote, trashed_local, orig_text, reactions, links_json, buttons_json, entities_json
             FROM tg_messages
             WHERE deleted_remote = 1 AND trashed_local = 0
             ORDER BY ts DESC
             LIMIT ?1",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map(params![limit as i64], Self::row_to_msg)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .collect()
    }

    pub fn list_deleted_since(&self, since_ts: i64, limit: usize) -> Vec<TelegramMessage> {
        let Ok(c) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match c.prepare(
            "SELECT peer_id, msg_id, sender_id, sender_name, outgoing, text, msg_type,
                    media_path, file_name, file_size, grouped_id, reply_to_id, forward_from,
                    edited, pinned, ts, deleted_remote, trashed_local, orig_text, reactions, links_json, buttons_json, entities_json
             FROM tg_messages
             WHERE deleted_remote = 1 AND ts >= ?1
             ORDER BY ts DESC
             LIMIT ?2",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map(params![since_ts, limit as i64], Self::row_to_msg)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .collect()
    }

    pub fn list_trashed_messages(&self, limit: usize) -> Vec<TelegramMessage> {
        let Ok(c) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match c.prepare(
            "SELECT peer_id, msg_id, sender_id, sender_name, outgoing, text, msg_type,
                    media_path, file_name, file_size, grouped_id, reply_to_id, forward_from,
                    edited, pinned, ts, deleted_remote, trashed_local, orig_text, reactions, links_json, buttons_json, entities_json
             FROM tg_messages
             WHERE trashed_local = 1
             ORDER BY ts DESC
             LIMIT ?1",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map(params![limit as i64], Self::row_to_msg)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .collect()
    }

    pub fn deleted_count(&self) -> i64 {
        let Ok(c) = self.conn.lock() else { return 0 };
        c.query_row(
            "SELECT COUNT(*) FROM tg_messages WHERE deleted_remote = 1 AND trashed_local = 0",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
    }

    pub fn deleted_and_trash_counts(&self) -> (i64, i64) {
        let Ok(c) = self.conn.lock() else {
            return (0, 0);
        };
        let del: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM tg_messages WHERE deleted_remote = 1 AND trashed_local = 0",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let trash: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM tg_messages WHERE trashed_local = 1",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        (del, trash)
    }

    pub fn mark_deleted_remote(&self, channel_id: Option<i64>, msg_ids: &[i32]) -> usize {
        if msg_ids.is_empty() {
            return 0;
        }
        let Ok(c) = self.conn.lock() else { return 0 };
        let mut count = 0usize;
        for &mid in msg_ids {
            let n = if let Some(cid) = channel_id {
                c.execute(
                    "UPDATE tg_messages
                     SET deleted_remote = 1,
                         orig_text = CASE WHEN orig_text = '' THEN text ELSE orig_text END
                     WHERE peer_id = ?1 AND msg_id = ?2 AND deleted_remote = 0",
                    params![cid, mid],
                )
                .unwrap_or(0)
            } else {
                c.execute(
                    "UPDATE tg_messages
                     SET deleted_remote = 1,
                         orig_text = CASE WHEN orig_text = '' THEN text ELSE orig_text END
                     WHERE msg_id = ?1 AND deleted_remote = 0",
                    params![mid],
                )
                .unwrap_or(0)
            };
            count += n;
        }
        count
    }

    pub fn move_to_local_trash(&self, peer_id: i64, msg_id: i32) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "UPDATE tg_messages SET trashed_local = 1 WHERE peer_id = ?1 AND msg_id = ?2",
            params![peer_id, msg_id],
        );
    }

    pub fn restore_from_local_trash(&self, peer_id: i64, msg_id: i32) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "UPDATE tg_messages SET trashed_local = 0 WHERE peer_id = ?1 AND msg_id = ?2",
            params![peer_id, msg_id],
        );
    }

    pub fn purge_from_local_trash(&self, peer_id: i64, msg_id: i32) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "DELETE FROM tg_messages WHERE peer_id = ?1 AND msg_id = ?2",
            params![peer_id, msg_id],
        );
    }

    pub fn update_media_path(&self, peer_id: i64, msg_id: i32, media_path: &str) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "UPDATE tg_messages SET media_path = ?1 WHERE peer_id = ?2 AND msg_id = ?3",
            params![media_path, peer_id, msg_id],
        );
    }

    pub fn update_message_edited(&self, peer_id: i64, msg_id: i32, new_text: &str) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "UPDATE tg_messages
             SET orig_text = CASE WHEN orig_text = '' AND text != ?1 THEN text ELSE orig_text END,
                 text = ?1,
                 edited = 1
             WHERE peer_id = ?2 AND msg_id = ?3",
            params![new_text, peer_id, msg_id],
        );
    }

    pub fn update_message_pinned(&self, peer_id: i64, msg_id: i32, pinned: bool) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "UPDATE tg_messages SET pinned = ?1 WHERE peer_id = ?2 AND msg_id = ?3",
            params![pinned as i64, peer_id, msg_id],
        );
    }

    pub fn update_message_reaction(&self, peer_id: i64, msg_id: i32, emoji: &str) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "UPDATE tg_messages SET reactions = ?1 WHERE peer_id = ?2 AND msg_id = ?3",
            params![emoji, peer_id, msg_id],
        );
    }

    pub fn search_local_messages(&self, peer_id: i64, query: &str, limit: usize) -> Vec<TelegramMessage> {
        let q = format!("%{}%", query.trim().to_lowercase());
        if q == "%%" {
            return Vec::new();
        }
        let Ok(c) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match c.prepare(
            "SELECT peer_id, msg_id, sender_id, sender_name, outgoing, text, msg_type,
                    media_path, file_name, file_size, grouped_id, reply_to_id, forward_from,
                    edited, pinned, ts, deleted_remote, trashed_local, orig_text, reactions, links_json, buttons_json, entities_json
             FROM tg_messages
             WHERE peer_id = ?1 AND trashed_local = 0
               AND (LOWER(text) LIKE ?2 OR LOWER(file_name) LIKE ?2)
             ORDER BY msg_id DESC
             LIMIT ?3",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map(params![peer_id, q, limit as i64], Self::row_to_msg)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .collect()
    }

    /// Tìm kiếm toàn cục nội dung tin nhắn trên toàn bộ bảng `tg_messages` cục bộ.
    pub fn search_local_global(&self, query: &str, limit: usize) -> Vec<TelegramMessage> {
        let q = format!("%{}%", query.trim().to_lowercase());
        if query.trim().is_empty() {
            return Vec::new();
        }
        let Ok(c) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match c.prepare(
            "SELECT peer_id, msg_id, sender_id, sender_name, outgoing, text, msg_type,
                    media_path, file_name, file_size, grouped_id, reply_to_id, forward_from,
                    edited, pinned, ts, deleted_remote, trashed_local, orig_text, reactions, links_json, buttons_json, entities_json
             FROM tg_messages
             WHERE trashed_local = 0
               AND (LOWER(text) LIKE ?1 OR LOWER(file_name) LIKE ?1 OR LOWER(sender_name) LIKE ?1)
             ORDER BY ts DESC
             LIMIT ?2",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map(params![q, limit as i64], Self::row_to_msg)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .collect()
    }

    /// Trả `msg_id` nhỏ nhất (cũ nhất) hiện có trong `telegram.db` cho một hội thoại.
    pub fn oldest_msg_id_for(&self, peer_id: i64) -> Option<i32> {
        let Ok(c) = self.conn.lock() else { return None };
        c.query_row(
            "SELECT MIN(msg_id) FROM tg_messages WHERE peer_id = ?1 AND trashed_local = 0",
            params![peer_id],
            |r| r.get::<_, Option<i32>>(0),
        )
        .ok()
        .flatten()
    }

    /// Cập nhật trạng thái online / truy cập gần nhất cho một người dùng trong `tg_dialogs`.
    pub fn update_dialog_status(&self, peer_id: i64, status_text: &str) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "UPDATE tg_dialogs SET status_text = ?2 WHERE peer_id = ?1",
            params![peer_id, status_text],
        );
    }

    /// Lọc Shared Media của một hội thoại cho Cột Thông tin phải (`photo` | `document` | `link`).
    pub fn list_shared_media(&self, peer_id: i64, kind: &str, limit: usize) -> Vec<TelegramMessage> {
        let Ok(c) = self.conn.lock() else {
            return Vec::new();
        };
        let sql = match kind {
            "photo" => {
                "SELECT peer_id, msg_id, sender_id, sender_name, outgoing, text, msg_type,
                        media_path, file_name, file_size, grouped_id, reply_to_id, forward_from,
                        edited, pinned, ts, deleted_remote, trashed_local, orig_text, reactions, links_json, buttons_json, entities_json
                 FROM tg_messages
                 WHERE peer_id = ?1 AND trashed_local = 0 AND msg_type IN ('photo', 'video')
                 ORDER BY msg_id DESC LIMIT ?2"
            }
            "document" => {
                "SELECT peer_id, msg_id, sender_id, sender_name, outgoing, text, msg_type,
                        media_path, file_name, file_size, grouped_id, reply_to_id, forward_from,
                        edited, pinned, ts, deleted_remote, trashed_local, orig_text, reactions, links_json, buttons_json, entities_json
                 FROM tg_messages
                 WHERE peer_id = ?1 AND trashed_local = 0 AND msg_type IN ('document', 'voice')
                 ORDER BY msg_id DESC LIMIT ?2"
            }
            _ => {
                "SELECT peer_id, msg_id, sender_id, sender_name, outgoing, text, msg_type,
                        media_path, file_name, file_size, grouped_id, reply_to_id, forward_from,
                        edited, pinned, ts, deleted_remote, trashed_local, orig_text, reactions, links_json, buttons_json, entities_json
                 FROM tg_messages
                 WHERE peer_id = ?1 AND trashed_local = 0
                   AND (text LIKE '%http://%' OR text LIKE '%https://%' OR text LIKE '%t.me/%' OR links_json != '')
                 ORDER BY msg_id DESC LIMIT ?2"
            }
        };
        let mut stmt = match c.prepare(sql) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map(params![peer_id, limit as i64], Self::row_to_msg)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .collect()
    }

    pub fn upsert_contacts(&self, contacts: &[TelegramContact]) {
        let Ok(mut c) = self.conn.lock() else { return };
        let Ok(tx) = c.transaction() else { return };
        for ct in contacts {
            let _ = tx.execute(
                "INSERT INTO tg_contacts(user_id, access_hash, first_name, last_name, username, phone, mutual)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(user_id) DO UPDATE SET
                    access_hash = excluded.access_hash,
                    first_name = excluded.first_name,
                    last_name = excluded.last_name,
                    username = excluded.username,
                    phone = excluded.phone,
                    mutual = excluded.mutual",
                params![
                    ct.user_id,
                    ct.access_hash,
                    ct.first_name,
                    ct.last_name,
                    ct.username,
                    ct.phone,
                    ct.mutual as i64,
                ],
            );
        }
        let _ = tx.commit();
    }

    pub fn list_contacts(&self) -> Vec<TelegramContact> {
        let Ok(c) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match c.prepare(
            "SELECT user_id, access_hash, first_name, last_name, username, phone, mutual
             FROM tg_contacts
             ORDER BY LOWER(first_name) ASC, LOWER(last_name) ASC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map([], |r| {
            Ok(TelegramContact {
                user_id: r.get(0)?,
                access_hash: r.get(1)?,
                first_name: r.get(2)?,
                last_name: r.get(3)?,
                username: r.get(4)?,
                phone: r.get(5)?,
                mutual: r.get::<_, i64>(6)? != 0,
            })
        })
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .collect()
    }

    pub fn update_dialog_flags(
        &self,
        peer_id: i64,
        pinned: Option<bool>,
        muted: Option<bool>,
        archived: Option<bool>,
        unread_count: Option<i32>,
    ) {
        let Ok(c) = self.conn.lock() else { return };
        if let Some(p) = pinned {
            let _ = c.execute(
                "UPDATE tg_dialogs SET is_pinned = ?1 WHERE peer_id = ?2",
                params![p as i64, peer_id],
            );
        }
        if let Some(m) = muted {
            let _ = c.execute(
                "UPDATE tg_dialogs SET is_muted = ?1 WHERE peer_id = ?2",
                params![m as i64, peer_id],
            );
        }
        if let Some(a) = archived {
            let _ = c.execute(
                "UPDATE tg_dialogs SET is_archived = ?1 WHERE peer_id = ?2",
                params![a as i64, peer_id],
            );
        }
        if let Some(u) = unread_count {
            let _ = c.execute(
                "UPDATE tg_dialogs SET unread_count = ?1 WHERE peer_id = ?2",
                params![u, peer_id],
            );
        }
    }

    pub fn upsert_deleted_from_vault(&self, m: &TelegramMessage) -> bool {
        let Ok(c) = self.conn.lock() else {
            return false;
        };
        let existed: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM tg_messages WHERE peer_id = ?1 AND msg_id = ?2 AND deleted_remote = 1",
                params![m.peer_id, m.msg_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let orig = if !m.orig_text.is_empty() {
            m.orig_text.clone()
        } else {
            m.text.clone()
        };
        let ok = c
            .execute(
                "INSERT INTO tg_messages (
                    peer_id, msg_id, sender_id, sender_name, outgoing, text, msg_type,
                    media_path, file_name, file_size, grouped_id, reply_to_id, forward_from,
                    edited, pinned, ts, deleted_remote, trashed_local, orig_text, reactions
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,1,0,?17,?18)
                 ON CONFLICT(peer_id, msg_id) DO UPDATE SET
                    deleted_remote = 1,
                    orig_text = CASE WHEN tg_messages.orig_text = '' THEN excluded.orig_text ELSE tg_messages.orig_text END,
                    media_path = CASE WHEN excluded.media_path != '' THEN excluded.media_path ELSE tg_messages.media_path END",
                params![
                    m.peer_id,
                    m.msg_id,
                    m.sender_id,
                    m.sender_name,
                    m.outgoing as i64,
                    m.text,
                    m.msg_type,
                    m.media_path,
                    m.file_name,
                    m.file_size,
                    m.grouped_id,
                    m.reply_to_id,
                    m.forward_from,
                    m.edited as i64,
                    m.pinned as i64,
                    m.ts,
                    orig,
                    m.reactions,
                ],
            )
            .is_ok();
        ok && existed == 0
    }

    pub fn prune_non_deleted_before(&self, cutoff_ms: i64) -> usize {
        let Ok(c) = self.conn.lock() else { return 0 };
        c.execute(
            "DELETE FROM tg_messages WHERE deleted_remote = 0 AND ts > 0 AND ts < ?1",
            params![cutoff_ms],
        )
        .unwrap_or(0)
    }

    pub fn set_dialog_left(&self, peer_id: i64, is_left: bool) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "UPDATE tg_dialogs SET is_left = ?1 WHERE peer_id = ?2",
            params![is_left as i64, peer_id],
        );
    }

    pub fn clear_peer_messages_local(&self, peer_id: i64) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "DELETE FROM tg_messages WHERE peer_id = ?1 AND deleted_remote = 0",
            params![peer_id],
        );
    }

    pub fn delete_dialog_local(&self, peer_id: i64) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute("DELETE FROM tg_dialogs WHERE peer_id = ?1", params![peer_id]);
    }

    pub fn clear_all(&self) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute_batch(
            "DELETE FROM tg_dialogs; DELETE FROM tg_messages; DELETE FROM tg_folders; DELETE FROM tg_contacts; DELETE FROM tg_settings;",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_filter_and_dialog_persistence_work() {
        let dir = std::env::temp_dir().join(format!("dpchat_tg_db_{}", std::process::id()));
        let db = TelegramDb::open(&dir.join("telegram.db")).unwrap();
        let d1 = TelegramDialog {
            peer_id: 1001,
            peer_kind: "user".into(),
            title: "Nguyễn An".into(),
            unread_count: 3,
            last_ts: 1_700_000_000_000,
            ..Default::default()
        };
        let d2 = TelegramDialog {
            peer_id: 2002,
            peer_kind: "group".into(),
            title: "Nhóm Nội Bộ".into(),
            is_group: true,
            is_pinned: true,
            unread_count: 2,
            last_ts: 1_699_000_000_000,
            ..Default::default()
        };
        db.upsert_dialogs(&[d1.clone(), d2.clone()]);
        let list = db.list_dialogs();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].peer_id, 2002); // Pinned đứng trước
        assert_eq!(db.total_unread(), 5);

        let f_groups = TelegramFolder {
            id: 2,
            title: "Nhóm".into(),
            groups: true,
            ..Default::default()
        };
        assert!(!f_groups.matches(&d1));
        assert!(f_groups.matches(&d2));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
