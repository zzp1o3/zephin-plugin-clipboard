//! 设置页导航结构、模块元信息与侧边栏绘制。

use std::collections::HashMap;

use egui::{Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Pos2, Rect, Sense};

use crate::theme::{module_short, palette};
use crate::widgets::CompactBellToggle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Dashboard,
    General,
    AlwaysOnTop,
    ColorPicker,
    MeasureTool,
    LightSwitch,
    Hosts,
    EnvironmentVariables,
    ImageResizer,
    PowerRename,
    Peek,
    CmdNotFound,
    PluginMarket,
    Plugin(usize),
}

pub struct ModuleMeta {
    pub id: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
}

/// 10 个保留模块的展示元信息（顺序与仪表板一致）。
pub const MODULES: &[ModuleMeta] = &[
    ModuleMeta {
        id: "always_on_top",
        title: "Always On Top",
        desc: "让前台窗口保持置顶，并可调整透明度。",
    },
    ModuleMeta {
        id: "color_picker",
        title: "颜色选择器",
        desc: "全屏取色并复制颜色值。",
    },
    ModuleMeta {
        id: "environment_variables",
        title: "环境变量",
        desc: "编辑用户与系统环境变量。",
    },
    ModuleMeta {
        id: "hosts",
        title: "Hosts 文件编辑器",
        desc: "编辑系统 hosts 文件。",
    },
    ModuleMeta {
        id: "image_resizer",
        title: "图像大小调整器",
        desc: "右键菜单批量调整图片尺寸。",
    },
    ModuleMeta {
        id: "light_switch",
        title: "Light Switch",
        desc: "按快捷键或时间切换深浅色主题。",
    },
    ModuleMeta {
        id: "measure_tool",
        title: "屏幕标尺",
        desc: "在屏幕上拖拽测量像素尺寸。",
    },
    ModuleMeta {
        id: "peek",
        title: "速览",
        desc: "选中文件后快速预览。",
    },
    ModuleMeta {
        id: "power_rename",
        title: "PowerRename",
        desc: "右键菜单批量重命名。",
    },
    ModuleMeta {
        id: "cmd_not_found",
        title: "未找到命令",
        desc: "PowerShell 命令未找到时给出提示。",
    },
];

pub fn meta_by_id(id: &str) -> Option<&'static ModuleMeta> {
    MODULES.iter().find(|m| m.id == id)
}

impl Page {
    pub const ALL: [Page; 12] = [
        Page::Dashboard,
        Page::General,
        Page::AlwaysOnTop,
        Page::ColorPicker,
        Page::MeasureTool,
        Page::LightSwitch,
        Page::Hosts,
        Page::EnvironmentVariables,
        Page::ImageResizer,
        Page::PowerRename,
        Page::Peek,
        Page::CmdNotFound,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Page::Dashboard => "仪表板",
            Page::General => "常规",
            Page::AlwaysOnTop => "Always On Top",
            Page::ColorPicker => "颜色选择器",
            Page::MeasureTool => "屏幕标尺",
            Page::LightSwitch => "Light Switch",
            Page::Hosts => "Hosts 文件编辑器",
            Page::EnvironmentVariables => "环境变量",
            Page::ImageResizer => "图像大小调整器",
            Page::PowerRename => "PowerRename",
            Page::Peek => "速览",
            Page::CmdNotFound => "未找到命令",
            Page::PluginMarket => "插件市场",
            Page::Plugin(_) => "插件",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Page::Dashboard => "启用或停用保留模块，或进入对应设置页。",
            Page::General => "主题、开机自启、托盘与快速访问等全局设置。",
            Page::AlwaysOnTop => "让当前前台窗口保持置顶，并可调整透明度。",
            Page::ColorPicker => "全屏取色并复制颜色值。",
            Page::MeasureTool => "在屏幕上拖拽矩形测量像素尺寸。",
            Page::LightSwitch => "按快捷键或固定时间切换系统浅色/深色主题。",
            Page::Hosts => "编辑系统 hosts 文件（保存时请求管理员权限）。",
            Page::EnvironmentVariables => "编辑用户与系统环境变量。",
            Page::ImageResizer => "资源管理器右键菜单中的批量图片缩放。",
            Page::PowerRename => "资源管理器右键菜单中的批量重命名（支持正则）。",
            Page::Peek => "选中文件后按快捷键快速预览。",
            Page::CmdNotFound => "PowerShell 命令未找到时提示 winget 搜索。",
            Page::PluginMarket => "浏览、安装、更新、启停与卸载插件；管理共享组件；支持 URL 与社区索引。",
            Page::Plugin(_) => "插件提供的设置页。",
        }
    }

    /// 模块标识（与配置字段、快速访问一致）；非模块页返回 None。
    pub fn module_id(self) -> Option<&'static str> {
        Some(match self {
            Page::Dashboard | Page::General | Page::PluginMarket | Page::Plugin(_) => return None,
            Page::AlwaysOnTop => "always_on_top",
            Page::ColorPicker => "color_picker",
            Page::MeasureTool => "measure_tool",
            Page::LightSwitch => "light_switch",
            Page::Hosts => "hosts",
            Page::EnvironmentVariables => "environment_variables",
            Page::ImageResizer => "image_resizer",
            Page::PowerRename => "power_rename",
            Page::Peek => "peek",
            Page::CmdNotFound => "cmd_not_found",
        })
    }

    pub fn module_meta(self) -> Option<&'static ModuleMeta> {
        self.module_id().and_then(meta_by_id)
    }
}

/// 侧边栏分组：[(分组标题, 页面列表)]。
pub const NAV_GROUPS: &[(&str, &[Page])] = &[
    ("", &[Page::Dashboard, Page::General]),
    (
        "系统工具",
        &[Page::ColorPicker, Page::LightSwitch, Page::MeasureTool],
    ),
    ("窗口和布局", &[Page::AlwaysOnTop]),
    ("文件管理", &[Page::ImageResizer, Page::Peek, Page::PowerRename]),
    (
        "高级",
        &[Page::CmdNotFound, Page::EnvironmentVariables, Page::Hosts],
    ),
];

/// 在指定矩形内绘制模块图标（复用 PowerToys 图标；缺失时回退为彩色短字徽章）。
pub fn paint_module_icon(ui: &egui::Ui, rect: Rect, module_id: &str, alpha: f32) {
    paint_module_icon_in(ui.ctx(), ui.painter(), rect, module_id, alpha);
}

fn paint_module_icon_in(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: Rect,
    module_id: &str,
    alpha: f32,
) {
    if let Some(tex) = crate::icons::module_icon(ctx, module_id) {
        let tint = Color32::from_white_alpha((255.0 * alpha.clamp(0.0, 1.0)) as u8);
        painter.image(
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
        painter.rect_filled(
            bg,
            CornerRadius::same((rect.width() * 0.24) as u8),
            crate::theme::module_color(module_id),
        );
        painter.text(
            bg.center(),
            Align2::CENTER_CENTER,
            module_short(module_id),
            FontId::new(rect.height() * 0.42, FontFamily::Proportional),
            Color32::WHITE,
        );
    }
}

/// 绘制一个模块图标并返回占用空间。
pub fn module_badge(ui: &mut egui::Ui, module_id: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), Sense::hover());
    paint_module_icon(ui, rect, module_id, 1.0);
}

/// 侧边栏宽度：展开 / 收成一列图标。
pub const SIDEBAR_EXPANDED_W: f32 = 230.0;
pub const SIDEBAR_COLLAPSED_W: f32 = 68.0;

/// 侧边栏交互状态（存在 egui 临时数据里，跨帧保留）。
#[derive(Clone, Default)]
pub struct SidebarState {
    pub collapsed: bool,
    /// 被收起的分组标题（默认全部展开）。
    pub closed_groups: Vec<String>,
    /// 窗口过窄触发的自动收纳状态（用于放大后自动展开）
    pub auto_compact_active: bool,
}

impl SidebarState {
    pub fn group_open(&self, title: &str) -> bool {
        !self.closed_groups.iter().any(|t| t == title)
    }

    pub fn toggle_group(&mut self, title: &str) {
        if let Some(pos) = self.closed_groups.iter().position(|t| t == title) {
            self.closed_groups.remove(pos);
        } else {
            self.closed_groups.push(title.to_string());
        }
    }
}

pub fn load_sidebar_state(ctx: &egui::Context) -> SidebarState {
    ctx.data(|d| {
        d.get_temp::<SidebarState>(egui::Id::unique("zephin_sidebar_state"))
            .unwrap_or_default()
    })
}

pub fn store_sidebar_state(ctx: &egui::Context, state: &SidebarState) {
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::unique("zephin_sidebar_state"), state.clone());
    });
}

/// 侧边栏展开进度（0 = 图标轨道，1 = 完整侧边栏），带轻微回弹。
pub fn sidebar_open_t(ctx: &egui::Context, collapsed: bool) -> f32 {
    ctx.animate_bool_with_time_and_easing(
        egui::Id::unique("zephin_sidebar_open_anim"),
        !collapsed,
        0.38,
        crate::widgets::spring_out,
    )
}

fn with_alpha(color: Color32, alpha: f32) -> Color32 {
    let a = (color.a() as f32 * alpha.clamp(0.0, 1.0)) as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

/// 页面图标：模块页复用 PowerToys 图标；仪表板/常规用简单几何图标。
pub fn paint_page_icon(
    ui: &egui::Ui,
    rect: Rect,
    page: Page,
    color: Color32,
    alpha: f32,
) {
    paint_page_icon_in(ui.ctx(), ui.painter(), rect, page, color, alpha);
}

fn paint_page_icon_in(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: Rect,
    page: Page,
    color: Color32,
    alpha: f32,
) {
    if let Some(meta) = page.module_meta() {
        paint_module_icon_in(ctx, painter, rect, meta.id, alpha);
        return;
    }
    let c = with_alpha(color, alpha);
    let p = painter;
    match page {
        Page::Dashboard => {
            let gap = rect.width() * 0.12;
            let cell = (rect.width() - gap) / 2.0;
            let radius = CornerRadius::same((cell * 0.28) as u8);
            for (dx, dy) in [
                (0.0, 0.0),
                (cell + gap, 0.0),
                (0.0, cell + gap),
                (cell + gap, cell + gap),
            ] {
                p.rect_filled(
                    Rect::from_min_size(
                        rect.min + egui::vec2(dx, dy),
                        egui::vec2(cell, cell),
                    ),
                    radius,
                    c,
                );
            }
        }
        Page::General => {
            let w = rect.width();
            let stroke = egui::Stroke::new((w * 0.085).max(1.6), c);
            for (i, knob_t) in [0.68_f32, 0.34, 0.55].into_iter().enumerate() {
                let y = rect.top() + w * (0.22 + 0.28 * i as f32);
                let x0 = rect.left() + w * 0.12;
                let x1 = rect.right() - w * 0.12;
                p.line_segment([Pos2::new(x0, y), Pos2::new(x1, y)], stroke);
                let kx = x0 + (x1 - x0) * knob_t;
                p.circle_filled(Pos2::new(kx, y), w * 0.115, c);
            }
        }
        Page::PluginMarket => {
            // 使用内嵌的插件市场图标（用户提供素材，编译期打包）
            let tex = crate::icons::plugin_market_icon(ctx);
            let tint = Color32::from_white_alpha((255.0 * alpha.clamp(0.0, 1.0)) as u8);
            p.image(
                tex.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                tint,
            );
        }
        Page::Plugin(_) => {
            let w = rect.width();
            let stroke = egui::Stroke::new((w * 0.09).max(1.5), c);
            p.circle_stroke(rect.center(), w * 0.32, stroke);
            p.circle_filled(rect.center(), w * 0.12, c);
        }
        _ => {}
    }
}

/// 侧边栏顶部：品牌图标 + 标题 + 软件更新通知铃铛 + 收起/展开按钮（按钮图标镜像侧边栏状态）。
/// 返回 `(是否点击了收起/展开按钮, 是否点击了软件更新通知铃铛)`。
pub fn draw_sidebar_header(
    ui: &mut egui::Ui,
    state: &mut SidebarState,
    open_t: f32,
    version: &str,
    update_badge: u32,
) -> (bool, bool) {
    let pal = palette(ui.visuals().dark_mode);
    let expand = open_t.clamp(0.0, 1.0);
    let rail = 1.0 - expand;
    let text_alpha = ((expand - 0.35) / 0.65).clamp(0.0, 1.0);
    let avail = ui.available_width();
    // 收起时在图标/铃铛/展开按钮之间纵向排布，展开时回到标题行。
    let header_h = 40.0 + 72.0 * rail;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(avail, header_h), Sense::hover());

    let icon = crate::icons::app_icon(ui.ctx());
    let icon_rect = Rect::from_min_size(
        Pos2::new(rect.left() + 3.0 * rail, rect.top() + 2.0 * rail),
        egui::vec2(34.0, 34.0),
    );
    ui.painter().image(
        icon.id(),
        icon_rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );

    if text_alpha > 0.01 {
        let tx = rect.left() + 42.0;
        ui.painter().text(
            Pos2::new(tx, rect.top() + 13.0),
            Align2::LEFT_CENTER,
            "Zephin tool",
            FontId::new(16.0, FontFamily::Proportional),
            with_alpha(pal.text, text_alpha),
        );
        ui.painter().text(
            Pos2::new(tx, rect.top() + 30.0),
            Align2::LEFT_CENTER,
            format!("v{version}"),
            FontId::new(11.0, FontFamily::Proportional),
            with_alpha(pal.muted, text_alpha),
        );
    }

    // 软件更新通知铃铛：展开时在标题右侧、收起时在图标下方。
    let bell_center = Pos2::new(
        rect.center().x + ((rect.right() - 54.0) - rect.center().x) * expand,
        rect.top() + 20.0 + 34.0 * rail,
    );
    let bell_rect = Rect::from_center_size(bell_center, egui::vec2(30.0, 28.0));
    let bell_resp = ui.put(
        bell_rect,
        CompactBellToggle::new("sidebar_update_bell", update_badge),
    );

    let btn_center = Pos2::new(
        rect.right() - 15.0 + (rect.center().x - (rect.right() - 15.0)) * rail,
        rect.top() + 20.0 + 72.0 * rail,
    );
    let btn_rect = Rect::from_center_size(btn_center, egui::vec2(30.0, 28.0));
    let resp = ui
        .interact(
            btn_rect,
            ui.scope_id().with("zephin_sidebar_toggle"),
            Sense::click(),
        )
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(if state.collapsed {
            "展开侧边栏"
        } else {
            "收起侧边栏"
        });
    if resp.hovered() {
        ui.painter()
            .rect_filled(btn_rect, CornerRadius::same(8), pal.card_hover);
    }
    // 面板图标：左侧填充条宽度同步侧边栏的展开/收起
    let glyph = Rect::from_center_size(btn_center, egui::vec2(17.0, 14.0));
    ui.painter().rect_stroke(
        glyph,
        CornerRadius::same(3),
        egui::Stroke::new(1.5, pal.muted),
        egui::StrokeKind::Inside,
    );
    let bar_w = 5.0 * expand + 2.0 * rail;
    let bar = Rect::from_min_size(
        glyph.min + egui::vec2(2.0, 2.0),
        egui::vec2(bar_w.max(1.5), glyph.height() - 4.0),
    );
    ui.painter()
        .rect_filled(bar, CornerRadius::same(1), pal.muted);

    let toggle_clicked = if resp.clicked() {
        state.collapsed = !state.collapsed;
        true
    } else {
        false
    };
    (toggle_clicked, bell_resp.clicked())
}

fn nav_lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
    Color32::from_rgba_unmultiplied(
        lerp(a.r(), b.r()),
        lerp(a.g(), b.g()),
        lerp(a.b(), b.b()),
        lerp(a.a(), b.a()),
    )
}

fn nav_alpha(color: Color32, alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (255.0 * alpha.clamp(0.0, 1.0)) as u8,
    )
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// 悬停时在标签内滑过的柔和渐变光带（按圆角轮廓铺满整个标签，不改变标签大小）。
fn draw_nav_hover_gradient(
    painter: &egui::Painter,
    rect: Rect,
    accent: Color32,
    dark: bool,
    t: f32,
) {
    let left = rect.left();
    let right = rect.right();
    let top = rect.top();
    let bottom = rect.bottom();
    let width = rect.width();
    let height = rect.height();
    if width <= 2.0 || height <= 2.0 {
        return;
    }
    let r = 8.0_f32.min(width * 0.5).min(height * 0.5);
    // 按圆角轮廓采样列坐标：左右各 8 段圆弧 + 中间若干列，使网格完整覆盖圆角标签
    let mut xs: Vec<f32> = Vec::with_capacity(24);
    let mut push_x = |x: f32| {
        let x = x.clamp(left, right);
        if xs.last().map(|last| x - *last > 0.03).unwrap_or(true) {
            xs.push(x);
        }
    };
    let arc_steps = 8usize;
    for i in 0..=arc_steps {
        let a = std::f32::consts::PI
            + std::f32::consts::FRAC_PI_2 * (i as f32 / arc_steps as f32);
        push_x(left + r + r * a.cos());
    }
    let mid_steps = 5usize;
    for i in 1..mid_steps {
        push_x(left + r + (width - 2.0 * r) * (i as f32 / mid_steps as f32));
    }
    for i in 0..=arc_steps {
        let a = -std::f32::consts::FRAC_PI_2
            + std::f32::consts::FRAC_PI_2 * (i as f32 / arc_steps as f32);
        push_x(right - r + r * a.cos());
    }
    if xs.last().map(|last| (right - *last).abs() > 0.01).unwrap_or(true) {
        xs.push(right);
    }
    let top_y = |x: f32| -> f32 {
        let corner_offset = |cx: f32| {
            let dx = x - cx;
            let d = r * r - dx * dx;
            if d > 0.0 { r - d.sqrt() } else { 0.0 }
        };
        if x < left + r {
            top + corner_offset(left + r)
        } else if x > right - r {
            top + corner_offset(right - r)
        } else {
            top
        }
    };
    let cyan = Color32::from_rgb(93, 231, 255);
    let blue = Color32::from_rgb(110, 125, 255);
    let left_col = nav_lerp_color(accent, blue, 0.45);
    let right_col = nav_lerp_color(accent, cyan, 0.62);
    let phase = 0.24 + 0.64 * t.clamp(0.0, 1.0);
    let color_at = |x: f32, y: f32| -> Color32 {
        let u = ((x - left) / width).clamp(0.0, 1.0);
        let v = ((y - top) / height).clamp(0.0, 1.0);
        let s = (u * 0.82 + (1.0 - v) * 0.18).clamp(0.0, 1.0);
        let col_color = nav_lerp_color(left_col, right_col, s);
        let dist = (s - phase + 0.12 * (0.5 - v)).abs() / 0.42;
        let bell = if dist < 1.0 {
            (1.0 - dist * dist).powi(2)
        } else {
            0.0
        };
        let base_alpha = if dark { 0.26 } else { 0.16 } * t;
        let peak_alpha = if dark { 0.46 } else { 0.30 } * t;
        let alpha = (base_alpha + peak_alpha * bell).clamp(0.0, 1.0);
        nav_alpha(col_color, alpha)
    };
    let mut mesh = egui::Mesh::default();
    for &x in &xs {
        let ty = top_y(x);
        let by = bottom - (ty - top);
        mesh.colored_vertex(Pos2::new(x, ty), color_at(x, ty));
        mesh.colored_vertex(Pos2::new(x, by), color_at(x, by));
    }
    for i in 0..xs.len().saturating_sub(1) {
        let t0 = (i * 2) as u32;
        let b0 = t0 + 1;
        let t1 = t0 + 2;
        let b1 = t0 + 3;
        mesh.add_triangle(t0, t1, b1);
        mesh.add_triangle(t0, b1, b0);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// 紧贴圆角标签内侧的柔光描边（与标签同尺寸、同圆角，不向外扩张）。
fn draw_nav_hover_rim(
    painter: &egui::Painter,
    rect: Rect,
    accent: Color32,
    dark: bool,
    t: f32,
) {
    if t <= 0.001 {
        return;
    }
    let a = if dark { 0.55 } else { 0.42 } * t.clamp(0.0, 1.0);
    let outer = rect.shrink(0.75);
    painter.rect_stroke(
        outer,
        CornerRadius::same(7),
        egui::Stroke::new(1.5, nav_alpha(accent, a)),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink(2.0);
    painter.rect_stroke(
        inner,
        CornerRadius::same(6),
        egui::Stroke::new(1.25, nav_alpha(accent, a * 0.35)),
        egui::StrokeKind::Inside,
    );
}

/// 侧边栏分组图标（模仿参考布局的彩色图标：显示器 / 窗口布局 / 文件夹 / 扳手 / 花括号）。
fn paint_group_icon(
    painter: &egui::Painter,
    rect: Rect,
    title: &str,
    dark: bool,
    bg: Color32,
    alpha: f32,
) {
    if alpha <= 0.01 {
        return;
    }
    let a = |c: Color32| with_alpha(c, alpha);
    match title {
        "系统工具" => {
            // 蓝色显示器
            let screen = Rect::from_min_size(
                Pos2::new(rect.left() + 1.0, rect.top() + 1.5),
                egui::vec2(rect.width() - 2.0, rect.height() * 0.70),
            );
            painter.rect_filled(screen, CornerRadius::same(3), a(Color32::from_rgb(30, 136, 229)));
            let glass = screen.shrink(2.0);
            painter.rect_filled(glass, CornerRadius::same(2), a(Color32::from_rgb(66, 165, 245)));
            let hi = Rect::from_min_size(
                glass.min,
                egui::vec2(glass.width(), glass.height() * 0.46),
            );
            painter.rect_filled(hi, CornerRadius::same(2), a(Color32::from_rgb(129, 212, 250)));
            let bezel = Rect::from_min_max(
                Pos2::new(screen.left(), screen.bottom() - 2.5),
                screen.max,
            );
            painter.rect_filled(bezel, CornerRadius::same(1), a(Color32::from_rgb(13, 71, 161)));
            let cx = rect.center().x;
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(cx, rect.bottom() - 4.0),
                    egui::vec2(3.0, 3.0),
                ),
                CornerRadius::same(1),
                a(Color32::from_rgb(69, 90, 100)),
            );
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(cx, rect.bottom() - 2.0),
                    egui::vec2(8.0, 2.0),
                ),
                CornerRadius::same(1),
                a(Color32::from_rgb(55, 71, 79)),
            );
        }
        "窗口和布局" | "窗口与布局" => {
            // 蓝色窗口：左侧栏 + 右侧上下两个面板
            let outer = rect.shrink(1.0);
            painter.rect_filled(outer, CornerRadius::same(3), a(Color32::from_rgb(25, 118, 210)));
            let left = Rect::from_min_size(
                Pos2::new(outer.left() + 2.0, outer.top() + 2.0),
                egui::vec2(outer.width() * 0.28, outer.height() - 4.0),
            );
            painter.rect_filled(left, CornerRadius::same(1), a(Color32::from_rgb(227, 242, 253)));
            let rx = left.right() + 1.5;
            let rw = outer.right() - 2.0 - rx;
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(rx, outer.top() + 2.0),
                    egui::vec2(rw, outer.height() * 0.36),
                ),
                CornerRadius::same(1),
                a(Color32::from_rgb(187, 222, 251)),
            );
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(rx, outer.top() + outer.height() * 0.36 + 3.5),
                    egui::vec2(rw, outer.height() * 0.42),
                ),
                CornerRadius::same(1),
                a(Color32::from_rgb(144, 202, 249)),
            );
        }
        "文件管理" => {
            // 黄色文件夹 + 蓝色标签线
            let tab = Rect::from_min_size(
                Pos2::new(rect.left() + 1.5, rect.top() + 3.0),
                egui::vec2(9.0, 5.5),
            );
            painter.rect_filled(tab, CornerRadius::same(2), a(Color32::from_rgb(245, 166, 35)));
            let body = Rect::from_min_size(
                Pos2::new(rect.left() + 1.0, rect.top() + 5.5),
                egui::vec2(rect.width() - 2.0, rect.height() - 7.5),
            );
            painter.rect_filled(body, CornerRadius::same(2), a(Color32::from_rgb(255, 202, 40)));
            let front = Rect::from_min_max(
                Pos2::new(body.left(), body.bottom() - 4.0),
                body.max,
            );
            painter.rect_filled(front, CornerRadius::same(2), a(Color32::from_rgb(245, 166, 35)));
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(body.left() + 2.5, body.top() + 1.3),
                    egui::vec2(6.0, 1.8),
                ),
                CornerRadius::same(1),
                a(Color32::from_rgb(25, 118, 210)),
            );
        }
        "高级" => {
            // 蓝色扳手
            let blue = a(Color32::from_rgb(33, 150, 243));
            let light = a(Color32::from_rgb(120, 190, 250));
            let p1 = Pos2::new(rect.left() + 5.5, rect.bottom() - 4.5);
            let p2 = Pos2::new(rect.right() - 6.5, rect.top() + 6.5);
            painter.line_segment([p1, p2], egui::Stroke::new(4.2, blue));
            painter.circle_filled(p1, 2.1, blue);
            let head = Pos2::new(rect.right() - 6.0, rect.top() + 6.0);
            painter.circle_filled(head, 5.2, blue);
            // 钳口缺口使用当前行底色
            painter.circle_filled(head + egui::vec2(2.3, -2.3), 2.3, a(bg));
            painter.line_segment(
                [p1 + egui::vec2(1.5, -1.0), p2 + egui::vec2(-1.0, 1.5)],
                egui::Stroke::new(1.0, light),
            );
        }
        "扩展" => {
            // 用户提供的拼图图标（按分组图标矩形等比适配，保留原色并随展开动画淡入）
            let tex = crate::icons::extension_group_icon(painter.ctx());
            let side = rect.width().min(rect.height());
            let icon_rect = Rect::from_center_size(rect.center(), egui::vec2(side, side));
            let tint = Color32::from_white_alpha((255.0 * alpha.clamp(0.0, 1.0)) as u8);
            painter.image(
                tex.id(),
                icon_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                tint,
            );
        }
        _ => {
            let c = palette(dark).accent;
            painter.rect_filled(
                rect.shrink(3.0),
                CornerRadius::same(4),
                a(c),
            );
        }
    }
}

#[derive(Clone)]
struct NavDrag {
    active: bool,
    group: String,
    label: String,
    from: usize,
    target: usize,
    grab_dy: f32,
    pointer_y: f32,
}

impl Default for NavDrag {
    fn default() -> Self {
        Self {
            active: false,
            group: String::new(),
            label: String::new(),
            from: 0,
            target: 0,
            grab_dy: 0.0,
            pointer_y: 0.0,
        }
    }
}

#[derive(Clone, Default)]
struct NavAnimStore {
    drag: NavDrag,
    /// key -> (offset_y, velocity_y)
    springs: HashMap<String, (f32, f32)>,
}

fn nav_key(group: &str, label: &str) -> String {
    format!("{group}\u{1f}{label}")
}

/// 侧边栏拖动排序用的欠阻尼弹簧（带少量过冲回弹）。
fn nav_spring_step(offset: &mut f32, vel: &mut f32, target: f32, dt: f32) -> bool {
    let dt = dt.clamp(0.0001, 0.05);
    let steps = ((dt / 0.008).ceil() as usize).max(1);
    let h = dt / steps as f32;
    for _ in 0..steps {
        let acc = -260.0 * (*offset - target) - 19.0 * *vel;
        *vel += acc * h;
        *offset += *vel * h;
    }
    let moving = (*offset - target).abs() > 0.1 || vel.abs() > 0.5;
    if !moving {
        *offset = target;
        *vel = 0.0;
    }
    moving
}

/// 绘制侧边栏导航；返回选中的新页面（未变化返回 None）。
/// `order` 保存每项排序（key = "分组\u{1f}标签"）；拖动排序后立即写回。
pub fn draw_sidebar(
    ui: &mut egui::Ui,
    current: Page,
    state: &mut SidebarState,
    open_t: f32,
    plugin_pages: &[(usize, String, String)],
    order: &mut Vec<String>,
) -> Option<Page> {
    let pal = palette(ui.visuals().dark_mode);
    let mut selected = None;
    let expand = open_t.clamp(0.0, 1.0);
    let rail = 1.0 - expand;
    let text_alpha = ((expand - 0.35) / 0.65).clamp(0.0, 1.0);
    let ctx = ui.ctx().clone();
    let item_h = 32.0;
    let item_gap = 2.0;
    let pitch = item_h + item_gap;

    let mut groups: Vec<(String, Vec<(Page, String)>)> = NAV_GROUPS
        .iter()
        .map(|(title, pages)| {
            (
                title.to_string(),
                pages
                    .iter()
                    .map(|p| (*p, p.title().to_string()))
                    .collect(),
            )
        })
        .collect();
    let mut ext_items: Vec<(Page, String)> =
        vec![(Page::PluginMarket, Page::PluginMarket.title().to_string())];
    for (idx, title, _plugin_id) in plugin_pages {
        ext_items.push((Page::Plugin(*idx), title.clone()));
    }
    groups.push(("扩展".to_string(), ext_items));
    // 扩展页索引 -> 插件 id（用于绘制插件专属内嵌图标）
    let plugin_ids: HashMap<usize, &str> = plugin_pages
        .iter()
        .map(|(idx, _, pid)| (*idx, pid.as_str()))
        .collect();

    // 按配置顺序排序（未知项保持默认顺序）
    for (group_title, pages) in groups.iter_mut() {
        let prefix = format!("{group_title}\u{1f}");
        pages.sort_by_key(|(_, label)| {
            let key = format!("{prefix}{label}");
            order.iter().position(|k| k == &key).unwrap_or(usize::MAX)
        });
    }

    let anim_id = egui::Id::unique("zephin_sidebar_nav_anim");
    let mut anim = ctx
        .data(|d| d.get_temp::<NavAnimStore>(anim_id))
        .unwrap_or_default();
    let nav_pointer = ui.input(|i| {
        i.pointer
            .interact_pos()
            .or_else(|| i.pointer.hover_pos())
    });
    let pointer_down = ui.input(|i| i.pointer.primary_down());
    let dt = ui.input(|i| i.stable_dt).clamp(0.001, 0.05);
    let mut animating = false;

    for gi in 0..groups.len() {
        let group_title = groups[gi].0.clone();
        let pages = &mut groups[gi].1;
        if !group_title.is_empty() {
            let header_h = 34.0 * text_alpha;
            if header_h > 0.5 {
                let open = state.group_open(&group_title);
                let anim_t = ctx.animate_bool_with_time_and_easing(
                    egui::Id::unique(("zephin_nav_group", group_title.as_str())),
                    open,
                    0.30,
                    crate::widgets::spring_out,
                );
                let (hrect, hresp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), header_h),
                    Sense::click(),
                );
                let hresp = hresp.on_hover_cursor(CursorIcon::PointingHand);
                let header_bg = if hresp.hovered() {
                    pal.card_hover
                } else {
                    pal.sidebar
                };
                if hresp.hovered() {
                    ui.painter().rect_filled(
                        hrect,
                        CornerRadius::same(8),
                        pal.card_hover,
                    );
                }
                let icon_rect = Rect::from_center_size(
                    Pos2::new(hrect.left() + 13.0, hrect.center().y),
                    egui::vec2(23.0, 23.0),
                );
                paint_group_icon(
                    ui.painter(),
                    icon_rect,
                    group_title.as_str(),
                    ui.visuals().dark_mode,
                    header_bg,
                    text_alpha,
                );
                let col = with_alpha(pal.text, text_alpha);
                ui.painter().text(
                    Pos2::new(hrect.left() + 30.0, hrect.center().y),
                    Align2::LEFT_CENTER,
                    group_title.as_str(),
                    FontId::new(14.5, FontFamily::Proportional),
                    col,
                );
                let cx = hrect.right() - 12.0;
                let cy = hrect.center().y;
                let ang = anim_t.clamp(0.0, 1.0) * std::f32::consts::PI;
                let rot = |dx: f32, dy: f32| {
                    let (s, c) = ang.sin_cos();
                    Pos2::new(cx + dx * c - dy * s, cy + dx * s + dy * c)
                };
                let stroke = egui::Stroke::new(1.6, with_alpha(pal.text, text_alpha * 0.85));
                ui.painter()
                    .line_segment([rot(-4.0, -2.0), rot(0.0, 2.0)], stroke);
                ui.painter()
                    .line_segment([rot(0.0, 2.0), rot(4.0, -2.0)], stroke);
                if hresp.clicked() {
                    state.toggle_group(&group_title);
                    ctx.request_repaint();
                }
            } else {
                ui.add_space(4.0 * rail);
            }
        }

        let open = state.group_open(&group_title);
        let accordion_t = if group_title.is_empty() {
            1.0
        } else {
            ctx.animate_bool_with_time_and_easing(
                egui::Id::unique(("zephin_nav_group_body", group_title.as_str())),
                open,
                0.32,
                crate::widgets::spring_out,
            )
        };
        // 收成图标轨道时始终展示全部图标
        let t = (accordion_t * (1.0 - rail) + rail).clamp(0.0, 1.0);
        let n = pages.len();
        let full_h = n as f32 * item_h + n.saturating_sub(1) as f32 * item_gap;
        let body_h = full_h * t;
        if body_h <= 0.2 {
            continue;
        }
        let avail_w = ui.available_width();
        let (body_rect, _) = ui.allocate_exact_size(egui::vec2(avail_w, body_h), Sense::hover());
        let clip = body_rect.intersect(ui.clip_rect());
        if clip.height() <= 0.5 {
            continue;
        }
        let painter = ui.painter().with_clip_rect(clip);
        let dark = ui.visuals().dark_mode;
        let pill_radius = CornerRadius::same(8);

        // ---- 拖动排序：预览顺序与弹簧位移 ----
        let is_this_group_drag =
            anim.drag.active && anim.drag.group == group_title && expand > 0.55;
        let dragged_index = if is_this_group_drag {
            pages
                .iter()
                .position(|(_, label)| label == &anim.drag.label)
        } else {
            None
        };
        let mut preview_base: Vec<usize> = (0..n).collect();
        if let Some(from_idx) = dragged_index {
            if let Some(p) = nav_pointer {
                anim.drag.pointer_y = p.y;
                let center_y = p.y - anim.drag.grab_dy + item_h / 2.0;
                let target = ((center_y - body_rect.top() - item_h / 2.0) / pitch).round() as i32;
                let target = target.clamp(0, n as i32 - 1) as usize;
                anim.drag.target = target;
                let moved = preview_base.remove(from_idx);
                preview_base.insert(target.min(n.saturating_sub(1)), moved);
            }
        }
        let mut tops = vec![0.0_f32; n];
        for base in 0..n {
            let (_, label) = &pages[base];
            let key = nav_key(&group_title, label);
            let base_top = body_rect.top() + base as f32 * pitch;
            let target_offset = if dragged_index == Some(base) {
                if let Some(p) = nav_pointer {
                    (p.y - anim.drag.grab_dy) - base_top
                } else {
                    0.0
                }
            } else if dragged_index.is_some() {
                let slot = preview_base
                    .iter()
                    .position(|b| *b == base)
                    .unwrap_or(base);
                (slot as f32 - base as f32) * pitch
            } else {
                0.0
            };
            let entry = anim.springs.entry(key).or_insert((0.0, 0.0));
            if dragged_index == Some(base) {
                entry.0 = target_offset;
                entry.1 = 0.0;
            } else if nav_spring_step(&mut entry.0, &mut entry.1, target_offset, dt) {
                animating = true;
            }
            tops[base] = base_top + entry.0;
        }

        let mut draw_order: Vec<usize> = (0..n).collect();
        if let Some(db) = dragged_index {
            draw_order.retain(|x| *x != db);
            draw_order.push(db);
        }
        let mut drag_start_info: Option<(usize, String, f32)> = None;
        for base in draw_order {
            let (page, label) = &pages[base];
            let visual_top = tops[base];
            let item_rect = Rect::from_min_size(
                Pos2::new(body_rect.left(), visual_top),
                egui::vec2(avail_w, item_h),
            );
            let fully_visible = item_rect.top() >= body_rect.top() - 0.1
                && item_rect.bottom() <= body_rect.bottom() + 0.1;
            let is_dragged = dragged_index == Some(base);
            let is_selected = *page == current;
            let mut clicked = false;
            let mut hovered = false;
            if fully_visible {
                let sense = if expand > 0.55 && !anim.drag.active {
                    Sense::click_and_drag()
                } else {
                    Sense::click()
                };
                let resp = ui
                    .interact(
                        item_rect,
                        ui.scope_id()
                            .with(("zephin_nav_item", group_title.as_str(), label.as_str())),
                        sense,
                    )
                    .on_hover_cursor(CursorIcon::PointingHand);
                hovered = resp.hovered() && !anim.drag.active;
                let resp = if rail > 0.5 {
                    resp.on_hover_text(label)
                } else {
                    resp
                };
                clicked = resp.clicked();
                if resp.drag_started() && !anim.drag.active && expand > 0.55 {
                    if let Some(p) = nav_pointer {
                        drag_start_info = Some((base, label.clone(), p.y - visual_top));
                    }
                }
            }
            let hover_t = if fully_visible {
                ctx.animate_bool_with_time_and_easing(
                    egui::Id::unique((
                        "zephin_nav_item_hover",
                        group_title.as_str(),
                        label.as_str(),
                    )),
                    hovered,
                    0.45,
                    ease_out_cubic,
                )
                .clamp(0.0, 1.0)
            } else {
                0.0
            };
            if is_dragged {
                painter.add(
                    egui::Shadow {
                        offset: [0, 6],
                        blur: 14,
                        spread: 0,
                        color: Color32::from_black_alpha(if dark { 120 } else { 50 }),
                    }
                    .as_shape(item_rect.shrink2(egui::vec2(0.0, 1.0)), pill_radius),
                );
                let lift_bg = if dark {
                    Color32::from_rgb(56, 56, 68)
                } else {
                    Color32::from_rgb(224, 238, 253)
                };
                painter.rect_filled(item_rect, pill_radius, lift_bg);
            } else if is_selected {
                let bg = if dark {
                    pal.accent.linear_multiply(0.26)
                } else {
                    pal.accent.linear_multiply(0.14)
                };
                painter.rect_filled(item_rect, pill_radius, bg);
                if hover_t > 0.001 {
                    draw_nav_hover_gradient(
                        &painter,
                        item_rect,
                        pal.accent,
                        dark,
                        hover_t * 0.85,
                    );
                    draw_nav_hover_rim(
                        &painter,
                        item_rect,
                        pal.accent,
                        dark,
                        hover_t * 0.7,
                    );
                }
            } else if hover_t > 0.001 {
                let bg = nav_lerp_color(pal.sidebar, pal.card_hover, hover_t);
                painter.rect_filled(item_rect, pill_radius, bg);
                draw_nav_hover_gradient(&painter, item_rect, pal.accent, dark, hover_t);
                draw_nav_hover_rim(&painter, item_rect, pal.accent, dark, hover_t);
            }
            // 分组内的子项向右缩进（图标对齐分组标题文字下方），收起成图标轨道时自动回退
            let grouped = !group_title.is_empty();
            let indent = if grouped { 26.0 * expand } else { 0.0 };
            // OPPO 耳机与插件市场的图标单独缩小 2px
            let shrink_grouped_icon = matches!(page, Page::PluginMarket)
                || matches!(page, Page::Plugin(idx)
                    if plugin_ids.get(idx).is_some_and(|id| *id == "com.zephin.oppopods"));
            let icon_size = if grouped {
                if shrink_grouped_icon { 20.0 } else { 22.0 }
            } else {
                24.0
            };
            let icon_left = item_rect.left() + 8.0 + indent;
            let icon_rect = Rect::from_min_size(
                Pos2::new(icon_left, item_rect.center().y - icon_size / 2.0),
                egui::vec2(icon_size, icon_size),
            );
            let text_left = icon_left + icon_size + 8.0;
            let icon_color = if is_selected { pal.accent } else { pal.muted };
            let icon_alpha = if is_selected { 1.0 } else { 0.92 };
            // 插件扩展页：优先使用插件专属内嵌图标，否则走通用几何绘制
            let mut painted = false;
            if let Page::Plugin(idx) = page {
                if let Some(plugin_id) = plugin_ids.get(idx) {
                    if let Some(tex) = crate::icons::plugin_extension_icon(ui.ctx(), plugin_id) {
                        let tint = Color32::from_white_alpha((255.0 * icon_alpha) as u8);
                        painter.image(
                            tex.id(),
                            icon_rect,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            tint,
                        );
                        painted = true;
                    }
                }
            }
            if !painted {
                paint_page_icon_in(
                    ui.ctx(),
                    &painter,
                    icon_rect,
                    *page,
                    icon_color,
                    icon_alpha,
                );
            }
            if text_alpha > 0.01 {
                painter.text(
                    Pos2::new(text_left, item_rect.center().y),
                    Align2::LEFT_CENTER,
                    label.as_str(),
                    FontId::new(14.0, FontFamily::Proportional),
                    with_alpha(pal.text, text_alpha),
                );
            }
            if clicked && !is_selected && !anim.drag.active {
                selected = Some(*page);
            }
        }

        if let Some((base, label, grab_dy)) = drag_start_info {
            if !anim.drag.active {
                anim.drag = NavDrag {
                    active: true,
                    group: group_title.clone(),
                    label,
                    from: base,
                    target: base,
                    grab_dy,
                    pointer_y: nav_pointer.map(|p| p.y).unwrap_or(0.0),
                };
                ui.ctx().request_repaint();
            }
        }

        // 松手：提交排序，并保持视觉连续性（弹簧回弹吸附到新槽位）
        if anim.drag.active && anim.drag.group == group_title && !pointer_down {
            let target = anim.drag.target.min(n.saturating_sub(1));
            let from = dragged_index.unwrap_or(anim.drag.from).min(n.saturating_sub(1));
            if target != from {
                let mut new_offsets: HashMap<String, f32> = HashMap::new();
                for (new_slot, old_base) in preview_base.iter().enumerate() {
                    let (_, label) = &pages[*old_base];
                    let key = nav_key(&group_title, label);
                    let new_base_top = body_rect.top() + new_slot as f32 * pitch;
                    new_offsets.insert(key, tops[*old_base] - new_base_top);
                }
                let moved = pages.remove(from);
                pages.insert(target, moved);
                let prefix = format!("{group_title}\u{1f}");
                order.retain(|k| !k.starts_with(&prefix));
                for (_, label) in pages.iter() {
                    order.push(format!("{prefix}{label}"));
                }
                for (key, off) in new_offsets {
                    anim.springs.insert(key, (off, 0.0));
                }
                ui.ctx().request_repaint();
            }
            anim.drag.active = false;
            anim.drag.label.clear();
        }
    }

    if animating || anim.drag.active {
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(anim_id, anim));
    selected
}
