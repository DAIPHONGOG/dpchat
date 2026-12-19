//! Hệ thống 3 lớp Menu chuột phải chuẩn LINE PC cho DPChat:
//! 1. `render_line_msg_menu`: Chuột phải trên tin nhắn (6 cảm xúc nhanh, Trả lời, Sao chép chữ/ảnh,
//!    Lưu thành…, Chọn nhiều ảnh, Chuyển tiếp, Keep Memo, Ghim thông báo, Chụp màn hình, Thu hồi, Xoá phía tôi).
//! 2. `render_line_conv_menu`: Chuột phải trên hội thoại cột trái (Đánh dấu đã đọc, Ghim, Tắt thông báo,
//!    Album, Kho Media, Thành viên nhóm, Ẩn hội thoại, Xoá lịch sử cục bộ).
//! 3. `render_line_media_menu`: Chuột phải trên Ảnh/Video trong Album & Kho Media (Lightbox/Phát, Copy ảnh, Lưu, Chuyển tiếp).

use std::time::Duration;

use gpui::prelude::*;
use gpui::{div, px, Animation, AnimationExt, AnyElement, App, Entity, MouseButton, SharedString, Window};

use crate::app::line_actions;
use crate::app::store::{AppStore, LineMediaMenuTarget};
use crate::ui::common::clamp_popover_pos;
use crate::ui::icons::{icon, IconKind};
use crate::ui::menu::{ctx_panel, ctx_row, ctx_sep, live_viewport, menu_h, popover_backdrop};
use crate::ui::theme::palette;

const LINE_MENU_W: f64 = 228.0;

fn close_line_menus(store: &Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_msg_menu = None;
        s.line_conv_menu = None;
        s.line_media_menu = None;
        s.line_header_menu = None;
        cx.notify();
    });
}

/// Lớp 1: Menu chuột phải trên một tin nhắn bất kỳ trong khung chat LINE.
pub fn render_line_msg_menu(
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let (pal, msg, raw_x, raw_y, vp, is_selected, active_chat_id) = {
        let s = store.read(cx);
        let (mid, x, y) = s.line_msg_menu.clone()?;
        let m = s.line_messages.iter().find(|x| x.id == mid)?.clone();
        let sel = s.line_selected_imgs.contains(&m.id);
        let cid = s.line_active_chat.clone().unwrap_or_else(|| m.chat_id.clone());
        (palette(&s.shell_settings.theme), m, x, y, live_viewport(s, window), sel, cid)
    };

    let is_img = msg.msg_type == "image"
        && (msg.media_url.starts_with("line-obs://") || msg.media_url.starts_with("line-e2ee-img://"));
    let is_vid = msg.msg_type == "video"
        && (msg.media_url.starts_with("line-obs-vid://") || msg.media_url.starts_with("line-e2ee-vid://"));
    let is_voice = msg.msg_type == "voice" && !msg.media_url.is_empty();
    let is_file = msg.msg_type == "file" && !msg.media_url.is_empty();
    let has_save = is_img || is_vid || is_voice || is_file;

    let item_count = 7
        + usize::from(has_save)
        + usize::from(is_img)
        + usize::from(msg.mine && !msg.unsent)
        + 1; // +1 cho dải 6 emoji
    let est_h = menu_h(item_count, 2) + 12.0;
    let (mx, my) = clamp_popover_pos(raw_x + 4.0, raw_y + 4.0, LINE_MENU_W, est_h, vp);

    let mut panel = ctx_panel(mx, my, LINE_MENU_W as f32, pal);

    // Dải 6 biểu tượng cảm xúc nhanh chuẩn LINE trên đầu menu
    if !msg.unsent {
        let mut react_row = div()
            .w_full()
            .px(px(6.0))
            .py(px(4.0))
            .flex()
            .items_center()
            .justify_between();
        for (code, emoji) in [(2, "👍"), (3, "❤️"), (4, "😂"), (5, "😮"), (6, "😢"), (7, "😡")] {
            let st_r = store.clone();
            let mid_r = msg.id.clone();
            react_row = react_row.child(
                div()
                    .id(SharedString::from(format!("line-mctx-react-{code}")))
                    .size(px(30.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(16.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        close_line_menus(&st_r, cx);
                        line_actions::line_react_message(st_r.clone(), mid_r.clone(), code, cx);
                    })
                    .child(emoji),
            );
        }
        panel = panel.child(react_row).child(ctx_sep(pal));
    }

    // 1. Trả lời
    if !msg.unsent {
        let st = store.clone();
        let m_rep = msg.clone();
        panel = panel.child(ctx_row(
            "line-mctx-reply",
            IconKind::Reply,
            "Trả lời",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_set_reply(st.clone(), Some(m_rep.clone()), cx);
            },
        ));
    }

    // 2. Sao chép (Ảnh -> copy bitmap vào Clipboard; Chữ -> copy text)
    if is_img {
        let st = store.clone();
        let target = LineMediaMenuTarget::ChatMessage {
            msg_id: msg.id.clone(),
            media_url: msg.media_url.clone(),
            is_video: false,
        };
        panel = panel.child(ctx_row(
            "line-mctx-copy-img",
            IconKind::Copy,
            "Sao chép ảnh",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_copy_image_to_clipboard(st.clone(), target.clone(), cx);
            },
        ));
    } else if !msg.text.trim().is_empty() && !msg.unsent {
        let st = store.clone();
        let txt = msg.text.clone();
        panel = panel.child(ctx_row(
            "line-mctx-copy-txt",
            IconKind::Copy,
            "Sao chép",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_copy_text(st.clone(), txt.clone(), cx);
            },
        ));
        let st_tr = store.clone();
        let tr_key = crate::app::translate::line_msg_key(&msg.id);
        let tr_txt = msg.text.clone();
        panel = panel.child(ctx_row(
            "line-mctx-translate",
            IconKind::Sparkles,
            "Dịch tin nhắn",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st_tr, cx);
                crate::app::translate::translate_message(
                    st_tr.clone(),
                    tr_key.clone(),
                    tr_txt.clone(),
                    None,
                    cx,
                );
            },
        ));
    }

    // 3. Lưu thành… (.jpg / .mp4 / tệp / thoại)
    if has_save {
        let st = store.clone();
        let mid = msg.id.clone();
        let url = msg.media_url.clone();
        let lbl = if is_img {
            "Lưu ảnh (.jpg)…"
        } else if is_vid {
            "Lưu video (.mp4)…"
        } else if is_voice {
            "Phát tin nhắn thoại"
        } else {
            "Lưu tệp đính kèm…"
        };
        panel = panel.child(ctx_row(
            "line-mctx-save",
            IconKind::Download,
            lbl,
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                if is_img {
                    line_actions::line_download_message_image(st.clone(), mid.clone(), url.clone(), cx);
                } else if is_vid {
                    line_actions::line_save_video_mp4(st.clone(), mid.clone(), url.clone(), cx);
                } else if is_voice {
                    line_actions::line_play_voice(st.clone(), mid.clone(), url.clone(), cx);
                } else {
                    line_actions::line_open_or_save_file(st.clone(), mid.clone(), url.clone(), true, cx);
                }
            },
        ));
    }

    // 4. Chọn nhiều ảnh để tải .jpg hàng loạt
    if is_img {
        let st = store.clone();
        let mid = msg.id.clone();
        panel = panel.child(ctx_row(
            "line-mctx-select-img",
            IconKind::CheckSquare,
            if is_selected {
                "Bỏ chọn ảnh này"
            } else {
                "Chọn nhiều ảnh (.jpg)"
            },
            false,
            false,
            is_selected,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_toggle_select_img(st.clone(), mid.clone(), cx);
            },
        ));
    }

    // 5. Chuyển tiếp (Chia sẻ)
    if !msg.unsent {
        let st = store.clone();
        let m_fwd = msg.clone();
        panel = panel.child(ctx_row(
            "line-mctx-forward",
            IconKind::Forward,
            "Chuyển tiếp",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_open_forward(st.clone(), Some(m_fwd.clone()), cx);
            },
        ));

        // 6. Lưu vào Keep Memo
        let st_km = store.clone();
        let m_km = msg.clone();
        panel = panel.child(ctx_row(
            "line-mctx-keep",
            IconKind::Cloud,
            "Lưu vào Keep Memo",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st_km, cx);
                line_actions::line_save_to_keep_memo(st_km.clone(), m_km.clone(), cx);
            },
        ));

        // 7. Ghim thông báo lên đầu phòng chat (Announce)
        let st_ann = store.clone();
        let cid_ann = active_chat_id.clone();
        let mid_ann = msg.id.clone();
        let txt_ann = msg.text.clone();
        panel = panel.child(ctx_row(
            "line-mctx-announce",
            IconKind::Pin,
            "Ghim thông báo đầu phòng",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st_ann, cx);
                line_actions::line_announce_message(
                    st_ann.clone(),
                    cid_ann.clone(),
                    mid_ann.clone(),
                    txt_ann.clone(),
                    cx,
                );
            },
        ));

        // 8. Chụp vùng màn hình (Capture)
        let st_cap = store.clone();
        panel = panel.child(ctx_row(
            "line-mctx-capture",
            IconKind::Camera,
            "Chụp màn hình gửi chat",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st_cap, cx);
                line_actions::line_capture_and_send_screenshot(st_cap.clone(), cx);
            },
        ));
    }

    panel = panel.child(ctx_sep(pal));

    // 9. Thu hồi (Unsend — chỉ tin của mình)
    if msg.mine && !msg.unsent {
        let st = store.clone();
        let mid = msg.id.clone();
        panel = panel.child(ctx_row(
            "line-mctx-unsend",
            IconKind::History,
            "Thu hồi với mọi người",
            true,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_unsend_message(st.clone(), mid.clone(), cx);
            },
        ));
    }

    // 10. Xoá phía tôi (Delete for me)
    {
        let st = store.clone();
        let mid = msg.id.clone();
        panel = panel.child(ctx_row(
            "line-mctx-delete-local",
            IconKind::Trash,
            "Xoá ở phía tôi",
            true,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_delete_message_local(st.clone(), mid.clone(), cx);
            },
        ));
    }

    let st_bg = store.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .child(popover_backdrop("line-msg-menu-bg", move |_, cx| {
                close_line_menus(&st_bg, cx);
            }))
            .child(panel.with_animation(
                "line-msg-menu-enter",
                Animation::new(Duration::from_millis(135)).with_easing(gpui::ease_out_quint()),
                |el, d| el.opacity(0.25 + 0.75 * d).mt(px((1.0 - d) * 4.0)),
            ))
            .into_any_element(),
    )
}

/// Lớp 2: Menu chuột phải trên một hội thoại ở cột trái LINE.
pub fn render_line_conv_menu(
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let (pal, conv, raw_x, raw_y, vp) = {
        let s = store.read(cx);
        let (cid, x, y) = s.line_conv_menu.clone()?;
        let c = s.line_conversations.iter().find(|x| x.id == cid)?.clone();
        (palette(&s.shell_settings.theme), c, x, y, live_viewport(s, window))
    };

    let items = 8 + usize::from(conv.unread > 0) + usize::from(conv.is_group);
    let est_h = menu_h(items, 2);
    let (mx, my) = clamp_popover_pos(raw_x + 4.0, raw_y + 4.0, LINE_MENU_W, est_h, vp);

    let mut panel = ctx_panel(mx, my, LINE_MENU_W as f32, pal);

    if conv.unread > 0 {
        let st = store.clone();
        let cid = conv.id.clone();
        panel = panel.child(ctx_row(
            "line-cctx-read",
            IconKind::CheckDouble,
            "Đánh dấu đã đọc",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_mark_chat_read(st.clone(), cid.clone(), cx);
            },
        ));
    }

    {
        let st = store.clone();
        let cid = conv.id.clone();
        panel = panel.child(ctx_row(
            "line-cctx-pin",
            if conv.pinned { IconKind::PinOff } else { IconKind::Pin },
            if conv.pinned { "Bỏ ghim hội thoại" } else { "Ghim lên đầu" },
            false,
            false,
            conv.pinned,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_toggle_pin_chat(st.clone(), cid.clone(), cx);
            },
        ));
    }

    {
        let st = store.clone();
        let cid = conv.id.clone();
        panel = panel.child(ctx_row(
            "line-cctx-mute",
            if conv.muted { IconKind::Unmute } else { IconKind::Mute },
            if conv.muted { "Bật lại thông báo" } else { "Tắt thông báo" },
            false,
            false,
            conv.muted,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_toggle_mute_chat(st.clone(), cid.clone(), cx);
            },
        ));
    }

    {
        let st = store.clone();
        let rk = format!("line:{}", conv.id);
        let auto_tr = crate::app::translate::is_auto_translate_room(store.read(cx), &rk);
        panel = panel.child(ctx_row(
            "line-cctx-auto-translate",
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
                close_line_menus(&st, cx);
                crate::app::translate::toggle_auto_translate_room(st.clone(), rk.clone(), cx);
            },
        ));
    }

    panel = panel.child(ctx_sep(pal));

    {
        let st = store.clone();
        let cid = conv.id.clone();
        panel = panel.child(ctx_row(
            "line-cctx-album",
            IconKind::Image,
            "Mở Album ảnh",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_select_chat(st.clone(), cid.clone(), cx);
                line_actions::line_open_albums(st.clone(), false, cx);
            },
        ));
    }

    {
        let st = store.clone();
        let cid = conv.id.clone();
        panel = panel.child(ctx_row(
            "line-cctx-media",
            IconKind::Folder,
            "Mở Kho Media",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_select_chat(st.clone(), cid.clone(), cx);
                line_actions::line_open_media_gallery(st.clone(), "all".into(), cx);
            },
        ));
    }

    if conv.is_group {
        let st = store.clone();
        let cid = conv.id.clone();
        panel = panel.child(ctx_row(
            "line-cctx-members",
            IconKind::Users,
            "Xem thành viên nhóm",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_select_chat(st.clone(), cid.clone(), cx);
                line_actions::line_open_group_members(st.clone(), cx);
            },
        ));
    }

    panel = panel.child(ctx_sep(pal));

    {
        let st = store.clone();
        let cid = conv.id.clone();
        panel = panel.child(ctx_row(
            "line-cctx-hide",
            IconKind::EyeOff,
            "Ẩn hội thoại",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_hide_chat(st.clone(), cid.clone(), cx);
            },
        ));
    }

    {
        let st = store.clone();
        let cid = conv.id.clone();
        panel = panel.child(ctx_row(
            "line-cctx-clear",
            IconKind::Trash,
            "Xoá lịch sử trên máy",
            true,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_clear_chat_local(st.clone(), cid.clone(), cx);
            },
        ));
    }

    let st_bg = store.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .child(popover_backdrop("line-conv-menu-bg", move |_, cx| {
                close_line_menus(&st_bg, cx);
            }))
            .child(panel.with_animation(
                "line-conv-menu-enter",
                Animation::new(Duration::from_millis(135)).with_easing(gpui::ease_out_quint()),
                |el, d| el.opacity(0.25 + 0.75 * d).mt(px((1.0 - d) * 4.0)),
            ))
            .into_any_element(),
    )
}

/// Lớp 3: Menu chuột phải trên Ảnh / Video trong Album & Kho Media LINE.
pub fn render_line_media_menu(
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let (pal, target, raw_x, raw_y, vp) = {
        let s = store.read(cx);
        let (t, x, y) = s.line_media_menu.clone()?;
        (palette(&s.shell_settings.theme), t, x, y, live_viewport(s, window))
    };

    let is_video = match &target {
        LineMediaMenuTarget::ChatMessage { is_video, .. } => *is_video,
        LineMediaMenuTarget::AlbumPhoto { photo } => photo.is_video,
    };
    let est_h = menu_h(if is_video { 2 } else { 4 }, 0);
    let (mx, my) = clamp_popover_pos(raw_x + 4.0, raw_y + 4.0, LINE_MENU_W, est_h, vp);
    let mut panel = ctx_panel(mx, my, LINE_MENU_W as f32, pal);

    // 1. Xem phóng to (Lightbox) hoặc Phát Video
    {
        let st = store.clone();
        let tgt = target.clone();
        panel = panel.child(ctx_row(
            "line-medctx-open",
            if is_video { IconKind::Video } else { IconKind::Eye },
            if is_video { "Phát Video" } else { "Xem phóng to" },
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                match tgt.clone() {
                    LineMediaMenuTarget::ChatMessage {
                        msg_id,
                        media_url,
                        is_video,
                    } => {
                        if is_video {
                            line_actions::line_play_video(st.clone(), msg_id, media_url, cx);
                        } else {
                            line_actions::line_open_message_image_full(
                                st.clone(),
                                msg_id,
                                media_url,
                                cx,
                            );
                        }
                    }
                    LineMediaMenuTarget::AlbumPhoto { photo } => {
                        if photo.is_video {
                            line_actions::line_play_album_video(st.clone(), photo, cx);
                        } else {
                            line_actions::line_open_album_photo_lightbox(
                                st.clone(),
                                photo.oid,
                                cx,
                            );
                        }
                    }
                }
            },
        ));
    }

    // 2. Sao chép ảnh vào Clipboard (với ảnh)
    if !is_video {
        let st = store.clone();
        let tgt = target.clone();
        panel = panel.child(ctx_row(
            "line-medctx-copy",
            IconKind::Copy,
            "Sao chép ảnh",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_copy_image_to_clipboard(st.clone(), tgt.clone(), cx);
            },
        ));
    }

    // 3. Lưu thành .jpg / .mp4
    {
        let st = store.clone();
        let tgt = target.clone();
        panel = panel.child(ctx_row(
            "line-medctx-save",
            IconKind::Download,
            if is_video { "Lưu video (.mp4)…" } else { "Lưu ảnh (.jpg)…" },
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                match tgt.clone() {
                    LineMediaMenuTarget::ChatMessage {
                        msg_id,
                        media_url,
                        is_video,
                    } => {
                        if is_video {
                            line_actions::line_save_video_mp4(st.clone(), msg_id, media_url, cx);
                        } else {
                            line_actions::line_download_message_image(
                                st.clone(),
                                msg_id,
                                media_url,
                                cx,
                            );
                        }
                    }
                    LineMediaMenuTarget::AlbumPhoto { photo } => {
                        if photo.is_video {
                            line_actions::line_play_album_video(st.clone(), photo, cx);
                        } else {
                            line_actions::line_save_album_photo(st.clone(), photo, cx);
                        }
                    }
                }
            },
        ));
    }

    // 4. Chọn nhiều ảnh (chỉ cho ảnh từ tin nhắn trong Kho Media)
    if let LineMediaMenuTarget::ChatMessage {
        ref msg_id,
        is_video: false,
        ..
    } = target
    {
        let st = store.clone();
        let mid_sel = msg_id.clone();
        panel = panel.child(ctx_row(
            "line-medctx-sel",
            IconKind::CheckSquare,
            "Chọn để tải nhiều (.jpg)",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_toggle_select_img(st.clone(), mid_sel.clone(), cx);
            },
        ));
    }

    // 5. Xoá ảnh/video khỏi Album LINE (chỉ khi chuột phải trong Album)
    if let LineMediaMenuTarget::AlbumPhoto { photo } = target {
        let st = store.clone();
        let ph = photo.clone();
        panel = panel.child(ctx_sep(pal));
        panel = panel.child(ctx_row(
            "line-medctx-del-alb-photo",
            IconKind::Trash,
            "Xoá khỏi Album LINE",
            true,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_delete_album_photo(st.clone(), ph.clone(), cx);
            },
        ));
    }

    let st_bg = store.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .child(popover_backdrop("line-med-menu-bg", move |_, cx| {
                close_line_menus(&st_bg, cx);
            }))
            .child(panel.with_animation(
                "line-med-menu-enter",
                Animation::new(Duration::from_millis(135)).with_easing(gpui::ease_out_quint()),
                |el, d| el.opacity(0.25 + 0.75 * d).mt(px((1.0 - d) * 4.0)),
            ))
            .into_any_element(),
    )
}

/// Lớp 4: Menu ba chấm (`⋮`) góc trên-phải Header khung chat chuẩn LINE PC.
/// Gom gọn toàn bộ thao tác phòng chat không chồng chéo:
/// Tắt/Bật thông báo · Thành viên nhóm · Album · Ảnh & Video · Tệp · Liên kết · Lưu hội thoại (.txt)
/// · Ghim · Ẩn · Xoá lịch sử trên máy · Trạng thái bảo mật Letter Sealing (E2EE).
pub fn render_line_header_menu(
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let (pal, conv, raw_x, raw_y, vp, has_e2ee) = {
        let s = store.read(cx);
        let (x, y) = s.line_header_menu?;
        let cid = s.line_active_chat.as_deref()?;
        let c = s.line_conversations.iter().find(|c| c.id == cid)?.clone();
        (
            palette(&s.shell_settings.theme),
            c,
            x,
            y,
            live_viewport(s, window),
            s.line_has_e2ee_keys,
        )
    };

    let menu_w = 248.0;
    let items = 10 + if conv.is_group { 4 } else { 0 };
    let est_h = menu_h(items, 4) + 46.0;
    let (mx, my) = clamp_popover_pos(raw_x - menu_w + 18.0, raw_y + 12.0, menu_w, est_h, vp);

    let mut panel = ctx_panel(mx, my, menu_w as f32, pal);

    // 1. Tắt / Bật thông báo phòng này
    {
        let st = store.clone();
        let cid = conv.id.clone();
        panel = panel.child(ctx_row(
            "line-hctx-mute",
            if conv.muted { IconKind::Unmute } else { IconKind::Mute },
            if conv.muted {
                "Bật lại thông báo"
            } else {
                "Tắt thông báo phòng này"
            },
            false,
            false,
            conv.muted,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_toggle_mute_chat(st.clone(), cid.clone(), cx);
            },
        ));
    }

    // 1b. Tự động dịch phòng này
    {
        let st = store.clone();
        let rk = format!("line:{}", conv.id);
        let auto_tr = crate::app::translate::is_auto_translate_room(store.read(cx), &rk);
        panel = panel.child(ctx_row(
            "line-hctx-auto-translate",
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
                close_line_menus(&st, cx);
                crate::app::translate::toggle_auto_translate_room(st.clone(), rk.clone(), cx);
            },
        ));
    }

    // 2. Quản trị nhóm (chỉ hiện trong phòng nhóm LINE)
    if conv.is_group {
        let st = store.clone();
        panel = panel.child(ctx_row(
            "line-hctx-members",
            IconKind::Users,
            "Thành viên nhóm",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_open_group_members(st.clone(), cx);
            },
        ));

        let st_inv = store.clone();
        panel = panel.child(ctx_row(
            "line-hctx-invite",
            IconKind::UserPlus,
            "Mời thành viên vào nhóm…",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st_inv, cx);
                let need_sync = st_inv.read(cx).line_contacts.is_empty();
                st_inv.update(cx, |s, cx| {
                    s.line_invite_modal_open = true;
                    cx.notify();
                });
                if need_sync {
                    line_actions::line_sync_contacts(st_inv.clone(), cx);
                }
            },
        ));

        let st_ren = store.clone();
        let cid_ren = conv.id.clone();
        let name_ren = conv.name.clone();
        panel = panel.child(ctx_row(
            "line-hctx-rename-group",
            IconKind::Edit,
            "Đổi tên nhóm…",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st_ren, cx);
                st_ren.update(cx, |s, cx| {
                    s.line_rename_group_modal = Some((cid_ren.clone(), name_ren.clone()));
                    cx.notify();
                });
            },
        ));
    }

    panel = panel.child(ctx_sep(pal));

    // 3. Album ảnh
    {
        let st = store.clone();
        panel = panel.child(ctx_row(
            "line-hctx-albums",
            IconKind::Image,
            "Album ảnh",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_open_albums(st.clone(), false, cx);
            },
        ));
    }

    // 4. Ảnh & Video
    {
        let st = store.clone();
        panel = panel.child(ctx_row(
            "line-hctx-media",
            IconKind::Video,
            "Ảnh & Video",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_open_media_gallery(st.clone(), "media".into(), cx);
            },
        ));
    }

    // 5. Tệp đính kèm
    {
        let st = store.clone();
        panel = panel.child(ctx_row(
            "line-hctx-files",
            IconKind::Paperclip,
            "Tệp đính kèm",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_open_media_gallery(st.clone(), "file".into(), cx);
            },
        ));
    }

    // 6. Liên kết đã chia sẻ
    {
        let st = store.clone();
        panel = panel.child(ctx_row(
            "line-hctx-links",
            IconKind::ExternalLink,
            "Liên kết đã chia sẻ",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_open_media_gallery(st.clone(), "link".into(), cx);
            },
        ));
    }

    panel = panel.child(ctx_sep(pal));

    // 7. Lưu lịch sử hội thoại ra tệp .txt (Save chat)
    {
        let st = store.clone();
        panel = panel.child(ctx_row(
            "line-hctx-save-chat",
            IconKind::Download,
            "Lưu lịch sử hội thoại (.txt)…",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_export_chat_txt(st.clone(), cx);
            },
        ));
    }

    panel = panel.child(ctx_sep(pal));

    // 8. Ghim / Bỏ ghim hội thoại
    {
        let st = store.clone();
        let cid = conv.id.clone();
        panel = panel.child(ctx_row(
            "line-hctx-pin",
            if conv.pinned { IconKind::PinOff } else { IconKind::Pin },
            if conv.pinned {
                "Bỏ ghim hội thoại"
            } else {
                "Ghim lên đầu danh sách"
            },
            false,
            false,
            conv.pinned,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_toggle_pin_chat(st.clone(), cid.clone(), cx);
            },
        ));
    }

    // 9. Ẩn hội thoại
    {
        let st = store.clone();
        let cid = conv.id.clone();
        panel = panel.child(ctx_row(
            "line-hctx-hide",
            IconKind::EyeOff,
            "Ẩn hội thoại",
            false,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_hide_chat(st.clone(), cid.clone(), cx);
            },
        ));
    }

    // 10. Xoá lịch sử trên máy
    {
        let st = store.clone();
        let cid = conv.id.clone();
        panel = panel.child(ctx_row(
            "line-hctx-clear",
            IconKind::Trash,
            "Xoá lịch sử trên máy",
            true,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st, cx);
                line_actions::line_clear_chat_local(st.clone(), cid.clone(), cx);
            },
        ));
    }

    // 11. Rời khỏi nhóm LINE (có xác nhận)
    if conv.is_group {
        let st_lv = store.clone();
        let cid_lv = conv.id.clone();
        let name_lv = conv.name.clone();
        panel = panel.child(ctx_row(
            "line-hctx-leave-group",
            IconKind::Logout,
            "Rời khỏi nhóm…",
            true,
            false,
            false,
            pal,
            None,
            move |_, cx| {
                close_line_menus(&st_lv, cx);
                st_lv.update(cx, |s, cx| {
                    s.line_leave_confirm = Some((cid_lv.clone(), name_lv.clone()));
                    cx.notify();
                });
            },
        ));
    }

    panel = panel.child(ctx_sep(pal));

    // Chân menu: Trạng thái bảo mật Letter Sealing (E2EE) chuẩn Ảnh 3 LINE PC
    let st_e2ee = store.clone();
    panel = panel.child(
        div()
            .id("line-hctx-e2ee-footer")
            .w_full()
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(8.0))
            .flex()
            .items_start()
            .gap(px(8.0))
            .when(!has_e2ee, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        close_line_menus(&st_e2ee, cx);
                        line_actions::line_resync_e2ee_qr(st_e2ee.clone(), cx);
                    })
            })
            .child(div().pt(px(1.5)).child(icon(
                if has_e2ee { IconKind::Lock } else { IconKind::Unlock },
                13.5,
                if has_e2ee {
                    pal.muted
                } else {
                    gpui::rgb(0xD97706).into()
                },
            )))
            .child(
                div()
                    .flex_1()
                    .text_size(px(11.0))
                    .line_height(px(15.0))
                    .text_color(if has_e2ee {
                        pal.muted
                    } else {
                        gpui::rgb(0xD97706).into()
                    })
                    .child(if has_e2ee {
                        "Phòng chat được bảo vệ bởi Letter Sealing (E2EE)"
                    } else {
                        "Chưa đồng bộ khoá E2EE · Bấm để quét QR đồng bộ ngay"
                    }),
            ),
    );

    let st_bg = store.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .child(popover_backdrop("line-hdr-menu-bg", move |_, cx| {
                close_line_menus(&st_bg, cx);
            }))
            .child(panel.with_animation(
                "line-hdr-menu-enter",
                Animation::new(Duration::from_millis(135)).with_easing(gpui::ease_out_quint()),
                |el, d| el.opacity(0.25 + 0.75 * d).mt(px((1.0 - d) * 4.0)),
            ))
            .into_any_element(),
    )
}
