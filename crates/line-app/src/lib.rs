//! Crate lõi quản lý nền tảng LINE cá nhân kết nối TRỰC TIẾP (Pure Rust Thrift Compact):
//! hoạt động từ bất cứ đâu giống Zalo, không cần NUC Bridge hay máy chủ trung gian.

pub mod db;
pub mod e2ee;
pub mod protocol;
pub mod thrift;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use db::{LineConversation, LineDb, LineMessage, LineProfile};
pub use protocol::{
    save_image_bytes_as_jpg, DirectQrSession, LineAlbum, LineAlbumPhoto, LineDirectClient,
    LineSession,
};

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

    pub async fn sync_messages(
        &self,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<LineMessage>, String> {
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let list = match self
            .direct
            .fetch_messages(&sess.auth_token, &sess.mid, chat_id, limit, &self.db)
            .await
        {
            Ok(v) => v,
            Err(err) if is_token_refresh_error(&err) => {
                let refreshed = self.try_refresh_current_session().await?;
                self.direct
                    .fetch_messages(&refreshed.auth_token, &refreshed.mid, chat_id, limit, &self.db)
                    .await?
            }
            Err(e) => return Err(e),
        };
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
            .send_text(&sess.auth_token, &sess.mid, chat_id, text, &self.db)
            .await?;
        self.db.upsert_messages(std::slice::from_ref(&msg));
        Ok(msg)
    }

    /// Gửi tệp ảnh lên phòng chat LINE (chuyển đổi/đọc bytes ảnh và gửi qua OBS).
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
            .upload_and_send_image(&sess.auth_token, &sess.mid, chat_id, img_bytes, filename)
            .await?;
        self.db.upsert_messages(std::slice::from_ref(&msg));
        Ok(msg)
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
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let bytes = if let Some(rest) = media_url.strip_prefix("line-e2ee-img://") {
            let parts: Vec<&str> = rest.splitn(4, '|').collect();
            if parts.len() != 4 {
                return Err("Định dạng ảnh E2EE không hợp lệ".into());
            }
            // Ưu tiên tải bản __ud-preview nhẹ; nếu không có thì fallback tải ảnh gốc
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
                Ok(b) => b,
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
                        .await?
                }
            }
        } else if let Some(mid) = media_url.strip_prefix("line-obs://") {
            match self
                .direct
                .download_message_image(&sess.auth_token, mid, true)
                .await
            {
                Ok(b) => b,
                Err(_) => {
                    self.direct
                        .download_message_image(&sess.auth_token, mid, false)
                        .await?
                }
            }
        } else {
            return Err("Tin nhắn ảnh chưa có khoá giải mã hoặc URL hợp lệ".into());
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
        let sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        let bytes = self
            .direct
            .download_album_photo(&sess.auth_token, chat_id, album_id, &photo.oid, photo.is_video)
            .await?;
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

    pub async fn poll_operations(&self) -> Result<Vec<LineMessage>, String> {
        let mut sess = self
            .current_session()
            .ok_or_else(|| "Chưa đăng nhập LINE".to_string())?;
        if sess.last_revision == 0 {
            if let Ok(rev) = self.direct.get_last_op_revision(&sess.auth_token).await {
                sess.last_revision = rev;
                let _ = self.save_session(sess.clone());
            }
        }
        let (new_rev, msgs) = match self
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
        if !msgs.is_empty() {
            self.db.upsert_messages(&msgs);
        }
        Ok(msgs)
    }
}

fn is_token_refresh_error(err: &str) -> bool {
    let up = err.to_ascii_uppercase();
    up.contains("MUST_REFRESH_V3_TOKEN") || up.contains("CODE=96")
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
