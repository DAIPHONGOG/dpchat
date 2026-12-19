//! CSDL SQLite cục bộ độc lập cho nền tảng LINE trong DPChat:
//! lưu tại `<data_dir>/platforms/line/line.db` (tách biệt 100% với `data/accounts/` của Zalo).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::e2ee::{E2eeGroupKey, E2eeKeyPair};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineProfile {
    pub mid: String,
    pub name: String,
    pub avatar: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineContact {
    pub mid: String,
    pub name: String,
    pub avatar: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineStickerItem {
    pub pkg_id: String,
    pub stk_id: String,
    pub stk_ver: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineConversation {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub is_group: bool,
    pub last_text: String,
    pub last_ts: i64,
    pub unread: i64,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub announced_msg_id: String,
    #[serde(default)]
    pub announced_text: String,
    #[serde(default)]
    pub member_count: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineMessage {
    pub id: String,
    pub chat_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub mine: bool,
    pub msg_type: String,
    pub text: String,
    pub media_url: String,
    pub ts: i64,
    #[serde(default)]
    pub reply_to_id: String,
    #[serde(default)]
    pub reactions: String,
    #[serde(default)]
    pub unsent: bool,
    #[serde(default)]
    pub orig_text: String,
    #[serde(default)]
    pub orig_msg_type: String,
    #[serde(default)]
    pub orig_media_url: String,
    #[serde(default)]
    pub deleted_local: bool,
}

#[derive(Clone)]
pub struct LineDb {
    conn: Arc<Mutex<Connection>>,
    path: PathBuf,
}

impl LineDb {
    pub fn open(line_dir: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(line_dir)
            .map_err(|e| format!("Không tạo được thư mục dữ liệu LINE: {e}"))?;
        let path = line_dir.join("line.db");
        let conn = Connection::open(&path)
            .map_err(|e| format!("Không mở được CSDL LINE ({}): {e}", path.display()))?;
        let _ = conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -2000;
             PRAGMA journal_size_limit = 16777216;
             PRAGMA busy_timeout = 5000;",
        );
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS line_settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS line_conversations (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL DEFAULT '',
                avatar TEXT NOT NULL DEFAULT '',
                is_group INTEGER NOT NULL DEFAULT 0,
                last_text TEXT NOT NULL DEFAULT '',
                last_ts INTEGER NOT NULL DEFAULT 0,
                unread INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS line_messages (
                id TEXT PRIMARY KEY,
                chat_id TEXT NOT NULL,
                sender_id TEXT NOT NULL DEFAULT '',
                sender_name TEXT NOT NULL DEFAULT '',
                mine INTEGER NOT NULL DEFAULT 0,
                msg_type TEXT NOT NULL DEFAULT 'text',
                text TEXT NOT NULL DEFAULT '',
                media_url TEXT NOT NULL DEFAULT '',
                ts INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_line_msgs_chat_ts ON line_messages(chat_id, ts ASC);
            CREATE TABLE IF NOT EXISTS line_e2ee_self_keys (
                key_id INTEGER PRIMARY KEY,
                pub_b64 TEXT NOT NULL,
                priv_b64 TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS line_e2ee_peer_keys (
                mid TEXT NOT NULL,
                key_id INTEGER NOT NULL,
                pub_b64 TEXT NOT NULL,
                PRIMARY KEY (mid, key_id)
            );
            CREATE TABLE IF NOT EXISTS line_e2ee_group_keys (
                chat_id TEXT NOT NULL,
                key_id INTEGER NOT NULL,
                priv_b64 TEXT NOT NULL,
                PRIMARY KEY (chat_id, key_id)
            );
            CREATE TABLE IF NOT EXISTS line_contacts (
                mid TEXT PRIMARY KEY,
                name TEXT NOT NULL DEFAULT '',
                avatar TEXT NOT NULL DEFAULT ''
            );
            CREATE TABLE IF NOT EXISTS line_recent_stickers (
                stk_id TEXT PRIMARY KEY,
                pkg_id TEXT NOT NULL DEFAULT '1',
                stk_ver TEXT NOT NULL DEFAULT '1',
                last_ts INTEGER NOT NULL DEFAULT 0
            );",
        )
        .map_err(|e| format!("Lỗi khởi tạo schema line.db: {e}"))?;
        // Nâng cấp schema tương thích ngược (bỏ qua nếu cột đã tồn tại)
        for sql in [
            "ALTER TABLE line_conversations ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE line_conversations ADD COLUMN muted INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE line_conversations ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE line_conversations ADD COLUMN announced_msg_id TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE line_conversations ADD COLUMN announced_text TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE line_conversations ADD COLUMN member_count INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE line_conversations ADD COLUMN cleared_before_ts INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE line_messages ADD COLUMN reply_to_id TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE line_messages ADD COLUMN reactions TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE line_messages ADD COLUMN unsent INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE line_messages ADD COLUMN orig_text TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE line_messages ADD COLUMN orig_msg_type TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE line_messages ADD COLUMN orig_media_url TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE line_messages ADD COLUMN deleted_local INTEGER NOT NULL DEFAULT 0",
        ] {
            let _ = conn.execute(sql, []);
        }
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            path,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        let g = self.conn.lock().ok()?;
        g.query_row(
            "SELECT value FROM line_settings WHERE key = ?1",
            params![key],
            |r| r.get::<_, String>(0),
        )
        .ok()
    }

    pub fn set_setting(&self, key: &str, value: &str) {
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute(
                "INSERT INTO line_settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            );
        }
    }

    pub fn upsert_conversations(&self, items: &[LineConversation]) {
        let Ok(mut g) = self.conn.lock() else {
            return;
        };
        let Ok(tx) = g.transaction() else {
            return;
        };
        if let Ok(mut st) = tx.prepare(
            "INSERT INTO line_conversations (id, name, avatar, is_group, last_text, last_ts, unread, member_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                 name = CASE WHEN trim(excluded.name) != '' THEN excluded.name ELSE line_conversations.name END,
                 avatar = CASE WHEN trim(excluded.avatar) != '' THEN excluded.avatar ELSE line_conversations.avatar END,
                 is_group = excluded.is_group,
                 last_text = CASE
                     WHEN line_conversations.cleared_before_ts > 0 AND excluded.last_ts <= line_conversations.cleared_before_ts THEN line_conversations.last_text
                     WHEN excluded.last_ts >= line_conversations.last_ts AND trim(excluded.last_text) != '' THEN excluded.last_text
                     ELSE line_conversations.last_text
                 END,
                 last_ts = MAX(line_conversations.last_ts, excluded.last_ts),
                 unread = excluded.unread,
                 member_count = CASE WHEN excluded.member_count > 0 THEN excluded.member_count ELSE line_conversations.member_count END",
        ) {
            for c in items {
                if c.id.trim().is_empty() {
                    continue;
                }
                let _ = st.execute(params![
                    c.id,
                    c.name,
                    c.avatar,
                    if c.is_group { 1i64 } else { 0i64 },
                    c.last_text,
                    c.last_ts,
                    c.unread,
                    c.member_count,
                ]);
            }
        }
        let _ = tx.commit();
    }

    pub fn set_conversation_member_count(&self, chat_id: &str, count: i64) {
        if count <= 0 {
            return;
        }
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute(
                "UPDATE line_conversations SET member_count = ?2 WHERE id = ?1",
                params![chat_id, count],
            );
        }
    }

    pub fn list_conversations(&self) -> Vec<LineConversation> {
        let Ok(g) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut st) = g.prepare(
            "SELECT id, name, avatar, is_group, last_text, last_ts, unread, pinned, muted, hidden, announced_msg_id, announced_text, member_count
             FROM line_conversations WHERE hidden = 0 ORDER BY pinned DESC, last_ts DESC, name ASC",
        ) else {
            return Vec::new();
        };
        st.query_map([], |r| {
            Ok(LineConversation {
                id: r.get(0)?,
                name: r.get(1)?,
                avatar: r.get(2)?,
                is_group: r.get::<_, i64>(3)? != 0,
                last_text: r.get(4)?,
                last_ts: r.get(5)?,
                unread: r.get(6)?,
                pinned: r.get::<_, i64>(7).unwrap_or(0) != 0,
                muted: r.get::<_, i64>(8).unwrap_or(0) != 0,
                hidden: r.get::<_, i64>(9).unwrap_or(0) != 0,
                announced_msg_id: r.get::<_, String>(10).unwrap_or_default(),
                announced_text: r.get::<_, String>(11).unwrap_or_default(),
                member_count: r.get::<_, i64>(12).unwrap_or(0),
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn set_conversation_hidden(&self, chat_id: &str, hidden: bool) {
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute(
                "UPDATE line_conversations SET hidden = ?2 WHERE id = ?1",
                params![chat_id, if hidden { 1i64 } else { 0i64 }],
            );
        }
    }

    pub fn set_conversation_announcement(&self, chat_id: &str, msg_id: &str, text: &str) {
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute(
                "UPDATE line_conversations SET announced_msg_id = ?2, announced_text = ?3 WHERE id = ?1",
                params![chat_id, msg_id, text],
            );
        }
    }

    pub fn clear_conversation_messages_local(&self, chat_id: &str) {
        if let Ok(g) = self.conn.lock() {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let max_msg_ts: i64 = g
                .query_row(
                    "SELECT COALESCE(MAX(ts), 0) FROM line_messages WHERE chat_id = ?1",
                    params![chat_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let conv_last_ts: i64 = g
                .query_row(
                    "SELECT COALESCE(last_ts, 0) FROM line_conversations WHERE id = ?1",
                    params![chat_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let cut_ts = now_ms.max(max_msg_ts).max(conv_last_ts);
            let _ = g.execute(
                "DELETE FROM line_messages WHERE chat_id = ?1",
                params![chat_id],
            );
            let _ = g.execute(
                "UPDATE line_conversations
                 SET last_text = '',
                     unread = 0,
                     cleared_before_ts = MAX(cleared_before_ts, ?2)
                 WHERE id = ?1",
                params![chat_id, cut_ts],
            );
        }
    }

    /// Cập nhật lại `last_text` của hội thoại theo tin nhắn hợp lệ gần nhất (`deleted_local = 0`).
    fn refresh_conversation_preview_conn(g: &Connection, chat_id: &str) {
        if chat_id.trim().is_empty() {
            return;
        }
        let latest: Option<(String, i64)> = g
            .query_row(
                "SELECT text, ts FROM line_messages
                 WHERE chat_id = ?1 AND deleted_local = 0
                 ORDER BY ts DESC LIMIT 1",
                params![chat_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .ok();
        match latest {
            Some((txt, ts)) => {
                let _ = g.execute(
                    "UPDATE line_conversations SET last_text = ?2, last_ts = MAX(last_ts, ?3) WHERE id = ?1",
                    params![chat_id, txt, ts],
                );
            }
            None => {
                let _ = g.execute(
                    "UPDATE line_conversations SET last_text = '' WHERE id = ?1",
                    params![chat_id],
                );
            }
        }
    }

    /// Xoá mềm tin nhắn ở phía cục bộ (chuyển vào Thùng rác LINE để có thể khôi phục)
    /// và cập nhật ngay `last_text` của phòng chat nếu vừa xoá tin mới nhất.
    pub fn delete_message_local(&self, msg_id: &str) -> Option<String> {
        let Ok(g) = self.conn.lock() else {
            return None;
        };
        let chat_id: Option<String> = g
            .query_row(
                "SELECT chat_id FROM line_messages WHERE id = ?1",
                params![msg_id],
                |r| r.get(0),
            )
            .ok();
        let _ = g.execute(
            "UPDATE line_messages SET deleted_local = 1 WHERE id = ?1 AND deleted_local = 0",
            params![msg_id],
        );
        if let Some(ref cid) = chat_id {
            Self::refresh_conversation_preview_conn(&g, cid);
        }
        chat_id
    }

    /// Khôi phục một tin nhắn từ Thùng rác cục bộ về lại khung chat.
    pub fn restore_message_local(&self, msg_id: &str) -> Option<String> {
        let Ok(g) = self.conn.lock() else {
            return None;
        };
        let chat_id: Option<String> = g
            .query_row(
                "SELECT chat_id FROM line_messages WHERE id = ?1 AND deleted_local = 1",
                params![msg_id],
                |r| r.get(0),
            )
            .ok();
        let _ = g.execute(
            "UPDATE line_messages SET deleted_local = 0 WHERE id = ?1 AND deleted_local = 1",
            params![msg_id],
        );
        if let Some(ref cid) = chat_id {
            Self::refresh_conversation_preview_conn(&g, cid);
        }
        chat_id
    }

    /// Xoá vĩnh viễn một tin nhắn khỏi Thùng rác: xoá sạch nội dung và đặt tombstone `deleted_local = 2`
    /// để lần đồng bộ sau từ máy chủ LINE không bao giờ hồi sinh lại tin nhắn này.
    pub fn purge_message_local(&self, msg_id: &str) {
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute(
                "UPDATE line_messages
                 SET deleted_local = 2,
                     text = '',
                     media_url = '',
                     orig_text = '',
                     orig_msg_type = '',
                     orig_media_url = '',
                     reactions = ''
                 WHERE id = ?1",
                params![msg_id],
            );
        }
    }

    /// Dọn sạch toàn bộ tin nhắn đang nằm trong Thùng rác cục bộ (chuyển sang tombstone `deleted_local = 2`).
    pub fn clear_trash_local(&self) {
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute(
                "UPDATE line_messages
                 SET deleted_local = 2,
                     text = '',
                     media_url = '',
                     orig_text = '',
                     orig_msg_type = '',
                     orig_media_url = '',
                     reactions = ''
                 WHERE deleted_local = 1",
                [],
            );
        }
    }

    /// Danh sách tin nhắn LINE đã bị thu hồi (còn lưu nội dung gốc cục bộ nếu có).
    pub fn list_recalled_messages(&self, limit: usize) -> Vec<LineMessage> {
        let Ok(g) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut st) = g.prepare(
            "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local
             FROM line_messages
             WHERE unsent = 1 AND deleted_local = 0
             ORDER BY ts DESC LIMIT ?1",
        ) else {
            return Vec::new();
        };
        st.query_map(params![limit as i64], row_to_message)
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    /// Danh sách tin nhắn LINE đã bị thu hồi có `ts >= since_ts` (dùng cho Trạm NUC 24/7 đồng bộ về PC).
    pub fn list_recalled_since(&self, since_ts: i64, limit: usize) -> Vec<LineMessage> {
        let Ok(g) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut st) = g.prepare(
            "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local
             FROM line_messages
             WHERE unsent = 1 AND deleted_local = 0 AND ts >= ?1
             ORDER BY ts DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        st.query_map(params![since_ts, limit as i64], row_to_message)
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    /// Hợp nhất một tin nhắn đã bị thu hồi (kèm nội dung gốc `orig_text`/`orig_media_url`) kéo về từ Trạm NUC 24/7:
    /// - Nếu tin chưa tồn tại trên PC -> chèn mới với `unsent = 1` để hiện ngay trong Tab Tin thu hồi.
    /// - Nếu tin đã tồn tại trên PC (`deleted_local = 0`) -> điền bù `orig_text` / `orig_msg_type` / `orig_media_url` nếu còn thiếu.
    /// - Tuyệt đối không khôi phục các tin người dùng đã xoá (`deleted_local IN (1, 2)`).
    pub fn upsert_recalled_from_vault(&self, m: &LineMessage) -> bool {
        if m.id.trim().is_empty() || m.chat_id.trim().is_empty() {
            return false;
        }
        let Ok(g) = self.conn.lock() else {
            return false;
        };
        let orig_text = if !m.orig_text.trim().is_empty() {
            m.orig_text.as_str()
        } else {
            m.text.as_str()
        };
        let orig_type = if !m.orig_msg_type.trim().is_empty() {
            m.orig_msg_type.as_str()
        } else if !m.msg_type.trim().is_empty() {
            m.msg_type.as_str()
        } else {
            "text"
        };
        let orig_media = if !m.orig_media_url.trim().is_empty() {
            m.orig_media_url.as_str()
        } else {
            m.media_url.as_str()
        };
        g.execute(
            "INSERT INTO line_messages (
                 id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts,
                 reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local
             )
             VALUES (?1, ?2, ?3, ?4, ?5, 'text', '[Tin nhắn đã thu hồi]', '', ?6, ?7, '', 1, ?8, ?9, ?10, 0)
             ON CONFLICT(id) DO UPDATE SET
                 sender_name = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.sender_name WHEN trim(excluded.sender_name) != '' AND trim(line_messages.sender_name) = '' THEN excluded.sender_name ELSE line_messages.sender_name END,
                 unsent = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.unsent ELSE 1 END,
                 msg_type = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.msg_type ELSE 'text' END,
                 text = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.text ELSE '[Tin nhắn đã thu hồi]' END,
                 media_url = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.media_url ELSE '' END,
                 orig_text = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.orig_text WHEN trim(line_messages.orig_text) = '' THEN excluded.orig_text ELSE line_messages.orig_text END,
                 orig_msg_type = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.orig_msg_type WHEN trim(line_messages.orig_msg_type) = '' THEN excluded.orig_msg_type ELSE line_messages.orig_msg_type END,
                 orig_media_url = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.orig_media_url WHEN trim(line_messages.orig_media_url) = '' THEN excluded.orig_media_url ELSE line_messages.orig_media_url END",
            params![
                m.id,
                m.chat_id,
                m.sender_id,
                m.sender_name,
                if m.mine { 1i64 } else { 0i64 },
                m.ts,
                m.reply_to_id,
                orig_text,
                orig_type,
                orig_media,
            ],
        )
        .map(|n| n > 0)
        .unwrap_or(false)
    }

    /// Dọn bớt tin nhắn thường cũ hơn `cutoff_ts` trên NUC (giữ nguyên 100% tin đã thu hồi `unsent = 1`).
    pub fn prune_non_recalled_before(&self, cutoff_ts: i64) -> usize {
        if cutoff_ts <= 0 {
            return 0;
        }
        let Ok(g) = self.conn.lock() else {
            return 0;
        };
        g.execute(
            "DELETE FROM line_messages WHERE unsent = 0 AND deleted_local = 0 AND ts > 0 AND ts < ?1",
            params![cutoff_ts],
        )
        .unwrap_or(0)
    }

    /// Danh sách tin nhắn LINE trong Thùng rác cục bộ (đã xoá ở phía tôi).
    pub fn list_trashed_messages(&self, limit: usize) -> Vec<LineMessage> {
        let Ok(g) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut st) = g.prepare(
            "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local
             FROM line_messages
             WHERE deleted_local = 1
             ORDER BY ts DESC LIMIT ?1",
        ) else {
            return Vec::new();
        };
        st.query_map(params![limit as i64], row_to_message)
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    /// Trả về `(số_tin_thu_hồi, số_tin_thùng_rác)` trong `line.db`.
    pub fn recalled_and_trash_counts(&self) -> (i64, i64) {
        let Ok(g) = self.conn.lock() else {
            return (0, 0);
        };
        let recalled = g
            .query_row(
                "SELECT COUNT(*) FROM line_messages WHERE unsent = 1 AND deleted_local = 0",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0);
        let trashed = g
            .query_row(
                "SELECT COUNT(*) FROM line_messages WHERE deleted_local = 1",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0);
        (recalled, trashed)
    }

    pub fn set_conversation_pinned(&self, chat_id: &str, pinned: bool) {
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute(
                "UPDATE line_conversations SET pinned = ?2 WHERE id = ?1",
                params![chat_id, if pinned { 1i64 } else { 0i64 }],
            );
        }
    }

    pub fn set_conversation_muted(&self, chat_id: &str, muted: bool) {
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute(
                "UPDATE line_conversations SET muted = ?2 WHERE id = ?1",
                params![chat_id, if muted { 1i64 } else { 0i64 }],
            );
        }
    }

    pub fn is_conversation_muted(&self, chat_id: &str) -> bool {
        let Ok(g) = self.conn.lock() else {
            return false;
        };
        g.query_row(
            "SELECT muted FROM line_conversations WHERE id = ?1",
            params![chat_id],
            |r| r.get::<_, i64>(0),
        )
        .map(|v| v != 0)
        .unwrap_or(false)
    }

    pub fn mark_conversation_read(&self, chat_id: &str) {
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute(
                "UPDATE line_conversations SET unread = 0 WHERE id = ?1",
                params![chat_id],
            );
        }
    }

    pub fn total_unread(&self) -> i64 {
        let Ok(g) = self.conn.lock() else {
            return 0;
        };
        g.query_row(
            "SELECT COALESCE(SUM(unread), 0) FROM line_conversations",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
    }

    pub fn upsert_messages(&self, items: &[LineMessage]) -> usize {
        let Ok(mut g) = self.conn.lock() else {
            return 0;
        };
        let Ok(tx) = g.transaction() else {
            return 0;
        };
        let mut cleared_cache: std::collections::HashMap<String, i64> =
            std::collections::HashMap::new();
        let mut inserted = 0usize;
        if let Ok(mut st) = tx.prepare(
            "INSERT INTO line_messages (id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(id) DO UPDATE SET
                 sender_name = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.sender_name WHEN trim(excluded.sender_name) != '' THEN excluded.sender_name ELSE line_messages.sender_name END,
                 text = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.text WHEN line_messages.unsent = 1 THEN line_messages.text WHEN trim(excluded.text) != '' THEN excluded.text ELSE line_messages.text END,
                 media_url = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.media_url WHEN line_messages.unsent = 1 THEN '' WHEN trim(excluded.media_url) != '' THEN excluded.media_url ELSE line_messages.media_url END,
                 reply_to_id = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.reply_to_id WHEN trim(excluded.reply_to_id) != '' THEN excluded.reply_to_id ELSE line_messages.reply_to_id END,
                 reactions = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.reactions WHEN trim(excluded.reactions) != '' THEN excluded.reactions ELSE line_messages.reactions END,
                 unsent = CASE WHEN line_messages.deleted_local != 0 THEN line_messages.unsent ELSE MAX(line_messages.unsent, excluded.unsent) END",
        ) {
            for m in items {
                if m.id.trim().is_empty() || m.chat_id.trim().is_empty() {
                    continue;
                }
                let cleared_before = *cleared_cache.entry(m.chat_id.clone()).or_insert_with(|| {
                    tx.query_row(
                        "SELECT COALESCE(cleared_before_ts, 0) FROM line_conversations WHERE id = ?1",
                        params![&m.chat_id],
                        |r| r.get::<_, i64>(0),
                    )
                    .unwrap_or(0)
                });
                if cleared_before > 0 && m.ts > 0 && m.ts <= cleared_before {
                    continue;
                }
                if st
                    .execute(params![
                        m.id,
                        m.chat_id,
                        m.sender_id,
                        m.sender_name,
                        if m.mine { 1i64 } else { 0i64 },
                        m.msg_type,
                        m.text,
                        m.media_url,
                        m.ts,
                        m.reply_to_id,
                        m.reactions,
                        if m.unsent { 1i64 } else { 0i64 },
                    ])
                    .unwrap_or(0)
                    > 0
                {
                    inserted += 1;
                }
            }
        }
        let _ = tx.commit();
        inserted
    }

    pub fn messages_for(&self, chat_id: &str, limit: usize) -> Vec<LineMessage> {
        let Ok(g) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut st) = g.prepare(
            "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local
             FROM (
                 SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local
                 FROM line_messages WHERE chat_id = ?1 AND deleted_local = 0 ORDER BY ts DESC LIMIT ?2
             ) ORDER BY ts ASC",
        ) else {
            return Vec::new();
        };
        st.query_map(params![chat_id, limit as i64], row_to_message)
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn oldest_message_for(&self, chat_id: &str) -> Option<(String, i64)> {
        let g = self.conn.lock().ok()?;
        g.query_row(
            "SELECT id, ts FROM line_messages WHERE chat_id = ?1 AND deleted_local = 0 AND ts > 0 ORDER BY ts ASC LIMIT 1",
            params![chat_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .ok()
    }

    pub fn newest_ts_for(&self, chat_id: &str) -> i64 {
        let Ok(g) = self.conn.lock() else {
            return 0;
        };
        g.query_row(
            "SELECT COALESCE(MAX(ts), 0) FROM line_messages WHERE chat_id = ?1 AND deleted_local = 0",
            params![chat_id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
    }

    pub fn message_count_for(&self, chat_id: &str) -> usize {
        let Ok(g) = self.conn.lock() else {
            return 0;
        };
        g.query_row(
            "SELECT COUNT(*) FROM line_messages WHERE chat_id = ?1 AND deleted_local = 0",
            params![chat_id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as usize
    }

    /// Upsert danh sách tin nhắn và trả về ĐÚNG số lượng tin mới thực sự (chưa từng tồn tại trong DB).
    pub fn upsert_messages_returning_new(&self, items: &[LineMessage]) -> usize {
        if items.is_empty() {
            return 0;
        }
        let existing_ids: std::collections::HashSet<String> = {
            let Ok(g) = self.conn.lock() else {
                return 0;
            };
            let mut set = std::collections::HashSet::with_capacity(items.len());
            if let Ok(mut st) = g.prepare("SELECT 1 FROM line_messages WHERE id = ?1 LIMIT 1") {
                for m in items {
                    let id = m.id.trim();
                    if !id.is_empty() && st.exists(params![id]).unwrap_or(false) {
                        set.insert(id.to_string());
                    }
                }
            }
            set
        };
        let _ = self.upsert_messages(items);
        let mut new_cnt = 0usize;
        let mut seen_new = std::collections::HashSet::new();
        for m in items {
            let id = m.id.trim();
            if !id.is_empty() && !existing_ids.contains(id) && seen_new.insert(id.to_string()) {
                new_cnt += 1;
            }
        }
        new_cnt
    }

    /// Giải phóng bộ nhớ đệm SQLite & checkpoint WAL nhẹ nhàng khi app nhàn rỗi hoặc thu nhỏ khay.
    pub fn shrink_memory(&self) {
        if let Ok(g) = self.conn.try_lock() {
            let _ = g.execute_batch("PRAGMA wal_checkpoint(PASSIVE); PRAGMA shrink_memory;");
        }
    }

    pub fn mark_message_unsent(&self, msg_id: &str) -> Option<String> {
        let Ok(g) = self.conn.lock() else {
            return None;
        };
        let chat_id: Option<String> = g
            .query_row(
                "SELECT chat_id FROM line_messages WHERE id = ?1",
                params![msg_id],
                |r| r.get(0),
            )
            .ok();
        let _ = g.execute(
            "UPDATE line_messages
             SET orig_text = CASE WHEN trim(orig_text) = '' AND unsent = 0 THEN text ELSE orig_text END,
                 orig_msg_type = CASE WHEN trim(orig_msg_type) = '' AND unsent = 0 THEN msg_type ELSE orig_msg_type END,
                 orig_media_url = CASE WHEN trim(orig_media_url) = '' AND unsent = 0 THEN media_url ELSE orig_media_url END,
                 unsent = 1,
                 msg_type = 'text',
                 text = '[Tin nhắn đã thu hồi]',
                 media_url = ''
             WHERE id = ?1 AND deleted_local = 0",
            params![msg_id],
        );
        if let Some(ref cid) = chat_id {
            Self::refresh_conversation_preview_conn(&g, cid);
        }
        chat_id
    }

    /// Đối chiếu cửa sổ tin nhắn mới nhất trả về từ máy chủ LINE (`getRecentMessagesV2`):
    /// mọi tin nhắn hợp lệ (ID dạng số của LINE) có `ts > min_ts` từng lưu cục bộ
    /// nhưng đã biến mất khỏi danh sách mới nhất từ máy chủ LINE (bao gồm CẢ tin nhắn mới nhất
    /// vừa bị thu hồi lúc tắt app) sẽ được tự động đánh dấu thu hồi (`unsent = 1`, giữ nội dung gốc).
    pub fn reconcile_unsent_in_window(&self, chat_id: &str, fetched: &[LineMessage]) -> Vec<String> {
        if fetched.is_empty() {
            return Vec::new();
        }
        let mut min_ts = i64::MAX;
        let mut fetched_ids = std::collections::HashSet::with_capacity(fetched.len());
        for m in fetched {
            if m.ts > 0 {
                min_ts = min_ts.min(m.ts);
            }
            if !m.id.is_empty() {
                fetched_ids.insert(m.id.as_str());
            }
        }
        if min_ts == i64::MAX {
            return Vec::new();
        }
        let missing_ids: Vec<String> = {
            let Ok(g) = self.conn.lock() else {
                return Vec::new();
            };
            let Ok(mut st) = g.prepare(
                "SELECT id FROM line_messages
                 WHERE chat_id = ?1 AND deleted_local = 0 AND unsent = 0
                   AND ts > ?2",
            ) else {
                return Vec::new();
            };
            st.query_map(params![chat_id, min_ts], |r| r.get::<_, String>(0))
                .map(|rows| {
                    rows.flatten()
                        .filter(|id| {
                            !id.is_empty()
                                && id.chars().all(|c| c.is_ascii_digit())
                                && !fetched_ids.contains(id.as_str())
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        for mid in &missing_ids {
            let _ = self.mark_message_unsent(mid);
        }
        missing_ids
    }

    pub fn append_message_reaction(&self, msg_id: &str, emoji: &str) {
        let Ok(g) = self.conn.lock() else {
            return;
        };
        let cur: String = g
            .query_row(
                "SELECT reactions FROM line_messages WHERE id = ?1",
                params![msg_id],
                |r| r.get(0),
            )
            .unwrap_or_default();
        let mut parts: Vec<String> = cur
            .split_whitespace()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if !parts.iter().any(|p| p == emoji) {
            parts.push(emoji.to_string());
        }
        let next = parts.join(" ");
        let _ = g.execute(
            "UPDATE line_messages SET reactions = ?2 WHERE id = ?1",
            params![msg_id, next],
        );
    }

    pub fn search_messages(
        &self,
        query: &str,
        chat_id: Option<&str>,
        limit: usize,
    ) -> Vec<LineMessage> {
        let q = query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let pattern = format!("%{q}%");
        let Ok(g) = self.conn.lock() else {
            return Vec::new();
        };
        if let Some(cid) = chat_id {
            let Ok(mut st) = g.prepare(
                "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local
                 FROM line_messages
                 WHERE chat_id = ?1 AND deleted_local = 0 AND (text LIKE ?2 COLLATE NOCASE OR sender_name LIKE ?2 COLLATE NOCASE)
                 ORDER BY ts DESC LIMIT ?3",
            ) else {
                return Vec::new();
            };
            st.query_map(params![cid, pattern, limit as i64], row_to_message)
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default()
        } else {
            let Ok(mut st) = g.prepare(
                "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local
                 FROM line_messages
                 WHERE deleted_local = 0 AND (text LIKE ?1 COLLATE NOCASE OR sender_name LIKE ?1 COLLATE NOCASE)
                 ORDER BY ts DESC LIMIT ?2",
            ) else {
                return Vec::new();
            };
            st.query_map(params![pattern, limit as i64], row_to_message)
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default()
        }
    }

    pub fn media_messages_for(&self, chat_id: &str, kind: &str, limit: usize) -> Vec<LineMessage> {
        let Ok(g) = self.conn.lock() else {
            return Vec::new();
        };
        let sql = match kind {
            "image" => "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local FROM line_messages WHERE chat_id = ?1 AND msg_type = 'image' AND unsent = 0 AND deleted_local = 0 ORDER BY ts DESC LIMIT ?2",
            "video" => "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local FROM line_messages WHERE chat_id = ?1 AND msg_type = 'video' AND unsent = 0 AND deleted_local = 0 ORDER BY ts DESC LIMIT ?2",
            "media" => "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local FROM line_messages WHERE chat_id = ?1 AND msg_type IN ('image','video') AND unsent = 0 AND deleted_local = 0 ORDER BY ts DESC LIMIT ?2",
            "file" => "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local FROM line_messages WHERE chat_id = ?1 AND msg_type IN ('file','voice') AND unsent = 0 AND deleted_local = 0 ORDER BY ts DESC LIMIT ?2",
            "link" => "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local FROM line_messages WHERE chat_id = ?1 AND unsent = 0 AND deleted_local = 0 AND (text LIKE '%http://%' COLLATE NOCASE OR text LIKE '%https://%' COLLATE NOCASE) ORDER BY ts DESC LIMIT ?2",
            _ => "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent, orig_text, orig_msg_type, orig_media_url, deleted_local FROM line_messages WHERE chat_id = ?1 AND msg_type IN ('image','video','file','voice') AND unsent = 0 AND deleted_local = 0 ORDER BY ts DESC LIMIT ?2",
        };
        let Ok(mut st) = g.prepare(sql) else {
            return Vec::new();
        };
        st.query_map(params![chat_id, limit as i64], row_to_message)
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn list_contacts(&self) -> Vec<LineContact> {
        let Ok(g) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut st) = g.prepare(
            "SELECT mid, name, avatar FROM line_contacts WHERE trim(name) != '' ORDER BY name COLLATE NOCASE ASC",
        ) else {
            return Vec::new();
        };
        st.query_map([], |r| {
            Ok(LineContact {
                mid: r.get(0)?,
                name: r.get(1)?,
                avatar: r.get(2)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn clear_all(&self) {
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute_batch(
                "DELETE FROM line_messages;
                 DELETE FROM line_conversations;
                 DELETE FROM line_e2ee_self_keys;
                 DELETE FROM line_e2ee_peer_keys;
                 DELETE FROM line_e2ee_group_keys;
                 DELETE FROM line_contacts;",
            );
        }
    }

    pub fn upsert_contacts(&self, items: &[(String, String, String)]) {
        if items.is_empty() {
            return;
        }
        let Ok(mut g) = self.conn.lock() else {
            return;
        };
        let Ok(tx) = g.transaction() else {
            return;
        };
        if let Ok(mut st) = tx.prepare(
            "INSERT INTO line_contacts (mid, name, avatar)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(mid) DO UPDATE SET
                 name = CASE WHEN trim(excluded.name) != '' THEN excluded.name ELSE line_contacts.name END,
                 avatar = CASE WHEN trim(excluded.avatar) != '' THEN excluded.avatar ELSE line_contacts.avatar END",
        ) {
            for (mid, name, avatar) in items {
                if mid.trim().is_empty() {
                    continue;
                }
                let _ = st.execute(params![mid, name, avatar]);
            }
        }
        let _ = tx.commit();
    }

    pub fn get_contact_name(&self, mid: &str) -> Option<String> {
        let g = self.conn.lock().ok()?;
        let name: String = g
            .query_row(
                "SELECT name FROM line_contacts WHERE mid = ?1",
                params![mid],
                |r| r.get(0),
            )
            .ok()?;
        if name.trim().is_empty() {
            None
        } else {
            Some(name)
        }
    }

    pub fn upsert_self_e2ee_keys(&self, keys: &[E2eeKeyPair]) {
        let Ok(mut g) = self.conn.lock() else {
            return;
        };
        let Ok(tx) = g.transaction() else {
            return;
        };
        if let Ok(mut st) = tx.prepare(
            "INSERT INTO line_e2ee_self_keys (key_id, pub_b64, priv_b64)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key_id) DO UPDATE SET
                 pub_b64 = excluded.pub_b64,
                 priv_b64 = excluded.priv_b64",
        ) {
            for k in keys {
                let pub_b64 = base64::engine::general_purpose::STANDARD.encode(k.pub_key);
                let priv_b64 = base64::engine::general_purpose::STANDARD.encode(k.priv_key);
                let _ = st.execute(params![k.key_id as i64, pub_b64, priv_b64]);
            }
        }
        let _ = tx.commit();
    }

    pub fn has_self_e2ee_keys(&self) -> bool {
        let Ok(g) = self.conn.lock() else {
            return false;
        };
        g.query_row("SELECT COUNT(*) FROM line_e2ee_self_keys", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap_or(0)
            > 0
    }

    pub fn get_self_e2ee_key(&self, key_id: i32) -> Option<E2eeKeyPair> {
        let g = self.conn.lock().ok()?;
        let row = g
            .query_row(
                "SELECT key_id, pub_b64, priv_b64 FROM line_e2ee_self_keys WHERE key_id = ?1",
                params![key_id as i64],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
            )
            .ok()?;
        decode_self_key_row(row)
    }

    pub fn latest_self_e2ee_key(&self) -> Option<E2eeKeyPair> {
        let g = self.conn.lock().ok()?;
        let row = g
            .query_row(
                "SELECT key_id, pub_b64, priv_b64 FROM line_e2ee_self_keys ORDER BY key_id DESC LIMIT 1",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
            )
            .ok()?;
        decode_self_key_row(row)
    }

    pub fn upsert_peer_e2ee_key(&self, mid: &str, key_id: i32, pub_key: &[u8; 32]) {
        if let Ok(g) = self.conn.lock() {
            let b64 = base64::engine::general_purpose::STANDARD.encode(pub_key);
            let _ = g.execute(
                "INSERT INTO line_e2ee_peer_keys (mid, key_id, pub_b64)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(mid, key_id) DO UPDATE SET pub_b64 = excluded.pub_b64",
                params![mid, key_id as i64, b64],
            );
        }
    }

    pub fn get_peer_e2ee_key(&self, mid: &str, key_id: i32) -> Option<[u8; 32]> {
        let g = self.conn.lock().ok()?;
        let b64: String = g
            .query_row(
                "SELECT pub_b64 FROM line_e2ee_peer_keys WHERE mid = ?1 AND key_id = ?2",
                params![mid, key_id as i64],
                |r| r.get(0),
            )
            .ok()?;
        decode_b64_32(&b64)
    }

    pub fn upsert_group_e2ee_key(&self, chat_id: &str, key: &E2eeGroupKey) {
        if let Ok(g) = self.conn.lock() {
            let b64 = base64::engine::general_purpose::STANDARD.encode(key.priv_key);
            let _ = g.execute(
                "INSERT INTO line_e2ee_group_keys (chat_id, key_id, priv_b64)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(chat_id, key_id) DO UPDATE SET priv_b64 = excluded.priv_b64",
                params![chat_id, key.key_id as i64, b64],
            );
        }
    }

    pub fn get_group_e2ee_key(&self, chat_id: &str, key_id: i32) -> Option<E2eeGroupKey> {
        let g = self.conn.lock().ok()?;
        let b64: String = g
            .query_row(
                "SELECT priv_b64 FROM line_e2ee_group_keys WHERE chat_id = ?1 AND key_id = ?2",
                params![chat_id, key_id as i64],
                |r| r.get(0),
            )
            .ok()?;
        let priv_key = decode_b64_32(&b64)?;
        Some(E2eeGroupKey { key_id, priv_key })
    }

    pub fn latest_group_e2ee_key(&self, chat_id: &str) -> Option<E2eeGroupKey> {
        let g = self.conn.lock().ok()?;
        let (kid, b64): (i64, String) = g
            .query_row(
                "SELECT key_id, priv_b64 FROM line_e2ee_group_keys WHERE chat_id = ?1 ORDER BY key_id DESC LIMIT 1",
                params![chat_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()?;
        let priv_key = decode_b64_32(&b64)?;
        Some(E2eeGroupKey {
            key_id: kid as i32,
            priv_key,
        })
    }

    pub fn rename_conversation(&self, chat_id: &str, new_name: &str) {
        let clean = new_name.trim();
        if clean.is_empty() {
            return;
        }
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute(
                "UPDATE line_conversations SET name = ?2 WHERE id = ?1",
                params![chat_id, clean],
            );
        }
    }

    pub fn remove_conversation(&self, chat_id: &str) {
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute("DELETE FROM line_conversations WHERE id = ?1", params![chat_id]);
        }
    }

    pub fn record_recent_sticker(&self, pkg_id: &str, stk_id: &str, stk_ver: &str, ts: i64) {
        let sid = stk_id.trim();
        if sid.is_empty() {
            return;
        }
        let pid = if pkg_id.trim().is_empty() { "1" } else { pkg_id.trim() };
        let ver = if stk_ver.trim().is_empty() { "1" } else { stk_ver.trim() };
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute(
                "INSERT INTO line_recent_stickers (stk_id, pkg_id, stk_ver, last_ts)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(stk_id) DO UPDATE SET pkg_id = excluded.pkg_id, stk_ver = excluded.stk_ver, last_ts = excluded.last_ts",
                params![sid, pid, ver, ts],
            );
        }
    }

    pub fn list_recent_stickers(&self, limit: usize) -> Vec<LineStickerItem> {
        let Ok(g) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut st) = g.prepare(
            "SELECT pkg_id, stk_id, stk_ver FROM line_recent_stickers ORDER BY last_ts DESC LIMIT ?1",
        ) else {
            return Vec::new();
        };
        let mut out: Vec<LineStickerItem> = st
            .query_map(params![limit as i64], |r| {
                Ok(LineStickerItem {
                    pkg_id: r.get(0)?,
                    stk_id: r.get(1)?,
                    stk_ver: r.get(2)?,
                })
            })
            .ok()
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default();
        // Bổ sung các sticker từng xuất hiện trong lịch sử chat nếu bảng recent còn ít
        if out.len() < limit {
            if let Ok(mut st2) = g.prepare(
                "SELECT media_url, MAX(ts) AS mts FROM line_messages
                 WHERE msg_type = 'sticker' AND media_url LIKE 'line-stk://%'
                 GROUP BY media_url ORDER BY mts DESC LIMIT ?1",
            ) {
                if let Ok(rows) = st2.query_map(params![limit as i64], |r| r.get::<_, String>(0)) {
                    for url in rows.flatten() {
                        if let Some(sid) = url.strip_prefix("line-stk://") {
                            let clean = sid.trim();
                            if !clean.is_empty() && !out.iter().any(|x| x.stk_id == clean) {
                                out.push(LineStickerItem {
                                    pkg_id: "1".into(),
                                    stk_id: clean.to_string(),
                                    stk_ver: "1".into(),
                                });
                                if out.len() >= limit {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

fn row_to_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<LineMessage> {
    Ok(LineMessage {
        id: r.get(0)?,
        chat_id: r.get(1)?,
        sender_id: r.get(2)?,
        sender_name: r.get(3)?,
        mine: r.get::<_, i64>(4)? != 0,
        msg_type: r.get(5)?,
        text: r.get(6)?,
        media_url: r.get(7)?,
        ts: r.get(8)?,
        reply_to_id: r.get::<_, String>(9).unwrap_or_default(),
        reactions: r.get::<_, String>(10).unwrap_or_default(),
        unsent: r.get::<_, i64>(11).unwrap_or(0) != 0,
        orig_text: r.get::<_, String>(12).unwrap_or_default(),
        orig_msg_type: r.get::<_, String>(13).unwrap_or_default(),
        orig_media_url: r.get::<_, String>(14).unwrap_or_default(),
        deleted_local: r.get::<_, i64>(15).unwrap_or(0) != 0,
    })
}

fn decode_b64_32(s: &str) -> Option<[u8; 32]> {
    let raw = base64::engine::general_purpose::STANDARD.decode(s.trim()).ok()?;
    raw.try_into().ok()
}

fn decode_self_key_row((kid, pub_b64, priv_b64): (i64, String, String)) -> Option<E2eeKeyPair> {
    Some(E2eeKeyPair {
        key_id: kid as i32,
        pub_key: decode_b64_32(&pub_b64)?,
        priv_key: decode_b64_32(&priv_b64)?,
    })
}
