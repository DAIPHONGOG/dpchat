//! Giao diện LINE cá nhân Native GPUI bên trong DPZalo:
//! - Khi chưa đăng nhập: màn hình quét QR LINE + hiển thị mã PIN 6 số E2EE + cấu hình NUC Bridge.
//! - Khi đã đăng nhập: 2 cột Danh sách hội thoại LINE + Khung chat LINE + nút Gửi ảnh & Chụp màn hình.

use base64::Engine as _;
use gpui::prelude::*;
use gpui::{
    div, img, px, AnyElement, App, Context, Entity, FontWeight, ImageSource, ObjectFit, Render,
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
    bridge_input: Entity<InputState>,
    qr_cache_b64: String,
    qr_cache_img: Option<std::sync::Arc<gpui::RenderImage>>,
    _subs: Vec<Subscription>,
}

impl LineWorkspaceView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let draft_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Nhập tin nhắn LINE… (Enter để gửi)")
        });
        let initial_url = {
            let s = store.read(cx);
            if s.line_bridge_url.trim().is_empty() {
                line_app::client::DEFAULT_BRIDGE_URL.to_string()
            } else {
                s.line_bridge_url.clone()
            }
        };
        let bridge_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx)
                .placeholder("http://192.168.5.200:8788");
            st.set_value(initial_url, window, cx);
            st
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
            bridge_input,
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
        // GPUI RenderImage dùng định dạng BGRA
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
        bridge_online: bool,
        status_msg: String,
        qr_b64: Option<String>,
        qr_pin: String,
        qr_busy: bool,
        pal: crate::ui::theme::Palette,
    ) -> AnyElement {
        let st_qr = self.store.clone();
        let st_retry = self.store.clone();
        let st_save = self.store.clone();
        let bridge_inp = self.bridge_input.clone();

        let qr_render = qr_b64.as_deref().and_then(|b| self.decode_qr_image(b));

        let mut card = div()
            .w(px(460.0))
            .p(px(24.0))
            .rounded(px(16.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border_strong)
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.0))
            // Logo LINE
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
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(8.0))
                    .bg(if bridge_online {
                        hexa(LINE_GREEN, 0.14)
                    } else {
                        hexa(0xf59e0b, 0.14)
                    })
                    .text_size(px(12.0))
                    .text_color(if bridge_online {
                        gpui::rgb(LINE_GREEN)
                    } else {
                        gpui::rgb(0xf59e0b)
                    })
                    .child(if status_msg.is_empty() {
                        "Sẵn sàng kết nối NUC LINE Bridge".to_string()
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
                            .size(px(210.0))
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

        card = card
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("line-btn-qr-start")
                            .px(px(16.0))
                            .py(px(9.0))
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
                            } else {
                                "Tạo mã QR đăng nhập LINE"
                            }),
                    )
                    .child(
                        div()
                            .id("line-btn-check-bridge")
                            .px(px(12.0))
                            .py(px(9.0))
                            .rounded(px(10.0))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .text_size(px(12.5))
                            .text_color(pal.text)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_check_health_and_sync(st_retry.clone(), cx);
                            })
                            .child("Kiểm tra NUC"),
                    ),
            )
            // Cấu hình địa chỉ NUC Bridge
            .child(
                div()
                    .w_full()
                    .pt(px(10.0))
                    .border_t_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(pal.muted)
                            .child("Địa chỉ cầu nối NUC LINE Bridge:"),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().flex_1().child(Input::new(&self.bridge_input)))
                            .child(
                                div()
                                    .id("line-save-bridge-url")
                                    .px(px(11.0))
                                    .py(px(7.0))
                                    .rounded(px(8.0))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(px(12.0))
                                    .text_color(pal.text)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let u = bridge_inp.read(cx).value().to_string();
                                        line_actions::line_save_bridge_url(st_save.clone(), u, cx);
                                    })
                                    .child("Lưu"),
                            ),
                    ),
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
            bridge_online,
            logged_in,
            profile,
            status_msg,
            qr_b64,
            qr_pin,
            qr_busy,
            convs,
            active_chat,
            msgs,
        ) = {
            let s = self.store.read(cx);
            (
                palette(&s.shell_settings.theme),
                s.line_bridge_online,
                s.line_logged_in,
                s.line_profile.clone(),
                s.line_status_msg.clone(),
                s.line_qr_png_b64.clone(),
                s.line_qr_pin.clone(),
                s.line_qr_busy,
                s.line_conversations.clone(),
                s.line_active_chat.clone(),
                s.line_messages.clone(),
            )
        };

        if !logged_in {
            return self.render_login_screen(
                bridge_online,
                status_msg,
                qr_b64,
                qr_pin,
                qr_busy,
                pal,
            );
        }

        let my_name = profile
            .as_ref()
            .map(|p| p.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "LINE".to_string());

        let st_refresh = self.store.clone();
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
                    .child("Chưa có hội thoại LINE nào. Bấm Làm mới để đồng bộ từ NUC."),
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
                        .child(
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
                                .child(initial),
                        )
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
            .child(conv_list);

        // --- Cột phải: Khung chat LINE ---
        let active_title = active_chat
            .as_ref()
            .and_then(|cid| convs.iter().find(|c| &c.id == cid).map(|c| c.name.clone()))
            .unwrap_or_default();

        let right_pane: AnyElement = if active_chat.is_none() {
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
                let bubble = div()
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
                    .gap(px(2.0))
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
                    );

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

            let st_img = self.store.clone();
            let st_ss = self.store.clone();
            let st_send_btn = self.store.clone();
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
                        .py(px(12.0))
                        .bg(pal.surface)
                        .border_b_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(14.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text)
                                .child(active_title),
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
                                .id("line-btn-img")
                                .size(px(32.0))
                                .rounded(px(8.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover_subtle))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_pick_and_send_image(st_img.clone(), cx);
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
                                    line_actions::line_screenshot_and_send(st_ss.clone(), true, cx);
                                })
                                .child(icon(IconKind::Screenshot, 17.0, pal.muted)),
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
