//! Crate lõi quản lý nền tảng LINE cá nhân kết nối TRỰC TIẾP (Pure Rust Thrift Compact):
//! hoạt động từ bất cứ đâu giống Zalo, không cần NUC Bridge hay máy chủ trung gian.

pub mod accounts;
pub mod db;
pub mod e2ee;
pub mod protocol;
pub mod thrift;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use accounts::LineAccountSummary;
pub use db::{LineContact, LineConversation, LineDb, LineMessage, LineProfile, LineStickerItem};
pub use protocol::{
    build_line_mention_metadata, reaction_code_to_emoji, save_image_bytes_as_jpg, DirectQrSession,
    LineAlbum, LineAlbumPhoto, LineDirectClient, LineMentionTarget, LinePollBatch, LineSession,
};

/// Định nghĩa một gói Sticker miễn phí mặc định của LINE (có PNG gốc trên CDN LINE).
#[derive(Clone, Copy, Debug)]
pub struct LineStickerPack {
    pub name: &'static str,
    pub pkg_id: &'static str,
    pub stk_ver: &'static str,
    pub stk_ids: &'static [&'static str],
}

pub const DEFAULT_LINE_STICKER_PACKS: &[LineStickerPack] = &[
    LineStickerPack {
        name: "Moon",
        pkg_id: "1",
        stk_ver: "1",
        stk_ids: &[
            "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16",
            "17", "21", "100", "101",
        ],
    },
    LineStickerPack {
        name: "Brown & Cony",
        pkg_id: "2",
        stk_ver: "1",
        stk_ids: &[
            "18", "19", "20", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31", "32",
            "33", "34", "35", "36", "37", "38",
        ],
    },
    LineStickerPack {
        name: "Sally & Friends",
        pkg_id: "3",
        stk_ver: "1",
        stk_ids: &[
            "180", "181", "182", "183", "184", "185", "186", "187", "188", "189", "190", "191",
            "192", "193", "194", "195", "196", "197", "198", "199",
        ],
    },
    LineStickerPack {
        name: "James & Boss",
        pkg_id: "4",
        stk_ver: "1",
        stk_ids: &[
            "260", "261", "262", "263", "264", "265", "266", "267", "268", "269", "270", "271",
            "272", "273", "274", "275", "276", "277", "278", "279",
        ],
    },
];

/// Tóm tắt kết quả đồng bộ bù im lặng khi mở ứng dụng của nền tảng LINE.
#[derive(Clone, Debug, Default)]
pub struct LineSilentSyncSummary {
    pub rooms_checked: usize,
    pub new_messages: usize,
    pub unsent_reconciled: usize,
    pub affected_chats: Vec<String>,
    pub ts: i64,
}

#[derive(Clone)]
pub struct LineCore {
    pub base_line_dir: PathBuf,
    pub line_dir: PathBuf,
    pub db: LineDb,
    pub direct: LineDirectClient,
    session: Arc<Mutex<Option<LineSession>>>,
}

impl LineCore {
    pub fn open(app_data_dir: &Path) -> Result<Self, String> {
        let base_line_dir = app_data_dir.join("platforms").join("line");
        let active_dir = accounts::active_account_dir(&base_line_dir);
        Self::open_in_dir(base_line_dir, active_dir)
    }

    pub fn open_in_dir(base_line_dir: PathBuf, line_dir: PathBuf) -> Result<Self, String> {
        let db = LineDb::open(&line_dir)?;
        let saved = LineSession::load(&line_dir);
        if let Some(ref s) = saved {
            if !s.mid.is_empty() {
                let _ = accounts::register_or_update_account(
                    &base_line_dir,
                    &line_dir,
                    &s.mid,
                    &s.profile.name,
                    &s.profile.avatar,
                    false,
                );
            }
        }
        Ok(Self {
            base_line_dir,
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
        if !sess.mid.is_empty() {
            let _ = accounts::register_or_update_account(
                &self.base_line_dir,
                &self.line_dir,
                &sess.mid,
                &sess.profile.name,
                &sess.profile.avatar,
                true,
            );
        }
        if let Ok(mut g) = self.session.lock() {
            *g = Some(sess);
        }
        Ok(())
    }

    pub fn saved_certificate(&self) -> String {
        let cur_dev = protocol::current_device_type();
        let cert_dev = self
            .db
            .setting("line_certificate_device")
            .unwrap_or_default();
        if !cert_dev.is_empty() && cert_dev != cur_dev {
            return String::new();
        }
        // Chứng chỉ lưu từ bản cũ chưa gắn nhãn thiết bị chỉ hợp lệ cho mặc định DESKTOPWIN.
        if cert_dev.is_empty() && cur_dev != "DESKTOPWIN" {
            return String::new();
        }
        self.db.setting("line_certificate").unwrap_or_default()
    }

    pub fn save_certificate(&self, cert: &str) {
        if !cert.trim().is_empty() {
            self.db.set_setting("line_certificate", cert.trim());
            self.db
                .set_setting("line_certificate_device", protocol::current_device_type());
        }
    }

    /// Kiểm tra phiên LINE đã lưu còn hợp lệ hay không bằng `getProfile` trực tiếp;
    /// tự khởi tạo mốc `last_revision` nếu chưa có và tự làm mới token khi cần.
    pub async fn restore_and_verify_session(&self) -> Option<LineSession> {
        let mut sess = self.current_session()?;
        let prof_res = self.direct.get_profile(&sess.auth_token).await;
        match prof_res {
            Ok(prof) => {
                if !prof.mid.is_empty() {
                    sess.mid = prof.mid.clone();
                }
                sess.profile = prof;
            }
            Err(err) if is_token_refresh_error(&err) => {
                if let Ok((new_tok, new_ref)) = self
                    .direct
                    .refresh_access_token(&sess.auth_token, &sess.refresh_token)
                    .await
                {
                    sess.auth_token = new_tok;
                    sess.refresh_token = new_ref;
                    if let Ok(prof) = self.direct.get_profile(&sess.auth_token).await {
                        if !prof.mid.is_empty() {
                            sess.mid = prof.mid.clone();
                        }
                        sess.profile = prof;
                    }
                }
            }
            Err(_) => {}
        }
        if sess.last_revision == 0 {
            if let Ok(rev) = self.direct.get_last_op_revision(&sess.auth_token).await {
                sess.last_revision = rev;
            }
        }
        let _ = self.save_session(sess.clone());
        Some(sess)
    }

    async fn try_refresh_current_session(&self) -> Result<LineSession, String> {
        let mut sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let (new_tok, new_ref) = self
            .direct
            .refresh_access_token(&sess.auth_token, &sess.refresh_token)
            .await?;
        sess.auth_token = new_tok;
        sess.refresh_token = new_ref;
        self.save_session(sess.clone())?;
        Ok(sess)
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

    pub fn has_e2ee_keys(&self) -> bool {
        self.db.has_self_e2ee_keys()
    }

    pub async fn finish_qr_login(&self, qr: &DirectQrSession) -> Result<LineSession, String> {
        let (mut sess, e2ee_keys) = self.direct.finish_qr_login(qr).await?;
        if !e2ee_keys.is_empty() {
            self.db.upsert_self_e2ee_keys(&e2ee_keys);
        }
        if sess.last_revision == 0 {
            if let Ok(rev) = self.direct.get_last_op_revision(&sess.auth_token).await {
                sess.last_revision = rev;
            }
        }
        self.save_certificate(&sess.certificate);
        self.save_session(sess.clone())?;
        Ok(sess)
    }

    /// Đăng xuất nhẹ để quét lại mã QR đồng bộ khoá E2EE (giữ nguyên `line_certificate` giúp quét nhanh hơn).
    pub fn reset_session_for_e2ee_resync(&self) {
        if let Ok(mut g) = self.session.lock() {
            *g = None;
        }
        LineSession::remove(&self.line_dir);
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
        let list = match self
            .direct
            .fetch_conversations(&sess.auth_token, &sess.mid, &self.db)
            .await
        {
            Ok(v) => v,
            Err(err) if is_token_refresh_error(&err) => {
                let refreshed = self.try_refresh_current_session().await?;
                self.direct
                    .fetch_conversations(&refreshed.auth_token, &refreshed.mid, &self.db)
                    .await?
            }
            Err(e) => return Err(e),
        };
        self.db.upsert_conversations(&list);
        Ok(self.db.list_conversations())
    }

    /// Giải phóng bộ nhớ đệm SQLite LINE khi nhàn rỗi hoặc thu gọn khay.
    pub fn shrink_memory(&self) {
        self.db.shrink_memory();
    }

    /// Kiểm tra siêu tốc trên đĩa xem ảnh/video thumb/sticker đã tải sẵn trong `media-cache/` chưa.
    pub fn existing_cached_media_path(
        &self,
        msg_type: &str,
        msg_id: &str,
        media_url: &str,
    ) -> Option<PathBuf> {
        let cache_dir = self.line_dir.join("media-cache");
        let path = match msg_type {
            "image" => cache_dir.join(format!("img_{}.jpg", sanitize_path_seg(msg_id))),
            "video" => cache_dir.join(format!("vid_{}_thumb.jpg", sanitize_path_seg(msg_id))),
            "sticker" => {
                let stkid = media_url.strip_prefix("line-stk://")?;
                let clean: String = stkid.chars().filter(|c| c.is_ascii_digit()).collect();
                if clean.is_empty() {
                    return None;
                }
                cache_dir.join(format!("stk_{clean}.png"))
            }
            _ => return None,
        };
        if path.is_file() && path.metadata().map(|m| m.len() > 64).unwrap_or(false) {
            Some(path)
        } else {
            None
        }
    }

    /// Kiểm tra siêu tốc trên đĩa xem ảnh Album LINE đã tải sẵn trong `album-cache/` chưa.
    pub fn existing_album_photo_path(&self, album_id: &str, oid: &str) -> Option<PathBuf> {
        let path = self
            .line_dir
            .join("album-cache")
            .join(sanitize_path_seg(album_id))
            .join(format!("{}.jpg", sanitize_path_seg(oid)));
        if path.is_file() && path.metadata().map(|m| m.len() > 64).unwrap_or(false) {
            Some(path)
        } else {
            None
        }
    }

    /// Đồng bộ lịch sử 1 phòng chat: kéo 100 tin mới nhất, tự động lặp `getPreviousMessagesV2WithRequest`
    /// để lấp kín khoảng trống (khi tắt PC lâu) hoặc kéo sâu hết lịch sử đám mây còn lưu trên máy chủ LINE.
    async fn sync_chat_history_deep(
        &self,
        chat_id: &str,
        max_extra_pages: usize,
        backfill_deep: bool,
    ) -> Result<(usize, usize, Option<String>), String> {
        let mut sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let prev_latest_ts = self.db.newest_ts_for(chat_id);
        let list = match self
            .direct
            .fetch_messages(&sess.auth_token, &sess.mid, chat_id, 100, &self.db)
            .await
        {
            Ok(v) => v,
            Err(err) if is_token_refresh_error(&err) => {
                sess = self.try_refresh_current_session().await?;
                self.direct
                    .fetch_messages(&sess.auth_token, &sess.mid, chat_id, 100, &self.db)
                    .await?
            }
            Err(e) => return Err(e),
        };
        let mut total_new = self.db.upsert_messages_returning_new(&list);
        let reconciled = self.db.reconcile_unsent_in_window(chat_id, &list).len();
        let last_id = list.last().map(|m| m.id.clone());

        // Nếu có khoảng trống với dữ liệu cũ trong DB hoặc cần kéo sâu lịch sử đám mây (tối đa max_extra_pages × 100 tin)
        if !list.is_empty() && max_extra_pages > 0 {
            let batch_min = list
                .iter()
                .filter(|m| m.ts > 0)
                .min_by_key(|m| m.ts)
                .map(|m| (m.id.clone(), m.ts));
            let has_gap = prev_latest_ts > 0
                && batch_min
                    .as_ref()
                    .is_some_and(|(_, ts)| *ts > prev_latest_ts);
            let mut cursor = if has_gap {
                batch_min
            } else if backfill_deep {
                self.db.oldest_message_for(chat_id)
            } else {
                None
            };
            let mut pages_left = max_extra_pages;
            while pages_left > 0 {
                let Some((cur_id, cur_ts)) = cursor.clone() else {
                    break;
                };
                if cur_ts <= 0 || cur_id.trim().parse::<i64>().is_err() {
                    break;
                }
                pages_left -= 1;
                let older = match self
                    .direct
                    .fetch_previous_messages(
                        &sess.auth_token,
                        &sess.mid,
                        chat_id,
                        cur_ts,
                        &cur_id,
                        100,
                        &self.db,
                    )
                    .await
                {
                    Ok(v) => v,
                    Err(_) => break,
                };
                if older.is_empty() {
                    break;
                }
                let added = self.db.upsert_messages_returning_new(&older);
                total_new += added;
                let next_min = older
                    .iter()
                    .filter(|m| m.ts > 0 && m.id != cur_id)
                    .min_by_key(|m| m.ts)
                    .map(|m| (m.id.clone(), m.ts));
                let Some((next_id, next_ts)) = next_min else {
                    break;
                };
                if next_ts > cur_ts || (next_ts == cur_ts && next_id == cur_id) {
                    break;
                }
                if has_gap && !backfill_deep && next_ts <= prev_latest_ts {
                    break;
                }
                if added == 0 && !has_gap {
                    break;
                }
                cursor = Some((next_id, next_ts));
            }
        }
        Ok((total_new, reconciled, last_id))
    }

    pub async fn sync_messages(
        &self,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<LineMessage>, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let (_, _, last_id) = self.sync_chat_history_deep(chat_id, 6, true).await?;
        self.db.mark_conversation_read(chat_id);
        if let Some(lid) = last_id {
            let _ = self
                .direct
                .send_chat_checked(&sess.auth_token, chat_id, &lid)
                .await;
        }
        Ok(self.db.messages_for(chat_id, limit.max(200)))
    }

    /// Đồng bộ bù tin nhắn & đối chiếu tin thu hồi cho 1 phòng chat ở chế độ IM LẶNG:
    /// KHÔNG đánh dấu "Đã đọc" và KHÔNG gửi `sendChatChecked` để giữ nguyên badge chưa đọc.
    pub async fn sync_messages_silent(
        &self,
        chat_id: &str,
        _limit: usize,
    ) -> Result<(usize, usize), String> {
        let prev_cnt = self.db.message_count_for(chat_id);
        let (upserted, reconciled, _) = self
            .sync_chat_history_deep(chat_id, 3, prev_cnt < 80)
            .await?;
        Ok((upserted, reconciled))
    }

    pub fn last_auto_sync_ts(&self) -> i64 {
        self.db
            .setting("last_auto_sync_ts")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0)
    }

    pub fn set_last_auto_sync_ts(&self, ts_ms: i64) {
        self.db.set_setting("last_auto_sync_ts", &ts_ms.to_string());
    }

    /// Tự động đồng bộ bù hoàn toàn IM LẶNG khi mở app / chuyển tài khoản LINE:
    /// 1) Cập nhật danh sách hội thoại + danh bạ (nếu chưa có).
    /// 2) Kéo bù lịch sử (tự lấp khoảng trống & kéo sâu lịch sử đám mây) cho tối đa `max_rooms` phòng.
    pub async fn silent_startup_catchup(
        &self,
        max_rooms: usize,
    ) -> Result<LineSilentSyncSummary, String> {
        let convs = self.sync_conversations().await?;
        if self.db.list_contacts().is_empty() {
            let _ = self.sync_contacts().await;
        }
        let mut summary = LineSilentSyncSummary::default();
        for c in convs.into_iter().filter(|c| !c.hidden).take(max_rooms.max(20)) {
            if let Ok((up, rec)) = self.sync_messages_silent(&c.id, 100).await {
                summary.rooms_checked += 1;
                summary.new_messages += up;
                summary.unsent_reconciled += rec;
                if (up > 0 || rec > 0) && !summary.affected_chats.iter().any(|x| x == &c.id) {
                    summary.affected_chats.push(c.id);
                }
            }
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        summary.ts = now_ms;
        self.set_last_auto_sync_ts(now_ms);
        Ok(summary)
    }

    /// Tải thêm lịch sử tin nhắn cũ hơn mốc cũ nhất đang có trong DB (`getPreviousMessagesV2WithRequest`).
    pub async fn load_older_messages(
        &self,
        chat_id: &str,
        limit: usize,
    ) -> Result<(usize, Vec<LineMessage>), String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let Some((oldest_id, oldest_ts)) = self.db.oldest_message_for(chat_id) else {
            return Ok((0, Vec::new()));
        };
        let fetch_n = limit.clamp(50, 100) as i32;
        let older = match self
            .direct
            .fetch_previous_messages(
                &sess.auth_token,
                &sess.mid,
                chat_id,
                oldest_ts,
                &oldest_id,
                fetch_n,
                &self.db,
            )
            .await
        {
            Ok(v) => v,
            Err(err) if is_token_refresh_error(&err) => {
                let refreshed = self.try_refresh_current_session().await?;
                self.direct
                    .fetch_previous_messages(
                        &refreshed.auth_token,
                        &refreshed.mid,
                        chat_id,
                        oldest_ts,
                        &oldest_id,
                        fetch_n,
                        &self.db,
                    )
                    .await?
            }
            Err(e) => return Err(e),
        };
        let added = self.db.upsert_messages_returning_new(&older);
        let all = self.db.messages_for(chat_id, 5000);
        Ok((added, all))
    }

    pub async fn send_text(&self, chat_id: &str, text: &str) -> Result<LineMessage, String> {
        self.send_text_reply(chat_id, text, None).await
    }

    pub async fn send_text_reply(
        &self,
        chat_id: &str,
        text: &str,
        reply_to_id: Option<&str>,
    ) -> Result<LineMessage, String> {
        self.send_text_with_mentions(chat_id, text, reply_to_id, &[])
            .await
    }

    /// Gửi tin nhắn chữ kèm danh sách `@mention` (`@Tên` / `@Tất cả`) qua LINE Direct.
    pub async fn send_text_with_mentions(
        &self,
        chat_id: &str,
        text: &str,
        reply_to_id: Option<&str>,
        mentions: &[LineMentionTarget],
    ) -> Result<LineMessage, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let msg = self
            .direct
            .send_text(
                &sess.auth_token,
                &sess.mid,
                chat_id,
                text,
                reply_to_id,
                mentions,
                &self.db,
            )
            .await?;
        self.db.upsert_messages(std::slice::from_ref(&msg));
        Ok(msg)
    }

    /// Gửi tệp ảnh lên phòng chat LINE (ưu tiên mã hoá E2EE `uploadMediaByE2EE` khi có khoá).
    pub async fn send_image_bytes(
        &self,
        chat_id: &str,
        img_bytes: &[u8],
        filename: &str,
    ) -> Result<LineMessage, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let msg = self
            .direct
            .upload_and_send_image(
                &sess.auth_token,
                &sess.mid,
                chat_id,
                img_bytes,
                filename,
                &self.db,
            )
            .await?;
        self.db.upsert_messages(std::slice::from_ref(&msg));
        Ok(msg)
    }

    /// Gửi Video (`.mp4`) hoặc Tệp đính kèm bất kỳ lên phòng chat LINE (ưu tiên E2EE `emv`/`emf`).
    pub async fn send_file_or_video_bytes(
        &self,
        chat_id: &str,
        is_video: bool,
        bytes: &[u8],
        filename: &str,
        duration_ms: Option<i64>,
    ) -> Result<LineMessage, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let msg = self
            .direct
            .upload_and_send_file_or_video(
                &sess.auth_token,
                &sess.mid,
                chat_id,
                is_video,
                bytes,
                filename,
                duration_ms,
                &self.db,
            )
            .await?;
        self.db.upsert_messages(std::slice::from_ref(&msg));
        Ok(msg)
    }

    /// Gửi tin nhắn thoại `.m4a` lên LINE (hỗ trợ E2EE `ema`) và cache sẵn file phát lại tức thì.
    pub async fn send_voice_m4a(
        &self,
        chat_id: &str,
        m4a_bytes: &[u8],
        duration_ms: i64,
    ) -> Result<(LineMessage, PathBuf), String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let msg = self
            .direct
            .upload_and_send_voice_m4a(
                &sess.auth_token,
                &sess.mid,
                chat_id,
                m4a_bytes,
                duration_ms,
                &self.db,
            )
            .await?;
        let cache_dir = self.line_dir.join("media-cache");
        let _ = std::fs::create_dir_all(&cache_dir);
        let cache_p = cache_dir.join(format!("aud_{}.m4a", sanitize_path_seg(&msg.id)));
        let _ = std::fs::write(&cache_p, m4a_bytes);
        self.db.upsert_messages(std::slice::from_ref(&msg));
        Ok((msg, cache_p))
    }

    /// Gửi Sticker LINE (`contentType = 7`) và ghi nhận vào danh sách sticker dùng gần đây.
    pub async fn send_sticker(
        &self,
        chat_id: &str,
        pkg_id: &str,
        stk_id: &str,
        stk_ver: &str,
    ) -> Result<LineMessage, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let msg = self
            .direct
            .send_sticker(&sess.auth_token, &sess.mid, chat_id, pkg_id, stk_id, stk_ver)
            .await?;
        self.db.upsert_messages(std::slice::from_ref(&msg));
        self.db
            .record_recent_sticker(pkg_id, stk_id, stk_ver, msg.ts);
        Ok(msg)
    }

    /// Kiểm tra nhanh (<1ms) ảnh Sticker PNG đã có sẵn trên đĩa chưa.
    pub fn existing_cached_sticker_path(&self, stkid: &str) -> Option<PathBuf> {
        let clean = sanitize_path_seg(stkid);
        if clean.is_empty() {
            return None;
        }
        let p = self
            .line_dir
            .join("media-cache")
            .join(format!("stk_{clean}.png"));
        p.is_file().then_some(p)
    }

    pub fn list_recent_stickers(&self, limit: usize) -> Vec<LineStickerItem> {
        self.db.list_recent_stickers(limit)
    }

    /// Thả cảm xúc lên tin nhắn LINE và cập nhật ngay vào `line.db`.
    pub async fn react_message(&self, msg_id: &str, reaction_code: i32) -> Result<(), String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .react_message(&sess.auth_token, msg_id, reaction_code)
            .await?;
        if let Some(em) = reaction_code_to_emoji(reaction_code) {
            self.db.append_message_reaction(msg_id, em);
        }
        Ok(())
    }

    /// Thu hồi tin nhắn đã gửi và cập nhật trạng thái trong `line.db`.
    pub async fn unsend_message(&self, msg_id: &str) -> Result<(), String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct.unsend_message(&sess.auth_token, msg_id).await?;
        self.db.mark_message_unsent(msg_id);
        Ok(())
    }

    /// Chuyển tiếp tin nhắn sang một phòng chat LINE khác.
    pub async fn forward_message(
        &self,
        target_chat_id: &str,
        source: &LineMessage,
    ) -> Result<LineMessage, String> {
        if source.msg_type == "image" && !source.media_url.is_empty() {
            if let Ok(path) = self
                .cache_message_image_full_jpg(&source.id, &source.media_url)
                .await
            {
                if let Ok(bytes) = std::fs::read(&path) {
                    return self
                        .send_image_bytes(target_chat_id, &bytes, "forwarded.jpg")
                        .await;
                }
            }
        }
        let body = if source.text.trim().is_empty() {
            "[Tin nhắn được chuyển tiếp]".to_string()
        } else {
            source.text.clone()
        };
        self.send_text(target_chat_id, &body).await
    }

    /// Tải & giải mã Tin nhắn thoại (`.m4a`) về `<line_dir>/media-cache/aud_{id}.m4a`.
    pub async fn cache_voice_m4a(&self, msg_id: &str, media_url: &str) -> Result<PathBuf, String> {
        let cache_dir = self.line_dir.join("media-cache");
        std::fs::create_dir_all(&cache_dir)
            .map_err(|e| format!("Không tạo được thư mục cache thoại: {e}"))?;
        let dest = cache_dir.join(format!("aud_{}.m4a", sanitize_path_seg(msg_id)));
        if dest.is_file() && dest.metadata().map(|m| m.len() > 64).unwrap_or(false) {
            return Ok(dest);
        }
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let bytes = if let Some(rest) = media_url.strip_prefix("line-e2ee-aud://") {
            let parts: Vec<&str> = rest.splitn(4, '|').collect();
            if parts.len() != 4 {
                return Err("Định dạng thoại E2EE không hợp lệ".into());
            }
            self.direct
                .download_e2ee_obs_media(
                    &sess.auth_token,
                    parts[2],
                    parts[0],
                    parts[1],
                    parts[3],
                    false,
                )
                .await?
        } else if let Some(mid) = media_url.strip_prefix("line-obs-aud://") {
            self.direct
                .download_talk_media_bytes(&sess.auth_token, mid)
                .await?
        } else {
            return Err("Tin nhắn thoại chưa giải mã được khoá E2EE".into());
        };
        std::fs::write(&dest, &bytes).map_err(|e| format!("Không lưu được tệp thoại: {e}"))?;
        Ok(dest)
    }

    /// Tải & giải mã Tệp đính kèm (`ctype == 14`) về `<line_dir>/media-cache/file_{id}_{name}`.
    pub async fn cache_file_attachment(
        &self,
        msg_id: &str,
        media_url: &str,
    ) -> Result<(PathBuf, String), String> {
        let cache_dir = self.line_dir.join("media-cache");
        std::fs::create_dir_all(&cache_dir)
            .map_err(|e| format!("Không tạo được thư mục cache tệp: {e}"))?;
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let (fname, bytes) = if let Some(rest) = media_url.strip_prefix("line-e2ee-file://") {
            let parts: Vec<&str> = rest.splitn(5, '|').collect();
            if parts.len() < 4 {
                return Err("Định dạng tệp E2EE không hợp lệ".into());
            }
            let name = parts
                .get(4)
                .copied()
                .filter(|s| !s.is_empty())
                .unwrap_or("attachment.bin")
                .to_string();
            let b = self
                .direct
                .download_e2ee_obs_media(
                    &sess.auth_token,
                    parts[2],
                    parts[0],
                    parts[1],
                    parts[3],
                    false,
                )
                .await?;
            (name, b)
        } else if let Some(rest) = media_url.strip_prefix("line-obs-file://") {
            let parts: Vec<&str> = rest.splitn(2, '|').collect();
            let mid = parts[0];
            let name = parts
                .get(1)
                .copied()
                .filter(|s| !s.is_empty())
                .unwrap_or("attachment.bin")
                .to_string();
            let b = self
                .direct
                .download_talk_media_bytes(&sess.auth_token, mid)
                .await?;
            (name, b)
        } else {
            return Err("Tệp đính kèm chưa giải mã được khoá E2EE".into());
        };
        let safe_tail: String = fname
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .take(80)
            .collect();
        let dest = cache_dir.join(format!("file_{}_{}", sanitize_path_seg(msg_id), safe_tail));
        std::fs::write(&dest, &bytes).map_err(|e| format!("Không lưu được tệp đính kèm: {e}"))?;
        Ok((dest, fname))
    }

    pub fn search_messages(&self, query: &str, chat_id: Option<&str>) -> Vec<LineMessage> {
        self.db.search_messages(query, chat_id, 100)
    }

    pub fn media_messages_for(&self, chat_id: &str, kind: &str) -> Vec<LineMessage> {
        self.db.media_messages_for(chat_id, kind, 200)
    }

    pub fn set_conversation_pinned(&self, chat_id: &str, pinned: bool) {
        self.db.set_conversation_pinned(chat_id, pinned);
    }

    pub fn set_conversation_muted(&self, chat_id: &str, muted: bool) {
        self.db.set_conversation_muted(chat_id, muted);
    }

    pub fn set_conversation_hidden(&self, chat_id: &str, hidden: bool) {
        self.db.set_conversation_hidden(chat_id, hidden);
    }

    pub fn set_conversation_announcement(&self, chat_id: &str, msg_id: &str, text: &str) {
        self.db.set_conversation_announcement(chat_id, msg_id, text);
    }

    pub fn set_conversation_member_count(&self, chat_id: &str, count: i64) {
        self.db.set_conversation_member_count(chat_id, count);
    }

    pub fn clear_conversation_messages_local(&self, chat_id: &str) {
        self.db.clear_conversation_messages_local(chat_id);
    }

    pub fn delete_message_local(&self, msg_id: &str) -> Option<String> {
        self.db.delete_message_local(msg_id)
    }

    pub fn restore_message_local(&self, msg_id: &str) -> Option<String> {
        self.db.restore_message_local(msg_id)
    }

    pub fn purge_message_local(&self, msg_id: &str) {
        self.db.purge_message_local(msg_id);
    }

    pub fn clear_trash_local(&self) {
        self.db.clear_trash_local();
    }

    pub fn list_recalled_messages(&self, limit: usize) -> Vec<LineMessage> {
        self.db.list_recalled_messages(limit)
    }

    pub fn list_recalled_since(&self, since_ts: i64, limit: usize) -> Vec<LineMessage> {
        self.db.list_recalled_since(since_ts, limit)
    }

    pub fn upsert_recalled_from_vault(&self, msg: &LineMessage) -> bool {
        self.db.upsert_recalled_from_vault(msg)
    }

    pub fn prune_non_recalled_before(&self, cutoff_ts: i64) -> usize {
        self.db.prune_non_recalled_before(cutoff_ts)
    }

    pub fn list_trashed_messages(&self, limit: usize) -> Vec<LineMessage> {
        self.db.list_trashed_messages(limit)
    }

    pub fn recalled_and_trash_counts(&self) -> (i64, i64) {
        self.db.recalled_and_trash_counts()
    }

    pub async fn mark_conversation_read_remote(&self, chat_id: &str) {
        self.db.mark_conversation_read(chat_id);
        if let Some(sess) = self.current_session() {
            let msgs = self.db.messages_for(chat_id, 1);
            if let Some(last) = msgs.last() {
                let _ = self
                    .direct
                    .send_chat_checked(&sess.auth_token, chat_id, &last.id)
                    .await;
            }
        }
    }

    pub async fn sync_contacts(&self) -> Result<Vec<LineContact>, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .fetch_all_contacts(&sess.auth_token, &self.db)
            .await
    }

    pub fn list_contacts(&self) -> Vec<LineContact> {
        self.db.list_contacts()
    }

    pub async fn fetch_group_members(&self, chat_id: &str) -> Result<Vec<LineContact>, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .fetch_group_members(&sess.auth_token, chat_id, &self.db)
            .await
    }

    pub async fn create_group(
        &self,
        name: &str,
        member_mids: &[String],
    ) -> Result<LineConversation, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let conv = self
            .direct
            .create_chat(&sess.auth_token, name, member_mids)
            .await?;
        self.db.upsert_conversations(std::slice::from_ref(&conv));
        Ok(conv)
    }

    pub async fn invite_group_members(
        &self,
        chat_id: &str,
        member_mids: &[String],
    ) -> Result<(), String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .invite_into_chat(&sess.auth_token, chat_id, member_mids)
            .await
    }

    pub async fn remove_group_member(
        &self,
        chat_id: &str,
        member_mid: &str,
    ) -> Result<(), String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .delete_other_from_chat(&sess.auth_token, chat_id, &[member_mid.to_string()])
            .await
    }

    pub async fn rename_group(&self, chat_id: &str, new_name: &str) -> Result<(), String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .update_chat_name(&sess.auth_token, chat_id, new_name)
            .await?;
        self.db.rename_conversation(chat_id, new_name);
        Ok(())
    }

    pub async fn leave_group(&self, chat_id: &str) -> Result<(), String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct.leave_chat(&sess.auth_token, chat_id).await?;
        self.db.remove_conversation(chat_id);
        Ok(())
    }

    pub async fn create_album(&self, chat_id: &str, title: &str) -> Result<LineAlbum, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .create_album(&sess.auth_token, &sess.mid, chat_id, title)
            .await
    }

    pub async fn rename_album(
        &self,
        chat_id: &str,
        album_id: &str,
        new_title: &str,
    ) -> Result<(), String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .rename_album(&sess.auth_token, &sess.mid, chat_id, album_id, new_title)
            .await
    }

    pub async fn delete_album(&self, chat_id: &str, album_id: &str) -> Result<(), String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .delete_album(&sess.auth_token, &sess.mid, chat_id, album_id)
            .await
    }

    pub async fn delete_album_photo(
        &self,
        chat_id: &str,
        album_id: &str,
        photo_id: &str,
    ) -> Result<(), String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .delete_album_photos(
                &sess.auth_token,
                &sess.mid,
                chat_id,
                album_id,
                &[photo_id.to_string()],
            )
            .await
    }

    pub async fn upload_album_photo(
        &self,
        chat_id: &str,
        album_id: &str,
        img_bytes: &[u8],
        filename: &str,
    ) -> Result<String, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .upload_album_photo(
                &sess.auth_token,
                &sess.mid,
                chat_id,
                album_id,
                img_bytes,
                filename,
            )
            .await
    }

    /// Tải Video nằm trong Album LINE (`/oa/r/album/v/{oid}`) về `<line_dir>/album-cache/{album_id}/{oid}.mp4`.
    pub async fn cache_album_video_mp4(
        &self,
        chat_id: &str,
        album_id: &str,
        photo: &LineAlbumPhoto,
    ) -> Result<PathBuf, String> {
        let cache_dir = self
            .line_dir
            .join("album-cache")
            .join(sanitize_path_seg(album_id));
        std::fs::create_dir_all(&cache_dir)
            .map_err(|e| format!("Không tạo được thư mục cache video Album: {e}"))?;
        let dest = cache_dir.join(format!("{}.mp4", sanitize_path_seg(&photo.oid)));
        if dest.is_file() && dest.metadata().map(|m| m.len() > 256).unwrap_or(false) {
            return Ok(dest);
        }
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let bytes = self
            .direct
            .download_album_photo(&sess.auth_token, chat_id, album_id, &photo.oid, true)
            .await?;
        std::fs::write(&dest, &bytes)
            .map_err(|e| format!("Không lưu được video Album LINE: {e}"))?;
        Ok(dest)
    }

    /// Tạo đường dẫn phòng gọi nhóm LINE (`CallService::createGroupCallUrl`).
    pub async fn create_group_call_url(&self, title: &str) -> Result<String, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .create_group_call_url(&sess.auth_token, title)
            .await
    }

    // ==================== ĐA TÀI KHOẢN LINE CÓ MÃ PIN 6 SỐ (Pha D) ====================

    pub fn list_accounts(&self) -> Vec<LineAccountSummary> {
        accounts::list_accounts(&self.base_line_dir)
    }

    pub fn set_account_pin(
        &self,
        mid: &str,
        old_pin: Option<&str>,
        new_pin: &str,
    ) -> Result<(), String> {
        accounts::set_account_pin(&self.base_line_dir, mid, old_pin, new_pin)
    }

    pub fn switch_account_with_pin(&self, target_mid: &str, pin: &str) -> Result<Self, String> {
        let dir = accounts::switch_account_with_pin(&self.base_line_dir, target_mid, pin)?;
        Self::open_in_dir(self.base_line_dir.clone(), dir)
    }

    pub fn prepare_new_account_core(&self) -> Result<Self, String> {
        let dir = accounts::prepare_new_account_dir(&self.base_line_dir)?;
        Self::open_in_dir(self.base_line_dir.clone(), dir)
    }

    pub fn remove_account(&self, mid: &str) -> Result<(), String> {
        accounts::remove_account(&self.base_line_dir, mid)
    }

    /// Tải ảnh tin nhắn LINE (hỗ trợ cả ảnh thường `line-obs://` lẫn ảnh E2EE `line-e2ee-img://`) về máy ở định dạng `.jpg`.
    pub async fn download_message_image_to_jpg(
        &self,
        media_url_or_id: &str,
        dest: &Path,
    ) -> Result<(), String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let bytes = if let Some(rest) = media_url_or_id.strip_prefix("line-e2ee-img://") {
            let parts: Vec<&str> = rest.splitn(4, '|').collect();
            if parts.len() != 4 {
                return Err("Định dạng media E2EE không hợp lệ".into());
            }
            self.direct
                .download_e2ee_obs_media(
                    &sess.auth_token,
                    parts[2],
                    parts[0],
                    parts[1],
                    parts[3],
                    false,
                )
                .await?
        } else {
            let msg_id = media_url_or_id
                .strip_prefix("line-obs://")
                .unwrap_or(media_url_or_id);
            self.direct
                .download_message_image(&sess.auth_token, msg_id, false)
                .await?
        };
        save_image_bytes_as_jpg(&bytes, dest)
    }

    /// Tải & giải mã ảnh xem trước của tin nhắn ảnh về `<line_dir>/media-cache/img_{id}.jpg`.
    pub async fn cache_message_image_preview_jpg(
        &self,
        msg_id: &str,
        media_url: &str,
    ) -> Result<PathBuf, String> {
        let cache_dir = self.line_dir.join("media-cache");
        let dest = cache_dir.join(format!("img_{}.jpg", sanitize_path_seg(msg_id)));
        if dest.is_file() && dest.metadata().map(|m| m.len() > 64).unwrap_or(false) {
            return Ok(dest);
        }
        let mut sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let mut retried_auth = false;
        let bytes = loop {
            let attempt = if let Some(rest) = media_url.strip_prefix("line-e2ee-img://") {
                let parts: Vec<&str> = rest.splitn(4, '|').collect();
                if parts.len() != 4 {
                    return Err("Định dạng ảnh E2EE không hợp lệ".into());
                }
                match self
                    .direct
                    .download_e2ee_obs_media(
                        &sess.auth_token,
                        parts[2],
                        parts[0],
                        parts[1],
                        parts[3],
                        true,
                    )
                    .await
                {
                    Ok(b) => Ok(b),
                    Err(e) if is_obs_expired_error(&e) => {
                        Err("Ảnh đã hết hạn trên máy chủ LINE".to_string())
                    }
                    Err(e) if is_obs_auth_error(&e) => Err(e),
                    Err(_) => {
                        self.direct
                            .download_e2ee_obs_media(
                                &sess.auth_token,
                                parts[2],
                                parts[0],
                                parts[1],
                                parts[3],
                                false,
                            )
                            .await
                    }
                }
            } else if let Some(mid) = media_url.strip_prefix("line-obs://") {
                match self
                    .direct
                    .download_message_image(&sess.auth_token, mid, true)
                    .await
                {
                    Ok(b) => Ok(b),
                    Err(e) if is_obs_expired_error(&e) => {
                        Err("Ảnh đã hết hạn trên máy chủ LINE".to_string())
                    }
                    Err(e) if is_obs_auth_error(&e) => Err(e),
                    Err(_) => {
                        self.direct
                            .download_message_image(&sess.auth_token, mid, false)
                            .await
                    }
                }
            } else {
                return Err("Tin nhắn ảnh chưa có khoá giải mã hoặc URL hợp lệ".into());
            };
            match attempt {
                Ok(b) => break b,
                Err(e) if !retried_auth && is_obs_auth_error(&e) => {
                    retried_auth = true;
                    sess = self.try_refresh_current_session().await?;
                }
                Err(e) => return Err(e),
            }
        };
        save_image_bytes_as_jpg(&bytes, &dest)?;
        Ok(dest)
    }

    /// Tải ảnh gốc chất lượng đầy đủ của tin nhắn ảnh vào `<line_dir>/media-cache/img_{id}_full.jpg`.
    pub async fn cache_message_image_full_jpg(
        &self,
        msg_id: &str,
        media_url: &str,
    ) -> Result<PathBuf, String> {
        let cache_dir = self.line_dir.join("media-cache");
        let dest = cache_dir.join(format!("img_{}_full.jpg", sanitize_path_seg(msg_id)));
        if dest.is_file() && dest.metadata().map(|m| m.len() > 64).unwrap_or(false) {
            return Ok(dest);
        }
        self.download_message_image_to_jpg(media_url, &dest).await?;
        Ok(dest)
    }

    /// Tải ảnh bìa (thumbnail) của tin nhắn Video về `<line_dir>/media-cache/vid_{id}_thumb.jpg`.
    pub async fn cache_video_thumb_jpg(
        &self,
        msg_id: &str,
        media_url: &str,
    ) -> Result<PathBuf, String> {
        let cache_dir = self.line_dir.join("media-cache");
        let dest = cache_dir.join(format!("vid_{}_thumb.jpg", sanitize_path_seg(msg_id)));
        if dest.is_file() && dest.metadata().map(|m| m.len() > 64).unwrap_or(false) {
            return Ok(dest);
        }
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let bytes = if let Some(rest) = media_url.strip_prefix("line-e2ee-vid://") {
            let parts: Vec<&str> = rest.splitn(4, '|').collect();
            if parts.len() != 4 {
                return Err("Định dạng video E2EE không hợp lệ".into());
            }
            self.direct
                .download_e2ee_obs_media(
                    &sess.auth_token,
                    parts[2],
                    parts[0],
                    parts[1],
                    parts[3],
                    true,
                )
                .await?
        } else if let Some(mid) = media_url.strip_prefix("line-obs-vid://") {
            self.direct
                .download_message_image(&sess.auth_token, mid, true)
                .await?
        } else {
            return Err("Tin nhắn video chưa có URL tải thumbnail".into());
        };
        save_image_bytes_as_jpg(&bytes, &dest)?;
        Ok(dest)
    }

    /// Tải & giải mã tệp Video `.mp4` về `<line_dir>/media-cache/vid_{id}.mp4` để phát ngay.
    pub async fn cache_video_mp4(
        &self,
        msg_id: &str,
        media_url: &str,
    ) -> Result<PathBuf, String> {
        let cache_dir = self.line_dir.join("media-cache");
        std::fs::create_dir_all(&cache_dir)
            .map_err(|e| format!("Không tạo được thư mục cache video: {e}"))?;
        let dest = cache_dir.join(format!("vid_{}.mp4", sanitize_path_seg(msg_id)));
        if dest.is_file() && dest.metadata().map(|m| m.len() > 256).unwrap_or(false) {
            return Ok(dest);
        }
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let bytes = if let Some(rest) = media_url.strip_prefix("line-e2ee-vid://") {
            let parts: Vec<&str> = rest.splitn(4, '|').collect();
            if parts.len() != 4 {
                return Err("Định dạng video E2EE không hợp lệ".into());
            }
            self.direct
                .download_e2ee_obs_media(
                    &sess.auth_token,
                    parts[2],
                    parts[0],
                    parts[1],
                    parts[3],
                    false,
                )
                .await?
        } else if let Some(mid) = media_url.strip_prefix("line-obs-vid://") {
            self.direct
                .download_message_image(&sess.auth_token, mid, false)
                .await?
        } else {
            return Err("Video này chưa giải mã được khoá E2EE".into());
        };
        std::fs::write(&dest, &bytes).map_err(|e| format!("Không lưu được video cache: {e}"))?;
        Ok(dest)
    }

    /// Lưu tệp Video `.mp4` ra vị trí người dùng chọn.
    pub async fn save_video_to_mp4(
        &self,
        msg_id: &str,
        media_url: &str,
        dest: &Path,
    ) -> Result<(), String> {
        let cached = self.cache_video_mp4(msg_id, media_url).await?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Không tạo được thư mục lưu video: {e}"))?;
        }
        std::fs::copy(&cached, dest)
            .map(|_| ())
            .map_err(|e| format!("Không sao chép được tệp video: {e}"))
    }

    /// Tải hình Sticker LINE PNG thật về `<line_dir>/media-cache/stk_{stkid}.png`.
    pub async fn cache_sticker_png(&self, stkid: &str) -> Result<PathBuf, String> {
        let clean: String = stkid.chars().filter(|c| c.is_ascii_digit()).collect();
        if clean.is_empty() {
            return Err("STKID rỗng".into());
        }
        let cache_dir = self.line_dir.join("media-cache");
        std::fs::create_dir_all(&cache_dir)
            .map_err(|e| format!("Không tạo được thư mục cache sticker: {e}"))?;
        let dest = cache_dir.join(format!("stk_{clean}.png"));
        if dest.is_file() && dest.metadata().map(|m| m.len() > 64).unwrap_or(false) {
            return Ok(dest);
        }
        let bytes = self.direct.download_sticker_png(&clean).await?;
        std::fs::write(&dest, &bytes).map_err(|e| format!("Không lưu được sticker: {e}"))?;
        Ok(dest)
    }

    /// Tải ảnh đại diện (Avatar) liên hệ hoặc nhóm về `<line_dir>/media-cache/av_{id}.jpg`.
    pub async fn cache_avatar_jpg(
        &self,
        conv_id: &str,
        avatar_url: &str,
    ) -> Result<PathBuf, String> {
        let cache_dir = self.line_dir.join("media-cache");
        let dest = cache_dir.join(format!("av_{}.jpg", sanitize_path_seg(conv_id)));
        if dest.is_file() && dest.metadata().map(|m| m.len() > 64).unwrap_or(false) {
            return Ok(dest);
        }
        let bytes = self.direct.download_avatar_bytes(avatar_url).await?;
        save_image_bytes_as_jpg(&bytes, &dest)?;
        Ok(dest)
    }

    /// Tải hàng loạt nhiều ảnh đã chọn trong khung chat LINE về thư mục đích ở định dạng `.jpg`.
    pub async fn download_selected_images_jpg(
        &self,
        items: &[(String, String)],
        dest_dir: &Path,
    ) -> Result<usize, String> {
        std::fs::create_dir_all(dest_dir)
            .map_err(|e| format!("Không tạo được thư mục lưu ảnh: {e}"))?;
        let mut ok_count = 0usize;
        for (idx, (msg_id, media_url)) in items.iter().enumerate() {
            let out = dest_dir.join(format!(
                "{:03}_line_{}.jpg",
                idx + 1,
                sanitize_path_seg(msg_id)
            ));
            if self.download_message_image_to_jpg(media_url, &out).await.is_ok() {
                ok_count += 1;
            }
        }
        Ok(ok_count)
    }

    /// Lấy danh sách Album ảnh LINE (lọc theo phòng chat nếu truyền `Some(chat_id)`).
    pub async fn list_albums(&self, chat_id: Option<&str>) -> Result<Vec<LineAlbum>, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .fetch_albums(&sess.auth_token, &sess.mid, chat_id)
            .await
    }

    /// Lấy danh sách ảnh trong một Album LINE.
    pub async fn list_album_photos(
        &self,
        chat_id: &str,
        album_id: &str,
    ) -> Result<Vec<LineAlbumPhoto>, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        self.direct
            .fetch_album_photos(&sess.auth_token, &sess.mid, chat_id, album_id)
            .await
    }

    /// Tải ảnh Album về bộ đệm cục bộ (`<line_dir>/album-cache/{album_id}/{oid}.jpg`) để hiển thị nhanh.
    pub async fn cache_album_photo_jpg(
        &self,
        chat_id: &str,
        album_id: &str,
        photo: &LineAlbumPhoto,
    ) -> Result<PathBuf, String> {
        let cache_dir = self.line_dir.join("album-cache").join(sanitize_path_seg(album_id));
        let dest = cache_dir.join(format!("{}.jpg", sanitize_path_seg(&photo.oid)));
        if dest.is_file() && dest.metadata().map(|m| m.len() > 64).unwrap_or(false) {
            return Ok(dest);
        }
        let mut sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let bytes = match self
            .direct
            .download_album_photo(&sess.auth_token, chat_id, album_id, &photo.oid, photo.is_video)
            .await
        {
            Ok(b) => b,
            Err(e) if is_obs_auth_error(&e) => {
                sess = self.try_refresh_current_session().await?;
                self.direct
                    .download_album_photo(&sess.auth_token, chat_id, album_id, &photo.oid, photo.is_video)
                    .await?
            }
            Err(e) => return Err(e),
        };
        save_image_bytes_as_jpg(&bytes, &dest)?;
        Ok(dest)
    }

    /// Tải 1 ảnh Album ra đường dẫn `.jpg` người dùng chọn.
    pub async fn save_album_photo_to_jpg(
        &self,
        chat_id: &str,
        album_id: &str,
        photo: &LineAlbumPhoto,
        dest: &Path,
    ) -> Result<(), String> {
        let cached = self.cache_album_photo_jpg(chat_id, album_id, photo).await?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Không tạo được thư mục đích: {e}"))?;
        }
        std::fs::copy(&cached, dest)
            .map(|_| ())
            .map_err(|e| format!("Không lưu được ảnh Album: {e}"))
    }

    /// Tải toàn bộ ảnh trong một Album LINE về thư mục đích ở định dạng `.jpg`.
    pub async fn download_album_all_jpg(
        &self,
        chat_id: &str,
        album_id: &str,
        photos: &[LineAlbumPhoto],
        dest_dir: &Path,
    ) -> Result<usize, String> {
        std::fs::create_dir_all(dest_dir)
            .map_err(|e| format!("Không tạo được thư mục lưu Album: {e}"))?;
        let mut saved = 0usize;
        for (idx, p) in photos.iter().enumerate() {
            if p.is_video {
                if let Ok(cached) = self.cache_album_video_mp4(chat_id, album_id, p).await {
                    let out_path = dest_dir.join(format!(
                        "{:03}_{}.mp4",
                        idx + 1,
                        sanitize_path_seg(&p.id)
                    ));
                    if std::fs::copy(&cached, &out_path).is_ok() {
                        saved += 1;
                    }
                }
                continue;
            }
            let out_path = dest_dir.join(format!(
                "{:03}_{}.jpg",
                idx + 1,
                sanitize_path_seg(&p.id)
            ));
            if self.save_album_photo_to_jpg(chat_id, album_id, p, &out_path).await.is_ok() {
                saved += 1;
            }
        }
        Ok(saved)
    }

    pub async fn poll_operations(&self) -> Result<LinePollBatch, String> {
        let mut sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        if sess.last_revision == 0 {
            if let Ok(rev) = self.direct.get_last_op_revision(&sess.auth_token).await {
                sess.last_revision = rev;
                let _ = self.save_session(sess.clone());
            }
        }
        let (new_rev, batch) = match self
            .direct
            .fetch_operations(&sess.auth_token, &sess.mid, sess.last_revision, &self.db)
            .await
        {
            Ok(v) => v,
            Err(err) if is_token_refresh_error(&err) => {
                let refreshed = self.try_refresh_current_session().await?;
                self.direct
                    .fetch_operations(
                        &refreshed.auth_token,
                        &refreshed.mid,
                        refreshed.last_revision,
                        &self.db,
                    )
                    .await?
            }
            Err(e) => return Err(e),
        };
        if new_rev > sess.last_revision {
            sess.last_revision = new_rev;
            let _ = self.save_session(sess);
        }
        if !batch.incoming.is_empty() {
            for m in &batch.incoming {
                self.db.set_conversation_hidden(&m.chat_id, false);
            }
            self.db.upsert_messages(&batch.incoming);
        }
        Ok(batch)
    }
}

fn is_token_refresh_error(err: &str) -> bool {
    let up = err.to_ascii_uppercase();
    up.contains("MUST_REFRESH_V3_TOKEN") || up.contains("CODE=96")
}

fn is_obs_expired_error(err: &str) -> bool {
    let up = err.to_ascii_uppercase();
    up.contains("HTTP 404") || up.contains("HTTP 410")
}

fn is_obs_auth_error(err: &str) -> bool {
    let up = err.to_ascii_uppercase();
    is_token_refresh_error(err) || up.contains("HTTP 401")
}

fn sanitize_path_seg(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(64)
        .collect();
    if cleaned.is_empty() { "item".into() } else { cleaned }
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
            "dpchat_line_{tag}_{}_{stamp}",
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
            pinned: false,
            muted: false,
            hidden: false,
            announced_msg_id: String::new(),
            announced_text: String::new(),
            member_count: 0,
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
            reply_to_id: String::new(),
            reactions: String::new(),
            unsent: false,
            ..Default::default()
        };
        core.db.upsert_messages(&[m1.clone(), m1]);
        let msgs = core.db.messages_for("u_line_001", 50);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].text, "Xin chào từ LINE Direct");

        // Kiểm tra ghim, ẩn, thông báo ghim, tìm kiếm, cảm xúc, thu hồi (lưu gốc) & thùng rác mềm
        core.set_conversation_pinned("u_line_001", true);
        assert!(core.db.list_conversations()[0].pinned);
        core.set_conversation_announcement("u_line_001", "m1", "Thông báo quan trọng");
        assert_eq!(
            core.db.list_conversations()[0].announced_text,
            "Thông báo quan trọng"
        );
        core.set_conversation_hidden("u_line_001", true);
        assert!(core.db.list_conversations().is_empty());
        core.set_conversation_hidden("u_line_001", false);
        assert_eq!(core.db.list_conversations().len(), 1);
        assert_eq!(core.search_messages("LINE Direct", None).len(), 1);
        core.db.append_message_reaction("m1", "👍");
        assert_eq!(core.db.messages_for("u_line_001", 10)[0].reactions, "👍");
        core.db.mark_message_unsent("m1");
        let after_unsend = core.db.messages_for("u_line_001", 10);
        assert!(after_unsend[0].unsent);
        assert_eq!(after_unsend[0].orig_text, "Xin chào từ LINE Direct");
        assert_eq!(core.list_recalled_messages(20).len(), 1);
        assert_eq!(core.recalled_and_trash_counts(), (1, 0));

        // Xoá mềm vào thùng rác -> khôi phục -> xoá vĩnh viễn (tombstone không hồi sinh!)
        core.delete_message_local("m1");
        assert!(core.db.messages_for("u_line_001", 10).is_empty());
        assert_eq!(core.list_trashed_messages(20).len(), 1);
        assert_eq!(core.recalled_and_trash_counts(), (0, 1));
        assert_eq!(core.db.list_conversations()[0].last_text, "");
        core.restore_message_local("m1");
        assert_eq!(core.db.messages_for("u_line_001", 10).len(), 1);
        core.delete_message_local("m1");
        core.purge_message_local("m1");
        assert!(core.list_trashed_messages(20).is_empty());
        assert_eq!(core.recalled_and_trash_counts(), (0, 0));
        // Đồng bộ lại từ máy chủ LINE: tin đã xoá vĩnh viễn KHÔNG được hồi sinh!
        core.db.upsert_messages(&[LineMessage {
            id: "m1".into(),
            chat_id: "u_line_001".into(),
            sender_id: "u_line_001".into(),
            sender_name: "Bạn LINE".into(),
            mine: false,
            msg_type: "text".into(),
            text: "Hồi sinh thử".into(),
            media_url: String::new(),
            ts: 1_700_000_000_000,
            ..Default::default()
        }]);
        assert!(core.db.messages_for("u_line_001", 10).is_empty());
        assert!(core.list_trashed_messages(20).is_empty());

        // Kiểm tra đối chiếu tin thu hồi offline (reconcile_unsent_in_window)
        let m_a = LineMessage {
            id: "1001".into(),
            chat_id: "u_line_001".into(),
            sender_id: "u_line_001".into(),
            msg_type: "text".into(),
            text: "Tin 1".into(),
            ts: 2_000_000_001_000,
            ..Default::default()
        };
        let m_b = LineMessage {
            id: "1002".into(),
            chat_id: "u_line_001".into(),
            sender_id: "u_line_001".into(),
            msg_type: "text".into(),
            text: "Tin bị thu hồi lúc tắt app".into(),
            ts: 2_000_000_002_000,
            ..Default::default()
        };
        let m_c = LineMessage {
            id: "1003".into(),
            chat_id: "u_line_001".into(),
            sender_id: "u_line_001".into(),
            msg_type: "text".into(),
            text: "Tin 3".into(),
            ts: 2_000_000_003_000,
            ..Default::default()
        };
        core.db.upsert_messages(&[m_a.clone(), m_b, m_c.clone()]);
        // Server chỉ còn m_a và m_c (m_b biến mất trong cửa sổ) -> phải tự đánh dấu thu hồi!
        let rec = core.db.reconcile_unsent_in_window("u_line_001", &[m_a.clone(), m_c]);
        assert_eq!(rec, vec!["1002".to_string()]);
        let after_rec = core.db.messages_for("u_line_001", 10);
        let rec_msg = after_rec.iter().find(|x| x.id == "1002").expect("tin 1002");
        assert!(rec_msg.unsent);
        assert_eq!(rec_msg.orig_text, "Tin bị thu hồi lúc tắt app");

        // Nếu TIN NHẮN MỚI NHẤT (m_c) bị thu hồi, server chỉ còn m_a -> vẫn phải bắt được m_c!
        let rec_latest = core.db.reconcile_unsent_in_window("u_line_001", &[m_a]);
        assert_eq!(rec_latest, vec!["1003".to_string()]);
        let after_rec2 = core.db.messages_for("u_line_001", 10);
        let rec_msg2 = after_rec2.iter().find(|x| x.id == "1003").expect("tin 1003");
        assert!(rec_msg2.unsent);
        assert_eq!(rec_msg2.orig_text, "Tin 3");

        // Xoá lịch sử phòng chat -> mốc cleared_before_ts chặn tin cũ không mọc lại!
        core.clear_conversation_messages_local("u_line_001");
        assert!(core.db.messages_for("u_line_001", 10).is_empty());
        core.db.upsert_messages(&[LineMessage {
            id: "1004".into(),
            chat_id: "u_line_001".into(),
            sender_id: "u_line_001".into(),
            msg_type: "text".into(),
            text: "Tin cũ trước mốc xoá".into(),
            ts: 2_000_000_000_500,
            ..Default::default()
        }]);
        assert!(core.db.messages_for("u_line_001", 10).is_empty());

        // Kiểm tra đóng gói MENTION UTF-16 cho @Tất cả và thành viên có dấu tiếng Việt
        let sample = "Chào @Tất cả và @Nguyễn Ánh nhé!";
        let meta_json = build_line_mention_metadata(
            sample,
            &[
                LineMentionTarget {
                    mid: String::new(),
                    name: "Tất cả".into(),
                    is_all: true,
                },
                LineMentionTarget {
                    mid: "u_nguyen_anh".into(),
                    name: "Nguyễn Ánh".into(),
                    is_all: false,
                },
            ],
        )
        .expect("phải tạo được MENTION JSON");
        let parsed: serde_json::Value = serde_json::from_str(&meta_json).unwrap();
        let arr = parsed["MENTIONEES"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["A"], "1");
        assert_eq!(arr[0]["S"], "5");
        assert_eq!(arr[0]["E"], "12");
        assert_eq!(arr[1]["M"], "u_nguyen_anh");
        assert_eq!(arr[1]["S"], "16");
        assert_eq!(arr[1]["E"], "27");

        // Kiểm tra hợp nhất tin nhắn thu hồi kéo từ Trạm NUC 24/7
        let vault_msg = LineMessage {
            id: "999001".into(),
            chat_id: "u_line_001".into(),
            sender_id: "u_line_001".into(),
            sender_name: "Bạn LINE".into(),
            mine: false,
            msg_type: "text".into(),
            text: "[Tin nhắn đã thu hồi]".into(),
            ts: 2_000_000_009_000,
            unsent: true,
            orig_text: "Nội dung gốc bắt được trên NUC khi PC tắt".into(),
            orig_msg_type: "text".into(),
            orig_media_url: String::new(),
            ..Default::default()
        };
        assert!(core.upsert_recalled_from_vault(&vault_msg));
        let recalled_from_vault = core.list_recalled_since(2_000_000_008_000, 10);
        assert_eq!(recalled_from_vault.len(), 1);
        assert_eq!(
            recalled_from_vault[0].orig_text,
            "Nội dung gốc bắt được trên NUC khi PC tắt"
        );

        core.db.mark_conversation_read("u_line_001");
        assert_eq!(core.db.total_unread(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
