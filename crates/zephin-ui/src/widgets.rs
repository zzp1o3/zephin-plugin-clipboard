//! 通用控件：卡片、设置行、主按钮，以及按 DawnUI 样式自绘的
//! Ink Switch（开关）、Day Night（日夜切换）、Bell Toggle（通知铃铛）、Hotkey Recorder（快捷键录制）。

use egui::{
    Color32, CornerRadius, CursorIcon, FontFamily, FontId, Id, Margin, Pos2, Rect, RichText, Sense,
    Shadow, Stroke, TextWrapMode, TextStyle, Widget, WidgetText,
};
use zephin_core::hotkey::HotkeySpec;

use crate::theme::palette;

/// 圆角卡片容器（柔和投影，无描边线）。
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let dark = ui.visuals().dark_mode;
    let pal = palette(dark);
    let full_width = ui.available_width();
    egui::Frame::NONE
        .fill(pal.card)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
        .shadow(crate::theme::shadow_card(dark))
        .show(ui, |ui| {
            ui.set_min_width((full_width - 32.0).max(60.0));
            add(ui)
        })
        .inner
}

/// 一行设置：左侧固定宽度标签区（可带说明），右侧放控件。
pub fn setting_row(
    ui: &mut egui::Ui,
    label: &str,
    hint: Option<&str>,
    add: impl FnOnce(&mut egui::Ui),
) {
    let pal = palette(ui.visuals().dark_mode);
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(230.0, 0.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_min_width(230.0);
                ui.label(RichText::new(label).color(pal.text));
                if let Some(hint) = hint {
                    ui.label(RichText::new(hint).small().color(pal.muted));
                }
            },
        );
        add(ui);
    });
    ui.add_space(10.0);
}

/// 带 Ink Switch 的设置行：开关高度 30px，并与左侧标题文本的中线精确对齐（说明文字在标题下方）。
pub fn setting_switch_row(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    value: &mut bool,
    label: &str,
    hint: Option<&str>,
) -> bool {
    const SWITCH_H: f32 = 30.0;
    let dark = ui.visuals().dark_mode;
    let pal = palette(dark);
    let avail_w = ui.available_width();
    let left_w = 230.0_f32.min((avail_w - 90.0).max(120.0));
    let spacing_x = ui.spacing().item_spacing.x;
    let body_font = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Body)
        .cloned()
        .unwrap_or_else(|| FontId::new(14.0, FontFamily::Proportional));
    let small_font = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Small)
        .cloned()
        .unwrap_or_else(|| FontId::new(12.0, FontFamily::Proportional));
    let label_galley = ui
        .painter()
        .layout(label.to_string(), body_font, pal.text, left_w);
    let hint_galley = hint.map(|h| {
        ui.painter()
            .layout(h.to_string(), small_font, pal.muted, left_w)
    });
    let label_h = label_galley.size().y;
    let hint_gap = if hint.is_some() { 3.0 } else { 0.0 };
    let hint_h = hint_galley
        .as_ref()
        .map(|g| g.size().y + hint_gap)
        .unwrap_or(0.0);
    let pad_top = ((SWITCH_H - label_h) * 0.5).max(0.0);
    let total_h = SWITCH_H.max(pad_top + label_h + hint_h);
    let (row_rect, _) = ui.allocate_exact_size(egui::vec2(avail_w, total_h), Sense::hover());
    let painter = ui.painter();
    painter.galley(
        Pos2::new(row_rect.left(), row_rect.top() + pad_top),
        label_galley,
        pal.text,
    );
    if let Some(g) = hint_galley {
        painter.galley(
            Pos2::new(
                row_rect.left(),
                row_rect.top() + pad_top + label_h + hint_gap,
            ),
            g,
            pal.muted,
        );
    }
    let control_rect = Rect::from_min_size(
        Pos2::new(row_rect.left() + left_w + spacing_x, row_rect.top()),
        egui::vec2((avail_w - left_w - spacing_x).max(40.0), SWITCH_H),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(control_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let clicked = ink_switch(&mut child, id_salt, value, SWITCH_H).clicked();
    ui.add_space(10.0);
    clicked
}

// ───────────────────────────── 全应用功能按钮（Uiverse 软阴影风格）

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SoftButtonKind {
    Normal,
    Primary,
    Danger,
}

/// 依据 Uiverse.io「adamgiebl」软阴影按钮样式实现的 DawnUI 功能按钮：
/// - 圆角 0.5em、底色 #e8e8e8 系（按浅蓝/深色主题配明暗色）
/// - 双向外投影：右下 6px/12px 深色 + 左上 6px/12px 浅色
/// - 悬停 1px 亮色描边；按下投影收缩为 4px（贴到按钮上）
pub struct SoftButton {
    text: WidgetText,
    min_size: egui::Vec2,
    corner_radius: Option<CornerRadius>,
    frame: bool,
    fill: Option<Color32>,
    stroke: Option<Stroke>,
    kind: SoftButtonKind,
    small: bool,
}

impl SoftButton {
    pub fn new(text: impl Into<WidgetText>) -> Self {
        Self {
            text: text.into(),
            min_size: egui::vec2(0.0, 0.0),
            corner_radius: None,
            frame: true,
            fill: None,
            stroke: None,
            kind: SoftButtonKind::Normal,
            small: false,
        }
    }

    pub fn primary(text: impl Into<WidgetText>) -> Self {
        Self {
            kind: SoftButtonKind::Primary,
            ..Self::new(text)
        }
    }

    pub fn danger(text: impl Into<WidgetText>) -> Self {
        Self {
            kind: SoftButtonKind::Danger,
            ..Self::new(text)
        }
    }

    pub fn min_size(mut self, size: egui::Vec2) -> Self {
        self.min_size = size;
        self
    }

    pub fn corner_radius(mut self, radius: impl Into<CornerRadius>) -> Self {
        self.corner_radius = Some(radius.into());
        self
    }

    pub fn frame(mut self, frame: bool) -> Self {
        self.frame = frame;
        self
    }

    pub fn fill(mut self, color: impl Into<Color32>) -> Self {
        self.fill = Some(color.into());
        self
    }

    pub fn stroke(mut self, stroke: Stroke) -> Self {
        self.stroke = Some(stroke);
        self
    }

    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }
}

fn soft_palette(
    dark: bool,
    kind: SoftButtonKind,
    pal: crate::theme::Palette,
) -> (Color32, Color32, Color32, Color32, Color32) {
    // (fill, text, shadow_dark, shadow_light, border_hover)
    match kind {
        SoftButtonKind::Normal => {
            if dark {
                (
                    Color32::from_rgb(46, 49, 60),
                    pal.text,
                    Color32::from_rgb(12, 13, 18),
                    Color32::from_rgb(68, 74, 92),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 150),
                )
            } else {
                (
                    Color32::from_rgb(228, 235, 246),
                    pal.text,
                    Color32::from_rgb(190, 200, 218),
                    Color32::from_rgb(255, 255, 255),
                    Color32::WHITE,
                )
            }
        }
        SoftButtonKind::Primary => {
            if dark {
                (
                    pal.accent,
                    pal.on_accent,
                    Color32::from_rgb(12, 34, 50),
                    Color32::from_rgb(46, 84, 108),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 170),
                )
            } else {
                (
                    pal.accent,
                    pal.on_accent,
                    Color32::from_rgb(0, 86, 152),
                    Color32::from_rgb(214, 234, 255),
                    Color32::WHITE,
                )
            }
        }
        SoftButtonKind::Danger => {
            if dark {
                (
                    Color32::from_rgb(70, 39, 45),
                    pal.danger,
                    Color32::from_rgb(14, 9, 11),
                    Color32::from_rgb(96, 60, 66),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 150),
                )
            } else {
                (
                    Color32::from_rgb(255, 236, 239),
                    pal.danger,
                    Color32::from_rgb(214, 189, 193),
                    Color32::from_rgb(255, 255, 255),
                    Color32::WHITE,
                )
            }
        }
    }
}

impl Widget for SoftButton {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let dark = ui.visuals().dark_mode;
        let pal = palette(dark);
        let enabled = ui.is_enabled();
        let avail = ui.available_size();
        let compact = self.small
            || (self.min_size.y > 0.0 && self.min_size.y <= 28.0)
            || (avail.y > 0.0 && avail.y <= 28.0);
        let (mut fill, mut text_color, shadow_dark, shadow_light, border_hover) =
            soft_palette(dark, self.kind, pal);
        if let Some(custom) = self.fill {
            fill = custom;
        }
        if !enabled {
            fill = blend(fill, pal.bg, 0.55);
            text_color = pal.muted;
        }
        let explicit_color = match &self.text {
            WidgetText::RichText(rt) => rt.color_override().is_some(),
            WidgetText::LayoutJob(job) => job
                .sections
                .iter()
                .any(|sec| sec.format.color != Color32::PLACEHOLDER),
            _ => false,
        };
        let text = if explicit_color {
            self.text
        } else {
            self.text.color(text_color)
        };
        let galley =
            text.into_galley(ui, Some(TextWrapMode::Extend), f32::INFINITY, TextStyle::Button);
        let (pad_x, pad_y) = if compact { (10.0, 3.0) } else { (19.0, 7.0) };
        let mut desired = egui::vec2(
            (galley.size().x + pad_x * 2.0).max(self.min_size.x),
            (galley.size().y + pad_y * 2.0).max(self.min_size.y),
        );
        if !compact {
            desired.y = desired.y.max(32.0);
        }
        if avail.x > 0.0 && avail.x.is_finite() && desired.x > avail.x && self.min_size.x == 0.0 {
            desired.x = avail.x;
        }
        if avail.y > 0.0 && avail.y.is_finite() && desired.y > avail.y {
            desired.y = avail.y;
        }
        let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
        if ui.is_rect_visible(rect) {
            let radius = self
                .corner_radius
                .unwrap_or_else(|| CornerRadius::same(if compact { 6 } else { 8 }));
            let painter = ui.painter();
            let pressed = response.is_pointer_button_down_on() && enabled;
            let hovered = response.hovered() && enabled;
            if self.frame {
                if enabled {
                    let off: i8 = if pressed { 4 } else { 6 };
                    let blur: u8 = 7;
                    painter.add(
                        Shadow {
                            offset: [off, off],
                            blur,
                            spread: 0,
                            color: shadow_dark,
                        }
                        .as_shape(rect, radius),
                    );
                    painter.add(
                        Shadow {
                            offset: [-off, -off],
                            blur,
                            spread: 0,
                            color: shadow_light,
                        }
                        .as_shape(rect, radius),
                    );
                }
                let fill = if pressed {
                    blend(fill, Color32::BLACK, 0.06)
                } else if hovered {
                    blend(fill, Color32::WHITE, 0.04)
                } else {
                    fill
                };
                painter.rect_filled(rect, radius, fill);
                let border = if let Some(s) = self.stroke {
                    s
                } else if hovered {
                    Stroke::new(1.0, border_hover)
                } else {
                    Stroke::new(1.0, fill)
                };
                if border.width > 0.0 && border.color.a() > 0 {
                    painter.rect_stroke(rect, radius, border, egui::StrokeKind::Inside);
                }
            } else if hovered {
                painter.rect_filled(
                    rect,
                    radius,
                    Color32::from_rgba_unmultiplied(
                        pal.accent.r(),
                        pal.accent.g(),
                        pal.accent.b(),
                        16,
                    ),
                );
            }
            let text_pos = rect.center() - galley.size() / 2.0;
            painter.galley(text_pos, galley, text_color);
        }
        response
    }
}

fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

/// 通用功能按钮（快捷调用）。
pub fn soft_button(ui: &mut egui::Ui, text: impl Into<WidgetText>) -> egui::Response {
    ui.add(SoftButton::new(text))
}

/// 紧凑功能按钮（表格行、标题栏等密集区域）。
pub fn soft_small_button(ui: &mut egui::Ui, text: impl Into<WidgetText>) -> egui::Response {
    ui.add(SoftButton::new(text).small())
}

/// 自绘覆盖层（标尺工具栏等）用的软阴影按钮绘制，保持与 [`SoftButton`] 同一套视觉。
pub fn paint_soft_button(
    ui: &egui::Ui,
    rect: Rect,
    label: &str,
    active: bool,
    hovered: bool,
    pressed: bool,
) {
    let dark = ui.visuals().dark_mode;
    let pal = palette(dark);
    let kind = if active {
        SoftButtonKind::Primary
    } else {
        SoftButtonKind::Normal
    };
    let (fill, text_color, shadow_dark, shadow_light, border_hover) = soft_palette(dark, kind, pal);
    let radius = CornerRadius::same(6);
    let painter = ui.painter();
    let off: i8 = if pressed { 4 } else { 6 };
    painter.add(
        Shadow {
            offset: [off, off],
            blur: 7,
            spread: 0,
            color: shadow_dark,
        }
        .as_shape(rect, radius),
    );
    painter.add(
        Shadow {
            offset: [-off, -off],
            blur: 7,
            spread: 0,
            color: shadow_light,
        }
        .as_shape(rect, radius),
    );
    let fill = if pressed {
        blend(fill, Color32::BLACK, 0.06)
    } else if hovered {
        blend(fill, Color32::WHITE, 0.04)
    } else {
        fill
    };
    painter.rect_filled(rect, radius, fill);
    let border = if hovered {
        Stroke::new(1.0, border_hover)
    } else {
        Stroke::new(1.0, fill)
    };
    painter.rect_stroke(rect, radius, border, egui::StrokeKind::Inside);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::proportional(13.0),
        text_color,
    );
}

/// 主按钮（强调色填充 + 软阴影）。
pub fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(SoftButton::primary(text).min_size(egui::vec2(0.0, 32.0)))
}

/// 危险操作按钮（浅红填充 + 软阴影）。
pub fn danger_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(SoftButton::danger(text).min_size(egui::vec2(0.0, 32.0)))
}

// ───────────────────────────── 矢量图标动作按钮（参考 Uiverse delete 设计）

/// 无背景、无边框的图标动作按钮所用图标（来自 Lucide 图标库的 SVG，ISC 许可）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum ActionIcon {
    Settings,
    Grid,
    List,
    Pin,
    Folder,
    Open,
    Trash,
    Close,
    ChevronLeft,
    ChevronRight,
    Download,
    Check,
}

impl ActionIcon {
    fn svg(self) -> &'static str {
        match self {
            ActionIcon::Settings => include_str!("../../../assets/ui_icons/settings.svg"),
            ActionIcon::Grid => include_str!("../../../assets/ui_icons/layout-grid.svg"),
            ActionIcon::List => include_str!("../../../assets/ui_icons/list.svg"),
            ActionIcon::Pin => include_str!("../../../assets/ui_icons/pin.svg"),
            ActionIcon::Folder => include_str!("../../../assets/ui_icons/folder.svg"),
            ActionIcon::Open => include_str!("../../../assets/ui_icons/external-link.svg"),
            ActionIcon::Trash => include_str!("../../../assets/ui_icons/trash-2.svg"),
            ActionIcon::Close => include_str!("../../../assets/ui_icons/x.svg"),
            ActionIcon::ChevronLeft => include_str!("../../../assets/ui_icons/chevron-left.svg"),
            ActionIcon::ChevronRight => include_str!("../../../assets/ui_icons/chevron-right.svg"),
            ActionIcon::Download => include_str!("../../../assets/ui_icons/download.svg"),
            ActionIcon::Check => include_str!("../../../assets/ui_icons/check.svg"),
        }
    }

    fn texture_id(self) -> Id {
        Id::unique(("zephin_ui_action_icon", self as u8))
    }
}

/// 将 Lucide SVG 栅格化为白色透明贴图缓存；绘制时用 tint 着色。
fn action_icon_texture(ctx: &egui::Context, icon: ActionIcon) -> Option<egui::TextureHandle> {
    let id = icon.texture_id();
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(tex);
    }
    let svg = icon.svg().replace("currentColor", "#ffffff");
    let tree = match resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()) {
        Ok(tree) => tree,
        Err(err) => {
            tracing::warn!("解析图标 SVG 失败（{:?}）: {err}", icon);
            return None;
        }
    };
    let size = 96u32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
    let ts = resvg::tiny_skia::Transform::from_scale(
        size as f32 / 24.0,
        size as f32 / 24.0,
    );
    resvg::render(&tree, ts, &mut pixmap.as_mut());
    let image = egui::ColorImage::from_rgba_premultiplied(
        [size as usize, size as usize],
        pixmap.data(),
    );
    let texture = ctx.load_texture(
        format!("zephin_ui_icon_{:?}", icon),
        image,
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
    Some(texture)
}

/// 绘制矢量（SVG 栅格化）图标，按 `color` 着色。
pub fn paint_action_icon(
    painter: &egui::Painter,
    icon: ActionIcon,
    rect: Rect,
    color: Color32,
) {
    if let Some(tex) = action_icon_texture(painter.ctx(), icon) {
        painter.image(
            tex.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            color,
        );
    }
}

/// 参考 Uiverse.io「boryanakrasteva」delete 按钮：
/// - 透明背景、无边框；
/// - 悬停时图标放大 1.25 倍并着色，显示胶囊提示文字（距图标 8px）；
/// - 提示文字延迟 0.2s 出现并淡入上浮；删除类用玫瑰红，其它动作用主题蓝。
pub struct IconActionButton {
    icon: ActionIcon,
    label: String,
    size: f32,
    active: bool,
    danger: bool,
}

impl IconActionButton {
    pub fn new(icon: ActionIcon, label: impl Into<String>) -> Self {
        Self {
            icon,
            label: label.into(),
            size: 28.0,
            active: false,
            danger: false,
        }
    }

    pub fn size(mut self, size: f32) -> Self {
        self.size = size.max(18.0);
        self
    }

    /// 选中/生效状态（置顶、当前视图等）使用强调色，悬停仍缩放并显示提示。
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// 危险/删除类动作：悬停和提示使用玫瑰红而非主题蓝。
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

fn paint_action_tooltip(
    ui: &egui::Ui,
    anchor: Rect,
    text: &str,
    bg: Color32,
    id: Id,
    t: f32,
) {
    let t = t.clamp(0.0, 1.0);
    let alpha = (t * 255.0).round() as u8;
    let layer = egui::LayerId::new(egui::Order::Tooltip, id.with("tip_layer"));
    let painter = ui.ctx().layer_painter(layer);
    let text_color = Color32::from_rgba_unmultiplied(255, 255, 255, alpha);
    let galley = painter.layout_no_wrap(
        text.to_string(),
        FontId::proportional(12.0),
        text_color,
    );
    let pill_size = galley.size() + egui::vec2(16.0, 8.0);
    let screen = ui.ctx().content_rect();
    // 提示距图标 8px（按图标外框，不含点击热区留白）
    let above_y = anchor.top() - 8.0 - pill_size.y;
    let below_y = anchor.bottom() + 8.0;
    let (y, slide) = if above_y >= screen.top() + 2.0 {
        (above_y, (1.0 - t) * 4.0)
    } else {
        (below_y, -(1.0 - t) * 4.0)
    };
    let max_x = (screen.right() - pill_size.x - 2.0).max(screen.left() + 2.0);
    let x = (anchor.center().x - pill_size.x / 2.0).clamp(screen.left() + 2.0, max_x);
    let rect = Rect::from_min_size(Pos2::new(x, y + slide), pill_size);
    let bg = Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), alpha);
    painter.rect_filled(rect, CornerRadius::same(5), bg);
    painter.galley(rect.center() - galley.size() / 2.0, galley, text_color);
}

impl Widget for IconActionButton {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let dark = ui.visuals().dark_mode;
        let pal = palette(dark);
        let enabled = ui.is_enabled();
        let side = self.size.max(18.0);
        let (rect, response) = ui.allocate_exact_size(egui::vec2(side, side), Sense::click());
        let response = if enabled {
            response.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            response
        };
        let hovered = enabled && response.hovered();
        let id = response.id;
        let t = ui
            .ctx()
            .animate_bool_with_time(id.with("hover"), hovered, 0.2);
        let idle = if self.active { pal.accent } else { pal.muted };
        let (hover_color, tip_bg) = if self.danger {
            if dark {
                (
                    Color32::from_rgb(236, 94, 94),
                    Color32::from_rgb(164, 22, 22),
                )
            } else {
                (
                    Color32::from_rgb(168, 7, 7),
                    Color32::from_rgb(168, 7, 7),
                )
            }
        } else if dark {
            (pal.accent, Color32::from_rgb(26, 91, 132))
        } else {
            (pal.accent, pal.accent)
        };
        let mut color = blend(idle, hover_color, t);
        if !enabled {
            color = blend(color, pal.bg, 0.6);
        }
        let base = side * 0.62;
        let icon_side = base * (1.0 + 0.25 * t);
        let icon_rect = Rect::from_center_size(rect.center(), egui::vec2(icon_side, icon_side));
        paint_action_icon(ui.painter(), self.icon, icon_rect, color);

        if enabled {
            let now = ui.input(|i| i.time);
            let start_id = id.with("tip_start");
            let show_tip = if hovered {
                let start = ui.ctx().data_mut(|d| {
                    if let Some(s) = d.get_temp::<f64>(start_id) {
                        s
                    } else {
                        d.insert_temp(start_id, now);
                        now
                    }
                });
                let ready = now - start >= 0.2;
                if !ready {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(25));
                }
                ready
            } else {
                ui.ctx().data_mut(|d| {
                    let _ = d.remove_temp::<f64>(start_id);
                });
                false
            };
            let tip_t = ui
                .ctx()
                .animate_bool_with_time(id.with("tip_t"), show_tip, 0.15);
            if tip_t > 0.01 {
                let base_rect =
                    Rect::from_center_size(rect.center(), egui::vec2(base, base));
                paint_action_tooltip(ui, base_rect, &self.label, tip_bg, id, tip_t);
            }
        }
        response
    }
}

// ───────────────────────────── DawnUI「Download Ring」安装进度按钮

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DownloadRingState {
    Idle,
    Loading,
    Done,
}

pub struct DownloadRing {
    label: String,
    state: DownloadRingState,
    progress: f32,
    width: f32,
    height: f32,
}

impl DownloadRing {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            state: DownloadRingState::Idle,
            progress: 0.0,
            width: 134.0,
            height: 46.0,
        }
    }

    pub fn state(mut self, state: DownloadRingState) -> Self {
        self.state = state;
        self
    }

    pub fn progress(mut self, progress: f32) -> Self {
        self.progress = progress.clamp(0.0, 1.0);
        self
    }
}

fn ring_alpha(c: Color32, alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        c.r(),
        c.g(),
        c.b(),
        (c.a() as f32 * alpha.clamp(0.0, 1.0)).round() as u8,
    )
}

fn smooth_ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Widget for DownloadRing {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let id = ui.scope_id().with(("zephin_download_ring", self.label.as_str()));
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(self.width, self.height), Sense::click());
        let enabled = ui.is_enabled();
        let response = if enabled && self.state == DownloadRingState::Idle {
            response.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            response
        };
        let dark = ui.visuals().dark_mode;
        let pal = palette(dark);
        let load_target = self.state != DownloadRingState::Idle;
        let loading = self.state == DownloadRingState::Loading;
        let load_t = ui
            .ctx()
            .animate_bool_with_time_and_easing(id.with("load"), load_target, 0.4, smooth_ease)
            .clamp(0.0, 1.0);
        let done_t = ui
            .ctx()
            .animate_bool_with_time_and_easing(
                id.with("done"),
                self.state == DownloadRingState::Done,
                0.45,
                spring_out,
            )
            .clamp(0.0, 1.15);
        let cur_w = self.width + (self.height - self.width) * load_t;
        let pill = Rect::from_center_size(rect.center(), egui::vec2(cur_w, self.height));
        let radius = CornerRadius::same((self.height * 0.5).min(cur_w * 0.5).round() as u8);

        let (rest_bg, rest_border, text_col, ring_bg, ring_fg) = if dark {
            (
                Color32::from_rgb(38, 38, 38),
                Color32::from_rgb(60, 60, 60),
                Color32::from_rgb(240, 240, 240),
                Color32::from_rgb(68, 68, 68),
                Color32::WHITE,
            )
        } else {
            (
                Color32::from_rgb(232, 240, 250),
                Color32::from_rgb(198, 214, 235),
                pal.text,
                Color32::from_rgb(190, 207, 228),
                pal.accent,
            )
        };
        let done_bg = Color32::from_rgb(242, 242, 242);
        let done_border = Color32::from_rgb(220, 220, 220);
        let is_done = self.state == DownloadRingState::Done;
        let bg = if is_done {
            blend(rest_bg, done_bg, done_t.clamp(0.0, 1.0))
        } else {
            rest_bg
        };
        let border = if is_done {
            blend(rest_border, done_border, done_t.clamp(0.0, 1.0))
        } else {
            rest_border
        };
        let painter = ui.painter();
        painter.add(
            Shadow {
                offset: [0, 6],
                blur: 14,
                spread: 0,
                color: Color32::from_black_alpha(if dark { 130 } else { 40 }),
            }
            .as_shape(pill, radius),
        );
        painter.rect_filled(pill, radius, bg);
        painter.rect_stroke(
            pill,
            radius,
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );

        // 文案 + 下载图标（收起时淡出并缩小）
        let text_alpha = 1.0 - load_t;
        if text_alpha > 0.01 {
            let col = ring_alpha(text_col, text_alpha);
            let galley = painter.layout_no_wrap(
                self.label.clone(),
                FontId::proportional(14.0),
                col,
            );
            let scale = 1.0 - 0.2 * load_t;
            let icon_s = 15.0 * scale;
            let gap = 8.0;
            let total_w = icon_s + gap + galley.size().x;
            let start_x = pill.center().x - total_w / 2.0;
            let icon_rect = Rect::from_center_size(
                Pos2::new(start_x + icon_s / 2.0, pill.center().y),
                egui::vec2(icon_s, icon_s),
            );
            paint_action_icon(painter, ActionIcon::Download, icon_rect, col);
            painter.galley(
                Pos2::new(
                    start_x + icon_s + gap,
                    pill.center().y - galley.size().y / 2.0,
                ),
                galley,
                col,
            );
        }

        // 进度环
        let ring_alpha_t = if loading {
            (load_t * (1.0 - done_t.clamp(0.0, 1.0))).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if ring_alpha_t > 0.01 && cur_w > 18.0 {
            let center = pill.center();
            let r = 13.0_f32.min(cur_w * 0.5 - 4.0).max(4.0);
            let sw = 2.5_f32;
            let bgc = ring_alpha(ring_bg, ring_alpha_t);
            painter.circle_stroke(center, r, Stroke::new(sw, bgc));
            let p = self.progress.clamp(0.0, 1.0);
            if p > 0.001 {
                let fgc = ring_alpha(ring_fg, ring_alpha_t);
                let start = -std::f32::consts::FRAC_PI_2;
                let sweep = p * std::f32::consts::TAU;
                let steps = ((p * 64.0).ceil() as usize).max(2);
                let mut pts = Vec::with_capacity(steps + 1);
                for i in 0..=steps {
                    let a = start + sweep * (i as f32 / steps as f32);
                    pts.push(Pos2::new(center.x + a.cos() * r, center.y + a.sin() * r));
                }
                painter.add(egui::Shape::line(
                    pts.clone(),
                    Stroke::new(sw, fgc),
                ));
                painter.circle_filled(pts[0], sw * 0.5, fgc);
                if let Some(last) = pts.last() {
                    painter.circle_filled(*last, sw * 0.5, fgc);
                }
            }
        }

        // 完成对勾（弹簧放大）
        if is_done && done_t > 0.01 {
            let col = ring_alpha(Color32::from_rgb(17, 17, 17), done_t.clamp(0.0, 1.0));
            let size = 20.0 * (0.3 + 0.7 * done_t).clamp(0.0, 1.15);
            let rr = Rect::from_center_size(pill.center(), egui::vec2(size, size));
            paint_action_icon(painter, ActionIcon::Check, rr, col);
        }

        let load_animating = (load_t - if load_target { 1.0 } else { 0.0 }).abs() > 0.001;
        let done_animating =
            (done_t - if is_done { 1.0 } else { 0.0 }).abs() > 0.001;
        if load_animating || done_animating {
            ui.ctx().request_repaint();
        }
        response
    }
}

/// DawnUI 风格的下载/安装进度按钮（Idle 时可点击）。
pub fn download_ring(
    ui: &mut egui::Ui,
    label: &str,
    state: DownloadRingState,
    progress: f32,
) -> egui::Response {
    ui.add(
        DownloadRing::new(label)
            .state(state)
            .progress(progress),
    )
}

// ───────────────────────────── Uiverse「Delete」滑动图标按钮（卸载）

pub struct SlideDeleteButton {
    label: String,
    width: f32,
    height: f32,
    font_size: Option<f32>,
    id_salt: Option<String>,
}

impl SlideDeleteButton {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            width: 150.0,
            height: 40.0,
            font_size: None,
            id_salt: None,
        }
    }

    /// 为每个按钮提供唯一标识，避免列表中所有同文本按钮共享同一动画状态。
    pub fn id_salt(mut self, salt: impl Into<String>) -> Self {
        self.id_salt = Some(salt.into());
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = width.max(80.0);
        self
    }

    /// 自定义整体尺寸（文字/图标面板按高度等比缩放；用于与开关等小控件同行）。
    pub fn size(mut self, width: f32, height: f32) -> Self {
        self.width = width.max(34.0);
        self.height = height.max(16.0);
        self
    }

    /// 覆盖按高度等比缩放后的文字字号。
    pub fn font_size(mut self, size: f32) -> Self {
        self.font_size = Some(size.max(8.0));
        self
    }
}

impl Widget for SlideDeleteButton {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        // 内部图标/字号按高度等比缩放（默认 40 高时 k=1，行为与旧版一致）
        let k = (self.height / 40.0).clamp(0.35, 1.0);
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(self.width, self.height),
            Sense::click(),
        );
        // 以控件自身唯一 id（或显式 id_salt）作为动画键；同一 UI 内多个「卸载」按钮
        // 不再共用同一个动画 id（否则只有第一个有动画、且一触发就联动全部）。
        let id = match &self.id_salt {
            Some(salt) => egui::Id::unique(("zephin_slide_delete", salt.as_str(), self.label.as_str())),
            None => response.id,
        };
        let enabled = ui.is_enabled();
        let response = if enabled {
            response.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            response
        };
        let hovered = enabled && response.hovered();
        let pressed = enabled && response.is_pointer_button_down_on();
        let t = ui
            .ctx()
            .animate_bool_with_time(id.with("hover"), hovered || pressed, 0.3)
            .clamp(0.0, 1.0);
        let normal_bg = Color32::from_rgb(229, 0, 0);
        let normal_border = Color32::from_rgb(204, 0, 0);
        let active_bg = Color32::from_rgb(178, 0, 0);
        let active_border = Color32::from_rgb(178, 0, 0);
        let bg = if pressed {
            active_bg
        } else {
            blend(normal_bg, normal_border, t.clamp(0.0, 1.0))
        };
        let border = if pressed {
            active_border
        } else {
            normal_border
        };
        let panel_bg = if pressed { active_bg } else { normal_border };
        let radius = CornerRadius::same((6.0 * k).round() as u8);
        let painter = ui.painter();
        painter.rect_filled(rect, radius, bg);
        // 右侧图标面板：悬停时从图标面板宽度展开覆盖整个按钮
        let icon_w = 39.0_f32 * k;
        let panel_w = icon_w + (self.width - 2.0 - icon_w) * t;
        let panel_x = self.width - 1.0 - panel_w;
        let panel_rect = Rect::from_min_size(
            Pos2::new(rect.left() + panel_x, rect.top() + 1.0),
            egui::vec2(panel_w, self.height - 2.0),
        );
        painter.rect_filled(panel_rect, CornerRadius::same((5.0 * k).round() as u8), panel_bg);
        // 文字：悬停时变透明
        let text_alpha = ((1.0 - t) * 255.0).round() as u8;
        if text_alpha > 0 {
            let col = Color32::from_rgba_unmultiplied(255, 255, 255, text_alpha);
            let font_size = self.font_size.unwrap_or((14.0 * k).max(9.0));
            let galley = painter.layout_no_wrap(
                self.label.clone(),
                FontId::proportional(font_size),
                col,
            );
            let text_cx = rect.left() + (self.width - icon_w) * 0.5;
            painter.galley(
                Pos2::new(
                    text_cx - galley.size().x / 2.0,
                    rect.center().y - galley.size().y / 2.0,
                ),
                galley,
                col,
            );
        }
        // 垃圾桶图标
        let icon_sz = (20.0 * k).max(12.0);
        let icon_rect = Rect::from_center_size(panel_rect.center(), egui::vec2(icon_sz, icon_sz));
        paint_action_icon(painter, ActionIcon::Trash, icon_rect, Color32::WHITE);
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        if (t - if hovered || pressed { 1.0 } else { 0.0 }).abs() > 0.001 {
            ui.ctx().request_repaint();
        }
        response
    }
}

/// DawnUI/Uiverse 卸载按钮（悬停时垃圾桶图标面板滑出展开）。
pub fn slide_delete_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(SlideDeleteButton::new(label))
}

/// DawnUI 分段胶囊标签页（与 OPPO 耳机 / 翻译插件设置页同款样式）。
pub fn segmented_tabs(ui: &mut egui::Ui, id_salt: &str, labels: &[&str], current: &mut usize) {
    let count = labels.len();
    if count == 0 {
        return;
    }
    let dark = ui.visuals().dark_mode;
    let pal = palette(dark);
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(120.0 * count as f32, 36.0),
        Sense::click(),
    );
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let inner = rect.shrink(3.0);
    let seg_w = inner.width() / count as f32;
    let target = *current as f32;
    let anim = ui.ctx().animate_value_with_time(
        Id::unique(("zephin_segmented_tabs_anim", id_salt)),
        target,
        0.22,
    );
    let track_bg = if dark {
        Color32::from_rgb(30, 30, 35)
    } else {
        Color32::from_rgb(211, 228, 246)
    };
    let knob_col = if dark {
        Color32::from_rgb(54, 54, 62)
    } else {
        Color32::WHITE
    };
    let active_col = if dark {
        pal.text
    } else {
        Color32::from_rgb(11, 79, 138)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(18), track_bg);
    let knob_rect = egui::Rect::from_min_size(
        egui::pos2(
            inner.left() + seg_w * anim.clamp(0.0, (count - 1) as f32),
            inner.top(),
        ),
        egui::vec2(seg_w, inner.height()),
    );
    ui.painter()
        .rect_filled(knob_rect, CornerRadius::same(15), knob_col);
    for (i, label) in labels.iter().enumerate() {
        let color = if i == *current {
            active_col
        } else {
            pal.muted
        };
        ui.painter().text(
            egui::pos2(inner.left() + seg_w * (i as f32 + 0.5), rect.center().y),
            egui::Align2::CENTER_CENTER,
            *label,
            FontId::new(13.0, FontFamily::Proportional),
            color,
        );
    }
    if (anim - target).abs() > 0.001 {
        ui.ctx().request_repaint();
    }
    if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let idx = (((pos.x - inner.left()) / seg_w).floor() as i32)
                .clamp(0, (count - 1) as i32) as usize;
            if idx != *current {
                *current = idx;
                ui.ctx().request_repaint();
            }
        }
    }
}

/// 小标题（卡片内分组用）。
pub fn section_label(ui: &mut egui::Ui, text: &str) {
    let pal = palette(ui.visuals().dark_mode);
    ui.label(RichText::new(text).small().strong().color(pal.muted));
    ui.add_space(4.0);
}

// ───────────────────────────── 基础数学/颜色工具

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let a = a.to_array();
    let b = b.to_array();
    Color32::from_rgba_unmultiplied(
        lerp(a[0] as f32, b[0] as f32, t) as u8,
        lerp(a[1] as f32, b[1] as f32, t) as u8,
        lerp(a[2] as f32, b[2] as f32, t) as u8,
        lerp(a[3] as f32, b[3] as f32, t) as u8,
    )
}

fn smooth01(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 带轻微回弹的弹簧缓动（近似 cubic-bezier(.34, 1.56, .64, 1)）。
pub fn spring_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let c1 = 1.70158_f32;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

fn rotate_point(p: Pos2, pivot: Pos2, angle: f32) -> Pos2 {
    let (s, c) = angle.sin_cos();
    let dx = p.x - pivot.x;
    let dy = p.y - pivot.y;
    Pos2::new(pivot.x + dx * c - dy * s, pivot.y + dx * s + dy * c)
}

/// 简单弹簧积分，返回是否未稳定（需要继续重绘）。
fn spring_step(pos: &mut f32, vel: &mut f32, target: f32, dt: f32) -> bool {
    let steps = ((dt / 0.008).ceil() as usize).max(1);
    let h = dt / steps as f32;
    for _ in 0..steps {
        let accel = -170.0 * (*pos - target) - 16.0 * *vel;
        *vel += accel * h;
        *pos += *vel * h;
    }
    (*pos - target).abs() > 0.002 || vel.abs() > 0.01
}

// ───────────────────────────── 凸多边形交集（用于把墨水/月牙裁成药丸形状）

fn cross2(a: Pos2, b: Pos2, p: Pos2) -> f32 {
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
}

fn line_intersect(p1: Pos2, p2: Pos2, a: Pos2, b: Pos2) -> Pos2 {
    let r = p2 - p1;
    let s = b - a;
    let denom = r.x * s.y - r.y * s.x;
    if denom.abs() < 1e-6 {
        return p2;
    }
    let t = ((a.x - p1.x) * s.y - (a.y - p1.y) * s.x) / denom;
    p1 + r * t
}

/// Sutherland–Hodgman：用顺时针凸多边形 `clip` 裁剪 `subject`（两边同向，屏幕坐标 y 向下）。
fn convex_clip(subject: &[Pos2], clip: &[Pos2]) -> Vec<Pos2> {
    let mut out: Vec<Pos2> = subject.to_vec();
    if clip.len() < 3 {
        return Vec::new();
    }
    for i in 0..clip.len() {
        let a = clip[i];
        let b = clip[(i + 1) % clip.len()];
        let input = std::mem::take(&mut out);
        if input.is_empty() {
            break;
        }
        let mut prev = *input.last().unwrap();
        let mut prev_in = cross2(a, b, prev) >= 0.0;
        for &cur in &input {
            let cur_in = cross2(a, b, cur) >= 0.0;
            if cur_in {
                if !prev_in {
                    out.push(line_intersect(prev, cur, a, b));
                }
                out.push(cur);
            } else if prev_in {
                out.push(line_intersect(prev, cur, a, b));
            }
            prev = cur;
            prev_in = cur_in;
        }
    }
    out
}

fn circle_poly(center: Pos2, radius: f32, segments: usize) -> Vec<Pos2> {
    let n = segments.max(8);
    let mut pts = Vec::with_capacity(n);
    for i in 0..n {
        let a = -std::f32::consts::FRAC_PI_2
            + std::f32::consts::TAU * i as f32 / n as f32;
        pts.push(Pos2::new(
            center.x + a.cos() * radius,
            center.y + a.sin() * radius,
        ));
    }
    pts
}

/// 药丸（stadium）轮廓，圆角半径为 rect 高度的一半；顺时针（屏幕坐标 y 向下）。
fn pill_poly(rect: Rect, cap_segments: usize) -> Vec<Pos2> {
    let r = rect.height() / 2.0;
    let n = cap_segments.max(4);
    let cy = rect.center().y;
    let mut pts = Vec::with_capacity(n * 2 + 2);
    let right_cx = rect.max.x - r;
    for i in 0..=n {
        let a = -std::f32::consts::FRAC_PI_2
            + std::f32::consts::PI * i as f32 / n as f32;
        pts.push(Pos2::new(right_cx + r * a.cos(), cy + r * a.sin()));
    }
    let left_cx = rect.min.x + r;
    for i in 0..=n {
        let a = std::f32::consts::FRAC_PI_2
            + std::f32::consts::PI * i as f32 / n as f32;
        pts.push(Pos2::new(left_cx + r * a.cos(), cy + r * a.sin()));
    }
    pts
}

// ───────────────────────────── Ink Switch（DawnUI · 开关）

#[derive(Clone, Copy, Default)]
struct InkAnim {
    pos: f32,
    vel: f32,
    ink: f32,
    init: bool,
}

/// 墨水瓶开关：打开时白色墨水从滑块向整条轨道晕开。
/// `height` 为控件高度（设计稿 48 等比缩放）。
/// ink_switch 在指定标称高度下的实际渲染尺寸（整体再缩小 5px，宽 = 106 * h / 48）。
pub fn ink_switch_size(height: f32) -> (f32, f32) {
    let h = (height - 5.0).max(18.0);
    (106.0 * h / 48.0, h)
}

pub fn ink_switch(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    on: &mut bool,
    height: f32,
) -> egui::Response {
    let id = Id::unique(("zephin_ink_switch", id_salt));
    // 开关整体再缩小 5px（按高度等比缩小）；实际渲染尺寸用 ink_switch_size 查询
    let (width, height) = ink_switch_size(height);
    let s = height / 48.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);

    let mut anim = ui
        .memory(|m| m.data.get_temp::<InkAnim>(id))
        .unwrap_or_default();
    if !anim.init {
        anim.pos = if *on { 1.0 } else { 0.0 };
        anim.ink = anim.pos;
        anim.init = true;
    }
    if response.clicked() {
        *on = !*on;
    }
    let target = if *on { 1.0 } else { 0.0 };

    let dt = ui.input(|i| i.stable_dt).clamp(0.0, 0.05);
    let unstable = spring_step(&mut anim.pos, &mut anim.vel, target, dt);
    let ink_speed = 1.0 / 0.6;
    if anim.ink < target {
        anim.ink = (anim.ink + ink_speed * dt).min(target);
    } else if anim.ink > target {
        anim.ink = (anim.ink - ink_speed * dt).max(target);
    }
    let settled = !unstable && (anim.ink - target).abs() < 0.001;
    if !settled {
        ui.ctx().request_repaint();
    }
    ui.memory_mut(|m| m.data.insert_temp(id, anim));

    let p = ui.painter();
    let radius = height / 2.0;
    let dark = ui.visuals().dark_mode;
    // 深色主题：深轨道 + 白墨水 + 黑滑块；浅色主题整套反转：浅轨道 + 黑墨水 + 白滑块
    let (track_off, ink_color, knob_off, knob_on, dot_off, dot_on, knob_dot) = if dark {
        (
            Color32::from_rgb(31, 31, 31),
            Color32::from_rgb(242, 242, 242),
            Color32::from_rgb(23, 23, 23),
            Color32::from_rgb(17, 17, 17),
            Color32::from_rgb(68, 68, 68),
            Color32::from_rgb(187, 187, 187),
            Color32::from_rgb(255, 255, 255),
        )
    } else {
        (
            // 浅色模式以浅蓝为基调：浅蓝灰轨道 + 强调蓝墨水 + 白滑块 + 蓝中心点
            Color32::from_rgb(205, 220, 237),
            Color32::from_rgb(0, 120, 212),
            Color32::from_rgb(246, 250, 253),
            Color32::from_rgb(255, 255, 255),
            Color32::from_rgb(152, 174, 200),
            Color32::from_rgb(190, 222, 252),
            Color32::from_rgb(0, 120, 212),
        )
    };

    let pad = 5.0 * s;
    let knob_size = 38.0 * s;
    let knob_off_cx = pad + knob_size / 2.0;
    let knob_on_cx = 63.0 * s + knob_size / 2.0;
    let pos_clamped = anim.pos.clamp(-0.05, 1.05);
    let knob_cx = rect.min.x + lerp(knob_off_cx, knob_on_cx, pos_clamped);
    let cy = rect.center().y;
    let ink_radius = 120.0 * s * smooth01(anim.ink);
    // 圆完全覆盖药丸时直接画整条药丸，避免墨水与轨道叠出灰线
    let ink_covers = anim.ink > 0.001
        && ink_radius >= (knob_cx - rect.min.x).max(rect.max.x - knob_cx);

    // 柔和投影（替代描边线）
    p.add(
        crate::theme::shadow_control(dark).as_shape(rect, CornerRadius::same(radius as u8)),
    );

    if ink_covers {
        p.rect_filled(rect, CornerRadius::same(radius as u8), ink_color);
    } else {
        // 轨道药丸
        p.rect_filled(rect, CornerRadius::same(radius as u8), track_off);
        // 墨水：圆与药丸轨道的凸交集直接画成一个多边形，避免裁剪矩形留下的边线与多层抗锯齿
        if anim.ink > 0.001 {
            let ink = convex_clip(
                &circle_poly(Pos2::new(knob_cx, cy), ink_radius, 48),
                &pill_poly(rect, 16),
            );
            if ink.len() >= 3 {
                p.add(egui::Shape::convex_polygon(ink, ink_color, Stroke::NONE));
            }
        }
    }

    // 小圆点
    let t_clamped = anim.pos.clamp(0.0, 1.0);
    let dot_cx = rect.min.x + lerp(width - 22.0 * s, 22.0 * s, t_clamped);
    p.circle_filled(
        Pos2::new(dot_cx, cy),
        2.0 * s,
        lerp_color(dot_off, dot_on, t_clamped),
    );

    // 滑块 + 中心点（浅色主题下降级为深色点）
    let knob_center = Pos2::new(knob_cx, cy);
    let knob_rect = Rect::from_center_size(knob_center, egui::vec2(knob_size, knob_size));
    p.add(
        egui::Shadow {
            offset: [0, 1],
            blur: 4,
            spread: 0,
            color: Color32::from_black_alpha(if dark { 110 } else { 56 }),
        }
        .as_shape(knob_rect, CornerRadius::same((knob_size / 2.0) as u8)),
    );
    p.circle_filled(
        knob_center,
        knob_size / 2.0,
        lerp_color(knob_off, knob_on, t_clamped),
    );
    p.circle_filled(knob_center, 6.5 * s, knob_dot);

    response
}

// ───────────────────────────── Day Night（DawnUI · 日夜切换）

#[derive(Clone, Copy, Default)]
struct DayNightAnim {
    pos: f32,
    vel: f32,
    init: bool,
}

fn piecewise(t: f64, keys: &[(f64, f32)]) -> f32 {
    let mut prev = keys[0];
    for &k in keys {
        if t <= k.0 {
            let span = (k.0 - prev.0).max(1e-6);
            let u = ((t - prev.0) / span) as f32;
            return lerp(prev.1, k.1, u);
        }
        prev = k;
    }
    keys.last().map(|k| k.1).unwrap_or(0.0)
}

/// 日夜开关：太阳滑到另一侧被遮成月亮，星星浮现。
pub fn day_night_switch(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    night: &mut bool,
) -> egui::Response {
    let id = Id::unique(("zephin_day_night", id_salt));
    let height = 27.0_f32;
    let s = height / 46.0;
    let width = 100.0 * s;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);

    let mut anim = ui
        .memory(|m| m.data.get_temp::<DayNightAnim>(id))
        .unwrap_or_default();
    if !anim.init {
        anim.pos = if *night { 1.0 } else { 0.0 };
        anim.init = true;
    }
    if response.clicked() {
        *night = !*night;
    }
    let target = if *night { 1.0 } else { 0.0 };
    let dt = ui.input(|i| i.stable_dt).clamp(0.0, 0.05);
    let unstable = spring_step(&mut anim.pos, &mut anim.vel, target, dt);
    if unstable {
        ui.ctx().request_repaint();
    }
    ui.memory_mut(|m| m.data.insert_temp(id, anim));

    let t = anim.pos.clamp(0.0, 1.0);
    let radius = height / 2.0;
    let p = ui.painter();
    let dark = ui.visuals().dark_mode;
    // 浅色主题整体反转：中灰轨道 + 深色太阳/光芒（深色主题仍是深轨道 + 白色太阳/月亮）
    let (night_bg, day_bg, knob_color, ray_rgb) = if dark {
        (
            Color32::from_rgb(26, 26, 26),
            Color32::from_rgb(189, 189, 189),
            Color32::from_rgb(255, 255, 255),
            (255_u8, 255_u8, 255_u8),
        )
    } else {
        (
            // 浅色模式：浅蓝轨道上的白色太阳
            Color32::from_rgb(214, 227, 241),
            Color32::from_rgb(160, 204, 242),
            Color32::from_rgb(255, 255, 255),
            (255_u8, 255_u8, 255_u8),
        )
    };
    let track_color = lerp_color(day_bg, night_bg, smooth01(t));
    p.add(
        crate::theme::shadow_control(dark).as_shape(rect, CornerRadius::same(radius as u8)),
    );
    p.rect_filled(rect, CornerRadius::same(radius as u8), track_color);

    // 星星（含闪烁）
    let time = ui.input(|i| i.time);
    let star_alpha = smooth01(t);
    if star_alpha > 0.01 {
        for (sx, sy, phase) in [(16.0, 12.0, 0.0f64), (30.0, 27.0, 0.5), (20.0, 33.0, 1.0)] {
            let twinkle = 0.55 + 0.45 * ((time * 3.9 + phase * 3.9) as f32).sin();
            p.circle_filled(
                Pos2::new(rect.min.x + sx * s, rect.min.y + sy * s),
                1.5 * s,
                Color32::from_white_alpha((star_alpha * twinkle * 255.0) as u8),
            );
        }
        ui.ctx().request_repaint();
    }

    let knob_x = rect.min.x + (5.0 + 54.0 * anim.pos) * s;
    let knob_y = rect.min.y + 5.0 * s;
    let knob_r = 18.0 * s;
    let knob_center = Pos2::new(knob_x + knob_r, knob_y + knob_r);
    p.circle_filled(knob_center, knob_r, knob_color);

    // 太阳光芒（旋转 + 夜间淡出）
    let rays_alpha = 1.0 - smooth01(t);
    if rays_alpha > 0.01 || !unstable {
        let spin = (time * std::f64::consts::TAU / 8.0) as f32;
        let ray_color = Color32::from_rgba_unmultiplied(
            ray_rgb.0,
            ray_rgb.1,
            ray_rgb.2,
            (rays_alpha * 255.0) as u8,
        );
        if rays_alpha > 0.01 {
            for i in 0..8 {
                let angle = spin + i as f32 * std::f32::consts::FRAC_PI_4;
                let dir = egui::vec2(angle.cos(), angle.sin());
                let from = knob_center + dir * 17.0 * s;
                let to = knob_center + dir * 22.0 * s;
                p.line_segment([from, to], Stroke::new(2.5 * s, ray_color));
            }
            ui.ctx().request_repaint();
        }
    }

    // 月牙遮罩（延迟出现）：取遮罩圆与轨道药丸的交集，避免圆溢出到轨道外露黑边
    let mask_progress = smooth01((t - 0.15) / 0.85);
    if mask_progress > 0.01 {
        let angle = -30.0_f32.to_radians() * anim.pos;
        let local = egui::vec2(9.0 * s, -12.0 * s);
        let offset = rotate_point(knob_center + local, knob_center, angle) - knob_center;
        let mask = convex_clip(
            &circle_poly(
                knob_center + offset,
                14.0 * s * mask_progress,
                40,
            ),
            &pill_poly(rect, 16),
        );
        if mask.len() >= 3 {
            p.add(egui::Shape::convex_polygon(mask, track_color, Stroke::NONE));
        }
    }

    response
}

// ───────────────────────────── Bell Toggle（DawnUI · 通知铃铛）

fn bell_shape(p: &egui::Painter, origin: Pos2, unit: f32, pivot: Pos2, angle: f32, color: Color32) {
    let map = |x: f32, y: f32| -> Pos2 {
        let pt = Pos2::new(origin.x + x * unit, origin.y + y * unit);
        rotate_point(pt, pivot, angle)
    };
    let mut body = Vec::new();
    body.push(map(4.2, 18.3));
    body.push(map(6.0, 16.5));
    body.push(map(6.0, 11.0));
    for i in 0..=10 {
        let a = std::f32::consts::PI + std::f32::consts::PI * i as f32 / 10.0;
        let x = 12.0 + 6.0 * a.cos();
        let y = 11.0 + 6.0 * a.sin();
        body.push(map(x, y));
    }
    body.push(map(18.0, 16.5));
    body.push(map(19.8, 18.3));
    p.add(egui::Shape::convex_polygon(body, color, Stroke::NONE));
    p.circle_filled(map(12.0, 4.6), 1.3 * unit, color);
    p.circle_filled(map(12.0, 20.6), 1.7 * unit, color);
}

/// 通知铃铛：铃铛间歇摇摆、角标弹出（通知/更新提示的视觉组件）。
/// 点击会重新开始摇摆动画。
pub fn bell_toggle(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    badge: u32,
    label: &str,
) -> egui::Response {
    let pal = palette(ui.visuals().dark_mode);
    let id = Id::unique(("zephin_bell", id_salt));
    let (outer, response) = ui.allocate_exact_size(egui::vec2(104.0, 108.0), Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let btn_rect = Rect::from_center_size(
        outer.center_top() + egui::vec2(0.0, 36.0),
        egui::vec2(74.0, 72.0),
    );

    let now = ui.input(|i| i.time);
    let mut ring_start = ui
        .memory(|m| m.data.get_temp::<f64>(id))
        .unwrap_or(now);
    if response.clicked() {
        ring_start = now;
        ui.memory_mut(|m| m.data.insert_temp(id, ring_start));
    }
    ui.ctx().request_repaint();
    let period = 2.6_f64;
    let phase = ((now - ring_start).rem_euclid(period)) / period;
    let ring_keys: &[(f64, f32)] = &[
        (0.0, 0.0),
        (0.08, 0.0),
        (0.14, 22.0),
        (0.22, -18.0),
        (0.30, 13.0),
        (0.38, -8.0),
        (0.46, 4.0),
        (0.54, 0.0),
        (1.0, 0.0),
    ];
    let angle = piecewise(phase, ring_keys).to_radians();
    let badge_scale = piecewise(
        phase,
        &[
            (0.0, 1.0),
            (0.06, 1.0),
            (0.12, 1.3),
            (0.20, 0.92),
            (0.28, 1.0),
            (1.0, 1.0),
        ],
    );

    let p = ui.painter();
    let dark = ui.visuals().dark_mode;
    p.add(egui::Shadow {
        offset: [0, 4],
        blur: 12,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 120 } else { 44 }),
    }
    .as_shape(btn_rect, CornerRadius::same(16)));
    // 按钮配色随主题反转：深色主题深底白铃，浅色主题浅底深铃
    let btn_fill = if dark {
        Color32::from_rgb(46, 46, 46)
    } else {
        Color32::from_rgb(207, 227, 248)
    };
    let icon_color = if dark {
        Color32::from_rgb(255, 255, 255)
    } else {
        Color32::from_rgb(11, 79, 138)
    };
    let (badge_outer, badge_inner, badge_text) = if dark {
        (
            Color32::from_rgb(20, 20, 20),
            Color32::from_rgb(250, 250, 250),
            Color32::from_rgb(17, 17, 17),
        )
    } else {
        (
            Color32::from_rgb(250, 252, 255),
            Color32::from_rgb(0, 120, 212),
            Color32::from_rgb(255, 255, 255),
        )
    };
    p.rect_filled(btn_rect, CornerRadius::same(16), btn_fill);

    let unit = 30.0 / 24.0;
    let icon_origin = btn_rect.center() - egui::vec2(15.0, 15.0);
    let pivot = icon_origin + egui::vec2(15.0, 2.4);
    bell_shape(p, icon_origin, unit, pivot, angle, icon_color);

    if badge > 0 {
        let badge_center = btn_rect.min + egui::vec2(71.0, 3.0);
        p.circle_filled(badge_center, 13.0 * badge_scale, badge_outer);
        p.circle_filled(badge_center, 11.0 * badge_scale, badge_inner);
        p.text(
            badge_center,
            egui::Align2::CENTER_CENTER,
            badge.to_string(),
            FontId::new(12.0 * badge_scale, FontFamily::Proportional),
            badge_text,
        );
    }

    p.text(
        Pos2::new(outer.center().x, outer.max.y - 9.0),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::new(13.0, FontFamily::Proportional),
        pal.muted,
    );

    response
}

/// 侧边栏标题旁的紧凑通知铃铛：仅作为 Zephin tool 本体的「软件更新通知」入口。
pub struct CompactBellToggle<'a> {
    id_salt: &'a str,
    badge: u32,
    tooltip: &'a str,
}

impl<'a> CompactBellToggle<'a> {
    pub fn new(id_salt: &'a str, badge: u32) -> Self {
        Self {
            id_salt,
            badge,
            tooltip: "软件更新通知",
        }
    }

    pub fn tooltip(mut self, tooltip: &'a str) -> Self {
        self.tooltip = tooltip;
        self
    }
}

impl Widget for CompactBellToggle<'_> {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let dark = ui.visuals().dark_mode;
        let pal = palette(dark);
        let (rect, response) = ui.allocate_exact_size(egui::vec2(30.0, 28.0), Sense::click());
        let response = response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(self.tooltip);
        let id = Id::unique(("zephin_compact_bell", self.id_salt));
        let now = ui.input(|i| i.time);
        let mut anim_start = ui
            .memory(|m| m.data.get_temp::<f64>(id))
            .unwrap_or(now - 10.0);
        if response.clicked() {
            anim_start = now;
            ui.memory_mut(|m| m.data.insert_temp(id, anim_start));
        }
        let elapsed = now - anim_start;
        let angle = if (0.0..1.0).contains(&elapsed) {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(16));
            piecewise(
                elapsed,
                &[
                    (0.0, 0.0),
                    (0.14, 0.0),
                    (0.28, 16.0),
                    (0.42, -13.0),
                    (0.56, 9.0),
                    (0.70, -5.0),
                    (0.84, 2.0),
                    (1.0, 0.0),
                ],
            )
            .to_radians()
        } else {
            0.0
        };
        let hovered = response.hovered();
        if hovered {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(8), pal.card_hover);
        }
        let unit = 0.84;
        let icon_origin = rect.center() - egui::vec2(12.0 * unit, 13.4 * unit);
        let pivot = icon_origin + egui::vec2(12.0 * unit, 2.8 * unit);
        bell_shape(
            ui.painter(),
            icon_origin,
            unit,
            pivot,
            angle,
            if hovered { pal.text } else { pal.muted },
        );
        if self.badge > 0 {
            let badge_center = Pos2::new(rect.right() - 4.0, rect.top() + 5.0);
            let r = if self.badge >= 10 { 8.0 } else { 6.5 };
            let (badge_outer, badge_inner, badge_text) = if dark {
                (
                    Color32::from_rgb(20, 20, 20),
                    Color32::from_rgb(250, 250, 250),
                    Color32::from_rgb(17, 17, 17),
                )
            } else {
                (
                    Color32::from_rgb(250, 252, 255),
                    Color32::from_rgb(0, 120, 212),
                    Color32::WHITE,
                )
            };
            let p = ui.painter();
            p.circle_filled(badge_center, r + 2.0, badge_outer);
            p.circle_filled(badge_center, r, badge_inner);
            let text = if self.badge > 99 {
                "99+".to_string()
            } else {
                self.badge.to_string()
            };
            p.text(
                badge_center,
                egui::Align2::CENTER_CENTER,
                text,
                FontId::new(if self.badge > 9 { 8.5 } else { 10.0 }, FontFamily::Proportional),
                badge_text,
            );
        }
        response
    }
}

// ───────────────────────────── Hotkey Recorder（DawnUI · 快捷键录制）

fn is_modifier_key(key: egui::Key) -> bool {
    matches!(
        key,
        egui::Key::ShiftLeft
            | egui::Key::ShiftRight
            | egui::Key::ControlLeft
            | egui::Key::ControlRight
            | egui::Key::AltLeft
            | egui::Key::AltRight
            | egui::Key::SuperLeft
            | egui::Key::SuperRight
    )
}

fn egui_key_to_name(key: egui::Key) -> Option<String> {
    let raw = format!("{key:?}");
    if let Some(digit) = raw.strip_prefix("Num") {
        if digit.len() == 1 && digit.chars().all(|c| c.is_ascii_digit()) {
            return Some(digit.to_string());
        }
    }
    match raw.as_str() {
        "ArrowLeft" => return Some("Left".into()),
        "ArrowRight" => return Some("Right".into()),
        "ArrowUp" => return Some("Up".into()),
        "ArrowDown" => return Some("Down".into()),
        "Escape" => return Some("Esc".into()),
        "Equals" => return Some("Plus".into()),
        "Space" | "Tab" | "Enter" | "Minus" | "Plus" | "Home" | "End" | "PageUp"
        | "PageDown" | "Delete" | "Backspace" | "Insert" => return Some(raw),
        _ => {}
    }
    if raw.len() == 1 {
        let ch = raw.chars().next().unwrap();
        if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
            return Some(raw);
        }
    }
    if let Some(rest) = raw.strip_prefix('F') {
        if rest.parse::<u32>().is_ok() {
            return Some(raw);
        }
    }
    None
}

fn caps_from_spec(spec: &HotkeySpec) -> Vec<String> {
    let mut caps = Vec::new();
    if spec.win {
        caps.push("Win".into());
    }
    if spec.ctrl {
        caps.push("Ctrl".into());
    }
    if spec.alt {
        caps.push("Alt".into());
    }
    if spec.shift {
        caps.push("Shift".into());
    }
    if !spec.key.is_empty() {
        caps.push(spec.key.clone());
    }
    caps
}

fn held_mods() -> (bool, bool, bool, bool) {
    zephin_core::win::pressed_modifiers()
}

#[derive(Clone, Default)]
struct RecState {
    recording: bool,
    candidate: Option<HotkeySpec>,
    candidate_key_released: bool,
    message: String,
    message_kind: u8, // 0 info, 1 error/conflict, 2 saved
    shake_start: f64,
    saved_start: f64,
    tried: Vec<String>,
}

/// 快捷键录制控件（DawnUI Hotkey Recorder 风格）：
/// 点击输入框后按住组合键，键帽随按键下沉，全部松开才保存；无有效修饰键或冲突时抖动提示。
/// 录制中 Esc 取消、Backspace 清除；冲突检测读取 `zephin_taken_hotkeys`（设置页写入）。
pub fn hotkey_capture(ui: &mut egui::Ui, id_salt: &str, spec: &mut HotkeySpec) -> bool {
    hotkey_capture_with_action(ui, id_salt, spec, None).0
}

/// 快捷键录制控件；`extra_label` 非空时在同一行「清除」按钮右侧追加一个同尺寸按钮，
/// 返回 (快捷键是否变化, 追加按钮是否被点击)。
pub fn hotkey_capture_with_action(
    ui: &mut egui::Ui,
    id_salt: &str,
    spec: &mut HotkeySpec,
    extra_label: Option<&str>,
) -> (bool, bool) {
    let pal = palette(ui.visuals().dark_mode);
    let id = Id::unique(("zephin_hotkey_recorder", id_salt));
    let state_id = id.with("state");
    let mut st = ui
        .memory(|m| m.data.get_temp::<RecState>(state_id))
        .unwrap_or_default();
    let mut changed = false;
    let mut extra_requested = false;
    let now = ui.input(|i| i.time);
    let well_size = egui::vec2(240.0, 32.0);
    let mut start_recording = false;
    let mut clear_requested = false;

    ui.vertical(|ui| {
    ui.horizontal(|ui| {
        let (well_rect, well_resp) = ui.allocate_exact_size(
            well_size,
            if st.recording {
                Sense::hover()
            } else {
                Sense::click()
            },
        );
        let well_resp = if st.recording {
            well_resp
        } else {
            well_resp.on_hover_cursor(CursorIcon::PointingHand)
        };
        if !st.recording && well_resp.clicked() {
            start_recording = true;
        }

        // 震动偏移（一次 0.32 秒的左右抖动）
        let shake_elapsed = now - st.shake_start;
        let shake_off = if shake_elapsed >= 0.0 && shake_elapsed < 0.32 {
            let e = (shake_elapsed / 0.32) as f32;
            (e * 4.0 * std::f32::consts::PI).sin() * 4.5 * (1.0 - e)
        } else {
            0.0
        };
        let draw_rect = well_rect.translate(egui::vec2(shake_off, 0.0));

        // 输入框底色（无描边软填充；浅色模式用浅蓝底，录制中加深一档蓝）
        let dark = ui.visuals().dark_mode;
        let well_bg = if dark {
            if st.recording {
                Color32::from_rgb(22, 22, 22)
            } else if well_resp.hovered() {
                pal.card_hover
            } else {
                pal.input_bg
            }
        } else if st.recording {
            Color32::from_rgb(212, 231, 249)
        } else if well_resp.hovered() {
            Color32::from_rgb(225, 237, 250)
        } else {
            Color32::from_rgb(236, 243, 251)
        };
        ui.painter()
            .rect_filled(draw_rect, CornerRadius::same(8), well_bg);

        // 录制中的脉冲小点
        if st.recording {
            let pulse = 0.45 + 0.55 * ((now * 5.7) as f32).sin().abs();
            ui.painter().circle_filled(
                draw_rect.left_center() + egui::vec2(13.0, 0.0),
                2.8,
                pal.accent.gamma_multiply(pulse),
            );
        }

        // 计算要显示的键帽
        let (live_win, live_ctrl, live_alt, live_shift) = held_mods();
        let saved_highlight = now - st.saved_start >= 0.0 && now - st.saved_start < 0.9;
        let mut caps: Vec<(String, bool, bool)> = Vec::new(); // (text, held, saved)
        if st.recording {
            if let Some(cand) = &st.candidate {
                let mods = [
                    ("Win", cand.win, live_win),
                    ("Ctrl", cand.ctrl, live_ctrl),
                    ("Alt", cand.alt, live_alt),
                    ("Shift", cand.shift, live_shift),
                ];
                for (name, present, held) in mods {
                    if present {
                        caps.push((name.to_string(), held, false));
                    }
                }
                caps.push((cand.key.clone(), !st.candidate_key_released, false));
            } else {
                let live = [
                    ("Win", live_win),
                    ("Ctrl", live_ctrl),
                    ("Alt", live_alt),
                    ("Shift", live_shift),
                ];
                if live.iter().any(|(_, down)| *down) {
                    for (name, down) in live {
                        if down {
                            caps.push((name.to_string(), true, false));
                        }
                    }
                } else if !st.tried.is_empty() {
                    for t in &st.tried {
                        caps.push((t.clone(), false, false));
                    }
                }
            }
            if caps.is_empty() {
                ui.painter().text(
                    Pos2::new(draw_rect.left_center().x + 24.0, draw_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    "请按下快捷键…",
                    FontId::new(12.5, FontFamily::Proportional),
                    pal.muted,
                );
            }
        } else if !spec.is_empty() {
            for cap in caps_from_spec(spec) {
                caps.push((cap, false, saved_highlight));
            }
        } else {
            ui.painter().text(
                Pos2::new(draw_rect.left_center().x + 12.0, draw_rect.center().y),
                egui::Align2::LEFT_CENTER,
                "未设置",
                FontId::new(12.5, FontFamily::Proportional),
                pal.muted,
            );
        }

        // 绘制键帽
        if !caps.is_empty() {
            let font = FontId::new(12.0, FontFamily::Proportional);
            let galleys: Vec<_> = caps
                .iter()
                .map(|(text, _, _)| {
                    ui.painter()
                        .layout_no_wrap(text.clone(), font.clone(), Color32::WHITE)
                })
                .collect();
            let gap = 4.0;
            let widths: Vec<f32> = galleys
                .iter()
                .map(|g| (g.size().x + 12.0).max(22.0))
                .collect();
            let total: f32 =
                widths.iter().sum::<f32>() + gap * (caps.len() as f32 - 1.0).max(0.0);
            let mut x = draw_rect.center().x - total / 2.0;
            // 键帽配色随主题反转（无描边，靠填充与投影分层）
            let dark = ui.visuals().dark_mode;
            let (cap_fill, cap_fill_held, cap_shadow, cap_text, saved_fill, saved_text) =
                if dark {
                    (
                        Color32::from_rgb(46, 46, 54),
                        Color32::from_rgb(64, 64, 76),
                        Color32::from_rgb(5, 5, 5),
                        Color32::from_rgb(250, 250, 250),
                        Color32::from_rgb(236, 236, 240),
                        Color32::from_rgb(17, 17, 17),
                    )
                } else {
                    (
                        Color32::from_rgb(206, 227, 248),
                        Color32::from_rgb(183, 213, 245),
                        Color32::from_rgb(166, 194, 224),
                        Color32::from_rgb(12, 66, 112),
                        Color32::from_rgb(0, 120, 212),
                        Color32::from_rgb(255, 255, 255),
                    )
                };
            for (i, (_, held, saved)) in caps.iter().enumerate() {
                let w = widths[i];
                let h = 20.0;
                let sink = if *held { 1.6 } else { 0.0 };
                let base_y = draw_rect.center().y - h / 2.0 + sink;
                let cap_rect = Rect::from_min_size(Pos2::new(x, base_y), egui::vec2(w, h));
                if *saved {
                    ui.painter().rect_filled(
                        cap_rect,
                        CornerRadius::same(4),
                        saved_fill,
                    );
                } else {
                    ui.painter().rect_filled(
                        cap_rect.translate(egui::vec2(0.0, 2.0)),
                        CornerRadius::same(4),
                        cap_shadow,
                    );
                    ui.painter().rect_filled(
                        cap_rect,
                        CornerRadius::same(4),
                        if *held { cap_fill_held } else { cap_fill },
                    );
                }
                let text_color = if *saved { saved_text } else { cap_text };
                let galley =
                    ui.painter()
                        .layout_no_wrap(caps[i].0.clone(), font.clone(), text_color);
                ui.painter().galley(
                    Pos2::new(
                        cap_rect.center().x - galley.size().x / 2.0,
                        cap_rect.center().y - galley.size().y / 2.0,
                    ),
                    galley,
                    text_color,
                );
                x += w + gap;
            }
        }

        if !st.recording
            && !spec.is_empty()
            && ui
                .add_sized([56.0, 32.0], SoftButton::new("清除").small())
                .clicked()
        {
            clear_requested = true;
        }
        if let Some(label) = extra_label {
            if ui
                .add_sized([56.0, 32.0], SoftButton::new(label).small())
                .clicked()
            {
                extra_requested = true;
            }
        }
    });

    // 消息行（在输入框下方）
    let message_text = if st.message.is_empty() {
        if st.recording {
            "松开按键后自动保存 · Esc 取消".to_string()
        } else {
            "点击输入框开始录制".to_string()
        }
    } else {
        st.message.clone()
    };
    let msg_color = match st.message_kind {
        1 => pal.danger,
        2 => pal.success,
        _ => pal.muted,
    };
    ui.label(RichText::new(message_text).small().color(msg_color));
    });

    if extra_requested {
        st.message.clear();
        st.message_kind = 0;
    }

    if clear_requested && !spec.is_empty() {
        *spec = HotkeySpec::default();
        changed = true;
        st.recording = false;
        st.candidate = None;
        st.tried.clear();
        st.message = "已清除快捷键".into();
        st.message_kind = 0;
    }

    if start_recording {
        st.recording = true;
        st.candidate = None;
        st.candidate_key_released = false;
        st.tried.clear();
        st.message = "按下快捷键（支持组合键或单键 Space / F1–F12）".into();
        st.message_kind = 0;
    }

    if st.recording {
        ui.ctx().request_repaint();
        let events = ui.input(|i| i.events.clone());
        for ev in events {
            if let egui::Event::Key {
                key,
                pressed,
                repeat,
                ..
            } = ev
            {
                if is_modifier_key(key) {
                    continue;
                }
                let Some(name) = egui_key_to_name(key) else {
                    continue;
                };
                if !pressed {
                    if st.candidate.as_ref().is_some_and(|c| c.key == name) {
                        st.candidate_key_released = true;
                    }
                    continue;
                }
                if repeat {
                    continue;
                }
                let (win, ctrl, alt, shift) = held_mods();
                let any_mod = win || ctrl || alt || shift;
                if name == "Esc" && !any_mod && st.candidate.is_none() {
                    st.recording = false;
                    st.candidate = None;
                    st.tried.clear();
                    st.message = "已取消录制".into();
                    st.message_kind = 0;
                    break;
                }
                if name == "Backspace" && !any_mod && st.candidate.is_none() {
                    if !spec.is_empty() {
                        *spec = HotkeySpec::default();
                        changed = true;
                        st.message = "已清除快捷键".into();
                        st.message_kind = 0;
                    }
                    st.recording = false;
                    st.tried.clear();
                    break;
                }
                st.candidate = Some(HotkeySpec {
                    win,
                    ctrl,
                    alt,
                    shift,
                    key: name,
                });
                st.candidate_key_released = false;
                st.tried.clear();
                st.message = "保持按住，松开后保存".into();
                st.message_kind = 0;
            }
        }

        // 全部松开 → 判定
        if let Some(cand) = st.candidate.clone() {
            let (win, ctrl, alt, shift) = held_mods();
            let mods_released = !(win || ctrl || alt || shift);
            if st.candidate_key_released && mods_released {
                let has_real_mod = cand.win || cand.ctrl || cand.alt;
                let is_fkey = cand
                    .key
                    .strip_prefix('F')
                    .is_some_and(|n| n.parse::<u32>().is_ok());
                // 单键 Space 用于速览的空格激活（由全局钩子仅在资源管理器/桌面生效）
                if !has_real_mod && !is_fkey && cand.key != "Space" {
                    st.tried = caps_from_spec(&cand);
                    st.message = "请加上 Ctrl、Alt 或 Win".into();
                    st.message_kind = 1;
                    st.shake_start = now;
                    st.candidate = None;
                } else {
                    let taken: Vec<(String, HotkeySpec)> = ui
                        .ctx()
                        .data(|d| {
                            d.get_temp::<Vec<(String, HotkeySpec)>>(Id::unique(
                                "zephin_taken_hotkeys",
                            ))
                        })
                        .unwrap_or_default();
                    let conflict = taken
                        .iter()
                        .find(|(_, other)| *other == cand && *other != *spec)
                        .map(|(name, _)| name.clone());
                    if let Some(name) = conflict {
                        st.tried = caps_from_spec(&cand);
                        st.message = format!("已被「{name}」使用");
                        st.message_kind = 1;
                        st.shake_start = now;
                        st.candidate = None;
                    } else {
                        if cand != *spec {
                            *spec = cand;
                            changed = true;
                        }
                        st.recording = false;
                        st.candidate = None;
                        st.tried.clear();
                        st.message = "已保存".into();
                        st.message_kind = 2;
                        st.saved_start = now;
                    }
                }
            }
        }
        if now - st.shake_start >= 0.0 && now - st.shake_start < 0.32 {
            ui.ctx().request_repaint();
        }
        if now - st.saved_start >= 0.0 && now - st.saved_start < 0.9 {
            ui.ctx().request_repaint();
        }
    }

    let st_recording_for_flag = st.recording;
    ui.memory_mut(|m| m.data.insert_temp(state_id, st));
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            Id::unique("zephin_recording_hotkeys"),
            st_recording_for_flag,
        )
    });
    (changed, extra_requested)
}

// ───────────────────────────── Tilt Slider（DawnUI · 倾斜滑块）

#[derive(Clone, Copy, Default)]
struct TiltSliderState {
    x: f32,
    vel: f32,
    init: bool,
    /// 滚轮/触控板小数步进累计（累计满整格后按 ±1 调节）。
    wheel: f32,
}

/// 滚轮每格固定调节量。
const TILT_SLIDER_WHEEL_STEP: f32 = 1.0;

fn rounded_rect_poly(rect: Rect, radius: f32, segments: usize) -> Vec<Pos2> {
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let n = segments.max(1);
    let mut pts = Vec::with_capacity((n + 1) * 4);
    let corners = [
        (
            Pos2::new(rect.min.x + r, rect.min.y + r),
            std::f32::consts::PI,
        ),
        (
            Pos2::new(rect.max.x - r, rect.min.y + r),
            std::f32::consts::PI * 1.5,
        ),
        (
            Pos2::new(rect.max.x - r, rect.max.y - r),
            0.0,
        ),
        (
            Pos2::new(rect.min.x + r, rect.max.y - r),
            std::f32::consts::FRAC_PI_2,
        ),
    ];
    for (center, start) in corners {
        for i in 0..=n {
            let a = start + std::f32::consts::FRAC_PI_2 * i as f32 / n as f32;
            pts.push(Pos2::new(
                center.x + a.cos() * r,
                center.y + a.sin() * r,
            ));
        }
    }
    pts
}

fn format_slider_value(v: f32, step: f32, suffix: &str) -> String {
    if step >= 1.0 {
        format!("{v:.0}{suffix}")
    } else if step >= 0.1 {
        format!("{v:.1}{suffix}")
    } else {
        format!("{v:.2}{suffix}")
    }
}

/// DawnUI 倾斜滑块：数值气泡随滑块速度倾斜，再以弹簧回正。
/// 返回 true 表示用户修改了数值。支持拖动/点击轨道与方向键微调。
pub fn tilt_slider(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: f32,
    width: f32,
    suffix: &str,
) -> bool {
    let dark = ui.visuals().dark_mode;
    let pal = palette(dark);
    let id = Id::unique(("zephin_tilt_slider", id_salt));
    let (min, max) = (*range.start(), *range.end());
    let span = (max - min).max(1e-6);
    let step = step.max(1e-6);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, 48.0), Sense::click_and_drag());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);

    let track_left = rect.left() + 10.0;
    let track_right = rect.right() - 10.0;
    let track_w = (track_right - track_left).max(1.0);
    let mut changed = false;

    let snap = |raw: f32| -> f32 {
        let snapped = min + ((raw - min) / step).round() * step;
        snapped.clamp(min, max)
    };

    let mut st = ui
        .memory(|m| m.data.get_temp::<TiltSliderState>(id))
        .unwrap_or_default();

    // 滚轮精细调节：鼠标悬停在滑块上时每格固定 ±1（不受拖动步长/轨道宽度限制），
    // 同时吞掉滚轮，避免外层 ScrollArea 跟着滚动页面。
    if response.hovered() && ui.is_enabled() {
        let wheel_delta = ui.input_mut(|i| {
            let mut delta = 0.0_f32;
            for event in &i.events {
                if let egui::Event::MouseWheel {
                    unit,
                    delta: d,
                    modifiers,
                    ..
                } = event
                {
                    if modifiers.ctrl || modifiers.command {
                        continue;
                    }
                    delta += match unit {
                        egui::MouseWheelUnit::Line | egui::MouseWheelUnit::Page => d.y,
                        // 触控板/高精度滚轮按约每行 40 点折算为滚轮格数
                        egui::MouseWheelUnit::Point => d.y / 40.0,
                    };
                }
            }
            if delta != 0.0 || i.smooth_scroll_delta != egui::Vec2::ZERO {
                i.smooth_scroll_delta = egui::Vec2::ZERO;
            }
            delta
        });
        if wheel_delta != 0.0 {
            st.wheel += wheel_delta;
            let whole = st.wheel.trunc();
            if whole != 0.0 {
                st.wheel -= whole;
                let next = (*value + whole * TILT_SLIDER_WHEEL_STEP).clamp(min, max);
                if (next - *value).abs() > 1e-4 {
                    *value = next;
                    changed = true;
                }
            }
        }
    }

    if response.clicked() || response.dragged() {
        if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
            let t = ((pos.x - track_left) / track_w).clamp(0.0, 1.0);
            let next = snap(min + t * span);
            if (next - *value).abs() > 1e-4 {
                *value = next;
                changed = true;
            }
        }
    }
    if response.clicked() {
        response.request_focus();
    }
    if response.has_focus() {
        let (left, right) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::ArrowUp),
            )
        });
        if left || right {
            let delta = if right { step } else { -step };
            let next = snap(*value + delta);
            if (next - *value).abs() > 1e-4 {
                *value = next;
                changed = true;
            }
        }
    }

    let target = ((*value - min) / span).clamp(0.0, 1.0);
    if !st.init {
        st.x = target;
        st.init = true;
    }
    let dt = ui.input(|i| i.stable_dt).clamp(0.0, 0.05);
    let (k, c) = if response.dragged() {
        (420.0, 42.0)
    } else {
        (260.0, 28.0)
    };
    let steps = ((dt / 0.008).ceil() as usize).max(1);
    let h = dt / steps as f32;
    for _ in 0..steps {
        let acc = -k * (st.x - target) - c * st.vel;
        st.vel += acc * h;
        st.x += st.vel * h;
    }
    if (st.x - target).abs() < 0.0005 && st.vel.abs() < 0.005 {
        st.x = target;
        st.vel = 0.0;
    } else {
        ui.ctx().request_repaint();
    }
    ui.memory_mut(|m| m.data.insert_temp(id, st));

    // ── 绘制
    let p = ui.painter();
    let track_y = rect.top() + 34.0;
    let x = track_left + st.x.clamp(0.0, 1.0) * track_w;
    let track_bg = if dark {
        Color32::from_rgb(58, 58, 68)
    } else {
        Color32::from_rgb(198, 218, 240)
    };
    let track_rect = Rect::from_min_max(
        Pos2::new(track_left, track_y - 3.0),
        Pos2::new(track_right, track_y + 3.0),
    );
    p.rect_filled(track_rect, CornerRadius::same(3), track_bg);
    if x > track_left + 0.5 {
        let fill_rect = Rect::from_min_max(
            Pos2::new(track_left, track_y - 3.0),
            Pos2::new(x, track_y + 3.0),
        );
        p.rect_filled(fill_rect, CornerRadius::same(3), pal.accent);
    }

    // 滑块头：白色圆 + 柔和阴影（不加描边）
    let thumb_center = Pos2::new(x, track_y);
    let thumb_rect = Rect::from_center_size(thumb_center, egui::vec2(20.0, 20.0));
    p.add(crate::theme::shadow_knob().as_shape(thumb_rect, CornerRadius::same(10)));
    p.circle_filled(thumb_center, 10.0, Color32::from_rgb(255, 255, 255));

    // 数值气泡（随速度倾斜，弹簧回正）；不再按步长二次吸附，滚轮 ±1 可落在非步长整数倍上
    let shown = (min + st.x.clamp(0.0, 1.0) * span).clamp(min, max);
    let text = format_slider_value(shown, step, suffix);
    // 气泡配色随主题反转：深色主题灰底白字，浅色主题浅灰底深字
    let (bubble_bg, bubble_text) = if dark {
        (
            Color32::from_rgb(58, 58, 68),
            Color32::from_rgb(248, 248, 252),
        )
    } else {
        (
            Color32::from_rgb(205, 226, 248),
            Color32::from_rgb(12, 66, 112),
        )
    };
    let font = FontId::new(11.0, FontFamily::Proportional);
    let galley = p.layout_no_wrap(text, font, bubble_text);
    let bubble_w = (galley.size().x + 12.0).max(32.0);
    let bubble_h = 18.0;
    let bubble_cx = x.clamp(
        rect.left() + 10.0 + bubble_w / 2.0,
        rect.right() - 10.0 - bubble_w / 2.0,
    );
    let bubble_center = Pos2::new(bubble_cx, rect.top() + 11.0);
    let bubble_rect = Rect::from_center_size(bubble_center, egui::vec2(bubble_w, bubble_h));
    let angle_deg = (-st.vel * 36.0).clamp(-28.0, 28.0);
    let angle = angle_deg.to_radians();
    let pivot = Pos2::new(bubble_cx, bubble_rect.max.y + 7.0);
    let bubble_pts: Vec<Pos2> = rounded_rect_poly(bubble_rect, 8.0, 3)
        .into_iter()
        .map(|pt| rotate_point(pt, pivot, angle))
        .collect();
    let tri = [
        Pos2::new(bubble_cx - 4.0, bubble_rect.max.y - 1.0),
        Pos2::new(bubble_cx + 4.0, bubble_rect.max.y - 1.0),
        Pos2::new(bubble_cx, bubble_rect.max.y + 3.0),
    ]
    .map(|pt| rotate_point(pt, pivot, angle));
    p.add(egui::Shape::convex_polygon(
        tri.to_vec(),
        bubble_bg,
        Stroke::NONE,
    ));
    p.add(egui::Shape::convex_polygon(bubble_pts, bubble_bg, Stroke::NONE));
    let text_center = rotate_point(bubble_center, pivot, angle);
    p.add(
        egui::epaint::TextShape::new(text_center - galley.size() / 2.0, galley, bubble_text)
            .with_angle_and_anchor(angle, egui::Align2::CENTER_CENTER),
    );

    changed
}

/// 模块启用卡片：标题 + 说明 + 右侧 Ink Switch（开关中线与标题文本中线对齐）。
pub fn enabled_card(ui: &mut egui::Ui, enabled: &mut bool, title: &str, hint: &str) -> bool {
    const SW_H: f32 = 30.0;
    let dark = ui.visuals().dark_mode;
    let pal = palette(dark);
    let mut changed = false;
    card(ui, |ui| {
        let avail = ui.available_width();
        let text_w = (avail - 160.0).max(120.0);
        let title_galley = ui.painter().layout(
            title.to_string(),
            FontId::new(15.0, FontFamily::Proportional),
            pal.text,
            text_w,
        );
        let hint_galley = ui.painter().layout(
            hint.to_string(),
            FontId::new(12.0, FontFamily::Proportional),
            pal.muted,
            text_w,
        );
        let title_h = title_galley.size().y;
        let hint_gap = 2.0;
        let hint_h = hint_galley.size().y + hint_gap;
        let pad_top = ((SW_H - title_h) * 0.5).max(0.0);
        let total_h = SW_H.max(pad_top + title_h + hint_h);
        let (row_rect, _) = ui.allocate_exact_size(egui::vec2(avail, total_h), Sense::hover());
        let painter = ui.painter();
        painter.galley(
            Pos2::new(row_rect.left(), row_rect.top() + pad_top),
            title_galley,
            pal.text,
        );
        painter.galley(
            Pos2::new(
                row_rect.left(),
                row_rect.top() + pad_top + title_h + hint_gap,
            ),
            hint_galley,
            pal.muted,
        );
        let right_w = 150.0_f32.min(avail * 0.5);
        let control_rect = Rect::from_min_size(
            Pos2::new(row_rect.right() - right_w, row_rect.top()),
            egui::vec2(right_w, SW_H),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(control_rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        if ink_switch(&mut child, ("enabled_card", title), enabled, SW_H).clicked() {
            changed = true;
        }
        child.add_space(4.0);
        child.label(
            RichText::new(if *enabled { "已启用" } else { "已停用" })
                .small()
                .color(pal.muted),
        );
    });
    changed
}

// ───────────────────────────── Goo 复选框（圆形 + 水花扩散 + 勾选描画）

#[derive(Clone, Copy)]
struct GooCheckAnim {
    init: bool,
    checked: bool,
    check_time: f64,
    splash_start: f64,
}

impl Default for GooCheckAnim {
    fn default() -> Self {
        Self {
            init: false,
            checked: false,
            check_time: -1.0,
            splash_start: -1.0,
        }
    }
}

fn goo_alpha(color: Color32, alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (255.0 * alpha.clamp(0.0, 1.0)) as u8,
    )
}

fn goo_checkbox_draw(
    ui: &mut egui::Ui,
    id: Id,
    rect: Rect,
    checked: &mut bool,
    enabled: bool,
    clicked: bool,
) -> bool {
    let dark = ui.visuals().dark_mode;
    let pal = palette(dark);
    let now = ui.input(|i| i.time);
    let mut anim = ui
        .ctx()
        .data(|d| d.get_temp::<GooCheckAnim>(id))
        .unwrap_or_default();
    if !anim.init {
        anim.init = true;
        anim.checked = *checked;
        if *checked {
            anim.check_time = now - 10.0;
            anim.splash_start = now - 10.0;
        }
    }
    let mut changed = false;
    if clicked {
        *checked = !*checked;
        changed = true;
    }
    if *checked != anim.checked {
        anim.checked = *checked;
        if *checked {
            anim.check_time = now;
            anim.splash_start = now;
        }
    }
    ui.ctx().data_mut(|d| d.insert_temp(id, anim));

    let accent = pal.accent;
    let on_accent = pal.on_accent;
    let border_col = if dark {
        Color32::from_rgb(118, 120, 138)
    } else {
        Color32::from_rgb(158, 162, 178)
    };
    let dim = if enabled { 1.0 } else { 0.42 };
    let center = rect.center();
    let check_age = now - anim.check_time;
    let splash_age = now - anim.splash_start;
    let fill_t = if *checked {
        ((check_age / 0.24) as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let check_t = if *checked {
        (((check_age - 0.2) / 0.3) as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let splash_active = splash_age >= 0.0 && splash_age < 0.6;
    if (*checked && check_t < 1.0) || splash_active {
        ui.ctx().request_repaint();
    }

    let p = ui.painter();
    // 选中水花：6 颗圆点从圆边向外扩散并淡出（对应参考的 splash-12 动画）
    if splash_active {
        let raw = (splash_age / 0.6) as f32;
        if raw > 0.05 {
            let (dist, radius, drop_alpha) = if raw <= 0.4 {
                let k = ((raw - 0.05) / 0.35).clamp(0.0, 1.0);
                (lerp(6.0, 18.0, k), lerp(0.6, 4.0, k), k)
            } else {
                let k = ((raw - 0.4) / 0.6).clamp(0.0, 1.0);
                (lerp(18.0, 36.0, k), lerp(4.0, 2.0, k), 1.0 - k)
            };
            let dirs = [
                (0.0_f32, -1.0_f32),
                (16.0 / 18.0, -8.0 / 18.0),
                (16.0 / 18.0, 8.0 / 18.0),
                (0.0, 1.0),
                (-16.0 / 18.0, 8.0 / 18.0),
                (-16.0 / 18.0, -8.0 / 18.0),
            ];
            let color = goo_alpha(accent, drop_alpha * dim);
            for (dx, dy) in dirs {
                p.circle_filled(
                    Pos2::new(center.x + dx * dist, center.y + dy * dist),
                    radius,
                    color,
                );
            }
        }
    }

    // 圆形主体：内侧填充 + 2px 描边（描边颜色随选中从边框色过渡到主题色）
    if fill_t > 0.0 {
        p.circle_filled(center, 10.2, goo_alpha(accent, fill_t * dim));
    }
    let ring_col = lerp_color(border_col, accent, fill_t);
    p.circle_stroke(center, 11.0, Stroke::new(2.0, goo_alpha(ring_col, dim)));

    // 勾选路径：M2 8.36 L6.23 12 L13 2（映射到 24×24 圆内）
    if *checked && check_t > 0.0 {
        let p1 = Pos2::new(center.x - 6.0, center.y + 1.36);
        let p2 = Pos2::new(center.x - 1.77, center.y + 5.0);
        let p3 = Pos2::new(center.x + 5.0, center.y - 5.0);
        let seg1 = (p2 - p1).length().max(1e-3);
        let seg2 = (p3 - p2).length().max(1e-3);
        let target = (seg1 + seg2) * check_t;
        let mut pts = vec![p1];
        if target <= seg1 {
            pts.push(p1 + (p2 - p1) * (target / seg1));
        } else {
            pts.push(p2);
            pts.push(p2 + (p3 - p2) * ((target - seg1) / seg2));
        }
        let col = goo_alpha(on_accent, dim);
        for i in 0..pts.len().saturating_sub(1) {
            p.line_segment([pts[i], pts[i + 1]], Stroke::new(2.6, col));
        }
        for pt in &pts {
            p.circle_filled(*pt, 1.3, col);
        }
    }
    changed
}

/// 全应用统一复选框：24×24 圆形描边，选中时主题色填充 + 六颗水花扩散 + 勾选描画。
/// 颜色适配当前主题：浅色用主题蓝，深色用深色主题下的亮蓝强调色。
pub fn goo_checkbox(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    checked: &mut bool,
) -> egui::Response {
    goo_checkbox_enabled(ui, id_salt, checked, true)
}

/// 带禁用态的 Goo 复选框（用于不可勾选的行，如冲突项）。
pub fn goo_checkbox_enabled(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    checked: &mut bool,
    enabled: bool,
) -> egui::Response {
    let id = Id::unique(("zephin_goo_checkbox", id_salt));
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), sense);
    if enabled {
        response = response.on_hover_cursor(CursorIcon::PointingHand);
    }
    let clicked = enabled && response.clicked();
    if goo_checkbox_draw(ui, id, rect, checked, enabled, clicked) {
        response.mark_changed();
    }
    response
}

/// 带文字标签的 Goo 复选框：复选框 + 文字作为一个整体控件，可正常换行布局，点击文字同样切换。
pub fn goo_checkbox_label(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    checked: &mut bool,
    label: &str,
) -> egui::Response {
    let pal = palette(ui.visuals().dark_mode);
    let id = Id::unique(("zephin_goo_checkbox", id_salt));
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        FontId::new(14.0, FontFamily::Proportional),
        pal.text,
    );
    let text_size = galley.size();
    let gap = 7.0;
    let height = 24.0_f32.max(text_size.y);
    let width = 24.0 + gap + text_size.x;
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());
    response = response.on_hover_cursor(CursorIcon::PointingHand);
    let clicked = response.clicked();
    let check_rect = Rect::from_min_size(
        Pos2::new(rect.left(), rect.center().y - 12.0),
        egui::vec2(24.0, 24.0),
    );
    if goo_checkbox_draw(ui, id, check_rect, checked, true, clicked) {
        response.mark_changed();
    }
    ui.painter().galley(
        Pos2::new(
            rect.left() + 24.0 + gap,
            rect.center().y - text_size.y / 2.0,
        ),
        galley,
        pal.text,
    );
    response
}

#[cfg(test)]
mod tilt_slider_tests {
    use super::*;

    fn frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        value: &mut f32,
    ) -> (bool, egui::Vec2) {
        let mut changed = false;
        let mut scroll = egui::Vec2::ZERO;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(400.0, 200.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.add_space(10.0);
                changed =
                    tilt_slider(ui, "slider_wheel_test", value, 0.0..=100.0, 5.0, 200.0, "");
                scroll = ui.input(|i| i.smooth_scroll_delta);
            });
        });
        out.textures_delta.clear();
        (changed, scroll)
    }

    fn wheel(dy: f32) -> egui::Event {
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn tilt_slider_wheel_adjusts_by_one_and_consumes_scroll() {
        let ctx = egui::Context::default();
        let mut value = 10.0_f32;
        // 指针移动到滑块上（悬停判定需要先完成一次布局）
        let _ = frame(
            &ctx,
            vec![egui::Event::PointerMoved(Pos2::new(50.0, 30.0))],
            &mut value,
        );

        // 步长为 5 的滑块，滚轮仍固定 ±1
        let (changed, scroll) = frame(&ctx, vec![wheel(1.0)], &mut value);
        assert!(changed);
        assert!((value - 11.0).abs() < 1e-4, "value={value}");
        assert_eq!(scroll, egui::Vec2::ZERO, "滑块应吞掉滚轮，页面不滚动");

        let (changed, _) = frame(&ctx, vec![wheel(1.0), wheel(1.0)], &mut value);
        assert!(changed);
        assert!((value - 13.0).abs() < 1e-4, "连续两格应 +2，value={value}");

        let (changed, _) = frame(&ctx, vec![wheel(-1.0)], &mut value);
        assert!(changed);
        assert!((value - 12.0).abs() < 1e-4, "value={value}");
    }
}
