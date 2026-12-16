//! Giao diện LINE cá nhân Native GPUI kết nối TRỰC TIẾP (hoạt động từ bất cứ đâu giống Zalo):
//! - Khi chưa đăng nhập: màn hình quét QR LINE trực tiếp + hiển thị mã PIN 6 số E2EE.
//! - Khi đã đăng nhập: 2 cột Danh sách hội thoại LINE + Khung chat LINE.

use base64::Engine as _;
use gpui::prelude::*;
use gpui::{
    div, img, px, AnyElement, Context, Entity, FontWeight, ImageSource, ObjectFit, Render,
    SharedString, Subscription, Window,
};
use gpui_component::input::{Input, InputEvent, InputState};

use crate::app::line_actions;
use crate::app::store::AppStore;
use crate::ui::icons::{icon, IconKind};
use crate::ui::theme::{hexa, palette};

const LINE_GREEN: u32 = 0x06C755;

pub struct LineWorkspaceView {
    store: Entity<AppStore>,
    draft_input: Entity<InputState>,
    qr_cache_b64: String,
    qr_cache_img: Option<std::sync::Arc<gpui::RenderImage>>,
    _subs: Vec<Subscription>,
}

impl LineWorkspaceView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let draft_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Nhập tin nhắn LINE… (Enter để gửi)")
        });

        let mut subs = Vec::new();
        subs.push(cx.observe(&store, |_, _, cx| cx.notify()));

        let st_send = store.clone();
        subs.push(cx.subscribe_in(
            &draft_input,
            window,
            move |_this, input, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { secondary: false, .. }) {
                    let txt = input.read(cx).value().to_string();
                    if !txt.trim().is_empty() {
                        input.update(cx, |i, cx| i.set_value(String::new(), window, cx));
                        line_actions::line_send_text(st_send.clone(), txt, cx);
                    }
                }
            },
        ));

        Self {
            store,
            draft_input,
            qr_cache_b64: String::new(),
            qr_cache_img: None,
            _subs: subs,
        }
    }

    fn decode_qr_image(&mut self, b64: &str) -> Option<std::sync::Arc<gpui::RenderImage>> {
        if self.qr_cache_b64 == b64 && self.qr_cache_img.is_some() {
            return self.qr_cache_img.clone();
        }
        let raw = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
        let dyn_img = image::load_from_memory(&raw).ok()?;
        let mut rgba = dyn_img.to_rgba8();
        for px_chunk in rgba.chunks_exact_mut(4) {
            px_chunk.swap(0, 2);
        }
        let frame = image::Frame::new(rgba);
        let render_img = std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![frame]));
        self.qr_cache_b64 = b64.to_string();
        self.qr_cache_img = Some(render_img.clone());
        Some(render_img)
    }

    fn render_login_screen(
        &mut self,
        status_msg: String,
        qr_b64: Option<String>,
        qr_pin: String,
        qr_busy: bool,
        pal: crate::ui::theme::Palette,
    ) -> AnyElement {
        let st_qr = self.store.clone();
        let has_qr = qr_b64.is_some();
        let qr_render = qr_b64.as_deref().and_then(|b| self.decode_qr_image(b));

        let mut card = div()
            .w(px(440.0))
            .p(px(26.0))
            .rounded(px(16.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border_strong)
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.0))
            .child(
                div()
                    .size(px(56.0))
                    .rounded(px(16.0))
                    .bg(gpui::rgb(LINE_GREEN))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(16.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(gpui::rgb(0xffffff))
                    .child("LINE"),
            )
            .child(
                div()
                    .text_size(px(18.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text)
                    .child("Đăng nhập LINE Cá Nhân"),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(pal.muted)
                    .child("Kết nối trực tiếp máy chủ LINE · Hoạt động từ bất cứ đâu giống Zalo"),
            )
            .child(
                div()
                    .px(px(10.0))
                    .py(px(5.5))
                    .rounded(px(8.0))
                    .bg(hexa(LINE_GREEN, 0.14))
                    .text_size(px(12.0))
                    .text_color(gpui::rgb(LINE_GREEN))
                    .child(if status_msg.is_empty() {
                        "Bấm Tạo mã QR rồi quét bằng app LINE trên điện thoại".to_string()
                    } else {
                        status_msg
                    }),
            );

        if let Some(qr_img) = qr_render {
            card = card.child(
                div()
                    .p(px(10.0))
                    .rounded(px(12.0))
                    .bg(gpui::rgb(0xffffff))
                    .border_1()
                    .border_color(pal.border)
                    .child(
                        img(ImageSource::Render(qr_img))
                            .size(px(216.0))
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        }

        if !qr_pin.is_empty() {
            card = card.child(
                div()
                    .w_full()
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .bg(hexa(LINE_GREEN, 0.15))
                    .border_1()
                    .border_color(gpui::rgb(LINE_GREEN))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(pal.text)
                            .child("Nhập mã 6 số này vào app LINE trên điện thoại:"),
                    )
                    .child(
                        div()
                            .text_size(px(28.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(gpui::rgb(LINE_GREEN))
                            .child(qr_pin),
                    ),
            );
        }

        card = card.child(
            div()
                .id("line-btn-qr-start")
                .px(px(18.0))
                .py(px(9.5))
                .rounded(px(10.0))
                .bg(gpui::rgb(LINE_GREEN))
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(gpui::rgb(0xffffff))
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    line_actions::line_start_qr(st_qr.clone(), cx);
                })
                .child(if qr_busy {
                    "Đang tạo mã QR…"
                } else if has_qr {
                    "Tạo mã QR mới"
                } else {
                    "Tạo mã QR đăng nhập LINE"
                }),
        );

        div()
            .flex_1()
            .h_full()
            .bg(pal.chat_bg)
            .flex()
            .items_center()
            .justify_center()
            .child(card)
            .into_any_element()
    }
}

impl Render for LineWorkspaceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            pal,
            logged_in,
            profile,
            status_msg,
            qr_b64,
            qr_pin,
            qr_busy,
            convs,
            active_chat,
            msgs,
            album_open,
            album_loading,
            album_all_mode,
            albums,
            active_album,
            album_photos,
            album_thumbs,
            album_downloading,
            has_e2ee_keys,
            media_thumbs,
            video_loading,
            selected_imgs,
        ) = {
            let s = self.store.read(cx);
            (
                palette(&s.shell_settings.theme),
                s.line_logged_in,
                s.line_profile.clone(),
                s.line_status_msg.clone(),
                s.line_qr_png_b64.clone(),
                s.line_qr_pin.clone(),
                s.line_qr_busy,
                s.line_conversations.clone(),
                s.line_active_chat.clone(),
                s.line_messages.clone(),
                s.line_album_open,
                s.line_album_loading,
                s.line_album_all_mode,
                s.line_albums.clone(),
                s.line_active_album.clone(),
                s.line_album_photos.clone(),
                s.line_album_thumbs.clone(),
                s.line_album_downloading,
                s.line_has_e2ee_keys,
                s.line_media_thumbs.clone(),
                s.line_video_loading.clone(),
                s.line_selected_imgs.clone(),
            )
        };

        if !logged_in {
            return self.render_login_screen(status_msg, qr_b64, qr_pin, qr_busy, pal);
        }

        let my_name = profile
            .as_ref()
            .map(|p| p.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "LINE".to_string());

        let st_refresh = self.store.clone();
        let st_albums_all = self.store.clone();
        let st_resync_e2ee = self.store.clone();
        let st_logout = self.store.clone();

        // --- Cột trái: Danh sách hội thoại LINE ---
        let mut conv_list = div()
            .id("line-conv-scroll")
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(6.0))
            .gap(px(3.0));

        if convs.is_empty() {
            conv_list = conv_list.child(
                div()
                    .p(px(18.0))
                    .text_size(px(12.5))
                    .text_color(pal.muted)
                    .child("Chưa có hội thoại LINE nào. Bấm Làm mới để đồng bộ trực tiếp."),
            );
        } else {
            for (idx, c) in convs.iter().enumerate() {
                let is_active = active_chat.as_deref() == Some(c.id.as_str());
                let st_sel = self.store.clone();
                let cid = c.id.clone();
                let initial = c
                    .name
                    .chars()
                    .next()
                    .unwrap_or('L')
                    .to_uppercase()
                    .to_string();
                let av_path = media_thumbs.get(&format!("av:{}", c.id)).cloned();
                let av_el: AnyElement = if let Some(p) = av_path {
                    div()
                        .size(px(38.0))
                        .rounded_full()
                        .flex_shrink_0()
                        .overflow_hidden()
                        .child(
                            img(ImageSource::from(p))
                                .size(px(38.0))
                                .object_fit(ObjectFit::Cover),
                        )
                        .into_any_element()
                } else {
                    div()
                        .size(px(38.0))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(gpui::rgb(LINE_GREEN))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(gpui::rgb(0xffffff))
                        .child(initial)
                        .into_any_element()
                };
                conv_list = conv_list.child(
                    div()
                        .id(SharedString::from(format!("line-conv-{idx}")))
                        .w_full()
                        .px(px(10.0))
                        .py(px(9.0))
                        .rounded(px(10.0))
                        .bg(if is_active {
                            hexa(LINE_GREEN, 0.14)
                        } else {
                            gpui::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.hover_subtle))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            line_actions::line_select_chat(st_sel.clone(), cid.clone(), cx);
                        })
                        .child(av_el)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(c.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child(if c.last_text.is_empty() {
                                            "Nhấn để xem tin nhắn".to_string()
                                        } else {
                                            c.last_text.clone()
                                        }),
                                ),
                        )
                        .when(c.unread > 0, |el| {
                            el.child(
                                div()
                                    .px(px(6.0))
                                    .py(px(1.5))
                                    .rounded_full()
                                    .bg(gpui::rgb(LINE_GREEN))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(gpui::rgb(0xffffff))
                                    .child(format!("{}", c.unread.min(99))),
                            )
                        }),
                );
            }
        }

        let left_pane = div()
            .w(px(292.0))
            .h_full()
            .flex_shrink_0()
            .bg(pal.surface)
            .border_r_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(14.0))
                    .py(px(12.0))
                    .border_b_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(6.0))
                                    .bg(gpui::rgb(LINE_GREEN))
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(gpui::rgb(0xffffff))
                                    .child("LINE"),
                            )
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(my_name),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("line-albums-all-btn")
                                    .px(px(7.0))
                                    .h(px(28.0))
                                    .rounded(px(7.0))
                                    .bg(if album_open {
                                        hexa(LINE_GREEN, 0.16)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_open_albums(
                                            st_albums_all.clone(),
                                            true,
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Image, 14.0, gpui::rgb(LINE_GREEN).into()))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text)
                                            .child("Album"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("line-refresh-btn")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_sync_conversations(
                                            st_refresh.clone(),
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Refresh, 15.0, pal.muted)),
                            )
                            .child(
                                div()
                                    .id("line-logout-btn")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_logout(st_logout.clone(), cx);
                                    })
                                    .child(icon(IconKind::Logout, 15.0, pal.muted)),
                            ),
                    ),
            )
            .when(!has_e2ee_keys, |el| {
                el.child(
                    div()
                        .mx(px(8.0))
                        .mt(px(8.0))
                        .p(px(9.0))
                        .rounded(px(9.0))
                        .bg(hexa(0xF59E0B, 0.14))
                        .border_1()
                        .border_color(hexa(0xF59E0B, 0.45))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(pal.text)
                                .child("Chưa có khoá giải mã E2EE (quét lại QR 1 lần để đọc & gửi tin nhắn mã hoá)."),
                        )
                        .child(
                            div()
                                .id("line-btn-resync-e2ee")
                                .px(px(9.0))
                                .py(px(4.5))
                                .rounded(px(7.0))
                                .bg(gpui::rgb(LINE_GREEN))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(gpui::rgb(0xffffff))
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_resync_e2ee_qr(st_resync_e2ee.clone(), cx);
                                })
                                .child("Đồng bộ khoá E2EE (Quét QR)"),
                        ),
                )
            })
            .child(conv_list);

        // --- Cột phải: Khung chat LINE ---
        let active_title = active_chat
            .as_ref()
            .and_then(|cid| convs.iter().find(|c| &c.id == cid).map(|c| c.name.clone()))
            .unwrap_or_default();

        let right_pane: AnyElement = if album_open {
            let st_close_alb = self.store.clone();
            let st_tab_chat = self.store.clone();
            let st_tab_all = self.store.clone();
            let st_back = self.store.clone();
            let st_dl_all = self.store.clone();

            let header_bar = if let Some(ref alb) = active_album {
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .bg(pal.surface)
                    .border_b_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("line-alb-back-btn")
                                    .px(px(8.0))
                                    .py(px(4.5))
                                    .rounded(px(7.0))
                                    .bg(pal.hover_subtle)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(12.0))
                                    .text_color(pal.text)
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_back_to_album_list(
                                            st_back.clone(),
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::ChevronLeft, 14.0, pal.text))
                                    .child("Danh sách Album"),
                            )
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text)
                                    .child(format!(
                                        "{} ({} ảnh)",
                                        alb.title,
                                        album_photos.len().max(alb.photo_count)
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("line-alb-dl-all-btn")
                                    .px(px(11.0))
                                    .py(px(5.5))
                                    .rounded(px(8.0))
                                    .bg(gpui::rgb(LINE_GREEN))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(gpui::rgb(0xffffff))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .hover(|s| s.opacity(0.9))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_download_album_all(
                                            st_dl_all.clone(),
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Download, 13.5, hexa(0xffffff, 1.0)))
                                    .child(if album_downloading {
                                        "Đang tải…"
                                    } else {
                                        "Tải cả Album (.jpg)"
                                    }),
                            )
                            .child(
                                div()
                                    .id("line-alb-close-btn")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_close_albums(st_close_alb.clone(), cx);
                                    })
                                    .child(icon(IconKind::Close, 15.0, pal.muted)),
                            ),
                    )
            } else {
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .bg(pal.surface)
                    .border_b_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(14.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text)
                                    .child(format!("Album ảnh LINE ({})", albums.len())),
                            )
                            .when(active_chat.is_some(), |el| {
                                el.child(
                                    div()
                                        .id("line-alb-tab-chat")
                                        .px(px(9.0))
                                        .py(px(4.0))
                                        .rounded(px(7.0))
                                        .bg(if !album_all_mode {
                                            hexa(LINE_GREEN, 0.16)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .text_size(px(12.0))
                                        .text_color(if !album_all_mode {
                                            hexa(LINE_GREEN, 1.0)
                                        } else {
                                            pal.muted
                                        })
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_open_albums(
                                                st_tab_chat.clone(),
                                                false,
                                                cx,
                                            );
                                        })
                                        .child("Phòng đang mở"),
                                )
                            })
                            .child(
                                div()
                                    .id("line-alb-tab-all")
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(7.0))
                                    .bg(if album_all_mode {
                                        hexa(LINE_GREEN, 0.16)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .text_size(px(12.0))
                                    .text_color(if album_all_mode {
                                        hexa(LINE_GREEN, 1.0)
                                    } else {
                                        pal.muted
                                    })
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_open_albums(st_tab_all.clone(), true, cx);
                                    })
                                    .child("Tất cả Album"),
                            ),
                    )
                    .child(
                        div()
                            .id("line-alb-close-root")
                            .size(px(28.0))
                            .rounded(px(7.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_close_albums(st_close_alb.clone(), cx);
                            })
                            .child(icon(IconKind::Close, 15.0, pal.muted)),
                    )
            };

            let mut body_scroll = div()
                .id("line-alb-body-scroll")
                .flex_1()
                .overflow_y_scroll()
                .p(px(16.0))
                .flex()
                .flex_wrap()
                .content_start()
                .gap(px(12.0));

            if album_loading {
                body_scroll = body_scroll.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(pal.muted)
                        .child("Đang tải dữ liệu Album ảnh từ máy chủ LINE…"),
                );
            } else if active_album.is_some() {
                if album_photos.is_empty() {
                    body_scroll = body_scroll.child(
                        div()
                            .text_size(px(13.0))
                            .text_color(pal.muted)
                            .child("Album này chưa có ảnh nào."),
                    );
                } else {
                    for (idx, p) in album_photos.iter().enumerate() {
                        let st_save = self.store.clone();
                        let p_save = p.clone();
                        let thumb_opt = album_thumbs.get(&p.oid).cloned();
                        let preview_el: AnyElement = if let Some(path) = thumb_opt.clone() {
                            let open_p = path.to_string_lossy().to_string();
                            div()
                                .id(SharedString::from(format!("line-alb-img-open-{idx}")))
                                .size(px(148.0))
                                .rounded(px(8.0))
                                .overflow_hidden()
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    crate::app::open_local(&open_p);
                                })
                                .child(
                                    img(ImageSource::from(path))
                                        .size(px(148.0))
                                        .object_fit(ObjectFit::Cover),
                                )
                                .into_any_element()
                        } else {
                            div()
                                .size(px(148.0))
                                .rounded(px(8.0))
                                .bg(pal.hover_subtle)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.5))
                                .text_color(pal.muted)
                                .child(if p.is_video { "Video" } else { "Đang tải ảnh…" })
                                .into_any_element()
                        };

                        body_scroll = body_scroll.child(
                            div()
                                .w(px(164.0))
                                .p(px(8.0))
                                .rounded(px(10.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(preview_el)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(pal.muted)
                                                .child(if p.width > 0 && p.height > 0 {
                                                    format!("{}×{}", p.width, p.height)
                                                } else {
                                                    format!("#{}", idx + 1)
                                                }),
                                        )
                                        .when(!p.is_video, |el| {
                                            el.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "line-alb-save-{idx}"
                                                    )))
                                                    .px(px(7.0))
                                                    .py(px(3.0))
                                                    .rounded(px(6.0))
                                                    .bg(hexa(LINE_GREEN, 0.14))
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(hexa(LINE_GREEN, 1.0))
                                                    .cursor_pointer()
                                                    .on_click(move |_, _, cx| {
                                                        cx.stop_propagation();
                                                        line_actions::line_save_album_photo(
                                                            st_save.clone(),
                                                            p_save.clone(),
                                                            cx,
                                                        );
                                                    })
                                                    .child("Lưu .jpg"),
                                            )
                                        }),
                                ),
                        );
                    }
                }
            } else if albums.is_empty() {
                body_scroll = body_scroll.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(pal.muted)
                        .child("Không có Album ảnh nào trong phạm vi đã chọn."),
                );
            } else {
                for (idx, a) in albums.iter().enumerate() {
                    let st_open = self.store.clone();
                    let a_open = a.clone();
                    let chat_label = convs
                        .iter()
                        .find(|c| c.id == a.chat_id)
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| "Nhóm / Chat LINE".to_string());
                    body_scroll = body_scroll.child(
                        div()
                            .id(SharedString::from(format!("line-alb-card-{idx}")))
                            .w(px(210.0))
                            .p(px(12.0))
                            .rounded(px(12.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .hover(move |s| s.border_color(hexa(LINE_GREEN, 0.8)))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_select_album(st_open.clone(), a_open.clone(), cx);
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(icon(IconKind::Image, 18.0, hexa(LINE_GREEN, 1.0)))
                                    .child(
                                        div()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded_full()
                                            .bg(hexa(LINE_GREEN, 0.14))
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(hexa(LINE_GREEN, 1.0))
                                            .child(format!("{} ảnh", a.photo_count)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(a.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(chat_label),
                            ),
                    );
                }
            }

            div()
                .flex_1()
                .h_full()
                .bg(pal.chat_bg)
                .flex()
                .flex_col()
                .child(header_bar)
                .child(body_scroll)
                .into_any_element()
        } else if active_chat.is_none() {
            div()
                .flex_1()
                .h_full()
                .bg(pal.chat_bg)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(icon(IconKind::Chat, 34.0, pal.muted))
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(pal.muted)
                        .child("Chọn một hội thoại LINE bên trái để bắt đầu nhắn tin"),
                )
                .into_any_element()
        } else {
            let mut msg_scroll = div()
                .id("line-msgs-scroll")
                .flex_1()
                .overflow_y_scroll()
                .p(px(16.0))
                .flex()
                .flex_col()
                .gap(px(8.0));

            for (i, m) in msgs.iter().enumerate() {
                let st_dl_msg = self.store.clone();
                let st_open_img = self.store.clone();
                let st_sel_img = self.store.clone();
                let st_play_vid = self.store.clone();
                let st_save_vid = self.store.clone();
                let msg_id_1 = m.id.clone();
                let msg_id_2 = m.id.clone();
                let msg_id_3 = m.id.clone();
                let msg_id_4 = m.id.clone();
                let msg_id_5 = m.id.clone();
                let media_url_1 = m.media_url.clone();
                let media_url_2 = m.media_url.clone();
                let media_url_3 = m.media_url.clone();
                let media_url_4 = m.media_url.clone();

                let is_img_msg = m.msg_type == "image"
                    && (m.media_url.starts_with("line-obs://")
                        || m.media_url.starts_with("line-e2ee-img://"));
                let is_vid_msg = m.msg_type == "video"
                    && (m.media_url.starts_with("line-obs-vid://")
                        || m.media_url.starts_with("line-e2ee-vid://"));
                let stk_key = m
                    .media_url
                    .strip_prefix("line-stk://")
                    .map(|s| format!("stk:{s}"));
                let stk_path = stk_key.as_deref().and_then(|k| media_thumbs.get(k).cloned());
                let thumb_path = media_thumbs.get(&m.id).cloned();
                let is_selected = selected_imgs.contains(&m.id);
                let is_vid_busy = video_loading.contains(&m.id);

                // Sticker thật hiển thị không nền xanh che hình
                let bubble: AnyElement = if m.msg_type == "sticker" && stk_path.is_some() {
                    let sp = stk_path.unwrap();
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .when(!m.mine && !m.sender_name.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.muted)
                                    .child(m.sender_name.clone()),
                            )
                        })
                        .child(
                            img(ImageSource::from(sp))
                                .size(px(124.0))
                                .object_fit(ObjectFit::Contain),
                        )
                        .into_any_element()
                } else if is_img_msg {
                    let img_preview: AnyElement = if let Some(p) = thumb_path {
                        div()
                            .id(SharedString::from(format!("line-img-open-{i}")))
                            .w(px(230.0))
                            .h(px(230.0))
                            .rounded(px(9.0))
                            .overflow_hidden()
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_open_message_image_full(
                                    st_open_img.clone(),
                                    msg_id_2.clone(),
                                    media_url_2.clone(),
                                    cx,
                                );
                            })
                            .child(
                                img(ImageSource::from(p))
                                    .w(px(230.0))
                                    .h(px(230.0))
                                    .object_fit(ObjectFit::Cover),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .w(px(220.0))
                            .h(px(140.0))
                            .rounded(px(9.0))
                            .bg(if m.mine {
                                hexa(0xffffff, 0.18)
                            } else {
                                pal.hover_subtle
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(if m.mine {
                                hexa(0xffffff, 0.9)
                            } else {
                                pal.muted
                            })
                            .child("Đang tải ảnh…")
                            .into_any_element()
                    };

                    div()
                        .max_w(px(260.0))
                        .p(px(7.0))
                        .rounded(px(12.0))
                        .bg(if m.mine {
                            hexa(LINE_GREEN, 1.0)
                        } else {
                            pal.surface
                        })
                        .border_1()
                        .border_color(if is_selected {
                            hexa(0x2563EB, 1.0)
                        } else if m.mine {
                            hexa(LINE_GREEN, 1.0)
                        } else {
                            pal.border
                        })
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .when(!m.mine && !m.sender_name.is_empty(), |el| {
                            el.child(
                                div()
                                    .px(px(3.0))
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.muted)
                                    .child(m.sender_name.clone()),
                            )
                        })
                        .child(img_preview)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id(SharedString::from(format!("line-img-sel-{i}")))
                                        .px(px(7.0))
                                        .py(px(3.0))
                                        .rounded(px(6.0))
                                        .bg(if is_selected {
                                            hexa(0x2563EB, 1.0)
                                        } else if m.mine {
                                            hexa(0xffffff, 0.2)
                                        } else {
                                            pal.hover_subtle
                                        })
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if is_selected || m.mine {
                                            hexa(0xffffff, 1.0)
                                        } else {
                                            pal.text
                                        })
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_toggle_select_img(
                                                st_sel_img.clone(),
                                                msg_id_3.clone(),
                                                cx,
                                            );
                                        })
                                        .child(if is_selected { "✓ Đã chọn" } else { "Chọn" }),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("line-msg-dl-{i}")))
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(6.0))
                                        .bg(if m.mine {
                                            hexa(0xffffff, 0.24)
                                        } else {
                                            hexa(LINE_GREEN, 0.14)
                                        })
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if m.mine {
                                            hexa(0xffffff, 1.0)
                                        } else {
                                            hexa(LINE_GREEN, 1.0)
                                        })
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_download_message_image(
                                                st_dl_msg.clone(),
                                                msg_id_1.clone(),
                                                media_url_1.clone(),
                                                cx,
                                            );
                                        })
                                        .child("Lưu .jpg"),
                                ),
                        )
                        .into_any_element()
                } else if is_vid_msg {
                    let vid_card: AnyElement = if let Some(p) = thumb_path {
                        div()
                            .id(SharedString::from(format!("line-vid-play-{i}")))
                            .relative()
                            .w(px(250.0))
                            .h(px(155.0))
                            .rounded(px(9.0))
                            .overflow_hidden()
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_play_video(
                                    st_play_vid.clone(),
                                    msg_id_4.clone(),
                                    media_url_3.clone(),
                                    cx,
                                );
                            })
                            .child(
                                img(ImageSource::from(p))
                                    .w(px(250.0))
                                    .h(px(155.0))
                                    .object_fit(ObjectFit::Cover),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .bg(hexa(0x000000, 0.32))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .px(px(12.0))
                                            .py(px(6.0))
                                            .rounded_full()
                                            .bg(hexa(0x000000, 0.68))
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(hexa(0xffffff, 1.0))
                                            .child(if is_vid_busy {
                                                "Đang tải…"
                                            } else {
                                                "▶ Phát Video"
                                            }),
                                    ),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .id(SharedString::from(format!("line-vid-play-plain-{i}")))
                            .w(px(240.0))
                            .h(px(120.0))
                            .rounded(px(9.0))
                            .bg(hexa(0x0F172A, 0.85))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(4.0))
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_play_video(
                                    st_play_vid.clone(),
                                    msg_id_4.clone(),
                                    media_url_3.clone(),
                                    cx,
                                );
                            })
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hexa(0xffffff, 1.0))
                                    .child(if is_vid_busy {
                                        "Đang tải & giải mã…"
                                    } else {
                                        "▶ Phát Video"
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(hexa(0xCBD5E1, 1.0))
                                    .child(m.text.clone()),
                            )
                            .into_any_element()
                    };

                    div()
                        .max_w(px(270.0))
                        .p(px(7.0))
                        .rounded(px(12.0))
                        .bg(if m.mine {
                            hexa(LINE_GREEN, 1.0)
                        } else {
                            pal.surface
                        })
                        .border_1()
                        .border_color(if m.mine {
                            hexa(LINE_GREEN, 1.0)
                        } else {
                            pal.border
                        })
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .when(!m.mine && !m.sender_name.is_empty(), |el| {
                            el.child(
                                div()
                                    .px(px(3.0))
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.muted)
                                    .child(m.sender_name.clone()),
                            )
                        })
                        .child(vid_card)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(if m.mine {
                                            hexa(0xffffff, 0.9)
                                        } else {
                                            pal.muted
                                        })
                                        .child(m.text.clone()),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("line-vid-save-{i}")))
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(6.0))
                                        .bg(if m.mine {
                                            hexa(0xffffff, 0.24)
                                        } else {
                                            hexa(LINE_GREEN, 0.14)
                                        })
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if m.mine {
                                            hexa(0xffffff, 1.0)
                                        } else {
                                            hexa(LINE_GREEN, 1.0)
                                        })
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_save_video_mp4(
                                                st_save_vid.clone(),
                                                msg_id_5.clone(),
                                                media_url_4.clone(),
                                                cx,
                                            );
                                        })
                                        .child("Lưu .mp4"),
                                ),
                        )
                        .into_any_element()
                } else {
                    div()
                        .max_w(px(520.0))
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(12.0))
                        .bg(if m.mine {
                            hexa(LINE_GREEN, 1.0)
                        } else {
                            pal.surface
                        })
                        .border_1()
                        .border_color(if m.mine {
                            hexa(LINE_GREEN, 1.0)
                        } else {
                            pal.border
                        })
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .when(!m.mine && !m.sender_name.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.muted)
                                    .child(m.sender_name.clone()),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(13.5))
                                .text_color(if m.mine {
                                    hexa(0xffffff, 1.0)
                                } else {
                                    pal.text
                                })
                                .child(m.text.clone()),
                        )
                        .into_any_element()
                };

                msg_scroll = msg_scroll.child(
                    div()
                        .id(SharedString::from(format!("line-msg-{i}")))
                        .w_full()
                        .flex()
                        .when(m.mine, |el| el.justify_end())
                        .when(!m.mine, |el| el.justify_start())
                        .child(bubble),
                );
            }

            let st_send_btn = self.store.clone();
            let st_pick_img = self.store.clone();
            let st_shot = self.store.clone();
            let st_chat_alb = self.store.clone();
            let st_dl_sel = self.store.clone();
            let st_clr_sel = self.store.clone();
            let sel_count = selected_imgs.len();
            let draft_ref = self.draft_input.clone();

            div()
                .flex_1()
                .h_full()
                .bg(pal.chat_bg)
                .flex()
                .flex_col()
                .child(
                    div()
                        .px(px(16.0))
                        .py(px(11.0))
                        .bg(pal.surface)
                        .border_b_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(14.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text)
                                .truncate()
                                .child(active_title),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .when(sel_count > 0, |el| {
                                    el.child(
                                        div()
                                            .id("line-btn-dl-selected-imgs")
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(px(8.0))
                                            .bg(gpui::rgb(0x2563EB))
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(gpui::rgb(0xffffff))
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_download_selected_images(
                                                    st_dl_sel.clone(),
                                                    cx,
                                                );
                                            })
                                            .child(format!("Tải {sel_count} ảnh (.jpg)")),
                                    )
                                    .child(
                                        div()
                                            .id("line-btn-clr-selected-imgs")
                                            .px(px(8.0))
                                            .py(px(5.0))
                                            .rounded(px(8.0))
                                            .bg(pal.hover_subtle)
                                            .text_size(px(11.5))
                                            .text_color(pal.muted)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_clear_selected_imgs(
                                                    st_clr_sel.clone(),
                                                    cx,
                                                );
                                            })
                                            .child("Bỏ chọn"),
                                    )
                                })
                                .child(
                                    div()
                                        .id("line-chat-album-btn")
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(px(8.0))
                                        .bg(hexa(LINE_GREEN, 0.14))
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .cursor_pointer()
                                        .hover(|s| s.opacity(0.85))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_open_albums(
                                                st_chat_alb.clone(),
                                                false,
                                                cx,
                                            );
                                        })
                                        .child(icon(IconKind::Image, 14.0, hexa(LINE_GREEN, 1.0)))
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(hexa(LINE_GREEN, 1.0))
                                                .child("Album ảnh"),
                                        ),
                                ),
                        ),
                )
                .child(msg_scroll)
                .child(
                    div()
                        .px(px(12.0))
                        .py(px(10.0))
                        .bg(pal.surface)
                        .border_t_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("line-btn-pick-img")
                                .size(px(32.0))
                                .rounded(px(8.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover_subtle))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_pick_and_send_image(
                                        st_pick_img.clone(),
                                        cx,
                                    );
                                })
                                .child(icon(IconKind::Image, 17.0, pal.muted)),
                        )
                        .child(
                            div()
                                .id("line-btn-screenshot")
                                .size(px(32.0))
                                .rounded(px(8.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover_subtle))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_capture_and_send_screenshot(
                                        st_shot.clone(),
                                        cx,
                                    );
                                })
                                .child(icon(IconKind::Camera, 17.0, pal.muted)),
                        )
                        .child(div().flex_1().child(Input::new(&self.draft_input)))
                        .child(
                            div()
                                .id("line-btn-send")
                                .px(px(14.0))
                                .py(px(7.5))
                                .rounded(px(9.0))
                                .bg(gpui::rgb(LINE_GREEN))
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(gpui::rgb(0xffffff))
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    let txt = draft_ref.read(cx).value().to_string();
                                    if !txt.trim().is_empty() {
                                        draft_ref.update(cx, |i, cx| {
                                            i.set_value(String::new(), window, cx)
                                        });
                                        line_actions::line_send_text(st_send_btn.clone(), txt, cx);
                                    }
                                })
                                .child("Gửi"),
                        ),
                )
                .into_any_element()
        };

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(left_pane)
            .child(right_pane)
            .into_any_element()
    }
}
