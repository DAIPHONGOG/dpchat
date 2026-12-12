//! Hộp thoại "Gửi danh thiếp": chọn một người bạn (tìm theo tên, lọc theo phân loại, nhóm A–Z)
//! rồi gửi danh thiếp của họ vào hội thoại đang mở.
//!
//! Chỉ liệt kê bạn bè của mình, không tra cứu người lạ, nên không đi vòng qua thiết lập riêng tư
//! của người khác (danh thiếp chỉ mang uid + mã QR như danh thiếp Zalo chính thức).

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, ElementId, Entity, FontWeight, SharedString, Subscription, Window, div,
    px,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};

use crate::api::FriendItem;
use crate::app::{AppStore, chat_actions};
use crate::i18n::{Lang, t};
use crate::ui::common::{action_btn, modal_backdrop, modal_header, render_avatar};
use crate::ui::sidebar::fold_vi_search;
use crate::ui::theme::{Palette, hexa, palette};

/// Số dòng tối đa dựng cùng lúc để cuộn mượt khi danh bạ rất lớn (tìm kiếm sẽ thu hẹp lại).
const MAX_ROWS: usize = 400;

pub struct SendCardModalView {
    store: Entity<AppStore>,
    search_input: Entity<InputState>,
    selected: Option<String>,
    label: Option<i64>,
    was_open: bool,
    last_lang: Lang,
    _subscriptions: Vec<Subscription>,
}

/// Chữ cái nhóm A–Z (bỏ dấu); ký tự khác chữ cái gom vào `#`.
fn group_letter(name: &str) -> char {
    let folded = fold_vi_search(name);
    match folded.chars().find(|c| !c.is_whitespace()) {
        Some(c) if c.is_ascii_alphabetic() => c.to_ascii_uppercase(),
        _ => '#',
    }
}

/// Lọc + sắp xếp danh sách bạn bè theo tên (bỏ dấu), áp dụng từ khoá và phân loại.
fn filter_friends(
    friends: &[FriendItem],
    query: &str,
    label_uids: Option<&[String]>,
) -> Vec<FriendItem> {
    let q = fold_vi_search(query.trim());
    let mut out: Vec<FriendItem> = friends
        .iter()
        .filter(|f| !f.uid.trim().is_empty())
        .filter(|f| {
            label_uids.is_none_or(|uids| {
                uids.iter()
                    .any(|u| u == &f.uid || u.strip_prefix('u') == Some(f.uid.as_str()))
            })
        })
        .filter(|f| {
            q.is_empty()
                || fold_vi_search(&f.name).contains(&q)
                || fold_vi_search(&f.zalo_name).contains(&q)
        })
        .cloned()
        .collect();
    out.sort_by_key(|f| fold_vi_search(&f.name));
    out
}

fn radio(checked: bool, pal: Palette) -> AnyElement {
    div()
        .size(px(18.0))
        .rounded_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(if checked { pal.accent } else { pal.border_strong })
        .when(checked, |el| {
            el.child(div().size(px(10.0)).rounded_full().bg(pal.accent))
        })
        .into_any_element()
}

impl SendCardModalView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let lang = store.read(cx).lang();
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Tìm danh thiếp theo tên",
                "Search contact by name",
            ))
        });
        let mut subs = Vec::new();
        subs.push(cx.observe(&store, |this, store, cx| {
            if !store.read(cx).send_card_open {
                this.was_open = false;
                this.selected = None;
                this.label = None;
            }
            cx.notify();
        }));
        subs.push(
            cx.subscribe_in(&search_input, window, |_this, _inp, _ev: &InputEvent, _w, cx| {
                cx.notify();
            }),
        );
        Self {
            store,
            search_input,
            selected: None,
            label: None,
            was_open: false,
            last_lang: lang,
            _subscriptions: subs,
        }
    }

    fn close(store: &Entity<AppStore>, cx: &mut gpui::App) {
        store.update(cx, |s, cx| {
            s.send_card_open = false;
            cx.notify();
        });
    }
}

impl Render for SendCardModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (open, lang, theme, friends, labels) = {
            let s = self.store.read(cx);
            (
                s.send_card_open,
                s.lang(),
                s.shell_settings.theme.clone(),
                s.friends.clone(),
                s.conv_labels.clone(),
            )
        };
        if !open {
            self.was_open = false;
            return div().into_any_element();
        }
        if !self.was_open {
            self.was_open = true;
            self.selected = None;
            self.label = None;
            self.search_input
                .update(cx, |st, cx| st.set_value("", window, cx));
            let input = self.search_input.clone();
            cx.defer_in(window, move |_, window, cx| {
                input.update(cx, |st, cx| st.focus(window, cx));
            });
        }
        if self.last_lang != lang {
            self.last_lang = lang;
            self.search_input.update(cx, |st, cx| {
                st.set_placeholder(
                    t(lang, "Tìm danh thiếp theo tên", "Search contact by name"),
                    window,
                    cx,
                );
            });
        }

        let pal = palette(&theme);
        let query = self.search_input.read(cx).value().to_string();
        let label_uids: Option<Vec<String>> = self
            .label
            .and_then(|id| labels.iter().find(|l| l.id == id))
            .map(|l| l.conversations.clone());
        let rows = filter_friends(&friends, &query, label_uids.as_deref());
        let total_matches = rows.len();

        // Hàng chip phân loại: "Tất cả" + các nhãn của tôi.
        let mut chips = div().flex().flex_wrap().items_center().gap(px(6.0));
        let chip = |id: SharedString,
                    text: String,
                    active: bool,
                    target: Option<i64>,
                    cx: &mut Context<Self>|
         -> AnyElement {
            div()
                .id(ElementId::Name(id))
                .px(px(11.0))
                .py(px(4.0))
                .rounded_full()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .bg(if active { pal.accent } else { pal.surface2 })
                .text_color(if active { pal.accent_ink } else { pal.text2 })
                .hover(move |s| s.bg(if active { pal.accent2 } else { pal.surface3 }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.label = target;
                    cx.notify();
                }))
                .child(text)
                .into_any_element()
        };
        chips = chips.child(chip(
            "sc-chip-all".into(),
            t(lang, "Tất cả", "All").to_string(),
            self.label.is_none(),
            None,
            cx,
        ));
        for l in labels.iter().filter(|l| !l.text.trim().is_empty()) {
            chips = chips.child(chip(
                format!("sc-chip-{}", l.id).into(),
                l.text.clone(),
                self.label == Some(l.id),
                Some(l.id),
                cx,
            ));
        }

        let mut list = div()
            .id("send-card-list")
            .h(px(320.0))
            .overflow_y_scroll()
            .flex()
            .flex_col();
        if rows.is_empty() {
            list = list.child(
                div()
                    .py(px(28.0))
                    .text_center()
                    .text_size(px(12.5))
                    .text_color(pal.muted)
                    .child(t(
                        lang,
                        "Không tìm thấy người phù hợp.",
                        "No matching contacts.",
                    )),
            );
        } else {
            let mut last_letter: Option<char> = None;
            for f in rows.into_iter().take(MAX_ROWS) {
                let letter = group_letter(&f.name);
                if last_letter != Some(letter) {
                    last_letter = Some(letter);
                    list = list.child(
                        div()
                            .px(px(6.0))
                            .pt(px(10.0))
                            .pb(px(4.0))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .child(letter.to_string()),
                    );
                }
                let is_on = self.selected.as_deref() == Some(f.uid.as_str());
                let uid_click = f.uid.clone();
                let sub = if !f.zalo_name.trim().is_empty() && f.zalo_name.trim() != f.name.trim() {
                    Some(f.zalo_name.clone())
                } else {
                    None
                };
                let av = render_avatar(&self.store, &f.avatar, &f.name, 36.0, false, pal, cx);
                list = list.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!("sc-row-{}", f.uid))))
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(9.0))
                        .cursor_pointer()
                        .bg(if is_on { pal.accent_soft } else { hexa(0, 0.0) })
                        .hover(move |s| s.bg(if is_on { pal.accent_soft } else { pal.hover_subtle }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected = Some(uid_click.clone());
                            cx.notify();
                        }))
                        .child(radio(is_on, pal))
                        .child(av)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(f.name.clone()),
                                )
                                .when_some(sub, |el, sub| {
                                    el.child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(pal.muted)
                                            .truncate()
                                            .child(sub),
                                    )
                                }),
                        ),
                );
            }
            if total_matches > MAX_ROWS {
                list = list.child(
                    div()
                        .py(px(10.0))
                        .text_center()
                        .text_size(px(11.5))
                        .text_color(pal.muted)
                        .child(t(
                            lang,
                            "Còn nhiều người khác, hãy nhập tên để thu hẹp.",
                            "More contacts match, type a name to narrow down.",
                        )),
                );
            }
        }

        let can_send = self.selected.is_some();
        let st_close_bg = self.store.clone();
        let st_close_hdr = self.store.clone();
        let st_close_btn = self.store.clone();

        let dialog = div()
            .w(px(460.0))
            .max_w(px(520.0))
            .rounded(px(16.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .flex()
            .flex_col()
            .child(modal_header(
                t(lang, "Gửi danh thiếp", "Send contact card"),
                pal,
                move |_, cx| Self::close(&st_close_hdr, cx),
            ))
            .child(
                div()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(Input::new(&self.search_input).small().cleanable(true))
                    .child(chips)
                    .child(div().h(px(1.0)).w_full().bg(pal.border))
                    .child(list),
            )
            .child(
                div()
                    .px(px(16.0))
                    .py(px(12.0))
                    .border_t_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(action_btn(
                        "sc-cancel",
                        t(lang, "Hủy", "Cancel"),
                        false,
                        false,
                        pal,
                        move |_, cx| Self::close(&st_close_btn, cx),
                    ))
                    .child(
                        div()
                            .id("sc-submit")
                            .px(px(14.0))
                            .py(px(7.0))
                            .rounded(px(9.0))
                            .bg(if can_send { pal.accent } else { pal.surface3 })
                            .text_color(if can_send { pal.accent_ink } else { pal.muted })
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(can_send, |el| {
                                el.cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent2))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let Some(uid) = this.selected.clone() else {
                                            return;
                                        };
                                        Self::close(&this.store, cx);
                                        chat_actions::send_contact_card_now(
                                            this.store.clone(),
                                            uid,
                                            cx,
                                        );
                                    }))
                            })
                            .child(t(lang, "Gửi danh thiếp", "Send card")),
                    ),
            )
;

        modal_backdrop(
            "send-card-backdrop",
            pal,
            move |_, cx| Self::close(&st_close_bg, cx),
            dialog,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(uid: &str, name: &str, zalo: &str) -> FriendItem {
        FriendItem {
            uid: uid.into(),
            name: name.into(),
            zalo_name: zalo.into(),
            ..Default::default()
        }
    }

    #[test]
    fn group_letter_folds_vietnamese_and_buckets_symbols() {
        assert_eq!(group_letter("Ánh Nguyễn"), 'A');
        assert_eq!(group_letter("đức"), 'D');
        assert_eq!(group_letter("+84 972"), '#');
        assert_eq!(group_letter(""), '#');
    }

    #[test]
    fn filter_friends_sorts_searches_and_filters_by_label() {
        let friends = vec![
            f("3", "Zin", ""),
            f("1", "Ánh Nguyễn", "Anh"),
            f("2", "A Hướng", ""),
            f("", "Không uid", ""),
        ];
        let all = filter_friends(&friends, "", None);
        assert_eq!(
            all.iter().map(|x| x.uid.as_str()).collect::<Vec<_>>(),
            ["2", "1", "3"]
        );
        // Tìm không dấu, khớp cả tên Zalo.
        let q = filter_friends(&friends, "nguyen", None);
        assert_eq!(q.len(), 1);
        assert_eq!(filter_friends(&friends, "anh", None).len(), 1);
        // Lọc theo nhãn: hỗ trợ uid trần và tiền tố `u`.
        let uids = vec!["u1".to_string(), "3".to_string()];
        let l = filter_friends(&friends, "", Some(&uids));
        assert_eq!(
            l.iter().map(|x| x.uid.as_str()).collect::<Vec<_>>(),
            ["1", "3"]
        );
    }
}
