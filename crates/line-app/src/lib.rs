//! Crate lõi quản lý nền tảng LINE cá nhân trong DPZalo (độc lập với `zalo-app`).

pub mod client;
pub mod db;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use client::{BridgeHealth, LineBridgeConfig, LineClient, LineEventsResponse, LineQrPoll, LineQrStart};
pub use db::{LineConversation, LineDb, LineMessage, LineProfile};

#[derive(Clone)]
pub struct LineCore {
    pub line_dir: PathBuf,
    pub db: LineDb,
    pub client: LineClient,
    config: Arc<Mutex<LineBridgeConfig>>,
}

impl LineCore {
    pub fn open(app_data_dir: &Path) -> Result<Self, String> {
        let line_dir = app_data_dir.join("platforms").join("line");
        let db = LineDb::open(&line_dir)?;
        let cfg = LineBridgeConfig::load(&line_dir);
        Ok(Self {
            line_dir,
            db,
            client: LineClient::new(),
            config: Arc::new(Mutex::new(cfg)),
        })
    }

    pub fn config(&self) -> LineBridgeConfig {
        self.config
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn save_config(&self, cfg: LineBridgeConfig) -> Result<(), String> {
        cfg.save(&self.line_dir)?;
        if let Ok(mut g) = self.config.lock() {
            *g = cfg;
        }
        Ok(())
    }

    pub async fn health(&self) -> Result<BridgeHealth, String> {
        let cfg = self.config();
        self.client.health(&cfg).await
    }

    pub async fn qr_start(&self) -> Result<LineQrStart, String> {
        let cfg = self.config();
        self.client.qr_start(&cfg).await
    }

    pub async fn qr_poll(&self, session_id: &str) -> Result<LineQrPoll, String> {
        let cfg = self.config();
        self.client.qr_poll(&cfg, session_id).await
    }

    pub async fn logout(&self) -> Result<(), String> {
        let cfg = self.config();
        self.client.logout(&cfg).await?;
        self.db.clear_all();
        Ok(())
    }

    pub async fn sync_conversations(&self) -> Result<Vec<LineConversation>, String> {
        let cfg = self.config();
        let list = self.client.fetch_conversations(&cfg).await?;
        self.db.upsert_conversations(&list);
        Ok(self.db.list_conversations())
    }

    pub async fn sync_messages(&self, chat_id: &str, limit: usize) -> Result<Vec<LineMessage>, String> {
        let cfg = self.config();
        let list = self.client.fetch_messages(&cfg, chat_id, limit).await?;
        self.db.upsert_messages(&list);
        self.db.mark_conversation_read(chat_id);
        Ok(self.db.messages_for(chat_id, limit))
    }

    pub async fn send_text(&self, chat_id: &str, text: &str) -> Result<LineMessage, String> {
        let cfg = self.config();
        let msg = self.client.send_text(&cfg, chat_id, text).await?;
        self.db.upsert_messages(std::slice::from_ref(&msg));
        Ok(msg)
    }

    pub async fn send_image(&self, chat_id: &str, path: &Path) -> Result<LineMessage, String> {
        let cfg = self.config();
        let msg = self.client.send_image_file(&cfg, chat_id, path).await?;
        self.db.upsert_messages(std::slice::from_ref(&msg));
        Ok(msg)
    }

    pub async fn poll_events(&self, since_ts: i64) -> Result<LineEventsResponse, String> {
        let cfg = self.config();
        let res = self.client.poll_events(&cfg, since_ts).await?;
        let mut new_msgs = Vec::new();
        for ev in &res.events {
            if let Some(mval) = ev.get("message") {
                if let Ok(msg) = serde_json::from_value::<LineMessage>(mval.clone()) {
                    new_msgs.push(msg);
                }
            }
        }
        if !new_msgs.is_empty() {
            self.db.upsert_messages(&new_msgs);
        }
        Ok(res)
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
        let d = std::env::temp_dir().join(format!("dpzalo_line_{tag}_{}_{stamp}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        d
    }

    #[test]
    fn line_db_and_config_roundtrip_and_dedup() {
        let dir = tmp_dir("core");
        let core = LineCore::open(&dir).expect("open LineCore");

        let cfg = LineBridgeConfig {
            bridge_url: "http://192.168.5.200:8788".into(),
            bridge_token: "tok-secret-123".into(),
        };
        core.save_config(cfg.clone()).unwrap();
        assert_eq!(LineBridgeConfig::load(&core.line_dir), cfg);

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
        assert_eq!(core.db.list_conversations().len(), 1);

        let m1 = LineMessage {
            id: "m1".into(),
            chat_id: "u_line_001".into(),
            sender_id: "u_line_001".into(),
            sender_name: "Khách hàng LINE".into(),
            mine: false,
            msg_type: "text".into(),
            text: "Xin chào từ LINE".into(),
            media_url: String::new(),
            ts: 1700000100000,
        };
        core.db.upsert_messages(&[m1.clone(), m1]);
        let msgs = core.db.messages_for("u_line_001", 50);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].text, "Xin chào từ LINE");

        core.db.mark_conversation_read("u_line_001");
        assert_eq!(core.db.total_unread(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
