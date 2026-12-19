//! DPChat Vault — Trạm lưu giữ tin nhắn 24/7 chạy nền (không giao diện) trên Intel NUC.
//!
//! Chức năng:
//! - Chạy trực tuyến 24/7 như thiết bị phụ độc lập (`ANDROIDSECONDARY`) của LINE, hỗ trợ Token V3 + E2EE v2
//!   và lưu ngay nội dung gốc + bản sao ảnh `.jpg` vào ổ đĩa NUC trước khi đối phương kịp thu hồi.
//! - Không bao giờ gửi `sendChatChecked` (chế độ chỉ-đọc, giữ nguyên chấm đỏ chưa đọc trên PC/điện thoại).
//! - Cung cấp REST API nội bộ bảo vệ bằng Bearer Token 256-bit để DPChat PC kéo tin thu hồi & ảnh gốc
//!   về Tab 4 (Tin thu hồi) ngay cả khi PC đã tắt nguồn trong lúc tin nhắn bị thu hồi.

mod telegram_guard;
mod zalo_guard;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use line_app::LineCore;
use serde_json::{json, Value};
use telegram_guard::TelegramGuard;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use zalo_guard::ZaloGuard;

#[derive(Clone, Debug, Default, serde::Serialize)]
struct QrState {
    status: String, // "idle" | "qr" | "pin" | "logged_in" | "error"
    qr_png_b64: String,
    pin: String,
    message: String,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct ScheduledJob {
    id: String,
    /// `"line" | "telegram"`
    platform: String,
    target_id: String,
    target_name: String,
    text: String,
    send_at_ms: i64,
    created_at_ms: i64,
    /// `"pending" | "sending" | "sent" | "failed" | "cancelled"`
    status: String,
    #[serde(default)]
    error: String,
}

struct ScheduledJobStore {
    path: PathBuf,
    jobs: Mutex<Vec<ScheduledJob>>,
}

impl ScheduledJobStore {
    fn open(data_dir: &Path) -> Self {
        let path = data_dir.join("scheduled-jobs.json");
        let mut jobs: Vec<ScheduledJob> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Khôi phục job lỡ đang `"sending"` khi NUC khởi động lại
        for j in &mut jobs {
            if j.status == "sending" {
                j.status = "pending".into();
            }
        }
        Self {
            path,
            jobs: Mutex::new(jobs),
        }
    }

    fn save_locked(path: &Path, jobs: &[ScheduledJob]) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(jobs) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::remove_file(path);
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    fn add(
        &self,
        platform: &str,
        target_id: &str,
        target_name: &str,
        text: &str,
        send_at_ms: i64,
    ) -> Result<ScheduledJob, String> {
        let plat = platform.trim().to_ascii_lowercase();
        if plat != "line" && plat != "telegram" {
            return Err("Trạm NUC 24/7 hiện hỗ trợ hẹn giờ tự động cho LINE và Telegram.".into());
        }
        if target_id.trim().is_empty() || text.trim().is_empty() {
            return Err("Thiếu phòng đích hoặc nội dung tin nhắn hẹn giờ.".into());
        }
        let now = now_ms();
        let job = ScheduledJob {
            id: format!("nuc_{now}_{}", target_id.len()),
            platform: plat,
            target_id: target_id.trim().to_string(),
            target_name: target_name.trim().to_string(),
            text: text.trim().to_string(),
            send_at_ms,
            created_at_ms: now,
            status: "pending".into(),
            error: String::new(),
        };
        if let Ok(mut g) = self.jobs.lock() {
            g.push(job.clone());
            // Giữ tối đa 200 bản ghi gần nhất để tệp luôn gọn nhẹ
            if g.len() > 200 {
                let excess = g.len() - 200;
                g.drain(0..excess);
            }
            Self::save_locked(&self.path, &g);
        }
        Ok(job)
    }

    fn list(&self) -> Vec<ScheduledJob> {
        self.jobs
            .lock()
            .map(|g| {
                let mut v = g.clone();
                v.sort_by_key(|j| j.send_at_ms);
                v
            })
            .unwrap_or_default()
    }

    fn pending_count(&self) -> usize {
        self.jobs
            .lock()
            .map(|g| g.iter().filter(|j| j.status == "pending").count())
            .unwrap_or(0)
    }

    fn cancel(&self, id: &str) -> bool {
        let Ok(mut g) = self.jobs.lock() else {
            return false;
        };
        let mut changed = false;
        for j in g.iter_mut() {
            if j.id == id && j.status == "pending" {
                j.status = "cancelled".into();
                changed = true;
            }
        }
        if changed {
            Self::save_locked(&self.path, &g);
        }
        changed
    }

    fn take_due(&self, now: i64) -> Vec<ScheduledJob> {
        let Ok(mut g) = self.jobs.lock() else {
            return Vec::new();
        };
        let mut due = Vec::new();
        for j in g.iter_mut() {
            if j.status == "pending" && j.send_at_ms <= now {
                j.status = "sending".into();
                due.push(j.clone());
            }
        }
        if !due.is_empty() {
            Self::save_locked(&self.path, &g);
        }
        due
    }

    fn mark_done(&self, id: &str, ok: bool, err: String) {
        let Ok(mut g) = self.jobs.lock() else {
            return;
        };
        for j in g.iter_mut() {
            if j.id == id {
                j.status = if ok { "sent".into() } else { "failed".into() };
                j.error = err.clone();
            }
        }
        Self::save_locked(&self.path, &g);
    }
}

struct VaultState {
    core: LineCore,
    zalo: Arc<ZaloGuard>,
    tg: Arc<TelegramGuard>,
    scheduler: ScheduledJobStore,
    api_token: String,
    started_at: Instant,
    qr: Mutex<QrState>,
    qr_gen: AtomicU64,
}

impl VaultState {
    fn set_qr(&self, status: &str, qr_png_b64: String, pin: String, message: String) {
        if let Ok(mut g) = self.qr.lock() {
            g.status = status.to_string();
            g.qr_png_b64 = qr_png_b64;
            g.pin = pin;
            g.message = message;
        }
    }

    fn snapshot_qr(&self) -> QrState {
        self.qr
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| QrState {
                status: "idle".into(),
                ..Default::default()
            })
    }
}

fn sanitize_id(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "item".into()
    } else {
        cleaned
    }
}

fn cached_image_path_for(line_dir: &Path, msg_id: &str) -> PathBuf {
    let clean = sanitize_id(msg_id);
    let media_dir = line_dir.join("media-cache");
    let full = media_dir.join(format!("full_{clean}.jpg"));
    if full.is_file() {
        return full;
    }
    media_dir.join(format!("img_{clean}.jpg"))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[tokio::main]
async fn main() {
    // Mặc định định danh thiết bị phụ NUC là slot phụ Android (ANDROIDSECONDARY) —
    // vừa độc lập hoàn toàn với slot Desktop (DESKTOPWIN) trên PC Windows (không đá phiên),
    // vừa hỗ trợ đầy đủ Token V3 (`qrCodeLoginV2ForSecure` + tự làm mới token) và E2EE v2!
    if std::env::var("DPCHAT_LINE_APP_HEADER").is_err() {
        std::env::set_var(
            "DPCHAT_LINE_APP_HEADER",
            "ANDROIDSECONDARY\t26.6.2\tAndroid OS\t16",
        );
    }
    if std::env::var("DPCHAT_LINE_USER_AGENT").is_err() {
        std::env::set_var("DPCHAT_LINE_USER_AGENT", "Line/26.6.2");
    }
    if std::env::var("DPCHAT_LINE_SYSTEM_NAME").is_err() {
        std::env::set_var("DPCHAT_LINE_SYSTEM_NAME", "DPChat Vault");
    }
    if std::env::var("DPCHAT_LINE_MODEL_NAME").is_err() {
        std::env::set_var("DPCHAT_LINE_MODEL_NAME", "Pixel 9");
    }

    let data_dir = std::env::var("VAULT_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/srv/dpchat-vault/data"));
    let bind_addr =
        std::env::var("VAULT_BIND").unwrap_or_else(|_| "0.0.0.0:8765".to_string());
    let api_token = std::env::var("VAULT_API_TOKEN")
        .unwrap_or_default()
        .trim()
        .to_string();

    if api_token.len() < 16 {
        eprintln!("[dpchat-vault] LỖI: Cần cấu hình VAULT_API_TOKEN tối thiểu 16 ký tự!");
        std::process::exit(1);
    }

    let core = match LineCore::open(&data_dir) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[dpchat-vault] Không mở được LineCore tại {}: {e}", data_dir.display());
            std::process::exit(1);
        }
    };

    if let Some(sess) = core.restore_and_verify_session().await {
        eprintln!(
            "[dpchat-vault] Đã khôi phục phiên LINE 24/7: {} (mid={}, e2ee={})",
            sess.profile.name,
            sess.mid,
            core.has_e2ee_keys()
        );
    } else {
        eprintln!("[dpchat-vault] Chưa có phiên LINE trên NUC — sẵn sàng chờ quét QR qua API.");
    }

    let zalo = match ZaloGuard::open(&data_dir, api_token.clone()) {
        Ok(z) => z,
        Err(e) => {
            eprintln!("[dpchat-vault] Không mở được ZaloGuard tại {}: {e}", data_dir.display());
            std::process::exit(1);
        }
    };

    let tg = match TelegramGuard::open(&data_dir) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[dpchat-vault] Không mở được TelegramGuard tại {}: {e}", data_dir.display());
            std::process::exit(1);
        }
    };
    tg.restore_on_boot().await;

    let scheduler = ScheduledJobStore::open(&data_dir);

    let state = Arc::new(VaultState {
        core,
        zalo,
        tg,
        scheduler,
        api_token,
        started_at: Instant::now(),
        qr: Mutex::new(QrState {
            status: "idle".into(),
            ..Default::default()
        }),
        qr_gen: AtomicU64::new(0),
    });

    // Luồng nền 1: Trực LINE realtime 24/7 (read-only) + tải sẵn ảnh gốc + dọn tin thường > 14 ngày
    let st_poller = state.clone();
    tokio::spawn(async move {
        line_247_worker(st_poller).await;
    });

    // Luồng nền 2: Trực Zalo Auto-Handover 24/7 (Standby khi PC mở, chỉ vào ca gác khi PC tắt)
    let zalo_worker = state.zalo.clone();
    tokio::spawn(async move {
        zalo_worker.run_worker().await;
    });

    // Luồng nền 3: Trực Telegram Anti-Delete 24/7 (phiên phụ song song chỉ-đọc, giữ 100% tin bị xoá/sửa)
    let tg_worker = state.tg.clone();
    tokio::spawn(async move {
        tg_worker.run_worker().await;
    });

    // Luồng nền 4: Tự động gửi tin nhắn hẹn giờ 24/7 (chạy cả khi PC tắt)
    let sched_state = state.clone();
    tokio::spawn(async move {
        schedule_247_worker(sched_state).await;
    });

    let listener = match TcpListener::bind(&bind_addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[dpchat-vault] Không bind được cổng {bind_addr}: {e}");
            std::process::exit(1);
        }
    };
    eprintln!(
        "[dpchat-vault] Sẵn sàng lắng nghe tại http://{bind_addr} (data={})",
        data_dir.display()
    );

    loop {
        match listener.accept().await {
            Ok((stream, _peer)) => {
                let st = state.clone();
                tokio::spawn(async move {
                    let _ = handle_connection(stream, st).await;
                });
            }
            Err(e) => {
                eprintln!("[dpchat-vault] Lỗi accept: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

/// Worker trực chiến LINE 24/7:
/// - Chỉ-đọc (không gọi `sendChatChecked`, không đánh dấu đã đọc).
/// - Khi có tin ảnh mới đến -> tải và giải mã `.jpg` ngay lập tức để lưu dự phòng trước khi đối phương thu hồi.
/// - Mỗi 10 phút làm mới danh sách hội thoại (tên phòng) và định kỳ dọn tin thường quá 14 ngày (giữ 100% tin thu hồi).
async fn line_247_worker(state: Arc<VaultState>) {
    let mut last_conv_sync = Instant::now() - Duration::from_secs(3600);
    let mut last_prune = Instant::now();
    loop {
        if state.core.current_session().is_none() {
            tokio::time::sleep(Duration::from_secs(3)).await;
            continue;
        }
        if last_conv_sync.elapsed() >= Duration::from_secs(600) {
            let _ = state.core.sync_conversations().await;
            last_conv_sync = Instant::now();
        }
        if last_prune.elapsed() >= Duration::from_secs(6 * 3600) {
            let cutoff = now_ms() - 14 * 24 * 3600 * 1000;
            let pruned = state.core.prune_non_recalled_before(cutoff);
            if pruned > 0 {
                eprintln!("[dpchat-vault] Đã dọn {pruned} tin nhắn thường cũ hơn 14 ngày (giữ nguyên 100% tin thu hồi).");
            }
            last_prune = Instant::now();
        }

        match state.core.poll_operations().await {
            Ok(batch) => {
                for m in &batch.incoming {
                    // Tải & giải mã ngay bản .jpg gốc khi ảnh vừa đến (trước khi có thể bị thu hồi sau vài giây!)
                    if m.msg_type == "image" && !m.media_url.trim().is_empty() {
                        let _ = state
                            .core
                            .cache_message_image_full_jpg(&m.id, &m.media_url)
                            .await;
                    }
                }
                if !batch.unsent_ids.is_empty() {
                    eprintln!(
                        "[dpchat-vault] Đã ghi nhận {} tin LINE bị thu hồi (đã bảo toàn nội dung gốc).",
                        batch.unsent_ids.len()
                    );
                }
                if batch.incoming.is_empty() && batch.unsent_ids.is_empty() {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
            }
            Err(err) => {
                let up = err.to_ascii_uppercase();
                if up.contains("V3_TOKEN_CLIENT_LOGGED_OUT")
                    || up.contains("AUTHENTICATION_FAILED")
                    || up.contains("CODE=8")
                {
                    eprintln!(
                        "[dpchat-vault] Phiên LINE trên NUC đã bị đăng xuất ({err}) -> tự ngắt phiên (giữ nguyên kho tin thu hồi)."
                    );
                    state.core.reset_session_for_e2ee_resync();
                    state.set_qr(
                        "error",
                        String::new(),
                        String::new(),
                        "Phiên LINE trên NUC đã hết hạn — hãy bấm Kết nối QR LINE cho NUC để trực tiếp tục 24/7.".into(),
                    );
                    tokio::time::sleep(Duration::from_secs(5)).await;
                } else {
                    eprintln!("[dpchat-vault] poll_operations lỗi: {err}");
                    tokio::time::sleep(Duration::from_secs(4)).await;
                }
            }
        }
    }
}

/// Worker hẹn giờ 24/7 trên Intel NUC: kiểm tra mỗi 10 giây và tự gửi LINE / Telegram đúng giờ ngay cả khi PC tắt.
async fn schedule_247_worker(state: Arc<VaultState>) {
    loop {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let due = state.scheduler.take_due(now_ms());
        for job in due {
            let res: Result<(), String> = match job.platform.as_str() {
                "line" => state
                    .core
                    .send_text(&job.target_id, &job.text)
                    .await
                    .map(|_| ()),
                "telegram" => match job.target_id.parse::<i64>() {
                    Ok(pid) => state.tg.send_text(pid, &job.text).await,
                    Err(_) => Err("peer_id Telegram không hợp lệ".into()),
                },
                other => Err(format!("Nền tảng không hỗ trợ trên NUC: {other}")),
            };
            match res {
                Ok(()) => {
                    eprintln!(
                        "[dpchat-vault] Đã tự động gửi tin hẹn giờ {} ({} -> {}).",
                        job.id, job.platform, job.target_name
                    );
                    state.scheduler.mark_done(&job.id, true, String::new());
                }
                Err(e) => {
                    eprintln!(
                        "[dpchat-vault] Gửi tin hẹn giờ {} ({}) thất bại: {e}",
                        job.id, job.platform
                    );
                    state.scheduler.mark_done(&job.id, false, e);
                }
            }
        }
    }
}

fn spawn_qr_login_flow(state: Arc<VaultState>) {
    let gen = state.qr_gen.fetch_add(1, Ordering::AcqRel) + 1;
    state.set_qr("qr", String::new(), String::new(), "Đang tạo mã QR LINE trên NUC…".into());
    tokio::spawn(async move {
        let qr = match state.core.start_qr_direct().await {
            Ok(q) => q,
            Err(e) => {
                if state.qr_gen.load(Ordering::Acquire) == gen {
                    state.set_qr("error", String::new(), String::new(), format!("Lỗi tạo QR LINE: {e}"));
                }
                return;
            }
        };
        if state.qr_gen.load(Ordering::Acquire) != gen {
            return;
        }
        state.set_qr(
            "qr",
            qr.qr_png_b64.clone(),
            String::new(),
            "Quét mã QR này bằng ứng dụng LINE trên điện thoại để kích hoạt Trạm NUC 24/7.".into(),
        );
        if let Err(e) = state.core.wait_qr_scanned(&qr).await {
            if state.qr_gen.load(Ordering::Acquire) == gen {
                state.set_qr("error", String::new(), String::new(), format!("Chờ quét QR thất bại: {e}"));
            }
            return;
        }
        if state.qr_gen.load(Ordering::Acquire) != gen {
            return;
        }
        if !state.core.try_verify_saved_cert(&qr.auth_session_id).await {
            let pin = match state.core.create_pin_code(&qr.auth_session_id).await {
                Ok(p) => p,
                Err(e) => {
                    if state.qr_gen.load(Ordering::Acquire) == gen {
                        state.set_qr("error", String::new(), String::new(), format!("Lỗi tạo mã PIN 6 số: {e}"));
                    }
                    return;
                }
            };
            if state.qr_gen.load(Ordering::Acquire) != gen {
                return;
            }
            state.set_qr(
                "pin",
                qr.qr_png_b64.clone(),
                pin.clone(),
                format!("Nhập mã xác nhận {pin} trên điện thoại LINE để hoàn tất đồng bộ khoá E2EE cho NUC."),
            );
            if let Err(e) = state.core.wait_pin_verified(&qr).await {
                if state.qr_gen.load(Ordering::Acquire) == gen {
                    state.set_qr("error", String::new(), String::new(), format!("Xác nhận PIN thất bại: {e}"));
                }
                return;
            }
        }
        if state.qr_gen.load(Ordering::Acquire) != gen {
            return;
        }
        match state.core.finish_qr_login(&qr).await {
            Ok(sess) => {
                let _ = state.core.sync_conversations().await;
                if state.qr_gen.load(Ordering::Acquire) == gen {
                    state.set_qr(
                        "logged_in",
                        String::new(),
                        String::new(),
                        format!(
                            "Đã kích hoạt Trạm NUC 24/7 cho {} (E2EE={})!",
                            sess.profile.name,
                            state.core.has_e2ee_keys()
                        ),
                    );
                }
            }
            Err(e) => {
                if state.qr_gen.load(Ordering::Acquire) == gen {
                    state.set_qr("error", String::new(), String::new(), format!("Hoàn tất đăng nhập lỗi: {e}"));
                }
            }
        }
    });
}

struct HttpReq {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn parse_http_request(buf: &[u8]) -> Option<HttpReq> {
    let head_end = find_header_end(buf).unwrap_or(buf.len());
    let text = std::str::from_utf8(&buf[..head_end]).ok()?;
    let mut lines = text.split("\r\n");
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_ascii_uppercase();
    let raw_target = parts.next()?;
    let (raw_path, raw_query) = match raw_target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_target, None),
    };
    let mut query = HashMap::new();
    if let Some(q) = raw_query {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                query.insert(k.to_string(), v.to_string());
            }
        }
    }
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let body = if head_end < buf.len() {
        buf[head_end..].to_vec()
    } else {
        Vec::new()
    };
    Some(HttpReq {
        method,
        path: raw_path.to_string(),
        query,
        headers,
        body,
    })
}

async fn read_full_http_request(stream: &mut TcpStream) -> Option<HttpReq> {
    const MAX_REQ_BYTES: usize = 256 * 1024;
    let mut buf = Vec::with_capacity(8192);
    let mut tmp = [0u8; 4096];
    let mut expected_total: Option<usize> = None;
    loop {
        if let Some(total) = expected_total {
            if buf.len() >= total {
                break;
            }
        }
        if buf.len() >= MAX_REQ_BYTES {
            break;
        }
        let n = match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut tmp)).await {
            Ok(Ok(n)) if n > 0 => n,
            _ => break,
        };
        buf.extend_from_slice(&tmp[..n]);
        if expected_total.is_none() {
            if let Some(head_end) = find_header_end(&buf) {
                let mut content_len = 0usize;
                if let Ok(head_str) = std::str::from_utf8(&buf[..head_end]) {
                    for line in head_str.split("\r\n").skip(1) {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse::<usize>().unwrap_or(0);
                                break;
                            }
                        }
                    }
                }
                expected_total = Some((head_end + content_len).min(MAX_REQ_BYTES));
                if buf.len() >= head_end + content_len {
                    break;
                }
            }
        }
    }
    if buf.is_empty() {
        return None;
    }
    parse_http_request(&buf)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_authorized(req: &HttpReq, expected_token: &str) -> bool {
    let Some(auth) = req.headers.get("authorization") else {
        return false;
    };
    let Some(tok) = auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer ")) else {
        return false;
    };
    constant_time_eq(tok.trim().as_bytes(), expected_token.as_bytes())
}

async fn write_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

async fn write_json(stream: &mut TcpStream, status: u16, reason: &str, val: Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&val).unwrap_or_else(|_| b"{}".to_vec());
    write_response(stream, status, reason, "application/json; charset=utf-8", &bytes).await
}

async fn handle_connection(mut stream: TcpStream, state: Arc<VaultState>) -> std::io::Result<()> {
    let Some(req) = read_full_http_request(&mut stream).await else {
        return Ok(());
    };

    // Cho phép proxy theo prefix `/dpchat-vault` nếu đi qua web-cho-mit/Caddy
    let clean_path = req
        .path
        .strip_prefix("/dpchat-vault")
        .unwrap_or(&req.path)
        .to_string();

    if req.method == "GET" && clean_path == "/health" {
        return write_json(
            &mut stream,
            200,
            "OK",
            json!({
                "ok": true,
                "service": "dpchat-vault",
                "version": env!("CARGO_PKG_VERSION"),
            }),
        )
        .await;
    }

    if !is_authorized(&req, &state.api_token) {
        return write_json(&mut stream, 401, "Unauthorized", json!({"error": "unauthorized"})).await;
    }

    match (req.method.as_str(), clean_path.as_str()) {
        ("GET", "/api/v1/status") => {
            let sess = state.core.current_session();
            let (rc, tc) = state.core.recalled_and_trash_counts();
            let conv_cnt = state.core.db.list_conversations().len();
            let qr = state.snapshot_qr();
            let zs = state.zalo.status();
            let ts = state.tg.status();
            write_json(
                &mut stream,
                200,
                "OK",
                json!({
                    "ok": true,
                    "service": "dpchat-vault",
                    "version": env!("CARGO_PKG_VERSION"),
                    "uptime_secs": state.started_at.elapsed().as_secs(),
                    "line_logged_in": sess.is_some(),
                    "line_name": sess.as_ref().map(|s| s.profile.name.clone()).unwrap_or_default(),
                    "line_mid": sess.as_ref().map(|s| s.mid.clone()).unwrap_or_default(),
                    "line_has_e2ee": state.core.has_e2ee_keys(),
                    "line_conversations_count": conv_cnt,
                    "line_recalled_count": rc,
                    "line_trash_count": tc,
                    "qr": qr,
                    "zalo_handover_ready": true,
                    "zalo_mode": zs.mode,
                    "zalo_uid": zs.uid,
                    "zalo_has_session": zs.has_session,
                    "zalo_ws_connected": zs.ws_connected,
                    "zalo_recalled_count": zs.recalled_count,
                    "zalo_cached_count": zs.cached_count,
                    "zalo_last_error": zs.last_error,
                    "tg_vault_ready": true,
                    "tg_api_configured": ts.api_configured,
                    "tg_api_id": ts.api_id,
                    "tg_logged_in": ts.logged_in,
                    "tg_name": ts.name,
                    "tg_username": ts.username,
                    "tg_user_id": ts.user_id,
                    "tg_dialogs_count": ts.dialogs_count,
                    "tg_deleted_count": ts.deleted_count,
                    "tg_qr": ts.qr,
                    "tg_last_error": ts.last_error,
                    "scheduled_pending_count": state.scheduler.pending_count(),
                }),
            )
            .await
        }
        ("POST", "/api/v1/line/qr/start") => {
            spawn_qr_login_flow(state.clone());
            // Chờ ngắn tối đa 2.5s để trả luôn ảnh QR trong phản hồi đầu tiên nếu LINE phản hồi nhanh
            for _ in 0..25 {
                let q = state.snapshot_qr();
                if !q.qr_png_b64.is_empty() || q.status == "error" {
                    return write_json(&mut stream, 200, "OK", json!({ "ok": true, "qr": q })).await;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let q = state.snapshot_qr();
            write_json(&mut stream, 200, "OK", json!({ "ok": true, "qr": q })).await
        }
        ("POST", "/api/v1/line/qr/cancel") => {
            state.qr_gen.fetch_add(1, Ordering::AcqRel);
            state.set_qr("idle", String::new(), String::new(), "Đã huỷ phiên QR trên NUC.".into());
            write_json(&mut stream, 200, "OK", json!({ "ok": true })).await
        }
        ("POST", "/api/v1/line/logout") => {
            state.qr_gen.fetch_add(1, Ordering::AcqRel);
            state.core.reset_session_for_e2ee_resync();
            state.set_qr("idle", String::new(), String::new(), "Đã ngắt kết nối LINE trên NUC (giữ nguyên kho tin thu hồi).".into());
            write_json(&mut stream, 200, "OK", json!({ "ok": true })).await
        }
        ("GET", "/api/v1/line/recalled") => {
            let since_ts = req
                .query
                .get("since")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let limit = req
                .query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(200)
                .clamp(1, 500);
            let conv_names: HashMap<String, String> = state
                .core
                .db
                .list_conversations()
                .into_iter()
                .map(|c| (c.id, c.name))
                .collect();
            let items = state.core.list_recalled_since(since_ts, limit);
            let out: Vec<Value> = items
                .into_iter()
                .map(|m| {
                    let has_img = cached_image_path_for(&state.core.line_dir, &m.id).is_file();
                    let chat_name = conv_names.get(&m.chat_id).cloned().unwrap_or_default();
                    json!({
                        "msg": m,
                        "chat_name": chat_name,
                        "has_cached_image": has_img,
                    })
                })
                .collect();
            write_json(
                &mut stream,
                200,
                "OK",
                json!({
                    "ok": true,
                    "count": out.len(),
                    "items": out,
                }),
            )
            .await
        }
        ("GET", p) if p.starts_with("/api/v1/line/media/") => {
            let raw_id = p.trim_start_matches("/api/v1/line/media/");
            if raw_id.is_empty() || raw_id.contains('/') || raw_id.contains("..") {
                return write_json(&mut stream, 400, "Bad Request", json!({"error": "bad_id"})).await;
            }
            let img_path = cached_image_path_for(&state.core.line_dir, raw_id);
            match tokio::fs::read(&img_path).await {
                Ok(bytes) if !bytes.is_empty() => {
                    write_response(&mut stream, 200, "OK", "image/jpeg", &bytes).await
                }
                _ => write_json(&mut stream, 404, "Not Found", json!({"error": "not_found"})).await,
            }
        }
        ("POST", "/api/v1/zalo/heartbeat") => {
            let body_json: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let enabled = body_json.get("enabled").and_then(Value::as_bool);
            let sess_enc = body_json.get("session_enc").and_then(Value::as_str);
            match state.zalo.on_pc_heartbeat(enabled, sess_enc) {
                Ok(zs) => write_json(
                    &mut stream,
                    200,
                    "OK",
                    json!({ "ok": true, "ready": true, "zalo": zs }),
                )
                .await,
                Err(e) => write_json(
                    &mut stream,
                    400,
                    "Bad Request",
                    json!({ "ok": false, "error": e }),
                )
                .await,
            }
        }
        ("POST", "/api/v1/zalo/handover-to-pc") => {
            let body_json: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let enabled = body_json.get("enabled").and_then(Value::as_bool);
            let (was_guarding, zs) = state.zalo.handover_to_pc(enabled).await;
            write_json(
                &mut stream,
                200,
                "OK",
                json!({
                    "ok": true,
                    "was_guarding": was_guarding,
                    "recalled_count": zs.recalled_count,
                    "zalo": zs,
                }),
            )
            .await
        }
        ("POST", "/api/v1/zalo/handover-to-nuc") => {
            let body_json: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let sess_enc = body_json.get("session_enc").and_then(Value::as_str);
            match state.zalo.handover_to_nuc(sess_enc) {
                Ok(zs) => write_json(
                    &mut stream,
                    200,
                    "OK",
                    json!({ "ok": true, "zalo": zs }),
                )
                .await,
                Err(e) => write_json(
                    &mut stream,
                    400,
                    "Bad Request",
                    json!({ "ok": false, "error": e }),
                )
                .await,
            }
        }
        ("POST", "/api/v1/zalo/stop") => {
            let zs = state.zalo.stop_and_clear_session().await;
            write_json(&mut stream, 200, "OK", json!({ "ok": true, "zalo": zs })).await
        }
        ("GET", "/api/v1/zalo/recalled") => {
            let since_ts = req
                .query
                .get("since")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let limit = req
                .query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(200)
                .clamp(1, 500);
            let items = state.zalo.db.list_recalled_since(since_ts, limit);
            write_json(
                &mut stream,
                200,
                "OK",
                json!({
                    "ok": true,
                    "count": items.len(),
                    "items": items,
                }),
            )
            .await
        }
        ("GET", p) if p.starts_with("/api/v1/zalo/media/") => {
            let raw_id = p.trim_start_matches("/api/v1/zalo/media/");
            if raw_id.is_empty() || raw_id.contains('/') || raw_id.contains("..") {
                return write_json(&mut stream, 400, "Bad Request", json!({"error": "bad_id"})).await;
            }
            let img_path = state.zalo.db.media_path_for(raw_id);
            match tokio::fs::read(&img_path).await {
                Ok(bytes) if !bytes.is_empty() => {
                    write_response(&mut stream, 200, "OK", "image/jpeg", &bytes).await
                }
                _ => write_json(&mut stream, 404, "Not Found", json!({"error": "not_found"})).await,
            }
        }
        ("GET", "/api/v1/telegram/api-config") => {
            if let Some(cfg) = state.tg.core.api_config() {
                let src = match state.tg.core.api_source() {
                    Some(telegram_app::TelegramApiSource::Custom) => "custom",
                    Some(telegram_app::TelegramApiSource::Nuc) => "nuc",
                    Some(telegram_app::TelegramApiSource::Embedded) => "embedded",
                    None => "none",
                };
                write_json(
                    &mut stream,
                    200,
                    "OK",
                    json!({
                        "ok": true,
                        "configured": true,
                        "api_id": cfg.api_id,
                        "api_hash": cfg.api_hash,
                        "source": src,
                    }),
                )
                .await
            } else {
                write_json(
                    &mut stream,
                    200,
                    "OK",
                    json!({
                        "ok": true,
                        "configured": false,
                        "api_id": 0,
                        "api_hash": "",
                        "source": "none",
                    }),
                )
                .await
            }
        }
        ("POST", "/api/v1/telegram/api-config") => {
            let body_json: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let api_id = body_json
                .get("api_id")
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32;
            let api_hash = body_json
                .get("api_hash")
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.tg.save_api_config(api_id, api_hash) {
                Ok(()) => write_json(&mut stream, 200, "OK", json!({ "ok": true, "tg": state.tg.status() })).await,
                Err(e) => write_json(&mut stream, 400, "Bad Request", json!({ "ok": false, "error": e })).await,
            }
        }
        ("POST", "/api/v1/telegram/qr/start") => {
            state.tg.start_qr_login();
            for _ in 0..30 {
                let q = state.tg.snapshot_qr();
                if !q.qr_png_b64.is_empty() || matches!(q.status.as_str(), "error" | "2fa" | "logged_in") {
                    return write_json(&mut stream, 200, "OK", json!({ "ok": true, "qr": q })).await;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            let q = state.tg.snapshot_qr();
            write_json(&mut stream, 200, "OK", json!({ "ok": true, "qr": q })).await
        }
        ("POST", "/api/v1/telegram/qr/cancel") => {
            state.tg.cancel_qr_login();
            write_json(&mut stream, 200, "OK", json!({ "ok": true })).await
        }
        ("POST", "/api/v1/telegram/2fa") => {
            let body_json: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let password = body_json
                .get("password")
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.tg.submit_2fa(password).await {
                Ok(msg) => write_json(&mut stream, 200, "OK", json!({ "ok": true, "message": msg, "tg": state.tg.status() })).await,
                Err(e) => write_json(&mut stream, 400, "Bad Request", json!({ "ok": false, "error": e })).await,
            }
        }
        ("POST", "/api/v1/telegram/logout") => {
            state.tg.logout().await;
            write_json(&mut stream, 200, "OK", json!({ "ok": true })).await
        }
        ("GET", "/api/v1/telegram/deleted") => {
            let since_ts = req
                .query
                .get("since")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let limit = req
                .query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(200)
                .clamp(1, 500);
            let out = state.tg.list_deleted_json(since_ts, limit);
            write_json(
                &mut stream,
                200,
                "OK",
                json!({
                    "ok": true,
                    "count": out.len(),
                    "items": out,
                }),
            )
            .await
        }
        ("GET", p) if p.starts_with("/api/v1/telegram/media/") => {
            let raw_id = p.trim_start_matches("/api/v1/telegram/media/");
            let parsed = raw_id
                .split_once('_')
                .and_then(|(a, b)| Some((a.parse::<i64>().ok()?, b.parse::<i32>().ok()?)));
            let Some((pid, mid)) = parsed else {
                return write_json(&mut stream, 400, "Bad Request", json!({"error": "bad_id"})).await;
            };
            let Some(img_path) = state.tg.cached_photo_path(pid, mid) else {
                return write_json(&mut stream, 404, "Not Found", json!({"error": "not_found"})).await;
            };
            match tokio::fs::read(&img_path).await {
                Ok(bytes) if !bytes.is_empty() => {
                    write_response(&mut stream, 200, "OK", "image/jpeg", &bytes).await
                }
                _ => write_json(&mut stream, 404, "Not Found", json!({"error": "not_found"})).await,
            }
        }
        ("POST", "/api/v1/schedule/add") => {
            let body_json: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let platform = body_json
                .get("platform")
                .and_then(Value::as_str)
                .unwrap_or("");
            let target_id = body_json
                .get("target_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let target_name = body_json
                .get("target_name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = body_json
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("");
            let send_at_ms = body_json
                .get("send_at_ms")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            match state
                .scheduler
                .add(platform, target_id, target_name, text, send_at_ms)
            {
                Ok(job) => write_json(&mut stream, 200, "OK", json!({ "ok": true, "job": job })).await,
                Err(e) => write_json(&mut stream, 400, "Bad Request", json!({ "ok": false, "error": e })).await,
            }
        }
        ("GET", "/api/v1/schedule/list") => {
            let jobs = state.scheduler.list();
            write_json(
                &mut stream,
                200,
                "OK",
                json!({ "ok": true, "count": jobs.len(), "jobs": jobs }),
            )
            .await
        }
        ("POST", "/api/v1/schedule/cancel") => {
            let body_json: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let id = body_json.get("id").and_then(Value::as_str).unwrap_or("");
            let cancelled = state.scheduler.cancel(id);
            write_json(&mut stream, 200, "OK", json!({ "ok": true, "cancelled": cancelled })).await
        }
        _ => write_json(&mut stream, 404, "Not Found", json!({"error": "not_found"})).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_request_parser_and_bearer_auth_work_cleanly() {
        let raw = b"GET /dpchat-vault/api/v1/line/recalled?since=1000&limit=50 HTTP/1.1\r\nHost: 192.168.5.200:8765\r\nAuthorization: Bearer secret_token_123456\r\n\r\n";
        let req = parse_http_request(raw).expect("parse http");
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/dpchat-vault/api/v1/line/recalled");
        assert_eq!(req.query.get("since").map(String::as_str), Some("1000"));
        assert_eq!(req.query.get("limit").map(String::as_str), Some("50"));
        assert!(is_authorized(&req, "secret_token_123456"));
        assert!(!is_authorized(&req, "wrong_token_1234567"));
    }

    #[test]
    fn sanitize_id_blocks_path_traversal() {
        assert_eq!(sanitize_id("../etc/passwd"), "___etc_passwd");
        assert_eq!(sanitize_id("540123456789"), "540123456789");
    }

    #[test]
    fn scheduled_job_store_add_due_and_cancel_work() {
        let dir = std::env::temp_dir().join(format!("dpchat_vault_sched_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ScheduledJobStore::open(&dir);
        let j1 = store
            .add("line", "c123", "Nhóm A", "Chào buổi sáng", 1000)
            .unwrap();
        let j2 = store
            .add("telegram", "999", "An", "Nhắc họp", 5000)
            .unwrap();
        assert_eq!(store.pending_count(), 2);
        assert!(store.cancel(&j2.id));
        assert_eq!(store.pending_count(), 1);
        let due = store.take_due(2000);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, j1.id);
        store.mark_done(&j1.id, true, String::new());
        assert_eq!(store.pending_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
