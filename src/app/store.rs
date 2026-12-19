//! `AppStore` — thực thể trạng thái trung tâm của DPChat trên GPUI.
//!
//! Lưu trữ tập trung toàn bộ trạng thái phiên, hội thoại, tin nhắn và điều hướng UI,
//! cộng với các hàm thuần thao tác dữ liệu (dedupe, trim, tìm kiếm, dựng
//! gallery lightbox, thống kê unread, quản lý toast).

use std::collections::{HashMap, HashSet};

use gpui::{Context, EventEmitter};
use serde_json::Value;

use crate::api;
use crate::app::types::*;
use crate::i18n::Lang;
use crate::system;
use crate::system::window_state::ShellSettings;

pub const MSG_WINDOW_MAX: usize = 200;
pub const MSG_WINDOW_KEEP: usize = 160;
pub const GROUP_INFO_CACHE_CAP: usize = 64;
pub const POLL_CACHE_CAP: usize = 256;
pub const NOTIFS_READ_IDS_CAP: usize = 2048;

#[derive(Clone, Debug)]
pub struct TgNotifItem {
    pub peer_id: i64,
    pub chat_title: String,
    pub sender: String,
    pub text: String,
    pub ts: i64,
    pub unread: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineMediaMenuTarget {
    ChatMessage {
        msg_id: String,
        media_url: String,
        is_video: bool,
    },
    AlbumPhoto {
        photo: line_app::LineAlbumPhoto,
    },
}

/// Dòng sự kiện hiển thị trong Trung tâm Thông báo LINE (Tab Chuông trên Rail khi đang ở LINE).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineNotifItem {
    pub id: String,
    pub chat_id: String,
    pub title: String,
    pub body: String,
    pub is_call: bool,
    pub ts: i64,
}

/// Nền tảng chat đang hiển thị trên cửa sổ chính DPChat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlatformKind {
    #[default]
    Zalo,
    Line,
    Telegram,
}

pub struct AppStore {
    pub app_lock: super::app_lock::AppLock,
    // --- Đăng nhập / Phiên ---
    pub session_gen: u64,
    pub logged_in: bool,
    pub account: String,
    pub my_uid: String,
    pub qr_image: Option<String>,
    pub qr_msg: String,
    pub qr_err: bool,
    pub qr_busy: bool,
    pub qr_name: String,
    pub qr_avatar: String,
    /// Số lần UI tự động lấy lại mã QR liên tiếp do `expired` (#79).
    /// Reset khi có tiến trình thật (scanned/confirmed) hoặc người dùng bấm thủ công.
    pub qr_auto_retries: u8,

    // --- Hội thoại & Tin nhắn ---
    pub threads: Vec<api::Thread>,
    pub active: Option<String>,
    pub messages: Vec<api::Message>,
    pub messages_rev: u64,
    pub loading_threads: bool,
    pub loading_chat: bool,
    pub chat_seq: u64,
    pub has_older: bool,
    pub has_newer: bool,
    pub load_older_busy: bool,
    pub load_older_tid: Option<String>,
    pub load_newer_busy: bool,
    pub load_newer_tid: Option<String>,

    // --- Tìm kiếm, Bộ lọc, Nhãn, Ẩn hội thoại ---
    pub search: String,
    pub search_open: bool,
    pub search_scope: usize,
    pub search_msg_filter: Option<&'static str>,
    pub recent_searches: Vec<String>,
    pub recent_searches_loaded: bool,
    pub recent_searches_version: u64,
    pub only_unread: bool,
    pub only_groups: bool,
    pub stranger_filter: bool,
    pub label_filter: Option<i64>,
    pub label_manager_open: bool,
    pub conv_labels: Vec<api::ConvLabel>,
    pub thread_menu: Option<(String, f64, f64)>,
    pub thread_mute_sub: bool,
    pub side_ctx: Option<SideCtxMenu>,
    pub add_to_group_for: Option<String>,
    pub confirm_thread_act: Option<(String, String, String)>,
    pub hide_conv_for: Option<(String, String)>,
    pub unlocked_hidden: HashSet<String>,
    pub pin_check_query: String,
    pub pin_check_gen: u64,
    pub pin_matched_tids: HashSet<String>,

    // --- Soạn tin & Đính kèm ---
    pub draft: String,
    pub pending_attachments: Vec<PendingAttachment>,
    pub composer_fmt_open: bool,
    pub composer_fmt: ComposerFmt,
    pub rich_styles_json: Option<Value>,
    /// Bản nháp soạn dở lưu riêng theo từng `thread_id` (tách biệt hoàn toàn giữa các hội thoại).
    pub thread_drafts: HashMap<String, ThreadDraft>,
    pub typing_until: u64,

    // --- Panel Thông tin & Popup Nhóm/Người ---
    pub show_info: bool,
    pub group_popup_open: bool,
    pub group_popup_settings: bool,
    pub group_popup_members: bool,
    pub group_call_invite_open: bool,
    /// Hộp thoại "Gửi danh thiếp" đang mở.
    pub send_card_open: bool,
    pub group_call_pick_open: bool,
    pub poll_detail_edit: bool,
    pub info_tab: usize,
    pub media: api::Media,
    pub group_info: api::GroupInfo,
    pub group_member_index: std::sync::Arc<api::GroupMemberIndex>,
    pub group_info_cache: HashMap<String, api::GroupInfo>,
    pub group_name_draft: String,
    pub pinned: Vec<api::PinnedItem>,
    pub pinned_hidden: bool,
    pub reminders: Vec<api::Reminder>,
    pub reminder_title: String,
    pub reminder_delay_mins: i64,
    pub todos: Vec<api::TodoItem>,
    pub todo_draft: String,
    pub todo_loading: bool,
    pub heart_bursts: Vec<(u64, String, String)>,
    pub burst_seq: u64,
    pub react_more_open: bool,
    pub alias: String,

    // --- Toast ---
    pub toast: String,
    pub toast_error: bool,
    pub toast_seq: u64,

    // --- Picker: Sticker / Emoji / GIF ---
    pub sticker_open: bool,
    pub pick_tab: usize,
    pub sticker_kw: String,
    pub sticker_hits: Vec<api::StickerHit>,
    pub sticker_packs: Vec<api::StickerPack>,
    pub sticker_store_packs: Vec<api::StickerPack>,
    pub saved_packs: Vec<api::StickerPack>,
    pub owned_packs: Vec<i64>,
    pub sticker_pack_hits: HashMap<i64, Vec<api::StickerHit>>,
    pub sticker_pack_loading: Vec<i64>,
    pub sticker_preview_pack: Option<i64>,
    pub sticker_preview_detail: Option<api::StickerPack>,
    pub sticker_cat: i64,
    pub sticker_loading: bool,
    pub sticker_recent: Vec<api::RecentSticker>,
    pub sticker_search_gen: u64,
    pub sticker_searching: bool,
    pub sticker_search_err: String,
    pub gif_items: Vec<api::GifItem>,
    pub gif_loading: bool,
    pub gif_err: String,
    pub gif_search_gen: u64,
    pub pick_big: bool,
    pub pick_store_view: bool,
    pub pick_store_tab: usize,
    pub pick_pack_view: Option<i64>,
    pub pick_pack_from_store: bool,

    // --- Tương tác tin nhắn, Modal & Đồng bộ ---
    pub react_for: Option<usize>,
    pub hovered_msg_idx: Option<usize>,
    pub hovered_msg_gen: u64,
    pub forward_for: Option<usize>,
    pub forward_media: Option<ForwardMediaTarget>,
    pub forward_search: String,
    pub reply_to: Option<api::Message>,
    pub logout_confirm: bool,
    pub logout_wipe: bool,
    /// Modal quản lý & chuyển đổi đa tài khoản kèm xác thực mã PIN riêng từng tài khoản.
    pub account_switcher_open: bool,
    pub saved_accounts: Vec<api::AccountSummary>,
    pub switch_target_uid: Option<String>,
    pub switch_pin_input: String,
    pub switch_pin_error: String,
    pub switch_busy: bool,
    pub pin_setup_uid: Option<String>,
    /// `0` = nhập PIN cũ (nếu đã có), `1` = nhập PIN mới 6 số, `2` = xác nhận PIN mới.
    pub pin_setup_step: u8,
    pub pin_setup_old: String,
    pub pin_setup_new: String,
    pub pin_setup_input: String,
    pub pin_setup_error: String,
    /// Khi bấm "+ Thêm tài khoản", giữ lại `uid` trước đó để có thể bấm "Quay lại" nếu huỷ quét QR.
    pub add_account_return_uid: Option<String>,
    pub settings_open: bool,
    /// Tab ưu tiên khi mở modal Thiết lập (`Some(4)` = tab Hệ thống khi bấm nút cài đặt có update).
    pub settings_target_tab: Option<usize>,
    /// Trạng thái kiểm tra / tải / áp dụng cập nhật tự động.
    pub update_state: crate::system::updater::UpdateState,
    pub sync_open: bool,
    pub storage_modal_open: bool,
    /// Modal quét toàn ổ cứng & nhập dữ liệu từ thư mục Zalo cũ (DPChat/DPChat & ZaloPC).
    pub legacy_import_open: bool,
    pub legacy_scanning: bool,
    pub legacy_scan_status: String,
    pub legacy_sources: Vec<api::DiscoveredLegacySource>,
    pub legacy_importing: bool,
    pub legacy_import_status: String,
    pub legacy_import_report: Option<api::ImportReport>,
    pub legacy_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    // --- Nền tảng LINE cá nhân (Pha 1 Đa nền tảng) ---
    pub active_platform: PlatformKind,
    pub line_bridge_url: String,
    pub line_bridge_online: bool,
    pub line_logged_in: bool,
    pub line_profile: Option<line_app::LineProfile>,
    pub line_status_msg: String,
    pub line_qr_session: Option<String>,
    pub line_qr_png_b64: Option<String>,
    pub line_qr_pin: String,
    pub line_qr_busy: bool,
    pub line_conversations: Vec<line_app::LineConversation>,
    pub line_active_chat: Option<String>,
    pub line_messages: Vec<line_app::LineMessage>,
    pub line_unread_total: i64,
    pub line_last_event_ts: i64,
    // Album ảnh LINE (MoaService)
    pub line_album_open: bool,
    pub line_album_loading: bool,
    pub line_album_all_mode: bool,
    pub line_albums: Vec<line_app::LineAlbum>,
    pub line_active_album: Option<line_app::LineAlbum>,
    pub line_album_photos: Vec<line_app::LineAlbumPhoto>,
    pub line_album_thumbs: std::collections::HashMap<String, std::path::PathBuf>,
    pub line_album_failed: std::collections::HashMap<String, String>,
    pub line_album_downloading: bool,
    pub line_has_e2ee_keys: bool,
    /// Bộ đệm đường dẫn tệp cục bộ cho Ảnh, Thumbnail Video, Sticker (`stk:{id}`) và Avatar (`av:{id}`) trong khung chat LINE.
    pub line_media_thumbs: std::collections::HashMap<String, std::path::PathBuf>,
    /// Trạng thái lỗi tải ảnh/thumbnail LINE (`msg_id -> thông điệp ngắn`) để thoát hẳn chữ "Đang tải ảnh…" và cho bấm thử lại.
    pub line_media_failed: std::collections::HashMap<String, String>,
    /// Danh sách `msg_id` video đang tải/giải mã `.mp4`.
    pub line_video_loading: std::collections::HashSet<String>,
    /// Danh sách `msg_id` ảnh đang được chọn để tải `.jpg` hàng loạt.
    pub line_selected_imgs: std::collections::HashSet<String>,
    // --- Pha B: Trả lời, Chuyển tiếp, Tìm kiếm, Tải lịch sử cũ ---
    pub line_reply_to: Option<line_app::LineMessage>,
    pub line_forward_msg: Option<line_app::LineMessage>,
    pub line_search_q: String,
    pub line_search_hits: Vec<line_app::LineMessage>,
    pub line_loading_older: bool,
    // --- Pha C: Kho Media, Danh bạ, Thành viên nhóm ---
    pub line_left_tab: u8,
    pub line_contacts: Vec<line_app::LineContact>,
    pub line_media_gallery_open: bool,
    pub line_media_gallery_kind: String,
    pub line_media_gallery_items: Vec<line_app::LineMessage>,
    pub line_members_open: bool,
    pub line_group_members: Vec<line_app::LineContact>,
    pub line_album_creating: bool,
    // --- Pha D: Đa tài khoản LINE có mã PIN 6 số & Cuộc gọi nhóm ---
    pub line_accounts: Vec<line_app::LineAccountSummary>,
    pub line_account_modal_open: bool,
    /// Trạng thái Trạm lưu tin 24/7 trên Intel NUC (`dpchat-vault`).
    pub nuc_vault: crate::app::nuc_vault::NucVaultUiState,
    pub line_account_pin_target: Option<(String, String, bool)>,
    pub line_call_link: Option<String>,
    // --- Nền tảng Telegram cá nhân (Thuần Rust MTProto 2.0) ---
    pub tg_api_configured: bool,
    pub tg_api_id: i32,
    pub tg_logged_in: bool,
    pub tg_profile: Option<telegram_app::TelegramProfile>,
    /// `0` = Quét QR (chuẩn Telegram PC), `1` = Số điện thoại + OTP, `2` = Mật khẩu 2FA đám mây
    pub tg_auth_mode: u8,
    /// `0` = nhập SĐT, `1` = nhập mã OTP
    pub tg_phone_step: u8,
    pub tg_2fa_hint: String,
    pub tg_qr_png_b64: Option<String>,
    pub tg_qr_busy: bool,
    pub tg_status_msg: String,
    pub tg_busy: bool,
    pub tg_folders: Vec<telegram_app::TelegramFolder>,
    pub tg_active_folder_id: i32,
    pub tg_dialogs: Vec<telegram_app::TelegramDialog>,
    pub tg_active_peer: Option<i64>,
    pub tg_messages: Vec<telegram_app::TelegramMessage>,
    pub tg_reply_to: Option<telegram_app::TelegramMessage>,
    pub tg_unread_total: i64,
    pub tg_deleted_count: i64,
    pub tg_deleted_msgs: Vec<telegram_app::TelegramMessage>,
    pub tg_trash_count: i64,
    pub tg_trashed_msgs: Vec<telegram_app::TelegramMessage>,
    pub tg_trash_sub_tab: u8,
    pub tg_contacts: Vec<telegram_app::TelegramContact>,
    pub tg_notifs: Vec<TgNotifItem>,
    pub tg_unseen_notifs: i64,
    pub tg_rail_tab: u8,
    pub tg_show_info: bool,
    pub tg_info_media_tab: u8,
    pub tg_shared_media: Vec<telegram_app::TelegramMessage>,
    pub tg_show_archived: bool,
    pub tg_search_q: String,
    pub tg_msg_menu: Option<(i64, i32, f32, f32)>,
    pub tg_conv_menu: Option<(i64, f32, f32)>,
    pub tg_header_menu: Option<(f32, f32)>,
    pub tg_members_modal: Option<(i64, String)>,
    pub tg_members: Vec<telegram_app::TelegramMember>,
    pub tg_members_loading: bool,
    pub tg_leave_confirm: Option<(i64, String, bool)>,
    pub tg_join_modal_open: bool,
    pub tg_join_busy: bool,
    pub tg_active_members: Vec<telegram_app::TelegramMember>,
    pub tg_bot_commands: Vec<telegram_app::TelegramBotCommand>,
    pub tg_cmd_menu_open: bool,
    pub tg_edit_msg: Option<telegram_app::TelegramMessage>,
    pub tg_forward_msg: Option<telegram_app::TelegramMessage>,
    pub tg_emoji_open: bool,
    pub tg_attach_menu_open: bool,
    pub tg_capture_menu_open: bool,
    pub tg_chat_search_open: bool,
    pub tg_chat_search_q: String,
    pub tg_chat_search_hits: Vec<telegram_app::TelegramMessage>,
    pub tg_chat_search_idx: usize,
    pub tg_media_thumbs: std::collections::HashMap<(i64, i32), std::path::PathBuf>,
    pub tg_avatars: std::collections::HashMap<i64, std::path::PathBuf>,
    pub tg_loading_older: bool,
    pub tg_typing_peers: std::collections::HashMap<i64, i64>,
    pub tg_global_search_hits: Vec<telegram_app::TelegramMessage>,
    pub tg_global_search_busy: bool,
    pub tg_video_loading: std::collections::HashSet<(i64, i32)>,
    pub tg_jump_msg_id: Option<i32>,
    /// Danh sách đa tài khoản Telegram (cách ly phiên + khoá PIN 6 số riêng).
    pub tg_accounts: Vec<telegram_app::TelegramAccountSummary>,
    pub tg_account_modal_open: bool,
    /// `(user_id, display_name, is_set_pin)` khi nhập PIN 6 số đặt/đổi PIN hoặc chuyển tài khoản Telegram.
    pub tg_account_pin_target: Option<(i64, String, bool)>,
    /// Các tin nhắn Telegram đã bấm mở nội dung Spoiler (`(peer_id, msg_id)`).
    pub tg_revealed_spoilers: std::collections::HashSet<(i64, i32)>,
    /// Hàng chờ ảnh / video / tệp dán hoặc chụp màn hình chuẩn bị gửi lên Telegram.
    pub tg_pending_attachments: Vec<PendingAttachment>,
    /// Hàng chờ ảnh / video / tệp dán hoặc chụp màn hình chuẩn bị gửi lên LINE.
    pub line_pending_attachments: Vec<PendingAttachment>,
    // --- Tiện ích dùng chung 3 nền tảng (Pha 4): Tin nhắn nhanh `/phím_tắt` & Hẹn giờ gửi tin ---
    pub quick_replies: Vec<crate::app::quick_replies::QuickReplyItem>,
    pub scheduled_msgs: Vec<crate::app::scheduler::ScheduledMsg>,
    /// Modal hẹn giờ đang mở cho `(platform, target_id, target_name)`.
    pub schedule_modal: Option<(String, String, String)>,
    pub schedule_modal_draft: String,
    // --- Dịch tự động dùng chung cho cả 3 nền tảng (Zalo · LINE · Telegram) ---
    pub translated_msgs: std::collections::HashMap<String, crate::app::translate::TranslatedMsg>,
    pub auto_translate_rooms: std::collections::HashSet<String>,
    // --- Chuẩn LINE PC: Đồng bộ Rail, Chat Folders, 3 lớp Menu chuột phải, Hover & Thông báo ---
    /// Tab thanh Rail khi đang chọn LINE: 0 = Tin nhắn, 1 = Danh bạ, 2 = Thông báo, 4 = Thu hồi & Thùng rác.
    pub line_rail_tab: u8,
    /// Bộ lọc thư mục chat LINE PC: 0 = Tất cả, 1 = Chưa đọc, 2 = Bạn bè, 3 = Nhóm.
    pub line_chat_filter: u8,
    pub line_notifs: Vec<LineNotifItem>,
    pub line_unseen_notifs: i64,
    pub line_recalled_msgs: Vec<line_app::LineMessage>,
    pub line_trashed_msgs: Vec<line_app::LineMessage>,
    pub line_recalled_count: i64,
    pub line_trash_count: i64,
    pub line_trash_sub_tab: u8,
    pub line_members_chat_id: String,
    /// Menu 3 chấm góc trên-phải Header khung chat LINE `(x, y)` (chuẩn LINE PC).
    pub line_header_menu: Option<(f64, f64)>,
    /// Thanh tìm kiếm tin nhắn bên trong phòng chat LINE đang mở.
    pub line_chat_search_open: bool,
    pub line_chat_search_q: String,
    pub line_chat_search_idx: usize,
    /// Sắp xếp danh sách hội thoại LINE: `0` = Mới nhất, `1` = Chưa đọc lên đầu.
    pub line_chat_sort_mode: u8,
    /// Số tin nhắn chưa đọc tại thời điểm mở phòng (dùng vẽ dải phân cách "Tin nhắn chưa đọc bên dưới").
    pub line_unread_divider_count: usize,
    /// Các popup nhỏ gọn của giao diện LINE PC (không chồng chéo nhau).
    pub line_emoji_open: bool,
    pub line_attach_menu_open: bool,
    pub line_capture_menu_open: bool,
    pub line_new_chat_open: bool,
    pub line_msg_menu: Option<(String, f64, f64)>,
    pub line_conv_menu: Option<(String, f64, f64)>,
    pub line_media_menu: Option<(LineMediaMenuTarget, f64, f64)>,
    pub line_hovered_msg_id: Option<String>,
    pub line_select_img_mode: bool,
    pub line_scroll_seq: u64,
    pub line_recent_stickers: Vec<line_app::LineStickerItem>,
    pub line_sticker_thumbs: HashMap<String, std::path::PathBuf>,
    pub line_leave_confirm: Option<(String, String)>,
    pub line_rename_group_modal: Option<(String, String)>,
    pub line_invite_modal_open: bool,
    pub line_rename_album_modal: Option<(String, String, String)>,
    pub line_delete_album_confirm: Option<(String, String, String)>,
    /// Mở modal Quản lý tương tác (`Some(0)` = Bạn bè, `Some(1)` = Nhóm).
    pub contact_manager_open: Option<usize>,
    pub sync_msg: String,
    pub sync_progress: SyncProgress,
    pub chat_menu: bool,
    pub pinned_index: usize,
    pub call_state: Option<CallUi>,
    pub group_call: Option<GroupUi>,
    pub emoji_entries: Vec<api::EmojiEntry>,
    pub lightbox: Option<LightboxState>,
    pub media_rot: HashMap<String, u32>,
    pub scroll_seq: u64,

    // --- Layout & Popover ---
    pub msg_menu: Option<(usize, f64, f64)>,
    pub menu_more: bool,
    pub viewport: (f64, f64),
    pub at_bottom: bool,
    pub unread_below: usize,
    pub chat_search_open: bool,
    pub chat_search_q: String,
    pub chat_search_hits: Vec<api::SearchHit>,
    pub chat_search_idx: usize,
    pub uploads: HashMap<String, (i64, i64)>,
    pub react_at: (f64, f64),
    pub quick_react_code: String,
    pub pending_own_reacts: Vec<(String, String, i64)>,
    pub react_detail: Option<usize>,
    pub msg_detail: Option<MsgDetailState>,
    pub flash_ts: i64,
    pub shell_settings: ShellSettings,

    // --- Hồ sơ & Điều hướng Rail/Sidebar ---
    pub me: api::MeProfile,
    pub person_card: Option<api::GroupMember>,
    pub rail_tab: usize,
    pub side_tab: usize,
    pub side_filter_open: bool,
    pub compact_layout: bool,
    pub compact_sidebar_open: bool,
    pub sidebar_drawer_gen: u64,
    pub info_drawer_gen: u64,
    /// Chế độ thu gọn Rail + Sidebar desktop (#31) kèm ngăn kéo nổi & stack bubble tin mới.
    pub desktop_sidebar_collapsed: bool,
    pub collapsed_drawer_open: bool,
    pub unread_peek_open: bool,
    pub collapsed_peek_bubbles: Vec<CollapsedPeekBubble>,
    pub peek_hover_paused: bool,
    pub peek_hovered_tid: Option<String>,
    pub peek_timer_running: bool,
    pub peek_bubble_seq: u64,
    pub droplet_eject_gen: u64,
    pub droplet_absorb_gen: u64,
    pub liquid_cue_seq: u64,
    pub pending_liquid_cues: Vec<LiquidBridgeCue>,

    // --- Danh bạ, Lời mời kết bạn, Bình chọn, Thông báo, Tin ẩn ---
    pub contacts_tab: usize,
    pub friends: Vec<api::FriendItem>,
    pub friends_loading: bool,
    pub incoming_reqs: Vec<api::FriendRequest>,
    pub sent_reqs: Vec<api::FriendRequest>,
    pub reqs_loading: bool,
    pub create_group_open: bool,
    pub invite_group_open: bool,
    pub poll_modal_open: bool,
    pub reminder_modal_open: bool,
    pub todo_modal_open: bool,
    pub poll_prefill: Option<api::PollInfo>,
    pub poll_copy_detail: String,
    pub reminder_detail: Option<ReminderDetailState>,
    pub poll_detail_modal: Option<api::PollModalState>,
    pub poll_rev: u64,
    pub poll_cache: HashMap<i64, api::PollInfo>,
    pub hidden_msgs_cache: Vec<api::HiddenMsgItem>,
    pub recalled_msgs: Vec<api::HiddenMsgItem>,
    pub recalled_total: usize,
    pub recalled_has_more: bool,
    pub recalled_loading: bool,
    pub reveal_hidden_msgs: bool,
    pub notifications: Vec<api::NotificationItem>,
    pub notifs_loading: bool,
    pub notifs_seen_ts: i64,
    pub notifs_read_ids: HashSet<String>,
    pub notifs_state_loaded: bool,
    /// Các `thread_id` đang có tin chưa đọc nhắc tên mình (`@Tên` hoặc `@All`).
    pub unread_mentions: HashSet<String>,
    pub saved_files: HashMap<String, String>,
    pub downloading_files: HashSet<String>,
    pub select_mode: bool,
    pub selected_msgs: Vec<usize>,
    pub forward_batch: Option<Vec<usize>>,
    pub msg_preview_modal: Option<MsgPreviewModalState>,

    // --- Trạng thái phát âm thanh Voice & Trình xem hồ sơ ---
    pub playing_voice_url: Option<String>,
    pub playing_voice_started_at: Option<std::time::Instant>,
    pub playing_voice_request: u64,
    pub voice_rec_target: Option<crate::system::voice_recorder::VoiceTarget>,
    pub voice_rec_sending: bool,
    pub profile_modal_open: bool,
    pub global_msg_search_hits: Vec<(String, api::Message)>,
    pub global_msg_search_limit: usize,
    pub media_cache_rev: u64,
    /// Cảnh báo khi OS Keyring không khả dụng (phiên đang chạy an toàn ở chế độ chỉ lưu RAM).
    pub keyring_warning: Option<String>,
}

impl EventEmitter<AppEvent> for AppStore {}

impl AppStore {
    #[inline]
    pub fn bump_messages_rev(&mut self) {
        self.messages_rev = self.messages_rev.wrapping_add(1);
    }

    pub fn new() -> Self {
        let dir = system::window_state::shell_data_dir();
        let settings = system::window_state::load_shell_settings(&dir);
        zalo_app::vault::set_allow_unencrypted_storage(settings.allow_unencrypted_storage);
        let quick_react_code = if !settings.quick_react_default.is_empty() {
            settings.quick_react_default.clone()
        } else {
            settings
                .quick_react_bar
                .first()
                .cloned()
                .unwrap_or_else(|| "/-heart".to_string())
        };
        // Không đọc đĩa đồng bộ các danh sách phụ (sticker, nhãn, tin nhanh, hẹn giờ) ngay trong
        // `AppStore::new()` để mở cửa sổ đầu tiên tức thì; toàn bộ sẽ được nạp song song ở nền trong `boot_session`.
        Self {
            app_lock: Default::default(),
            session_gen: api::current_session_gen(),
            logged_in: false,
            account: String::new(),
            my_uid: String::new(),
            qr_image: None,
            qr_msg: String::new(),
            qr_err: false,
            qr_busy: false,
            qr_name: String::new(),
            qr_avatar: String::new(),
            qr_auto_retries: 0,
            threads: Vec::new(),
            active: None,
            messages: Vec::new(),
            messages_rev: 0,
            loading_threads: false,
            loading_chat: false,
            chat_seq: 0,
            has_older: true,
            has_newer: false,
            load_older_busy: false,
            load_older_tid: None,
            load_newer_busy: false,
            load_newer_tid: None,
            search: String::new(),
            search_open: false,
            search_scope: 0,
            search_msg_filter: None,
            recent_searches: Vec::new(),
            recent_searches_loaded: false,
            recent_searches_version: 0,
            only_unread: false,
            only_groups: false,
            stranger_filter: false,
            label_filter: None,
            label_manager_open: false,
            conv_labels: Vec::new(),
            thread_menu: None,
            thread_mute_sub: false,
            side_ctx: None,
            add_to_group_for: None,
            confirm_thread_act: None,
            hide_conv_for: None,
            unlocked_hidden: HashSet::new(),
            pin_check_query: String::new(),
            pin_check_gen: 0,
            pin_matched_tids: HashSet::new(),
            draft: String::new(),
            pending_attachments: Vec::new(),
            composer_fmt_open: settings.composer_fmt.open,
            composer_fmt: ComposerFmt {
                bold: settings.composer_fmt.bold,
                italic: settings.composer_fmt.italic,
                underline: settings.composer_fmt.underline,
                strike: settings.composer_fmt.strike,
                font_size: settings.composer_fmt.font_size,
                color: settings.composer_fmt.color.clone(),
                ..Default::default()
            },
            rich_styles_json: None,
            thread_drafts: HashMap::new(),
            typing_until: 0,
            show_info: false,
            group_popup_open: false,
            group_popup_settings: false,
            group_popup_members: false,
            group_call_invite_open: false,
            send_card_open: false,
            group_call_pick_open: false,
            poll_detail_edit: false,
            info_tab: 0,
            media: api::Media::default(),
            group_info: api::GroupInfo::default(),
            group_member_index: std::sync::Arc::default(),
            group_info_cache: HashMap::new(),
            group_name_draft: String::new(),
            pinned: Vec::new(),
            pinned_hidden: false,
            reminders: Vec::new(),
            reminder_title: String::new(),
            reminder_delay_mins: 15,
            todos: Vec::new(),
            todo_draft: String::new(),
            todo_loading: false,
            heart_bursts: Vec::new(),
            burst_seq: 0,
            react_more_open: false,
            alias: String::new(),
            toast: String::new(),
            toast_error: false,
            toast_seq: 0,
            sticker_open: false,
            pick_tab: 0,
            sticker_kw: String::new(),
            sticker_hits: Vec::new(),
            sticker_packs: Vec::new(),
            sticker_store_packs: Vec::new(),
            saved_packs: Vec::new(),
            owned_packs: Vec::new(),
            sticker_pack_hits: HashMap::new(),
            sticker_pack_loading: Vec::new(),
            sticker_preview_pack: None,
            sticker_preview_detail: None,
            sticker_cat: 0,
            sticker_loading: false,
            sticker_recent: Vec::new(),
            sticker_search_gen: 0,
            sticker_searching: false,
            sticker_search_err: String::new(),
            gif_items: Vec::new(),
            gif_loading: false,
            gif_err: String::new(),
            gif_search_gen: 0,
            pick_big: false,
            pick_store_view: false,
            pick_store_tab: 0,
            pick_pack_view: None,
            pick_pack_from_store: false,
            react_for: None,
            hovered_msg_idx: None,
            hovered_msg_gen: 0,
            forward_for: None,
            forward_media: None,
            forward_search: String::new(),
            reply_to: None,
            logout_confirm: false,
            logout_wipe: false,
            account_switcher_open: false,
            saved_accounts: Vec::new(),
            switch_target_uid: None,
            switch_pin_input: String::new(),
            switch_pin_error: String::new(),
            switch_busy: false,
            pin_setup_uid: None,
            pin_setup_step: 1,
            pin_setup_old: String::new(),
            pin_setup_new: String::new(),
            pin_setup_input: String::new(),
            pin_setup_error: String::new(),
            add_account_return_uid: None,
            settings_open: false,
            settings_target_tab: None,
            update_state: crate::system::updater::UpdateState::default(),
            sync_open: false,
            storage_modal_open: false,
            legacy_import_open: false,
            legacy_scanning: false,
            legacy_scan_status: String::new(),
            legacy_sources: Vec::new(),
            legacy_importing: false,
            legacy_import_status: String::new(),
            legacy_import_report: None,
            legacy_cancel: None,
            active_platform: PlatformKind::Zalo,
            line_bridge_url: String::new(),
            line_bridge_online: false,
            line_logged_in: false,
            line_profile: None,
            line_status_msg: String::new(),
            line_qr_session: None,
            line_qr_png_b64: None,
            line_qr_pin: String::new(),
            line_qr_busy: false,
            line_conversations: Vec::new(),
            line_active_chat: None,
            line_messages: Vec::new(),
            line_unread_total: 0,
            line_last_event_ts: 0,
            line_album_open: false,
            line_album_loading: false,
            line_album_all_mode: false,
            line_albums: Vec::new(),
            line_active_album: None,
            line_album_photos: Vec::new(),
            line_album_thumbs: std::collections::HashMap::new(),
            line_album_failed: std::collections::HashMap::new(),
            line_album_downloading: false,
            line_has_e2ee_keys: false,
            line_media_thumbs: std::collections::HashMap::new(),
            line_media_failed: std::collections::HashMap::new(),
            line_video_loading: std::collections::HashSet::new(),
            line_selected_imgs: std::collections::HashSet::new(),
            line_reply_to: None,
            line_forward_msg: None,
            line_search_q: String::new(),
            line_search_hits: Vec::new(),
            line_loading_older: false,
            line_left_tab: 0,
            line_contacts: Vec::new(),
            line_media_gallery_open: false,
            line_media_gallery_kind: "all".to_string(),
            line_media_gallery_items: Vec::new(),
            line_members_open: false,
            line_group_members: Vec::new(),
            line_album_creating: false,
            line_accounts: Vec::new(),
            line_account_modal_open: false,
            nuc_vault: crate::app::nuc_vault::NucVaultUiState::default(),
            line_account_pin_target: None,
            line_call_link: None,
            tg_api_configured: false,
            tg_api_id: 0,
            tg_logged_in: false,
            tg_profile: None,
            tg_auth_mode: 0,
            tg_phone_step: 0,
            tg_2fa_hint: String::new(),
            tg_qr_png_b64: None,
            tg_qr_busy: false,
            tg_status_msg: String::new(),
            tg_busy: false,
            tg_folders: Vec::new(),
            tg_active_folder_id: 0,
            tg_dialogs: Vec::new(),
            tg_active_peer: None,
            tg_messages: Vec::new(),
            tg_reply_to: None,
            tg_unread_total: 0,
            tg_deleted_count: 0,
            tg_deleted_msgs: Vec::new(),
            tg_trash_count: 0,
            tg_trashed_msgs: Vec::new(),
            tg_trash_sub_tab: 0,
            tg_contacts: Vec::new(),
            tg_notifs: Vec::new(),
            tg_unseen_notifs: 0,
            tg_rail_tab: 0,
            tg_show_info: false,
            tg_info_media_tab: 0,
            tg_shared_media: Vec::new(),
            tg_show_archived: false,
            tg_search_q: String::new(),
            tg_msg_menu: None,
            tg_conv_menu: None,
            tg_header_menu: None,
            tg_members_modal: None,
            tg_members: Vec::new(),
            tg_members_loading: false,
            tg_leave_confirm: None,
            tg_join_modal_open: false,
            tg_join_busy: false,
            tg_active_members: Vec::new(),
            tg_bot_commands: Vec::new(),
            tg_cmd_menu_open: false,
            tg_edit_msg: None,
            tg_forward_msg: None,
            tg_emoji_open: false,
            tg_attach_menu_open: false,
            tg_capture_menu_open: false,
            tg_chat_search_open: false,
            tg_chat_search_q: String::new(),
            tg_chat_search_hits: Vec::new(),
            tg_chat_search_idx: 0,
            tg_media_thumbs: std::collections::HashMap::new(),
            tg_avatars: std::collections::HashMap::new(),
            tg_loading_older: false,
            tg_typing_peers: std::collections::HashMap::new(),
            tg_global_search_hits: Vec::new(),
            tg_global_search_busy: false,
            tg_video_loading: std::collections::HashSet::new(),
            tg_jump_msg_id: None,
            tg_accounts: Vec::new(),
            tg_account_modal_open: false,
            tg_account_pin_target: None,
            tg_revealed_spoilers: std::collections::HashSet::new(),
            tg_pending_attachments: Vec::new(),
            line_pending_attachments: Vec::new(),
            quick_replies: Vec::new(),
            scheduled_msgs: Vec::new(),
            schedule_modal: None,
            schedule_modal_draft: String::new(),
            translated_msgs: std::collections::HashMap::new(),
            auto_translate_rooms: std::collections::HashSet::new(),
            line_rail_tab: 0,
            line_chat_filter: 0,
            line_notifs: Vec::new(),
            line_unseen_notifs: 0,
            line_recalled_msgs: Vec::new(),
            line_trashed_msgs: Vec::new(),
            line_recalled_count: 0,
            line_trash_count: 0,
            line_trash_sub_tab: 0,
            line_members_chat_id: String::new(),
            line_header_menu: None,
            line_chat_search_open: false,
            line_chat_search_q: String::new(),
            line_chat_search_idx: 0,
            line_chat_sort_mode: 0,
            line_unread_divider_count: 0,
            line_emoji_open: false,
            line_attach_menu_open: false,
            line_capture_menu_open: false,
            line_new_chat_open: false,
            line_msg_menu: None,
            line_conv_menu: None,
            line_media_menu: None,
            line_hovered_msg_id: None,
            line_select_img_mode: false,
            line_scroll_seq: 0,
            line_recent_stickers: Vec::new(),
            line_sticker_thumbs: HashMap::new(),
            line_leave_confirm: None,
            line_rename_group_modal: None,
            line_invite_modal_open: false,
            line_rename_album_modal: None,
            line_delete_album_confirm: None,
            contact_manager_open: None,
            sync_msg: String::new(),
            sync_progress: SyncProgress::default(),
            chat_menu: false,
            pinned_index: 0,
            call_state: None,
            group_call: None,
            emoji_entries: Vec::new(),
            lightbox: None,
            media_rot: HashMap::new(),
            scroll_seq: 0,
            msg_menu: None,
            menu_more: false,
            viewport: (1180.0, 780.0),
            at_bottom: true,
            unread_below: 0,
            chat_search_open: false,
            chat_search_q: String::new(),
            chat_search_hits: Vec::new(),
            chat_search_idx: 0,
            uploads: HashMap::new(),
            react_at: (0.0, 0.0),
            quick_react_code,
            pending_own_reacts: Vec::new(),
            react_detail: None,
            msg_detail: None,
            flash_ts: 0,
            shell_settings: settings.clone(),
            me: api::MeProfile::default(),
            person_card: None,
            rail_tab: 0,
            side_tab: 0,
            side_filter_open: false,
            compact_layout: false,
            compact_sidebar_open: false,
            sidebar_drawer_gen: 0,
            info_drawer_gen: 0,
            desktop_sidebar_collapsed: settings.sidebar_collapsed,
            collapsed_drawer_open: false,
            unread_peek_open: false,
            collapsed_peek_bubbles: Vec::new(),
            peek_hover_paused: false,
            peek_hovered_tid: None,
            peek_timer_running: false,
            peek_bubble_seq: 0,
            droplet_eject_gen: 0,
            droplet_absorb_gen: 0,
            liquid_cue_seq: 0,
            pending_liquid_cues: Vec::new(),
            contacts_tab: 0,
            friends: Vec::new(),
            friends_loading: false,
            incoming_reqs: Vec::new(),
            sent_reqs: Vec::new(),
            reqs_loading: false,
            create_group_open: false,
            invite_group_open: false,
            poll_modal_open: false,
            reminder_modal_open: false,
            todo_modal_open: false,
            poll_prefill: None,
            poll_copy_detail: String::new(),
            reminder_detail: None,
            poll_detail_modal: None,
            poll_rev: 0,
            poll_cache: HashMap::new(),
            hidden_msgs_cache: Vec::new(),
            recalled_msgs: Vec::new(),
            recalled_total: 0,
            recalled_has_more: false,
            recalled_loading: false,
            reveal_hidden_msgs: false,
            notifications: Vec::new(),
            notifs_loading: false,
            notifs_seen_ts: 0,
            notifs_read_ids: HashSet::new(),
            notifs_state_loaded: false,
            unread_mentions: HashSet::new(),
            saved_files: HashMap::new(),
            downloading_files: HashSet::new(),
            select_mode: false,
            selected_msgs: Vec::new(),
            forward_batch: None,
            msg_preview_modal: None,
            playing_voice_url: None,
            playing_voice_started_at: None,
            playing_voice_request: 0,
            voice_rec_target: None,
            voice_rec_sending: false,
            profile_modal_open: false,
            global_msg_search_hits: Vec::new(),
            global_msg_search_limit: 20,
            media_cache_rev: 0,
            keyring_warning: None,
        }
    }

    /// Giải phóng các danh sách phụ nặng của 2 nền tảng đang không hiển thị (Album/Gallery/Search/Media/Thành viên)
    /// nhưng vẫn giữ nguyên danh sách hội thoại + tin nhắn hiện hành để chuyển tab vẫn tức thì.
    pub fn trim_inactive_platform_state(&mut self) {
        if self.active_platform != PlatformKind::Line {
            if !self.line_album_open {
                self.line_album_photos.clear();
                self.line_album_thumbs.clear();
                self.line_album_failed.clear();
            }
            if !self.line_media_gallery_open {
                self.line_media_gallery_items.clear();
            }
            self.line_search_hits.clear();
            self.line_group_members.clear();
            self.line_members_chat_id.clear();
        }
        if self.active_platform != PlatformKind::Telegram {
            self.tg_shared_media.clear();
            self.tg_members.clear();
            self.tg_chat_search_hits.clear();
            self.tg_global_search_hits.clear();
            if self.tg_rail_tab != 4 {
                self.tg_deleted_msgs.clear();
                self.tg_trashed_msgs.clear();
            }
        }
        if self.active_platform != PlatformKind::Zalo
            && self.lightbox.is_none()
            && !self.show_info
        {
            self.media = api::Media::default();
            self.global_msg_search_hits.clear();
        }
        if self.translated_msgs.len() > 250 {
            self.translated_msgs.clear();
        }
    }

    /// Đặt trạng thái thu gọn Rail + Sidebar desktop (`Ctrl+B` hoặc bấm giọt nước).
    pub fn set_desktop_sidebar_collapsed(&mut self, collapsed: bool) {
        self.desktop_sidebar_collapsed = collapsed;
        self.collapsed_drawer_open = false;
        self.unread_peek_open = false;
        if !collapsed {
            self.collapsed_peek_bubbles.clear();
            self.peek_hover_paused = false;
            self.peek_hovered_tid = None;
            self.pending_liquid_cues.clear();
        }
        self.sidebar_drawer_gen = self.sidebar_drawer_gen.wrapping_add(1);
    }

    fn push_liquid_cue(&mut self, kind: LiquidBridgeKind, slot_idx: usize, stack_len: usize) {
        self.liquid_cue_seq = self.liquid_cue_seq.wrapping_add(1);
        let seq = self.liquid_cue_seq;
        self.pending_liquid_cues.push(LiquidBridgeCue {
            seq,
            kind,
            slot_idx,
            stack_len: stack_len.max(1),
        });
        if self.pending_liquid_cues.len() > 8 {
            let excess = self.pending_liquid_cues.len() - 8;
            self.pending_liquid_cues.drain(0..excess);
        }
    }

    /// Đẩy hội thoại có tin mới lên đỉnh Slot 0 (đẩy các bubble cũ xuống +1)
    /// hoặc bay thẳng từ Slot `k > 0` lên Slot 0 nếu đã có mặt (tối đa 4 bubble).
    pub fn push_or_promote_peek_bubble(
        &mut self,
        thread_id: String,
        name: String,
        avatar: String,
        preview: String,
        ttl_ms: u32,
    ) -> u64 {
        const MAX_PEEK_BUBBLES: usize = 4;
        self.peek_bubble_seq = self.peek_bubble_seq.wrapping_add(1);
        let gen = self.peek_bubble_seq;
        let expires_at = std::time::Instant::now()
            + std::time::Duration::from_millis(ttl_ms.clamp(1500, 15000) as u64);

        if let Some(pos) = self
            .collapsed_peek_bubbles
            .iter()
            .position(|b| b.thread_id == thread_id)
        {
            let mut item = self.collapsed_peek_bubbles.remove(pos);
            let was_exiting = item.exiting;
            item.name = name;
            if !avatar.is_empty() {
                item.avatar = avatar;
            }
            item.preview = preview;
            item.unread_delta = item.unread_delta.saturating_add(1);
            item.slot_from = pos;
            item.slot_to = 0;
            item.anim_gen = gen;
            item.timer_gen = gen;
            item.entering = was_exiting && pos == 0;
            item.promoted = pos > 0;
            item.exiting = false;
            item.expires_at = expires_at;

            for (i, b) in self.collapsed_peek_bubbles.iter_mut().enumerate() {
                if i < pos {
                    b.slot_from = i;
                    b.slot_to = i + 1;
                    b.entering = false;
                    b.promoted = false;
                    b.anim_gen = gen;
                } else {
                    b.slot_from = i + 1;
                    b.slot_to = i + 1;
                }
            }
            self.collapsed_peek_bubbles.insert(0, item);
            self.droplet_eject_gen = self.droplet_eject_gen.wrapping_add(1);
            if was_exiting && pos == 0 {
                let len = self.collapsed_peek_bubbles.len();
                self.push_liquid_cue(LiquidBridgeKind::Split, 0, len);
            }
        } else {
            for (i, b) in self.collapsed_peek_bubbles.iter_mut().enumerate() {
                b.slot_from = i;
                b.slot_to = i + 1;
                b.entering = false;
                b.promoted = false;
                b.anim_gen = gen;
            }
            self.collapsed_peek_bubbles.insert(
                0,
                CollapsedPeekBubble {
                    thread_id,
                    name,
                    avatar,
                    preview,
                    unread_delta: 1,
                    slot_from: 0,
                    slot_to: 0,
                    anim_gen: gen,
                    timer_gen: gen,
                    entering: true,
                    promoted: false,
                    exiting: false,
                    expires_at,
                },
            );
            let mut evicted_any = false;
            if self.collapsed_peek_bubbles.len() > MAX_PEEK_BUBBLES {
                let evicted: Vec<String> = self.collapsed_peek_bubbles[MAX_PEEK_BUBBLES..]
                    .iter()
                    .map(|b| b.thread_id.clone())
                    .collect();
                self.collapsed_peek_bubbles.truncate(MAX_PEEK_BUBBLES);
                if self
                    .peek_hovered_tid
                    .as_deref()
                    .is_some_and(|h| evicted.iter().any(|e| e == h))
                {
                    self.peek_hovered_tid = None;
                    self.peek_hover_paused = false;
                }
                self.droplet_absorb_gen = self.droplet_absorb_gen.wrapping_add(1);
                evicted_any = true;
            }
            let len = self.collapsed_peek_bubbles.len();
            self.droplet_eject_gen = self.droplet_eject_gen.wrapping_add(1);
            self.push_liquid_cue(LiquidBridgeKind::Split, 0, len);
            if evicted_any {
                self.push_liquid_cue(
                    LiquidBridgeKind::Join,
                    MAX_PEEK_BUBBLES.saturating_sub(1),
                    MAX_PEEK_BUBBLES,
                );
            }
        }
        gen
    }

    /// Cập nhật trạng thái chuột đang rê lên bubble nào (tự giải phóng nếu bubble đó bị gỡ).
    pub fn set_peek_bubble_hover(&mut self, thread_id: &str, hovered: bool) {
        if hovered {
            self.peek_hovered_tid = Some(thread_id.to_string());
            self.peek_hover_paused = true;
        } else if self.peek_hovered_tid.as_deref() == Some(thread_id) {
            self.peek_hovered_tid = None;
            self.peek_hover_paused = false;
        }
    }

    /// Gỡ một bubble khỏi stack (khi người dùng mở hội thoại hoặc hết giờ thu về giọt nước).
    pub fn dismiss_peek_bubble(&mut self, thread_id: &str, absorbed: bool) -> bool {
        let Some(pos) = self
            .collapsed_peek_bubbles
            .iter()
            .position(|b| b.thread_id == thread_id)
        else {
            return false;
        };
        self.collapsed_peek_bubbles.remove(pos);
        if self.peek_hovered_tid.as_deref() == Some(thread_id)
            || self.collapsed_peek_bubbles.is_empty()
        {
            self.peek_hovered_tid = None;
            self.peek_hover_paused = false;
        }
        self.peek_bubble_seq = self.peek_bubble_seq.wrapping_add(1);
        let gen = self.peek_bubble_seq;
        for (i, b) in self.collapsed_peek_bubbles.iter_mut().enumerate() {
            let old = if i >= pos { i + 1 } else { i };
            b.slot_from = old;
            b.slot_to = i;
            b.entering = false;
            b.promoted = false;
            b.anim_gen = gen;
        }
        if absorbed {
            self.droplet_absorb_gen = self.droplet_absorb_gen.wrapping_add(1);
        }
        true
    }

    /// Gỡ bubble chỉ khi vẫn đang `exiting` đúng thế hệ `expected_gen` (chống timer cũ xoá nhầm bubble vừa nhận tin mới).
    pub fn dismiss_exiting_peek_bubble(
        &mut self,
        thread_id: &str,
        expected_gen: u64,
        absorbed: bool,
    ) -> bool {
        let still_matches = self.collapsed_peek_bubbles.iter().any(|b| {
            b.thread_id == thread_id && b.exiting && b.anim_gen == expected_gen
        });
        if !still_matches {
            return false;
        }
        self.dismiss_peek_bubble(thread_id, absorbed)
    }

    /// Đánh dấu một bubble đang chạy hiệu ứng trượt thu gọn về giọt nước (trả về `Some(anim_gen)` để khớp khi gỡ).
    pub fn mark_peek_bubble_exiting(&mut self, thread_id: &str) -> Option<u64> {
        let stack_len = self.collapsed_peek_bubbles.len().max(1);
        let mut matched_slot = None;
        let mut out_gen = None;
        if let Some(b) = self
            .collapsed_peek_bubbles
            .iter_mut()
            .find(|b| b.thread_id == thread_id && !b.exiting)
        {
            self.peek_bubble_seq = self.peek_bubble_seq.wrapping_add(1);
            let gen = self.peek_bubble_seq;
            matched_slot = Some(b.slot_to);
            b.exiting = true;
            b.entering = false;
            b.promoted = false;
            b.slot_from = b.slot_to;
            b.anim_gen = gen;
            if self.peek_hovered_tid.as_deref() == Some(thread_id) {
                self.peek_hovered_tid = None;
                self.peek_hover_paused = false;
            }
            out_gen = Some(gen);
        }
        if let Some(slot_idx) = matched_slot {
            self.push_liquid_cue(LiquidBridgeKind::Join, slot_idx, stack_len);
        }
        out_gen
    }

    /// Đánh dấu mọi bubble đã hết hạn chuyển sang trạng thái trượt thu gọn (trả về `(tid, anim_gen)`).
    pub fn mark_due_peek_bubbles_exiting(
        &mut self,
        now: std::time::Instant,
    ) -> Vec<(String, u64)> {
        if self.peek_hover_paused || self.collapsed_peek_bubbles.is_empty() {
            return Vec::new();
        }
        let due: Vec<String> = self
            .collapsed_peek_bubbles
            .iter()
            .filter(|b| !b.exiting && b.expires_at <= now)
            .map(|b| b.thread_id.clone())
            .collect();
        let mut marked = Vec::new();
        for tid in due {
            if let Some(gen) = self.mark_peek_bubble_exiting(&tid) {
                marked.push((tid, gen));
            }
        }
        marked
    }

    /// Tổng số tin chưa đọc trên các hội thoại không ẩn để hiển thị trên giọt nước thu gọn.
    pub fn total_visible_unread(&self) -> u32 {
        self.threads
            .iter()
            .filter(|t| !t.hidden && !t.muted)
            .map(|t| u32::try_from(t.unread.max(0)).unwrap_or(u32::MAX))
            .fold(0u32, |acc, n| acc.saturating_add(n))
    }

    /// Cập nhật `group_info` đồng bộ cùng chỉ mục `Arc<GroupMemberIndex>` để render 120Hz tra cứu `O(1)`.
    pub fn set_group_info(&mut self, info: api::GroupInfo) {
        self.group_member_index =
            std::sync::Arc::new(api::GroupMemberIndex::from_members(&info.members));
        self.group_info = info;
        if self.is_active_group_send_locked() {
            self.sticker_open = false;
            self.reply_to = None;
        }
    }

    /// Trả về `true` nếu hội thoại nhóm `tid` đã bật khoá gửi tin nhắn (`lockSendMsg`)
    /// và tài khoản hiện tại không phải trưởng/phó nhóm.
    pub fn is_group_send_locked(&self, tid: &str) -> bool {
        let is_group = self
            .threads
            .iter()
            .find(|t| t.id == tid)
            .map(|t| t.group)
            .unwrap_or(false);
        if !is_group {
            return false;
        }
        let same_gid = |a: &str, b: &str| {
            let na = a.trim().strip_prefix("group/").unwrap_or(a.trim());
            let nb = b.trim().strip_prefix("group/").unwrap_or(b.trim());
            !na.is_empty() && na == nb
        };
        let gi = if same_gid(&self.group_info.id, tid) {
            &self.group_info
        } else if let Some(cached) = self.group_info_cache.get(tid) {
            cached
        } else {
            return false;
        };
        if !gi.settings.lock_send_msg {
            return false;
        }
        let me_uid = if !self.me.uid.is_empty() {
            self.me.uid.as_str()
        } else {
            self.my_uid.as_str()
        };
        if !me_uid.is_empty() {
            let is_leader = !gi.creator_id.is_empty() && gi.creator_id == me_uid;
            let is_admin = is_leader
                || gi.admin_ids.iter().any(|a| a == me_uid)
                || gi.members.iter().any(|m| m.uid == me_uid && m.admin);
            if is_admin {
                return false;
            }
        }
        true
    }

    /// Trả về `true` nếu hội thoại đang mở là nhóm không cho phép tài khoản hiện tại gửi tin nhắn.
    pub fn is_active_group_send_locked(&self) -> bool {
        self.active
            .as_deref()
            .is_some_and(|tid| self.is_group_send_locked(tid))
    }

    /// Chèn `GroupInfo` vào `group_info_cache` có trần tối đa `GROUP_INFO_CACHE_CAP` (64).
    pub fn cache_group_info(&mut self, tid: String, info: api::GroupInfo) {
        if tid.is_empty() {
            return;
        }
        if !self.group_info_cache.contains_key(&tid)
            && self.group_info_cache.len() >= GROUP_INFO_CACHE_CAP
        {
            let active_id = self.active.as_deref();
            if let Some(evict_key) = self
                .group_info_cache
                .keys()
                .find(|k| Some(k.as_str()) != active_id)
                .cloned()
            {
                self.group_info_cache.remove(&evict_key);
            } else {
                self.group_info_cache.clear();
            }
        }
        self.group_info_cache.insert(tid, info);
    }

    /// Chèn `PollInfo` vào `poll_cache` có trần tối đa `POLL_CACHE_CAP` (256).
    pub fn cache_poll_info(&mut self, poll_id: i64, info: api::PollInfo) {
        if poll_id <= 0 {
            return;
        }
        if !self.poll_cache.contains_key(&poll_id) && self.poll_cache.len() >= POLL_CACHE_CAP {
            let modal_pid = self
                .poll_detail_modal
                .as_ref()
                .map(|m| m.poll.poll_id)
                .unwrap_or(0);
            if let Some(&evict_key) = self.poll_cache.keys().find(|&&k| k != modal_pid) {
                self.poll_cache.remove(&evict_key);
            } else {
                self.poll_cache.clear();
            }
        }
        self.poll_cache.insert(poll_id, info);
    }

    /// Thêm 1 mã thông báo đã đọc vào `notifs_read_ids` có trần `NOTIFS_READ_IDS_CAP` (2048).
    pub fn insert_notif_read_id(&mut self, id: String) -> bool {
        if id.is_empty() || self.notifs_read_ids.contains(&id) {
            return false;
        }
        if self.notifs_read_ids.len() >= NOTIFS_READ_IDS_CAP {
            let live_ids: HashSet<String> =
                self.notifications.iter().map(|n| n.id.clone()).collect();
            self.notifs_read_ids.retain(|k| live_ids.contains(k));
            if self.notifs_read_ids.len() >= NOTIFS_READ_IDS_CAP {
                self.notifs_read_ids.clear();
            }
        }
        self.notifs_read_ids.insert(id)
    }

    pub fn extend_notif_read_ids<I: IntoIterator<Item = String>>(&mut self, ids: I) {
        for id in ids {
            let _ = self.insert_notif_read_id(id);
        }
    }

    /// Xoá sạch mọi trạng thái & cache theo tài khoản khi đăng xuất hoặc chuyển sang tài khoản QR mới,
    /// đồng thời nâng `session_gen`, `chat_seq` và `pin_check_gen` để vô hiệu hoá toàn bộ tác vụ nền phiên cũ.
    pub fn reset_account_session_state(&mut self) {
        self.session_gen = self
            .session_gen
            .wrapping_add(1)
            .max(api::current_session_gen());
        self.chat_seq = self.chat_seq.wrapping_add(1);
        self.pin_check_gen = self.pin_check_gen.wrapping_add(1);
        self.pin_check_query.clear();
        self.pin_matched_tids.clear();

        self.threads.clear();
        self.active = None;
        self.messages.clear();
        self.loading_threads = false;
        self.loading_chat = false;
        self.has_older = true;
        self.has_newer = false;
        self.load_older_busy = false;
        self.load_older_tid = None;
        self.load_newer_busy = false;
        self.load_newer_tid = None;

        self.pinned.clear();
        self.pinned_hidden = false;
        self.pinned_index = 0;
        self.media = api::Media::default();
        self.group_info_cache.clear();
        self.set_group_info(api::GroupInfo::default());
        self.group_name_draft.clear();
        self.alias.clear();
        self.reminders.clear();
        self.reminder_title.clear();
        self.todos.clear();
        self.todo_draft.clear();
        self.todo_loading = false;
        self.show_info = false;
        self.person_card = None;

        self.draft.clear();
        self.pending_attachments.clear();
        self.composer_fmt_open = self.shell_settings.composer_fmt.open;
        self.composer_fmt = ComposerFmt {
            bold: self.shell_settings.composer_fmt.bold,
            italic: self.shell_settings.composer_fmt.italic,
            underline: self.shell_settings.composer_fmt.underline,
            strike: self.shell_settings.composer_fmt.strike,
            font_size: self.shell_settings.composer_fmt.font_size,
            color: self.shell_settings.composer_fmt.color.clone(),
            ..Default::default()
        };
        self.rich_styles_json = None;
        self.thread_drafts.clear();
        self.typing_until = 0;
        self.reply_to = None;

        self.chat_menu = false;
        self.call_state = None;
        self.group_call = None;
        self.msg_menu = None;
        self.menu_more = false;
        self.thread_menu = None;
        self.thread_mute_sub = false;
        self.side_ctx = None;
        self.side_filter_open = false;
        self.collapsed_drawer_open = false;
        self.unread_peek_open = false;
        self.collapsed_peek_bubbles.clear();
        self.peek_hover_paused = false;
        self.peek_hovered_tid = None;
        self.peek_timer_running = false;
        self.pending_liquid_cues.clear();
        self.at_bottom = true;
        self.unread_below = 0;
        self.uploads.clear();
        self.keyring_warning = None;
        self.react_for = None;
        self.react_more_open = false;
        self.react_detail = None;
        self.pending_own_reacts.clear();
        self.heart_bursts.clear();
        self.msg_detail = None;
        self.msg_preview_modal = None;
        self.reminder_detail = None;
        self.flash_ts = 0;
        self.lightbox = None;

        self.chat_search_open = false;
        self.chat_search_q.clear();
        self.chat_search_hits.clear();
        self.chat_search_idx = 0;
        self.search.clear();
        self.search_open = false;
        self.global_msg_search_hits.clear();
        self.only_unread = false;
        self.only_groups = false;
        self.stranger_filter = false;
        self.label_manager_open = false;
        self.group_popup_open = false;
        self.group_popup_settings = false;
        self.group_popup_members = false;
        self.group_call_invite_open = false;
        self.send_card_open = false;
        self.group_call_pick_open = false;
        self.add_to_group_for = None;
        self.confirm_thread_act = None;
        self.hide_conv_for = None;
        self.label_filter = None;
        self.conv_labels.clear();
        self.recent_searches.clear();
        self.recent_searches_loaded = false;
        self.recent_searches_version = self.recent_searches_version.wrapping_add(1);
        self.unlocked_hidden.clear();

        self.sticker_open = false;
        self.saved_packs.clear();
        self.owned_packs.clear();
        self.sticker_packs.clear();
        self.sticker_store_packs.clear();
        self.sticker_pack_hits.clear();
        self.sticker_pack_loading.clear();
        self.sticker_preview_pack = None;
        self.sticker_preview_detail = None;
        self.sticker_recent.clear();
        self.sticker_hits.clear();
        self.gif_items.clear();

        self.friends.clear();
        self.friends_loading = false;
        self.incoming_reqs.clear();
        self.sent_reqs.clear();
        self.reqs_loading = false;
        self.notifications.clear();
        self.notifs_loading = false;
        self.notifs_seen_ts = 0;
        self.notifs_read_ids.clear();
        self.notifs_state_loaded = false;
        self.unread_mentions.clear();
        self.hidden_msgs_cache.clear();
        self.recalled_msgs.clear();
        self.recalled_total = 0;
        self.recalled_has_more = false;
        self.recalled_loading = false;
        self.reveal_hidden_msgs = false;
        self.poll_cache.clear();
        self.poll_detail_modal = None;
        self.poll_detail_edit = false;
        self.poll_modal_open = false;
        self.reminder_modal_open = false;
        self.todo_modal_open = false;
        self.poll_prefill = None;
        self.poll_copy_detail.clear();
        self.create_group_open = false;
        self.invite_group_open = false;
        self.profile_modal_open = false;
        self.contact_manager_open = None;
        self.storage_modal_open = false;
        self.legacy_import_open = false;
        self.select_mode = false;
        self.selected_msgs.clear();
        self.forward_for = None;
        self.forward_batch = None;
        self.forward_media = None;
        self.forward_search.clear();
        self.saved_files.clear();
        self.downloading_files.clear();
        self.playing_voice_url = None;
        self.playing_voice_started_at = None;
        self.playing_voice_request = self.playing_voice_request.wrapping_add(1);
    }

    pub fn lang(&self) -> Lang {
        Lang::from_code(&self.shell_settings.lang)
    }

    pub fn active_thread(&self) -> Option<&api::Thread> {
        let tid = self.active.as_deref()?;
        self.threads.iter().find(|t| t.id == tid)
    }

    /// Kiểm tra ô soạn tin hiện tại có nội dung soạn dở (chữ không rỗng hoặc ảnh/tệp dán sẵn) không.
    pub fn has_active_composer_draft(&self) -> bool {
        !self.draft.trim().is_empty() || !self.pending_attachments.is_empty()
    }

    /// Đồng bộ trạng thái soạn tin hiện tại vào `thread_drafts` cho hội thoại đang mở.
    /// Trả về `true` nếu danh sách sidebar cần vẽ lại (hội thoại mới có nháp, vừa xoá hết nháp,
    /// hoặc vừa nhảy lên vị trí nháp mới nhất).
    pub fn sync_active_draft(&mut self, now_ms: i64) -> bool {
        let Some(tid) = self.active.clone() else {
            return false;
        };
        if !self.has_active_composer_draft() {
            return self.thread_drafts.remove(&tid).is_some();
        }
        let prev_ts = self.thread_drafts.get(&tid).map(|d| d.updated_at);
        let max_other_ts = self
            .thread_drafts
            .iter()
            .filter(|(k, d)| k.as_str() != tid.as_str() && !d.is_empty())
            .map(|(_, d)| d.updated_at)
            .max()
            .unwrap_or(0);
        let next_ts = now_ms
            .max(max_other_ts.saturating_add(1))
            .max(prev_ts.unwrap_or(0));
        let sidebar_changed = prev_ts.is_none() || prev_ts.unwrap_or(0) <= max_other_ts;
        self.thread_drafts.insert(
            tid,
            ThreadDraft {
                text: self.draft.clone(),
                pending_attachments: self.pending_attachments.clone(),
                composer_fmt: self.composer_fmt.clone(),
                rich_styles_json: self.rich_styles_json.clone(),
                reply_to: self.reply_to.clone(),
                updated_at: next_ts,
            },
        );
        sidebar_changed
    }

    /// Lưu nháp của hội thoại cũ (nếu có) và nạp nháp riêng của hội thoại mới (hoặc làm mới hoàn toàn).
    pub fn switch_composer_draft(&mut self, new_tid: &str, now_ms: i64) {
        if let Some(old_tid) = self.active.clone() {
            if old_tid == new_tid {
                return;
            }
            if self.has_active_composer_draft() {
                let updated_at = self
                    .thread_drafts
                    .get(&old_tid)
                    .map(|d| d.updated_at)
                    .filter(|&ts| ts > 0)
                    .unwrap_or(now_ms);
                self.thread_drafts.insert(
                    old_tid,
                    ThreadDraft {
                        text: self.draft.clone(),
                        pending_attachments: self.pending_attachments.clone(),
                        composer_fmt: self.composer_fmt.clone(),
                        rich_styles_json: self.rich_styles_json.clone(),
                        reply_to: self.reply_to.clone(),
                        updated_at,
                    },
                );
            } else {
                self.thread_drafts.remove(&old_tid);
            }
        }

        if let Some(saved) = self.thread_drafts.get(new_tid).filter(|d| !d.is_empty()).cloned() {
            self.draft = saved.text;
            self.pending_attachments = saved.pending_attachments;
            self.composer_fmt = saved.composer_fmt;
            self.rich_styles_json = saved.rich_styles_json;
            self.reply_to = saved.reply_to;
        } else {
            self.thread_drafts.remove(new_tid);
            self.draft.clear();
            self.pending_attachments.clear();
            self.composer_fmt.clear_content();
            self.rich_styles_json = None;
            self.reply_to = None;
        }
    }

    /// Xoá sạch nháp và đính kèm đang soạn của hội thoại hiện tại (sau khi gửi hoặc rời hội thoại).
    pub fn clear_active_draft(&mut self) {
        if let Some(tid) = self.active.as_deref() {
            self.thread_drafts.remove(tid);
        }
        self.draft.clear();
        self.pending_attachments.clear();
        self.composer_fmt.clear_content();
        self.rich_styles_json = None;
    }

    /// Lưu nền trạng thái mở thanh `Aa` và kiểu chữ mặc định (`B/I/U/S/cỡ/màu`) vào `shell-settings.json`
    /// để giữ nguyên khi khởi động lại phần mềm (không chặn luồng UI chính).
    pub fn persist_composer_fmt_prefs(&mut self) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SAVE_SEQ: AtomicU64 = AtomicU64::new(0);

        let prefs = system::window_state::ComposerFmtPrefs {
            open: self.composer_fmt_open,
            bold: self.composer_fmt.bold,
            italic: self.composer_fmt.italic,
            underline: self.composer_fmt.underline,
            strike: self.composer_fmt.strike,
            font_size: self.composer_fmt.font_size,
            color: self.composer_fmt.color.clone().filter(|c| !c.is_empty()),
        };
        if self.shell_settings.composer_fmt == prefs {
            return;
        }
        self.shell_settings.composer_fmt = prefs.clone();
        let seq = SAVE_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        crate::app::spawn_bg(async move {
            let _ = tokio::task::spawn_blocking(move || {
                if SAVE_SEQ.load(Ordering::SeqCst) != seq {
                    return;
                }
                let _ = system::window_state::update_settings(&serde_json::json!({
                    "composer_fmt": prefs
                }));
            })
            .await;
        });
    }

    pub fn unread_total(&self) -> i64 {
        self.threads
            .iter()
            .filter(|t| !t.muted && !t.hidden)
            .map(|t| t.unread.max(0))
            .sum()
    }

    pub fn has_hidden_unread(&self) -> bool {
        self.threads.iter().any(|t| t.hidden && t.unread > 0)
    }

    pub fn hidden_pin_count(&self) -> usize {
        self.threads
            .iter()
            .filter(|t| t.hidden && t.pin_protected)
            .count()
    }

    /// Nguồn chân lý duy nhất xác định 1 thông báo có đang ở trạng thái **chưa xem** hay không
    /// (dùng chung cho cả số đếm badge chuông lẫn màu nền/chữ thẻ thông báo).
    pub fn is_notif_unread(&self, n: &api::NotificationItem) -> bool {
        if self.notifs_read_ids.contains(&n.id) {
            return false;
        }
        if n.kind == "unread" {
            let still_unread = self
                .threads
                .iter()
                .find(|t| t.id == n.thread_id)
                .is_some_and(|t| t.unread > 0);
            if !still_unread {
                return false;
            }
            return self.notifs_seen_ts == 0 || n.ts > self.notifs_seen_ts;
        }
        if self.notifs_seen_ts > 0 {
            n.ts > self.notifs_seen_ts
        } else {
            n.kind == "friend_req" || n.missed || n.kind == "missed_call"
        }
    }

    pub fn unread_notifications_count(&self) -> usize {
        self.notifications
            .iter()
            .filter(|n| self.is_notif_unread(n))
            .count()
    }

    /// Đánh dấu toàn bộ thông báo hiện tại đã xem và lưu bền vững xuống SQLite theo tài khoản.
    pub fn mark_all_notifs_read(&mut self) {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let max_ts = self.notifications.iter().map(|n| n.ts).max().unwrap_or(0);
        self.notifs_seen_ts = now_ms.max(max_ts);
        let ids: Vec<String> = self
            .notifications
            .iter()
            .filter(|n| n.kind != "unread")
            .map(|n| n.id.clone())
            .collect();
        self.extend_notif_read_ids(ids);
        self.notifs_state_loaded = true;
        api::save_notif_read_state(self.notifs_seen_ts, &self.notifs_read_ids);
    }

    /// Đánh dấu 1 thông báo cụ thể đã xem (lưu bền vững xuống SQLite).
    pub fn mark_notif_read(&mut self, notif_id: &str) {
        if notif_id.is_empty() {
            return;
        }
        if self.insert_notif_read_id(notif_id.to_string()) {
            api::save_notif_read_state(self.notifs_seen_ts, &self.notifs_read_ids);
        }
    }

    /// Đồng bộ trạng thái đã xem khi người dùng mở/đọc hội thoại `tid` ở tab Tin nhắn:
    /// tự động đánh dấu đã xem mọi thông báo gắn với `tid` (tin chưa đọc, nhắc tên, cuộc gọi nhỡ…).
    pub fn mark_thread_notifs_read(&mut self, tid: &str) -> bool {
        if tid.is_empty() {
            return false;
        }
        let ids: Vec<String> = self
            .notifications
            .iter()
            .filter(|n| n.thread_id == tid && n.kind != "unread")
            .map(|n| n.id.clone())
            .collect();
        let mut changed = false;
        for id in ids {
            if self.insert_notif_read_id(id) {
                changed = true;
            }
        }
        if changed {
            api::save_notif_read_state(self.notifs_seen_ts, &self.notifs_read_ids);
        }
        changed
    }

    pub fn sync_unread_badge(&self) {
        system::SystemManager::set_unread(self.unread_total());
    }

    pub fn downloaded_packs(&self) -> Vec<api::StickerPack> {
        api::merge_packs(
            &self.saved_packs,
            &self.owned_packs,
            &self.sticker_store_packs,
        )
    }

    pub fn resolve_cloud_id(&self) -> Option<String> {
        if let Some(id) = api::send2me_id().filter(|s| !s.is_empty()) {
            return Some(id);
        }
        if let Some(t) = self.threads.iter().find(|t| t.cloud) {
            return Some(t.id.clone());
        }
        None
    }

    pub fn close_popovers(&mut self) {
        self.msg_menu = None;
        self.menu_more = false;
        self.thread_menu = None;
        self.thread_mute_sub = false;
        self.side_ctx = None;
        self.chat_menu = false;
        self.react_for = None;
        self.react_more_open = false;
        self.side_filter_open = false;
        self.line_msg_menu = None;
        self.line_conv_menu = None;
        self.line_media_menu = None;
        self.line_header_menu = None;
        self.line_emoji_open = false;
        self.line_attach_menu_open = false;
        self.line_capture_menu_open = false;
        self.line_new_chat_open = false;
        self.tg_msg_menu = None;
        self.tg_conv_menu = None;
        self.tg_header_menu = None;
        self.tg_cmd_menu_open = false;
        self.tg_emoji_open = false;
        self.tg_attach_menu_open = false;
        self.tg_capture_menu_open = false;
    }

    pub fn close_overlay_modals(&mut self) {
        self.close_popovers();
        self.tg_forward_msg = None;
        self.tg_members_modal = None;
        self.tg_leave_confirm = None;
        self.tg_join_modal_open = false;
        self.unread_peek_open = false;
        self.sticker_open = false;
        self.lightbox = None;
        self.forward_for = None;
        self.forward_batch = None;
        self.forward_media = None;
        self.react_detail = None;
        self.msg_detail = None;
        self.person_card = None;
        self.group_popup_open = false;
        self.group_popup_settings = false;
        self.group_popup_members = false;
        self.group_call_invite_open = false;
        self.send_card_open = false;
        self.group_call_pick_open = false;
        self.create_group_open = false;
        self.invite_group_open = false;
        self.poll_modal_open = false;
        self.reminder_modal_open = false;
        self.todo_modal_open = false;
        self.poll_detail_modal = None;
        self.reminder_detail = None;
        self.sticker_preview_pack = None;
        self.add_to_group_for = None;
        self.confirm_thread_act = None;
        self.hide_conv_for = None;
        self.msg_preview_modal = None;
        self.settings_open = false;
        self.sync_open = false;
        self.storage_modal_open = false;
        self.legacy_import_open = false;
        self.contact_manager_open = None;
        self.logout_confirm = false;
        self.account_switcher_open = false;
        self.switch_target_uid = None;
        self.switch_pin_input.clear();
        self.switch_pin_error.clear();
        self.pin_setup_uid = None;
        self.pin_setup_input.clear();
        self.pin_setup_error.clear();
        self.profile_modal_open = false;
        self.label_manager_open = false;
    }

    pub fn show_toast(&mut self, msg: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.toast = msg.into();
        self.toast_error = error;
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let started = self.toast_seq;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(3200))
                .await;
            let _ = this.update(cx, |store, cx| {
                if store.toast_seq == started {
                    store.toast.clear();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn emit_incoming_call_window(&mut self, cx: &mut Context<Self>) {
        if self.app_lock.locked() {
            cx.emit(AppEvent::SyncIncomingCallWindow(None));
            return;
        }
        let popup = if let Some(c) = self.call_state.as_ref().filter(|c| c.state == "incoming") {
            let quick_replies = if self.shell_settings.quick_reply_enabled {
                self.shell_settings.quick_replies.clone()
            } else {
                Vec::new()
            };
            Some(IncomingPopupState {
                call_id: c.call_id.to_string(),
                peer_uid: c.peer_uid.clone(),
                name: c.name.clone(),
                avatar: c.avatar.clone(),
                video: c.video,
                is_group: false,
                quick_replies,
            })
        } else if let Some(g) = self.group_call.as_ref().filter(|g| g.incoming()) {
            let quick_replies = if self.shell_settings.quick_reply_enabled {
                self.shell_settings.quick_replies.clone()
            } else {
                Vec::new()
            };
            Some(IncomingPopupState {
                call_id: g.call_id.clone(),
                peer_uid: g.conv_id.clone(),
                name: g.name.clone(),
                avatar: g.avatar.clone(),
                video: g.video,
                is_group: true,
                quick_replies,
            })
        } else {
            None
        };
        cx.emit(AppEvent::SyncIncomingCallWindow(popup));
    }

    pub fn emit_active_call_window(&mut self, cx: &mut Context<Self>) {
        let snap = if let Some(c) = self
            .call_state
            .as_ref()
            .filter(|c| c.state != "incoming" && c.state != "incoming-ended")
        {
            ActiveCallSnapshot::OneToOne(c.clone())
        } else if let Some(g) = self
            .group_call
            .as_ref()
            .filter(|g| !g.incoming() && g.state != "incoming-ended")
        {
            ActiveCallSnapshot::Group(g.clone())
        } else {
            ActiveCallSnapshot::None
        };
        cx.emit(AppEvent::SyncActiveCallWindow(snap));
    }

    /// Kiểm tra hội thoại có tin chưa đọc đang nhắc tên mình (`@Tên` hoặc `@All`) hay không.
    pub fn thread_has_unread_mention(&self, thread: &api::Thread) -> bool {
        if thread.unread == 0 {
            return false;
        }
        if self.unread_mentions.contains(&thread.id) {
            return true;
        }
        let my_name = if !self.me.name.trim().is_empty() {
            self.me.name.trim()
        } else {
            self.account.trim()
        };
        text_mentions_me(&thread.last, my_name, thread.group)
    }
}

/// Kiểm tra chuỗi văn bản (hoặc preview tin cuối) có chứa `@<tên mình>` hay `@All` hay không.
/// Yêu cầu trước ký tự `@` là đầu chuỗi hoặc không phải chữ/số để tránh nhận nhầm email (`a@b.com`).
pub fn text_mentions_me(text: &str, my_name: &str, is_group: bool) -> bool {
    if !text.contains('@') {
        return false;
    }
    let text_lower = text.to_lowercase();
    let name_lower = my_name.trim().to_lowercase();
    let mut targets: Vec<&str> = Vec::with_capacity(3);
    if !name_lower.is_empty() {
        targets.push(name_lower.as_str());
    }
    if is_group {
        targets.push("all");
        targets.push("mọi người");
    }
    if targets.is_empty() {
        return false;
    }
    for (at_idx, _) in text_lower.match_indices('@') {
        let prev_ok = text_lower[..at_idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        if !prev_ok {
            continue;
        }
        let after = &text_lower[at_idx + 1..];
        for target in &targets {
            if let Some(rest) = after.strip_prefix(target) {
                let next_ok = rest.chars().next().is_none_or(|c| !c.is_alphanumeric());
                if next_ok {
                    return true;
                }
            }
        }
    }
    false
}

/// Kiểm tra một tin nhắn đến có nhắc tên tài khoản hiện tại hay không
/// (ưu tiên mảng `mentions` chuẩn Zalo theo `uid` / `"-1"` `@All`, fallback theo văn bản `@Tên`).
pub fn message_mentions_me(
    m: &api::Message,
    my_uid: &str,
    my_name: &str,
    is_group: bool,
) -> bool {
    if m.mine || m.kind == "chat.undo" {
        return false;
    }
    let uid = my_uid.trim();
    if m.mentions.iter().any(|sp| {
        let su = sp.uid.trim();
        (!uid.is_empty() && su == uid) || (is_group && su == "-1")
    }) {
        return true;
    }
    text_mentions_me(&m.text, my_name, is_group)
}

// ---------------------------------------------------------------------------
// Các hàm thuần xây dựng danh sách phương tiện cho gallery lightbox
// ---------------------------------------------------------------------------

fn norm_lb_ts_ms(ts: i64) -> i64 {
    if ts <= 0 {
        0
    } else if ts < 10_000_000_000 {
        ts.saturating_mul(1000)
    } else {
        ts
    }
}

fn lb_numeric_msg_id(id: &str) -> Option<u64> {
    let s = id.trim();
    if s.is_empty() {
        return None;
    }
    s.parse::<u64>().ok()
}

pub fn lightbox_item_from_photo(p: &api::MediaPhoto) -> Option<LightboxItem> {
    let is_vid = photo_is_video(&p.kind) || is_video_media_url(&p.url) || is_video_media_url(&p.href);
    let u = if is_vid {
        if !p.href.is_empty() && is_video_media_url(&p.href) {
            &p.href
        } else if !p.url.is_empty() && is_video_media_url(&p.url) {
            &p.url
        } else if !p.href.is_empty() {
            &p.href
        } else if !p.url.is_empty() {
            &p.url
        } else {
            &p.thumb
        }
    } else if !p.href.is_empty() {
        &p.href
    } else if !p.url.is_empty() {
        &p.url
    } else {
        &p.thumb
    };
    if u.is_empty() {
        None
    } else {
        let thumb = if !p.thumb.is_empty() {
            p.thumb.clone()
        } else if !p.url.is_empty() {
            p.url.clone()
        } else {
            u.clone()
        };
        let mut it = LightboxItem::media(u.clone(), thumb, is_vid);
        it.msg_id = p.msg_id.clone();
        it.cli_id = p.cli_id.clone();
        it.ts = norm_lb_ts_ms(p.ts);
        Some(it)
    }
}

fn lightbox_item_from_message(m: &api::Message) -> Option<LightboxItem> {
    let att = m.attachment.as_ref()?;
    if !matches!(att.kind.as_str(), "image" | "gif" | "video") {
        return None;
    }
    let is_vid = att.kind == "video"
        || is_video_media_url(&att.href)
        || is_video_media_url(&att.url);
    let is_gif = att.kind == "gif";
    // Ưu tiên link gốc HD (`att.href`) trước `att.url` (vốn thường chứa thumb trong Zalo)
    // để đồng nhất 100% với `lightbox_item_from_photo` và tránh mở ảnh mờ / nhân đôi timeline.
    let full = if is_vid {
        if !att.href.is_empty() && is_video_media_url(&att.href) {
            att.href.clone()
        } else if !att.url.is_empty() && is_video_media_url(&att.url) {
            att.url.clone()
        } else if !att.href.is_empty() {
            att.href.clone()
        } else if !att.url.is_empty() {
            att.url.clone()
        } else {
            att.thumb.clone()
        }
    } else if is_gif {
        if att.href.to_ascii_lowercase().ends_with(".gif") {
            att.href.clone()
        } else if att.url.to_ascii_lowercase().ends_with(".gif") {
            att.url.clone()
        } else if !att.href.is_empty() {
            att.href.clone()
        } else if !att.url.is_empty() {
            att.url.clone()
        } else {
            att.thumb.clone()
        }
    } else if !att.href.is_empty() {
        att.href.clone()
    } else if !att.url.is_empty() {
        att.url.clone()
    } else {
        att.thumb.clone()
    };
    if full.is_empty() {
        return None;
    }
    let preview = if !att.thumb.is_empty() {
        att.thumb.clone()
    } else if !att.url.is_empty() {
        att.url.clone()
    } else {
        full.clone()
    };
    let mut it = LightboxItem::media(full, preview, is_vid);
    it.msg_id = m.id.clone();
    it.cli_id = m.cli_id.clone();
    it.ts = norm_lb_ts_ms(m.ts);
    Some(it)
}

pub fn build_lightbox_gallery(
    photos_desc: &[api::MediaPhoto],
    messages_asc: &[api::Message],
    fallback_item: &LightboxItem,
) -> (Vec<LightboxItem>, usize) {
    let mut entries: Vec<(usize, LightboxItem)> = Vec::new();
    let mut msg_id_to_idx: HashMap<String, usize> = HashMap::new();
    let mut cli_id_to_idx: HashMap<String, usize> = HashMap::new();
    let mut url_to_idx: HashMap<String, usize> = HashMap::new();

    // Lập bản đồ URL -> (msg_id, cli_id, ts) từ `messages_asc` để bổ sung siêu dữ liệu cho ảnh gallery.
    let mut url_to_msg: HashMap<String, (String, String, i64)> = HashMap::new();
    for m in messages_asc.iter() {
        let Some(att) = m.attachment.as_ref() else {
            continue;
        };
        if !matches!(att.kind.as_str(), "image" | "gif" | "video") {
            continue;
        }
        let ids = (m.id.clone(), m.cli_id.clone(), norm_lb_ts_ms(m.ts));
        for cand in [&att.href, &att.url, &att.thumb] {
            if !cand.is_empty() {
                url_to_msg.entry(cand.clone()).or_insert_with(|| ids.clone());
            }
        }
    }

    let register_keys = |idx: usize,
                         it: &LightboxItem,
                         extra_urls: &[&str],
                         msg_map: &mut HashMap<String, usize>,
                         cli_map: &mut HashMap<String, usize>,
                         url_map: &mut HashMap<String, usize>| {
        if !it.msg_id.is_empty() {
            msg_map.entry(it.msg_id.clone()).or_insert(idx);
        }
        if !it.cli_id.is_empty() {
            cli_map.entry(it.cli_id.clone()).or_insert(idx);
        }
        if !it.url.is_empty() {
            url_map.entry(it.url.clone()).or_insert(idx);
        }
        if !it.thumb.is_empty() {
            url_map.entry(it.thumb.clone()).or_insert(idx);
        }
        for u in extra_urls {
            if !u.is_empty() {
                url_map.entry((*u).to_string()).or_insert(idx);
            }
        }
    };

    let merge_existing = |dst: &mut LightboxItem, src: &LightboxItem| {
        if dst.msg_id.is_empty() && !src.msg_id.is_empty() {
            dst.msg_id = src.msg_id.clone();
        }
        if dst.cli_id.is_empty() && !src.cli_id.is_empty() {
            dst.cli_id = src.cli_id.clone();
        }
        if dst.ts == 0 && src.ts > 0 {
            dst.ts = src.ts;
        }
        if dst.thumb.is_empty() && !src.thumb.is_empty() {
            dst.thumb = src.thumb.clone();
        }
        // Nếu mục cũ đang giữ link thumb trùng `thumb` còn mục mới có URL gốc khác (HD) thì nâng cấp.
        if !src.url.is_empty()
            && !dst.thumb.is_empty()
            && dst.url == dst.thumb
            && src.url != src.thumb
        {
            dst.url = src.url.clone();
        }
    };

    // 1) Kho ảnh/video SQLite (`photos_desc`: mới -> cũ => đảo ngược thành cũ -> mới).
    for p in photos_desc.iter().rev() {
        let Some(mut it) = lightbox_item_from_photo(p) else {
            continue;
        };
        if let Some((mid, cid, ts)) = url_to_msg
            .get(&it.url)
            .or_else(|| url_to_msg.get(&it.thumb))
            .or_else(|| url_to_msg.get(&p.url))
            .or_else(|| url_to_msg.get(&p.href))
        {
            if it.msg_id.is_empty() && !mid.is_empty() {
                it.msg_id = mid.clone();
            }
            if it.cli_id.is_empty() && !cid.is_empty() {
                it.cli_id = cid.clone();
            }
            if it.ts == 0 && *ts > 0 {
                it.ts = *ts;
            }
        }
        let dup_idx = (!it.msg_id.is_empty())
            .then(|| msg_id_to_idx.get(&it.msg_id).copied())
            .flatten()
            .or_else(|| {
                (!it.cli_id.is_empty())
                    .then(|| cli_id_to_idx.get(&it.cli_id).copied())
                    .flatten()
            })
            .or_else(|| {
                [it.url.as_str(), it.thumb.as_str(), p.url.as_str(), p.href.as_str()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .find_map(|k| url_to_idx.get(k).copied())
                    .filter(|&existing_i| {
                        let ex = &entries[existing_i].1;
                        // Chỉ khử trùng theo URL khi không phải 2 tin nhắn có `msg_id` khác nhau rõ ràng.
                        it.msg_id.is_empty() || ex.msg_id.is_empty() || it.msg_id == ex.msg_id
                    })
            });
        if let Some(existing_i) = dup_idx {
            merge_existing(&mut entries[existing_i].1, &it);
            let ex_clone = entries[existing_i].1.clone();
            register_keys(
                existing_i,
                &ex_clone,
                &[p.url.as_str(), p.href.as_str(), p.thumb.as_str()],
                &mut msg_id_to_idx,
                &mut cli_id_to_idx,
                &mut url_to_idx,
            );
            continue;
        }
        let idx = entries.len();
        register_keys(
            idx,
            &it,
            &[p.url.as_str(), p.href.as_str(), p.thumb.as_str()],
            &mut msg_id_to_idx,
            &mut cli_id_to_idx,
            &mut url_to_idx,
        );
        entries.push((idx, it));
    }

    // 2) Tin nhắn ảnh/video đang hiển thị trong khung chat (`messages_asc`: cũ -> mới).
    for m in messages_asc.iter() {
        let Some(it) = lightbox_item_from_message(m) else {
            continue;
        };
        let att = m.attachment.as_ref();
        let extra = [
            att.map(|a| a.href.as_str()).unwrap_or(""),
            att.map(|a| a.url.as_str()).unwrap_or(""),
            att.map(|a| a.thumb.as_str()).unwrap_or(""),
        ];
        let dup_idx = (!it.msg_id.is_empty())
            .then(|| msg_id_to_idx.get(&it.msg_id).copied())
            .flatten()
            .or_else(|| {
                (!it.cli_id.is_empty())
                    .then(|| cli_id_to_idx.get(&it.cli_id).copied())
                    .flatten()
            })
            .or_else(|| {
                [it.url.as_str(), it.thumb.as_str(), extra[0], extra[1], extra[2]]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .find_map(|k| url_to_idx.get(k).copied())
                    .filter(|&existing_i| {
                        let ex = &entries[existing_i].1;
                        it.msg_id.is_empty() || ex.msg_id.is_empty() || it.msg_id == ex.msg_id
                    })
            });
        if let Some(existing_i) = dup_idx {
            merge_existing(&mut entries[existing_i].1, &it);
            let ex_clone = entries[existing_i].1.clone();
            register_keys(
                existing_i,
                &ex_clone,
                &extra,
                &mut msg_id_to_idx,
                &mut cli_id_to_idx,
                &mut url_to_idx,
            );
            continue;
        }
        let idx = entries.len();
        register_keys(
            idx,
            &it,
            &extra,
            &mut msg_id_to_idx,
            &mut cli_id_to_idx,
            &mut url_to_idx,
        );
        entries.push((idx, it));
    }

    // 3) Chuẩn hoá `fallback_item` (ảnh người dùng vừa bấm) và chèn nếu chưa tồn tại trong danh sách.
    let mut fb = fallback_item.clone();
    fb.ts = norm_lb_ts_ms(fb.ts);
    if fb.msg_id.is_empty() || fb.cli_id.is_empty() || fb.ts == 0 {
        if let Some((mid, cid, ts)) = url_to_msg
            .get(&fb.url)
            .or_else(|| url_to_msg.get(&fb.thumb))
        {
            if fb.msg_id.is_empty() && !mid.is_empty() {
                fb.msg_id = mid.clone();
            }
            if fb.cli_id.is_empty() && !cid.is_empty() {
                fb.cli_id = cid.clone();
            }
            if fb.ts == 0 && *ts > 0 {
                fb.ts = *ts;
            }
        }
    }

    let find_target = |list: &[(usize, LightboxItem)], target: &LightboxItem| -> Option<usize> {
        if !target.msg_id.is_empty() {
            if let Some(pos) = list.iter().position(|(_, it)| it.msg_id == target.msg_id) {
                return Some(pos);
            }
        }
        if !target.cli_id.is_empty() {
            if let Some(pos) = list.iter().position(|(_, it)| it.cli_id == target.cli_id) {
                return Some(pos);
            }
        }
        if !target.url.is_empty() {
            if let Some(pos) = list.iter().position(|(_, it)| it.url == target.url) {
                return Some(pos);
            }
        }
        if !target.thumb.is_empty() {
            if let Some(pos) = list
                .iter()
                .position(|(_, it)| it.thumb == target.thumb || it.url == target.thumb)
            {
                return Some(pos);
            }
        }
        if !target.url.is_empty() {
            if let Some(pos) = list.iter().position(|(_, it)| it.thumb == target.url) {
                return Some(pos);
            }
        }
        None
    };

    if find_target(&entries, &fb).is_none() {
        let next_ord = entries.len();
        entries.push((next_ord, fb.clone()));
    }

    // 4) Sắp xếp ổn định theo thứ tự thời gian chuẩn (cũ -> mới); ảnh cùng `ts` sắp theo `msg_id` số rồi thứ tự gốc.
    entries.sort_by(|(ord_a, a), (ord_b, b)| {
        let ta = norm_lb_ts_ms(a.ts);
        let tb = norm_lb_ts_ms(b.ts);
        match (ta > 0, tb > 0) {
            (true, true) => ta
                .cmp(&tb)
                .then_with(|| match (lb_numeric_msg_id(&a.msg_id), lb_numeric_msg_id(&b.msg_id)) {
                    (Some(ia), Some(ib)) => ia.cmp(&ib),
                    _ => std::cmp::Ordering::Equal,
                })
                .then_with(|| ord_a.cmp(ord_b)),
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            (false, false) => ord_a.cmp(ord_b),
        }
    });

    let index = find_target(&entries, &fb).unwrap_or_else(|| entries.len().saturating_sub(1));
    let items = entries.into_iter().map(|(_, it)| it).collect();
    (items, index)
}

#[cfg(test)]
mod draft_tests {
    use super::*;

    #[test]
    fn switching_threads_isolates_text_and_pending_images() {
        let mut s = AppStore::new();
        s.active = Some("g_ios".to_string());
        s.draft = "NQTAM TEST - ở group chat change IOS".to_string();
        s.pending_attachments.push(PendingAttachment {
            path: "/tmp/pasted.png".to_string(),
            name: "pasted.png".to_string(),
            preview_url: "/tmp/pasted.png".to_string(),
            is_image: true,
        });
        assert!(s.sync_active_draft(1000));
        // Tiếp tục gõ khi đã là nháp mới nhất -> không cần notify lại sidebar trên từng phím.
        s.draft.push('!');
        assert!(!s.sync_active_draft(1005));

        // Chuyển sang nhóm khác -> ô nhập phải mới hoàn toàn.
        s.switch_composer_draft("g_music", 1010);
        s.active = Some("g_music".to_string());
        assert!(s.draft.is_empty());
        assert!(s.pending_attachments.is_empty());
        assert!(s.reply_to.is_none());

        // Quay lại nhóm cũ -> khôi phục nguyên văn bản và ảnh đã dán dở.
        s.switch_composer_draft("g_ios", 1020);
        s.active = Some("g_ios".to_string());
        assert_eq!(s.draft, "NQTAM TEST - ở group chat change IOS!");
        assert_eq!(s.pending_attachments.len(), 1);
        assert_eq!(s.pending_attachments[0].name, "pasted.png");

        // Xoá nháp khi gửi -> biến mất khỏi thread_drafts.
        s.clear_active_draft();
        assert!(!s.thread_drafts.contains_key("g_ios"));
        assert!(s.draft.is_empty());
        assert!(s.pending_attachments.is_empty());
    }

    #[test]
    fn whitespace_only_draft_does_not_stick() {
        let mut s = AppStore::new();
        s.active = Some("g1".to_string());
        s.draft = "   \n\t ".to_string();
        assert!(!s.sync_active_draft(500));
        assert!(!s.thread_drafts.contains_key("g1"));
    }

    #[test]
    fn group_send_lock_blocks_regular_members_but_allows_admins() {
        let mut s = AppStore::new();
        s.my_uid = "u_member".to_string();
        s.active = Some("group/100".to_string());
        s.threads.push(api::Thread {
            id: "group/100".to_string(),
            group: true,
            ..Default::default()
        });

        let mut gi = api::GroupInfo {
            id: "100".to_string(),
            creator_id: "u_owner".to_string(),
            admin_ids: vec!["u_deputy".to_string()],
            ..Default::default()
        };
        gi.settings.lock_send_msg = false;
        s.set_group_info(gi.clone());
        assert!(!s.is_active_group_send_locked());

        // Bật lockSendMsg -> thành viên thường bị khoá gửi tin nhắn.
        gi.settings.lock_send_msg = true;
        s.set_group_info(gi.clone());
        assert!(s.is_active_group_send_locked());

        // Trưởng nhóm vẫn được gửi tin nhắn.
        s.my_uid = "u_owner".to_string();
        assert!(!s.is_active_group_send_locked());

        // Phó nhóm vẫn được gửi tin nhắn.
        s.my_uid = "u_deputy".to_string();
        assert!(!s.is_active_group_send_locked());

        // Thành viên có cờ admin=true trong members vẫn được gửi.
        s.my_uid = "u_mod".to_string();
        assert!(s.is_active_group_send_locked());
        gi.members.push(api::GroupMember {
            uid: "u_mod".to_string(),
            admin: true,
            ..Default::default()
        });
        s.set_group_info(gi);
        assert!(!s.is_active_group_send_locked());
    }

    #[test]
    fn peek_bubble_lifecycle_handles_promote_revive_hover_and_gen_guard() {
        let mut s = AppStore::new();
        s.desktop_sidebar_collapsed = true;
        s.shell_settings.sidebar_bubble_ttl_ms = 3000;

        // Đẩy 4 hội thoại khác nhau -> giữ đúng 4 bubble theo thứ tự mới nhất trước.
        for i in 1..=4 {
            assert!(
                s.push_or_promote_peek_bubble(
                    format!("t{i}"),
                    format!("User {i}"),
                    String::new(),
                    format!("msg {i}"),
                    1,
                ) > 0
            );
        }
        assert_eq!(s.collapsed_peek_bubbles.len(), 4);
        assert_eq!(s.collapsed_peek_bubbles[0].thread_id, "t4");

        // Đánh dấu t4 đang exiting -> trả về anim_gen mới; tin mới tới phải hồi sinh với entering=true.
        let gen_before = s.collapsed_peek_bubbles[0].anim_gen;
        let exiting_gen = s.mark_peek_bubble_exiting("t4").expect("mark exiting");
        assert!(exiting_gen > gen_before);
        assert!(s.collapsed_peek_bubbles[0].exiting);

        let revived_gen = s.push_or_promote_peek_bubble(
            "t4".into(),
            "User 4".into(),
            String::new(),
            "revived".into(),
            2,
        );
        assert!(revived_gen > exiting_gen);
        assert!(!s.collapsed_peek_bubbles[0].exiting);
        assert!(s.collapsed_peek_bubbles[0].entering);
        assert_eq!(s.collapsed_peek_bubbles[0].anim_gen, revived_gen);

        // Dismiss với generation cũ (từ timer cũ) phải bị từ chối.
        assert!(!s.dismiss_exiting_peek_bubble("t4", exiting_gen, true));
        assert_eq!(s.collapsed_peek_bubbles.len(), 4);

        // Hover bubble cuối (t1) và đẩy t5 -> t1 bị đẩy khỏi stack phải tự giải phóng peek_hover_paused (không kẹt timer).
        s.set_peek_bubble_hover("t1", true);
        assert!(s.peek_hover_paused);
        let _ = s.push_or_promote_peek_bubble(
            "t5".into(),
            "User 5".into(),
            String::new(),
            "msg 5".into(),
            1,
        );
        assert_eq!(s.collapsed_peek_bubbles.len(), 4);
        assert!(!s.collapsed_peek_bubbles.iter().any(|b| b.thread_id == "t1"));
        assert!(s.peek_hovered_tid.is_none());
        assert!(!s.peek_hover_paused);
        assert_eq!(s.droplet_absorb_gen, 1);

        // Dismiss đúng generation khi đang exiting -> gỡ thành công và tăng droplet_absorb_gen.
        let t5_exit_gen = s.mark_peek_bubble_exiting("t5").expect("mark t5 exiting");
        assert!(
            s.pending_liquid_cues
                .iter()
                .any(|c| c.kind == LiquidBridgeKind::Split)
        );
        assert!(
            s.pending_liquid_cues
                .iter()
                .any(|c| c.kind == LiquidBridgeKind::Join)
        );
        assert!(s.dismiss_exiting_peek_bubble("t5", t5_exit_gen, true));
        assert_eq!(s.collapsed_peek_bubbles.len(), 3);
        assert_eq!(s.droplet_absorb_gen, 2);

        // reset_account_session_state phải xoá sạch trạng thái peek và hàng đợi cầu liquid.
        s.reset_account_session_state();
        assert!(s.collapsed_peek_bubbles.is_empty());
        assert!(s.pending_liquid_cues.is_empty());
        assert!(s.peek_hovered_tid.is_none());
        assert!(!s.peek_timer_running);
        assert!(!s.unread_peek_open);
    }

    #[test]
    fn detects_unread_mentions_by_uid_all_and_text_without_email_false_positives() {
        let mut msg_uid = api::Message {
            text: "vào xem gấp".into(),
            mentions: vec![api::MentionSpan {
                uid: "1001".into(),
                pos: 0,
                len: 0,
            }],
            ..Default::default()
        };
        assert!(message_mentions_me(&msg_uid, "1001", "Nguyễn Quang Tâm", true));
        assert!(!message_mentions_me(&msg_uid, "9999", "Nguyễn Quang Tâm", true));
        msg_uid.mine = true;
        assert!(!message_mentions_me(&msg_uid, "1001", "Nguyễn Quang Tâm", true));

        let msg_all = api::Message {
            text: "@All họp lúc 9h".into(),
            mentions: vec![api::MentionSpan {
                uid: "-1".into(),
                pos: 0,
                len: 4,
            }],
            ..Default::default()
        };
        assert!(message_mentions_me(&msg_all, "1001", "Tâm", true));
        assert!(!message_mentions_me(&msg_all, "1001", "Tâm", false));

        assert!(text_mentions_me("@Nguyễn Quang Tâm trả lời nhé", "Nguyễn Quang Tâm", true));
        assert!(!text_mentions_me("mail@all.com là email", "Tâm", true));
        assert!(!text_mentions_me("test@nguyễn quang tâm", "Nguyễn Quang Tâm", true));
    }

    #[test]
    fn lightbox_gallery_dedups_thumb_vs_href_and_sorts_chronologically() {
        let photos_desc = vec![
            api::MediaPhoto {
                url: "https://cdn/thumb3.jpg".into(),
                thumb: "https://cdn/thumb3.jpg".into(),
                href: "https://cdn/hd3.jpg".into(),
                kind: "chat.photo".into(),
                ts: 1_766_040_000_000,
                msg_id: "300".into(),
                cli_id: "c3".into(),
            },
            api::MediaPhoto {
                url: "https://cdn/thumb2.jpg".into(),
                thumb: "https://cdn/thumb2.jpg".into(),
                href: "https://cdn/hd2.jpg".into(),
                kind: "chat.photo".into(),
                ts: 1_766_030_000_000,
                msg_id: "200".into(),
                cli_id: "c2".into(),
            },
            api::MediaPhoto {
                url: "https://cdn/thumb1.jpg".into(),
                thumb: "https://cdn/thumb1.jpg".into(),
                href: "https://cdn/hd1.jpg".into(),
                kind: "chat.photo".into(),
                ts: 1_766_020_000_000,
                msg_id: "100".into(),
                cli_id: "c1".into(),
            },
        ];
        // Giả lập Zalo thật: trong `Message.attachment`, `url` chứa `thumb` còn `href` chứa bản HD.
        let mk_msg = |id: &str, cli: &str, ts: i64, thumb: &str, hd: &str| api::Message {
            id: id.into(),
            cli_id: cli.into(),
            ts,
            attachment: Some(api::Attachment {
                kind: "image".into(),
                url: thumb.into(),
                thumb: thumb.into(),
                href: hd.into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let messages_asc = vec![
            mk_msg("100", "c1", 1_766_020_000_000, "https://cdn/thumb1.jpg", "https://cdn/hd1.jpg"),
            mk_msg("200", "c2", 1_766_030_000_000, "https://cdn/thumb2.jpg", "https://cdn/hd2.jpg"),
            mk_msg("300", "c3", 1_766_040_000_000, "https://cdn/thumb3.jpg", "https://cdn/hd3.jpg"),
        ];

        // Bấm ảnh đầu tiên (cũ nhất) -> phải đứng đúng vị trí 0, không bị nhân đôi thành 6 ảnh.
        let mut click_first = LightboxItem::media("https://cdn/hd1.jpg".into(), "https://cdn/thumb1.jpg".into(), false);
        click_first.msg_id = "100".into();
        click_first.ts = 1_766_020_000_000;
        let (items, idx_first) = build_lightbox_gallery(&photos_desc, &messages_asc, &click_first);
        assert_eq!(items.len(), 3);
        assert_eq!(idx_first, 0);
        assert_eq!(items[0].url, "https://cdn/hd1.jpg");
        assert_eq!(items[1].url, "https://cdn/hd2.jpg");
        assert_eq!(items[2].url, "https://cdn/hd3.jpg");

        // Bấm ảnh mới nhất -> phải đứng đúng cuối timeline (index = 2), không rơi vào giữa.
        let mut click_latest = LightboxItem::media("https://cdn/hd3.jpg".into(), "https://cdn/thumb3.jpg".into(), false);
        click_latest.msg_id = "300".into();
        let (items2, idx_latest) = build_lightbox_gallery(&photos_desc, &messages_asc, &click_latest);
        assert_eq!(items2.len(), 3);
        assert_eq!(idx_latest, 2);

        // Chùm 2 ảnh cùng `ts` phải giữ đúng thứ tự `msg_id` tăng dần.
        let same_ts_msgs = vec![
            mk_msg("502", "c502", 1_766_050_000_000, "https://cdn/t502.jpg", "https://cdn/h502.jpg"),
            mk_msg("501", "c501", 1_766_050_000_000, "https://cdn/t501.jpg", "https://cdn/h501.jpg"),
        ];
        let mut click_501 = LightboxItem::media("https://cdn/h501.jpg".into(), "https://cdn/t501.jpg".into(), false);
        click_501.msg_id = "501".into();
        let (album_items, idx_501) = build_lightbox_gallery(&[], &same_ts_msgs, &click_501);
        assert_eq!(album_items.len(), 2);
        assert_eq!(idx_501, 0);
        assert_eq!(album_items[0].msg_id, "501");
        assert_eq!(album_items[1].msg_id, "502");
    }
}
