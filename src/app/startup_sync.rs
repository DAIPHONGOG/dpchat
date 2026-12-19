//! Bộ điều phối tự động đồng bộ ngầm khi mở DPChat — thống nhất cho MỌI nền tảng:
//! - Zalo (`SyncPlatform::Zalo`)
//! - LINE (`SyncPlatform::Line`)
//! - Sẵn khung mở rộng cho Messenger & các nền tảng chat khác sau này (chỉ cần thêm biến thể
//!   vào `SyncPlatform` và đăng ký nhánh xử lý trong `trigger_platform_silent_sync`).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui::{App, AsyncApp, Entity};

use crate::api;
use crate::app::{line_actions, spawn_bg, AppStore};
use crate::system::window_state::{self, ShellSettings};

/// Danh sách các nền tảng tham gia cơ chế đồng bộ ngầm khi khởi động / chuyển tài khoản.
/// Khi tích hợp thêm nền tảng mới (ví dụ Messenger, Telegram…), chỉ cần bổ sung vào enum này.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SyncPlatform {
    Zalo,
    Line,
    Telegram,
}

impl SyncPlatform {
    /// Toàn bộ nền tảng đang hỗ trợ (và sẵn khung mở rộng) theo thứ tự hiển thị chuẩn.
    pub const ALL: &'static [SyncPlatform] = &[
        SyncPlatform::Zalo,
        SyncPlatform::Line,
        SyncPlatform::Telegram,
    ];

    pub const fn as_key(self) -> &'static str {
        match self {
            SyncPlatform::Zalo => "zalo",
            SyncPlatform::Line => "line",
            SyncPlatform::Telegram => "telegram",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            SyncPlatform::Zalo => "Zalo",
            SyncPlatform::Line => "LINE",
            SyncPlatform::Telegram => "Telegram",
        }
    }

    /// Đã tích hợp lõi giao thức thật cho cả Zalo, LINE và Telegram.
    pub const fn is_implemented(self) -> bool {
        matches!(
            self,
            SyncPlatform::Zalo | SyncPlatform::Line | SyncPlatform::Telegram
        )
    }
}

/// Thời gian nghỉ tối thiểu giữa 2 lần kích hoạt đồng bộ ngầm cho cùng `(nền tảng, tài khoản)`.
const SILENT_SYNC_COOLDOWN: Duration = Duration::from_secs(12);

fn try_claim_platform_slot(
    platform: SyncPlatform,
    account_key: &str,
    now: Instant,
    min_gap: Duration,
) -> bool {
    static SLOTS: OnceLock<Mutex<HashMap<(SyncPlatform, String), Instant>>> = OnceLock::new();
    let map = SLOTS.get_or_init(|| Mutex::new(HashMap::new()));
    let Ok(mut g) = map.lock() else {
        return true;
    };
    let key = (platform, account_key.to_string());
    if let Some(prev) = g.get(&key) {
        if now.duration_since(*prev) < min_gap {
            return false;
        }
    }
    g.insert(key, now);
    true
}

/// Kiểm tra công tắc "Tự động đồng bộ ngầm khi mở DPChat" dùng chung cho toàn ứng dụng.
pub fn is_enabled(settings: &ShellSettings) -> bool {
    settings.auto_sync_on_startup
}

/// Kiểm tra một nền tảng cụ thể có đang bật đồng bộ ngầm hay không (tôn trọng cả công tắc tổng lẫn công tắc riêng).
pub fn is_platform_enabled(settings: &ShellSettings, platform: SyncPlatform) -> bool {
    if !settings.auto_sync_on_startup {
        return false;
    }
    match platform {
        SyncPlatform::Zalo => true,
        SyncPlatform::Line => settings.line_auto_sync,
        SyncPlatform::Telegram => settings.telegram_auto_sync && platform.is_implemented(),
    }
}

/// Bật/tắt công tắc đồng bộ ngầm toàn ứng dụng (đồng bộ cả `shell-settings.json` lẫn cấu hình Zalo DB).
pub fn set_enabled(store: &Entity<AppStore>, enabled: bool, cx: &mut App) {
    let updated = window_state::update_settings(&serde_json::json!({
        "auto_sync_on_startup": enabled,
    }));
    api::set_auto_sync_on_startup(enabled);
    store.update(cx, |s, cx| {
        s.shell_settings = updated;
        cx.notify();
    });
}

/// Đồng bộ công tắc từ `ShellSettings` sang các backend con khi khởi động.
pub fn sync_setting_to_backends(settings: &ShellSettings) {
    api::set_auto_sync_on_startup(settings.auto_sync_on_startup);
}

/// Ghi nhận mốc thời gian đồng bộ ngầm thành công gần nhất cho một nền tảng.
pub fn record_platform_sync_ts(
    store: &Entity<AppStore>,
    platform: SyncPlatform,
    ts_ms: i64,
    cx: &mut App,
) {
    if ts_ms <= 0 {
        return;
    }
    let updated = window_state::record_platform_auto_sync_ts(platform.as_key(), ts_ms);
    store.update(cx, |s, cx| {
        s.shell_settings = updated;
        cx.notify();
    });
}

/// Định dạng chuỗi tóm tắt mốc đồng bộ gần nhất theo từng nền tảng (ví dụ: `Zalo: 19:20 · LINE: 19:20`).
pub fn format_platform_sync_summary(
    by_platform: &BTreeMap<String, i64>,
    zalo_db_fallback_ts: i64,
    line_db_fallback_ts: i64,
) -> Option<String> {
    let mut parts = Vec::new();
    for p in SyncPlatform::ALL {
        let mut ts = by_platform.get(p.as_key()).copied().unwrap_or(0);
        if ts <= 0 {
            ts = match p {
                SyncPlatform::Zalo => zalo_db_fallback_ts,
                SyncPlatform::Line => line_db_fallback_ts,
                SyncPlatform::Telegram => 0,
            };
        }
        if ts > 0 {
            if let Some(formatted) = format_epoch_ms_short(ts) {
                parts.push(format!("{}: {formatted}", p.label()));
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

/// Định dạng ngắn mốc thời gian (epoch ms) cho một nền tảng cụ thể trong bảng Cài đặt.
pub fn format_single_platform_ts(
    by_platform: &BTreeMap<String, i64>,
    platform: SyncPlatform,
) -> Option<String> {
    let ts = by_platform.get(platform.as_key()).copied().unwrap_or(0);
    if ts > 0 {
        format_epoch_ms_short(ts)
    } else {
        None
    }
}

fn format_epoch_ms_short(ts_ms: i64) -> Option<String> {
    let secs = ts_ms / 1000;
    let dt = time::OffsetDateTime::from_unix_timestamp(secs).ok()?;
    let off = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    let local = dt.to_offset(off);
    Some(format!(
        "{:02}:{:02} {:02}/{:02}",
        local.hour(),
        local.minute(),
        local.day(),
        local.month() as u8,
    ))
}

/// Kích hoạt đồng bộ ngầm cho TẤT CẢ các nền tảng đang đăng nhập (chạy song song, im lặng).
pub fn trigger_all_logged_in_platforms(
    store: Entity<AppStore>,
    reason: &'static str,
    cx: &mut App,
) {
    let (enabled, zalo_logged, line_logged, tg_logged) = {
        let s = store.read(cx);
        (
            is_enabled(&s.shell_settings),
            s.logged_in,
            s.line_logged_in,
            s.tg_logged_in,
        )
    };
    if !enabled {
        return;
    }
    if zalo_logged {
        trigger_platform_silent_sync(store.clone(), SyncPlatform::Zalo, reason, cx);
    }
    if line_logged {
        trigger_platform_silent_sync(store.clone(), SyncPlatform::Line, reason, cx);
    }
    if tg_logged {
        trigger_platform_silent_sync(store, SyncPlatform::Telegram, reason, cx);
    }
}

/// Kích hoạt đồng bộ bù im lặng cho một nền tảng cụ thể (có cooldown chống chạy chồng chéo).
pub fn trigger_platform_silent_sync(
    store: Entity<AppStore>,
    platform: SyncPlatform,
    reason: &'static str,
    cx: &mut App,
) {
    let (enabled, account_key) = {
        let s = store.read(cx);
        let key = match platform {
            SyncPlatform::Zalo => {
                if !s.logged_in {
                    return;
                }
                s.my_uid.clone()
            }
            SyncPlatform::Line => {
                if !s.line_logged_in {
                    return;
                }
                s.line_profile
                    .as_ref()
                    .map(|p| p.mid.clone())
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| "line_default".to_string())
            }
            SyncPlatform::Telegram => {
                if !s.tg_logged_in {
                    return;
                }
                s.tg_profile
                    .as_ref()
                    .map(|p| p.user_id.to_string())
                    .filter(|id| id != "0")
                    .unwrap_or_else(|| "tg_default".to_string())
            }
        };
        (is_platform_enabled(&s.shell_settings, platform), key)
    };
    if !enabled {
        return;
    }
    if !try_claim_platform_slot(platform, &account_key, Instant::now(), SILENT_SYNC_COOLDOWN) {
        return;
    }
    match platform {
        SyncPlatform::Zalo => {
            api::set_auto_sync_on_startup(true);
            api::trigger_silent_startup_sync(reason);
        }
        SyncPlatform::Line => {
            spawn_line_silent_startup_sync(store, cx);
        }
        SyncPlatform::Telegram => {
            spawn_tg_silent_startup_sync(store, cx);
        }
    }
}

/// Người dùng chủ động bấm "Đồng bộ bù LINE ngay" từ Cài đặt LINE (bỏ qua cooldown 12s).
pub fn trigger_line_manual_catchup(store: Entity<AppStore>, cx: &mut App) {
    if !store.read(cx).line_logged_in {
        store.update(cx, |s, cx| {
            s.show_toast("Chưa đăng nhập LINE để đồng bộ", true, cx);
        });
        return;
    }
    store.update(cx, |s, cx| {
        s.show_toast("Đang đồng bộ bù hội thoại & tin thu hồi LINE ở nền…", false, cx);
    });
    spawn_line_silent_startup_sync(store, cx);
}

/// Đồng bộ bù im lặng cho nền tảng Telegram khi mở DPChat (nối chuẩn `SyncPlatform::Telegram`).
fn spawn_tg_silent_startup_sync(store: Entity<AppStore>, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cfg_snapshot = store.read_with(cx, |s, _| s.shell_settings.clone());
        let res = spawn_bg(async move {
            let core = crate::app::telegram_actions::tg_core();
            let (ts, _) = core.silent_startup_catchup().await?;
            // Kéo bù các tin nhắn Telegram bị xoá/chỉnh sửa trong lúc tắt PC từ Trạm NUC 24/7 (nếu có)
            let _ = crate::app::nuc_vault::pull_tg_deleted_from_nuc_bg(&cfg_snapshot).await;
            let folders = core.db.list_folders();
            let dialogs = core.db.list_dialogs();
            let unread = core.db.total_unread();
            let (del_cnt, tr_cnt) = core.db.deleted_and_trash_counts();
            Ok::<_, String>((ts, folders, dialogs, unread, del_cnt, tr_cnt))
        })
        .await;
        if let Ok(Ok((ts, folders, dialogs, unread, del_cnt, tr_cnt))) = res {
            let _ = cx.update(|cx| {
                record_platform_sync_ts(&store, SyncPlatform::Telegram, ts, cx);
                let dlgs_pref = dialogs.clone();
                let mut is_logged = false;
                store.update(cx, |s, cx| {
                    if !s.tg_logged_in {
                        return;
                    }
                    is_logged = true;
                    let cnt = dialogs.len();
                    s.tg_folders = folders;
                    s.tg_dialogs = dialogs;
                    s.tg_unread_total = unread;
                    s.tg_deleted_count = del_cnt;
                    s.tg_trash_count = tr_cnt;
                    s.tg_status_msg = format!("Đã tự đồng bộ ngầm {cnt} cuộc trò chuyện Telegram");
                    cx.notify();
                });
                if is_logged {
                    crate::app::telegram_actions::prefetch_tg_avatars(
                        store.clone(),
                        dlgs_pref,
                        cx,
                    );
                }
            });
        }
    })
    .detach();
}

/// Snapshot đã đọc sẵn hoàn toàn trên luồng nền (không bao giờ khoá SQLite trên luồng UI chính).
struct LineSilentSyncSnapshot {
    ts: i64,
    convs: Vec<line_app::LineConversation>,
    unread: i64,
    recalled_count: i64,
    trash_count: i64,
    avatars: Vec<(String, String)>,
    refreshed_active_cid: Option<String>,
    refreshed_active_msgs: Option<Vec<line_app::LineMessage>>,
    recalled_list: Option<Vec<line_app::LineMessage>>,
    trashed_list: Option<Vec<line_app::LineMessage>>,
}

/// Đồng bộ bù hoàn toàn im lặng cho LINE (hội thoại + top 8 phòng gần nhất + đối chiếu tin thu hồi,
/// KHÔNG đánh dấu đã đọc và KHÔNG bao giờ khoá SQLite trên luồng UI chính).
fn spawn_line_silent_startup_sync(store: Entity<AppStore>, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let (active_cid_hint, need_trash_tab, cfg_snapshot) = store.read_with(cx, |s, _| {
            (
                s.line_active_chat.clone(),
                s.line_rail_tab == 4,
                s.shell_settings.clone(),
            )
        });
        let res = spawn_bg(async move {
            let core = line_actions::line_core();
            let summary = core.silent_startup_catchup(20).await?;
            // Tự động kéo bù các tin nhắn & ảnh gốc bị thu hồi trong lúc PC tắt từ Trạm NUC 24/7 (nếu có)
            let _ = crate::app::nuc_vault::pull_recalled_from_nuc_bg(&cfg_snapshot).await;
            let convs = core.db.list_conversations();
            let unread = core.db.total_unread();
            let (recalled_count, trash_count) = core.recalled_and_trash_counts();
            let avatars: Vec<(String, String)> = convs
                .iter()
                .filter(|c| !c.avatar.is_empty())
                .map(|c| (c.id.clone(), c.avatar.clone()))
                .collect();
            let refreshed_active_msgs = active_cid_hint.as_deref().and_then(|cid| {
                let touched = summary.affected_chats.iter().any(|x| x == cid)
                    || summary.unsent_reconciled > 0;
                touched.then(|| core.db.messages_for(cid, 200))
            });
            let (recalled_list, trashed_list) = if need_trash_tab {
                (
                    Some(core.list_recalled_messages(200)),
                    Some(core.list_trashed_messages(200)),
                )
            } else {
                (None, None)
            };
            Ok::<LineSilentSyncSnapshot, String>(LineSilentSyncSnapshot {
                ts: summary.ts,
                convs,
                unread,
                recalled_count,
                trash_count,
                avatars,
                refreshed_active_cid: active_cid_hint,
                refreshed_active_msgs,
                recalled_list,
                trashed_list,
            })
        })
        .await;
        match res {
            Ok(Ok(snap)) => {
                let _ = cx.update(|cx| {
                    record_platform_sync_ts(&store, SyncPlatform::Line, snap.ts, cx);
                    let prefetch_active = snap
                        .refreshed_active_cid
                        .clone()
                        .zip(snap.refreshed_active_msgs.clone());
                    store.update(cx, |s, cx| {
                        if !s.line_logged_in {
                            return;
                        }
                        s.line_conversations = snap.convs;
                        s.line_unread_total = snap.unread;
                        s.line_recalled_count = snap.recalled_count;
                        s.line_trash_count = snap.trash_count;
                        if let Some(msgs) = snap.refreshed_active_msgs {
                            if s.line_active_chat == snap.refreshed_active_cid {
                                s.line_messages = msgs;
                            }
                        }
                        if s.line_rail_tab == 4 {
                            if let Some(rl) = snap.recalled_list {
                                s.line_recalled_msgs = rl;
                            }
                            if let Some(tl) = snap.trashed_list {
                                s.line_trashed_msgs = tl;
                            }
                        }
                        s.line_status_msg = format!(
                            "Đã tự đồng bộ ngầm {} hội thoại LINE",
                            s.line_conversations.len()
                        );
                        cx.notify();
                    });
                    if let Some((cid, msgs)) = prefetch_active {
                        line_actions::prefetch_line_chat_media(store.clone(), cid, msgs, cx);
                    }
                    line_actions::prefetch_line_avatars_public(store.clone(), snap.avatars, cx);
                });
            }
            Ok(Err(_)) | Err(_) => {}
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_cooldown_isolates_zalo_and_line_and_blocks_rapid_retrigger() {
        let t0 = Instant::now();
        assert!(try_claim_platform_slot(
            SyncPlatform::Zalo,
            "test_u1",
            t0,
            Duration::from_secs(12)
        ));
        // Cùng nền tảng + tài khoản trong 12s -> chặn chồng chéo
        assert!(!try_claim_platform_slot(
            SyncPlatform::Zalo,
            "test_u1",
            t0 + Duration::from_secs(5),
            Duration::from_secs(12)
        ));
        // Nền tảng khác (LINE) vẫn chạy độc lập song song
        assert!(try_claim_platform_slot(
            SyncPlatform::Line,
            "test_u1",
            t0 + Duration::from_secs(1),
            Duration::from_secs(12)
        ));
        // Hết 12s -> cho phép chạy lại
        assert!(try_claim_platform_slot(
            SyncPlatform::Zalo,
            "test_u1",
            t0 + Duration::from_secs(13),
            Duration::from_secs(12)
        ));
    }

    #[test]
    fn format_platform_summary_combines_zalo_and_line_with_fallbacks() {
        let mut map = BTreeMap::new();
        map.insert("line".to_string(), 1_765_000_000_000_i64);
        let txt = format_platform_sync_summary(&map, 1_765_000_060_000_i64, 0)
            .expect("phải có chuỗi tóm tắt 2 nền tảng");
        assert!(txt.contains("Zalo:"));
        assert!(txt.contains("LINE:"));
        assert!(txt.contains(" · "));
    }
}
