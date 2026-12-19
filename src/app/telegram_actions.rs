//! Điều phối toàn bộ hành động nền tảng Telegram cá nhân (Thuần Rust MTProto 2.0):
//! - Lưu & kiểm tra cặp `API_ID` / `API_HASH` chính chủ ngoài Git (`data/telegram-api.json`).
//! - Đăng nhập QR tự xoay (chuẩn Telegram Desktop PC), SĐT + OTP và mật khẩu 2FA đám mây (SRP).
//! - Đồng bộ Thư mục chat (`DialogFilters`), Hội thoại, Lịch sử tin nhắn, Gửi tin và Tab 4 Anti-Delete.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{App, AsyncApp, Entity};
use telegram_app::{
    TelegramButtonItem, TelegramCore, TelegramDialog, TelegramFolder, TelegramMember,
    TelegramMessage, TelegramPhoneSignInResult, TelegramProfile, TelegramQrStep,
    TelegramRealtimeEvent,
};
use tokio::sync::Semaphore;

use crate::app::store::TgNotifItem;
use crate::app::types::{LightboxItem, LightboxState};
use crate::app::{spawn_bg, startup_sync, translate, AppStore};

static TG_CORE: OnceLock<RwLock<Arc<TelegramCore>>> = OnceLock::new();
static TG_QR_GEN: AtomicU64 = AtomicU64::new(0);
static TG_RT_GEN: AtomicU64 = AtomicU64::new(0);
static TG_AVATAR_INFLIGHT: OnceLock<Mutex<HashSet<i64>>> = OnceLock::new();
static TG_MEDIA_INFLIGHT: OnceLock<Mutex<HashSet<(i64, i32)>>> = OnceLock::new();
static TG_DL_SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();

fn tg_avatar_inflight() -> &'static Mutex<HashSet<i64>> {
    TG_AVATAR_INFLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

fn tg_media_inflight() -> &'static Mutex<HashSet<(i64, i32)>> {
    TG_MEDIA_INFLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

fn tg_dl_sem() -> Arc<Semaphore> {
    TG_DL_SEM.get_or_init(|| Arc::new(Semaphore::new(4))).clone()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn tg_core() -> Arc<TelegramCore> {
    let lock = TG_CORE.get_or_init(|| {
        let dir = zalo_app::default_data_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let core = TelegramCore::open(&dir).expect("khởi tạo TelegramCore");
        RwLock::new(Arc::new(core))
    });
    lock.read()
        .map(|g| g.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

fn swap_tg_core(new_core: Arc<TelegramCore>) -> Arc<TelegramCore> {
    let lock = TG_CORE.get_or_init(|| RwLock::new(new_core.clone()));
    let mut g = lock.write().unwrap_or_else(|e| e.into_inner());
    std::mem::replace(&mut *g, new_core)
}

/// Khôi phục phiên Telegram đã lưu hoàn toàn ở luồng nền khi mở DPChat.
pub async fn restore_tg_session_bg() -> Option<(
    TelegramProfile,
    Vec<TelegramFolder>,
    Vec<TelegramDialog>,
    i64,
    i64,
)> {
    let core = tg_core();
    let prof = core.restore_and_verify_session().await?;
    let folders = core.db.list_folders();
    let dialogs = core.db.list_dialogs();
    let unread = core.db.total_unread();
    let del_cnt = core.db.deleted_count();
    Some((prof, folders, dialogs, unread, del_cnt))
}

/// Áp dụng phiên Telegram vừa khôi phục vào `AppStore` và tự kích hoạt đồng bộ ngầm.
pub fn apply_restored_tg_session(
    store: Entity<AppStore>,
    prof: TelegramProfile,
    folders: Vec<TelegramFolder>,
    dialogs: Vec<TelegramDialog>,
    unread: i64,
    del_cnt: i64,
    cx: &mut App,
) {
    let api_cfg = tg_core().api_config();
    let accs = tg_core().list_accounts();
    let dlgs_pref = dialogs.clone();
    store.update(cx, |s, cx| {
        s.tg_api_configured = api_cfg.is_some();
        s.tg_api_id = api_cfg.as_ref().map(|c| c.api_id).unwrap_or(0);
        s.tg_logged_in = true;
        s.tg_profile = Some(prof.clone());
        s.tg_accounts = accs;
        s.tg_folders = folders;
        s.tg_dialogs = dialogs;
        s.tg_unread_total = unread;
        s.tg_deleted_count = del_cnt;
        s.tg_qr_png_b64 = None;
        s.tg_qr_busy = false;
        s.tg_status_msg = format!("Đã kết nối Telegram ({})", prof.display_name());
        cx.notify();
    });
    prefetch_tg_avatars(store.clone(), dlgs_pref, cx);
    startup_sync::trigger_platform_silent_sync(
        store.clone(),
        startup_sync::SyncPlatform::Telegram,
        "startup",
        cx,
    );
    start_realtime_listener(store, cx);
}

/// Lưu cấu hình `API_ID` & `API_HASH` (tạo miễn phí tại `https://my.telegram.org/apps`) vào `data/telegram-api.json`.
pub fn save_api_config(
    store: Entity<AppStore>,
    api_id_raw: String,
    api_hash_raw: String,
    cx: &mut App,
) {
    let Ok(api_id) = api_id_raw.trim().parse::<i32>() else {
        store.update(cx, |s, cx| {
            s.show_toast("API_ID phải là số nguyên dương (ví dụ 12345678)", true, cx);
        });
        return;
    };
    let core = tg_core();
    match core.save_api_config(api_id, &api_hash_raw) {
        Ok(cfg) => {
            store.update(cx, |s, cx| {
                s.tg_api_configured = true;
                s.tg_api_id = cfg.api_id;
                s.tg_auth_mode = 0;
                s.tg_status_msg = "Đã lưu API_ID / API_HASH — đang tạo mã QR Telegram…".into();
                s.show_toast("Đã lưu cấu hình Telegram API thành công!", false, cx);
                cx.notify();
            });
            start_qr_login(store, cx);
        }
        Err(e) => {
            store.update(cx, |s, cx| {
                s.show_toast(e, true, cx);
            });
        }
    }
}

/// Xoá tệp `data/telegram-api.json` cục bộ để quay về dùng cấu hình API mặc định tích hợp sẵn của DPChat.
pub fn reset_api_to_default(store: Entity<AppStore>, cx: &mut App) {
    let core = tg_core();
    match core.reset_api_to_default() {
        Ok(Some(cfg)) => {
            let need_qr = store.update(cx, |s, cx| {
                s.tg_api_configured = true;
                s.tg_api_id = cfg.api_id;
                s.tg_status_msg = "Đã chuyển về API mặc định của DPChat — đang tạo mã QR…".into();
                s.show_toast("Đã khôi phục API mặc định tích hợp sẵn của DPChat!", false, cx);
                cx.notify();
                !s.tg_logged_in && s.tg_auth_mode == 0
            });
            if need_qr {
                start_qr_login(store, cx);
            }
        }
        Ok(None) => {
            store.update(cx, |s, cx| {
                s.tg_api_configured = false;
                s.tg_api_id = 0;
                s.show_toast("Đã xoá tệp API riêng (bản dựng này chưa nhúng API mặc định).", true, cx);
                cx.notify();
            });
        }
        Err(e) => {
            store.update(cx, |s, cx| {
                s.show_toast(format!("Không khôi phục được API mặc định: {e}"), true, cx);
            });
        }
    }
}

/// Dừng vòng lặp tạo/kiểm tra mã QR Telegram hiện tại.
pub fn cancel_qr_login(store: Entity<AppStore>, cx: &mut App) {
    TG_QR_GEN.fetch_add(1, Ordering::AcqRel);
    store.update(cx, |s, cx| {
        s.tg_qr_busy = false;
        s.tg_qr_png_b64 = None;
        cx.notify();
    });
}

/// Bắt đầu quy trình đăng nhập QR chuẩn Telegram Desktop PC (`auth.exportLoginToken`).
/// Tự động kiểm tra mỗi 2,5 giây và tự xoay mã QR mới khi sắp hết hạn.
pub fn start_qr_login(store: Entity<AppStore>, cx: &mut App) {
    if tg_core().api_config().is_none() {
        store.update(cx, |s, cx| {
            s.tg_api_configured = false;
            s.tg_status_msg = "Vui lòng nhập API_ID và API_HASH Telegram để bắt đầu.".into();
            cx.notify();
        });
        return;
    }
    let gen = TG_QR_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    store.update(cx, |s, cx| {
        s.tg_auth_mode = 0;
        s.tg_qr_busy = true;
        s.tg_status_msg = "Đang kết nối máy chủ Telegram MTProto để tạo mã QR…".into();
        cx.notify();
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        for attempt in 0..80 {
            if TG_QR_GEN.load(Ordering::Acquire) != gen {
                return;
            }
            if attempt > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(2500))
                    .await;
                if TG_QR_GEN.load(Ordering::Acquire) != gen {
                    return;
                }
            }
            let step = spawn_bg(async move { tg_core().poll_qr_login().await }).await;
            if TG_QR_GEN.load(Ordering::Acquire) != gen {
                return;
            }
            match step {
                Ok(Ok(TelegramQrStep::Waiting { qr_png_b64, .. })) => {
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.tg_qr_busy = false;
                            s.tg_qr_png_b64 = Some(qr_png_b64);
                            s.tg_status_msg =
                                "Mở Telegram trên điện thoại → Cài đặt → Thiết bị → Liên kết thiết bị để quét mã.".into();
                            cx.notify();
                        });
                    });
                }
                Ok(Ok(TelegramQrStep::PasswordRequired { hint })) => {
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.tg_qr_busy = false;
                            s.tg_qr_png_b64 = None;
                            s.tg_auth_mode = 2;
                            s.tg_2fa_hint = hint;
                            s.tg_status_msg =
                                "Tài khoản có bật bảo mật 2 lớp (2FA) — vui lòng nhập mật khẩu đám mây.".into();
                            cx.notify();
                        });
                    });
                    return;
                }
                Ok(Ok(TelegramQrStep::Authorized(prof))) => {
                    let _ = cx.update(|cx| {
                        on_login_success(store.clone(), prof, cx);
                    });
                    return;
                }
                Ok(Err(err)) => {
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.tg_qr_busy = false;
                            s.tg_status_msg = err;
                            cx.notify();
                        });
                    });
                    return;
                }
                Err(e) => {
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.tg_qr_busy = false;
                            s.tg_status_msg = format!("Lỗi luồng QR Telegram: {e}");
                            cx.notify();
                        });
                    });
                    return;
                }
            }
        }
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.tg_qr_busy = false;
                s.tg_status_msg = "Hết thời gian chờ quét mã QR — bấm Tạo mã QR mới để thử lại.".into();
                cx.notify();
            });
        });
    })
    .detach();
}

/// Gửi mã OTP tới số điện thoại Telegram (định dạng quốc tế `+84...`).
pub fn request_phone_otp(store: Entity<AppStore>, phone: String, cx: &mut App) {
    TG_QR_GEN.fetch_add(1, Ordering::AcqRel);
    store.update(cx, |s, cx| {
        s.tg_busy = true;
        s.tg_status_msg = "Đang gửi mã xác nhận OTP tới ứng dụng Telegram của bạn…".into();
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { tg_core().request_phone_code(&phone).await }).await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.tg_busy = false;
                match res {
                    Ok(Ok(())) => {
                        s.tg_auth_mode = 1;
                        s.tg_phone_step = 1;
                        s.tg_status_msg =
                            "Đã gửi mã OTP! Kiểm tra tin nhắn từ Telegram trên điện thoại và nhập mã bên dưới.".into();
                    }
                    Ok(Err(e)) => {
                        s.tg_status_msg = e.clone();
                        s.show_toast(e, true, cx);
                    }
                    Err(e) => {
                        let m = format!("Lỗi gửi OTP Telegram: {e}");
                        s.tg_status_msg = m.clone();
                        s.show_toast(m, true, cx);
                    }
                }
                cx.notify();
            });
        });
    })
    .detach();
}

/// Xác thực mã OTP Telegram.
pub fn verify_phone_otp(store: Entity<AppStore>, code: String, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.tg_busy = true;
        s.tg_status_msg = "Đang xác thực mã OTP…".into();
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { tg_core().sign_in_phone_code(&code).await }).await;
        let _ = cx.update(|cx| match res {
            Ok(Ok(TelegramPhoneSignInResult::Authorized(prof))) => {
                on_login_success(store.clone(), prof, cx);
            }
            Ok(Ok(TelegramPhoneSignInResult::PasswordRequired { hint })) => {
                store.update(cx, |s, cx| {
                    s.tg_busy = false;
                    s.tg_auth_mode = 2;
                    s.tg_2fa_hint = hint;
                    s.tg_status_msg =
                        "Tài khoản có bật bảo mật 2 lớp (2FA) — vui lòng nhập mật khẩu đám mây.".into();
                    cx.notify();
                });
            }
            Ok(Err(e)) => {
                store.update(cx, |s, cx| {
                    s.tg_busy = false;
                    s.tg_status_msg = e.clone();
                    s.show_toast(e, true, cx);
                    cx.notify();
                });
            }
            Err(e) => {
                store.update(cx, |s, cx| {
                    s.tg_busy = false;
                    let m = format!("Lỗi xác thực OTP: {e}");
                    s.tg_status_msg = m.clone();
                    s.show_toast(m, true, cx);
                    cx.notify();
                });
            }
        });
    })
    .detach();
}

/// Xác thực mật khẩu 2FA đám mây (SRP).
pub fn submit_2fa_password(store: Entity<AppStore>, password: String, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.tg_busy = true;
        s.tg_status_msg = "Đang xác thực mật khẩu 2FA Telegram…".into();
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { tg_core().submit_2fa_password(&password).await }).await;
        let _ = cx.update(|cx| match res {
            Ok(Ok(prof)) => on_login_success(store.clone(), prof, cx),
            Ok(Err(e)) => {
                store.update(cx, |s, cx| {
                    s.tg_busy = false;
                    s.tg_status_msg = e.clone();
                    s.show_toast(e, true, cx);
                    cx.notify();
                });
            }
            Err(e) => {
                store.update(cx, |s, cx| {
                    s.tg_busy = false;
                    let m = format!("Lỗi xác thực 2FA: {e}");
                    s.tg_status_msg = m.clone();
                    s.show_toast(m, true, cx);
                    cx.notify();
                });
            }
        });
    })
    .detach();
}

fn on_login_success(store: Entity<AppStore>, prof: TelegramProfile, cx: &mut App) {
    TG_QR_GEN.fetch_add(1, Ordering::AcqRel);
    let name = prof.display_name();
    store.update(cx, |s, cx| {
        s.tg_logged_in = true;
        s.tg_profile = Some(prof);
        s.tg_busy = false;
        s.tg_qr_busy = false;
        s.tg_qr_png_b64 = None;
        s.tg_auth_mode = 0;
        s.tg_phone_step = 0;
        s.tg_2fa_hint.clear();
        s.tg_status_msg = format!("Đã đăng nhập Telegram ({name}) — đang đồng bộ hội thoại…");
        s.show_toast(format!("Đăng nhập Telegram thành công ({name})!"), false, cx);
        cx.notify();
    });
    sync_dialogs_and_folders(store.clone(), cx);
    start_realtime_listener(store, cx);
}

/// Đồng bộ toàn bộ Thư mục chat (`DialogFilters`) và danh sách Hội thoại từ Telegram Cloud.
pub fn sync_dialogs_and_folders(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.tg_busy = true;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let core = tg_core();
            let folders = core.sync_folders().await.unwrap_or_else(|_| core.db.list_folders());
            let dialogs = core.sync_dialogs(120).await?;
            let unread = core.db.total_unread();
            let del_cnt = core.db.deleted_count();
            Ok::<_, String>((folders, dialogs, unread, del_cnt))
        })
        .await;
        let _ = cx.update(|cx| {
            let mut synced_dlgs: Option<Vec<TelegramDialog>> = None;
            store.update(cx, |s, cx| {
                s.tg_busy = false;
                match res {
                    Ok(Ok((folders, dialogs, unread, del_cnt))) => {
                        let cnt = dialogs.len();
                        synced_dlgs = Some(dialogs.clone());
                        s.tg_folders = folders;
                        s.tg_dialogs = dialogs;
                        s.tg_unread_total = unread;
                        s.tg_deleted_count = del_cnt;
                        s.tg_status_msg = format!("Đã đồng bộ {cnt} cuộc trò chuyện Telegram");
                    }
                    Ok(Err(e)) => {
                        s.tg_status_msg = e;
                    }
                    Err(e) => {
                        s.tg_status_msg = format!("Lỗi đồng bộ Telegram: {e}");
                    }
                }
                cx.notify();
            });
            if let Some(dlgs) = synced_dlgs {
                prefetch_tg_avatars(store.clone(), dlgs, cx);
            }
        });
    })
    .detach();
}

/// Chọn mở một cuộc trò chuyện Telegram: hiện tức thì từ SQLite rồi kéo bù tin mới nhất ở nền.
pub fn select_dialog(store: Entity<AppStore>, peer_id: i64, cx: &mut App) {
    let (is_group_room, has_jump) = {
        let s = store.read(cx);
        let grp = s
            .tg_dialogs
            .iter()
            .find(|d| d.peer_id == peer_id)
            .map(|d| d.is_group)
            .unwrap_or(false);
        (grp, s.tg_jump_msg_id.is_some())
    };
    let local_limit = if has_jump { 300 } else { 80 };
    store.update(cx, |s, cx| {
        s.tg_active_peer = Some(peer_id);
        s.tg_pending_attachments.clear();
        s.tg_loading_older = false;
        s.tg_reply_to = None;
        s.tg_edit_msg = None;
        s.tg_msg_menu = None;
        s.tg_conv_menu = None;
        s.tg_header_menu = None;
        s.tg_cmd_menu_open = false;
        s.tg_active_members.clear();
        s.tg_bot_commands.clear();
        s.tg_chat_search_open = false;
        s.tg_chat_search_q.clear();
        s.tg_chat_search_hits.clear();
        s.tg_chat_search_idx = 0;
        s.tg_rail_tab = 0;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let local = spawn_bg(async move {
            let core = tg_core();
            let msgs = core.db.messages_for(peer_id, local_limit);
            let shared = core.db.list_shared_media(peer_id, "photo", 60);
            (msgs, shared)
        })
        .await;
        if let Ok((msgs, shared)) = local {
            let msgs_pref = msgs.clone();
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    if s.tg_active_peer == Some(peer_id) {
                        for m in &msgs {
                            if !m.media_path.is_empty()
                                && m.msg_type != "video"
                                && PathBuf::from(&m.media_path).is_file()
                            {
                                s.tg_media_thumbs
                                    .insert((peer_id, m.msg_id), PathBuf::from(&m.media_path));
                            }
                        }
                        s.tg_messages = msgs;
                        s.tg_shared_media = shared;
                        cx.notify();
                    }
                });
                prefetch_tg_chat_media(store.clone(), peer_id, msgs_pref, cx);
            });
        }
        let fresh = spawn_bg(async move {
            let core = tg_core();
            let _ = core.sync_messages(peer_id, 60).await?;
            let msgs = core.db.messages_for(peer_id, local_limit);
            let _ = core.mark_dialog_read(peer_id).await;
            let unread = core.db.total_unread();
            let shared = core.db.list_shared_media(peer_id, "photo", 60);
            Ok::<_, String>((msgs, unread, shared))
        })
        .await;
        if let Ok(Ok((msgs, unread, shared))) = fresh {
            let msgs_pref = msgs.clone();
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    s.tg_unread_total = unread;
                    if let Some(d) = s.tg_dialogs.iter_mut().find(|x| x.peer_id == peer_id) {
                        d.unread_count = 0;
                    }
                    if s.tg_active_peer == Some(peer_id) {
                        for m in &msgs {
                            if !m.media_path.is_empty()
                                && m.msg_type != "video"
                                && PathBuf::from(&m.media_path).is_file()
                            {
                                s.tg_media_thumbs
                                    .insert((peer_id, m.msg_id), PathBuf::from(&m.media_path));
                            }
                        }
                        s.tg_messages = msgs;
                        s.tg_shared_media = shared;
                        cx.notify();
                    }
                });
                prefetch_tg_chat_media(store.clone(), peer_id, msgs_pref, cx);
            });
        }
        // Tải ngầm danh sách lệnh Bot (`/`) và thành viên nhóm (`@`) để gợi ý tức thì khi gõ
        let meta = spawn_bg(async move {
            let core = tg_core();
            let cmds = core.fetch_bot_commands(peer_id).await.unwrap_or_default();
            let mems = if is_group_room {
                core.list_group_participants(peer_id, 120)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            (cmds, mems)
        })
        .await;
        if let Ok((cmds, mems)) = meta {
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    if s.tg_active_peer == Some(peer_id) {
                        s.tg_bot_commands = cmds;
                        s.tg_active_members = mems;
                        cx.notify();
                    }
                });
            });
        }
    })
    .detach();
}

/// Gửi tin nhắn chữ tới phòng chat Telegram đang mở.
pub fn send_text_message(store: Entity<AppStore>, text: String, cx: &mut App) {
    let (peer_opt, reply_id) = {
        let s = store.read(cx);
        (s.tg_active_peer, s.tg_reply_to.as_ref().map(|m| m.msg_id))
    };
    let Some(peer_id) = peer_opt else { return };
    if text.trim().is_empty() {
        return;
    }
    store.update(cx, |s, cx| {
        s.tg_reply_to = None;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let sent = tg_core().send_text_message(peer_id, &text, reply_id).await?;
            let msgs = tg_core().db.messages_for(peer_id, 80);
            Ok::<_, String>((sent, msgs))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok((sent, msgs))) => {
                    if s.tg_active_peer == Some(peer_id) {
                        s.tg_messages = msgs;
                    }
                    if let Some(d) = s.tg_dialogs.iter_mut().find(|x| x.peer_id == peer_id) {
                        d.last_msg_id = sent.msg_id;
                        d.last_text = sent.text;
                        d.last_ts = sent.ts;
                        d.last_out = true;
                    }
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Gửi tin Telegram lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Chuyển tab trên thanh Rail DPChat khi đang ở nền tảng Telegram (đủ 4 tab như Zalo & LINE).
pub fn set_rail_tab(store: Entity<AppStore>, tab: u8, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.tg_rail_tab = tab;
        s.tg_msg_menu = None;
        s.tg_conv_menu = None;
        if tab == 2 {
            s.tg_unseen_notifs = 0;
            for n in &mut s.tg_notifs {
                n.unread = false;
            }
        }
        cx.notify();
    });
    if tab == 1 {
        sync_contacts(store, cx);
    } else if tab == 4 {
        refresh_deleted_and_trash(store.clone(), cx);
        crate::app::nuc_vault::pull_tg_deleted_silent(store, cx);
    }
}

pub fn refresh_deleted_and_trash(store: Entity<AppStore>, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let c = tg_core();
            let (del_cnt, tr_cnt) = c.db.deleted_and_trash_counts();
            let deleted = c.db.list_deleted_messages(200);
            let trashed = c.db.list_trashed_messages(200);
            (del_cnt, tr_cnt, deleted, trashed)
        })
        .await;
        if let Ok((del_cnt, tr_cnt, deleted, trashed)) = res {
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    s.tg_deleted_count = del_cnt;
                    s.tg_trash_count = tr_cnt;
                    s.tg_deleted_msgs = deleted;
                    s.tg_trashed_msgs = trashed;
                    cx.notify();
                });
            });
        }
    })
    .detach();
}

/// Khởi động (hoặc khởi động lại khi đổi tài khoản) vòng lắng nghe sự kiện realtime MTProto.
pub fn start_realtime_listener(store: Entity<AppStore>, cx: &mut App) {
    let gen = TG_RT_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut rx = tg_core().subscribe_events();
        loop {
            if TG_RT_GEN.load(Ordering::Acquire) != gen {
                break;
            }
            match rx.recv().await {
                Ok(TelegramRealtimeEvent::NewMessage(m)) => {
                    let pid = m.peer_id;
                    let mid = m.msg_id;
                    let need_preview = matches!(m.msg_type.as_str(), "photo" | "sticker" | "video");
                    let m_for_media = m.clone();
                    let m_text = m.text.clone();
                    let m_out = m.outgoing;
                    let m_sender = m.sender_name.clone();
                    let m_ts = m.ts;
                    let m_path = m.media_path.clone();
                    let _ = cx.update(|cx| {
                        let mut need_auto_translate = false;
                        store.update(cx, |s, cx| {
                            if !s.tg_logged_in {
                                return;
                            }
                            if !m_out {
                                s.tg_typing_peers.remove(&pid);
                            }
                            if !m_path.is_empty()
                                && m.msg_type != "video"
                                && PathBuf::from(&m_path).is_file()
                            {
                                s.tg_media_thumbs.insert((pid, mid), PathBuf::from(&m_path));
                            }
                            let chat_title = s
                                .tg_dialogs
                                .iter()
                                .find(|d| d.peer_id == pid)
                                .map(|d| d.title.clone())
                                .unwrap_or_else(|| format!("Telegram {pid}"));
                            if let Some(d) = s.tg_dialogs.iter_mut().find(|d| d.peer_id == pid) {
                                d.last_msg_id = mid;
                                d.last_text = m_text.clone();
                                d.last_sender = m_sender.clone();
                                d.last_ts = m_ts;
                                d.last_out = m_out;
                                if !m_out && s.tg_active_peer != Some(pid) {
                                    d.unread_count += 1;
                                    if !d.is_muted {
                                        s.tg_unread_total += 1;
                                    }
                                }
                            }
                            if s.tg_active_peer == Some(pid) {
                                if !s.tg_messages.iter().any(|x| x.msg_id == mid) {
                                    s.tg_messages.push(m.clone());
                                }
                            }
                            if !m_out {
                                s.tg_notifs.insert(
                                    0,
                                    TgNotifItem {
                                        peer_id: pid,
                                        chat_title: chat_title.clone(),
                                        sender: if m_sender.is_empty() {
                                            chat_title.clone()
                                        } else {
                                            m_sender.clone()
                                        },
                                        text: m_text.clone(),
                                        ts: m_ts,
                                        unread: s.tg_rail_tab != 2,
                                    },
                                );
                                s.tg_notifs.truncate(120);
                                if s.tg_rail_tab != 2 {
                                    s.tg_unseen_notifs += 1;
                                }
                                let room_key = format!("tg:{pid}");
                                if s.auto_translate_rooms.contains(&room_key) {
                                    need_auto_translate = true;
                                }
                            }
                            cx.notify();
                        });
                        if need_preview {
                            prefetch_tg_chat_media(store.clone(), pid, vec![m_for_media], cx);
                        }
                        if need_auto_translate {
                            let rk = format!("tg:{pid}");
                            translate::maybe_auto_translate(
                                store.clone(),
                                &rk,
                                translate::tg_msg_key(pid, mid),
                                m_text,
                                cx,
                            );
                        }
                    });
                }
                Ok(TelegramRealtimeEvent::UserTyping { peer_id, .. }) => {
                    let ts = now_ms();
                    let st_clear = store.clone();
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.tg_typing_peers.insert(peer_id, ts);
                            cx.notify();
                        });
                        cx.spawn(async move |cx: &mut AsyncApp| {
                            cx.background_executor()
                                .timer(Duration::from_millis(6500))
                                .await;
                            let _ = cx.update(|cx| {
                                st_clear.update(cx, |s, cx| {
                                    if s.tg_typing_peers.get(&peer_id).copied() == Some(ts) {
                                        s.tg_typing_peers.remove(&peer_id);
                                        cx.notify();
                                    }
                                });
                            });
                        })
                        .detach();
                    });
                }
                Ok(TelegramRealtimeEvent::UserStatus {
                    user_id,
                    status_text,
                }) => {
                    let st_txt_db = status_text.clone();
                    std::mem::drop(crate::app::tokio_rt().spawn_blocking(move || {
                        tg_core().db.update_dialog_status(user_id, &st_txt_db);
                    }));
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            if let Some(d) = s.tg_dialogs.iter_mut().find(|x| x.peer_id == user_id)
                            {
                                d.status_text = status_text;
                                cx.notify();
                            }
                        });
                    });
                }
                Ok(TelegramRealtimeEvent::MessageEdited(m)) => {
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            if s.tg_active_peer == Some(m.peer_id) {
                                if let Some(slot) =
                                    s.tg_messages.iter_mut().find(|x| x.msg_id == m.msg_id)
                                {
                                    if slot.orig_text.is_empty() && slot.text != m.text {
                                        slot.orig_text = slot.text.clone();
                                    }
                                    slot.text = m.text.clone();
                                    slot.edited = true;
                                }
                            }
                            cx.notify();
                        });
                    });
                }
                Ok(TelegramRealtimeEvent::MessagesDeleted { .. }) => {
                    let _ = cx.update(|cx| {
                        refresh_deleted_and_trash(store.clone(), cx);
                    });
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
    .detach();
}

/// Nạp tức thì (<1ms) các avatar đã cache trên đĩa và tải ngầm song song (tối đa 4 luồng) avatar thiếu.
pub fn prefetch_tg_avatars(
    store: Entity<AppStore>,
    dialogs: Vec<TelegramDialog>,
    cx: &mut App,
) {
    let core = tg_core();
    let mut disk_hits: Vec<(i64, PathBuf)> = Vec::new();
    let mut to_download: Vec<i64> = Vec::new();
    let existing_keys: HashSet<i64> = store.read(cx).tg_avatars.keys().copied().collect();

    for d in dialogs.iter().take(60) {
        if d.photo_id == 0 || d.is_saved_messages || existing_keys.contains(&d.peer_id) {
            continue;
        }
        if let Some(p) = core.existing_cached_avatar_path(d.peer_id, d.photo_id) {
            disk_hits.push((d.peer_id, p));
        } else if to_download.len() < 40 {
            let mut inf = tg_avatar_inflight()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if inf.insert(d.peer_id) {
                to_download.push(d.peer_id);
            }
        }
    }

    if !disk_hits.is_empty() {
        store.update(cx, |s, cx| {
            for (pid, p) in disk_hits {
                s.tg_avatars.insert(pid, p);
            }
            cx.notify();
        });
    }

    for pid in to_download {
        let st = store.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let res = spawn_bg(async move {
                let _permit = tg_dl_sem().acquire_owned().await.ok()?;
                let r = tg_core().download_peer_avatar_jpg(pid).await.ok().flatten();
                if let Ok(mut inf) = tg_avatar_inflight().lock() {
                    inf.remove(&pid);
                }
                r
            })
            .await
            .ok()
            .flatten();
            if let Some(path) = res {
                let _ = cx.update(|cx| {
                    st.update(cx, |s, cx| {
                        s.tg_avatars.insert(pid, path);
                        cx.notify();
                    });
                });
            }
        })
        .detach();
    }
}

/// Nạp tức thì từ đĩa + tải nền tối đa 4 luồng cho ảnh (`.jpg`), sticker (`.png`) và ảnh bìa video (`.jpg`).
pub fn prefetch_tg_chat_media(
    store: Entity<AppStore>,
    peer_id: i64,
    msgs: Vec<TelegramMessage>,
    cx: &mut App,
) {
    let core = tg_core();
    let mut disk_hits: Vec<((i64, i32), PathBuf)> = Vec::new();
    let mut to_download: Vec<(i32, String)> = Vec::new();
    let existing: HashSet<(i64, i32)> = store.read(cx).tg_media_thumbs.keys().copied().collect();

    for m in msgs.iter().rev() {
        if !matches!(m.msg_type.as_str(), "photo" | "sticker" | "video") {
            continue;
        }
        let key = (peer_id, m.msg_id);
        if existing.contains(&key) {
            continue;
        }
        if !m.media_path.is_empty()
            && m.msg_type != "video"
            && PathBuf::from(&m.media_path).is_file()
        {
            disk_hits.push((key, PathBuf::from(&m.media_path)));
            continue;
        }
        if let Some(p) = core.existing_cached_media_path(peer_id, m.msg_id, &m.msg_type) {
            disk_hits.push((key, p));
            continue;
        }
        if to_download.len() < 32 {
            let mut inf = tg_media_inflight()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if inf.insert(key) {
                to_download.push((m.msg_id, m.msg_type.clone()));
            }
        }
    }

    if !disk_hits.is_empty() {
        store.update(cx, |s, cx| {
            for (k, p) in disk_hits {
                s.tg_media_thumbs.insert(k, p);
            }
            cx.notify();
        });
    }

    for (mid, mtype) in to_download {
        let st = store.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let res = spawn_bg(async move {
                let _permit = tg_dl_sem().acquire_owned().await.ok()?;
                let r = tg_core()
                    .download_media_preview(peer_id, mid, &mtype)
                    .await
                    .ok();
                if let Ok(mut inf) = tg_media_inflight().lock() {
                    inf.remove(&(peer_id, mid));
                }
                r
            })
            .await
            .ok()
            .flatten();
            if let Some(path) = res {
                let _ = cx.update(|cx| {
                    st.update(cx, |s, cx| {
                        s.tg_media_thumbs.insert((peer_id, mid), path);
                        cx.notify();
                    });
                });
            }
        })
        .detach();
    }
}

/// Tải ảnh thu nhỏ `.jpg` của tin nhắn ảnh Telegram về `media-cache/` ở nền.
pub fn ensure_photo_thumb(store: Entity<AppStore>, peer_id: i64, msg_id: i32, cx: &mut App) {
    if store.read(cx).tg_media_thumbs.contains_key(&(peer_id, msg_id)) {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core()
                .download_message_media(peer_id, msg_id, true)
                .await
        })
        .await;
        if let Ok(Ok(path)) = res {
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    s.tg_media_thumbs.insert((peer_id, msg_id), path);
                    cx.notify();
                });
            });
        }
    })
    .detach();
}

/// Mở Ảnh hoặc Phát Video Telegram trực tiếp trong `LightboxView` nội bộ (có thanh timeline phân nhóm theo ngày).
pub fn open_media_lightbox(
    store: Entity<AppStore>,
    peer_id: i64,
    msg_id: i32,
    is_video: bool,
    cx: &mut App,
) {
    if is_video {
        let already_loading = store.read(cx).tg_video_loading.contains(&(peer_id, msg_id));
        if already_loading {
            return;
        }
        store.update(cx, |s, cx| {
            s.tg_video_loading.insert((peer_id, msg_id));
            s.show_toast("Đang tải video Telegram để phát…", false, cx);
            cx.notify();
        });
        cx.spawn(async move |cx: &mut AsyncApp| {
            let res = spawn_bg(async move {
                tg_core()
                    .download_message_media(peer_id, msg_id, false)
                    .await
            })
            .await;
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    s.tg_video_loading.remove(&(peer_id, msg_id));
                    match res {
                        Ok(Ok(video_path)) => {
                            let video_str = video_path.to_string_lossy().to_string();
                            let vthumb = s
                                .tg_media_thumbs
                                .get(&(peer_id, msg_id))
                                .map(|p| p.to_string_lossy().to_string())
                                .unwrap_or_default();
                            let (mut items, _) = build_tg_lightbox_items(s, peer_id, msg_id);
                            let idx = if let Some(pos) = items
                                .iter()
                                .position(|it| it.msg_id == msg_id.to_string())
                            {
                                items[pos].url = video_str;
                                items[pos].video = true;
                                if !vthumb.is_empty() {
                                    items[pos].thumb = vthumb;
                                }
                                pos
                            } else {
                                let ts = s
                                    .tg_messages
                                    .iter()
                                    .find(|m| m.msg_id == msg_id)
                                    .map(|m| m.ts * 1000)
                                    .unwrap_or(0);
                                let mut it = LightboxItem::media(video_str, vthumb, true);
                                it.thread_id = format!("tg:{peer_id}");
                                it.msg_id = msg_id.to_string();
                                it.ts = ts;
                                let pos = items.len();
                                items.push(it);
                                pos
                            };
                            s.lightbox = Some(LightboxState { items, index: idx });
                        }
                        Ok(Err(e)) => s.show_toast(e, true, cx),
                        Err(e) => s.show_toast(format!("Tải video Telegram lỗi: {e}"), true, cx),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        return;
    }

    let has_local = {
        let s = store.read(cx);
        s.tg_media_thumbs
            .get(&(peer_id, msg_id))
            .map(|p| p.is_file())
            .unwrap_or(false)
    };
    if has_local {
        store.update(cx, |s, cx| {
            let (items, idx) = build_tg_lightbox_items(s, peer_id, msg_id);
            if !items.is_empty() {
                s.lightbox = Some(LightboxState { items, index: idx });
                cx.notify();
            }
        });
        return;
    }

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core()
                .download_message_media(peer_id, msg_id, true)
                .await
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(path)) => {
                    s.tg_media_thumbs.insert((peer_id, msg_id), path);
                    let (items, idx) = build_tg_lightbox_items(s, peer_id, msg_id);
                    if !items.is_empty() {
                        s.lightbox = Some(LightboxState { items, index: idx });
                    }
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Tải ảnh Telegram lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

fn build_tg_lightbox_items(
    s: &AppStore,
    peer_id: i64,
    target_msg_id: i32,
) -> (Vec<LightboxItem>, usize) {
    let mut items: Vec<LightboxItem> = Vec::new();
    let mut target_idx: usize = 0;
    let source_msgs: Vec<&TelegramMessage> = if s.tg_active_peer == Some(peer_id)
        && s.tg_messages.iter().any(|m| m.msg_id == target_msg_id)
    {
        s.tg_messages.iter().collect()
    } else {
        s.tg_shared_media.iter().collect()
    };

    for m in source_msgs {
        if m.msg_type != "photo" && m.msg_type != "video" {
            continue;
        }
        let is_vid = m.msg_type == "video";
        let thumb_p = s.tg_media_thumbs.get(&(peer_id, m.msg_id)).cloned();
        let file_p = if !m.media_path.is_empty() && PathBuf::from(&m.media_path).is_file() {
            Some(PathBuf::from(&m.media_path))
        } else {
            None
        };
        if is_vid {
            if let Some(fp) = file_p {
                let full_s = fp.to_string_lossy().to_string();
                let th_s = thumb_p
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                let mut it = LightboxItem::media(full_s, th_s, true);
                it.thread_id = format!("tg:{peer_id}");
                it.msg_id = m.msg_id.to_string();
                it.ts = m.ts * 1000;
                if m.msg_id == target_msg_id {
                    target_idx = items.len();
                }
                items.push(it);
            }
        } else if let Some(p) = thumb_p.or(file_p) {
            let p_str = p.to_string_lossy().to_string();
            let mut it = LightboxItem::photo(p_str);
            it.thread_id = format!("tg:{peer_id}");
            it.msg_id = m.msg_id.to_string();
            it.ts = m.ts * 1000;
            if m.msg_id == target_msg_id {
                target_idx = items.len();
            }
            items.push(it);
        }
    }
    (items, target_idx)
}

/// Tải thêm 60 tin nhắn cũ hơn trong cuộc trò chuyện Telegram đang mở.
pub fn load_older_messages(store: Entity<AppStore>, cx: &mut App) {
    let (peer_opt, oldest_id, busy) = {
        let s = store.read(cx);
        let oid = s.tg_messages.first().map(|m| m.msg_id).unwrap_or(0);
        (s.tg_active_peer, oid, s.tg_loading_older)
    };
    let Some(peer_id) = peer_opt else { return };
    if busy {
        return;
    }
    store.update(cx, |s, cx| {
        s.tg_loading_older = true;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core().load_older_messages(peer_id, oldest_id, 60).await
        })
        .await;
        let _ = cx.update(|cx| {
            let mut loaded_msgs: Option<Vec<TelegramMessage>> = None;
            store.update(cx, |s, cx| {
                s.tg_loading_older = false;
                match res {
                    Ok(Ok((all, added))) => {
                        if s.tg_active_peer == Some(peer_id) {
                            loaded_msgs = Some(all.clone());
                            s.tg_messages = all;
                        }
                        if added == 0 {
                            s.show_toast(
                                "Đã tải toàn bộ tin nhắn cũ của cuộc trò chuyện này",
                                false,
                                cx,
                            );
                        }
                    }
                    Ok(Err(e)) => s.show_toast(e, true, cx),
                    Err(e) => s.show_toast(format!("Lỗi tải tin nhắn cũ: {e}"), true, cx),
                }
                cx.notify();
            });
            if let Some(msgs) = loaded_msgs {
                prefetch_tg_chat_media(store.clone(), peer_id, msgs, cx);
            }
        });
    })
    .detach();
}

/// Tìm kiếm tin nhắn trên toàn bộ tài khoản Telegram (SQLite + MTProto `search_all_messages`).
pub fn search_global_messages(store: Entity<AppStore>, query: String, cx: &mut App) {
    let q = query.trim().to_string();
    if q.chars().count() < 2 {
        store.update(cx, |s, cx| {
            s.tg_global_search_hits.clear();
            s.tg_global_search_busy = false;
            cx.notify();
        });
        return;
    }
    store.update(cx, |s, cx| {
        s.tg_global_search_busy = true;
        cx.notify();
    });
    let q_bg = q.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core().search_global_messages(&q_bg, 40).await
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                if s.tg_search_q.trim() == q {
                    s.tg_global_search_busy = false;
                    if let Ok(Ok(hits)) = res {
                        s.tg_global_search_hits = hits;
                    }
                    cx.notify();
                }
            });
        });
    })
    .detach();
}

/// Mở cuộc trò chuyện Telegram từ kết quả tìm kiếm toàn cục và tự cuộn tới đúng tin nhắn `msg_id`.
pub fn select_dialog_and_jump(store: Entity<AppStore>, peer_id: i64, msg_id: i32, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.tg_jump_msg_id = Some(msg_id);
        s.tg_rail_tab = 0;
        cx.notify();
    });
    select_dialog(store, peer_id, cx);
}

/// Gửi nhiều ảnh / video / tài liệu được kéo–thả từ Windows Explorer vào khung chat Telegram.
pub fn send_dropped_files(
    store: Entity<AppStore>,
    paths: Vec<PathBuf>,
    caption: String,
    cx: &mut App,
) {
    let Some(peer_id) = store.read(cx).tg_active_peer else {
        return;
    };
    let valid: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_file()).collect();
    if valid.is_empty() {
        return;
    }
    let reply_id = store.read(cx).tg_reply_to.as_ref().map(|m| m.msg_id);
    let total = valid.len();
    store.update(cx, |s, cx| {
        s.tg_reply_to = None;
        s.show_toast(
            format!("Đang gửi {total} tệp lên Telegram…"),
            false,
            cx,
        );
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let mut sent_list = Vec::new();
            for (idx, path) in valid.into_iter().enumerate() {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let as_photo = matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "bmp");
                let cap = if idx == 0 { caption.trim() } else { "" };
                let r_id = if idx == 0 { reply_id } else { None };
                let sent = tg_core()
                    .send_media_file(peer_id, &path, as_photo, cap, r_id)
                    .await?;
                sent_list.push(sent);
            }
            let msgs = tg_core().db.messages_for(peer_id, 120);
            Ok::<_, String>((sent_list, msgs))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok((sent_list, msgs))) => {
                    for sent in &sent_list {
                        if !sent.media_path.is_empty() && sent.msg_type == "photo" {
                            s.tg_media_thumbs
                                .insert((peer_id, sent.msg_id), PathBuf::from(&sent.media_path));
                        }
                    }
                    if s.tg_active_peer == Some(peer_id) {
                        s.tg_messages = msgs;
                    }
                    s.show_toast(
                        format!("Đã gửi {} tệp lên Telegram thành công!", sent_list.len()),
                        false,
                        cx,
                    );
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Gửi tệp kéo–thả Telegram lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Mở hộp thoại chọn ảnh hoặc tệp bất kỳ và gửi thẳng vào phòng Telegram đang mở (kèm chú thích nếu có).
pub fn pick_and_send_media(
    store: Entity<AppStore>,
    as_photo: bool,
    caption: String,
    cx: &mut App,
) {
    let Some(peer_id) = store.read(cx).tg_active_peer else {
        return;
    };
    let reply_id = store.read(cx).tg_reply_to.as_ref().map(|m| m.msg_id);
    store.update(cx, |s, cx| {
        s.tg_attach_menu_open = false;
        s.tg_reply_to = None;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let picked = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                let mut dlg = rfd::FileDialog::new();
                if as_photo {
                    dlg = dlg.add_filter("Hình ảnh", &["png", "jpg", "jpeg", "webp", "bmp", "gif"]);
                }
                dlg.pick_file()
            })
            .await
            .ok()
            .flatten()
        })
        .await
        .ok()
        .flatten();

        let Some(path) = picked else { return };
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.show_toast(
                    format!(
                        "Đang gửi {} lên Telegram…",
                        if as_photo { "hình ảnh" } else { "tệp" }
                    ),
                    false,
                    cx,
                );
            });
        });
        let res = spawn_bg(async move {
            let sent = tg_core()
                .send_media_file(peer_id, &path, as_photo, caption.trim(), reply_id)
                .await?;
            let msgs = tg_core().db.messages_for(peer_id, 80);
            Ok::<_, String>((sent, msgs))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok((sent, msgs))) => {
                    if !sent.media_path.is_empty() && sent.msg_type == "photo" {
                        s.tg_media_thumbs
                            .insert((peer_id, sent.msg_id), PathBuf::from(&sent.media_path));
                    }
                    if s.tg_active_peer == Some(peer_id) {
                        s.tg_messages = msgs;
                    }
                    s.show_toast("Đã gửi lên Telegram thành công!", false, cx);
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Gửi media Telegram lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Chụp ảnh vùng màn hình (tương thích gọi cũ), chuyển sang luồng chụp đa chế độ có xem trước.
pub fn capture_and_send_screenshot(store: Entity<AppStore>, hide_window: bool, cx: &mut App) {
    capture_screenshot(
        store,
        crate::system::screenshot::CaptureMode::Region,
        hide_window,
        cx,
    );
}

/// Chụp ảnh màn hình đa chế độ (kéo chuột crop vùng chọn / 1 màn hình / tất cả màn hình),
/// tự sao chép Clipboard và thêm vào thanh xem trước chờ gửi của Telegram.
pub fn capture_screenshot(
    store: Entity<AppStore>,
    mode: crate::system::screenshot::CaptureMode,
    hide_window: bool,
    cx: &mut App,
) {
    let Some(peer_id) = store.read(cx).tg_active_peer else {
        return;
    };
    store.update(cx, |s, cx| {
        s.tg_capture_menu_open = false;
        cx.notify();
    });
    let hwnd = crate::system::screenshot::capture_active_window_hwnd();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cap = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                let outcome =
                    crate::system::screenshot::capture_screen(mode, hide_window, hwnd)?;
                match outcome {
                    crate::system::screenshot::CaptureOutcome::Captured(shot) => {
                        let copied = crate::app::copy_image_to_clipboard(
                            &[],
                            shot.width as usize,
                            shot.height as usize,
                            shot.rgba,
                        );
                        Ok::<Option<(PathBuf, bool)>, String>(Some((
                            PathBuf::from(shot.path),
                            copied,
                        )))
                    }
                    crate::system::screenshot::CaptureOutcome::Cancelled => Ok(None),
                }
            })
            .await
            .map_err(|e| format!("Lỗi luồng chụp màn hình: {e}"))?
        })
        .await;
        match cap {
            Ok(Ok(Some((path, copied)))) => {
                let _ = cx.update(|cx| {
                    if store.read(cx).tg_active_peer == Some(peer_id) {
                        tg_queue_pending_files(store.clone(), vec![path], cx);
                        store.update(cx, |s, cx| {
                            let msg = if copied {
                                "Đã chụp màn hình (copy Clipboard) & thêm vào khung chat Telegram"
                            } else {
                                "Đã chụp màn hình & thêm vào khung chat Telegram"
                            };
                            s.show_toast(msg, false, cx);
                        });
                    }
                });
            }
            Ok(Ok(None)) => {}
            Ok(Err(e)) => {
                let _ = cx.update(|cx| store.update(cx, |s, cx| s.show_toast(e, true, cx)));
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi chụp màn hình: {e}"), true, cx)
                    })
                });
            }
        }
    })
    .detach();
}

/// Đưa danh sách ảnh / video / tệp vào thanh xem trước chờ gửi của Telegram (tối đa 10 mục).
pub fn tg_queue_pending_files(store: Entity<AppStore>, paths: Vec<PathBuf>, cx: &mut App) {
    if paths.is_empty() || store.read(cx).tg_active_peer.is_none() {
        return;
    }
    store.update(cx, |s, cx| {
        let mut added = 0usize;
        let mut skipped_dirs = 0usize;
        for p in paths {
            if s.tg_pending_attachments.len() >= 10 {
                s.show_toast("Tối đa 10 ảnh/video/tệp trong một lượt gửi Telegram", false, cx);
                break;
            }
            if p.is_dir() {
                skipped_dirs += 1;
                continue;
            }
            if !p.is_file() {
                continue;
            }
            let path_str = p.to_string_lossy().to_string();
            if s.tg_pending_attachments.iter().any(|x| x.path == path_str) {
                continue;
            }
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("attachment")
                .to_string();
            let is_image = crate::app::is_image_file_path(&path_str);
            let preview_url = if is_image {
                path_str.clone()
            } else {
                String::new()
            };
            s.tg_pending_attachments
                .push(crate::app::types::PendingAttachment {
                    path: path_str,
                    name,
                    preview_url,
                    is_image,
                });
            added += 1;
        }
        if added > 0 {
            cx.notify();
        }
        if skipped_dirs > 0 {
            s.show_toast(
                "Không hỗ trợ dán/kéo thư mục trực tiếp — hãy chọn tệp hoặc nén .zip",
                true,
                cx,
            );
        }
    });
}

/// Xoá một tệp khỏi hàng chờ đính kèm của Telegram.
pub fn tg_remove_pending_attachment(store: Entity<AppStore>, path: &str, cx: &mut App) {
    store.update(cx, |s, cx| {
        let before = s.tg_pending_attachments.len();
        s.tg_pending_attachments.retain(|x| x.path != path);
        if s.tg_pending_attachments.len() != before {
            cx.notify();
        }
    });
}

/// Xoá toàn bộ tệp đang chờ gửi của Telegram.
pub fn tg_clear_pending_attachments(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        if !s.tg_pending_attachments.is_empty() {
            s.tg_pending_attachments.clear();
            cx.notify();
        }
    });
}

/// Đọc ảnh / video / tệp từ Clipboard ở luồng nền và đưa vào thanh xem trước chờ gửi của Telegram.
pub fn tg_paste_clipboard_media(store: Entity<AppStore>, cx: &mut App) {
    let Some(peer_id) = store.read(cx).tg_active_peer else {
        return;
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(crate::app::read_clipboard_media)
                .await
                .ok()
                .flatten()
        })
        .await
        .ok()
        .flatten();
        if let Some(paths) = res {
            if !paths.is_empty() {
                let pb_list: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
                let _ = cx.update(|cx| {
                    if store.read(cx).tg_active_peer == Some(peer_id) {
                        tg_queue_pending_files(store, pb_list, cx);
                    }
                });
            }
        }
    })
    .detach();
}

/// Gửi toàn bộ tệp đang chờ kèm chú thích (nếu có), hoặc gửi văn bản thuần khi không có tệp đính kèm.
pub fn send_pending_and_text(store: Entity<AppStore>, text: String, cx: &mut App) {
    let pending: Vec<PathBuf> = store.update(cx, |s, cx| {
        let list = s
            .tg_pending_attachments
            .drain(..)
            .map(|a| PathBuf::from(a.path))
            .collect::<Vec<_>>();
        if !list.is_empty() {
            cx.notify();
        }
        list
    });
    if !pending.is_empty() {
        send_dropped_files(store, pending, text, cx);
    } else if !text.trim().is_empty() {
        send_text_message(store, text, cx);
    }
}

/// Dán trực tiếp ảnh / video / tệp từ Clipboard Windows (`Ctrl+V`) vào thanh xem trước của Telegram.
pub fn paste_clipboard_image_and_send(
    store: Entity<AppStore>,
    _caption: String,
    cx: &mut App,
) -> bool {
    if store.read(cx).tg_active_peer.is_none() {
        return false;
    }
    let Some(paths) = crate::app::read_clipboard_media() else {
        return false;
    };
    if paths.is_empty() {
        return false;
    }
    let pb_list: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    tg_queue_pending_files(store, pb_list, cx);
    true
}

/// Tải ảnh (luôn `.jpg`) hoặc tệp Telegram và lưu theo vị trí người dùng chọn (hoặc mở ngay).
pub fn download_and_save_media(
    store: Entity<AppStore>,
    peer_id: i64,
    msg_id: i32,
    as_jpg: bool,
    open_after: bool,
    cx: &mut App,
) {
    store.update(cx, |s, cx| {
        s.show_toast(
            if as_jpg {
                "Đang tải ảnh (.jpg) từ Telegram…"
            } else {
                "Đang tải tệp từ Telegram…"
            },
            false,
            cx,
        );
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let cached = tg_core()
                .download_message_media(peer_id, msg_id, as_jpg)
                .await?;
            if open_after {
                let _ = open::that(&cached);
                return Ok::<String, String>(format!("Đã mở {}", cached.display()));
            }
            let default_name = if as_jpg {
                format!("telegram_{peer_id}_{msg_id}.jpg")
            } else {
                cached
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("telegram_file")
                    .to_string()
            };
            let dest = tokio::task::spawn_blocking(move || {
                let mut dlg = rfd::FileDialog::new().set_file_name(&default_name);
                if as_jpg {
                    dlg = dlg.add_filter("Ảnh JPEG (.jpg)", &["jpg", "jpeg"]);
                }
                dlg.save_file()
            })
            .await
            .ok()
            .flatten();
            if let Some(target) = dest {
                std::fs::copy(&cached, &target).map_err(|e| format!("Lưu tệp lỗi: {e}"))?;
                Ok(format!("Đã lưu thành công: {}", target.display()))
            } else {
                Ok(String::new())
            }
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(msg)) if !msg.is_empty() => s.show_toast(msg, false, cx),
                Ok(Ok(_)) => {}
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Tải media lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Lưu chỉnh sửa tin nhắn đang ở chế độ Edit.
pub fn submit_edit_message(store: Entity<AppStore>, new_text: String, cx: &mut App) {
    let Some(edit_m) = store.read(cx).tg_edit_msg.clone() else {
        return;
    };
    let pid = edit_m.peer_id;
    let mid = edit_m.msg_id;
    store.update(cx, |s, cx| {
        s.tg_edit_msg = None;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core().edit_text_message(pid, mid, &new_text).await?;
            Ok::<_, String>(tg_core().db.messages_for(pid, 80))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(msgs)) => {
                    if s.tg_active_peer == Some(pid) {
                        s.tg_messages = msgs;
                    }
                    s.show_toast("Đã chỉnh sửa tin nhắn Telegram", false, cx);
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Sửa tin lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

pub fn delete_message(
    store: Entity<AppStore>,
    peer_id: i64,
    msg_id: i32,
    revoke_for_all: bool,
    cx: &mut App,
) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core().delete_message(peer_id, msg_id, revoke_for_all).await?;
            let msgs = tg_core().db.messages_for(peer_id, 80);
            let (dc, tc) = tg_core().db.deleted_and_trash_counts();
            Ok::<_, String>((msgs, dc, tc))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok((msgs, dc, tc))) => {
                    if s.tg_active_peer == Some(peer_id) {
                        s.tg_messages = msgs;
                    }
                    s.tg_deleted_count = dc;
                    s.tg_trash_count = tc;
                    s.show_toast(
                        if revoke_for_all {
                            "Đã xoá tin nhắn cho mọi người (lưu bản sao ở Thùng rác)"
                        } else {
                            "Đã xoá tin nhắn phía bạn (lưu bản sao ở Thùng rác)"
                        },
                        false,
                        cx,
                    );
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Xoá tin lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

pub fn restore_from_trash(store: Entity<AppStore>, peer_id: i64, msg_id: i32, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _ = spawn_bg(async move {
            tg_core().db.restore_from_local_trash(peer_id, msg_id);
        })
        .await;
        let _ = cx.update(|cx| {
            refresh_deleted_and_trash(store.clone(), cx);
            store.update(cx, |s, cx| {
                s.show_toast("Đã khôi phục tin nhắn từ Thùng rác", false, cx);
            });
        });
    })
    .detach();
}

pub fn purge_from_trash(store: Entity<AppStore>, peer_id: i64, msg_id: i32, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _ = spawn_bg(async move {
            tg_core().db.purge_from_local_trash(peer_id, msg_id);
        })
        .await;
        let _ = cx.update(|cx| {
            refresh_deleted_and_trash(store.clone(), cx);
            store.update(cx, |s, cx| {
                s.show_toast("Đã xoá vĩnh viễn tin nhắn khỏi Thùng rác", false, cx);
            });
        });
    })
    .detach();
}

pub fn pin_or_unpin_message(
    store: Entity<AppStore>,
    peer_id: i64,
    msg_id: i32,
    pin: bool,
    cx: &mut App,
) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core().pin_or_unpin_message(peer_id, msg_id, pin).await?;
            Ok::<_, String>(tg_core().db.messages_for(peer_id, 80))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(msgs)) => {
                    if s.tg_active_peer == Some(peer_id) {
                        s.tg_messages = msgs;
                    }
                    s.show_toast(
                        if pin {
                            "Đã ghim tin nhắn Telegram"
                        } else {
                            "Đã bỏ ghim tin nhắn Telegram"
                        },
                        false,
                        cx,
                    );
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Ghim tin lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

pub fn forward_message(
    store: Entity<AppStore>,
    from_peer_id: i64,
    msg_id: i32,
    to_peer_id: i64,
    cx: &mut App,
) {
    store.update(cx, |s, cx| {
        s.tg_forward_msg = None;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core()
                .forward_message(from_peer_id, msg_id, to_peer_id)
                .await
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(())) => s.show_toast("Đã chuyển tiếp tin nhắn Telegram!", false, cx),
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Chuyển tiếp lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

pub fn react_message(
    store: Entity<AppStore>,
    peer_id: i64,
    msg_id: i32,
    emoji: String,
    cx: &mut App,
) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core().react_message(peer_id, msg_id, &emoji).await?;
            Ok::<_, String>(tg_core().db.messages_for(peer_id, 80))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(msgs)) => {
                    if s.tg_active_peer == Some(peer_id) {
                        s.tg_messages = msgs;
                    }
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Thả cảm xúc lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

pub fn copy_text(store: Entity<AppStore>, text: String, cx: &mut App) {
    let ok = arboard::Clipboard::new()
        .and_then(|mut cb| cb.set_text(text))
        .is_ok();
    store.update(cx, |s, cx| {
        s.show_toast(
            if ok {
                "Đã sao chép văn bản"
            } else {
                "Không thể sao chép văn bản"
            },
            !ok,
            cx,
        );
    });
}

/// Tìm kiếm nội dung tin nhắn trong cuộc trò chuyện đang mở (SQLite + máy chủ Telegram).
pub fn search_in_active_chat(store: Entity<AppStore>, query: String, cx: &mut App) {
    let Some(peer_id) = store.read(cx).tg_active_peer else {
        return;
    };
    store.update(cx, |s, cx| {
        s.tg_chat_search_q = query.clone();
        s.tg_chat_search_idx = 0;
        if query.trim().is_empty() {
            s.tg_chat_search_hits.clear();
        }
        cx.notify();
    });
    if query.trim().is_empty() {
        return;
    }
    let q_bg = query.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let hits = tg_core().search_chat_messages(peer_id, &q_bg, 50).await?;
            let msgs = tg_core().db.messages_for(peer_id, 120);
            Ok::<_, String>((hits, msgs))
        })
        .await;
        if let Ok(Ok((hits, msgs))) = res {
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    if s.tg_active_peer == Some(peer_id) && s.tg_chat_search_q == query {
                        s.tg_chat_search_hits = hits;
                        s.tg_chat_search_idx = 0;
                        s.tg_messages = msgs;
                        cx.notify();
                    }
                });
            });
        }
    })
    .detach();
}

/// Đồng bộ danh bạ Telegram cho Tab 1 Danh bạ.
pub fn sync_contacts(store: Entity<AppStore>, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let local = spawn_bg(async move { tg_core().db.list_contacts() }).await;
        if let Ok(list) = local {
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    if !list.is_empty() {
                        s.tg_contacts = list;
                        cx.notify();
                    }
                });
            });
        }
        let fresh = spawn_bg(async move {
            let cts = tg_core().sync_contacts().await?;
            let dlgs = tg_core().db.list_dialogs();
            Ok::<_, String>((cts, dlgs))
        })
        .await;
        if let Ok(Ok((cts, dlgs))) = fresh {
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    s.tg_contacts = cts;
                    s.tg_dialogs = dlgs;
                    cx.notify();
                });
            });
        }
    })
    .detach();
}

/// Thao tác menu chuột phải hội thoại cột trái (Ghim / Tắt tiếng / Lưu trữ / Đánh dấu đã đọc).
pub fn toggle_dialog_pinned(store: Entity<AppStore>, peer_id: i64, pin: bool, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core().toggle_dialog_pinned(peer_id, pin).await?;
            Ok::<_, String>(tg_core().db.list_dialogs())
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(dlgs)) => {
                    s.tg_dialogs = dlgs;
                    s.show_toast(
                        if pin { "Đã ghim hội thoại" } else { "Đã bỏ ghim hội thoại" },
                        false,
                        cx,
                    );
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Ghim hội thoại lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

pub fn toggle_dialog_muted(store: Entity<AppStore>, peer_id: i64, mute: bool, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core().toggle_dialog_muted(peer_id, mute).await?;
            Ok::<_, String>((tg_core().db.list_dialogs(), tg_core().db.total_unread()))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok((dlgs, unread))) => {
                    s.tg_dialogs = dlgs;
                    s.tg_unread_total = unread;
                    s.show_toast(
                        if mute {
                            "Đã tắt thông báo hội thoại"
                        } else {
                            "Đã bật thông báo hội thoại"
                        },
                        false,
                        cx,
                    );
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Lỗi thông báo hội thoại: {e}"), true, cx),
            });
        });
    })
    .detach();
}

pub fn toggle_dialog_archived(store: Entity<AppStore>, peer_id: i64, archive: bool, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core().toggle_dialog_archived(peer_id, archive).await?;
            Ok::<_, String>(tg_core().db.list_dialogs())
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(dlgs)) => {
                    s.tg_dialogs = dlgs;
                    s.show_toast(
                        if archive {
                            "Đã chuyển vào Lưu trữ"
                        } else {
                            "Đã đưa ra khỏi Lưu trữ"
                        },
                        false,
                        cx,
                    );
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Lỗi lưu trữ hội thoại: {e}"), true, cx),
            });
        });
    })
    .detach();
}

pub fn mark_dialog_read(store: Entity<AppStore>, peer_id: i64, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core().mark_dialog_read(peer_id).await?;
            Ok::<_, String>((tg_core().db.list_dialogs(), tg_core().db.total_unread()))
        })
        .await;
        if let Ok(Ok((dlgs, unread))) = res {
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    s.tg_dialogs = dlgs;
                    s.tg_unread_total = unread;
                    cx.notify();
                });
            });
        }
    })
    .detach();
}

pub fn load_shared_media(store: Entity<AppStore>, tab: u8, cx: &mut App) {
    let Some(peer_id) = store.read(cx).tg_active_peer else {
        return;
    };
    store.update(cx, |s, cx| {
        s.tg_info_media_tab = tab;
        cx.notify();
    });
    let kind = match tab {
        0 => "photo",
        1 => "document",
        _ => "link",
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let items = spawn_bg(async move { tg_core().db.list_shared_media(peer_id, kind, 80) }).await;
        if let Ok(list) = items {
            let pref_list = if tab == 0 { list.clone() } else { Vec::new() };
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    if s.tg_active_peer == Some(peer_id) && s.tg_info_media_tab == tab {
                        s.tg_shared_media = list;
                        cx.notify();
                    }
                });
                if !pref_list.is_empty() {
                    prefetch_tg_chat_media(store.clone(), peer_id, pref_list, cx);
                }
            });
        }
    })
    .detach();
}

/// Mở bảng xem Thành viên nhóm / kênh Telegram (`iter_participants`).
pub fn open_group_members(store: Entity<AppStore>, peer_id: i64, title: String, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.tg_header_menu = None;
        s.tg_members_modal = Some((peer_id, title));
        s.tg_members.clear();
        s.tg_members_loading = true;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { tg_core().list_group_participants(peer_id, 200).await }).await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.tg_members_loading = false;
                match res {
                    Ok(Ok(list)) => {
                        s.tg_members = list;
                    }
                    Ok(Err(e)) => s.show_toast(e, true, cx),
                    Err(e) => s.show_toast(format!("Lỗi tải thành viên nhóm: {e}"), true, cx),
                }
                cx.notify();
            });
        });
    })
    .detach();
}

/// Bấm vào một thành viên nhóm Telegram để mở thẳng phòng nhắn tin riêng với người đó.
pub fn open_member_direct_chat(store: Entity<AppStore>, member: TelegramMember, cx: &mut App) {
    let uid = member.user_id;
    store.update(cx, |s, cx| {
        s.tg_members_modal = None;
        s.tg_rail_tab = 0;
        if !s.tg_dialogs.iter().any(|d| d.peer_id == uid) {
            let dlg = TelegramDialog {
                peer_id: uid,
                peer_kind: "user".into(),
                access_hash: member.access_hash,
                title: member.name.clone(),
                username: member.username.clone(),
                phone: member.phone.clone(),
                ..Default::default()
            };
            tg_core().db.upsert_dialogs(&[dlg.clone()]);
            s.tg_dialogs.insert(0, dlg);
        }
        cx.notify();
    });
    select_dialog(store, uid, cx);
}

/// Xuất lịch sử cuộc trò chuyện Telegram đang mở ra tệp `.txt`.
pub fn export_active_chat_txt(store: Entity<AppStore>, peer_id: i64, title: String, cx: &mut App) {
    let safe_name: String = title
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(40)
        .collect();
    let default_file = format!(
        "telegram_{}.txt",
        if safe_name.is_empty() { "chat".into() } else { safe_name }
    );
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let save_opt = tokio::task::spawn_blocking(move || {
                rfd::FileDialog::new()
                    .set_file_name(&default_file)
                    .add_filter("Tệp văn bản (.txt)", &["txt"])
                    .save_file()
            })
            .await
            .map_err(|e| format!("Lỗi hộp thoại lưu tệp: {e}"))?;
            let Some(out_path) = save_opt else {
                return Ok::<Option<(usize, PathBuf)>, String>(None);
            };
            let count = tg_core().export_chat_history_txt(peer_id, &out_path)?;
            Ok(Some((count, out_path)))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(Some((cnt, path)))) => s.show_toast(
                    format!("Đã lưu {cnt} tin nhắn ra {}", path.display()),
                    false,
                    cx,
                ),
                Ok(Ok(None)) => {}
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Lỗi xuất lịch sử chat: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Xoá lịch sử tin nhắn Telegram cục bộ trên máy (giữ nguyên tin bị thu hồi/xoá từ xa).
pub fn clear_chat_local(store: Entity<AppStore>, peer_id: i64, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _ = spawn_bg(async move {
            tg_core().clear_chat_history_local(peer_id);
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                if s.tg_active_peer == Some(peer_id) {
                    s.tg_messages.clear();
                    s.tg_shared_media.clear();
                }
                s.show_toast("Đã xoá lịch sử trên máy (vẫn giữ tin bị thu hồi/xoá)", false, cx);
                cx.notify();
            });
        });
    })
    .detach();
}

/// Xác nhận rời khỏi Nhóm / Kênh hoặc xoá hội thoại khỏi danh sách Telegram.
pub fn leave_dialog_confirmed(store: Entity<AppStore>, peer_id: i64, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.tg_leave_confirm = None;
        s.tg_header_menu = None;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core().leave_or_delete_dialog(peer_id).await?;
            Ok::<_, String>((tg_core().db.list_dialogs(), tg_core().db.total_unread()))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok((dlgs, unread))) => {
                    s.tg_dialogs = dlgs;
                    s.tg_unread_total = unread;
                    if s.tg_active_peer == Some(peer_id) {
                        s.tg_active_peer = None;
                        s.tg_messages.clear();
                        s.tg_shared_media.clear();
                    }
                    s.show_toast("Đã rời khỏi nhóm / xoá cuộc trò chuyện", false, cx);
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Rời nhóm thất bại: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Vào phòng hoặc mở phòng Telegram từ `@username`, link `t.me/...`, hoặc link mời `t.me/+...`.
pub fn join_or_open_room(
    store: Entity<AppStore>,
    raw_input: String,
    auto_join: bool,
    cx: &mut App,
) {
    let trimmed = raw_input.trim().to_string();
    if trimmed.is_empty() {
        store.update(cx, |s, cx| {
            s.show_toast("Hãy nhập @username hoặc đường dẫn t.me/...", true, cx);
        });
        return;
    }
    store.update(cx, |s, cx| {
        s.tg_join_busy = true;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let dlg = tg_core().join_or_open_by_input(&trimmed, auto_join).await?;
            let all = tg_core().db.list_dialogs();
            Ok::<_, String>((dlg, all))
        })
        .await;
        let _ = cx.update(|cx| {
            let mut open_pid = None;
            store.update(cx, |s, cx| {
                s.tg_join_busy = false;
                match res {
                    Ok(Ok((dlg, all))) => {
                        let joined_msg = if dlg.is_left {
                            format!("Đã mở xem trước «{}» — bấm Vào phòng để tham gia", dlg.title)
                        } else {
                            format!("Đã vào phòng «{}»", dlg.title)
                        };
                        open_pid = Some(dlg.peer_id);
                        s.tg_dialogs = all;
                        s.tg_join_modal_open = false;
                        s.tg_rail_tab = 0;
                        s.show_toast(joined_msg, false, cx);
                    }
                    Ok(Err(e)) => s.show_toast(e, true, cx),
                    Err(e) => s.show_toast(format!("Không thể vào phòng: {e}"), true, cx),
                }
                cx.notify();
            });
            if let Some(pid) = open_pid {
                select_dialog(store.clone(), pid, cx);
            }
        });
    })
    .detach();
}

/// Bấm nút "Vào phòng" trực tiếp cho Nhóm / Kênh đang mở trong khung chat.
pub fn join_active_room(store: Entity<AppStore>, peer_id: i64, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core().join_dialog_by_peer(peer_id).await?;
            Ok::<_, String>(tg_core().db.list_dialogs())
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(dlgs)) => {
                    s.tg_dialogs = dlgs;
                    s.show_toast("Đã tham gia phòng Telegram thành công!", false, cx);
                    cx.notify();
                }
                Ok(Err(e)) => s.show_toast(e, true, cx),
                Err(e) => s.show_toast(format!("Tham gia phòng thất bại: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Mở bất kỳ liên kết nào trong khung chat Telegram:
/// - Link `t.me/...` hoặc `telegram.me/...` -> mở thẳng phòng trong DPChat (có nút Vào phòng).
/// - Link web khác (`https://...`, `http://...`, `www....`) -> mở trình duyệt mặc định.
pub fn open_link_or_tme(store: Entity<AppStore>, raw_url: String, cx: &mut App) {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return;
    }
    let low = trimmed.to_ascii_lowercase();
    if low.contains("t.me/") || low.contains("telegram.me/") {
        let is_invite = low.contains("t.me/+") || low.contains("joinchat/");
        join_or_open_room(store, trimmed.to_string(), is_invite, cx);
        return;
    }
    let full = if low.starts_with("http://") || low.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    if let Err(e) = open::that(&full) {
        store.update(cx, |s, cx| {
            s.show_toast(format!("Không mở được liên kết: {e}"), true, cx);
        });
    }
}

/// Bấm nút Bot (Inline Keyboard hoặc Reply Keyboard) trong khung chat Telegram.
pub fn press_bot_button(
    store: Entity<AppStore>,
    peer_id: i64,
    msg_id: i32,
    btn: TelegramButtonItem,
    cx: &mut App,
) {
    match btn.kind.as_str() {
        "url" => {
            open_link_or_tme(store, btn.value, cx);
        }
        "copy" => {
            copy_text(store, btn.value, cx);
        }
        "reply" => {
            send_text_message(store, btn.value, cx);
        }
        "switch" => {
            send_text_message(store, btn.value, cx);
        }
        "callback" => {
            let data_b64 = btn.value.clone();
            let label = btn.text.clone();
            cx.spawn(async move |cx: &mut AsyncApp| {
                let res = spawn_bg(async move {
                    tg_core().press_callback_button(peer_id, msg_id, &data_b64).await
                })
                .await;
                let _ = cx.update(|cx| {
                    let mut open_url = None;
                    store.update(cx, |s, cx| match res {
                        Ok(Ok((msg_opt, url_opt))) => {
                            open_url = url_opt;
                            if let Some(txt) = msg_opt.filter(|t| !t.trim().is_empty()) {
                                s.show_toast(txt, false, cx);
                            } else {
                                s.show_toast(format!("Đã bấm «{label}»"), false, cx);
                            }
                        }
                        Ok(Err(e)) => s.show_toast(e, true, cx),
                        Err(e) => s.show_toast(format!("Lỗi bấm nút Bot: {e}"), true, cx),
                    });
                    if let Some(u) = open_url {
                        open_link_or_tme(store.clone(), u, cx);
                    }
                });
            })
            .detach();
        }
        _ => {
            send_text_message(store, btn.text, cx);
        }
    }
}

/// Khôi phục phiên và đồng bộ nền khi người dùng bấm sang tab Telegram lần đầu.
pub fn restore_session_and_sync(store: Entity<AppStore>, cx: &mut App) {
    let api_cfg = tg_core().api_config();
    let shell_cfg = store.read(cx).shell_settings.clone();
    store.update(cx, |s, cx| {
        s.tg_api_configured = api_cfg.is_some();
        s.tg_api_id = api_cfg.as_ref().map(|c| c.api_id).unwrap_or(0);
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        // Luôn thử đồng bộ dự phòng/xoay API Telegram từ Trạm NUC (nếu NUC bật & có token)
        let nuc_sync_res = spawn_bg(async move {
            crate::app::nuc_vault::sync_tg_api_from_nuc_bg(&shell_cfg, false)
                .await
                .ok()
                .flatten()
        })
        .await;
        if let Ok(Some((_updated, eff_cfg))) = nuc_sync_res {
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    s.tg_api_configured = true;
                    s.tg_api_id = eff_cfg.api_id;
                    cx.notify();
                });
            });
        }

        if tg_core().api_config().is_none() {
            return;
        }
        let res = spawn_bg(restore_tg_session_bg()).await;
        let _ = cx.update(|cx| {
            if let Ok(Some((prof, folders, dialogs, unread, del_cnt))) = res {
                apply_restored_tg_session(store.clone(), prof, folders, dialogs, unread, del_cnt, cx);
            } else {
                let has_qr = store.read(cx).tg_qr_png_b64.is_some();
                let busy = store.read(cx).tg_qr_busy;
                let mode = store.read(cx).tg_auth_mode;
                if mode == 0 && !has_qr && !busy {
                    start_qr_login(store.clone(), cx);
                }
            }
        });
    })
    .detach();
}

/// Phát hoặc dừng tin nhắn thoại Telegram trực tiếp ngay trong DPChat (không mở app ngoài).
pub fn play_voice_message(store: Entity<AppStore>, peer_id: i64, msg_id: i32, cx: &mut App) {
    let voice_key = format!("tg-voice:{peer_id}:{msg_id}");
    if store.read(cx).playing_voice_url.as_deref() == Some(voice_key.as_str()) {
        crate::system::sound::stop_preview();
        store.update(cx, |s, cx| {
            s.playing_voice_url = None;
            s.playing_voice_started_at = None;
            cx.notify();
        });
        return;
    }
    let existing_path = store
        .read(cx)
        .tg_messages
        .iter()
        .find(|m| m.peer_id == peer_id && m.msg_id == msg_id)
        .map(|m| PathBuf::from(&m.media_path))
        .filter(|p| p.is_file());
    if let Some(p) = existing_path {
        crate::app::play_or_toggle_local_voice(store, voice_key, p, cx);
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tg_core()
                .download_message_media(peer_id, msg_id, false)
                .await
        })
        .await;
        match res {
            Ok(Ok(path)) => {
                let _ = cx.update(|cx| {
                    crate::app::play_or_toggle_local_voice(store.clone(), voice_key, path, cx);
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi phát thoại Telegram: {e}"), true, cx)
                    });
                });
            }
        }
    })
    .detach();
}

/// Hoàn tất ghi âm micro, nén `.ogg` Opus 48 kHz + waveform 5-bit và gửi Voice Note chuẩn Telegram.
pub fn finish_and_send_voice(store: Entity<AppStore>, cx: &mut App) {
    let (peer_opt, reply_id) = {
        let s = store.read(cx);
        (s.tg_active_peer, s.tg_reply_to.as_ref().map(|m| m.msg_id))
    };
    let Some(peer_id) = peer_opt else {
        crate::app::cancel_voice_recording(store, cx);
        return;
    };
    store.update(cx, |s, cx| {
        s.voice_rec_sending = true;
        s.tg_reply_to = None;
        s.show_toast("Đang nén & gửi tin nhắn thoại lên Telegram…", false, cx);
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let rec = tokio::task::spawn_blocking(crate::system::voice_recorder::finish_recording)
                .await
                .map_err(|e| format!("Lỗi luồng ghi âm: {e}"))??;
            let wav = rec.wav_path.clone();
            let dur_secs = (rec.duration_ms / 1000).max(1);
            let wf = rec.waveform_5bit;
            let ogg = tokio::task::spawn_blocking(move || {
                crate::system::voice_recorder::encode_ogg_opus(&wav)
            })
            .await
            .map_err(|e| format!("Lỗi nén .ogg Opus: {e}"))??;
            let sent = tg_core()
                .send_voice_ogg(peer_id, &ogg, dur_secs, wf, reply_id)
                .await;
            let _ = std::fs::remove_file(&rec.wav_path);
            let _ = std::fs::remove_file(&ogg);
            let msg = sent?;
            let msgs = tg_core().db.messages_for(peer_id, 80);
            Ok::<_, String>((msg, msgs))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.voice_rec_target = None;
                s.voice_rec_sending = false;
                match res {
                    Ok(Ok((sent, msgs))) => {
                        if s.tg_active_peer == Some(peer_id) {
                            s.tg_messages = msgs;
                        }
                        if let Some(d) = s.tg_dialogs.iter_mut().find(|x| x.peer_id == peer_id) {
                            d.last_msg_id = sent.msg_id;
                            d.last_text = "[Tin nhắn thoại]".into();
                            d.last_ts = sent.ts;
                            d.last_out = true;
                        }
                        s.show_toast("Đã gửi tin nhắn thoại lên Telegram!", false, cx);
                    }
                    Ok(Err(e)) => s.show_toast(e, true, cx),
                    Err(e) => s.show_toast(format!("Gửi tin nhắn thoại Telegram lỗi: {e}"), true, cx),
                }
                cx.notify();
            });
        });
    })
    .detach();
}

/// Đăng xuất khỏi tài khoản Telegram hiện tại.
pub fn logout(store: Entity<AppStore>, cx: &mut App) {
    TG_QR_GEN.fetch_add(1, Ordering::AcqRel);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _ = spawn_bg(async move {
            tg_core().logout().await;
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.tg_logged_in = false;
                s.tg_profile = None;
                s.tg_folders.clear();
                s.tg_dialogs.clear();
                s.tg_active_peer = None;
                s.tg_messages.clear();
                s.tg_reply_to = None;
                s.tg_unread_total = 0;
                s.tg_deleted_count = 0;
                s.tg_deleted_msgs.clear();
                s.tg_avatars.clear();
                s.tg_typing_peers.clear();
                s.tg_global_search_hits.clear();
                s.tg_global_search_busy = false;
                s.tg_loading_older = false;
                s.tg_video_loading.clear();
                s.tg_jump_msg_id = None;
                s.tg_qr_png_b64 = None;
                s.tg_auth_mode = 0;
                s.tg_phone_step = 0;
                s.tg_status_msg = "Đã đăng xuất khỏi Telegram".into();
                s.show_toast("Đã đăng xuất tài khoản Telegram", false, cx);
                cx.notify();
            });
        });
    })
    .detach();
}

// ==================== PHA 4: ĐA TÀI KHOẢN TELEGRAM CÓ MÃ PIN 6 SỐ ====================

pub fn tg_open_account_modal(store: Entity<AppStore>, cx: &mut App) {
    let list = tg_core().list_accounts();
    store.update(cx, |s, cx| {
        s.tg_accounts = list;
        s.tg_account_modal_open = true;
        s.tg_account_pin_target = None;
        cx.notify();
    });
}

pub fn tg_close_account_modal(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.tg_account_modal_open = false;
        s.tg_account_pin_target = None;
        cx.notify();
    });
}

pub fn tg_start_pin_for_account(
    store: Entity<AppStore>,
    user_id: i64,
    name: String,
    is_set_pin: bool,
    cx: &mut App,
) {
    store.update(cx, |s, cx| {
        s.tg_account_pin_target = Some((user_id, name, is_set_pin));
        cx.notify();
    });
}

/// Xác thực mã PIN 6 số để đặt/đổi PIN hoặc chuyển sang tài khoản Telegram độc lập khác.
pub fn tg_submit_account_pin(
    store: Entity<AppStore>,
    pin: String,
    old_pin: String,
    cx: &mut App,
) {
    let Some((target_uid, target_name, is_set_pin)) =
        store.read(cx).tg_account_pin_target.clone()
    else {
        return;
    };
    if is_set_pin {
        let old_opt = if old_pin.trim().is_empty() {
            None
        } else {
            Some(old_pin.as_str())
        };
        match tg_core().set_account_pin(target_uid, old_opt, &pin) {
            Ok(()) => {
                let updated = tg_core().list_accounts();
                store.update(cx, |s, cx| {
                    s.tg_accounts = updated;
                    s.tg_account_pin_target = None;
                    s.show_toast(
                        format!("Đã cập nhật mã PIN 6 số cho tài khoản Telegram {target_name}"),
                        false,
                        cx,
                    );
                    cx.notify();
                });
            }
            Err(err) => {
                store.update(cx, |s, cx| s.show_toast(err, true, cx));
            }
        }
        return;
    }

    let cur_core = tg_core();
    let new_dir = match cur_core.switch_account_with_pin(target_uid, &pin) {
        Ok(d) => d,
        Err(err) => {
            store.update(cx, |s, cx| s.show_toast(err, true, cx));
            return;
        }
    };
    let data_dir = cur_core.data_dir.clone();
    let new_core = match TelegramCore::open_in_dir(&data_dir, new_dir) {
        Ok(c) => Arc::new(c),
        Err(err) => {
            store.update(cx, |s, cx| s.show_toast(err, true, cx));
            return;
        }
    };
    let old_core = swap_tg_core(new_core.clone());
    TG_QR_GEN.fetch_add(1, Ordering::AcqRel);
    TG_RT_GEN.fetch_add(1, Ordering::AcqRel);
    spawn_bg(async move {
        old_core.disconnect_only().await;
    });

    let folders = new_core.db.list_folders();
    let dialogs = new_core.db.list_dialogs();
    let unread = new_core.db.total_unread();
    let del_cnt = new_core.db.deleted_count();
    let accs = new_core.list_accounts();
    let cached_prof = new_core.current_profile();

    store.update(cx, |s, cx| {
        s.tg_account_modal_open = false;
        s.tg_account_pin_target = None;
        s.tg_accounts = accs;
        s.tg_profile = cached_prof.clone();
        s.tg_logged_in = cached_prof.is_some();
        s.tg_folders = folders;
        s.tg_dialogs = dialogs;
        s.tg_unread_total = unread;
        s.tg_deleted_count = del_cnt;
        s.tg_active_peer = None;
        s.tg_messages.clear();
        s.tg_media_thumbs.clear();
        s.tg_avatars.clear();
        s.tg_typing_peers.clear();
        s.tg_reply_to = None;
        s.tg_edit_msg = None;
        s.tg_revealed_spoilers.clear();
        s.tg_status_msg = format!("Đang khôi phục phiên Telegram: {target_name}…");
        s.show_toast(format!("Đã chuyển sang tài khoản Telegram: {target_name}"), false, cx);
        cx.notify();
    });

    let store_res = store.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let restored = spawn_bg(restore_tg_session_bg()).await.ok().flatten();
        let _ = cx.update(|cx| {
            if let Some((prof, folders, dialogs, unread, del_cnt)) = restored {
                apply_restored_tg_session(
                    store_res.clone(),
                    prof,
                    folders,
                    dialogs,
                    unread,
                    del_cnt,
                    cx,
                );
            } else {
                store_res.update(cx, |s, cx| {
                    s.tg_logged_in = false;
                    s.tg_status_msg = "Phiên tài khoản Telegram này cần đăng nhập lại bằng QR hoặc SĐT.".into();
                    cx.notify();
                });
            }
        });
    })
    .detach();
}

/// Tạo thư mục cách ly độc lập cho tài khoản Telegram mới và mở màn hình QR đăng nhập.
pub fn tg_add_new_account(store: Entity<AppStore>, cx: &mut App) {
    let cur_core = tg_core();
    let new_dir = match cur_core.prepare_new_account_dir() {
        Ok(d) => d,
        Err(err) => {
            store.update(cx, |s, cx| s.show_toast(err, true, cx));
            return;
        }
    };
    let data_dir = cur_core.data_dir.clone();
    let new_core = match TelegramCore::open_in_dir(&data_dir, new_dir) {
        Ok(c) => Arc::new(c),
        Err(err) => {
            store.update(cx, |s, cx| s.show_toast(err, true, cx));
            return;
        }
    };
    let old_core = swap_tg_core(new_core);
    TG_QR_GEN.fetch_add(1, Ordering::AcqRel);
    TG_RT_GEN.fetch_add(1, Ordering::AcqRel);
    spawn_bg(async move {
        old_core.disconnect_only().await;
    });
    store.update(cx, |s, cx| {
        s.tg_account_modal_open = false;
        s.tg_account_pin_target = None;
        s.tg_logged_in = false;
        s.tg_profile = None;
        s.tg_folders.clear();
        s.tg_dialogs.clear();
        s.tg_messages.clear();
        s.tg_active_peer = None;
        s.tg_media_thumbs.clear();
        s.tg_avatars.clear();
        s.tg_typing_peers.clear();
        s.tg_revealed_spoilers.clear();
        s.tg_qr_busy = false;
        s.tg_qr_png_b64 = None;
        s.tg_auth_mode = 0;
        s.tg_phone_step = 0;
        s.tg_status_msg = "Quét mã QR hoặc nhập SĐT để thêm tài khoản Telegram mới độc lập.".into();
        cx.notify();
    });
    start_qr_login(store, cx);
}
