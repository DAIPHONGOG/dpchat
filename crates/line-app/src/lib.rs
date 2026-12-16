//! Crate lõi quản lý nền tảng LINE cá nhân kết nối TRỰC TIẾP (Pure Rust Thrift Compact):
//! hoạt động từ bất cứ đâu giống Zalo, không cần NUC Bridge hay máy chủ trung gian.

pub mod db;
pub mod protocol;
pub mod thrift;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use db::{LineConversation, LineDb, LineMessage, LineProfile};
pub use protocol::{DirectQrSession, LineDirectClient, LineSession};

#[derive(Clone)]
pub struct LineCore {
    pub line_dir: PathBuf,
    pub db: LineDb,
    pub direct: LineDirectClient,
    session: Arc<Mutex<Option<LineSession>>>,
}

impl LineCore {
    pub fn open(app_data_dir: &Path) -> Result<Self, String> {
        let line_dir = app_data_dir.join("platforms").join("line");
        let db = LineDb::open(&line_dir)?;
        let saved = LineSession::load(&line_dir);
        Ok(Self {
            line_dir,
            db,
            direct: LineDirectClient::new(),
            session: Arc::new(Mutex::new(saved)),
        })
    }

    pub fn current_session(&self) -> Option<LineSession> {
        self.session.lock().ok().and_then(|g| g.clone())
    }

    pub fn save_session(&self, sess: LineSession) -> Result<(), String> {
        sess.save(&self.line_dir)?;
        if let Ok(mut g) = self.session.lock() {
            *g = Some(sess);
        }
        Ok(())
    }

    pub fn saved_certificate(&self) -> String {
        self.db.setting("line_certificate").unwrap_or_default()
    }

    pub fn save_certificate(&self, cert: &str) {
        if !cert.trim().is_empty() {
            self.db.set_setting("line_certificate", cert.trim());
        }
    }

    /// Kiểm tra phiên LINE đã lưu còn hợp lệ hay không bằng `getProfile` trực tiếp.
    pub async fn restore_and_verify_session(&self) -> Option<LineSession> {
        let mut sess = self.current_session()?;
        if let Ok(prof) = self.direct.get_profile(&sess.auth_token).await {
            if !prof.mid.is_empty() {
                sess.mid = prof.mid.clone();
            }
            sess.profile = prof;
            let _ = self.save_session(sess.clone());
            return Some(sess);
        }
        Some(sess)
    }

    pub async fn start_qr_direct(&self) -> Result<DirectQrSession, String> {
        self.direct.start_qr_session().await
    }

    pub async fn wait_qr_scanned(&self, qr: &DirectQrSession) -> Result<(), String> {
        self.direct.wait_qr_scanned(qr).await
    }

    pub async fn try_verify_saved_cert(&self, auth_session_id: &str) -> bool {
        let cert = self.saved_certificate();
        self.direct.verify_certificate(auth_session_id, &cert).await
    }

    pub async fn create_pin_code(&self, auth_session_id: &str) -> Result<String, String> {
        self.direct.create_pin_code(auth_session_id).await
    }

    pub async fn wait_pin_verified(&self, qr: &DirectQrSession) -> Result<(), String> {
        self.direct.wait_pin_verified(qr).await
    }

    pub async fn finish_qr_login(&self, qr: &DirectQrSession) -> Result<LineSession, String> {
        let sess = self.direct.finish_qr_login(qr).await?;
        self.save_certificate(&sess.certificate);
        self.save_session(sess.clone())?;
        Ok(sess)
    }

    pub fn logout(&self) {
        if let Ok(mut g) = self.session.lock() {
            *g = None;
        }
        LineSession::remove(&self.line_dir);
        self.db.clear_all();
    }

    pub async fn sync_conversations(&self) -> Result<Vec<LineConversation>, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let list = self
            .direct
            .fetch_conversations(&sess.auth_token, &sess.mid)
            .await?;
        self.db.upsert_conversations(&list);
        Ok(self.db.list_conversations())
    }

    pub async fn sync_messages(
        &self,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<LineMessage>, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let list = self
            .direct
            .fetch_messages(&sess.auth_token, &sess.mid, chat_id, limit)
            .await?;
        self.db.upsert_messages(&list);
        self.db.mark_conversation_read(chat_id);
        Ok(self.db.messages_for(chat_id, limit))
    }

    pub async fn send_text(&self, chat_id: &str, text: &str) -> Result<LineMessage, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let msg = self
            .direct
            .send_text(&sess.auth_token, &sess.mid, chat_id, text)
            .await?;
        self.db.upsert_messages(std::slice::from_ref(&msg));
        Ok(msg)
    }

    pub async fn poll_operations(&self) -> Result<Vec<LineMessage>, String> {
        let mut sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let (new_rev, msgs) = self
            .direct
            .fetch_operations(&sess.auth_token, &sess.mid, sess.last_revision)
            .await?;
        if new_rev > sess.last_revision {
            sess.last_revision = new_rev;
            let _ = self.save_session(sess);
        }
        if !msgs.is_empty() {
            self.db.upsert_messages(&msgs);
        }
        Ok(msgs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let d = std::env::temp_dir().join(format!(
            "dpzalo_line_{tag}_{}_{stamp}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&d);
        d
    }

    #[test]
    fn line_db_and_session_roundtrip_and_dedup() {
        let dir = tmp_dir("direct");
        let core = LineCore::open(&dir).expect("open LineCore");

        let sess = LineSession {
            mid: "u_me_01".into(),
            auth_token: "tok_direct_123".into(),
            refresh_token: "ref_456".into(),
            certificate: "cert_789".into(),
            profile: LineProfile {
                mid: "u_me_01".into(),
                name: "DP LINE".into(),
                avatar: String::new(),
            },
            last_revision: 42,
        };
        core.save_session(sess.clone()).unwrap();
        let loaded = LineSession::load(&core.line_dir).expect("reload session");
        assert_eq!(loaded.auth_token, "tok_direct_123");
        assert_eq!(loaded.last_revision, 42);

        core.db.upsert_conversations(&[LineConversation {
            id: "u_line_001".into(),
            name: "Khách hàng LINE".into(),
            avatar: String::new(),
            is_group: false,
            last_text: "Chào bạn".into(),
            last_ts: 1700000100000,
            unread: 2,
        }]);
        assert_eq!(core.db.total_unread(), 2);

        let m1 = LineMessage {
            id: "m1".into(),
            chat_id: "u_line_001".into(),
            sender_id: "u_line_001".into(),
            sender_name: "Khách hàng LINE".into(),
            mine: false,
            msg_type: "text".into(),
            text: "Xin chào từ LINE Direct".into(),
            media_url: String::new(),
            ts: 1700000100000,
        };
        core.db.upsert_messages(&[m1.clone(), m1]);
        let msgs = core.db.messages_for("u_line_001", 50);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].text, "Xin chào từ LINE Direct");

        core.db.mark_conversation_read("u_line_001");
        assert_eq!(core.db.total_unread(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
