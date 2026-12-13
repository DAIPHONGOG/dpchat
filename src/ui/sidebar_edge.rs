//! Tay nắm giọt nước đàn hồi (Slime Droplet), dải cảm ứng mép trái,
//! Quick Unread Peek và Stack Bubble tin nhắn mới cho chế độ thu gọn Sidebar desktop (#31).
//!
//! 100% Pure Rust + GPUI (`PathBuilder`, `canvas`, `linear_gradient`, `with_animation`):
//! - Giọt nước đồng màu nền sidebar (`pal.bg2`), đường viền mờ dần về 0% ở điểm tiếp giáp tường
//!   nên không bị lẹm hoặc kép nét với đường kẻ dọc sidebar.
//! - Khi đang mở sidebar: chỉ mọc đàn hồi `<` lúc hover vào sidebar/giọt.
//! - Khi đang thu gọn: ẩn cả Rail + Sidebar; giọt bám mép trái `x = 0`, đổi sang liquid gradient
//!   (Đỏ nổi bật hoặc Theo màu Primary kèm chữ tương phản WCAG) khi có tin chưa đọc.
//! - Hỗ trợ kéo dọc lên/xuống dạng slime (co giãn đuôi theo tốc độ kéo) và nhớ vị trí Y.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, ElementId, Entity, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement, Path, PathBuilder,
    Pixels, Point, SharedString, StatefulInteractiveElement as _, Styled, Window, canvas, div,
    ease_out_quint, linear_color_stop, linear_gradient, point, px,
};

use crate::api;
use crate::app::{AppStore, CollapsedPeekBubble, chat_actions};
use crate::i18n::{Lang, t};
use crate::ui::common::{count_badge, render_avatar};
use crate::ui::icons::{IconKind, icon};
use crate::ui::theme::{Palette, contrast_ink_for_rgb, hex, hexa, mix_rgb};

/// Chiều cao khoảng đệm dọc trên/dưới dành cho đuôi slime khi kéo giãn.
pub const DROPLET_PAD_Y: f32 = 32.0;
/// Khoảng cách mỗi slot bubble nổi (60px thẻ + 8px khe hở).
pub const PEEK_SLOT_H: f32 = 60.0;
pub const PEEK_SLOT_PITCH: f32 = 68.0;
/// Vùng an toàn theo chiều dọc giữa Chat Header (56px) và Composer (66px).
const TOP_SAFE_PX: f32 = 66.0;
const BOT_SAFE_MARGIN_PX: f32 = 76.0;

/// Thông số hình học của giọt nước slime.
#[derive(Clone, Copy, Debug)]
pub struct DropletGeom {
    pub width: f32,
    pub height: f32,
    pub fullness: f32, // 0.30..=0.92
    pub skew: f32,     // -24.0..=24.0 (kéo xuống > 0, kéo lên < 0)
}

impl DropletGeom {
    pub fn from_settings(w: u16, h: u16, fullness_pct: u8, skew: f32) -> Self {
        Self {
            width: (w as f32).clamp(16.0, 42.0),
            height: (h as f32).clamp(64.0, 156.0),
            fullness: (fullness_pct as f32 / 100.0).clamp(0.30, 0.92),
            skew: skew.clamp(-24.0, 24.0),
        }
    }

    #[inline]
    pub fn canvas_width(&self) -> f32 {
        (self.width + 14.0).ceil()
    }

    #[inline]
    pub fn canvas_height(&self) -> f32 {
        (self.height + DROPLET_PAD_Y * 2.0).ceil()
    }

    #[inline]
    pub fn eff_width(&self) -> f32 {
        let stretch_mag = (self.skew.abs() / 28.0).min(1.0);
        self.width * (1.0 - 0.14 * stretch_mag)
    }

    #[inline]
    pub fn glyph_center_x(&self) -> f32 {
        self.eff_width() * 0.48
    }

    #[inline]
    pub fn glyph_shift_y(&self) -> f32 {
        self.skew * 0.28
    }

    /// Tính các toạ độ điểm neo và điểm điều khiển cho 4 đoạn cubic-bezier mượt C1.
    fn control_points(&self) -> DropletControls {
        let eff_w = self.eff_width();
        let extra_top = self.skew.max(0.0) * 1.15;
        let extra_bot = (-self.skew).max(0.0) * 1.15;

        let top_y = DROPLET_PAD_Y - extra_top;
        let bot_y = DROPLET_PAD_Y + self.height + extra_bot;
        let mid_y = DROPLET_PAD_Y + self.height * 0.5 + self.skew * 0.28;

        let half_top = (mid_y - top_y).max(8.0);
        let half_bot = (bot_y - mid_y).max(8.0);
        let f = self.fullness;

        let belly_top = half_top * (0.26 + 0.34 * f);
        let belly_bot = half_bot * (0.26 + 0.34 * f);
        let neck_top = half_top * (0.30 + 0.14 * (1.0 - f)) + extra_top * 0.35;
        let neck_bot = half_bot * (0.30 + 0.14 * (1.0 - f)) + extra_bot * 0.35;

        let inf_x = eff_w * (0.44 + 0.14 * f);
        let inf_top_y = top_y + half_top * (0.46 - 0.10 * f);
        let inf_bot_y = bot_y - half_bot * (0.46 - 0.10 * f);

        let edge_x = -0.5f32;
        let taper = 12.0f32.min(half_top * 0.28).min(half_bot * 0.28);

        DropletControls {
            edge_x,
            eff_w,
            top_y,
            mid_y,
            bot_y,
            belly_top,
            belly_bot,
            neck_top,
            neck_bot,
            inf_x,
            inf_top_y,
            inf_bot_y,
            half_top,
            half_bot,
            taper,
        }
    }

    fn build_fill_path(&self, origin: Point<Pixels>) -> Option<Path> {
        let c = self.control_points();
        let pt = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
        let mut pb = PathBuilder::fill();
        pb.move_to(pt(c.edge_x, c.top_y));
        // 1. Cổ lõm trên -> điểm uốn trên
        pb.cubic_bezier_to(
            pt(c.inf_x, c.inf_top_y),
            pt(c.edge_x, c.top_y + c.neck_top),
            pt(c.inf_x * 0.32, c.inf_top_y - c.half_top * 0.12),
        );
        // 2. Điểm uốn trên -> bụng lồi giữa
        pb.cubic_bezier_to(
            pt(c.eff_w, c.mid_y),
            pt(
                c.inf_x + (c.eff_w - c.inf_x) * 0.65,
                c.inf_top_y + (c.mid_y - c.inf_top_y) * 0.22,
            ),
            pt(c.eff_w, c.mid_y - c.belly_top),
        );
        // 3. Bụng lồi giữa -> điểm uốn dưới
        pb.cubic_bezier_to(
            pt(c.inf_x, c.inf_bot_y),
            pt(c.eff_w, c.mid_y + c.belly_bot),
            pt(
                c.inf_x + (c.eff_w - c.inf_x) * 0.65,
                c.inf_bot_y - (c.inf_bot_y - c.mid_y) * 0.22,
            ),
        );
        // 4. Điểm uốn dưới -> cổ lõm dưới
        pb.cubic_bezier_to(
            pt(c.edge_x, c.bot_y),
            pt(c.inf_x * 0.32, c.inf_bot_y + c.half_bot * 0.12),
            pt(c.edge_x, c.bot_y - c.neck_bot),
        );
        // Cầu nối thuôn về -1.5 để xoá sạch vạch chia giữa sidebar và giọt mà không lẹm 2 đầu mút
        pb.line_to(pt(-1.5, c.bot_y - c.taper));
        pb.line_to(pt(-1.5, c.top_y + c.taper));
        pb.close();
        pb.build().ok()
    }

    fn build_rim_path(&self, origin: Point<Pixels>) -> Option<Path> {
        let c = self.control_points();
        let pt = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
        let mut pb = PathBuilder::stroke(px(1.0));
        pb.move_to(pt(c.edge_x, c.top_y));
        pb.cubic_bezier_to(
            pt(c.inf_x, c.inf_top_y),
            pt(c.edge_x, c.top_y + c.neck_top),
            pt(c.inf_x * 0.32, c.inf_top_y - c.half_top * 0.12),
        );
        pb.cubic_bezier_to(
            pt(c.eff_w, c.mid_y),
            pt(
                c.inf_x + (c.eff_w - c.inf_x) * 0.65,
                c.inf_top_y + (c.mid_y - c.inf_top_y) * 0.22,
            ),
            pt(c.eff_w, c.mid_y - c.belly_top),
        );
        pb.cubic_bezier_to(
            pt(c.inf_x, c.inf_bot_y),
            pt(c.eff_w, c.mid_y + c.belly_bot),
            pt(
                c.inf_x + (c.eff_w - c.inf_x) * 0.65,
                c.inf_bot_y - (c.inf_bot_y - c.mid_y) * 0.22,
            ),
        );
        pb.cubic_bezier_to(
            pt(c.edge_x, c.bot_y),
            pt(c.inf_x * 0.32, c.inf_bot_y + c.half_bot * 0.12),
            pt(c.edge_x, c.bot_y - c.neck_bot),
        );
        pb.build().ok()
    }

    fn build_specular_path(&self, origin: Point<Pixels>) -> Option<Path> {
        let c = self.control_points();
        if c.eff_w < 14.0 {
            return None;
        }
        let pt = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
        // Nét ánh sáng thuỷ tinh siêu mảnh (0.85px), ngắn gọn ôm vai trên-phải của giọt
        let mut pb = PathBuilder::stroke(px(0.85));
        pb.move_to(pt(c.eff_w * 0.62, c.mid_y - c.belly_top * 0.54));
        pb.cubic_bezier_to(
            pt(c.eff_w - 2.3, c.mid_y - c.belly_top * 0.02),
            pt(c.eff_w - 2.1, c.mid_y - c.belly_top * 0.36),
            pt(c.eff_w - 2.2, c.mid_y - c.belly_top * 0.16),
        );
        pb.build().ok()
    }

    /// Tạo bản mở rộng nhẹ về phía bụng phải để vẽ hào quang lỏng (liquid glow) khi có tin chưa đọc.
    fn expanded(&self, pad_w: f32, pad_h: f32) -> Self {
        Self {
            width: self.width + pad_w,
            height: self.height + pad_h * 2.0,
            fullness: self.fullness,
            skew: self.skew,
        }
    }
}

/// Đường cong trượt mượt chuẩn drawer (`ease-out-quart`, phản hồi tức thì và êm khi dừng).
#[inline]
pub fn ease_drawer(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(4)
}

/// Một bước mô phỏng lò xo slime 120Hz (bám vị trí Y + độ giãn đuôi rung thạch khi thả tay).
/// Trả về `true` khi đã dừng hoàn toàn để vòng lặp tự ngủ (`0% CPU`).
#[allow(clippy::too_many_arguments)]
pub fn step_slime_spring(
    dt: f32,
    is_dragging: bool,
    stage_h: f32,
    target_ratio: f32,
    y_ratio: &mut f32,
    vel_y_px: &mut f32,
    skew: &mut f32,
    skew_vel: &mut f32,
) -> bool {
    let dt = dt.clamp(0.004, 0.032);
    let h = stage_h.max(200.0);
    let target_y = target_ratio.clamp(0.12, 0.88) * h;
    let mut cur_y = y_ratio.clamp(0.12, 0.88) * h;

    // 1) Lò xo bám vị trí dọc Y
    let (k_pos, d_pos) = if is_dragging {
        (380.0f32, 26.0f32)
    } else {
        (260.0f32, 22.0f32)
    };
    let force_y = (target_y - cur_y) * k_pos - *vel_y_px * d_pos;
    *vel_y_px += force_y * dt;
    cur_y += *vel_y_px * dt;
    *y_ratio = (cur_y / h).clamp(0.12, 0.88);

    // 2) Lò xo giãn đuôi slime theo vận tốc dọc (hơi underdamped -> rung thạch mềm khi dừng!)
    let target_skew = (*vel_y_px * 0.038).clamp(-24.0, 24.0);
    let force_skew = (target_skew - *skew) * 240.0 - *skew_vel * 12.5;
    *skew_vel += force_skew * dt;
    *skew = (*skew + *skew_vel * dt).clamp(-24.0, 24.0);

    let settled = !is_dragging
        && (target_y - cur_y).abs() < 0.15
        && vel_y_px.abs() < 0.3
        && skew.abs() < 0.1
        && skew_vel.abs() < 0.3;
    if settled {
        *y_ratio = target_ratio.clamp(0.12, 0.88);
        *vel_y_px = 0.0;
        *skew = 0.0;
        *skew_vel = 0.0;
    }
    settled
}

struct DropletControls {
    edge_x: f32,
    eff_w: f32,
    top_y: f32,
    mid_y: f32,
    bot_y: f32,
    belly_top: f32,
    belly_bot: f32,
    neck_top: f32,
    neck_bot: f32,
    inf_x: f32,
    inf_top_y: f32,
    inf_bot_y: f32,
    half_top: f32,
    half_bot: f32,
    taper: f32,
}

/// Ràng buộc vị trí `top` của popup / stack bubble nằm gọn trong vùng an toàn giữa
/// Chat Header (`66px`) và Composer (`stage_h - 76px`) để không bao giờ bị chèn hoặc cắt.
pub fn clamp_safe_top(ideal_top: f32, box_h: f32, stage_h: f32) -> f32 {
    let bot_safe = (stage_h - BOT_SAFE_MARGIN_PX).max(TOP_SAFE_PX + 80.0);
    let max_top = (bot_safe - box_h).max(TOP_SAFE_PX);
    ideal_top.clamp(TOP_SAFE_PX, max_top)
}

/// Tính toạ độ tâm Y (px) của giọt nước từ tỉ lệ `y_ratio` và chiều cao vùng làm việc.
pub fn droplet_center_y(y_ratio: f32, drop_h: f32, stage_h: f32) -> f32 {
    let min_y = (drop_h * 0.55 + 16.0).max(TOP_SAFE_PX);
    let max_y = (stage_h - min_y).max(min_y + 10.0);
    (stage_h * y_ratio.clamp(0.12, 0.88)).clamp(min_y, max_y)
}

/// Dựng canvas vẽ giọt nước slime dùng chung 1:1 giữa Shell thật và khung Preview trong Cài đặt.
fn build_droplet_canvas(
    geom: DropletGeom,
    show_unread_dye: bool,
    is_hovered: bool,
    drop_base_rgb: u32,
    pal: Palette,
) -> AnyElement {
    let cw = geom.canvas_width();
    let ch = geom.canvas_height();
    let sidebar_bg_rgb = if pal.is_dark { 0x0b0f17 } else { 0xffffff };
    // Khi có tin chưa đọc: liquid dye đậm căng ở bụng phải.
    let dye_left = if pal.is_dark {
        hexa(mix_rgb(sidebar_bg_rgb, drop_base_rgb, 0.26), 0.78)
    } else {
        hexa(mix_rgb(0xffffff, drop_base_rgb, 0.26), 0.82)
    };
    let dye_right = if pal.is_dark {
        hex(mix_rgb(drop_base_rgb, 0xffffff, 0.14))
    } else {
        hex(mix_rgb(drop_base_rgb, 0x0b1220, 0.16))
    };
    // Khi chưa có tin mới: phủ sắc nhạt theo màu Primary setup đủ tách biệt nhẹ khỏi nền chung.
    let idle_left_mix = if pal.is_dark {
        if is_hovered { 0.14 } else { 0.09 }
    } else if is_hovered {
        0.11
    } else {
        0.07
    };
    let idle_right_mix = if pal.is_dark {
        if is_hovered { 0.34 } else { 0.24 }
    } else if is_hovered {
        0.25
    } else {
        0.17
    };
    let idle_left = hex(mix_rgb(sidebar_bg_rgb, pal.accent_rgb, idle_left_mix));
    let idle_right = hex(mix_rgb(sidebar_bg_rgb, pal.accent_rgb, idle_right_mix));

    // 3 lớp hào quang mỏng siêu dịu (không tạo bậc thô quanh giọt)
    let glow_1 = hexa(drop_base_rgb, if pal.is_dark { 0.085 } else { 0.055 });
    let glow_2 = hexa(drop_base_rgb, if pal.is_dark { 0.045 } else { 0.030 });
    let glow_3 = hexa(drop_base_rgb, if pal.is_dark { 0.020 } else { 0.014 });

    let rim_right = if show_unread_dye {
        hexa(mix_rgb(drop_base_rgb, 0xffffff, 0.54), 0.62)
    } else if pal.is_dark {
        hexa(pal.accent_rgb, if is_hovered { 0.48 } else { 0.34 })
    } else {
        hexa(pal.accent_rgb, if is_hovered { 0.42 } else { 0.28 })
    };
    let rim_left = if show_unread_dye {
        hexa(mix_rgb(drop_base_rgb, 0xffffff, 0.45), 0.0)
    } else {
        hexa(pal.accent_rgb, 0.0)
    };

    let spec_top = hexa(0xffffff, 0.28);
    let spec_bot = hexa(0xffffff, 0.0);
    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            let origin = bounds.origin;
            if show_unread_dye {
                for (pad_w, pad_h, col) in [
                    (3.4f32, 2.4f32, glow_3),
                    (2.1f32, 1.5f32, glow_2),
                    (1.0f32, 0.8f32, glow_1),
                ] {
                    let g = geom.expanded(pad_w, pad_h);
                    if let Some(p) = g.build_fill_path(point(origin.x, origin.y - px(pad_h))) {
                        window.paint_path(p, col);
                    }
                }
            }
            if let Some(fill_path) = geom.build_fill_path(origin) {
                if show_unread_dye {
                    window.paint_path(
                        fill_path,
                        linear_gradient(
                            90.0,
                            linear_color_stop(dye_left, 0.0),
                            linear_color_stop(dye_right, 0.48),
                        ),
                    );
                } else {
                    window.paint_path(
                        fill_path,
                        linear_gradient(
                            90.0,
                            linear_color_stop(idle_left, 0.0),
                            linear_color_stop(idle_right, 0.62),
                        ),
                    );
                }
            }
            if show_unread_dye {
                if let Some(spec_path) = geom.build_specular_path(origin) {
                    window.paint_path(
                        spec_path,
                        linear_gradient(
                            150.0,
                            linear_color_stop(spec_top, 0.0),
                            linear_color_stop(spec_bot, 0.85),
                        ),
                    );
                }
            }
            if let Some(rim_path) = geom.build_rim_path(origin) {
                window.paint_path(
                    rim_path,
                    linear_gradient(
                        90.0,
                        linear_color_stop(rim_left, 0.0),
                        linear_color_stop(rim_right, 0.55),
                    ),
                );
            }
        },
    )
    .w(px(cw))
    .h(px(ch))
    .into_any_element()
}

/// Khung xem trước trực tiếp tỷ lệ 1:1 (pixel thật) trong popup Chi tiết ẩn danh sách chat:
/// vẽ chính `DropletGeom` bám trên mép sidebar thật + thẻ bubble mẫu phản ánh ngay vạch đếm ngược.
#[allow(clippy::too_many_arguments)]
pub fn render_droplet_preview_stage(
    width: u16,
    height: u16,
    fullness_pct: u8,
    use_primary_dye: bool,
    preview_unread: bool,
    show_timer_bar: bool,
    lang: Lang,
    pal: Palette,
    on_toggle_state: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let geom = DropletGeom::from_settings(width, height, fullness_pct, 0.0);
    let stage_h = 160.0f32;
    let sidebar_w = 56.0f32;
    let cw = geom.canvas_width();
    let ch = geom.canvas_height();
    let drop_top = (stage_h * 0.5) - (DROPLET_PAD_Y + geom.height * 0.5);
    let drop_base_rgb = if use_primary_dye {
        pal.accent_rgb
    } else {
        0xe11d48
    };
    let canvas_el = build_droplet_canvas(geom, preview_unread, false, drop_base_rgb, pal);
    let glyph_w = (geom.glyph_center_x() * 2.0).max(16.0);
    let glyph_el: AnyElement = if preview_unread {
        div()
            .text_size(px(11.0))
            .font_weight(FontWeight::BOLD)
            .text_color(contrast_ink_for_rgb(drop_base_rgb))
            .child("7")
            .into_any_element()
    } else {
        icon(IconKind::ChevronRight, 13.0, pal.accent_fg).into_any_element()
    };

    let cb = std::rc::Rc::new(on_toggle_state);
    let cb_u = cb.clone();
    let cb_i = cb;

    let toggle_bar = div()
        .absolute()
        .top(px(7.0))
        .right(px(8.0))
        .p(px(2.0))
        .rounded(px(8.0))
        .bg(if pal.is_dark {
            hexa(0x0b0f17, 0.84)
        } else {
            hexa(0xffffff, 0.90)
        })
        .border_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .gap(px(2.0))
        .child(
            div()
                .id("scfg-prev-unread")
                .px(px(7.0))
                .py(px(2.5))
                .rounded(px(6.0))
                .bg(if preview_unread {
                    pal.accent_soft
                } else {
                    gpui::transparent_black()
                })
                .text_size(px(10.5))
                .font_weight(if preview_unread {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if preview_unread {
                    pal.accent_fg
                } else {
                    pal.muted
                })
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    cb_u(true, window, cx);
                })
                .child(t(lang, "Có tin mới", "Unread")),
        )
        .child(
            div()
                .id("scfg-prev-idle")
                .px(px(7.0))
                .py(px(2.5))
                .rounded(px(6.0))
                .bg(if !preview_unread {
                    pal.accent_soft
                } else {
                    gpui::transparent_black()
                })
                .text_size(px(10.5))
                .font_weight(if !preview_unread {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if !preview_unread {
                    pal.accent_fg
                } else {
                    pal.muted
                })
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    cb_i(false, window, cx);
                })
                .child(t(lang, "Bình thường", "Idle")),
        );

    let mut chat_side = div()
        .relative()
        .flex_1()
        .h_full()
        .bg(pal.chat_bg)
        .overflow_hidden()
        .child(toggle_bar)
        .child(
            div()
                .absolute()
                .bottom(px(6.0))
                .right(px(9.0))
                .text_size(px(10.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.faint)
                .child(format!("1:1 · {width}×{height}px · {fullness_pct}%")),
        );

    if preview_unread {
        let mut bbl = div()
            .absolute()
            .left(px(geom.width + 14.0))
            .top(px((stage_h - 54.0) * 0.5 + 4.0))
            .w(px(222.0))
            .h(px(54.0))
            .px(px(9.0))
            .rounded(px(12.0))
            .overflow_hidden()
            .bg(pal.glass)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(vec![BoxShadow {
                color: hexa(0x000000, if pal.is_dark { 0.36 } else { 0.12 }),
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(16.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .size(px(30.0))
                    .rounded_full()
                    .bg(pal.accent)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.accent_ink)
                    .child("Z"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.5))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(t(lang, "Nhóm dự án", "Project Team")),
                            )
                            .child(
                                div()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded_full()
                                    .bg(pal.accent)
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.accent_ink)
                                    .child("+2"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(pal.muted)
                            .truncate()
                            .child(t(
                                lang,
                                "Tin nhắn mới nổi cạnh giọt…",
                                "Floating message preview…",
                            )),
                    ),
            );
        if show_timer_bar {
            bbl = bbl.child(
                div()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .h(px(2.0))
                    .w(px(146.0))
                    .bg(pal.accent),
            );
        }
        chat_side = chat_side.child(bbl);
    }

    let sidebar_stub = div()
        .w(px(sidebar_w))
        .h_full()
        .flex_shrink_0()
        .bg(pal.bg2)
        .border_r_1()
        .border_color(pal.border)
        .p(px(9.0))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(9.0))
        .child(div().w_full().h(px(18.0)).rounded(px(6.0)).bg(pal.surface2))
        .child(div().w_full().h(px(26.0)).rounded(px(8.0)).bg(pal.accent_soft))
        .child(div().w_full().h(px(18.0)).rounded(px(6.0)).bg(pal.surface2));

    let droplet_overlay = div()
        .absolute()
        .left(px(sidebar_w))
        .top(px(drop_top))
        .w(px(cw))
        .h(px(ch))
        .child(canvas_el)
        .child(
            div()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .w(px(glyph_w))
                .h(px(ch))
                .flex()
                .items_center()
                .justify_center()
                .child(glyph_el),
        );

    div()
        .id("scfg-droplet-preview-stage")
        .relative()
        .w_full()
        .h(px(stage_h))
        .rounded(px(11.0))
        .border_1()
        .border_color(pal.border)
        .overflow_hidden()
        .flex()
        .flex_row()
        .child(sidebar_stub)
        .child(chat_side)
        .child(droplet_overlay)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub fn render_slime_droplet(
    geom: DropletGeom,
    left_px: f32,
    center_y_px: f32,
    nav_open: bool,
    sprouted: bool,
    unread: u32,
    use_primary_dye: bool,
    is_hovered: bool,
    is_dragging: bool,
    anim_mode: u8,
    anim_gen: u64,
    pal: Palette,
    on_mouse_down: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    on_mouse_up: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    // Khi hover nhẹ nhàng nở rộng thêm +1.6px để tạo cảm giác đàn hồi sống động kể cả khi chưa có số
    let draw_geom = if is_hovered && !is_dragging {
        DropletGeom {
            width: (geom.width + 1.6).min(44.0),
            ..geom
        }
    } else {
        geom
    };
    let cw = draw_geom.canvas_width();
    let ch = draw_geom.canvas_height();
    let anchor_top = center_y_px - (DROPLET_PAD_Y + draw_geom.height * 0.5);
    let show_unread_dye = !nav_open && unread > 0;

    let drop_base_rgb = if use_primary_dye {
        pal.accent_rgb
    } else {
        0xe11d48
    };
    let canvas_el = build_droplet_canvas(draw_geom, show_unread_dye, is_hovered, drop_base_rgb, pal);

    let glyph_w = (draw_geom.glyph_center_x() * 2.0).max(16.0);
    let glyph_el: AnyElement = if show_unread_dye {
        let count_txt = if unread > 99 {
            "99+".to_string()
        } else {
            unread.to_string()
        };
        let fg = contrast_ink_for_rgb(drop_base_rgb);
        div()
            .text_size(px(if unread > 99 { 9.5 } else { 11.0 }))
            .font_weight(FontWeight::BOLD)
            .text_color(fg)
            .child(count_txt)
            .into_any_element()
    } else {
        icon(
            if nav_open {
                IconKind::ChevronLeft
            } else {
                IconKind::ChevronRight
            },
            13.0,
            if is_hovered { pal.text } else { pal.accent_fg },
        )
        .into_any_element()
    };

    let base_btn = div()
        .id("sidebar-slime-droplet")
        .relative()
        .w(px(cw))
        .h(px(ch))
        .occlude()
        .cursor(if is_dragging {
            gpui::CursorStyle::ClosedHand
        } else {
            gpui::CursorStyle::PointingHand
        })
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            cx.stop_propagation();
            on_mouse_down(ev, window, cx);
        })
        .on_mouse_up(MouseButton::Left, move |ev, window, cx| {
            cx.stop_propagation();
            on_mouse_up(ev, window, cx);
        })
        .on_hover(move |hovered, window, cx| {
            on_hover(hovered, window, cx);
        })
        .child(canvas_el)
        .child(
            div()
                .absolute()
                .left(px(0.0))
                .top(px(geom.glyph_shift_y()))
                .w(px(glyph_w))
                .h(px(ch))
                .flex()
                .items_center()
                .justify_center()
                .child(glyph_el),
        );

    let anim_btn: AnyElement = if !sprouted {
        if anim_mode == 3 && anim_gen > 0 {
            // Thu gọn mượt giọt `<` khi chuột rời khỏi sidebar thay vì biến mất đột ngột
            div()
                .relative()
                .w(px(cw))
                .h(px(ch))
                .child(build_droplet_canvas(
                    draw_geom,
                    show_unread_dye,
                    false,
                    drop_base_rgb,
                    pal,
                ))
                .with_animation(
                    ("sidebar-droplet-anim", anim_gen),
                    Animation::new(Duration::from_millis(170)).with_easing(ease_out_quint()),
                    |el, delta| {
                        el.opacity((1.0 - delta).max(0.0))
                            .ml(px(-delta * 6.0))
                    },
                )
                .into_any_element()
        } else {
            div()
                .w(px(cw))
                .h(px(ch))
                .opacity(0.0)
                .into_any_element()
        }
    } else {
        let dur_ms = match anim_mode {
            2 => 300,
            1 => 235,
            _ => 220,
        };
        base_btn
            .with_animation(
                ("sidebar-droplet-anim", anim_gen),
                Animation::new(Duration::from_millis(dur_ms)).with_easing(ease_out_quint()),
                move |el, delta| match anim_mode {
                    2 => {
                        let bounce = (1.0 - delta) * (delta * std::f32::consts::PI).sin() * 4.2;
                        el.ml(px(bounce))
                    }
                    1 => {
                        let bounce = (1.0 - delta) * (delta * std::f32::consts::PI).sin() * 2.5;
                        el.ml(px(bounce))
                    }
                    _ => el
                        .opacity(0.25 + 0.75 * delta)
                        .ml(px(-(1.0 - delta) * 6.0)),
                },
            )
            .into_any_element()
    };

    div()
        .absolute()
        .left(px(left_px))
        .top(px(anchor_top))
        .w(px(cw))
        .h(px(ch))
        .child(anim_btn)
        .into_any_element()
}

/// Popover xem nhanh các hội thoại đang có tin chưa đọc khi rê chuột vào giọt đỏ (Mode Click).
#[allow(clippy::too_many_arguments)]
pub fn render_unread_peek_popover(
    store: &Entity<AppStore>,
    drop_w: f32,
    drop_y: f32,
    stage_h: f32,
    closing: bool,
    anim_gen: u64,
    lang: Lang,
    pal: Palette,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_expand_full: impl Fn(&mut Window, &mut App) + 'static,
    cx: &mut App,
) -> Option<AnyElement> {
    let unread_threads: Vec<api::Thread> = {
        let s = store.read(cx);
        let mut list: Vec<api::Thread> = s
            .threads
            .iter()
            .filter(|t| !t.hidden && !t.muted && t.unread > 0)
            .cloned()
            .collect();
        list.sort_by_key(|t| std::cmp::Reverse(t.last_ts));
        list
    };
    if unread_threads.is_empty() {
        return None;
    }

    let total_unread: u32 = unread_threads
        .iter()
        .map(|t| u32::try_from(t.unread.max(0)).unwrap_or(u32::MAX))
        .fold(0u32, |a, b| a.saturating_add(b));
    let avail_h = (stage_h - TOP_SAFE_PX - BOT_SAFE_MARGIN_PX).max(140.0);
    let list_max_h = (avail_h - 46.0).clamp(88.0, 260.0);
    let est_h = (44.0 + (unread_threads.len() as f32) * 54.0 + 12.0).min(44.0 + list_max_h);
    let safe_top = clamp_safe_top(drop_y - est_h * 0.5, est_h, stage_h);

    let mut rows = div()
        .id("unread-peek-list")
        .w_full()
        .max_h(px(list_max_h))
        .overflow_y_scroll()
        .p(px(6.0))
        .flex()
        .flex_col()
        .gap(px(3.0));

    for th in unread_threads.into_iter().take(24) {
        let st_sel = store.clone();
        let tid = th.id.clone();
        let av = render_avatar(store, &th.avatar, &th.name, 34.0, th.presence == "online", pal, cx);
        let badge_txt = if th.unread > 99 {
            "99+".to_string()
        } else {
            th.unread.to_string()
        };
        let prev_txt = if th.last.trim().is_empty() {
            t(lang, "Tin nhắn mới", "New message").to_string()
        } else {
            th.last.clone()
        };
        rows = rows.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "upeek-row-{}",
                    th.id
                ))))
                .w_full()
                .px(px(8.0))
                .py(px(6.5))
                .rounded(px(9.0))
                .flex()
                .items_center()
                .gap(px(9.0))
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface2))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    chat_actions::select_thread(st_sel.clone(), tid.clone(), cx);
                })
                .child(av)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.5))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .truncate()
                                .child(th.name),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(pal.muted)
                                .truncate()
                                .child(prev_txt),
                        ),
                )
                .child(count_badge(badge_txt, pal.badge, hex(0xffffff), true)),
        );
    }

    let card = div()
        .id("sidebar-unread-peek-popover")
        .absolute()
        .left(px(drop_w + 12.0))
        .top(px(safe_top))
        .w(px(300.0))
        .rounded(px(14.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.border_strong)
        .shadow(vec![BoxShadow {
            color: hexa(0x000000, if pal.is_dark { 0.48 } else { 0.16 }),
            offset: point(px(0.0), px(10.0)),
            blur_radius: px(28.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .overflow_hidden()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_hover(move |hovered, window, cx| on_hover(hovered, window, cx))
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .px(px(12.0))
                .py(px(9.0))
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
                        .gap(px(7.0))
                        .child(div().size(px(7.5)).rounded_full().bg(pal.badge))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(t(lang, "Hội thoại chưa đọc", "Unread chats")),
                        )
                        .child(
                            div()
                                .px(px(6.0))
                                .py(px(1.5))
                                .rounded_full()
                                .bg(pal.accent_soft)
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent_fg)
                                .child(total_unread.to_string()),
                        ),
                )
                .child(
                    div()
                        .id("upeek-expand-sidebar")
                        .px(px(8.0))
                        .py(px(3.5))
                        .rounded(px(7.0))
                        .bg(pal.accent_soft)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_fg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            on_expand_full(window, cx);
                        })
                        .child(t(lang, "Mở sidebar", "Open sidebar")),
                ),
        )
        .child(rows)
        .with_animation(
            (
                if closing {
                    "unread-peek-exit"
                } else {
                    "unread-peek-enter"
                },
                anim_gen,
            ),
            Animation::new(Duration::from_millis(if closing { 170 } else { 185 }))
                .with_easing(ease_out_quint()),
            move |el, delta| {
                let p = if closing { 1.0 - delta } else { delta };
                el.opacity(p).ml(px(-(1.0 - p) * 12.0))
            },
        );

    Some(card.into_any_element())
}

/// Stack tối đa 4 bubble tin nhắn mới nổi cạnh giọt nước (đẩy xuống dần hoặc bay lên đỉnh Slot 0).
#[allow(clippy::too_many_arguments)]
pub fn render_peek_bubble_stack(
    store: &Entity<AppStore>,
    bubbles: &[CollapsedPeekBubble],
    drop_w: f32,
    drop_y: f32,
    stage_h: f32,
    ttl_ms: u32,
    show_timer_bar: bool,
    pal: Palette,
    cx: &mut App,
) -> Option<AnyElement> {
    if bubbles.is_empty() {
        return None;
    }

    let stack_h = (bubbles.len() as f32) * PEEK_SLOT_PITCH - 8.0;
    let safe_top = clamp_safe_top(drop_y - PEEK_SLOT_H * 0.5, stack_h, stage_h);

    let mut host = div()
        .absolute()
        .left(px(drop_w + 12.0))
        .top(px(safe_top))
        .w(px(292.0))
        .h(px(stack_h.max(PEEK_SLOT_H)));

    for b in bubbles {
        let from_y = (b.slot_from as f32) * PEEK_SLOT_PITCH;
        let to_y = (b.slot_to as f32) * PEEK_SLOT_PITCH;
        let entering = b.entering;
        let promoted = b.promoted;
        let exiting = b.exiting;
        let tid_open = b.thread_id.clone();
        let tid_close = b.thread_id.clone();
        let st_open = store.clone();
        let st_close = store.clone();
        let st_hover = store.clone();
        let av = render_avatar(store, &b.avatar, &b.name, 36.0, false, pal, cx);
        let badge_txt = if b.unread_delta > 99 {
            "99+".to_string()
        } else {
            format!("+{}", b.unread_delta)
        };

        let mut card_inner = div()
            .id(ElementId::Name(SharedString::from(format!(
                "peek-bbl-{}",
                b.thread_id
            ))))
            .absolute()
            .left(px(0.0))
            .w(px(286.0))
            .h(px(PEEK_SLOT_H))
            .px(px(10.0))
            .rounded(px(13.0))
            .overflow_hidden()
            .bg(pal.glass)
            .border_1()
            .border_color(if promoted {
                pal.accent
            } else {
                pal.border_strong
            })
            .shadow(vec![BoxShadow {
                color: hexa(0x000000, if pal.is_dark { 0.46 } else { 0.14 }),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(22.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .occlude()
            .flex()
            .items_center()
            .gap(px(9.0))
            .cursor_pointer()
            .hover(move |s| s.border_color(pal.accent))
            .on_hover(move |hovered, _, cx| {
                st_hover.update(cx, |s, _| {
                    s.peek_hover_paused = *hovered;
                });
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                chat_actions::select_thread(st_open.clone(), tid_open.clone(), cx);
            })
            .child(av)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(b.name.clone()),
                            )
                            .child(
                                div()
                                    .px(px(5.5))
                                    .py(px(1.0))
                                    .rounded_full()
                                    .bg(pal.accent)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.accent_ink)
                                    .child(badge_txt),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(pal.muted)
                            .truncate()
                            .child(b.preview.clone()),
                    ),
            )
            .child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "peek-bbl-x-{}",
                        b.thread_id
                    ))))
                    .size(px(20.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let tid_fin = tid_close.clone();
                        st_close.update(cx, |s, cx| {
                            s.peek_hover_paused = false;
                            if s.mark_peek_bubble_exiting(&tid_close) {
                                cx.notify();
                                cx.spawn(async move |weak, cx| {
                                    cx.background_executor()
                                        .timer(Duration::from_millis(195))
                                        .await;
                                    let _ = weak.update(cx, |s, cx| {
                                        if s.dismiss_peek_bubble(&tid_fin, true) {
                                            cx.notify();
                                        }
                                    });
                                })
                                .detach();
                            }
                        });
                    })
                    .child(icon(IconKind::Close, 11.0, pal.muted)),
            );

        if show_timer_bar {
            let dur_ms = ttl_ms.clamp(1500, 15000) as u64;
            let bar = div()
                .absolute()
                .left_0()
                .bottom_0()
                .h(px(2.0))
                .bg(pal.accent)
                .with_animation(
                    ElementId::Name(SharedString::from(format!(
                        "peek-bbl-bar-{}-{}",
                        b.thread_id, b.anim_gen
                    ))),
                    Animation::new(Duration::from_millis(dur_ms)),
                    |el, delta| el.w(px((1.0 - delta).max(0.0) * 286.0)),
                );
            card_inner = card_inner.child(bar);
        }

        let card = card_inner
            .with_animation(
                ElementId::Name(SharedString::from(format!(
                    "peek-bbl-anim-{}-{}",
                    b.thread_id, b.anim_gen
                ))),
                Animation::new(Duration::from_millis(if exiting {
                    190
                } else if promoted {
                    280
                } else {
                    230
                }))
                .with_easing(ease_out_quint()),
                move |el, delta| {
                    let y = from_y + (to_y - from_y) * delta;
                    if exiting {
                        el.top(px(y))
                            .ml(px(-delta * 22.0))
                            .opacity((1.0 - delta).max(0.0))
                    } else if entering {
                        el.top(px(y))
                            .ml(px(-(1.0 - delta) * 20.0))
                            .opacity(delta)
                    } else {
                        el.top(px(y))
                    }
                },
            );

        host = host.child(card);
    }

    Some(host.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_top_clamps_strictly_between_header_and_composer() {
        let stage_h = 640.0;
        // Kéo giọt sát đỉnh -> không đè lên header (66px)
        assert_eq!(clamp_safe_top(10.0, 220.0, stage_h), TOP_SAFE_PX);
        // Kéo giọt sát đáy -> không đè lên composer (stage_h - 76px = 564px)
        assert_eq!(clamp_safe_top(520.0, 220.0, stage_h), 564.0 - 220.0);
        // Ở giữa -> giữ nguyên
        assert_eq!(clamp_safe_top(200.0, 180.0, stage_h), 200.0);
    }

    #[test]
    fn droplet_geom_preserves_volume_during_slime_drag() {
        let idle = DropletGeom::from_settings(20, 84, 35, 0.0);
        let dragged = DropletGeom::from_settings(20, 84, 35, 20.0);
        assert!(dragged.eff_width() < idle.eff_width());
        assert!(dragged.glyph_shift_y() > 0.0);
        assert!(idle.build_fill_path(point(px(0.0), px(0.0))).is_some());
        assert!(idle.build_rim_path(point(px(0.0), px(0.0))).is_some());
    }

    #[test]
    fn slime_spring_wobbles_then_settles_cleanly() {
        let mut y_ratio = 0.30f32;
        let mut vel_y = 0.0f32;
        let mut skew = 0.0f32;
        let mut skew_vel = 0.0f32;
        let mut max_skew = 0.0f32;
        // Kéo nhanh xuống 0.65 trong vài frame
        for _ in 0..12 {
            step_slime_spring(0.008, true, 600.0, 0.65, &mut y_ratio, &mut vel_y, &mut skew, &mut skew_vel);
            max_skew = max_skew.max(skew.abs());
        }
        assert!(max_skew > 2.0, "slime tail should stretch during drag");
        // Thả chuột -> lò xo tự dao động êm và dừng hẳn trong < 1.5s
        let mut settled = false;
        for _ in 0..200 {
            if step_slime_spring(0.008, false, 600.0, 0.65, &mut y_ratio, &mut vel_y, &mut skew, &mut skew_vel) {
                settled = true;
                break;
            }
        }
        assert!(settled, "spring must settle cleanly to 0 idle CPU");
        assert!((y_ratio - 0.65).abs() < 1e-4);
        assert_eq!(skew, 0.0);
        assert_eq!(ease_drawer(0.0), 0.0);
        assert_eq!(ease_drawer(1.0), 1.0);
    }
}
