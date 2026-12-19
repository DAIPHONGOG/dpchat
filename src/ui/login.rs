//! Màn hình đăng nhập QR thuần GPUI (400×640).
//!
//! Giao diện đăng nhập mã QR trên GPUI:
//! - Thương hiệu DPChat (`media_cache::dpchat_logo()`) + tiêu đề & mô tả song ngữ.
//! - Hiển thị mã QR giải mã trực tiếp từ `data:image/png;base64,...` qua `media_cache::request_image`.
//! - Khung xem trước tài khoản khi người dùng đã quét mã trên điện thoại (`qr_avatar` + `qr_name`).
//! - Trạng thái / thông báo lỗi (`qr_msg` / `qr_err`), nút Huỷ (`cancel_qr`) và Lấy mã mới (`start_qr`).
//! - Chuyển nhanh ngôn ngữ VI / EN ngay trên màn đăng nhập.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, AsyncApp, Entity, FontWeight, ImageSource, ObjectFit, RenderImage, Window,
    div, img, px,
};
use serde_json::json;

use crate::app::{AppEvent, AppStore, line_actions, media_cache, social_actions};
use crate::app::store::PlatformKind;
use crate::i18n::{Lang, t};
use crate::system::SystemManager;
use crate::ui::common::{action_btn, render_avatar};
use crate::ui::icons::{IconKind, icon};
use crate::ui::theme::{hex, hexa, palette};

fn decode_qr_image(
    store: &Entity<AppStore>,
    raw: &str,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let src = if trimmed.starts_with("data:image/") {
        trimmed.to_string()
    } else {
        format!("data:image/png;base64,{trimmed}")
    };
    let (tx, rx) = tokio::sync::oneshot::channel::<String>();
    if let Some(hit) = media_cache::request_image(src, 0, 0, move |key| {
        let _ = tx.send(key);
    }) {
        return Some(hit);
    }
    let weak = store.downgrade();
    cx.spawn(async move |cx: &mut AsyncApp| {
        if let Ok(key) = rx.await {
            let _ = weak.update(cx, |s, cx| {
                s.media_cache_rev = s.media_cache_rev.wrapping_add(1);
                cx.emit(AppEvent::MediaCacheUpdated(key));
                cx.notify();
            });
        }
    })
    .detach();
    None
}

/// Dựng toàn bộ màn hình đăng nhập QR đa nền tảng (Zalo / LINE, 400×640, tự căn giữa khi cửa sổ lớn hơn).
pub fn render_login(store: &Entity<AppStore>, _window: &mut Window, cx: &mut App) -> AnyElement {
    let (
        lang,
        theme_name,
        qr_raw,
        qr_busy,
        qr_name,
        qr_avatar,
        qr_msg,
        qr_err,
        can_return_account,
        active_platform,
        zalo_logged_in,
        line_logged_in,
        line_qr_raw,
        line_qr_busy,
        line_qr_pin,
        line_status_msg,
    ) = {
        let s = store.read(cx);
        (
            s.lang(),
            s.shell_settings.theme.clone(),
            s.qr_image.clone(),
            s.qr_busy,
            s.qr_name.clone(),
            s.qr_avatar.clone(),
            s.qr_msg.clone(),
            s.qr_err,
            s.add_account_return_uid.is_some(),
            s.active_platform,
            s.logged_in,
            s.line_logged_in,
            s.line_qr_png_b64.clone(),
            s.line_qr_busy,
            s.line_qr_pin.clone(),
            s.line_status_msg.clone(),
        )
    };
    let pal = palette(&theme_name);
    // Chỉ hiển thị bộ chuyển đổi Zalo | LINE khi chưa đăng nhập cả 2 nền tảng (và không phải đang thêm acc Zalo)
    let show_platform_switcher = !zalo_logged_in && !line_logged_in && !can_return_account;
    let is_line_mode = show_platform_switcher && active_platform == PlatformKind::Line;

    let has_qr = if is_line_mode {
        line_qr_raw.is_some()
    } else {
        qr_raw.is_some()
    };
    let qr_render_img = if is_line_mode {
        line_qr_raw
            .as_deref()
            .and_then(|raw| decode_qr_image(store, raw, cx))
    } else {
        qr_raw
            .as_deref()
            .and_then(|raw| decode_qr_image(store, raw, cx))
    };
    let logo_img = media_cache::dpchat_logo();

    // Header thương hiệu DPChat + nút đổi ngôn ngữ gọn góc phải.
    let logo_el: AnyElement = if let Some(logo) = logo_img {
        div()
            .size(px(38.0))
            .rounded(px(10.0))
            .overflow_hidden()
            .bg(pal.surface2)
            .flex_shrink_0()
            .child(
                img(ImageSource::Render(logo))
                    .size(px(38.0))
                    .rounded(px(10.0))
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element()
    } else {
        div()
            .size(px(38.0))
            .rounded(px(10.0))
            .bg(pal.accent)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(icon(IconKind::Chat, 20.0, pal.accent_ink))
            .into_any_element()
    };

    let next_lang = if lang == Lang::Vi { "en" } else { "vi" };
    let lang_btn_label = if lang == Lang::Vi { "EN" } else { "VI" };
    let st_lang = store.clone();
    let lang_toggle = div()
        .id("login-lang-toggle")
        .px(px(9.0))
        .py(px(4.0))
        .rounded(px(7.0))
        .bg(pal.surface2)
        .border_1()
        .border_color(pal.border)
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(pal.text2)
        .cursor_pointer()
        .hover(move |s| s.bg(pal.surface3))
        .on_click(move |_, _, cx| {
            let next = SystemManager::update_shell_settings(json!({ "lang": next_lang }));
            st_lang.update(cx, |s, cx| {
                s.shell_settings = next;
                cx.notify();
            });
        })
        .child(lang_btn_label);

    let brand_header = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(11.0))
                .child(logo_el)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .child(
                            div()
                                .text_size(px(19.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text)
                                .child("DPChat"),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(pal.muted)
                                .child(t(
                                    lang,
                                    "Nhắn tin máy tính · thuần Rust",
                                    "Desktop messaging · Pure Rust",
                                )),
                        ),
                ),
        )
        .child(lang_toggle);

    // Thanh chuyển đổi nhanh chế độ đăng nhập: Zalo | LINE (khi chưa có tài khoản nào đăng nhập)
    let platform_switcher: Option<AnyElement> = if show_platform_switcher {
        let st_z = store.clone();
        let st_l = store.clone();
        Some(
            div()
                .w_full()
                .p(px(4.0))
                .rounded(px(12.0))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    div()
                        .id("login-mode-zalo")
                        .flex_1()
                        .py(px(7.5))
                        .rounded(px(9.0))
                        .bg(if !is_line_mode {
                            hex(0x0068ff)
                        } else {
                            gpui::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if !is_line_mode {
                            hex(0xffffff)
                        } else {
                            pal.text2
                        })
                        .cursor_pointer()
                        .hover(move |s| {
                            if !is_line_mode {
                                s
                            } else {
                                s.bg(pal.surface3)
                            }
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            line_actions::switch_platform(st_z.clone(), PlatformKind::Zalo, cx);
                        })
                        .child(t(lang, "Đăng nhập Zalo", "Zalo Login")),
                )
                .child(
                    div()
                        .id("login-mode-line")
                        .flex_1()
                        .py(px(7.5))
                        .rounded(px(9.0))
                        .bg(if is_line_mode {
                            hex(0x06c755)
                        } else {
                            gpui::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if is_line_mode {
                            hex(0xffffff)
                        } else {
                            pal.text2
                        })
                        .cursor_pointer()
                        .hover(move |s| {
                            if is_line_mode {
                                s
                            } else {
                                s.bg(pal.surface3)
                            }
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            line_actions::switch_platform(st_l.clone(), PlatformKind::Line, cx);
                        })
                        .child(t(lang, "Đăng nhập LINE", "LINE Login")),
                )
                .into_any_element(),
        )
    } else {
        None
    };

    // Khung hiển thị mã QR hoặc trạng thái chờ.
    let active_busy = if is_line_mode { line_qr_busy } else { qr_busy };
    let qr_inner: AnyElement = if let Some(qr_img) = qr_render_img {
        let mut qr_stack = div()
            .relative()
            .size(px(224.0))
            .rounded(px(16.0))
            .bg(hex(0xffffff))
            .border_1()
            .border_color(if is_line_mode {
                hexa(0x06c755, 0.55)
            } else {
                pal.border_strong
            })
            .shadow_md()
            .flex()
            .items_center()
            .justify_center()
            .p(px(12.0))
            .child(
                img(ImageSource::Render(qr_img))
                    .size(px(200.0))
                    .object_fit(ObjectFit::Contain),
            );

        if !is_line_mode && (!qr_avatar.is_empty() || !qr_name.is_empty()) {
            let display_name = if qr_name.is_empty() {
                t(lang, "Đã quét mã QR", "QR scanned").to_string()
            } else {
                qr_name.clone()
            };
            qr_stack = qr_stack.child(
                div()
                    .absolute()
                    .bottom(px(8.0))
                    .left(px(8.0))
                    .right(px(8.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(11.0))
                    .bg(pal.glass)
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow_md()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(render_avatar(
                        store,
                        &qr_avatar,
                        &display_name,
                        28.0,
                        false,
                        pal,
                        cx,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(display_name),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(pal.green)
                                    .child(t(
                                        lang,
                                        "Xác nhận trên điện thoại",
                                        "Confirm on your phone",
                                    )),
                            ),
                    )
                    .child(icon(IconKind::Check, 15.0, pal.green)),
            );
        }

        qr_stack.into_any_element()
    } else {
        let placeholder_text = if active_busy {
            if is_line_mode {
                t(lang, "Đang tạo mã QR LINE…", "Generating LINE QR…")
            } else {
                t(lang, "Đang tạo mã QR…", "Generating QR code…")
            }
        } else if is_line_mode {
            t(
                lang,
                "Mã QR LINE sẽ hiện ở đây",
                "LINE QR code will appear here",
            )
        } else {
            t(lang, "Mã QR sẽ hiện ở đây", "QR code will appear here")
        };
        div()
            .size(px(224.0))
            .rounded(px(16.0))
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border_strong)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .px(px(18.0))
            .child(
                div()
                    .size(px(44.0))
                    .rounded_full()
                    .bg(if is_line_mode {
                        hexa(0x06c755, 0.16)
                    } else {
                        pal.accent_soft
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        if active_busy {
                            IconKind::Sync
                        } else {
                            IconKind::Refresh
                        },
                        20.0,
                        if is_line_mode {
                            hex(0x06c755)
                        } else {
                            pal.accent_fg
                        },
                    )),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(pal.muted)
                    .text_center()
                    .child(placeholder_text),
            )
            .into_any_element()
    };

    // Khung mã PIN 6 số xác thực thiết bị / E2EE LINE (chỉ hiện khi điện thoại LINE yêu cầu nhập mã).
    let line_pin_box: Option<AnyElement> = if is_line_mode && !line_qr_pin.trim().is_empty() {
        Some(
            div()
                .w_full()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(11.0))
                .bg(hexa(0x06c755, 0.14))
                .border_1()
                .border_color(hexa(0x06c755, 0.48))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(3.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text2)
                        .child(t(
                            lang,
                            "Nhập mã xác thực 6 số này trên điện thoại LINE:",
                            "Enter this 6-digit verification code on LINE phone:",
                        )),
                )
                .child(
                    div()
                        .text_size(px(24.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(hex(0x06c755))
                        .child(line_qr_pin.clone()),
                )
                .into_any_element(),
        )
    } else {
        None
    };

    // Dòng trạng thái / lỗi.
    let status_text = if is_line_mode {
        if line_status_msg.trim().is_empty() {
            if has_qr {
                t(
                    lang,
                    "Quét mã bằng ứng dụng LINE trên điện thoại",
                    "Scan the QR code with LINE on your phone",
                )
                .to_string()
            } else {
                t(
                    lang,
                    "Bấm \"Lấy mã QR\" để đăng nhập LINE trực tiếp",
                    "Click \"Get QR code\" to sign in to LINE",
                )
                .to_string()
            }
        } else {
            line_status_msg
        }
    } else if qr_msg.trim().is_empty() {
        if has_qr {
            t(
                lang,
                "Quét mã bằng Zalo trên điện thoại",
                "Scan the QR code with Zalo on your phone",
            )
            .to_string()
        } else {
            t(
                lang,
                "Bấm \"Lấy mã QR\" để bắt đầu đăng nhập",
                "Click \"Get QR code\" to sign in",
            )
            .to_string()
        }
    } else {
        qr_msg
    };

    let is_err = !is_line_mode && qr_err;
    let status_el = div()
        .w_full()
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(10.0))
        .bg(if is_err {
            hexa(0xf05d67, if pal.is_dark { 0.14 } else { 0.10 })
        } else {
            pal.surface2
        })
        .border_1()
        .border_color(if is_err {
            hexa(0xf05d67, 0.35)
        } else {
            pal.border
        })
        .text_size(px(12.5))
        .text_color(if is_err { pal.danger } else { pal.text2 })
        .text_center()
        .child(status_text);

    // Hàng nút hành động: Huỷ + Lấy mã QR / Lấy mã mới.
    let mut actions = div()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .w_full();

    if has_qr {
        let st_cancel = store.clone();
        let cancel_btn = if active_busy {
            div()
                .px(px(14.0))
                .py(px(8.0))
                .rounded(px(9.0))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .text_size(px(13.0))
                .text_color(pal.faint)
                .opacity(0.6)
                .child(t(lang, "Huỷ", "Cancel"))
                .into_any_element()
        } else {
            action_btn(
                "login-cancel-qr",
                t(lang, "Huỷ", "Cancel"),
                false,
                false,
                pal,
                move |_, cx| {
                    if is_line_mode {
                        line_actions::line_cancel_qr(st_cancel.clone(), cx);
                    } else {
                        social_actions::cancel_qr(st_cancel.clone(), cx);
                    }
                },
            )
        };
        actions = actions.child(cancel_btn);
    }

    let refresh_label = if active_busy {
        t(lang, "Đang tạo mã…", "Generating…")
    } else if has_qr {
        t(lang, "Lấy mã mới", "New QR code")
    } else {
        t(lang, "Lấy mã QR", "Get QR code")
    };
    let st_start = store.clone();
    let refresh_btn = if active_busy {
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .px(px(16.0))
            .py(px(8.0))
            .rounded(px(9.0))
            .bg(if is_line_mode {
                hex(0x06c755)
            } else {
                pal.accent
            })
            .text_size(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hex(0xffffff))
            .opacity(0.7)
            .child(icon(IconKind::Sync, 14.0, hex(0xffffff)))
            .child(refresh_label)
            .into_any_element()
    } else if is_line_mode {
        div()
            .id("login-refresh-qr-line")
            .px(px(16.0))
            .py(px(8.0))
            .rounded(px(9.0))
            .bg(hex(0x06c755))
            .text_size(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hex(0xffffff))
            .cursor_pointer()
            .hover(|s| s.opacity(0.9))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                line_actions::line_start_qr(st_start.clone(), cx);
            })
            .child(refresh_label)
            .into_any_element()
    } else {
        action_btn(
            "login-refresh-qr",
            refresh_label,
            true,
            false,
            pal,
            move |_, cx| {
                social_actions::start_qr(st_start.clone(), cx);
            },
        )
    };
    actions = actions.child(refresh_btn);

    let hint_el = div()
        .w_full()
        .pt(px(8.0))
        .border_t_1()
        .border_color(pal.border)
        .text_size(px(11.5))
        .line_height(px(17.0))
        .text_color(pal.muted)
        .text_center()
        .child(if is_line_mode {
            t(
                lang,
                "Mở LINE trên điện thoại → biểu tượng quét QR → quét mã này (hỗ trợ đồng bộ khoá E2EE).",
                "Open LINE on your phone → QR scanner icon → scan this code (supports E2EE key sync).",
            )
        } else {
            t(
                lang,
                "Mở Zalo trên điện thoại → biểu tượng quét QR → quét mã này. Nên dùng tài khoản phụ.",
                "Open Zalo on your phone → QR scanner icon → scan this code. Using a secondary account is recommended.",
            )
        });

    div()
        .id("login-screen")
        .size_full()
        .bg(pal.bg)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .p(px(20.0))
        .child(
            div()
                .w_full()
                .max_w(px(368.0))
                .rounded(px(18.0))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.border_strong)
                .shadow_lg()
                .p(px(20.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.0))
                .child(brand_header)
                .when_some(platform_switcher, |el, sw| el.child(sw))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.0))
                        .child(qr_inner)
                        .when_some(line_pin_box, |el, p| el.child(p))
                        .child(status_el)
                        .child(actions)
                        .when(can_return_account, |el| {
                            let st_ret = store.clone();
                            el.child(
                                div()
                                    .id("login-return-prev-account")
                                    .px(px(14.0))
                                    .py(px(7.0))
                                    .rounded(px(9.0))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text2)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        social_actions::cancel_add_account_now(st_ret.clone(), cx);
                                    })
                                    .child(t(
                                        lang,
                                        "← Quay lại tài khoản trước",
                                        "← Return to previous account",
                                    )),
                            )
                        }),
                )
                .child(hint_el),
        )
        .into_any_element()
}
