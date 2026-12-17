//! CSDL SQLite cục bộ độc lập cho nền tảng LINE trong DPZalo:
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
            "ALTER TABLE line_messages ADD COLUMN reply_to_id TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE line_messages ADD COLUMN reactions TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE line_messages ADD COLUMN unsent INTEGER NOT NULL DEFAULT 0",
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
            "INSERT INTO line_conversations (id, name, avatar, is_group, last_text, last_ts, unread)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                 name = CASE WHEN trim(excluded.name) != '' THEN excluded.name ELSE line_conversations.name END,
                 avatar = CASE WHEN trim(excluded.avatar) != '' THEN excluded.avatar ELSE line_conversations.avatar END,
                 is_group = excluded.is_group,
                 last_text = CASE WHEN excluded.last_ts >= line_conversations.last_ts AND trim(excluded.last_text) != '' THEN excluded.last_text ELSE line_conversations.last_text END,
                 last_ts = MAX(line_conversations.last_ts, excluded.last_ts),
                 unread = excluded.unread",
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
                ]);
            }
        }
        let _ = tx.commit();
    }

    pub fn list_conversations(&self) -> Vec<LineConversation> {
        let Ok(g) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut st) = g.prepare(
            "SELECT id, name, avatar, is_group, last_text, last_ts, unread, pinned, muted, hidden, announced_msg_id, announced_text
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
            let _ = g.execute(
                "DELETE FROM line_messages WHERE chat_id = ?1",
                params![chat_id],
            );
            let _ = g.execute(
                "UPDATE line_conversations SET last_text = '', unread = 0 WHERE id = ?1",
                params![chat_id],
            );
        }
    }

    pub fn delete_message_local(&self, msg_id: &str) {
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute("DELETE FROM line_messages WHERE id = ?1", params![msg_id]);
        }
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
        let mut inserted = 0usize;
        if let Ok(mut st) = tx.prepare(
            "INSERT INTO line_messages (id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(id) DO UPDATE SET
                 sender_name = CASE WHEN trim(excluded.sender_name) != '' THEN excluded.sender_name ELSE line_messages.sender_name END,
                 text = CASE WHEN line_messages.unsent = 1 THEN line_messages.text WHEN trim(excluded.text) != '' THEN excluded.text ELSE line_messages.text END,
                 media_url = CASE WHEN line_messages.unsent = 1 THEN '' WHEN trim(excluded.media_url) != '' THEN excluded.media_url ELSE line_messages.media_url END,
                 reply_to_id = CASE WHEN trim(excluded.reply_to_id) != '' THEN excluded.reply_to_id ELSE line_messages.reply_to_id END,
                 reactions = CASE WHEN trim(excluded.reactions) != '' THEN excluded.reactions ELSE line_messages.reactions END,
                 unsent = MAX(line_messages.unsent, excluded.unsent)",
        ) {
            for m in items {
                if m.id.trim().is_empty() || m.chat_id.trim().is_empty() {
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
            "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent
             FROM (
                 SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent
                 FROM line_messages WHERE chat_id = ?1 ORDER BY ts DESC LIMIT ?2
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
            "SELECT id, ts FROM line_messages WHERE chat_id = ?1 AND ts > 0 ORDER BY ts ASC LIMIT 1",
            params![chat_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .ok()
    }

    pub fn mark_message_unsent(&self, msg_id: &str) {
        if let Ok(g) = self.conn.lock() {
            let _ = g.execute(
                "UPDATE line_messages SET unsent = 1, msg_type = 'text', text = '[Tin nhắn đã thu hồi]', media_url = '' WHERE id = ?1",
                params![msg_id],
            );
        }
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
                "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent
                 FROM line_messages
                 WHERE chat_id = ?1 AND (text LIKE ?2 COLLATE NOCASE OR sender_name LIKE ?2 COLLATE NOCASE)
                 ORDER BY ts DESC LIMIT ?3",
            ) else {
                return Vec::new();
            };
            st.query_map(params![cid, pattern, limit as i64], row_to_message)
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default()
        } else {
            let Ok(mut st) = g.prepare(
                "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent
                 FROM line_messages
                 WHERE text LIKE ?1 COLLATE NOCASE OR sender_name LIKE ?1 COLLATE NOCASE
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
            "image" => "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent FROM line_messages WHERE chat_id = ?1 AND msg_type = 'image' AND unsent = 0 ORDER BY ts DESC LIMIT ?2",
            "video" => "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent FROM line_messages WHERE chat_id = ?1 AND msg_type = 'video' AND unsent = 0 ORDER BY ts DESC LIMIT ?2",
            "file" => "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent FROM line_messages WHERE chat_id = ?1 AND msg_type IN ('file','voice') AND unsent = 0 ORDER BY ts DESC LIMIT ?2",
            _ => "SELECT id, chat_id, sender_id, sender_name, mine, msg_type, text, media_url, ts, reply_to_id, reactions, unsent FROM line_messages WHERE chat_id = ?1 AND msg_type IN ('image','video','file','voice') AND unsent = 0 ORDER BY ts DESC LIMIT ?2",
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
