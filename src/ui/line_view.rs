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
    search_input: Entity<InputState>,
    album_title_input: Entity<InputState>,
    pin_input: Entity<InputState>,
    old_pin_input: Entity<InputState>,
    qr_cache_b64: String,
    qr_cache_img: Option<std::sync::Arc<gpui::RenderImage>>,
    _subs: Vec<Subscription>,
}

impl LineWorkspaceView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let draft_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Nhập tin nhắn LINE… (Enter để gửi)")
        });
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Tìm hội thoại hoặc tin nhắn LINE…")
        });
        let album_title_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Nhập tên Album mới…")
        });
        let pin_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Nhập mã PIN 6 chữ số…")
        });
        let old_pin_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Mã PIN cũ (để trống nếu đặt lần đầu)…")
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

        let st_search = store.clone();
        subs.push(cx.subscribe_in(
            &search_input,
            window,
            move |_this, input, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    let q = input.read(cx).value().to_string();
                    line_actions::line_search_update(st_search.clone(), q, cx);
                }
            },
        ));

        Self {
            store,
            draft_input,
            search_input,
            album_title_input,
            pin_input,
            old_pin_input,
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

    fn render_media_gallery(
        &self,
        pal: crate::ui::theme::Palette,
        kind: String,
        items: Vec<line_app::LineMessage>,
        media_thumbs: std::collections::HashMap<String, std::path::PathBuf>,
        selected_imgs: std::collections::HashSet<String>,
    ) -> AnyElement {
        let st_close = self.store.clone();
        let st_dl = self.store.clone();
        let sel_count = selected_imgs.len();

        let mut tabs = div().flex().items_center().gap(px(5.0));
        for (k, lbl) in [
            ("all", "Tất cả"),
            ("image", "Ảnh"),
            ("video", "Video"),
            ("file", "Tệp / Thoại"),
        ] {
            let st_t = self.store.clone();
            let ks = k.to_string();
            let active = kind == k;
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("line-gal-tab-{k}")))
                    .px(px(9.0))
                    .py(px(4.0))
                    .rounded(px(7.0))
                    .bg(if active {
                        hexa(LINE_GREEN, 0.18)
                    } else {
                        gpui::transparent_black()
                    })
                    .text_size(px(12.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        hexa(LINE_GREEN, 1.0)
                    } else {
                        pal.muted
                    })
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        line_actions::line_open_media_gallery(st_t.clone(), ks.clone(), cx);
                    })
                    .child(lbl),
            );
        }

        let mut grid = div()
            .id("line-gal-scroll")
            .flex_1()
            .overflow_y_scroll()
            .p(px(14.0))
            .flex()
            .flex_wrap()
            .content_start()
            .gap(px(10.0));

        if items.is_empty() {
            grid = grid.child(
                div()
                    .text_size(px(13.0))
                    .text_color(pal.muted)
                    .child("Chưa có Ảnh / Video / Tệp nào trong phòng chat này."),
            );
        } else {
            for (idx, m) in items.iter().enumerate() {
                let thumb = media_thumbs.get(&m.id).cloned();
                let is_img = m.msg_type == "image";
                let is_vid = m.msg_type == "video";
                let is_sel = selected_imgs.contains(&m.id);
                let st_act = self.store.clone();
                let st_sel = self.store.clone();
                let mid1 = m.id.clone();
                let mid2 = m.id.clone();
                let url1 = m.media_url.clone();
                let mtype = m.msg_type.clone();

                let preview: AnyElement = if let Some(p) = thumb {
                    div()
                        .size(px(132.0))
                        .rounded(px(8.0))
                        .overflow_hidden()
                        .child(
                            img(ImageSource::from(p))
                                .size(px(132.0))
                                .object_fit(ObjectFit::Cover),
                        )
                        .into_any_element()
                } else {
                    div()
                        .size(px(132.0))
                        .rounded(px(8.0))
                        .bg(pal.hover_subtle)
                        .flex()
                        .items_center()
                        .justify_center()
                        .p(px(8.0))
                        .text_size(px(11.5))
                        .text_color(pal.muted)
                        .child(m.text.clone())
                        .into_any_element()
                };

                grid = grid.child(
                    div()
                        .w(px(148.0))
                        .p(px(7.0))
                        .rounded(px(10.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(if is_sel {
                            gpui::rgb(0x2563EB).into()
                        } else {
                            pal.border
                        })
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .id(SharedString::from(format!("line-gal-open-{idx}")))
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    match mtype.as_str() {
                                        "image" => line_actions::line_open_message_image_full(
                                            st_act.clone(),
                                            mid1.clone(),
                                            url1.clone(),
                                            cx,
                                        ),
                                        "video" => line_actions::line_play_video(
                                            st_act.clone(),
                                            mid1.clone(),
                                            url1.clone(),
                                            cx,
                                        ),
                                        "voice" => line_actions::line_play_voice(
                                            st_act.clone(),
                                            mid1.clone(),
                                            url1.clone(),
                                            cx,
                                        ),
                                        _ => line_actions::line_open_or_save_file(
                                            st_act.clone(),
                                            mid1.clone(),
                                            url1.clone(),
                                            false,
                                            cx,
                                        ),
                                    }
                                })
                                .child(preview),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child(if is_img {
                                            "Ảnh"
                                        } else if is_vid {
                                            "Video"
                                        } else {
                                            "Tệp"
                                        }),
                                )
                                .when(is_img, |el| {
                                    el.child(
                                        div()
                                            .id(SharedString::from(format!("line-gal-sel-{idx}")))
                                            .px(px(6.0))
                                            .py(px(2.0))
                                            .rounded(px(5.0))
                                            .bg(if is_sel {
                                                hexa(0x2563EB, 0.2)
                                            } else {
                                                pal.hover_subtle
                                            })
                                            .text_size(px(10.5))
                                            .text_color(if is_sel {
                                                gpui::rgb(0x2563EB).into()
                                            } else {
                                                pal.text
                                            })
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_toggle_select_img(
                                                    st_sel.clone(),
                                                    mid2.clone(),
                                                    cx,
                                                );
                                            })
                                            .child(if is_sel { "✓ Đã chọn" } else { "Chọn" }),
                                    )
                                }),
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
            .child(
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
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text)
                                    .child(format!("Kho Media ({})", items.len())),
                            )
                            .child(tabs),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when(sel_count > 0, |el| {
                                el.child(
                                    div()
                                        .id("line-gal-dl-sel")
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .bg(gpui::rgb(0x2563EB))
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(gpui::rgb(0xffffff))
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_download_selected_images(
                                                st_dl.clone(),
                                                cx,
                                            );
                                        })
                                        .child(format!("Tải {sel_count} ảnh (.jpg)")),
                                )
                            })
                            .child(
                                div()
                                    .id("line-gal-close")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_close_media_gallery(
                                            st_close.clone(),
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Close, 15.0, pal.muted)),
                            ),
                    ),
            )
            .child(grid)
            .into_any_element()
    }

    fn render_group_members(
        &self,
        pal: crate::ui::theme::Palette,
        members: Vec<line_app::LineContact>,
    ) -> AnyElement {
        let st_close = self.store.clone();
        let mut list = div()
            .id("line-members-scroll")
            .flex_1()
            .overflow_y_scroll()
            .p(px(14.0))
            .flex()
            .flex_col()
            .gap(px(6.0));
        if members.is_empty() {
            list = list.child(
                div()
                    .text_size(px(13.0))
                    .text_color(pal.muted)
                    .child("Đang tải danh sách thành viên nhóm LINE…"),
            );
        } else {
            for (idx, m) in members.iter().enumerate() {
                let st_chat = self.store.clone();
                let mc = m.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("line-mem-{idx}")))
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(9.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.hover_subtle))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            line_actions::line_close_group_members(st_chat.clone(), cx);
                            line_actions::line_open_chat_with_contact(
                                st_chat.clone(),
                                mc.clone(),
                                cx,
                            );
                        })
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(m.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(hexa(LINE_GREEN, 1.0))
                                .child("Nhắn tin →"),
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
            .child(
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .bg(pal.surface)
                    .border_b_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text)
                            .child(format!("Thành viên nhóm ({})", members.len())),
                    )
                    .child(
                        div()
                            .id("line-mem-close")
                            .size(px(28.0))
                            .rounded(px(7.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_close_group_members(st_close.clone(), cx);
                            })
                            .child(icon(IconKind::Close, 15.0, pal.muted)),
                    ),
            )
            .child(list)
            .into_any_element()
    }

    fn render_account_modal(
        &self,
        pal: crate::ui::theme::Palette,
        accounts: Vec<line_app::LineAccountSummary>,
        pin_target: Option<(String, String, bool)>,
    ) -> AnyElement {
        let st_close = self.store.clone();
        let st_add = self.store.clone();
        let st_submit = self.store.clone();
        let st_cancel_pin = self.store.clone();
        let pin_in = self.pin_input.clone();
        let old_pin_in = self.old_pin_input.clone();

        let mut list = div().flex().flex_col().gap(px(8.0));
        for (idx, a) in accounts.iter().enumerate() {
            let st_sw = self.store.clone();
            let st_pin = self.store.clone();
            let mid1 = a.mid.clone();
            let mid2 = a.mid.clone();
            let name1 = a.name.clone();
            let name2 = a.name.clone();
            list = list.child(
                div()
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(if a.is_active {
                        hexa(LINE_GREEN, 0.12)
                    } else {
                        pal.chat_bg
                    })
                    .border_1()
                    .border_color(if a.is_active {
                        hexa(LINE_GREEN, 0.6)
                    } else {
                        pal.border
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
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
                                    .child(a.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(pal.muted)
                                    .child(if a.is_active {
                                        if a.has_pin {
                                            "Đang sử dụng · Đã khoá mã PIN 6 số"
                                        } else {
                                            "Đang sử dụng · Chưa đặt mã PIN"
                                        }
                                    } else if a.has_pin {
                                        "Đã đặt mã PIN 6 số"
                                    } else {
                                        "Chưa đặt mã PIN (sẽ đặt khi chuyển)"
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id(SharedString::from(format!("line-acc-pin-{idx}")))
                                    .px(px(8.0))
                                    .py(px(4.5))
                                    .rounded(px(7.0))
                                    .bg(pal.hover_subtle)
                                    .text_size(px(11.5))
                                    .text_color(pal.text)
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_start_pin_for_account(
                                            st_pin.clone(),
                                            mid2.clone(),
                                            name2.clone(),
                                            true,
                                            cx,
                                        );
                                    })
                                    .child(if a.has_pin { "Đổi PIN" } else { "Đặt PIN" }),
                            )
                            .when(!a.is_active, |el| {
                                el.child(
                                    div()
                                        .id(SharedString::from(format!("line-acc-sw-{idx}")))
                                        .px(px(9.0))
                                        .py(px(4.5))
                                        .rounded(px(7.0))
                                        .bg(gpui::rgb(LINE_GREEN))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(gpui::rgb(0xffffff))
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_start_pin_for_account(
                                                st_sw.clone(),
                                                mid1.clone(),
                                                name1.clone(),
                                                false,
                                                cx,
                                            );
                                        })
                                        .child("Chuyển TK"),
                                )
                            }),
                    ),
            );
        }

        div()
            .id("line-acc-modal-backdrop")
            .absolute()
            .inset_0()
            .bg(hexa(0x000000, 0.45))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(460.0))
                    .max_h(px(560.0))
                    .p(px(18.0))
                    .rounded(px(14.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text)
                                    .child("Đa tài khoản LINE (Mã PIN 6 số riêng)"),
                            )
                            .child(
                                div()
                                    .id("line-acc-modal-close")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_close_account_modal(
                                            st_close.clone(),
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Close, 15.0, pal.muted)),
                            ),
                    )
                    .child(list)
                    .when_some(pin_target, |el, (_mid, tname, is_set)| {
                        el.child(
                            div()
                                .p(px(12.0))
                                .rounded(px(10.0))
                                .bg(pal.chat_bg)
                                .border_1()
                                .border_color(hexa(LINE_GREEN, 0.5))
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text)
                                        .child(if is_set {
                                            format!("Đặt / Đổi mã PIN 6 số cho: {tname}")
                                        } else {
                                            format!("Nhập mã PIN 6 số để chuyển sang: {tname}")
                                        }),
                                )
                                .when(is_set, |el2| el2.child(Input::new(&self.old_pin_input)))
                                .child(Input::new(&self.pin_input))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .id("line-acc-pin-cancel")
                                                .px(px(10.0))
                                                .py(px(5.0))
                                                .rounded(px(7.0))
                                                .bg(pal.hover_subtle)
                                                .text_size(px(12.0))
                                                .text_color(pal.muted)
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    st_cancel_pin.update(cx, |s, cx| {
                                                        s.line_account_pin_target = None;
                                                        cx.notify();
                                                    });
                                                })
                                                .child("Huỷ"),
                                        )
                                        .child(
                                            div()
                                                .id("line-acc-pin-ok")
                                                .px(px(12.0))
                                                .py(px(5.0))
                                                .rounded(px(7.0))
                                                .bg(gpui::rgb(LINE_GREEN))
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(gpui::rgb(0xffffff))
                                                .cursor_pointer()
                                                .on_click(move |_, window, cx| {
                                                    cx.stop_propagation();
                                                    let p = pin_in.read(cx).value().to_string();
                                                    let op =
                                                        old_pin_in.read(cx).value().to_string();
                                                    pin_in.update(cx, |i, cx| {
                                                        i.set_value(String::new(), window, cx)
                                                    });
                                                    old_pin_in.update(cx, |i, cx| {
                                                        i.set_value(String::new(), window, cx)
                                                    });
                                                    line_actions::line_submit_account_pin(
                                                        st_submit.clone(),
                                                        p,
                                                        op,
                                                        cx,
                                                    );
                                                })
                                                .child("Xác nhận"),
                                        ),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("line-acc-add-new")
                            .w_full()
                            .py(px(9.0))
                            .rounded(px(9.0))
                            .bg(hexa(LINE_GREEN, 0.14))
                            .border_1()
                            .border_color(hexa(LINE_GREEN, 0.45))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hexa(LINE_GREEN, 1.0))
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_add_new_account(st_add.clone(), cx);
                            })
                            .child("+ Thêm tài khoản LINE mới (Quét QR độc lập)"),
                    ),
            )
            .into_any_element()
    }
}

struct LineViewSnapshot {
    pal: crate::ui::theme::Palette,
    logged_in: bool,
    profile: Option<line_app::LineProfile>,
    status_msg: String,
    qr_b64: Option<String>,
    qr_pin: String,
    qr_busy: bool,
    convs: Vec<line_app::LineConversation>,
    active_chat: Option<String>,
    msgs: Vec<line_app::LineMessage>,
    album_open: bool,
    album_loading: bool,
    album_all_mode: bool,
    albums: Vec<line_app::LineAlbum>,
    active_album: Option<line_app::LineAlbum>,
    album_photos: Vec<line_app::LineAlbumPhoto>,
    album_thumbs: std::collections::HashMap<String, std::path::PathBuf>,
    album_downloading: bool,
    has_e2ee_keys: bool,
    media_thumbs: std::collections::HashMap<String, std::path::PathBuf>,
    video_loading: std::collections::HashSet<String>,
    selected_imgs: std::collections::HashSet<String>,
    reply_to: Option<line_app::LineMessage>,
    forward_msg: Option<line_app::LineMessage>,
    search_q: String,
    search_hits: Vec<line_app::LineMessage>,
    loading_older: bool,
    left_tab: u8,
    contacts: Vec<line_app::LineContact>,
    media_gallery_open: bool,
    media_gallery_kind: String,
    media_gallery_items: Vec<line_app::LineMessage>,
    members_open: bool,
    group_members: Vec<line_app::LineContact>,
    album_creating: bool,
    accounts: Vec<line_app::LineAccountSummary>,
    account_modal_open: bool,
    account_pin_target: Option<(String, String, bool)>,
    call_link: Option<String>,
}

impl Render for LineWorkspaceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = {
            let s = self.store.read(cx);
            LineViewSnapshot {
                pal: palette(&s.shell_settings.theme),
                logged_in: s.line_logged_in,
                profile: s.line_profile.clone(),
                status_msg: s.line_status_msg.clone(),
                qr_b64: s.line_qr_png_b64.clone(),
                qr_pin: s.line_qr_pin.clone(),
                qr_busy: s.line_qr_busy,
                convs: s.line_conversations.clone(),
                active_chat: s.line_active_chat.clone(),
                msgs: s.line_messages.clone(),
                album_open: s.line_album_open,
                album_loading: s.line_album_loading,
                album_all_mode: s.line_album_all_mode,
                albums: s.line_albums.clone(),
                active_album: s.line_active_album.clone(),
                album_photos: s.line_album_photos.clone(),
                album_thumbs: s.line_album_thumbs.clone(),
                album_downloading: s.line_album_downloading,
                has_e2ee_keys: s.line_has_e2ee_keys,
                media_thumbs: s.line_media_thumbs.clone(),
                video_loading: s.line_video_loading.clone(),
                selected_imgs: s.line_selected_imgs.clone(),
                reply_to: s.line_reply_to.clone(),
                forward_msg: s.line_forward_msg.clone(),
                search_q: s.line_search_q.clone(),
                search_hits: s.line_search_hits.clone(),
                loading_older: s.line_loading_older,
                left_tab: s.line_left_tab,
                contacts: s.line_contacts.clone(),
                media_gallery_open: s.line_media_gallery_open,
                media_gallery_kind: s.line_media_gallery_kind.clone(),
                media_gallery_items: s.line_media_gallery_items.clone(),
                members_open: s.line_members_open,
                group_members: s.line_group_members.clone(),
                album_creating: s.line_album_creating,
                accounts: s.line_accounts.clone(),
                account_modal_open: s.line_account_modal_open,
                account_pin_target: s.line_account_pin_target.clone(),
                call_link: s.line_call_link.clone(),
            }
        };
        let LineViewSnapshot {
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
            reply_to,
            forward_msg,
            search_q,
            search_hits,
            loading_older,
            left_tab,
            contacts,
            media_gallery_open,
            media_gallery_kind,
            media_gallery_items,
            members_open,
            group_members,
            album_creating,
            accounts,
            account_modal_open,
            account_pin_target,
            call_link,
        } = snap;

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
        let st_acc_btn = self.store.clone();
        let st_tab_chat = self.store.clone();
        let st_tab_contacts = self.store.clone();
        let st_sync_ct = self.store.clone();

        // --- Cột trái: Danh sách hội thoại / Danh bạ / Kết quả tìm kiếm LINE ---
        let mut conv_list = div()
            .id("line-conv-scroll")
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(6.0))
            .gap(px(3.0));

        let q_lower = search_q.trim().to_lowercase();
        if left_tab == 1 {
            // Tab Danh bạ bạn bè LINE (Pha C)
            conv_list = conv_list.child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(pal.muted)
                            .child(format!("Danh bạ bạn bè ({})", contacts.len())),
                    )
                    .child(
                        div()
                            .id("line-ct-sync-btn")
                            .text_size(px(11.5))
                            .text_color(hexa(LINE_GREEN, 1.0))
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_sync_contacts(st_sync_ct.clone(), cx);
                            })
                            .child("Đồng bộ"),
                    ),
            );
            let filtered_ct: Vec<&line_app::LineContact> = contacts
                .iter()
                .filter(|c| q_lower.is_empty() || c.name.to_lowercase().contains(&q_lower))
                .collect();
            if filtered_ct.is_empty() {
                conv_list = conv_list.child(
                    div()
                        .p(px(16.0))
                        .text_size(px(12.5))
                        .text_color(pal.muted)
                        .child("Chưa có bạn bè nào. Bấm Đồng bộ để tải danh bạ LINE."),
                );
            } else {
                for (idx, ct) in filtered_ct.iter().enumerate() {
                    let st_open = self.store.clone();
                    let ct_owned = (*ct).clone();
                    let initial = ct
                        .name
                        .chars()
                        .next()
                        .unwrap_or('L')
                        .to_uppercase()
                        .to_string();
                    conv_list = conv_list.child(
                        div()
                            .id(SharedString::from(format!("line-ct-{idx}")))
                            .w_full()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(9.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_open_chat_with_contact(
                                    st_open.clone(),
                                    ct_owned.clone(),
                                    cx,
                                );
                            })
                            .child(
                                div()
                                    .size(px(34.0))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(hexa(LINE_GREEN, 0.85))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(gpui::rgb(0xffffff))
                                    .child(initial),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(ct.name.clone()),
                            ),
                    );
                }
            }
        } else {
            let filtered_convs: Vec<&line_app::LineConversation> = convs
                .iter()
                .filter(|c| {
                    q_lower.is_empty()
                        || c.name.to_lowercase().contains(&q_lower)
                        || c.last_text.to_lowercase().contains(&q_lower)
                })
                .collect();

            if filtered_convs.is_empty() && search_hits.is_empty() {
                conv_list = conv_list.child(
                    div()
                        .p(px(18.0))
                        .text_size(px(12.5))
                        .text_color(pal.muted)
                        .child(if q_lower.is_empty() {
                            "Chưa có hội thoại LINE nào. Bấm Làm mới để đồng bộ trực tiếp."
                        } else {
                            "Không tìm thấy hội thoại hoặc tin nhắn nào khớp."
                        }),
                );
            } else {
                for (idx, c) in filtered_convs.iter().enumerate() {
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
                    let mut display_name = c.name.clone();
                    if c.pinned {
                        display_name = format!("📌 {display_name}");
                    }
                    if c.muted {
                        display_name = format!("{display_name} 🔇");
                    }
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
                                            .child(display_name),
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

                // Kết quả tìm kiếm tin nhắn trong line.db (Pha B)
                if !q_lower.is_empty() && !search_hits.is_empty() {
                    conv_list = conv_list.child(
                        div()
                            .px(px(8.0))
                            .pt(px(8.0))
                            .pb(px(3.0))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.muted)
                            .child(format!("Tin nhắn khớp ({})", search_hits.len())),
                    );
                    for (hidx, hm) in search_hits.iter().take(25).enumerate() {
                        let st_jump = self.store.clone();
                        let hcid = hm.chat_id.clone();
                        let cname = convs
                            .iter()
                            .find(|c| c.id == hm.chat_id)
                            .map(|c| c.name.clone())
                            .unwrap_or_else(|| "Hội thoại LINE".to_string());
                        conv_list = conv_list.child(
                            div()
                                .id(SharedString::from(format!("line-hit-{hidx}")))
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(px(8.0))
                                .bg(pal.chat_bg)
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover_subtle))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_select_chat(
                                        st_jump.clone(),
                                        hcid.clone(),
                                        cx,
                                    );
                                })
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(hexa(LINE_GREEN, 1.0))
                                        .truncate()
                                        .child(cname),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(hm.text.clone()),
                                ),
                        );
                    }
                }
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
                                    .id("line-accounts-btn")
                                    .px(px(7.0))
                                    .h(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(3.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_open_account_modal(
                                            st_acc_btn.clone(),
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Contacts, 14.0, pal.muted))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(pal.text)
                                            .child(format!("TK({})", accounts.len().max(1))),
                                    ),
                            )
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
            .child(
                div()
                    .px(px(8.0))
                    .pt(px(8.0))
                    .pb(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(Input::new(&self.search_input))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("line-left-tab-chats")
                                    .flex_1()
                                    .py(px(4.5))
                                    .rounded(px(7.0))
                                    .bg(if left_tab == 0 {
                                        hexa(LINE_GREEN, 0.16)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if left_tab == 0 {
                                        hexa(LINE_GREEN, 1.0)
                                    } else {
                                        pal.muted
                                    })
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_set_left_tab(st_tab_chat.clone(), 0, cx);
                                    })
                                    .child("Hội thoại"),
                            )
                            .child(
                                div()
                                    .id("line-left-tab-contacts")
                                    .flex_1()
                                    .py(px(4.5))
                                    .rounded(px(7.0))
                                    .bg(if left_tab == 1 {
                                        hexa(LINE_GREEN, 0.16)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if left_tab == 1 {
                                        hexa(LINE_GREEN, 1.0)
                                    } else {
                                        pal.muted
                                    })
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_set_left_tab(
                                            st_tab_contacts.clone(),
                                            1,
                                            cx,
                                        );
                                    })
                                    .child("Danh bạ"),
                            ),
                    ),
            )
            .child(conv_list);

        // --- Cột phải: Khung chat LINE ---
        let active_conv = active_chat
            .as_ref()
            .and_then(|cid| convs.iter().find(|c| &c.id == cid).cloned());
        let active_title = active_conv
            .as_ref()
            .map(|c| c.name.clone())
            .unwrap_or_default();

        let right_pane: AnyElement = if members_open {
            self.render_group_members(pal, group_members)
        } else if media_gallery_open {
            self.render_media_gallery(
                pal,
                media_gallery_kind,
                media_gallery_items,
                media_thumbs.clone(),
                selected_imgs.clone(),
            )
        } else if album_open {
            let st_close_alb = self.store.clone();
            let st_tab_chat = self.store.clone();
            let st_tab_all = self.store.clone();
            let st_back = self.store.clone();
            let st_dl_all = self.store.clone();
            let st_add_alb_photo = self.store.clone();
            let st_create_alb = self.store.clone();
            let alb_title_ref = self.album_title_input.clone();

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
                                    .id("line-alb-add-photo-btn")
                                    .px(px(10.0))
                                    .py(px(5.5))
                                    .rounded(px(8.0))
                                    .bg(hexa(LINE_GREEN, 0.16))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hexa(LINE_GREEN, 1.0))
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_pick_and_upload_album_photo(
                                            st_add_alb_photo.clone(),
                                            cx,
                                        );
                                    })
                                    .child("+ Thêm ảnh"),
                            )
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
                                        })
                                        .when(p.is_video, |el| {
                                            let st_pv = self.store.clone();
                                            let pv = p.clone();
                                            el.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "line-alb-vid-{idx}"
                                                    )))
                                                    .px(px(7.0))
                                                    .py(px(3.0))
                                                    .rounded(px(6.0))
                                                    .bg(hexa(0x2563EB, 0.16))
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(gpui::rgb(0x2563EB))
                                                    .cursor_pointer()
                                                    .on_click(move |_, _, cx| {
                                                        cx.stop_propagation();
                                                        line_actions::line_play_album_video(
                                                            st_pv.clone(),
                                                            pv.clone(),
                                                            cx,
                                                        );
                                                    })
                                                    .child("▶ Phát Video"),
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
                .when(active_album.is_none() && active_chat.is_some(), |el| {
                    el.child(
                        div()
                            .px(px(14.0))
                            .py(px(8.0))
                            .bg(pal.surface)
                            .border_b_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().flex_1().child(Input::new(&self.album_title_input)))
                            .child(
                                div()
                                    .id("line-alb-create-btn")
                                    .px(px(12.0))
                                    .py(px(6.0))
                                    .rounded(px(8.0))
                                    .bg(gpui::rgb(LINE_GREEN))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(gpui::rgb(0xffffff))
                                    .cursor_pointer()
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        let t = alb_title_ref.read(cx).value().to_string();
                                        if !t.trim().is_empty() {
                                            alb_title_ref.update(cx, |i, cx| {
                                                i.set_value(String::new(), window, cx)
                                            });
                                            line_actions::line_create_album(
                                                st_create_alb.clone(),
                                                t,
                                                cx,
                                            );
                                        }
                                    })
                                    .child(if album_creating {
                                        "Đang tạo…"
                                    } else {
                                        "+ Tạo Album mới"
                                    }),
                            ),
                    )
                })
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
            let st_older = self.store.clone();
            let mut msg_scroll = div()
                .id("line-msgs-scroll")
                .flex_1()
                .overflow_y_scroll()
                .p(px(16.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .pb(px(4.0))
                        .child(
                            div()
                                .id("line-btn-load-older")
                                .px(px(12.0))
                                .py(px(4.5))
                                .rounded_full()
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border)
                                .text_size(px(11.5))
                                .text_color(pal.muted)
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover_subtle))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_load_older_messages(st_older.clone(), cx);
                                })
                                .child(if loading_older {
                                    "Đang tải thêm tin nhắn cũ…"
                                } else {
                                    "⬆ Tải thêm tin nhắn cũ hơn"
                                }),
                        ),
                );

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
                } else if m.msg_type == "voice" && !m.media_url.is_empty() {
                    let st_v = self.store.clone();
                    let vid = m.id.clone();
                    let vurl = m.media_url.clone();
                    div()
                        .max_w(px(300.0))
                        .px(px(12.0))
                        .py(px(9.0))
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
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id(SharedString::from(format!("line-voice-play-{i}")))
                                .px(px(10.0))
                                .py(px(4.5))
                                .rounded_full()
                                .bg(if m.mine {
                                    hexa(0xffffff, 0.25)
                                } else {
                                    hexa(LINE_GREEN, 0.16)
                                })
                                .text_size(px(12.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if m.mine {
                                    hexa(0xffffff, 1.0)
                                } else {
                                    hexa(LINE_GREEN, 1.0)
                                })
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_play_voice(
                                        st_v.clone(),
                                        vid.clone(),
                                        vurl.clone(),
                                        cx,
                                    );
                                })
                                .child("▶ Nghe"),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(if m.mine {
                                    hexa(0xffffff, 1.0)
                                } else {
                                    pal.text
                                })
                                .child(m.text.clone()),
                        )
                        .into_any_element()
                } else if m.msg_type == "file" && !m.media_url.is_empty() {
                    let st_fo = self.store.clone();
                    let st_fs = self.store.clone();
                    let fid1 = m.id.clone();
                    let fid2 = m.id.clone();
                    let furl1 = m.media_url.clone();
                    let furl2 = m.media_url.clone();
                    div()
                        .max_w(px(340.0))
                        .px(px(12.0))
                        .py(px(9.0))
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
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if m.mine {
                                    hexa(0xffffff, 1.0)
                                } else {
                                    pal.text
                                })
                                .child(m.text.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id(SharedString::from(format!("line-file-open-{i}")))
                                        .px(px(9.0))
                                        .py(px(3.5))
                                        .rounded(px(6.0))
                                        .bg(if m.mine {
                                            hexa(0xffffff, 0.24)
                                        } else {
                                            hexa(LINE_GREEN, 0.15)
                                        })
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if m.mine {
                                            hexa(0xffffff, 1.0)
                                        } else {
                                            hexa(LINE_GREEN, 1.0)
                                        })
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_open_or_save_file(
                                                st_fo.clone(),
                                                fid1.clone(),
                                                furl1.clone(),
                                                false,
                                                cx,
                                            );
                                        })
                                        .child("Mở tệp"),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("line-file-save-{i}")))
                                        .px(px(9.0))
                                        .py(px(3.5))
                                        .rounded(px(6.0))
                                        .bg(if m.mine {
                                            hexa(0xffffff, 0.18)
                                        } else {
                                            pal.hover_subtle
                                        })
                                        .text_size(px(11.5))
                                        .text_color(if m.mine {
                                            hexa(0xffffff, 1.0)
                                        } else {
                                            pal.text
                                        })
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_open_or_save_file(
                                                st_fs.clone(),
                                                fid2.clone(),
                                                furl2.clone(),
                                                true,
                                                cx,
                                            );
                                        })
                                        .child("Lưu tệp"),
                                ),
                        )
                        .into_any_element()
                } else if m.msg_type == "call" {
                    div()
                        .px(px(13.0))
                        .py(px(8.0))
                        .rounded(px(12.0))
                        .bg(hexa(0x0EA5E9, 0.14))
                        .border_1()
                        .border_color(hexa(0x0EA5E9, 0.45))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child(m.text.clone())
                        .into_any_element()
                } else {
                    let quoted_text = if !m.reply_to_id.is_empty() {
                        msgs.iter()
                            .find(|x| x.id == m.reply_to_id)
                            .map(|x| x.text.clone())
                            .unwrap_or_else(|| format!("Tin nhắn #{}", m.reply_to_id))
                    } else {
                        String::new()
                    };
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
                        .when(!quoted_text.is_empty(), |el| {
                            el.child(
                                div()
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(if m.mine {
                                        hexa(0x000000, 0.16)
                                    } else {
                                        pal.hover_subtle
                                    })
                                    .text_size(px(11.0))
                                    .text_color(if m.mine {
                                        hexa(0xffffff, 0.9)
                                    } else {
                                        pal.muted
                                    })
                                    .truncate()
                                    .child(format!("↩ {quoted_text}")),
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

                let st_rep = self.store.clone();
                let st_r1 = self.store.clone();
                let st_r2 = self.store.clone();
                let st_fwd = self.store.clone();
                let st_uns = self.store.clone();
                let m_rep = m.clone();
                let m_fwd = m.clone();
                let mid_r1 = m.id.clone();
                let mid_r2 = m.id.clone();
                let mid_uns = m.id.clone();

                msg_scroll = msg_scroll.child(
                    div()
                        .id(SharedString::from(format!("line-msg-{i}")))
                        .w_full()
                        .flex()
                        .flex_col()
                        .when(m.mine, |el| el.items_end())
                        .when(!m.mine, |el| el.items_start())
                        .gap(px(2.0))
                        .child(bubble)
                        .when(!m.reactions.is_empty(), |el| {
                            el.child(
                                div()
                                    .px(px(7.0))
                                    .py(px(1.5))
                                    .rounded_full()
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(px(11.0))
                                    .child(m.reactions.clone()),
                            )
                        })
                        .when(!m.unsent, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .px(px(2.0))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("line-act-rep-{i}")))
                                            .text_size(px(10.5))
                                            .text_color(pal.muted)
                                            .cursor_pointer()
                                            .hover(move |s| s.text_color(pal.text))
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_set_reply(
                                                    st_rep.clone(),
                                                    Some(m_rep.clone()),
                                                    cx,
                                                );
                                            })
                                            .child("Trả lời"),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("line-act-like-{i}")))
                                            .text_size(px(10.5))
                                            .text_color(pal.muted)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_react_message(
                                                    st_r1.clone(),
                                                    mid_r1.clone(),
                                                    2,
                                                    cx,
                                                );
                                            })
                                            .child("👍"),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("line-act-love-{i}")))
                                            .text_size(px(10.5))
                                            .text_color(pal.muted)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_react_message(
                                                    st_r2.clone(),
                                                    mid_r2.clone(),
                                                    3,
                                                    cx,
                                                );
                                            })
                                            .child("❤️"),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("line-act-fwd-{i}")))
                                            .text_size(px(10.5))
                                            .text_color(pal.muted)
                                            .cursor_pointer()
                                            .hover(move |s| s.text_color(pal.text))
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_open_forward(
                                                    st_fwd.clone(),
                                                    Some(m_fwd.clone()),
                                                    cx,
                                                );
                                            })
                                            .child("Chuyển tiếp"),
                                    )
                                    .when(m.mine, |el2| {
                                        el2.child(
                                            div()
                                                .id(SharedString::from(format!("line-act-uns-{i}")))
                                                .text_size(px(10.5))
                                                .text_color(hexa(0xEF4444, 0.85))
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    line_actions::line_unsend_message(
                                                        st_uns.clone(),
                                                        mid_uns.clone(),
                                                        cx,
                                                    );
                                                })
                                                .child("Thu hồi"),
                                        )
                                    }),
                            )
                        }),
                );
            }

            let st_send_btn = self.store.clone();
            let st_pick_img = self.store.clone();
            let st_pick_vid = self.store.clone();
            let st_pick_file = self.store.clone();
            let st_shot = self.store.clone();
            let st_chat_alb = self.store.clone();
            let st_media_gal = self.store.clone();
            let st_members = self.store.clone();
            let st_call = self.store.clone();
            let st_pin = self.store.clone();
            let st_mute = self.store.clone();
            let st_dl_sel = self.store.clone();
            let st_clr_sel = self.store.clone();
            let st_clr_rep = self.store.clone();
            let sel_count = selected_imgs.len();
            let draft_ref = self.draft_input.clone();
            let is_group_chat = active_conv.as_ref().map(|c| c.is_group).unwrap_or(false);
            let is_pinned = active_conv.as_ref().map(|c| c.pinned).unwrap_or(false);
            let is_muted = active_conv.as_ref().map(|c| c.muted).unwrap_or(false);
            let active_cid_1 = active_chat.clone().unwrap_or_default();
            let active_cid_2 = active_cid_1.clone();

            div()
                .flex_1()
                .h_full()
                .bg(pal.chat_bg)
                .flex()
                .flex_col()
                .child(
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
                                .gap(px(5.0))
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
                                        .id("line-chat-pin-btn")
                                        .size(px(28.0))
                                        .rounded(px(7.0))
                                        .bg(if is_pinned {
                                            hexa(LINE_GREEN, 0.16)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.hover_subtle))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_toggle_pin_chat(
                                                st_pin.clone(),
                                                active_cid_1.clone(),
                                                cx,
                                            );
                                        })
                                        .child(icon(
                                            if is_pinned { IconKind::Pin } else { IconKind::PinOff },
                                            14.0,
                                            if is_pinned {
                                                hexa(LINE_GREEN, 1.0)
                                            } else {
                                                pal.muted
                                            },
                                        )),
                                )
                                .child(
                                    div()
                                        .id("line-chat-mute-btn")
                                        .size(px(28.0))
                                        .rounded(px(7.0))
                                        .bg(if is_muted {
                                            hexa(0xF59E0B, 0.18)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.hover_subtle))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_toggle_mute_chat(
                                                st_mute.clone(),
                                                active_cid_2.clone(),
                                                cx,
                                            );
                                        })
                                        .child(icon(
                                            if is_muted {
                                                IconKind::Mute
                                            } else {
                                                IconKind::Unmute
                                            },
                                            14.0,
                                            if is_muted {
                                                gpui::rgb(0xD97706).into()
                                            } else {
                                                pal.muted
                                            },
                                        )),
                                )
                                .when(is_group_chat, |el| {
                                    el.child(
                                        div()
                                            .id("line-chat-members-btn")
                                            .px(px(8.0))
                                            .py(px(5.0))
                                            .rounded(px(7.0))
                                            .bg(pal.hover_subtle)
                                            .text_size(px(11.5))
                                            .text_color(pal.text)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_open_group_members(
                                                    st_members.clone(),
                                                    cx,
                                                );
                                            })
                                            .child("Thành viên"),
                                    )
                                })
                                .child(
                                    div()
                                        .id("line-chat-media-btn")
                                        .px(px(8.0))
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .bg(pal.hover_subtle)
                                        .text_size(px(11.5))
                                        .text_color(pal.text)
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_open_media_gallery(
                                                st_media_gal.clone(),
                                                "all".into(),
                                                cx,
                                            );
                                        })
                                        .child("Kho Media"),
                                )
                                .child(
                                    div()
                                        .id("line-chat-call-btn")
                                        .px(px(8.0))
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .bg(hexa(0x0EA5E9, 0.14))
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(gpui::rgb(0x0284C7))
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_create_group_call_url(
                                                st_call.clone(),
                                                cx,
                                            );
                                        })
                                        .child(icon(IconKind::Phone, 13.0, gpui::rgb(0x0284C7).into()))
                                        .child("Gọi nhóm"),
                                )
                                .child(
                                    div()
                                        .id("line-chat-album-btn")
                                        .px(px(9.0))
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
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(hexa(LINE_GREEN, 1.0))
                                                .child("Album"),
                                        ),
                                ),
                        ),
                )
                .when_some(call_link, |el, url| {
                    let u_open = url.clone();
                    let u_send = url.clone();
                    let st_send_call = self.store.clone();
                    let st_cls_call = self.store.clone();
                    el.child(
                        div()
                            .px(px(14.0))
                            .py(px(7.0))
                            .bg(hexa(0x0EA5E9, 0.14))
                            .border_b_1()
                            .border_color(hexa(0x0EA5E9, 0.35))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.0))
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(format!("📞 Link phòng gọi nhóm: {url}")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .id("line-call-open-btn")
                                            .px(px(9.0))
                                            .py(px(3.5))
                                            .rounded(px(6.0))
                                            .bg(gpui::rgb(0x0284C7))
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(gpui::rgb(0xffffff))
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                let _ = open::that(&u_open);
                                            })
                                            .child("Mở gọi ngay"),
                                    )
                                    .child(
                                        div()
                                            .id("line-call-send-btn")
                                            .px(px(9.0))
                                            .py(px(3.5))
                                            .rounded(px(6.0))
                                            .bg(gpui::rgb(LINE_GREEN))
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(gpui::rgb(0xffffff))
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_send_text(
                                                    st_send_call.clone(),
                                                    format!("📞 Tham gia phòng gọi nhóm LINE: {u_send}"),
                                                    cx,
                                                );
                                            })
                                            .child("Gửi vào chat"),
                                    )
                                    .child(
                                        div()
                                            .id("line-call-cls-btn")
                                            .text_size(px(12.0))
                                            .text_color(pal.muted)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                st_cls_call.update(cx, |s, cx| {
                                                    s.line_call_link = None;
                                                    cx.notify();
                                                });
                                            })
                                            .child("✕"),
                                    ),
                            ),
                    )
                })
                .child(msg_scroll)
                .when_some(reply_to, |el, rmsg| {
                    el.child(
                        div()
                            .px(px(14.0))
                            .py(px(6.0))
                            .bg(pal.surface)
                            .border_t_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.0))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(format!("↩ Đang trả lời: {}", rmsg.text)),
                            )
                            .child(
                                div()
                                    .id("line-reply-clear")
                                    .text_size(px(12.0))
                                    .text_color(pal.muted)
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_set_reply(st_clr_rep.clone(), None, cx);
                                    })
                                    .child("✕"),
                            ),
                    )
                })
                .child(
                    div()
                        .px(px(12.0))
                        .py(px(10.0))
                        .bg(pal.surface)
                        .border_t_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("line-btn-pick-img")
                                .size(px(30.0))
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
                                .child(icon(IconKind::Image, 16.5, pal.muted)),
                        )
                        .child(
                            div()
                                .id("line-btn-pick-video")
                                .size(px(30.0))
                                .rounded(px(8.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover_subtle))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_pick_and_send_file_or_video(
                                        st_pick_vid.clone(),
                                        true,
                                        cx,
                                    );
                                })
                                .child(icon(IconKind::Video, 16.5, pal.muted)),
                        )
                        .child(
                            div()
                                .id("line-btn-pick-file")
                                .size(px(30.0))
                                .rounded(px(8.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover_subtle))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_pick_and_send_file_or_video(
                                        st_pick_file.clone(),
                                        false,
                                        cx,
                                    );
                                })
                                .child(icon(IconKind::Paperclip, 16.5, pal.muted)),
                        )
                        .child(
                            div()
                                .id("line-btn-screenshot")
                                .size(px(30.0))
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
                                .child(icon(IconKind::Camera, 16.5, pal.muted)),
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

        let st_fwd_close = self.store.clone();
        div()
            .relative()
            .flex_1()
            .h_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(left_pane)
            .child(right_pane)
            .when_some(forward_msg, |el, fmsg| {
                let mut flist = div()
                    .id("line-fwd-list")
                    .max_h(px(340.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(5.0));
                for (fidx, fc) in convs.iter().enumerate() {
                    let st_cf = self.store.clone();
                    let fcid = fc.id.clone();
                    flist = flist.child(
                        div()
                            .id(SharedString::from(format!("line-fwd-c-{fidx}")))
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(8.0))
                            .bg(pal.chat_bg)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_confirm_forward(
                                    st_cf.clone(),
                                    fcid.clone(),
                                    cx,
                                );
                            })
                            .text_size(px(13.0))
                            .text_color(pal.text)
                            .child(fc.name.clone()),
                    );
                }
                el.child(
                    div()
                        .id("line-fwd-backdrop")
                        .absolute()
                        .inset_0()
                        .bg(hexa(0x000000, 0.45))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w(px(380.0))
                                .p(px(16.0))
                                .rounded(px(12.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .flex_col()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(14.5))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(pal.text)
                                                .child("Chuyển tiếp tin nhắn LINE"),
                                        )
                                        .child(
                                            div()
                                                .id("line-fwd-close")
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    line_actions::line_open_forward(
                                                        st_fwd_close.clone(),
                                                        None,
                                                        cx,
                                                    );
                                                })
                                                .child(icon(IconKind::Close, 15.0, pal.muted)),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child(fmsg.text),
                                )
                                .child(flist),
                        ),
                )
            })
            .when(account_modal_open, |el| {
                el.child(self.render_account_modal(pal, accounts, account_pin_target))
            })
            .into_any_element()
    }
}
