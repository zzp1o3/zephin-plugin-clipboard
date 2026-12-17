//! 快速访问浮层视图：首页卡片格 + 「所有应用」开关列表。
//!
//! 首页展示用户固定到快速访问的全部工具（内置模块与扩展），支持拖动卡片吸附排序；
//! 「所有应用」里的开关控制是否显示在快速访问中，开启的置顶、按拼音排序。

use std::cmp::Ordering;
use std::collections::HashMap;

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Pos2, Rect, RichText,
    Sense, Vec2,
};

use crate::icons::plugin_extension_icon;
use crate::pages::paint_module_icon;
use crate::theme::palette;
use crate::widgets::ink_switch;

/// 默认固定到快速访问的 5 个保留模块（首次使用且尚未配置过时）。
pub const DEFAULT_PINNED: &[&str] = &[
    "color_picker",
    "environment_variables",
    "hosts",
    "light_switch",
    "measure_tool",
];

#[derive(Clone)]
pub enum QuickAccessIcon {
    Module(&'static str),
    Plugin(String),
}

#[derive(Clone)]
pub struct QuickAccessItem {
    /// 稳定 id：内置模块为 module id；扩展工具为 `plugin:<plugin_id>/<page_id>`。
    pub id: String,
    pub title: String,
    /// 工具本身是否启用（首页置灰/可点击状态）；「所有应用」开关控制的是是否固定显示。
    pub enabled: bool,
    pub icon: QuickAccessIcon,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickAccessAction {
    Open(String),
    OpenSettings,
    Back,
    /// 用户按住顶部栏开始拖动窗口（宿主据此开始持久化窗口位置）。
    StartDrag,
}

#[derive(Clone, Copy, Default)]
struct TileSpring {
    pos: Pos2,
    vel: Vec2,
}

#[derive(Clone)]
struct TileDrag {
    id: String,
    from: usize,
    target: usize,
    grab: Vec2,
    pointer: Pos2,
}

#[derive(Default)]
pub struct QuickAccessState {
    pub show_all: bool,
    /// 固定到快速访问的工具顺序（与配置 quick_access_pinned 对应）。
    pub order: Vec<String>,
    /// 固定/取消固定或拖动排序后置位，由宿主写入配置并保存。
    pub order_dirty: bool,
    drag: Option<TileDrag>,
    springs: HashMap<String, TileSpring>,
}

impl QuickAccessState {
    /// 从配置恢复快速访问卡片顺序。
    pub fn set_saved_order(&mut self, saved: &[String]) {
        let mut out: Vec<String> = Vec::new();
        for id in saved {
            if !out.iter().any(|x| x == id) {
                out.push(id.clone());
            }
        }
        self.order = out;
        self.order_dirty = false;
        self.drag = None;
        self.springs.clear();
    }

    /// 打开/重置动画状态，避免沿用上次打开时的坐标。
    pub fn reset_layout_anim(&mut self) {
        self.drag = None;
        self.springs.clear();
    }
}

fn move_item(order: &[String], from: usize, to: usize) -> Vec<String> {
    let mut v = order.to_vec();
    if from < v.len() && to < v.len() && from != to {
        let item = v.remove(from);
        v.insert(to, item);
    }
    v
}

fn paint_item_icon(ui: &egui::Ui, rect: Rect, item: &QuickAccessItem, alpha: f32) {
    match &item.icon {
        QuickAccessIcon::Module(id) => paint_module_icon(ui, rect, id, alpha),
        QuickAccessIcon::Plugin(plugin_id) => {
            if let Some(tex) = plugin_extension_icon(ui.ctx(), plugin_id) {
                let tint = Color32::from_white_alpha((255.0 * alpha.clamp(0.0, 1.0)) as u8);
                ui.painter().image(
                    tex.id(),
                    rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    tint,
                );
            } else {
                let pad = rect.width() * 0.08;
                let bg = Rect::from_min_size(
                    rect.min + egui::vec2(pad, pad),
                    rect.size() - egui::vec2(pad * 2.0, pad * 2.0),
                );
                let color = crate::theme::palette(ui.visuals().dark_mode)
                    .accent
                    .linear_multiply(alpha.clamp(0.0, 1.0));
                ui.painter()
                    .rect_filled(bg, CornerRadius::same((rect.width() * 0.22) as u8), color);
                let initial = item
                    .title
                    .chars()
                    .next()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "?".to_string());
                ui.painter().text(
                    bg.center(),
                    Align2::CENTER_CENTER,
                    initial,
                    FontId::new(rect.height() * 0.40, FontFamily::Proportional),
                    Color32::from_white_alpha((255.0 * alpha.clamp(0.0, 1.0)) as u8),
                );
            }
        }
    }
}

/// 按中文（拼音）排序：使用 Windows zh-CN locale collation，未知字符回退普通字符串比较。
pub fn pinyin_cmp(a: &str, b: &str) -> Ordering {
    use windows::Win32::Globalization::{
        CompareStringEx, CSTR_EQUAL, CSTR_GREATER_THAN, CSTR_LESS_THAN, NORM_IGNORECASE,
    };
    let a_w: Vec<u16> = a.encode_utf16().collect();
    let b_w: Vec<u16> = b.encode_utf16().collect();
    let result = unsafe {
        CompareStringEx(
            windows::core::w!("zh-CN"),
            NORM_IGNORECASE,
            &a_w,
            &b_w,
            None,
            None,
            None,
        )
    };
    if result == CSTR_LESS_THAN {
        Ordering::Less
    } else if result == CSTR_GREATER_THAN {
        Ordering::Greater
    } else if result == CSTR_EQUAL {
        Ordering::Equal
    } else {
        a.to_lowercase().cmp(&b.to_lowercase())
    }
}

/// 首页卡片标题：触发换行时只按空格断行，并把每一行水平居中。
fn layout_centered_wrapped(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> Vec<std::sync::Arc<egui::Galley>> {
    let max_width = max_width.max(24.0);
    let single = painter.layout_no_wrap(text.to_string(), font.clone(), color);
    if single.size().x <= max_width {
        return vec![single];
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in words {
        let candidate = if current.is_empty() {
            word.to_string()
        } else {
            format!("{current} {word}")
        };
        let galley = painter.layout_no_wrap(candidate.clone(), font.clone(), color);
        if galley.size().x <= max_width || current.is_empty() {
            // 单个单词本身超出宽度时按字符硬切，避免溢出卡片
            if current.is_empty() && galley.size().x > max_width {
                let mut part = String::new();
                for ch in word.chars() {
                    let next = format!("{part}{ch}");
                    let g = painter.layout_no_wrap(next.clone(), font.clone(), color);
                    if g.size().x > max_width && !part.is_empty() {
                        lines.push(part.clone());
                        part = ch.to_string();
                    } else {
                        part = next;
                    }
                }
                current = part;
            } else {
                current = candidate;
            }
        } else {
            lines.push(current);
            current = word.to_string();
            let g = painter.layout_no_wrap(current.clone(), font.clone(), color);
            if g.size().x > max_width {
                let mut part = String::new();
                for ch in current.chars() {
                    let next = format!("{part}{ch}");
                    let g = painter.layout_no_wrap(next.clone(), font.clone(), color);
                    if g.size().x > max_width && !part.is_empty() {
                        lines.push(part.clone());
                        part = ch.to_string();
                    } else {
                        part = next;
                    }
                }
                current = part;
            }
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
        .into_iter()
        .map(|line| painter.layout_no_wrap(line, font.clone(), color))
        .collect()
}

fn qa_ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// 欠阻尼弹簧（约 10% 过冲），用于卡片吸附与让位回弹。
fn spring_tile(pos: &mut Pos2, vel: &mut Vec2, target: Pos2, dt: f32) -> bool {
    let dt = dt.clamp(0.0001, 0.05);
    let steps = ((dt / 0.008).ceil() as usize).max(1);
    let h = dt / steps as f32;
    for _ in 0..steps {
        let ax = -260.0 * (pos.x - target.x) - 19.0 * vel.x;
        let ay = -260.0 * (pos.y - target.y) - 19.0 * vel.y;
        vel.x += ax * h;
        vel.y += ay * h;
        pos.x += vel.x * h;
        pos.y += vel.y * h;
    }
    let moving = (*pos - target).length() > 0.15 || vel.length() > 0.8;
    if !moving {
        *pos = target;
        *vel = Vec2::ZERO;
    }
    moving
}

/// 快速访问设置按钮：45×45 圆角方块 + 2px 外圈 + 三条滑杆，悬停时圆点左右交叉滑动。
fn settings_button(ui: &mut egui::Ui, dark: bool) -> egui::Response {
    let pal = palette(dark);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(45.0, 45.0), Sense::click());
    let resp = resp
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("设置");
    let hover_t = ui
        .ctx()
        .animate_bool_with_time_and_easing(
            egui::Id::unique("zephin_qa_setting_btn_hover"),
            resp.hovered(),
            0.3,
            qa_ease_out,
        )
        .clamp(0.0, 1.0);

    // 浅色模式：蓝色按钮；深色模式：深色按钮
    let (bg, ring, bar, dot_fill, dot_ring, dot_glow) = if dark {
        (
            Color32::from_rgb(43, 43, 52),
            Color32::from_rgb(78, 78, 94),
            Color32::from_rgb(196, 198, 212),
            Color32::from_rgb(86, 190, 255),
            Color32::from_rgb(236, 242, 252),
            Color32::from_rgba_unmultiplied(86, 190, 255, 120),
        )
    } else {
        (
            pal.accent,
            Color32::from_rgb(196, 222, 250),
            Color32::from_rgb(236, 245, 255),
            Color32::from_rgb(255, 255, 255),
            Color32::from_rgb(70, 146, 232),
            Color32::from_rgba_unmultiplied(255, 255, 255, 150),
        )
    };

    let p = ui.painter();
    // box-shadow: 0 0 0 2px <ring>
    p.rect_filled(rect.expand(2.0), CornerRadius::same(12), ring);
    p.rect_filled(rect, CornerRadius::same(10), bg);

    let bar_w = rect.width() * 0.5;
    let bar_h = 2.0;
    let gap = 6.0;
    let total_h = bar_h * 3.0 + gap * 2.0;
    let center = rect.center();
    let top = center.y - total_h / 2.0;
    for i in 0..3 {
        let cy = top + bar_h / 2.0 + i as f32 * (bar_h + gap);
        let bar_rect = Rect::from_center_size(Pos2::new(center.x, cy), egui::vec2(bar_w, bar_h));
        p.rect_filled(bar_rect, CornerRadius::same(1), bar);
        // 上下两条圆点向右滑，中间一条向左滑（CSS .bar1/.bar2 hover 交叉）
        let dir = if i == 1 { -1.0_f32 } else { 1.0_f32 };
        let offset = dir * (-4.0 + 8.0 * hover_t);
        let dot_center = Pos2::new(center.x + offset, cy);
        // 白色柔光晕 + 圆点
        p.circle_filled(
            dot_center,
            5.5,
            Color32::from_rgba_unmultiplied(
                dot_glow.r(),
                dot_glow.g(),
                dot_glow.b(),
                (dot_glow.a() as f32 * 0.45) as u8,
            ),
        );
        p.circle_filled(dot_center, 3.4, dot_glow);
        p.circle_filled(dot_center, 2.8, dot_ring);
        p.circle_filled(dot_center, 1.6, dot_fill);
    }
    resp
}

fn draw_all_apps(
    ui: &mut egui::Ui,
    state: &mut QuickAccessState,
    items: &[QuickAccessItem],
) -> Option<QuickAccessAction> {
    let dark = ui.visuals().dark_mode;
    let pal = palette(dark);
    let action = None;
    let gap = 6.0_f32;
    let mut ordered: Vec<&QuickAccessItem> = items.iter().collect();
    ordered.sort_by(|a, b| {
        let a_pin = state.order.iter().any(|id| id == &a.id);
        let b_pin = state.order.iter().any(|id| id == &b.id);
        b_pin
            .cmp(&a_pin)
            .then_with(|| pinyin_cmp(&a.title, &b.title))
    });
    let n = ordered.len();
    if n == 0 {
        ui.label(RichText::new("暂无可用的应用").small().color(pal.muted));
        return action;
    }
    let avail_h = ui.available_height();
    let row_h = ((avail_h - gap * (n.saturating_sub(1)) as f32) / n as f32).clamp(38.0, 54.0);
    egui::ScrollArea::vertical()
        .id_salt("zephin_qa_all_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (idx, item) in ordered.iter().enumerate() {
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), row_h),
                    Sense::hover(),
                );
                let row_fill = if dark {
                    Color32::from_rgb(38, 38, 46)
                } else {
                    Color32::from_rgb(230, 240, 251)
                };
                ui.painter().rect_filled(rect, CornerRadius::same(10), row_fill);
                let icon_size = (row_h * 0.62).clamp(24.0, 30.0);
                let badge = Rect::from_center_size(
                    Pos2::new(rect.left() + 12.0 + icon_size / 2.0, rect.center().y),
                    Vec2::splat(icon_size),
                );
                paint_item_icon(ui, badge, item, 1.0);
                ui.painter().text(
                    Pos2::new(rect.left() + 18.0 + icon_size, rect.center().y),
                    Align2::LEFT_CENTER,
                    item.title.as_str(),
                    FontId::new(14.0, FontFamily::Proportional),
                    pal.text,
                );
                let mut on = state.order.iter().any(|id| id == &item.id);
                let toggle_h = (row_h * 0.56).clamp(26.0, 32.0);
                let toggle_w = 106.0 * toggle_h / 48.0;
                let toggle_rect = Rect::from_center_size(
                    rect.right_center() - egui::vec2(toggle_w / 2.0 + 10.0, 0.0),
                    egui::vec2(toggle_w, toggle_h),
                );
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(toggle_rect)
                        .layout(egui::Layout::left_to_right(Align::Center)),
                );
                if ink_switch(
                    &mut child,
                    ("qa_toggle", item.id.as_str()),
                    &mut on,
                    toggle_h,
                )
                .clicked()
                {
                    if on {
                        if !state.order.iter().any(|id| id == &item.id) {
                            state.order.push(item.id.clone());
                        }
                    } else {
                        state.order.retain(|id| id != &item.id);
                    }
                    state.order_dirty = true;
                    ui.ctx().request_repaint();
                }
                if idx + 1 < n {
                    ui.add_space(gap);
                }
            }
        });
    action
}

fn draw_home(
    ui: &mut egui::Ui,
    state: &mut QuickAccessState,
    items: &[QuickAccessItem],
) -> Option<QuickAccessAction> {
    let dark = ui.visuals().dark_mode;
    let pal = palette(dark);
    let mut action: Option<QuickAccessAction> = None;

    // 清理已卸载/不存在的固定项（扩展卸载后不会残留或崩溃）
    let before = state.order.clone();
    state.order
        .retain(|id| items.iter().any(|item| item.id == *id));
    if state.order != before {
        state.order_dirty = true;
    }
    if state.order.is_empty() {
        let screen = ui.available_rect_before_wrap();
        ui.painter().text(
            Pos2::new(screen.center().x, screen.center().y - 12.0),
            Align2::CENTER_CENTER,
            "快速访问中还没有应用",
            FontId::new(15.0, FontFamily::Proportional),
            pal.text,
        );
        ui.painter().text(
            Pos2::new(screen.center().x, screen.center().y + 12.0),
            Align2::CENTER_CENTER,
            "点击右上角「所有应用」开启需要的工具",
            FontId::new(12.0, FontFamily::Proportional),
            pal.muted,
        );
        return None;
    }
    let area_size = ui.available_size();
    let (area, _) = ui.allocate_exact_size(area_size, Sense::hover());
    let n = state.order.len();
    if n == 0 || area.width() < 40.0 || area.height() < 40.0 {
        return None;
    }
    let gap = 8.0_f32;
    // 在可用区域内选择让卡片最大且保持 1.24:1 比例的列数；卡片等比均匀缩放
    let mut best_cols = 1usize;
    let mut best_w = 0.0_f32;
    for cols in 1..=n.min(5) {
        let rows = (n + cols - 1) / cols;
        let cw = (area.width() - gap * (cols as f32 - 1.0)) / cols as f32;
        let ch = (area.height() - gap * (rows as f32 - 1.0)) / rows as f32;
        let w = cw.min(ch * 1.24);
        if w > best_w + 0.01 {
            best_w = w;
            best_cols = cols;
        }
    }
    let tile_w = best_w.clamp(48.0, 240.0);
    let tile_h = (tile_w / 1.24).max(36.0);
    let rows = (n + best_cols - 1) / best_cols;
    let total_w = best_cols as f32 * tile_w + gap * (best_cols as f32 - 1.0);
    let total_h = rows as f32 * tile_h + gap * (rows as f32 - 1.0);
    let origin = Pos2::new(
        area.center().x - total_w / 2.0,
        area.center().y - total_h / 2.0,
    );
    let slot_center = |slot: usize| -> Pos2 {
        let row = slot / best_cols;
        let col = slot % best_cols;
        let row_count = if row + 1 == rows {
            n - row * best_cols
        } else {
            best_cols
        };
        let row_w = row_count as f32 * tile_w + gap * (row_count.saturating_sub(1) as f32);
        let row_left = if row + 1 == rows {
            area.center().x - row_w / 2.0
        } else {
            origin.x
        };
        Pos2::new(
            row_left + col as f32 * (tile_w + gap) + tile_w / 2.0,
            origin.y + row as f32 * (tile_h + gap) + tile_h / 2.0,
        )
    };

    let pointer = ui.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()));
    let dt = ui.input(|i| i.stable_dt).clamp(0.001, 0.05);

    // 补齐新卡片的弹簧初始位置
    for (idx, id) in state.order.iter().enumerate() {
        let target = slot_center(idx);
        state
            .springs
            .entry(id.clone())
            .or_insert_with(|| TileSpring {
                pos: target,
                vel: Vec2::ZERO,
            });
    }

    // 拖动中计算预览顺序与目标槽位
    let mut preview_order = state.order.clone();
    if let Some(drag) = &mut state.drag {
        if let Some(p) = pointer {
            drag.pointer = p;
            let center = p - drag.grab;
            let mut best_slot = drag.target;
            let mut best_d = f32::MAX;
            for slot in 0..n {
                let d = (slot_center(slot) - center).length_sq();
                if d < best_d {
                    best_d = d;
                    best_slot = slot;
                }
            }
            drag.target = best_slot;
            preview_order = move_item(&state.order, drag.from, drag.target);
        }
    }

    // 弹簧推进：被拖动卡片跟随指针，其余卡片滑向预览槽位；松手后全量吸附回弹
    let mut animating = false;
    for (slot, id) in preview_order.iter().enumerate() {
        let target = if let Some(drag) = &state.drag {
            if drag.id == *id {
                let p = pointer.unwrap_or(drag.pointer);
                p - drag.grab
            } else {
                slot_center(slot)
            }
        } else {
            slot_center(slot)
        };
        let spring = state
            .springs
            .entry(id.clone())
            .or_insert_with(|| TileSpring {
                pos: target,
                vel: Vec2::ZERO,
            });
        if state.drag.as_ref().is_some_and(|d| d.id == *id) {
            spring.pos = target;
            spring.vel = Vec2::ZERO;
        } else if spring_tile(&mut spring.pos, &mut spring.vel, target, dt) {
            animating = true;
        }
    }

    let mut clicked_id: Option<String> = None;
    let mut drag_start: Option<(String, usize, Vec2)> = None;
    // 拖动中的卡片最后绘制，保证浮在最上层
    let mut draw_order = preview_order.clone();
    if let Some(drag) = &state.drag {
        if let Some(pos) = draw_order.iter().position(|x| *x == drag.id) {
            let id = draw_order.remove(pos);
            draw_order.push(id);
        }
    }

    for id in &draw_order {
        let Some(item) = items.iter().find(|item| item.id == *id) else {
            continue;
        };
        let spring = state
            .springs
            .get(id)
            .copied()
            .unwrap_or(TileSpring {
                pos: area.center(),
                vel: Vec2::ZERO,
            });
        let is_dragged = state.drag.as_ref().is_some_and(|d| d.id == *id);
        let scale = if is_dragged { 1.05 } else { 1.0 };
        let rect = Rect::from_center_size(
            spring.pos,
            egui::vec2(tile_w * scale, tile_h * scale),
        );
        let resp = ui
            .interact(
                rect,
                egui::Id::unique(("zephin_qa_tile", id.as_str())),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(if state.drag.is_some() {
                CursorIcon::Grabbing
            } else {
                CursorIcon::PointingHand
            });
        let is_enabled = item.enabled;
        let hovered = is_enabled && resp.hovered() && state.drag.is_none();
        if resp.drag_started() && state.drag.is_none() {
            if let Some(p) = pointer {
                let from = state.order.iter().position(|x| x == id).unwrap_or(0);
                drag_start = Some((id.clone(), from, p - spring.pos));
            }
        }
        if resp.clicked() && state.drag.is_none() && is_enabled {
            clicked_id = Some(item.id.clone());
        }

        let fill = if is_dragged {
            if dark {
                Color32::from_rgb(62, 66, 82)
            } else {
                Color32::from_rgb(224, 239, 255)
            }
        } else if hovered {
            if dark {
                Color32::from_rgb(54, 57, 70)
            } else {
                Color32::from_rgb(213, 231, 249)
            }
        } else if dark {
            Color32::from_rgb(40, 40, 48)
        } else {
            Color32::from_rgb(232, 241, 251)
        };
        if is_dragged {
            ui.painter().add(
                egui::Shadow {
                    offset: [0, 8],
                    blur: 18,
                    spread: 0,
                    color: Color32::from_black_alpha(if dark { 120 } else { 55 }),
                }
                .as_shape(rect, CornerRadius::same(12)),
            );
        }
        ui.painter().rect_filled(rect, CornerRadius::same(12), fill);

        let alpha = if is_enabled { 1.0 } else { 0.32 };
        let icon_size = (tile_h * 0.34).clamp(24.0, 54.0) * scale;
        let badge = Rect::from_center_size(
            Pos2::new(
                rect.center().x,
                rect.top() + tile_h * scale * 0.36,
            ),
            Vec2::splat(icon_size),
        );
        paint_item_icon(ui, badge, item, alpha);
        let label_color = if is_enabled { pal.text } else { pal.muted };
        let font_size = (tile_w * 0.105).clamp(11.5, 15.0) * scale;
        let lines = layout_centered_wrapped(
            &ui.painter(),
            &item.title,
            FontId::new(font_size, FontFamily::Proportional),
            label_color,
            (tile_w * scale - 16.0).max(32.0),
        );
        let line_gap = 2.0_f32;
        let text_h = lines.iter().map(|g| g.size().y).sum::<f32>()
            + line_gap * lines.len().saturating_sub(1) as f32;
        let mut y = rect.max.y - text_h - tile_h * scale * 0.09;
        let clipped = ui.painter().with_clip_rect(rect);
        for line in lines {
            let x = rect.center().x - line.size().x / 2.0;
            clipped.galley(Pos2::new(x, y), line.clone(), label_color);
            y += line.size().y + line_gap;
        }
    }

    if let Some((id, from, grab)) = drag_start {
        let pointer = pointer.unwrap_or(area.center());
        let target = from;
        state.drag = Some(TileDrag {
            id,
            from,
            target,
            grab,
            pointer,
        });
        ui.ctx().request_repaint();
    }
    // 松手提交排序；弹簧会从当前指针位置吸附回目标槽位
    if state.drag.is_some() && !ui.input(|i| i.pointer.primary_down()) {
        if let Some(drag) = state.drag.take() {
            if drag.from < state.order.len() && drag.target != drag.from {
                state.order = move_item(&state.order, drag.from, drag.target);
                state.order_dirty = true;
            }
        }
        animating = true;
    }
    if animating || state.drag.is_some() {
        ui.ctx().request_repaint();
    }
    if let Some(item_id) = clicked_id {
        action = Some(QuickAccessAction::Open(item_id));
    }
    action
}

fn draw_resize_grip(ui: &mut egui::Ui) {
    let screen = ui.ctx().content_rect();
    let rect = Rect::from_min_size(screen.left_top(), egui::vec2(20.0, 20.0));
    let pointer = ui.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()));
    let hovered = pointer.is_some_and(|p| rect.contains(p));
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeNwSe);
    }
    if hovered && ui.input(|i| i.pointer.primary_pressed()) {
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::BeginResize(
                egui::ResizeDirection::NorthWest,
            ));
    }
    let pal = palette(ui.visuals().dark_mode);
    let col = if hovered { pal.accent } else { pal.muted };
    let layer = egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("zephin_qa_resize_grip_layer"),
    );
    let p = ui.ctx().layer_painter(layer);
    for i in 0..3 {
        let d = 4.0 + i as f32 * 4.0;
        p.line_segment(
            [
                Pos2::new(rect.left() + d, rect.top()),
                Pos2::new(rect.left(), rect.top() + d),
            ],
            egui::Stroke::new(1.4, col),
        );
    }
}

/// 绘制快速访问内容；返回用户动作。
pub fn draw(
    ui: &mut egui::Ui,
    state: &mut QuickAccessState,
    items: &[QuickAccessItem],
) -> Option<QuickAccessAction> {
    let pal = palette(ui.visuals().dark_mode);
    let dark = ui.visuals().dark_mode;
    let mut action: Option<QuickAccessAction> = None;

    // 顶部栏：两页共用；设置按钮固定在右上角；标题/空白区域可按住拖动窗口
    let bar_rect = Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(ui.available_width(), 46.0),
    );
    let mut drag_start_x = bar_rect.left();
    let mut controls_left = bar_rect.right();
    ui.horizontal(|ui| {
        ui.set_min_height(46.0);
        if state.show_all {
            if ui
                .add(
                    crate::widgets::SoftButton::new(RichText::new("‹ 返回").color(pal.text))
                        .frame(false),
                )
                .clicked()
            {
                action = Some(QuickAccessAction::Back);
            }
            ui.add_space(4.0);
            let title = ui.label(RichText::new("所有应用").strong().size(19.0).color(pal.text));
            drag_start_x = title.rect.left();
        } else {
            ui.label(RichText::new("快速访问").strong().size(20.0).color(pal.text));
        }
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            let settings = settings_button(ui, dark);
            controls_left = controls_left.min(settings.rect.left());
            if settings.clicked() {
                action = Some(QuickAccessAction::OpenSettings);
            }
            if !state.show_all {
                let all_apps = ui.add(
                    crate::widgets::SoftButton::new(
                        RichText::new("所有应用 ›").small().color(pal.muted),
                    )
                    .frame(false),
                );
                controls_left = controls_left.min(all_apps.rect.left());
                if all_apps.clicked() {
                    state.show_all = true;
                }
            }
        });
    });
    let drag_right = (controls_left - 6.0).max(drag_start_x);
    if drag_right - drag_start_x > 4.0 {
        let drag_rect = Rect::from_min_max(
            Pos2::new(drag_start_x, bar_rect.top()),
            Pos2::new(drag_right, bar_rect.bottom()),
        );
        let drag_resp = ui.interact(
            drag_rect,
            egui::Id::unique("zephin_qa_header_drag"),
            Sense::drag(),
        );
        if drag_resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        } else if drag_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        if drag_resp.drag_started() {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::StartDrag);
            action = Some(QuickAccessAction::StartDrag);
        }
    }
    ui.add_space(8.0);

    let page_action = if state.show_all {
        draw_all_apps(ui, state, items)
    } else {
        draw_home(ui, state, items)
    };
    if action.is_none() {
        action = page_action;
    }
    draw_resize_grip(ui);
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinyin_orders_chinese_by_pinyin() {
        let mut items = vec!["颜色选择器", "环境变量", "屏幕标尺", "截图", "翻译", "输入法光标", "速览", "未找到命令"];
        items.sort_by(|a, b| pinyin_cmp(a, b));
        assert_eq!(items[0], "翻译");
        assert!(pinyin_cmp("翻译", "截图") == Ordering::Less);
        assert!(pinyin_cmp("截图", "屏幕标尺") == Ordering::Less);
        assert!(pinyin_cmp("屏幕标尺", "颜色选择器") == Ordering::Less);
        assert!(pinyin_cmp("Hosts 文件编辑器", "Light Switch") == Ordering::Less);
    }
}
