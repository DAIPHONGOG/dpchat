//! Root GPUI Shell và điều phối toàn bộ giao diện Zalux (3-pane + Login + Overlays + Cửa sổ cuộc gọi).

pub mod active_call_window;
pub mod bubbles;
pub mod call;
pub mod call_window;
pub mod chat;
pub mod common;
pub mod composer;
pub mod contacts;
pub mod features;
pub mod icons;
pub mod info;
pub mod lightbox;
pub mod login;
pub mod media;
pub mod menu;
pub mod modals;
pub mod picker;
pub mod profile;
pub mod rail;
pub mod reaction;
pub mod rich;
pub mod rows;
pub mod send_card_modal;
pub mod settings;
pub mod sidebar;
pub mod sidebar_edge;
pub mod contact_manager;
pub mod storage_modal;
pub mod theme;

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Animation, AnimationExt as _, BoxShadow, MouseButton, StatefulInteractiveElement as _,
    StyledImage as _, div, ease_out_quint, point, px, size,
    App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, Styled, Subscription, Window,
};

use crate::app::{chat_actions, AppEvent, AppStore};
use crate::system;

/// Ngưỡng thu gọn cột danh sách (sidebar) sang ngăn kéo nổi overlay phủ lên màn hoạt động.
const COMPACT_SIDEBAR_BP: f64 = 900.0;
/// Ngưỡng chuyển bảng Thông tin hội thoại (Info) sang ngăn kéo nổi phủ mép phải khung chat.
const OVERLAY_INFO_BP: f64 = 1160.0;

/// Cửa sổ chính của Zalux trên GPUI: chuyển đổi mượt giữa màn Đăng nhập QR và
/// Shell 3-pane, đồng thời gắn toàn bộ overlay tầng gốc.
pub struct RootShell {
    store: Entity<AppStore>,
    focus_handle: FocusHandle,
    sidebar: Entity<sidebar::SidebarView>,
    chat: Entity<chat::ChatPaneView>,
    composer: Entity<composer::ComposerView>,
    picker: Entity<picker::PickerView>,
    info: Entity<info::InfoPanelView>,
    contacts: Entity<contacts::ContactsPaneView>,
    create_group_modal: Entity<contacts::CreateGroupModalView>,
    invite_members_modal: Entity<contacts::InviteMembersModalView>,
    group_call_pick_modal: Entity<call::GroupCallPickModalView>,
    group_call_invite_modal: Entity<call::GroupCallInviteModalView>,
    send_card_modal: Entity<send_card_modal::SendCardModalView>,
    call_pill: Entity<call::CallPillView>,
    profile_modal: Entity<profile::ProfileModalView>,
    settings_modal: Entity<settings::SettingsModalView>,
    storage_modal: Entity<storage_modal::StorageModalView>,
    contact_manager: Entity<contact_manager::ContactManagerModalView>,
    lightbox: Entity<lightbox::LightboxView>,
    modals: Entity<modals::GlobalModalsView>,
    pending_geom: Option<(f64, f64, bool)>,
    geom_save_seq: u64,
    last_title_unread: i64,
    last_window_title: String,
    last_viewport: (f64, f64),
    last_compact_layout: bool,
    last_show_info: bool,
    last_compact_sidebar_open: bool,
    local_sidebar_anim_gen: u64,
    local_info_anim_gen: u64,
    prev_person_open: bool,
    prev_group_open: bool,
    last_theme: String,
    last_primary: String,
    nav_hovered: bool,
    droplet_hovered: bool,
    peek_popover_hovered: bool,
    droplet_anim_mode: u8,
    droplet_anim_gen: u64,
    last_droplet_absorb_gen: u64,
    was_droplet_sprouted: bool,
    unread_peek_closing: bool,
    unread_peek_anim_gen: u64,
    floating_drawer_closing: bool,
    floating_drawer_anim_gen: u64,
    droplet_dragging: bool,
    droplet_drag_start_y: f32,
    droplet_drag_start_ratio: f32,
    droplet_drag_moved: bool,
    droplet_target_y_ratio: f32,
    droplet_y_ratio: f32,
    droplet_vel_y: f32,
    droplet_slime_skew: f32,
    droplet_slime_skew_vel: f32,
    slime_spring_running: bool,
    last_stage_h: f32,
    dock_slide_progress: f32,
    dock_slide_target: f32,
    dock_slide_seq: u64,
    hover_edge_seq: u64,
    _subs: Vec<Subscription>,
}

impl RootShell {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();

        let sidebar = cx.new(|cx| sidebar::SidebarView::new(store.clone(), window, cx));
        let chat = cx.new(|cx| chat::ChatPaneView::new(store.clone(), window, cx));
        let composer = cx.new(|cx| composer::ComposerView::new(store.clone(), window, cx));
        let picker = cx.new(|cx| picker::PickerView::new(store.clone(), window, cx));
        let info = cx.new(|cx| info::InfoPanelView::new(store.clone(), window, cx));
        let contacts = cx.new(|cx| contacts::ContactsPaneView::new(store.clone(), window, cx));
        let create_group_modal =
            cx.new(|cx| contacts::CreateGroupModalView::new(store.clone(), window, cx));
        let invite_members_modal =
            cx.new(|cx| contacts::InviteMembersModalView::new(store.clone(), window, cx));
        let group_call_pick_modal =
            cx.new(|cx| call::GroupCallPickModalView::new(store.clone(), window, cx));
        let group_call_invite_modal =
            cx.new(|cx| call::GroupCallInviteModalView::new(store.clone(), window, cx));
        let send_card_modal =
            cx.new(|cx| send_card_modal::SendCardModalView::new(store.clone(), window, cx));
        let call_pill = cx.new(|cx| call::CallPillView::new(store.clone(), cx));
        let profile_modal = cx.new(|cx| profile::ProfileModalView::new(store.clone(), window, cx));
        let settings_modal =
            cx.new(|cx| settings::SettingsModalView::new(store.clone(), window, cx));
        let storage_modal =
            cx.new(|cx| storage_modal::StorageModalView::new(store.clone(), window, cx));
        let contact_manager =
            cx.new(|cx| contact_manager::ContactManagerModalView::new(store.clone(), window, cx));
        let lightbox = cx.new(|cx| lightbox::LightboxView::new(store.clone(), cx));
        let modals = cx.new(|cx| modals::GlobalModalsView::new(store.clone(), window, cx));

        let mut subs = Vec::new();
        subs.push(cx.observe_window_activation(window, |_this, window, _cx| {
            system::SystemManager::set_window_focused(window.is_window_active());
        }));
        subs.push(cx.observe_in(&store, window, |this, _, window, cx| {
            let unread = this.store.read(cx).unread_total();
            if unread != this.last_title_unread {
                this.last_title_unread = unread;
                system::SystemManager::set_unread(unread);
            }
            window.refresh();
            cx.notify();
        }));

        subs.push(cx.subscribe_in(
            &store,
            window,
            |_this, _store, ev: &AppEvent, window, cx| match ev {
                AppEvent::LoggedInChanged(logged_in) => {
                    if *logged_in {
                        let (w, h, max) = system::saved_chat_window_size();
                        window.resize(size(px(w as f32), px(h as f32)));
                        if max && !window.is_maximized() {
                            window.zoom_window();
                        }
                    } else {
                        if window.is_maximized() {
                            window.zoom_window();
                        }
                        window.resize(size(px(400.0), px(640.0)));
                    }
                    cx.notify();
                }
                AppEvent::StateChanged
                | AppEvent::ScrollChatBottom
                | AppEvent::ScrollChatToIndex(_)
                | AppEvent::ScrollSidebarTop
                | AppEvent::MediaCacheUpdated(_)
                | AppEvent::ComposerInsertText(_)
                | AppEvent::ComposerSetDraft(_) => {
                    cx.notify();
                }
                AppEvent::FocusMainWindow
                | AppEvent::QuitApp
                | AppEvent::SyncIncomingCallWindow(_)
                | AppEvent::SyncActiveCallWindow(_)
                | AppEvent::FocusComposer => {}
            },
        ));

        subs.push(cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            system::SystemManager::set_window_focused(active);
            if active && this.store.read(cx).logged_in {
                chat_actions::mark_active_read_now(this.store.clone(), cx);
            }
        }));

        subs.push(cx.observe_window_bounds(window, |this, window, cx| {
            let vp = window.viewport_size();
            let w = f32::from(vp.width) as f64;
            let h = f32::from(vp.height) as f64;
            if this.store.read(cx).logged_in && w >= 700.0 && h >= 480.0 {
                let max = window.is_maximized();
                this.pending_geom = Some((w, h, max));
                this.geom_save_seq = this.geom_save_seq.wrapping_add(1);
                let seq = this.geom_save_seq;
                cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(400))
                        .await;
                    let to_save = weak
                        .update(cx, |this, _cx| {
                            if this.geom_save_seq == seq {
                                this.pending_geom.take()
                            } else {
                                None
                            }
                        })
                        .ok()
                        .flatten();
                    if let Some((sw, sh, smax)) = to_save {
                        let _ = crate::app::spawn_bg(async move {
                            system::SystemManager::save_window_geometry(sw, sh, smax);
                        })
                        .await;
                    }
                })
                .detach();
            }
        }));

        subs.push(cx.observe_window_appearance(window, |this, window, cx| {
            let changed = theme::sync_window_appearance(window.appearance());
            let cur_theme = this.store.read(cx).shell_settings.theme.clone();
            if changed && cur_theme.eq_ignore_ascii_case("system") {
                theme::sync_gpui_component_theme(&cur_theme, Some(window), cx);
                cx.notify();
            }
        }));

        let (initial_theme, initial_primary, initial_drop_y, initial_collapsed) = {
            let s = store.read(cx);
            (
                s.shell_settings.theme.clone(),
                s.shell_settings.primary_color.clone(),
                s.shell_settings.sidebar_droplet_y_ratio.clamp(0.12, 0.88),
                s.desktop_sidebar_collapsed,
            )
        };
        let initial_dock_p = if initial_collapsed { 0.0 } else { 1.0 };
        theme::set_primary_color(&initial_primary);
        theme::sync_window_appearance(window.appearance());
        theme::sync_gpui_component_theme(&initial_theme, Some(window), cx);

        Self {
            store,
            focus_handle,
            sidebar,
            chat,
            composer,
            picker,
            info,
            contacts,
            create_group_modal,
            invite_members_modal,
            group_call_pick_modal,
            group_call_invite_modal,
            send_card_modal,
            call_pill,
            profile_modal,
            settings_modal,
            storage_modal,
            contact_manager,
            lightbox,
            modals,
            pending_geom: None,
            geom_save_seq: 0,
            last_title_unread: -1,
            last_window_title: String::new(),
            last_viewport: (0.0, 0.0),
            last_compact_layout: false,
            last_show_info: false,
            last_compact_sidebar_open: false,
            local_sidebar_anim_gen: 0,
            local_info_anim_gen: 0,
            prev_person_open: false,
            prev_group_open: false,
            last_theme: initial_theme,
            last_primary: initial_primary,
            nav_hovered: false,
            droplet_hovered: false,
            peek_popover_hovered: false,
            droplet_anim_mode: 0,
            droplet_anim_gen: 0,
            last_droplet_absorb_gen: 0,
            was_droplet_sprouted: false,
            unread_peek_closing: false,
            unread_peek_anim_gen: 0,
            floating_drawer_closing: false,
            floating_drawer_anim_gen: 0,
            droplet_dragging: false,
            droplet_drag_start_y: 0.0,
            droplet_drag_start_ratio: initial_drop_y,
            droplet_drag_moved: false,
            droplet_target_y_ratio: initial_drop_y,
            droplet_y_ratio: initial_drop_y,
            droplet_vel_y: 0.0,
            droplet_slime_skew: 0.0,
            droplet_slime_skew_vel: 0.0,
            slime_spring_running: false,
            last_stage_h: 640.0,
            dock_slide_progress: initial_dock_p,
            dock_slide_target: initial_dock_p,
            dock_slide_seq: 0,
            hover_edge_seq: 0,
            _subs: subs,
        }
    }

    /// Khởi chạy vòng vật lý lò xo slime 120Hz (bám Y mềm + rung thạch khi thả tay, tự ngủ về 0% CPU khi dừng).
    fn start_slime_spring(&mut self, cx: &mut Context<Self>) {
        if self.slime_spring_running {
            return;
        }
        self.slime_spring_running = true;
        cx.spawn(async move |weak, cx| {
            let mut last = std::time::Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
                let now = std::time::Instant::now();
                let dt = now.duration_since(last).as_secs_f32().clamp(0.004, 0.032);
                last = now;
                let keep_going = weak
                    .update(cx, |this, cx| {
                        let settled = sidebar_edge::step_slime_spring(
                            dt,
                            this.droplet_dragging,
                            this.last_stage_h,
                            this.droplet_target_y_ratio,
                            &mut this.droplet_y_ratio,
                            &mut this.droplet_vel_y,
                            &mut this.droplet_slime_skew,
                            &mut this.droplet_slime_skew_vel,
                        );
                        cx.notify();
                        if settled {
                            this.slime_spring_running = false;
                            false
                        } else {
                            true
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// Trượt mượt thanh Rail + Sidebar cố định (`0.0 <-> 1.0`, 260ms 120Hz `ease_drawer`),
    /// hỗ trợ đảo chiều ngay giữa chừng khi người dùng bấm nhanh hoặc nhấn `Ctrl+B`.
    fn start_dock_slide(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        let target = if collapsed { 0.0f32 } else { 1.0f32 };
        self.dock_slide_target = target;
        let from = self.dock_slide_progress;
        if (from - target).abs() < 0.002 {
            self.dock_slide_progress = target;
            return;
        }
        self.dock_slide_seq = self.dock_slide_seq.wrapping_add(1);
        let seq = self.dock_slide_seq;
        let total_secs = 0.26f32 * (from - target).abs().clamp(0.35, 1.0);
        cx.spawn(async move |weak, cx| {
            let start = std::time::Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
                let t = (start.elapsed().as_secs_f32() / total_secs).clamp(0.0, 1.0);
                let eased = sidebar_edge::ease_drawer(t);
                let val = from + (target - from) * eased;
                let keep_going = weak
                    .update(cx, |this, cx| {
                        if this.dock_slide_seq != seq {
                            return false;
                        }
                        this.dock_slide_progress = if t >= 1.0 { target } else { val };
                        cx.notify();
                        t < 1.0
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// Mở (hoặc hủy đang đóng) popup xem nhanh tin chưa đọc bên cạnh giọt nước.
    fn open_unread_peek(&mut self, cx: &mut Context<Self>) {
        let already_open = self.store.read(cx).unread_peek_open;
        if !already_open || self.unread_peek_closing {
            self.unread_peek_closing = false;
            self.unread_peek_anim_gen = self.unread_peek_anim_gen.wrapping_add(1);
            self.store.update(cx, |s, cx| {
                s.unread_peek_open = true;
                cx.notify();
            });
            cx.notify();
        }
    }

    /// Đóng mượt popup xem nhanh tin chưa đọc (fade + trượt nhẹ 170ms rồi mới gỡ khỏi cây).
    fn begin_close_unread_peek(&mut self, cx: &mut Context<Self>) {
        if !self.store.read(cx).unread_peek_open || self.unread_peek_closing {
            return;
        }
        self.unread_peek_closing = true;
        self.unread_peek_anim_gen = self.unread_peek_anim_gen.wrapping_add(1);
        let gen = self.unread_peek_anim_gen;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(175))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.unread_peek_closing && this.unread_peek_anim_gen == gen {
                    this.unread_peek_closing = false;
                    this.store.update(cx, |s, cx| {
                        if s.unread_peek_open {
                            s.unread_peek_open = false;
                            cx.notify();
                        }
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Mở (hoặc hủy đang đóng) ngăn kéo Rail + Sidebar nổi khi đang thu gọn.
    fn open_floating_drawer(&mut self, cx: &mut Context<Self>) {
        let (collapsed, already_open) = {
            let s = self.store.read(cx);
            (s.desktop_sidebar_collapsed, s.collapsed_drawer_open)
        };
        if !collapsed {
            return;
        }
        if !already_open || self.floating_drawer_closing {
            self.floating_drawer_closing = false;
            self.floating_drawer_anim_gen = self.floating_drawer_anim_gen.wrapping_add(1);
            self.unread_peek_closing = false;
            self.store.update(cx, |s, cx| {
                s.collapsed_drawer_open = true;
                s.unread_peek_open = false;
                s.sidebar_drawer_gen = s.sidebar_drawer_gen.wrapping_add(1);
                cx.notify();
            });
            cx.notify();
        }
    }

    /// Đóng mượt ngăn kéo Rail + Sidebar nổi (trượt ngược 180ms rồi mới unmount).
    fn begin_close_floating_drawer(&mut self, cx: &mut Context<Self>) {
        if !self.store.read(cx).collapsed_drawer_open || self.floating_drawer_closing {
            return;
        }
        self.floating_drawer_closing = true;
        self.floating_drawer_anim_gen = self.floating_drawer_anim_gen.wrapping_add(1);
        let gen = self.floating_drawer_anim_gen;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(185))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.floating_drawer_closing && this.floating_drawer_anim_gen == gen {
                    this.floating_drawer_closing = false;
                    this.store.update(cx, |s, cx| {
                        if s.collapsed_drawer_open {
                            s.collapsed_drawer_open = false;
                            cx.notify();
                        }
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let ctrl_or_cmd = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        let shift = event.keystroke.modifiers.shift;

        if key == "escape" {
            crate::system::sound::stop_preview();
            let had_modal_or_popover = self.store.update(cx, |s, cx| {
                if s.playing_voice_url.is_some() {
                    s.playing_voice_url = None;
                    s.playing_voice_started_at = None;
                    cx.notify();
                }
                let any = s.lightbox.is_some()
                    || s.msg_menu.is_some()
                    || s.thread_menu.is_some()
                    || s.side_ctx.is_some()
                    || s.side_filter_open
                    || s.react_for.is_some()
                    || s.chat_menu
                    || s.sticker_open
                    || s.settings_open
                    || s.sync_open
                    || s.storage_modal_open
                    || s.contact_manager_open.is_some()
                    || s.label_manager_open
                    || s.profile_modal_open
                    || s.person_card.is_some()
                    || s.group_popup_open
                    || s.forward_for.is_some()
                    || s.forward_batch.is_some()
                    || s.forward_media.is_some()
                    || s.poll_modal_open
                    || s.reminder_modal_open
                    || s.todo_modal_open
                    || s.poll_detail_modal.is_some()
                    || s.hide_conv_for.is_some()
                    || s.confirm_thread_act.is_some()
                    || s.add_to_group_for.is_some()
                    || s.reminder_detail.is_some()
                    || s.sticker_preview_pack.is_some()
                    || s.msg_preview_modal.is_some()
                    || s.logout_confirm
                    || s.react_detail.is_some()
                    || s.msg_detail.is_some()
                    || s.create_group_open
                    || s.invite_group_open
                    || s.group_call_pick_open
                    || s.group_call_invite_open
                    || s.send_card_open;
                if any {
                    s.close_overlay_modals();
                    cx.notify();
                    return true;
                }
                if s.select_mode {
                    s.select_mode = false;
                    s.selected_msgs.clear();
                    cx.notify();
                    return true;
                }
                if s.chat_search_open {
                    s.chat_search_open = false;
                    s.chat_search_q.clear();
                    s.chat_search_hits.clear();
                    cx.notify();
                    return true;
                }
                if s.search_open {
                    s.search_open = false;
                    s.search.clear();
                    s.pin_check_query.clear();
                    s.pin_matched_tids.clear();
                    s.pin_check_gen = s.pin_check_gen.wrapping_add(1);
                    s.search_msg_filter = None;
                    s.global_msg_search_hits.clear();
                    cx.notify();
                    return true;
                }
                if s.show_info {
                    s.show_info = false;
                    cx.notify();
                    return true;
                }
                if s.compact_sidebar_open {
                    s.compact_sidebar_open = false;
                    cx.notify();
                    return true;
                }
                if s.collapsed_drawer_open || s.unread_peek_open {
                    s.collapsed_drawer_open = false;
                    s.unread_peek_open = false;
                    cx.notify();
                    return true;
                }
                false
            });
            if had_modal_or_popover {
                cx.stop_propagation();
            }
            return;
        }

        if ctrl_or_cmd && !shift && key.eq_ignore_ascii_case("q") {
            self.store.update(cx, |_, cx| {
                cx.emit(AppEvent::QuitApp);
            });
            cx.stop_propagation();
            return;
        }

        if ctrl_or_cmd && !shift && key.eq_ignore_ascii_case("b") {
            let can_toggle = {
                let s = self.store.read(cx);
                s.logged_in && !s.compact_layout
            };
            if can_toggle {
                let next_collapsed = self.store.update(cx, |s, cx| {
                    let next = !s.desktop_sidebar_collapsed;
                    s.set_desktop_sidebar_collapsed(next);
                    cx.notify();
                    next
                });
                let updated = system::SystemManager::update_shell_settings(
                    serde_json::json!({ "sidebar_collapsed": next_collapsed }),
                );
                self.store.update(cx, |s, _| {
                    s.shell_settings = updated;
                });
                cx.stop_propagation();
            }
            return;
        }

        if ctrl_or_cmd && key.eq_ignore_ascii_case("f") {
            let (logged_in, has_active, rail_tab) = {
                let s = self.store.read(cx);
                (s.logged_in, s.active.is_some(), s.rail_tab)
            };
            if logged_in {
                if has_active && rail_tab == 0 {
                    self.store.update(cx, |s, cx| {
                        s.chat_search_open = !s.chat_search_open;
                        if !s.chat_search_open {
                            s.chat_search_q.clear();
                            s.chat_search_hits.clear();
                        }
                        cx.notify();
                    });
                } else {
                    self.store.update(cx, |s, cx| {
                        s.rail_tab = 0;
                        s.search_open = true;
                        if s.compact_layout {
                            s.compact_sidebar_open = true;
                            s.show_info = false;
                            s.sidebar_drawer_gen = s.sidebar_drawer_gen.wrapping_add(1);
                        }
                        cx.notify();
                    });
                }
                cx.stop_propagation();
            }
            return;
        }

        if ctrl_or_cmd && key.eq_ignore_ascii_case("k") {
            if self.store.read(cx).logged_in {
                self.store.update(cx, |s, cx| {
                    s.rail_tab = 0;
                    s.search_open = true;
                    if s.compact_layout {
                        s.compact_sidebar_open = true;
                        s.show_info = false;
                        s.sidebar_drawer_gen = s.sidebar_drawer_gen.wrapping_add(1);
                    }
                    cx.notify();
                });
                cx.stop_propagation();
            }
            return;
        }

        if (ctrl_or_cmd && key == ",") || (ctrl_or_cmd && shift && key.eq_ignore_ascii_case("p")) {
            if self.store.read(cx).logged_in {
                self.store.update(cx, |s, cx| {
                    s.settings_open = !s.settings_open;
                    if s.settings_open {
                        s.sticker_open = false;
                    }
                    cx.notify();
                });
                cx.stop_propagation();
            }
            let _ = window;
        }
    }
}

impl Focusable for RootShell {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Thanh tiêu đề + vùng kéo đổi kích thước dự phòng (Client-Side Decorations)
/// chỉ hiển thị khi compositor Wayland (ví dụ GNOME/Mutter trên Ubuntu 26) từ chối
/// Server-Side Decorations (`Decorations::Client`). Không bao giờ hiện trên Windows/macOS/KDE/X11.
fn render_csd_titlebar(title: &str, pal: theme::Palette, window: &Window) -> gpui::AnyElement {
    let is_max = window.is_maximized();
    let logo_el = if let Some(logo) = crate::app::media_cache::zalux_logo() {
        gpui::img(gpui::ImageSource::Render(logo))
            .size(px(16.0))
            .rounded(px(4.0))
            .object_fit(gpui::ObjectFit::Cover)
            .into_any_element()
    } else {
        div()
            .size(px(14.0))
            .rounded(px(4.0))
            .bg(pal.accent)
            .into_any_element()
    };

    let ctrl_btn = |id: &'static str,
                    glyph: &'static str,
                    danger: bool,
                    on_click: Box<dyn Fn(&mut Window, &mut App) + 'static>| {
        div()
            .id(id)
            .w(px(36.0))
            .h(px(28.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(pal.text2)
            .cursor_pointer()
            .hover(move |s| {
                if danger {
                    s.bg(pal.danger).text_color(theme::hex(0xffffff))
                } else {
                    s.bg(pal.surface3).text_color(pal.text)
                }
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_click(window, cx);
            })
            .child(glyph)
    };

    div()
        .id("zalux-csd-titlebar")
        .w_full()
        .h(px(34.0))
        .flex_shrink_0()
        .px(px(10.0))
        .bg(pal.bg2)
        .border_b_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .on_mouse_down(MouseButton::Left, |ev, window, _| {
            if ev.click_count == 2 {
                window.zoom_window();
            } else {
                window.start_window_move();
            }
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .min_w_0()
                .child(logo_el)
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .truncate()
                        .child(title.to_string()),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .flex_shrink_0()
                .child(ctrl_btn(
                    "csd-win-min",
                    "−",
                    false,
                    Box::new(|window, _| window.minimize_window()),
                ))
                .child(ctrl_btn(
                    "csd-win-max",
                    if is_max { "❐" } else { "□" },
                    false,
                    Box::new(|window, _| window.zoom_window()),
                ))
                .child(ctrl_btn(
                    "csd-win-close",
                    "×",
                    true,
                    Box::new(|window, _| window.remove_window()),
                )),
        )
        .into_any_element()
}

fn append_csd_resize_handles(mut root: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
    use gpui::{CursorStyle, ResizeEdge};
    let edge = px(5.0);
    let corner = px(10.0);
    root = root
        .child(
            div()
                .id("csd-resize-t")
                .absolute()
                .top_0()
                .left(corner)
                .right(corner)
                .h(edge)
                .cursor(CursorStyle::ResizeUpDown)
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(ResizeEdge::Top);
                }),
        )
        .child(
            div()
                .id("csd-resize-b")
                .absolute()
                .bottom_0()
                .left(corner)
                .right(corner)
                .h(edge)
                .cursor(CursorStyle::ResizeUpDown)
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(ResizeEdge::Bottom);
                }),
        )
        .child(
            div()
                .id("csd-resize-l")
                .absolute()
                .left_0()
                .top(corner)
                .bottom(corner)
                .w(edge)
                .cursor(CursorStyle::ResizeLeftRight)
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(ResizeEdge::Left);
                }),
        )
        .child(
            div()
                .id("csd-resize-r")
                .absolute()
                .right_0()
                .top(corner)
                .bottom(corner)
                .w(edge)
                .cursor(CursorStyle::ResizeLeftRight)
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(ResizeEdge::Right);
                }),
        )
        .child(
            div()
                .id("csd-resize-tl")
                .absolute()
                .top_0()
                .left_0()
                .size(corner)
                .cursor(CursorStyle::ResizeUpLeftDownRight)
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(ResizeEdge::TopLeft);
                }),
        )
        .child(
            div()
                .id("csd-resize-tr")
                .absolute()
                .top_0()
                .right_0()
                .size(corner)
                .cursor(CursorStyle::ResizeUpRightDownLeft)
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(ResizeEdge::TopRight);
                }),
        )
        .child(
            div()
                .id("csd-resize-bl")
                .absolute()
                .bottom_0()
                .left_0()
                .size(corner)
                .cursor(CursorStyle::ResizeUpRightDownLeft)
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(ResizeEdge::BottomLeft);
                }),
        )
        .child(
            div()
                .id("csd-resize-br")
                .absolute()
                .bottom_0()
                .right_0()
                .size(corner)
                .cursor(CursorStyle::ResizeUpLeftDownRight)
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(ResizeEdge::BottomRight);
                }),
        );
    root
}

impl Render for RootShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Giải phóng ngay GPU Texture Atlas của các ảnh đã bị đuổi khỏi LRU hoặc sau khi đóng Lightbox.
        let _ = crate::app::media_cache::flush_dropped_images_in_window(window, cx);

        // Đồng bộ viewport + tiêu đề unread + theme gpui-component.
        let vp = window.viewport_size();
        let vw = f32::from(vp.width) as f64;
        let vh = f32::from(vp.height) as f64;
        if (vw - self.last_viewport.0).abs() > 1.0 || (vh - self.last_viewport.1).abs() > 1.0 {
            self.last_viewport = (vw, vh);
            self.store.update(cx, |s, _| {
                s.viewport = (vw, vh);
            });
        }

        let is_compact = vw > 100.0 && vw < COMPACT_SIDEBAR_BP;
        let info_overlay = vw > 100.0 && vw < OVERLAY_INFO_BP;
        if is_compact != self.last_compact_layout {
            self.last_compact_layout = is_compact;
            self.store.update(cx, |s, _| {
                s.compact_layout = is_compact;
                if !is_compact {
                    s.compact_sidebar_open = false;
                }
            });
        }

        let (logged_in, me_name, theme_name, primary_color, rail_tab, has_active, show_info,
            compact_sidebar_open, desktop_sidebar_collapsed, collapsed_drawer_open,
            unread_peek_open, sidebar_drawer_gen, info_drawer_gen, droplet_absorb_gen,
            total_visible_unread, peek_bubbles, sidebar_reveal_mode, drop_w, drop_h, drop_full,
            drop_color_mode, cfg_drop_y_ratio, bubble_ttl_ms, bubble_timer_bar, sticker_open, toast, toast_error,
            person_card, group_popup_open, create_group_open, invite_group_open,
            group_call_pick_open, group_call_invite_open, profile_modal_open,
            settings_open, sync_open, storage_modal_open, contact_manager_open, lightbox_open,
            send_card_open, lang) = {
            let s = self.store.read(cx);
            (
                s.logged_in,
                s.me.name.trim().to_string(),
                s.shell_settings.theme.clone(),
                s.shell_settings.primary_color.clone(),
                s.rail_tab,
                s.active.is_some(),
                s.show_info,
                s.compact_sidebar_open,
                s.desktop_sidebar_collapsed,
                s.collapsed_drawer_open,
                s.unread_peek_open,
                s.sidebar_drawer_gen,
                s.info_drawer_gen,
                s.droplet_absorb_gen,
                s.total_visible_unread(),
                s.collapsed_peek_bubbles.clone(),
                s.shell_settings.sidebar_reveal_mode.clone(),
                s.shell_settings.sidebar_droplet_width,
                s.shell_settings.sidebar_droplet_height,
                s.shell_settings.sidebar_droplet_fullness,
                s.shell_settings.sidebar_droplet_color.clone(),
                s.shell_settings.sidebar_droplet_y_ratio,
                s.shell_settings.sidebar_bubble_ttl_ms,
                s.shell_settings.sidebar_bubble_timer_bar,
                s.sticker_open,
                s.toast.clone(),
                s.toast_error,
                s.person_card.clone(),
                s.group_popup_open,
                s.create_group_open,
                s.invite_group_open,
                s.group_call_pick_open,
                s.group_call_invite_open,
                s.profile_modal_open,
                s.settings_open,
                s.sync_open,
                s.storage_modal_open,
                s.contact_manager_open.is_some(),
                s.lightbox.is_some(),
                s.send_card_open,
                s.lang(),
            )
        };

        if !self.droplet_dragging
            && !self.slime_spring_running
            && (self.droplet_y_ratio - cfg_drop_y_ratio).abs() > 0.001
        {
            let clamped = cfg_drop_y_ratio.clamp(0.12, 0.88);
            self.droplet_y_ratio = clamped;
            self.droplet_target_y_ratio = clamped;
        }

        if theme_name != self.last_theme || primary_color != self.last_primary {
            self.last_theme = theme_name.clone();
            self.last_primary = primary_color.clone();
            theme::set_primary_color(&primary_color);
            theme::sync_gpui_component_theme(&theme_name, Some(window), cx);
        }

        let title = if logged_in && !me_name.is_empty() {
            format!("Zalux - {me_name}")
        } else {
            "Zalux".to_string()
        };
        if title != self.last_window_title {
            self.last_window_title = title.clone();
            window.set_window_title(&title);
        }

        let pal = theme::palette(&theme_name);
        let emoji_fallbacks = theme::emoji_font_fallbacks();
        let needs_csd = matches!(window.window_decorations(), gpui::Decorations::Client { .. });

        if !logged_in {
            let mut login_root = div()
                .id("zalux-root-login")
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(Self::on_key_down))
                .relative()
                .flex()
                .flex_col()
                .size_full()
                .font_family(theme::current_ui_font_family())
                .bg(pal.bg)
                .text_color(pal.text)
                .when(needs_csd, |d| d.child(render_csd_titlebar(&title, pal, window)))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(login::render_login(&self.store, window, cx)),
                )
                .when(!toast.is_empty(), |d| {
                    d.child(common::toast_banner(&toast, toast_error, pal))
                });
            if needs_csd && !window.is_maximized() {
                login_root = append_csd_resize_handles(login_root);
            }
            login_root.text_style().font_fallbacks = Some(emoji_fallbacks);
            return login_root.into_any_element();
        }

        let with_info = show_info && rail_tab != 1 && has_active;
        let show_sidebar_overlay = is_compact && compact_sidebar_open;
        let show_info_overlay = with_info && info_overlay;

        if show_sidebar_overlay && !self.last_compact_sidebar_open {
            self.local_sidebar_anim_gen = self.local_sidebar_anim_gen.wrapping_add(1);
        }
        self.last_compact_sidebar_open = show_sidebar_overlay;

        if show_info_overlay && !self.last_show_info {
            self.local_info_anim_gen = self.local_info_anim_gen.wrapping_add(1);
            if compact_sidebar_open {
                self.store.update(cx, |s, _| {
                    s.compact_sidebar_open = false;
                });
            }
        }
        self.last_show_info = show_info_overlay;

        let sidebar_anim_key = sidebar_drawer_gen.wrapping_add(self.local_sidebar_anim_gen);
        let info_anim_key = info_drawer_gen.wrapping_add(self.local_info_anim_gen);
        let composer_el = self.composer.clone().into_any_element();
        let picker_el = if sticker_open {
            Some(self.picker.clone().into_any_element())
        } else {
            None
        };
        let chat_el = self
            .chat
            .update(cx, |v, cx| v.render_pane(composer_el, picker_el, window, cx));

        let call_bar = call::render_call_bar(&self.store, window, cx);

        let has_call_bar = call_bar.is_some();
        let stage_h_f32 = (vh as f32 - if needs_csd { 34.0 } else { 0.0 } - if has_call_bar { 44.0 } else { 0.0 }).max(320.0);
        self.last_stage_h = stage_h_f32;
        if !is_compact && (desktop_sidebar_collapsed != (self.dock_slide_target < 0.5)) {
            self.start_dock_slide(desktop_sidebar_collapsed, cx);
        }
        let mut root = div()
            .id("zalux-root-shell")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                if !this.droplet_dragging {
                    return;
                }
                let y = f32::from(ev.position.y);
                let dy = y - this.droplet_drag_start_y;
                if dy.abs() >= 5.0 {
                    this.droplet_drag_moved = true;
                }
                this.droplet_target_y_ratio =
                    (this.droplet_drag_start_ratio + dy / this.last_stage_h).clamp(0.12, 0.88);
                this.start_slime_spring(cx);
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                if !this.droplet_dragging {
                    return;
                }
                this.droplet_dragging = false;
                if this.droplet_drag_moved {
                    let ratio = this.droplet_target_y_ratio.clamp(0.12, 0.88);
                    let updated = system::SystemManager::update_shell_settings(
                        serde_json::json!({ "sidebar_droplet_y_ratio": ratio }),
                    );
                    this.store.update(cx, |s, _| {
                        s.shell_settings = updated;
                    });
                    // Giữ lò xo chạy tiếp ~300ms để tạo độ rung thạch (jelly wobble) mềm rồi tự ngủ
                    this.start_slime_spring(cx);
                } else {
                    this.droplet_slime_skew = 0.0;
                    this.droplet_slime_skew_vel = 0.0;
                    let (was_collapsed, was_drawer) = {
                        let s = this.store.read(cx);
                        (s.desktop_sidebar_collapsed, s.collapsed_drawer_open)
                    };
                    if !was_collapsed {
                        this.nav_hovered = false;
                        this.droplet_hovered = false;
                        this.store.update(cx, |s, cx| {
                            s.set_desktop_sidebar_collapsed(true);
                            cx.notify();
                        });
                        let updated = system::SystemManager::update_shell_settings(
                            serde_json::json!({ "sidebar_collapsed": true }),
                        );
                        this.store.update(cx, |s, _| s.shell_settings = updated);
                    } else if was_drawer {
                        this.nav_hovered = false;
                        this.droplet_hovered = false;
                        this.begin_close_floating_drawer(cx);
                    } else {
                        this.store.update(cx, |s, cx| {
                            s.set_desktop_sidebar_collapsed(false);
                            cx.notify();
                        });
                        let updated = system::SystemManager::update_shell_settings(
                            serde_json::json!({ "sidebar_collapsed": false }),
                        );
                        this.store.update(cx, |s, _| s.shell_settings = updated);
                    }
                }
                cx.notify();
            }))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .font_family(theme::current_ui_font_family())
            .bg(pal.bg)
            .text_color(pal.text);
        root.text_style().font_fallbacks = Some(emoji_fallbacks);

        if needs_csd {
            root = root.child(render_csd_titlebar(&title, pal, window));
        }

        if let Some(bar) = call_bar {
            root = root.child(bar);
        }

        // Bố cục chính responsive + thu gọn Sidebar desktop (#31):
        // - Màn rộng (>= 900px) & không thu gọn: Rail | Sidebar | Contacts / Chat [+ Info] + giọt nước `<` khi hover sidebar
        // - Màn rộng & đang thu gọn: ẩn cả Rail + Sidebar; giọt nước bám mép trái `x = 0` (kéo dọc slime, đổi màu khi có unread,
        //   Quick Unread Peek + Stack Bubble tin mới + ngăn kéo nổi khi rê mép / mở)
        // - Màn hẹp (< 900px): giữ nguyên bố cục responsive compact.
        let desktop_collapsed = !is_compact && desktop_sidebar_collapsed;
        let show_desktop_floating_nav = desktop_collapsed && collapsed_drawer_open;
        let nav_visually_open = !desktop_collapsed || show_desktop_floating_nav;

        let mut body = div()
            .relative()
            .flex()
            .flex_row()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .overflow_hidden();

        let dock_p = if is_compact {
            0.0
        } else {
            self.dock_slide_progress.clamp(0.0, 1.0)
        };
        let dock_sliding = !is_compact && dock_p > 0.002 && dock_p < 0.998;
        if is_compact {
            body = body.child(rail::render_rail(&self.store, window, cx));
        } else if dock_p > 0.002 {
            let nav_w = sidebar_edge::NAV_PANEL_WIDTH_PX * dock_p;
            let shift_x = -sidebar_edge::NAV_PANEL_WIDTH_PX * (1.0 - dock_p);
            let nav_docked = div()
                .id("desktop-nav-docked")
                .w(px(nav_w))
                .h_full()
                .flex_shrink_0()
                .overflow_hidden()
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.hover_edge_seq = this.hover_edge_seq.wrapping_add(1);
                        if !this.nav_hovered {
                            this.nav_hovered = true;
                            cx.notify();
                        }
                    } else {
                        this.hover_edge_seq = this.hover_edge_seq.wrapping_add(1);
                        let seq = this.hover_edge_seq;
                        cx.spawn(async move |weak, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(160))
                                .await;
                            let _ = weak.update(cx, |this, cx| {
                                if this.hover_edge_seq == seq && !this.droplet_hovered && !this.droplet_dragging {
                                    this.nav_hovered = false;
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                    }
                }))
                .child(
                    div()
                        .w(px(sidebar_edge::NAV_PANEL_WIDTH_PX))
                        .h_full()
                        .ml(px(shift_x))
                        .flex()
                        .flex_row()
                        .child(rail::render_rail(&self.store, window, cx))
                        .child(self.sidebar.clone()),
                );
            body = body.child(nav_docked);
        }

        let mut main_stage = div()
            .relative()
            .flex()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .overflow_hidden();

        if rail_tab == 1 {
            main_stage = main_stage.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .overflow_hidden()
                    .child(self.contacts.clone()),
            );
        } else {
            main_stage = main_stage.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .overflow_hidden()
                    .child(chat_el),
            );
            if with_info && !info_overlay {
                main_stage = main_stage.child(info::render_info_panel(&self.info));
            }
        }

        let scrim_col = theme::hexa(0x000000, if pal.is_dark { 0.44 } else { 0.22 });

        // Ngăn kéo danh sách nổi overlay nằm TRONG `main_stage` (bên phải Rail + `overflow_hidden`)
        // nên trượt mượt ra từ dưới thanh nút nóng bên trái, không bao giờ đè lên Rail.
        if show_sidebar_overlay {
            let st_dismiss = self.store.clone();
            let scrim = div()
                .id("compact-sidebar-scrim")
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .right_0()
                .bg(scrim_col)
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    st_dismiss.update(cx, |s, cx| {
                        s.compact_sidebar_open = false;
                        cx.notify();
                    });
                })
                .with_animation(
                    ("compact-sidebar-scrim-in", sidebar_anim_key),
                    Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                    |el, delta| el.opacity(delta),
                );

            let drawer = div()
                .id("compact-sidebar-drawer")
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .h_full()
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .shadow(vec![BoxShadow {
                    color: theme::hexa(0x000000, if pal.is_dark { 0.52 } else { 0.18 }),
                    offset: point(px(10.0), px(0.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .child(self.sidebar.clone())
                .with_animation(
                    ("compact-sidebar-drawer-in", sidebar_anim_key),
                    Animation::new(Duration::from_millis(210)).with_easing(ease_out_quint()),
                    |el, delta| {
                        el.opacity(0.28 + 0.72 * delta)
                            .ml(px(-(1.0 - delta) * 32.0))
                    },
                );

            main_stage = main_stage.child(scrim).child(drawer);
        }

        // Bảng Thông tin hội thoại nổi overlay phủ mép phải màn chat khi khung hẹp (< 1160px).
        if show_info_overlay {
            let st_dismiss = self.store.clone();
            let scrim = div()
                .id("overlay-info-scrim")
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .right_0()
                .bg(scrim_col)
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    st_dismiss.update(cx, |s, cx| {
                        s.show_info = false;
                        cx.notify();
                    });
                })
                .with_animation(
                    ("overlay-info-scrim-in", info_anim_key),
                    Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                    |el, delta| el.opacity(delta),
                );

            let drawer = div()
                .id("overlay-info-drawer")
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .h_full()
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .shadow(vec![BoxShadow {
                    color: theme::hexa(0x000000, if pal.is_dark { 0.52 } else { 0.18 }),
                    offset: point(px(-10.0), px(0.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .child(info::render_info_panel(&self.info))
                .with_animation(
                    ("overlay-info-drawer-in", info_anim_key),
                    Animation::new(Duration::from_millis(210)).with_easing(ease_out_quint()),
                    |el, delta| {
                        el.opacity(0.28 + 0.72 * delta)
                            .mr(px(-(1.0 - delta) * 32.0))
                    },
                );

            main_stage = main_stage.child(scrim).child(drawer);
        }

        body = body.child(main_stage);

        // --- Lớp nổi cho chế độ ẩn/mở Sidebar + Rail desktop (#31) ---
        if !is_compact {
            let geom = sidebar_edge::DropletGeom::from_settings(
                drop_w,
                drop_h,
                drop_full,
                self.droplet_slime_skew,
            );
            let drop_center_y =
                sidebar_edge::droplet_center_y(self.droplet_y_ratio, geom.height, stage_h_f32);
            let drop_left = if show_desktop_floating_nav {
                sidebar_edge::NAV_PANEL_WIDTH_PX
            } else {
                sidebar_edge::NAV_PANEL_WIDTH_PX * dock_p
            };
            let is_hover_mode = sidebar_reveal_mode == "hover";
            let use_primary_dye = drop_color_mode == "primary";

            // 1) Ngăn kéo Rail + Sidebar nổi khi đang thu gọn nhưng người dùng mở tạm (Hover mép / Peek)
            if !collapsed_drawer_open && self.floating_drawer_closing {
                self.floating_drawer_closing = false;
            }
            if !unread_peek_open && self.unread_peek_closing {
                self.unread_peek_closing = false;
            }
            if show_desktop_floating_nav {
                let drawer_closing = self.floating_drawer_closing;
                let drawer_anim_key = sidebar_anim_key.wrapping_add(self.floating_drawer_anim_gen);
                let scrim = div()
                    .id("desktop-collapsed-scrim")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .bg(scrim_col)
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.begin_close_floating_drawer(cx);
                        }),
                    )
                    .with_animation(
                        (
                            if drawer_closing {
                                "desktop-collapsed-scrim-out"
                            } else {
                                "desktop-collapsed-scrim-in"
                            },
                            drawer_anim_key,
                        ),
                        Animation::new(Duration::from_millis(if drawer_closing {
                            175
                        } else {
                            185
                        }))
                        .with_easing(ease_out_quint()),
                        move |el, delta| {
                            let p = if drawer_closing { 1.0 - delta } else { delta };
                            el.opacity(p)
                        },
                    );

                let st_pin = self.store.clone();
                let pin_btn = div()
                    .id("desktop-floating-pin-btn")
                    .absolute()
                    .left(px(11.0))
                    .bottom(px(60.0))
                    .size(px(42.0))
                    .rounded(px(11.0))
                    .bg(pal.accent_soft)
                    .border_1()
                    .border_color(pal.accent_border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent).text_color(pal.accent_ink))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(crate::i18n::t(
                            lang,
                            "Ghim cố định danh sách chat",
                            "Pin sidebar open",
                        ))
                        .build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        st_pin.update(cx, |s, cx| {
                            s.set_desktop_sidebar_collapsed(false);
                            cx.notify();
                        });
                        let updated = system::SystemManager::update_shell_settings(
                            serde_json::json!({ "sidebar_collapsed": false }),
                        );
                        st_pin.update(cx, |s, _| s.shell_settings = updated);
                    })
                    .child(icons::icon(icons::IconKind::Pin, 16.0, pal.accent_fg));

                let drawer = div()
                    .id("desktop-floating-nav-drawer")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .h_full()
                    .flex()
                    .flex_row()
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.nav_hovered = *hovered;
                        if *hovered {
                            this.hover_edge_seq = this.hover_edge_seq.wrapping_add(1);
                            if this.floating_drawer_closing {
                                this.open_floating_drawer(cx);
                            }
                        } else if is_hover_mode {
                            this.hover_edge_seq = this.hover_edge_seq.wrapping_add(1);
                            let seq = this.hover_edge_seq;
                            cx.spawn(async move |weak, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(220))
                                    .await;
                                let _ = weak.update(cx, |this, cx| {
                                    if this.hover_edge_seq == seq
                                        && !this.nav_hovered
                                        && !this.droplet_hovered
                                        && !this.droplet_dragging
                                    {
                                        this.begin_close_floating_drawer(cx);
                                    }
                                });
                            })
                            .detach();
                        }
                        cx.notify();
                    }))
                    .shadow(vec![BoxShadow {
                        color: theme::hexa(0x000000, if pal.is_dark { 0.54 } else { 0.18 }),
                        offset: point(px(10.0), px(0.0)),
                        blur_radius: px(28.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }])
                    .child(rail::render_rail(&self.store, window, cx))
                    .child(self.sidebar.clone())
                    .child(pin_btn)
                    .with_animation(
                        (
                            if drawer_closing {
                                "desktop-floating-nav-out"
                            } else {
                                "desktop-floating-nav-in"
                            },
                            drawer_anim_key,
                        ),
                        Animation::new(Duration::from_millis(if drawer_closing {
                            180
                        } else {
                            210
                        }))
                        .with_easing(ease_out_quint()),
                        move |el, delta| {
                            let p = if drawer_closing { 1.0 - delta } else { delta };
                            el.opacity(if drawer_closing { p } else { 0.32 + 0.68 * p })
                                .ml(px(-(1.0 - p) * 36.0))
                        },
                    );

                body = body.child(scrim).child(drawer);
            }

            // 2) Khi đang thu gọn hoàn toàn: dải cảm ứng mép trái (Mode Hover), Quick Unread Peek & Stack Bubble tin mới
            if desktop_collapsed && !show_desktop_floating_nav {
                if is_hover_mode {
                    let strip = div()
                        .id("desktop-left-hover-strip")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(px(14.0))
                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                            this.hover_edge_seq = this.hover_edge_seq.wrapping_add(1);
                            let seq = this.hover_edge_seq;
                            if *hovered && !this.droplet_dragging {
                                cx.spawn(async move |weak, cx| {
                                    cx.background_executor()
                                        .timer(Duration::from_millis(90))
                                        .await;
                                    let _ = weak.update(cx, |this, cx| {
                                        if this.hover_edge_seq == seq && !this.droplet_dragging {
                                            this.open_floating_drawer(cx);
                                        }
                                    });
                                })
                                .detach();
                            }
                        }));
                    body = body.child(strip);
                }

                let show_unread_peek =
                    unread_peek_open && total_visible_unread > 0 && !self.droplet_dragging;
                if show_unread_peek {
                    let view_peek_h = cx.entity().clone();
                    let st_expand = self.store.clone();
                    if let Some(peek_el) = sidebar_edge::render_unread_peek_popover(
                        &self.store,
                        geom.width,
                        drop_center_y,
                        stage_h_f32,
                        self.unread_peek_closing,
                        self.unread_peek_anim_gen,
                        lang,
                        pal,
                        move |hovered, _, cx| {
                            view_peek_h.update(cx, |this, cx| {
                                this.peek_popover_hovered = *hovered;
                                this.hover_edge_seq = this.hover_edge_seq.wrapping_add(1);
                                let seq = this.hover_edge_seq;
                                if *hovered {
                                    if this.unread_peek_closing {
                                        this.open_unread_peek(cx);
                                    }
                                } else {
                                    cx.spawn(async move |weak, cx| {
                                        cx.background_executor()
                                            .timer(Duration::from_millis(160))
                                            .await;
                                        let _ = weak.update(cx, |this, cx| {
                                            if this.hover_edge_seq == seq
                                                && !this.peek_popover_hovered
                                                && !this.droplet_hovered
                                            {
                                                this.begin_close_unread_peek(cx);
                                            }
                                        });
                                    })
                                    .detach();
                                }
                            });
                        },
                        move |_, cx| {
                            st_expand.update(cx, |s, cx| {
                                s.set_desktop_sidebar_collapsed(false);
                                cx.notify();
                            });
                            let updated = system::SystemManager::update_shell_settings(
                                serde_json::json!({ "sidebar_collapsed": false }),
                            );
                            st_expand.update(cx, |s, _| s.shell_settings = updated);
                        },
                        cx,
                    ) {
                        body = body.child(peek_el);
                    }
                } else if !peek_bubbles.is_empty() {
                    if let Some(stack_el) = sidebar_edge::render_peek_bubble_stack(
                        &self.store,
                        &peek_bubbles,
                        geom.width,
                        drop_center_y,
                        stage_h_f32,
                        bubble_ttl_ms,
                        bubble_timer_bar,
                        pal,
                        cx,
                    ) {
                        body = body.child(stack_el);
                    }
                }
            }

            // 3) Tay nắm giọt nước đàn hồi (luôn hiện khi thu gọn hoặc đang trượt; khi mở chỉ mọc `<` lúc hover sidebar/giọt)
            let sprouted = !nav_visually_open
                || dock_sliding
                || self.nav_hovered
                || self.droplet_hovered
                || self.droplet_dragging;
            if sprouted && !self.was_droplet_sprouted {
                self.droplet_anim_mode = 0;
                self.droplet_anim_gen = self.droplet_anim_gen.wrapping_add(1);
            } else if !sprouted && self.was_droplet_sprouted {
                self.droplet_anim_mode = 3;
                self.droplet_anim_gen = self.droplet_anim_gen.wrapping_add(1);
            }
            if droplet_absorb_gen != self.last_droplet_absorb_gen {
                self.last_droplet_absorb_gen = droplet_absorb_gen;
                if sprouted && !nav_visually_open && total_visible_unread > 0 {
                    self.droplet_anim_mode = 2;
                    self.droplet_anim_gen = self.droplet_anim_gen.wrapping_add(1);
                }
            }
            self.was_droplet_sprouted = sprouted;

            let view_down = cx.entity().clone();
            let view_hover = cx.entity().clone();
            let droplet_el = sidebar_edge::render_slime_droplet(
                geom,
                drop_left,
                drop_center_y,
                nav_visually_open,
                sprouted,
                total_visible_unread,
                use_primary_dye,
                self.droplet_hovered,
                self.droplet_dragging,
                self.droplet_anim_mode,
                self.droplet_anim_gen,
                pal,
                move |ev, _, cx| {
                    let y = f32::from(ev.position.y);
                    view_down.update(cx, |this, cx| {
                        this.droplet_dragging = true;
                        this.droplet_drag_start_y = y;
                        this.droplet_drag_start_ratio = this.droplet_target_y_ratio;
                        this.droplet_drag_moved = false;
                        this.unread_peek_closing = false;
                        this.store.update(cx, |s, _| {
                            s.unread_peek_open = false;
                        });
                        this.start_slime_spring(cx);
                        cx.notify();
                    });
                },
                move |hovered, _, cx| {
                    view_hover.update(cx, |this, cx| {
                        let entering_hover = *hovered && !this.droplet_hovered;
                        this.droplet_hovered = *hovered;
                        if entering_hover && !this.droplet_dragging {
                            this.droplet_anim_mode = 1;
                            this.droplet_anim_gen = this.droplet_anim_gen.wrapping_add(1);
                        }
                        this.hover_edge_seq = this.hover_edge_seq.wrapping_add(1);
                        let seq = this.hover_edge_seq;
                        if *hovered {
                            if desktop_collapsed && !show_desktop_floating_nav && !this.droplet_dragging {
                                if is_hover_mode {
                                    cx.spawn(async move |weak, cx| {
                                        cx.background_executor()
                                            .timer(Duration::from_millis(85))
                                            .await;
                                        let _ = weak.update(cx, |this, cx| {
                                            if this.hover_edge_seq == seq && this.droplet_hovered {
                                                this.open_floating_drawer(cx);
                                            }
                                        });
                                    })
                                    .detach();
                                } else if total_visible_unread > 0 {
                                    this.open_unread_peek(cx);
                                }
                            } else if show_desktop_floating_nav && this.floating_drawer_closing {
                                this.open_floating_drawer(cx);
                            }
                        } else {
                            cx.spawn(async move |weak, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(160))
                                    .await;
                                let _ = weak.update(cx, |this, cx| {
                                    if this.hover_edge_seq == seq
                                        && !this.droplet_hovered
                                        && !this.droplet_dragging
                                    {
                                        if !this.nav_hovered && nav_visually_open {
                                            if is_hover_mode && this.store.read(cx).collapsed_drawer_open {
                                                this.begin_close_floating_drawer(cx);
                                            } else {
                                                cx.notify();
                                            }
                                        }
                                        if !this.peek_popover_hovered {
                                            this.begin_close_unread_peek(cx);
                                        }
                                    }
                                });
                            })
                            .detach();
                        }
                        cx.notify();
                    });
                },
            );
            body = body.child(droplet_el);
        }

        root = root.child(body);

        // --- Tab nổi cuộc gọi đang diễn ra neo mép phải khung chat (hover bung chi tiết, kéo lên/xuống) ---
        root = root.child(self.call_pill.clone());

        // --- Dropdown Phân loại nổi tầng RootShell (backdrop toàn cửa sổ chặn cả chuột trái/phải,
        // nằm DƯỚI mọi Context Menu và Modal toàn cục để không bao giờ đè lên Modal/Menu khác) ---
        {
            let sidebar_visible = (!is_compact && nav_visually_open) || show_sidebar_overlay;
            let live_vw = f64::from(window.viewport_size().width);
            let eff_vw = if live_vw > 100.0 { live_vw } else { self.last_viewport.0 };
            let sb_w = sidebar::compute_sidebar_width(is_compact, eff_vw);
            let top_px = (if needs_csd { 34.0 } else { 0.0 })
                + (if has_call_bar { 42.0 } else { 0.0 })
                + 90.0;
            let left_px = 64.0 + 10.0;
            if sidebar_visible {
                if let Some(ov) = sidebar::render_side_filter_overlay(
                    &self.store,
                    left_px,
                    top_px,
                    (sb_w - 20.0).max(240.0),
                    cx,
                ) {
                    root = root.child(ov);
                }
            }
        }

        // Theo dõi chu kỳ đóng/mở Popup người / nhóm để tự reset chế độ sửa inline khi đóng bằng Esc/ngoài khung.
        let person_open_now = person_card.is_some();
        if self.prev_person_open && !person_open_now {
            info::mark_person_popup_closed();
        }
        self.prev_person_open = person_open_now;
        if self.prev_group_open && !group_popup_open {
            info::mark_group_popup_closed();
        }
        self.prev_group_open = group_popup_open;

        // --- Tầng Popover & Context Menu gốc (không bao giờ bị cắt bởi overflow) ---
        if let Some(m) = menu::render_message_menu(&self.store, window, cx) {
            root = root.child(m);
        }
        if let Some(m) = menu::render_thread_context_menu(&self.store, window, cx) {
            root = root.child(m);
        }
        if let Some(m) = menu::render_side_context_menu(&self.store, window, cx) {
            root = root.child(gpui::deferred(m).with_priority(65));
        }
        if let Some(m) = menu::render_quick_react_bar(&self.store, window, cx) {
            root = root.child(gpui::deferred(m).with_priority(65));
        }

        // --- Card hồ sơ người / nhóm (deferred 45: nổi trên Quản lý bạn bè/nhóm ở 35, dưới Lightbox ở 55) ---
        if let Some(person) = person_card.as_ref() {
            root = root.child(
                gpui::deferred(info::render_person_card(&self.store, person, window, cx))
                    .with_priority(45),
            );
        }
        if group_popup_open {
            root = root.child(
                gpui::deferred(info::render_group_card(&self.store, window, cx))
                    .with_priority(45),
            );
        }

        // --- Tầng Modal toàn cục ---
        root = root.child(modals::render_global_modals(&self.modals));
        if let Some(m) = menu::render_reaction_detail(&self.store, window, cx) {
            root = root.child(gpui::deferred(m).with_priority(65));
        }
        if let Some(m) = menu::render_message_detail(&self.store, window, cx) {
            root = root.child(m);
        }
        if create_group_open {
            root = root.child(self.create_group_modal.clone());
        }
        if invite_group_open {
            root = root.child(self.invite_members_modal.clone());
        }
        if group_call_pick_open {
            root = root.child(self.group_call_pick_modal.clone());
        }
        if group_call_invite_open {
            root = root.child(self.group_call_invite_modal.clone());
        }
        if send_card_open {
            root = root.child(self.send_card_modal.clone());
        }
        if profile_modal_open {
            root = root.child(profile::render_profile_modal(&self.profile_modal));
        }
        if settings_open {
            root = root.child(settings::render_settings_modal(&self.settings_modal));
        }
        if sync_open {
            root = root.child(settings::render_sync_modal(&self.store, window, cx));
        }
        if storage_modal_open {
            root = root.child(
                gpui::deferred(storage_modal::render_storage_modal(&self.storage_modal))
                    .with_priority(35),
            );
        }
        if contact_manager_open {
            root = root.child(
                gpui::deferred(contact_manager::render_contact_manager_modal(
                    &self.contact_manager,
                ))
                .with_priority(35),
            );
        }

        // --- Lightbox ảnh/video toàn màn hình (deferred 55: nổi trên PersonCard 45 & chat 8,
        // đồng thời vẫn cho phép popup cảm xúc & chi tiết cảm xúc chung ở tầng 65 nổi phía trên) ---
        if lightbox_open {
            root = root.child(gpui::deferred(lightbox::render_lightbox(&self.lightbox)).with_priority(55));
        }

        // --- Toast thông báo ---
        if !toast.is_empty() {
            root = root.child(gpui::deferred(common::toast_banner(&toast, toast_error, pal)).with_priority(75));
        }

        if needs_csd && !window.is_maximized() {
            root = append_csd_resize_handles(root);
        }

        root.into_any_element()
    }
}
