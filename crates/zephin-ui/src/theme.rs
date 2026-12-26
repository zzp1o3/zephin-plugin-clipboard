//! egui 主题与调色板（中文由 eframe 的 system_fonts 特性自动回退系统字体）。

use egui::{Color32, Context, CornerRadius, FontFamily, FontId, Stroke};

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub sidebar: Color32,
    pub card: Color32,
    pub card_hover: Color32,
    pub row_alt: Color32,
    pub input_bg: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub danger: Color32,
    pub success: Color32,
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: Color32::from_rgb(24, 24, 28),
            sidebar: Color32::from_rgb(30, 30, 35),
            card: Color32::from_rgb(35, 35, 41),
            card_hover: Color32::from_rgb(44, 44, 52),
            row_alt: Color32::from_rgb(31, 31, 37),
            input_bg: Color32::from_rgb(25, 25, 30),
            border: Color32::from_rgb(55, 55, 66),
            border_strong: Color32::from_rgb(82, 82, 98),
            accent: Color32::from_rgb(86, 190, 255),
            on_accent: Color32::from_rgb(8, 22, 32),
            text: Color32::from_rgb(240, 240, 245),
            muted: Color32::from_rgb(152, 154, 166),
            danger: Color32::from_rgb(240, 105, 105),
            success: Color32::from_rgb(112, 202, 132),
        }
    } else {
        Palette {
            bg: Color32::from_rgb(243, 243, 246),
            sidebar: Color32::from_rgb(233, 233, 238),
            card: Color32::from_rgb(255, 255, 255),
            card_hover: Color32::from_rgb(240, 247, 254),
            row_alt: Color32::from_rgb(243, 247, 252),
            input_bg: Color32::from_rgb(237, 242, 249),
            border: Color32::from_rgb(220, 220, 229),
            border_strong: Color32::from_rgb(196, 196, 210),
            accent: Color32::from_rgb(0, 120, 212),
            on_accent: Color32::WHITE,
            text: Color32::from_rgb(26, 26, 31),
            muted: Color32::from_rgb(104, 106, 118),
            danger: Color32::from_rgb(196, 43, 43),
            success: Color32::from_rgb(16, 124, 65),
        }
    }
}

pub fn apply_theme(ctx: &Context, dark: bool) {
    let pal = palette(dark);
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = pal.bg;
    visuals.window_fill = pal.card;
    visuals.window_stroke = Stroke::NONE;
    visuals.window_shadow = shadow_card(dark);
    visuals.popup_shadow = shadow_card(dark);
    visuals.menu_corner_radius = CornerRadius::same(10);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.extreme_bg_color = pal.input_bg;
    visuals.faint_bg_color = pal.row_alt;
    visuals.selection.bg_fill = pal.accent.linear_multiply(if dark { 0.35 } else { 0.25 });
    visuals.selection.stroke = Stroke::new(1.0, pal.accent);
    visuals.hyperlink_color = pal.accent;
    visuals.warn_fg_color = Color32::from_rgb(235, 170, 70);
    visuals.error_fg_color = pal.danger;

    let widget_fill = if dark {
        Color32::from_rgb(48, 48, 57)
    } else {
        Color32::from_rgb(219, 232, 247)
    };
    let widget_fill_hover = if dark {
        Color32::from_rgb(60, 60, 71)
    } else {
        Color32::from_rgb(204, 224, 245)
    };
    let control_fill = if dark {
        Color32::from_rgb(72, 72, 86)
    } else {
        Color32::from_rgb(198, 218, 241)
    };
    let control_fill_hover = if dark {
        Color32::from_rgb(86, 86, 102)
    } else {
        Color32::from_rgb(186, 210, 238)
    };
    let widget_pressed = pal.accent.linear_multiply(if dark { 0.45 } else { 0.35 });

    // 统一走无描边的软填充：不要任何"只剩一条线"的按钮边框
    let widgets = &mut visuals.widgets;
    widgets.inactive.bg_fill = control_fill;
    widgets.inactive.weak_bg_fill = widget_fill;
    widgets.inactive.bg_stroke = Stroke::NONE;
    widgets.inactive.fg_stroke = Stroke::new(1.5, pal.text);
    widgets.inactive.corner_radius = CornerRadius::same(8);

    widgets.hovered.bg_fill = control_fill_hover;
    widgets.hovered.weak_bg_fill = widget_fill_hover;
    widgets.hovered.bg_stroke = Stroke::NONE;
    widgets.hovered.fg_stroke = Stroke::new(1.5, pal.text);
    widgets.hovered.corner_radius = CornerRadius::same(8);

    widgets.active.bg_fill = widget_pressed;
    widgets.active.weak_bg_fill = widget_pressed;
    widgets.active.bg_stroke = Stroke::NONE;
    widgets.active.fg_stroke = Stroke::new(1.5, pal.text);
    widgets.active.corner_radius = CornerRadius::same(8);

    widgets.open.bg_fill = control_fill;
    widgets.open.weak_bg_fill = widget_fill;
    widgets.open.bg_stroke = Stroke::NONE;
    widgets.open.fg_stroke = Stroke::new(1.5, pal.text);
    widgets.open.corner_radius = CornerRadius::same(8);

    widgets.noninteractive.bg_fill = pal.card;
    widgets.noninteractive.weak_bg_fill = pal.card;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.border);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, pal.text);
    widgets.noninteractive.corner_radius = CornerRadius::same(8);

    ctx.set_visuals(visuals);

    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.button_padding = egui::vec2(14.0, 7.0);
        style.spacing.interact_size = egui::vec2(40.0, 32.0);
        // 滚动条：全局不显示右侧导航条（仍支持滚轮/触控板滚动）
        style.spacing.scroll = egui::style::ScrollStyle {
            bar_width: 0.0,
            floating_width: 0.0,
            floating_allocated_width: 0.0,
            bar_inner_margin: 0.0,
            bar_outer_margin: 0.0,
            handle_min_length: 0.0,
            foreground_color: true,
            dormant_background_opacity: 0.0,
            active_background_opacity: 0.0,
            interact_background_opacity: 0.0,
            dormant_handle_opacity: 0.0,
            active_handle_opacity: 0.0,
            interact_handle_opacity: 0.0,
            ..Default::default()
        };
        style.text_styles.insert(
            egui::TextStyle::Heading,
            FontId::new(22.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Body,
            FontId::new(14.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Button,
            FontId::new(14.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Small,
            FontId::new(12.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Monospace,
            FontId::new(13.0, FontFamily::Monospace),
        );
    });
}

pub fn system_prefers_dark() -> bool {
    zephin_core::win::system_prefers_dark()
}

/// 卡片阴影：柔和、低对比，替代描边线。
pub fn shadow_card(dark: bool) -> egui::Shadow {
    egui::Shadow {
        offset: [0, 2],
        blur: 10,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 90 } else { 26 }),
    }
}

/// 开关/按钮等小控件的投影。
pub fn shadow_control(dark: bool) -> egui::Shadow {
    egui::Shadow {
        offset: [0, 2],
        blur: 6,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 110 } else { 36 }),
    }
}

/// 滑块滑块头/气泡的投影（DawnUI Tilt Slider：0 3px 8px rgba(0,0,0,.5)）。
pub fn shadow_knob() -> egui::Shadow {
    egui::Shadow {
        offset: [0, 3],
        blur: 8,
        spread: 0,
        color: Color32::from_black_alpha(90),
    }
}

/// 模块徽章颜色（按模块 id）。
pub fn module_color(id: &str) -> Color32 {
    match id {
        "always_on_top" => Color32::from_rgb(124, 108, 240),
        "color_picker" => Color32::from_rgb(240, 150, 70),
        "environment_variables" => Color32::from_rgb(70, 190, 130),
        "hosts" => Color32::from_rgb(60, 170, 200),
        "image_resizer" => Color32::from_rgb(80, 150, 245),
        "light_switch" => Color32::from_rgb(225, 180, 60),
        "measure_tool" => Color32::from_rgb(80, 200, 220),
        "peek" => Color32::from_rgb(180, 120, 240),
        "power_rename" => Color32::from_rgb(235, 110, 160),
        "cmd_not_found" => Color32::from_rgb(130, 140, 165),
        _ => Color32::from_rgb(120, 130, 150),
    }
}

pub fn module_short(id: &str) -> &'static str {
    match id {
        "always_on_top" => "顶",
        "color_picker" => "色",
        "environment_variables" => "环",
        "hosts" => "H",
        "image_resizer" => "图",
        "light_switch" => "光",
        "measure_tool" => "标",
        "peek" => "览",
        "power_rename" => "R",
        "cmd_not_found" => "命",
        _ => "?",
    }
}

/// 界面字体候选路径：优先环境变量，其次本地配置目录与用户目录（不把个人用户名写进源码）。
fn custom_font_candidates() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Some(path) = std::env::var_os("ZEPHIN_FONT_PATH") {
        if !path.is_empty() {
            out.push(std::path::PathBuf::from(path));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        out.push(
            std::path::PathBuf::from(local)
                .join("ZephinTool")
                .join("fonts")
                .join("LXGWZhenKaiGB-Regular.ttf"),
        );
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        out.push(
            std::path::PathBuf::from(profile)
                .join("data")
                .join("字体")
                .join("LXGW ZhenKai _霞鹜臻楷")
                .join("LXGWZhenKaiGB-Regular.ttf"),
        );
    }
    out
}

/// 安装自定义界面字体；读取失败时保留 egui 原有字体（含 system_fonts 回退）。
pub fn install_fonts(ctx: &Context) {
    let Some(font_path) = custom_font_candidates().into_iter().find(|p| p.is_file()) else {
        tracing::warn!("未找到自定义界面字体 LXGWZhenKaiGB-Regular.ttf，使用系统默认字体");
        return;
    };
    let bytes = match std::fs::read(&font_path) {
        Ok(b) => b,
        Err(err) => {
            tracing::warn!("加载界面字体失败 {}: {err}", font_path.display());
            return;
        }
    };
    let mut fonts = egui::FontDefinitions::default();
    let family = "zephin_lxgw_zhenkai".to_owned();
    fonts.font_data.insert(
        family.clone(),
        std::sync::Arc::new(egui::FontData::from_owned(bytes)),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, family.clone());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .push(family);
    ctx.set_fonts(fonts);
    tracing::info!("已加载界面字体: {}", font_path.display());
}
