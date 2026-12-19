//! Hệ thống Menu chuột phải chuẩn **Telegram Desktop PC** cho DPChat:
//! 1. `render_tg_msg_menu`: Chuột phải trên tin nhắn (7 cảm xúc nhanh, Trả lời, Chỉnh sửa, Ghim/Bỏ ghim,
//!    Dịch tin nhắn, Sao chép, Chuyển tiếp, Lưu ảnh `.jpg` / Lưu & mở tệp, Xoá 1 chiều / Xoá cho mọi người).
//! 2. `render_tg_conv_menu`: Chuột phải trên hội thoại cột trái (Đánh dấu đã đọc, Ghim, Tắt thông báo,
//!    Lưu trữ, Tự động dịch phòng này).

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    div, px, Animation, AnimationExt, AnyElement, App, Entity, MouseButton, SharedString, Window,
};

use crate::app::store::AppStore;
use crate::app::{telegram_actions, translate};
use crate::ui::common::clamp_popover_pos;
use crate::ui::icons::IconKind;
use crate::ui::menu::{ctx_panel, ctx_row, ctx_sep, live_viewport, menu_h, popover_backdrop};
use crate::ui::theme::palette;

const TG_MENU_W: f64 = 236.0;

fn close_tg_menus(store: &Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.tg_msg_menu = None;
        s.tg_conv_menu = None;
        s.tg_header_menu = None;
        cx.notify();
    });
}

/// Lớp 1: Menu chuột phải trên một tin nhắn bất kỳ trong khung chat Telegram.
pub fn render_tg_msg_menu(
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let (pal, msg, raw_x, raw_y, vp) = {
        let s = store.read(cx);
        let (pid, mid, x, y) = s.tg_msg_menu?;
        let m = s
            .tg_messages
            .iter()
            .find(|x| x.peer_id == pid && x.msg_id == mid)?
            .clone();
        (palette(&s.shell_settings.theme), m, x, y, live_viewport(s, window))
    };

    let has_text = !msg.text.trim().is_empty();
    let is_photo = msg.msg_type == "photo";
    let is_media = matches!(
        msg.msg_type.as_str(),
        "photo" | "video" | "document" | "voice" | "audio"
    );
    let can_edit = msg.outgoing && has_text && !msg.deleted_remote;

    let item_count = 5
        + usize::from(can_edit)
        + usize::from(has_text) * 2
        + usize::from(is_media)
        + usize::from(is_media && !is_photo)
        + 1; // +1 cho dải 7 cảm xúc
    let est_h = menu_h(item_count, 2) + 14.0;
    let (mx, my) = clamp_popover_pos(raw_x as f64 + 4.0, raw_y as f64 + 4.0, TG_MENU_W, est_h, vp);

    let mut panel = ctx_panel(mx, my, TG_MENU_W as f32, pal);

    // Dải 7 cảm xúc nhanh chuẩn Telegram Desktop PC
    if !msg.deleted_remote {
        let mut react_row = div()
            .w_full()
            .px(px(6.0))
            .py(px(4.0))
            .flex()
            .items_center()
            .justify_between();
        for (idx, emoji) in ["👍", "❤️", "🔥", "😂", "😮", "😢", "🙏"]
            .into_iter()
            .enumerate()
        {
            let st_r = store.clone();
            let pid_r = msg.peer_id;
            let mid_r = msg.msg_id;
            let em = emoji.to_string();
            react_row = react_row.child(
                div()
                    .id(SharedString::from(format!("tg-mctx-react-{idx}")))
                    .size(px(28.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(15.5))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        close_tg_menus(&st_r, cx);
                        telegram_actions::react_message(
                            st_r.clone(),
                            pid_r,
                            mid_r,
                            em.clone(),
                            cx,
                        );
                    })
                    .child(emoji),
            );
        }
        panel = panel.child(react_row).child(ctx_sep(pal));
    }

    // 1. Trả lời
    {
        let st = store.clone();
        let m_rep = msg.clone();
        panel = panel.child(ctx_row(
            "tg-mctx-reply",
            IconKind::Reply,
            "Trả lời",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                st.update(cx, |s, cx| {
                    s.tg_edit_msg = None;
                    s.tg_reply_to = Some(m_rep.clone());
                    cx.notify();
                });
            },
        ));
    }

    // 2. Chỉnh sửa tin nhắn (chỉ tin nhắn của mình)
    if can_edit {
        let st = store.clone();
        let m_ed = msg.clone();
        panel = panel.child(ctx_row(
            "tg-mctx-edit",
            IconKind::Edit,
            "Chỉnh sửa tin nhắn",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                st.update(cx, |s, cx| {
                    s.tg_reply_to = None;
                    s.tg_edit_msg = Some(m_ed.clone());
                    cx.notify();
                });
            },
        ));
    }

    // 3. Ghim / Bỏ ghim tin nhắn
    {
        let st = store.clone();
        let pid = msg.peer_id;
        let mid = msg.msg_id;
        let next_pin = !msg.pinned;
        panel = panel.child(ctx_row(
            "tg-mctx-pin",
            if msg.pinned {
                IconKind::PinOff
            } else {
                IconKind::Pin
            },
            if msg.pinned {
                "Bỏ ghim tin nhắn"
            } else {
                "Ghim tin nhắn"
            },
            false,
            false,
            msg.pinned,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::pin_or_unpin_message(st.clone(), pid, mid, next_pin, cx);
            },
        ));
    }

    // 4. Dịch tin nhắn & Sao chép văn bản
    if has_text {
        let st_tr = store.clone();
        let tr_key = translate::tg_msg_key(msg.peer_id, msg.msg_id);
        let tr_txt = msg.text.clone();
        panel = panel.child(ctx_row(
            "tg-mctx-translate",
            IconKind::Sparkles,
            "Dịch tin nhắn",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st_tr, cx);
                translate::translate_message(st_tr.clone(), tr_key.clone(), tr_txt.clone(), None, cx);
            },
        ));

        let st_cp = store.clone();
        let txt_cp = msg.text.clone();
        panel = panel.child(ctx_row(
            "tg-mctx-copy",
            IconKind::Copy,
            "Sao chép văn bản",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st_cp, cx);
                telegram_actions::copy_text(st_cp.clone(), txt_cp.clone(), cx);
            },
        ));
    }

    // 5. Chuyển tiếp
    {
        let st = store.clone();
        let m_fwd = msg.clone();
        panel = panel.child(ctx_row(
            "tg-mctx-forward",
            IconKind::Forward,
            "Chuyển tiếp",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                st.update(cx, |s, cx| {
                    s.tg_forward_msg = Some(m_fwd.clone());
                    cx.notify();
                });
            },
        ));
    }

    // 6. Lưu ảnh (.jpg) hoặc Lưu / Mở tệp đính kèm
    if is_media {
        let st_save = store.clone();
        let pid = msg.peer_id;
        let mid = msg.msg_id;
        let save_lbl = if is_photo {
            "Lưu ảnh (.jpg)…"
        } else if msg.msg_type == "video" {
            "Lưu video…"
        } else {
            "Lưu tệp đính kèm…"
        };
        panel = panel.child(ctx_row(
            "tg-mctx-save-media",
            IconKind::Download,
            save_lbl,
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st_save, cx);
                telegram_actions::download_and_save_media(
                    st_save.clone(),
                    pid,
                    mid,
                    is_photo,
                    false,
                    cx,
                );
            },
        ));

        if !is_photo {
            let st_open = store.clone();
            panel = panel.child(ctx_row(
                "tg-mctx-open-media",
                IconKind::ExternalLink,
                "Mở tệp ngay",
                false,
                false,
                false,
                pal,
                None,
                move |_, cx| {
                    close_tg_menus(&st_open, cx);
                    telegram_actions::download_and_save_media(
                        st_open.clone(),
                        pid,
                        mid,
                        false,
                        true,
                        cx,
                    );
                },
            ));
        }
    }

    panel = panel.child(ctx_sep(pal));

    // 7. Xoá phía tôi (đưa vào Thùng rác cục bộ ở Tab 4)
    {
        let st = store.clone();
        let pid = msg.peer_id;
        let mid = msg.msg_id;
        panel = panel.child(ctx_row(
            "tg-mctx-del-me",
            IconKind::Trash,
            "Xoá ở phía tôi",
            true,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::delete_message(st.clone(), pid, mid, false, cx);
            },
        ));
    }

    // 8. Xoá cho mọi người (revoke 2 chiều)
    {
        let st = store.clone();
        let pid = msg.peer_id;
        let mid = msg.msg_id;
        panel = panel.child(ctx_row(
            "tg-mctx-del-all",
            IconKind::History,
            "Xoá cho mọi người",
            true,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::delete_message(st.clone(), pid, mid, true, cx);
            },
        ));
    }

    let st_bg = store.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .child(popover_backdrop("tg-msg-menu-bg", move |_, cx| {
                close_tg_menus(&st_bg, cx);
            }))
            .child(panel.with_animation(
                "tg-msg-menu-enter",
                Animation::new(Duration::from_millis(135)).with_easing(gpui::ease_out_quint()),
                |el, d| el.opacity(0.25 + 0.75 * d).mt(px((1.0 - d) * 4.0)),
            ))
            .into_any_element(),
    )
}

/// Lớp 2: Menu chuột phải trên một hội thoại ở cột trái Telegram.
pub fn render_tg_conv_menu(
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let (pal, dlg, raw_x, raw_y, vp, auto_tr) = {
        let s = store.read(cx);
        let (pid, x, y) = s.tg_conv_menu?;
        let d = s.tg_dialogs.iter().find(|x| x.peer_id == pid)?.clone();
        let rk = format!("tg:{pid}");
        let atr = translate::is_auto_translate_room(s, &rk);
        (
            palette(&s.shell_settings.theme),
            d,
            x,
            y,
            live_viewport(s, window),
            atr,
        )
    };

    let items = 4 + usize::from(dlg.unread_count > 0);
    let est_h = menu_h(items, 1);
    let (mx, my) = clamp_popover_pos(raw_x as f64 + 4.0, raw_y as f64 + 4.0, TG_MENU_W, est_h, vp);

    let mut panel = ctx_panel(mx, my, TG_MENU_W as f32, pal);

    if dlg.unread_count > 0 {
        let st = store.clone();
        let pid = dlg.peer_id;
        panel = panel.child(ctx_row(
            "tg-cctx-read",
            IconKind::CheckDouble,
            "Đánh dấu đã đọc",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::mark_dialog_read(st.clone(), pid, cx);
            },
        ));
    }

    {
        let st = store.clone();
        let pid = dlg.peer_id;
        let next_pin = !dlg.is_pinned;
        panel = panel.child(ctx_row(
            "tg-cctx-pin",
            if dlg.is_pinned {
                IconKind::PinOff
            } else {
                IconKind::Pin
            },
            if dlg.is_pinned {
                "Bỏ ghim hội thoại"
            } else {
                "Ghim lên đầu"
            },
            false,
            false,
            dlg.is_pinned,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::toggle_dialog_pinned(st.clone(), pid, next_pin, cx);
            },
        ));
    }

    {
        let st = store.clone();
        let pid = dlg.peer_id;
        let next_mute = !dlg.is_muted;
        panel = panel.child(ctx_row(
            "tg-cctx-mute",
            if dlg.is_muted {
                IconKind::Unmute
            } else {
                IconKind::Mute
            },
            if dlg.is_muted {
                "Bật lại thông báo"
            } else {
                "Tắt thông báo"
            },
            false,
            false,
            dlg.is_muted,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::toggle_dialog_muted(st.clone(), pid, next_mute, cx);
            },
        ));
    }

    {
        let st = store.clone();
        let pid = dlg.peer_id;
        let next_arch = !dlg.is_archived;
        panel = panel.child(ctx_row(
            "tg-cctx-archive",
            IconKind::Folder,
            if dlg.is_archived {
                "Đưa ra khỏi Lưu trữ"
            } else {
                "Chuyển vào Lưu trữ"
            },
            false,
            false,
            dlg.is_archived,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::toggle_dialog_archived(st.clone(), pid, next_arch, cx);
            },
        ));
    }

    panel = panel.child(ctx_sep(pal));

    {
        let st = store.clone();
        let rk = format!("tg:{}", dlg.peer_id);
        panel = panel.child(ctx_row(
            "tg-cctx-auto-translate",
            IconKind::Sparkles,
            if auto_tr {
                "Tắt Tự động dịch phòng này"
            } else {
                "Tự động dịch phòng này"
            },
            false,
            false,
            auto_tr,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                translate::toggle_auto_translate_room(st.clone(), rk.clone(), cx);
            },
        ));
    }

    let st_bg = store.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .child(popover_backdrop("tg-conv-menu-bg", move |_, cx| {
                close_tg_menus(&st_bg, cx);
            }))
            .child(panel.with_animation(
                "tg-conv-menu-enter",
                Animation::new(Duration::from_millis(135)).with_easing(gpui::ease_out_quint()),
                |el, d| el.opacity(0.25 + 0.75 * d).mt(px((1.0 - d) * 4.0)),
            ))
            .into_any_element(),
    )
}

/// Lớp 3: Menu ba chấm (`⋮`) góc phải bên trên Header phòng chat / Nhóm / Kênh chuẩn Telegram PC.
pub fn render_tg_header_menu(
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let (pal, dlg, raw_x, raw_y, vp, auto_tr) = {
        let s = store.read(cx);
        let (x, y) = s.tg_header_menu?;
        let pid = s.tg_active_peer?;
        let d = s.tg_dialogs.iter().find(|x| x.peer_id == pid)?.clone();
        let rk = format!("tg:{pid}");
        let atr = translate::is_auto_translate_room(s, &rk);
        (
            palette(&s.shell_settings.theme),
            d,
            x,
            y,
            live_viewport(s, window),
            atr,
        )
    };

    let is_group_or_chan = dlg.is_group || dlg.is_channel;
    let has_username = !dlg.username.trim().is_empty();
    let can_leave = !dlg.is_saved_messages;
    let menu_w = 252.0;
    let item_count = 10
        + usize::from(is_group_or_chan)
        + usize::from(has_username)
        + usize::from(dlg.unread_count > 0)
        + usize::from(can_leave);
    let est_h = menu_h(item_count, 3);
    let (mx, my) = clamp_popover_pos(
        raw_x as f64 - menu_w + 18.0,
        raw_y as f64 + 12.0,
        menu_w,
        est_h,
        vp,
    );

    let mut panel = ctx_panel(mx, my, menu_w as f32, pal);

    // 1. Thành viên nhóm / kênh (khi là Nhóm hoặc Kênh)
    if is_group_or_chan {
        let st = store.clone();
        let pid = dlg.peer_id;
        let title = dlg.title.clone();
        panel = panel.child(ctx_row(
            "tg-hctx-members",
            IconKind::Users,
            if dlg.is_channel {
                "Xem thành viên / quản trị kênh"
            } else {
                "Xem thành viên nhóm"
            },
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::open_group_members(st.clone(), pid, title.clone(), cx);
            },
        ));
    }

    // 2. Sao chép liên kết @username (nhóm / kênh / cá nhân công khai)
    if has_username {
        let st = store.clone();
        let link = format!("https://t.me/{}", dlg.username.trim());
        panel = panel.child(ctx_row(
            "tg-hctx-copy-link",
            IconKind::Link,
            "Sao chép liên kết t.me",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::copy_text(st.clone(), link.clone(), cx);
            },
        ));
    }

    // 3. Tắt / Bật thông báo
    {
        let st = store.clone();
        let pid = dlg.peer_id;
        let next_mute = !dlg.is_muted;
        panel = panel.child(ctx_row(
            "tg-hctx-mute",
            if dlg.is_muted {
                IconKind::Unmute
            } else {
                IconKind::Mute
            },
            if dlg.is_muted {
                "Bật lại thông báo"
            } else {
                "Tắt thông báo phòng này"
            },
            false,
            false,
            dlg.is_muted,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::toggle_dialog_muted(st.clone(), pid, next_mute, cx);
            },
        ));
    }

    // 4. Ghim / Bỏ ghim hội thoại
    {
        let st = store.clone();
        let pid = dlg.peer_id;
        let next_pin = !dlg.is_pinned;
        panel = panel.child(ctx_row(
            "tg-hctx-pin",
            if dlg.is_pinned {
                IconKind::PinOff
            } else {
                IconKind::Pin
            },
            if dlg.is_pinned {
                "Bỏ ghim hội thoại"
            } else {
                "Ghim lên đầu danh sách"
            },
            false,
            false,
            dlg.is_pinned,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::toggle_dialog_pinned(st.clone(), pid, next_pin, cx);
            },
        ));
    }

    if dlg.unread_count > 0 {
        let st = store.clone();
        let pid = dlg.peer_id;
        panel = panel.child(ctx_row(
            "tg-hctx-read",
            IconKind::CheckDouble,
            "Đánh dấu đã đọc",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::mark_dialog_read(st.clone(), pid, cx);
            },
        ));
    }

    // 5. Tự động dịch phòng này
    {
        let st = store.clone();
        let rk = format!("tg:{}", dlg.peer_id);
        panel = panel.child(ctx_row(
            "tg-hctx-auto-translate",
            IconKind::Sparkles,
            if auto_tr {
                "Tắt Tự động dịch phòng này"
            } else {
                "Tự động dịch phòng này"
            },
            false,
            false,
            auto_tr,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                translate::toggle_auto_translate_room(st.clone(), rk.clone(), cx);
            },
        ));
    }

    panel = panel.child(ctx_sep(pal));

    // 6. Tìm nội dung trong phòng chat
    {
        let st = store.clone();
        panel = panel.child(ctx_row(
            "tg-hctx-search",
            IconKind::Search,
            "Tìm trong cuộc trò chuyện (Ctrl+F)",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                st.update(cx, |s, cx| {
                    s.tg_chat_search_open = true;
                    cx.notify();
                });
            },
        ));
    }

    // 7. Mở nhanh Kho Ảnh/Video, Tệp, Liên kết
    for (id, ik, lbl, tab_idx) in [
        ("tg-hctx-media", IconKind::Image, "Ảnh & Video đã gửi", 0u8),
        ("tg-hctx-files", IconKind::File, "Tệp đính kèm", 1u8),
        ("tg-hctx-links", IconKind::Link, "Liên kết đã chia sẻ", 2u8),
    ] {
        let st = store.clone();
        panel = panel.child(ctx_row(
            id,
            ik,
            lbl,
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                st.update(cx, |s, cx| {
                    s.tg_show_info = true;
                    cx.notify();
                });
                telegram_actions::load_shared_media(st.clone(), tab_idx, cx);
            },
        ));
    }

    // 8. Xuất lịch sử chat (.txt)
    {
        let st = store.clone();
        let pid = dlg.peer_id;
        let title = dlg.title.clone();
        panel = panel.child(ctx_row(
            "tg-hctx-export",
            IconKind::Download,
            "Lưu lịch sử chat (.txt)…",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::export_active_chat_txt(st.clone(), pid, title.clone(), cx);
            },
        ));
    }

    panel = panel.child(ctx_sep(pal));

    // 9. Lưu trữ / Bỏ lưu trữ
    {
        let st = store.clone();
        let pid = dlg.peer_id;
        let next_arch = !dlg.is_archived;
        panel = panel.child(ctx_row(
            "tg-hctx-archive",
            IconKind::Folder,
            if dlg.is_archived {
                "Đưa ra khỏi Lưu trữ"
            } else {
                "Chuyển vào Lưu trữ"
            },
            false,
            false,
            dlg.is_archived,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::toggle_dialog_archived(st.clone(), pid, next_arch, cx);
            },
        ));
    }

    // 10. Xoá lịch sử trên máy
    {
        let st = store.clone();
        let pid = dlg.peer_id;
        panel = panel.child(ctx_row(
            "tg-hctx-clear-local",
            IconKind::Trash,
            "Xoá lịch sử trên máy",
            true,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                telegram_actions::clear_chat_local(st.clone(), pid, cx);
            },
        ));
    }

    // 11. Rời khỏi nhóm / Rời kênh / Xoá hội thoại (có hộp xác nhận)
    if can_leave {
        let st = store.clone();
        let pid = dlg.peer_id;
        let title = dlg.title.clone();
        let is_chan = dlg.is_channel;
        let leave_lbl = if dlg.is_channel {
            "Rời khỏi kênh"
        } else if dlg.is_group {
            "Rời khỏi nhóm"
        } else {
            "Xoá cuộc trò chuyện"
        };
        panel = panel.child(ctx_row(
            "tg-hctx-leave",
            IconKind::ExternalLink,
            leave_lbl,
            true,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_tg_menus(&st, cx);
                st.update(cx, |s, cx| {
                    s.tg_leave_confirm = Some((pid, title.clone(), is_chan));
                    cx.notify();
                });
            },
        ));
    }

    let st_bg = store.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .child(popover_backdrop("tg-hdr-menu-bg", move |_, cx| {
                close_tg_menus(&st_bg, cx);
            }))
            .child(panel.with_animation(
                "tg-hdr-menu-enter",
                Animation::new(Duration::from_millis(135)).with_easing(gpui::ease_out_quint()),
                |el, d| el.opacity(0.25 + 0.75 * d).mt(px((1.0 - d) * 4.0)),
            ))
            .into_any_element(),
    )
}
