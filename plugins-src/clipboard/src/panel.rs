//! 贴图窗口（`--pin <png> [save_dir]`）：历史图片钉屏置顶，拖拽缩放、复制 / 另存。
//! 转写自 screenshot 插件的固定图窗口（同一套滚轮缩放/光晕/拖动实现）。

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// 与插件主进程 Worker 的本地 IPC（贴图「复制」经 Worker 走 PauseGate/own_seq 防重复入库）。
fn ipc_request(port: u16, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("连接后台失败: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| format!("设置超时失败: {e}"))?;
    let req = serde_json::json!({ "method": method, "params": params });
    writeln!(stream, "{req}").map_err(|e| format!("发送请求失败: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("读取响应失败: {e}"))?;
    serde_json::from_str(line.trim()).map_err(|e| format!("解析响应失败: {e}"))
}

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind,
    ViewportCommand,
};

use zephin_ui::theme;

fn logical_work_area() -> (f32, f32, f32, f32) {
    let (cx, cy) = zephin_core::win::cursor_position();
    let (wx, wy, ww, wh, scale) = zephin_core::win::monitor_work_area_at_point(cx, cy);
    let scale = if scale > 0.1 { scale } else { 1.0 };
    (
        wx as f32 / scale,
        wy as f32 / scale,
        ww as f32 / scale,
        wh as f32 / scale,
    )
}

fn logical_cursor() -> (f32, f32) {
    let (cx, cy) = zephin_core::win::cursor_position();
    let (_wx, _wy, _ww, _wh, scale) = zephin_core::win::monitor_work_area_at_point(cx, cy);
    let scale = if scale > 0.1 { scale } else { 1.0 };
    (cx as f32 / scale, cy as f32 / scale)
}

// ───────────────────────────── 贴图窗口（转写 screenshot pin.rs）

struct PinApp {
    tex: egui::TextureHandle,
    image: image::RgbaImage,
    save_dir: String,
    /// 源 PNG 路径（经 IPC 交给 Worker 写入剪贴板，共享防自吸闸门）
    source_path: String,
    port: u16,
    feedback: Option<(String, bool, Instant)>,
    image_size: egui::Vec2,
    base_size: egui::Vec2,
    zoom_pct: f32,
    wheel_acc: f32,
    wheel_mode: u8,
}

const GLOW_PAD: f32 = 14.0;

impl PinApp {
    fn new(
        ctx: &egui::Context,
        img: image::RgbaImage,
        size: egui::Vec2,
        save_dir: String,
        source_path: String,
        port: u16,
    ) -> Self {
        let (w, h) = img.dimensions();
        let color_image =
            egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
        let tex = ctx.load_texture("zephin_clip_pin", color_image, egui::TextureOptions::LINEAR);
        Self {
            tex,
            image: img,
            save_dir,
            source_path,
            port,
            feedback: None,
            image_size: size,
            base_size: size,
            zoom_pct: 100.0,
            wheel_acc: 0.0,
            wheel_mode: 0,
        }
    }

    fn apply_zoom(&mut self, ctx: &egui::Context, steps: i32, step: f32, outer: Rect, pointer: Pos2) {
        let current = self.zoom_pct.round();
        let level = current / step;
        let from = if steps > 0 { level.floor() } else { level.ceil() };
        let target = ((from + steps as f32) * step).clamp(10.0, 500.0);
        if (target - current).abs() < 0.01 {
            return;
        }
        let new_size = self.base_size * (target / 100.0);
        let old_image = Rect::from_min_size(Pos2::new(GLOW_PAD, GLOW_PAD), self.image_size);
        let fx = ((pointer.x - old_image.left()) / old_image.width().max(1.0)).clamp(0.0, 1.0);
        let fy = ((pointer.y - old_image.top()) / old_image.height().max(1.0)).clamp(0.0, 1.0);
        let cursor_global = outer.min + (pointer - Pos2::ZERO);
        let new_outer_min = Pos2::new(
            cursor_global.x - (GLOW_PAD + fx * new_size.x),
            cursor_global.y - (GLOW_PAD + fy * new_size.y),
        );
        self.zoom_pct = target;
        self.image_size = new_size;
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(
            new_size.x + GLOW_PAD * 2.0,
            new_size.y + GLOW_PAD * 2.0,
        )));
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(new_outer_min));
    }
}

impl eframe::App for PinApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        let dark = ui.visuals().dark_mode;
        let painter = ui.painter().clone();
        let uv = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0));
        let image_rect = full.shrink(GLOW_PAD);
        let glow_rgb = if dark { 255u8 } else { 0u8 };
        let layer_alpha = if dark { 10u8 } else { 12u8 };
        for k in (1..=GLOW_PAD as i32).rev() {
            let spread = k as f32 * 0.9;
            painter.rect_filled(
                image_rect.expand(spread),
                CornerRadius::same(6),
                Color32::from_rgba_unmultiplied(glow_rgb, glow_rgb, glow_rgb, layer_alpha),
            );
        }
        painter.image(self.tex.id(), image_rect, uv, Color32::WHITE);
        let border = if dark {
            Color32::from_rgba_unmultiplied(255, 255, 255, 80)
        } else {
            Color32::from_rgba_unmultiplied(0, 0, 0, 45)
        };
        painter.rect_stroke(
            image_rect,
            CornerRadius::ZERO,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );

        let pointer = ui.input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()));
        let hovering_image = pointer.map(|p| image_rect.contains(p)).unwrap_or(false);

        let btn_w = 48.0_f32;
        let btn_h = 26.0_f32;
        let btn_gap = 6.0_f32;
        let pill_pad = 5.0_f32;
        let pill_w = btn_w * 2.0 + btn_gap + pill_pad * 2.0;
        let pill_h = btn_h + pill_pad * 2.0;
        let pill = Rect::from_min_size(
            Pos2::new(image_rect.left() + 8.0, image_rect.top() + 8.0),
            egui::vec2(pill_w, pill_h),
        );
        let copy_rect = Rect::from_min_size(
            Pos2::new(pill.left() + pill_pad, pill.top() + pill_pad),
            egui::vec2(btn_w, btn_h),
        );
        let save_rect = Rect::from_min_size(
            Pos2::new(copy_rect.right() + btn_gap, pill.top() + pill_pad),
            egui::vec2(btn_w, btn_h),
        );
        let drag_resp = ui.interact(
            image_rect,
            egui::Id::unique("zephin_clip_pin_body"),
            Sense::click_and_drag(),
        );
        let close_sz = 24.0;
        let close_rect = Rect::from_min_size(
            Pos2::new(image_rect.right() - close_sz - 6.0, image_rect.top() + 6.0),
            egui::vec2(close_sz, close_sz),
        );
        let close_resp = ui
            .interact(close_rect, egui::Id::unique("zephin_clip_pin_close"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let hovered = close_resp.hovered();
        let close_bg = if hovered {
            Color32::from_rgba_unmultiplied(220, 60, 60, 235)
        } else {
            Color32::from_rgba_unmultiplied(20, 20, 24, 170)
        };
        painter.circle_filled(close_rect.center(), close_sz * 0.5, close_bg);
        let c = close_rect.center();
        let arm = 5.0;
        painter.line_segment(
            [Pos2::new(c.x - arm, c.y - arm), Pos2::new(c.x + arm, c.y + arm)],
            Stroke::new(2.0, Color32::WHITE),
        );
        painter.line_segment(
            [Pos2::new(c.x + arm, c.y - arm), Pos2::new(c.x - arm, c.y + arm)],
            Stroke::new(2.0, Color32::WHITE),
        );
        if close_resp.clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if drag_resp.hovered() && !hovered {
            ctx.set_cursor_icon(CursorIcon::Grab);
        }
        let mut do_copy = false;
        let mut do_save = false;
        let copy_resp = ui
            .interact(copy_rect, egui::Id::unique("zephin_clip_pin_copy"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let save_resp = ui
            .interact(save_rect, egui::Id::unique("zephin_clip_pin_save"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if hovering_image {
            let pal = theme::palette(dark);
            let pill_bg = if dark {
                Color32::from_rgba_unmultiplied(32, 32, 38, 235)
            } else {
                Color32::from_rgba_unmultiplied(250, 250, 252, 240)
            };
            painter.rect_filled(pill, CornerRadius::same(9), pill_bg);
            painter.rect_stroke(
                pill,
                CornerRadius::same(9),
                Stroke::new(1.0, pal.border),
                StrokeKind::Inside,
            );
            for (rect, label, hov) in [
                (copy_rect, "复制", copy_resp.hovered()),
                (save_rect, "保存", save_resp.hovered()),
            ] {
                let fill = if hov {
                    pal.accent
                } else if dark {
                    Color32::from_rgba_unmultiplied(55, 55, 64, 235)
                } else {
                    Color32::from_rgb(232, 238, 247)
                };
                let text_color = if hov {
                    Color32::WHITE
                } else if dark {
                    Color32::from_rgb(238, 238, 244)
                } else {
                    Color32::from_rgb(26, 32, 44)
                };
                painter.rect_filled(rect, CornerRadius::same(6), fill);
                painter.text(rect.center(), Align2::CENTER_CENTER, label, FontId::proportional(12.5), text_color);
            }
            if copy_resp.clicked() {
                do_copy = true;
            }
            if save_resp.clicked() {
                do_save = true;
            }
        }
        if do_copy {
            match copy_rgba_to_clipboard(self.port, &self.image, &self.source_path) {
                Ok(()) => self.feedback = Some(("已复制到剪贴板".into(), false, Instant::now())),
                Err(err) => self.feedback = Some((format!("复制失败：{err}"), true, Instant::now())),
            }
            ctx.request_repaint();
        }
        if do_save {
            match save_png(&self.image, &self.save_dir) {
                Ok(_) => self.feedback = Some(("已保存".into(), false, Instant::now())),
                Err(err) => self.feedback = Some((format!("保存失败：{err}"), true, Instant::now())),
            }
            ctx.request_repaint();
        }
        if let Some((text, is_err, at)) = &self.feedback {
            let age = at.elapsed();
            if age >= Duration::from_millis(1600) {
                self.feedback = None;
            } else {
                let pal = theme::palette(dark);
                let text_color = if *is_err { pal.danger } else { pal.text };
                let galley =
                    painter.layout_no_wrap(text.clone(), FontId::proportional(12.0), text_color);
                let pad = egui::vec2(9.0, 5.0);
                let chip_size = galley.size() + pad * 2.0;
                let chip_pos = Pos2::new(
                    (image_rect.center().x - chip_size.x / 2.0)
                        .max(image_rect.left() + 6.0)
                        .min((image_rect.right() - chip_size.x - 6.0).max(image_rect.left() + 6.0)),
                    (image_rect.bottom() - chip_size.y - 10.0).max(image_rect.top() + 6.0),
                );
                let chip = Rect::from_min_size(chip_pos, chip_size);
                let chip_bg = if dark {
                    Color32::from_rgba_unmultiplied(24, 24, 28, 235)
                } else {
                    Color32::from_rgba_unmultiplied(252, 252, 255, 240)
                };
                painter.rect_filled(chip, CornerRadius::same(8), chip_bg);
                painter.rect_stroke(
                    chip,
                    CornerRadius::same(8),
                    Stroke::new(1.0, pal.border),
                    StrokeKind::Inside,
                );
                painter.galley(chip_pos + pad, galley, text_color);
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }

        let over_close = pointer.map(|p| close_rect.contains(p)).unwrap_or(false);
        let over_actions = hovering_image
            && pointer
                .map(|p| copy_rect.contains(p) || save_rect.contains(p))
                .unwrap_or(false);
        if drag_resp.drag_started() && !over_close && !over_actions {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        let (ctrl, shift) = ui.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
        let mode = if ctrl { 1u8 } else if shift { 2u8 } else { 0u8 };
        if mode != self.wheel_mode {
            self.wheel_mode = mode;
            self.wheel_acc = 0.0;
        }
        let step = match mode {
            1 => 1.0_f32,
            2 => 25.0_f32,
            _ => 10.0_f32,
        };
        let mut wheel_units = 0.0_f32;
        ui.input(|i| {
            for ev in &i.events {
                if let egui::Event::MouseWheel { unit, delta, .. } = ev {
                    let lines = match unit {
                        egui::MouseWheelUnit::Line => delta.y,
                        egui::MouseWheelUnit::Point => delta.y / 40.0,
                        egui::MouseWheelUnit::Page => delta.y * 3.0,
                    };
                    wheel_units += lines;
                }
            }
        });
        if wheel_units.abs() > 0.001 {
            self.wheel_acc += wheel_units;
        }
        let steps = if self.wheel_acc >= 1.0 || self.wheel_acc <= -1.0 {
            let n = self.wheel_acc.trunc() as i32;
            self.wheel_acc -= n as f32;
            n
        } else {
            0
        };
        if steps != 0 {
            let outer = ui
                .input(|i| i.viewport().outer_rect)
                .unwrap_or(Rect::from_min_size(Pos2::ZERO, full.size()));
            let pointer = ui.input(|i| i.pointer.hover_pos()).unwrap_or(full.center());
            self.apply_zoom(&ctx, steps, step, outer, pointer);
            ctx.request_repaint();
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

/// 贴图「复制」：优先经 IPC 请求 Worker 写入（共享 PauseGate/own_seq，避免被当成新复制重复入库）；
/// 仅当没有 IPC 端口（旧调用形态）时才本地直接写回。
pub fn copy_rgba_to_clipboard(
    port: u16,
    img: &image::RgbaImage,
    png_path: &str,
) -> Result<(), String> {
    if port != 0 {
        let reply = ipc_request(
            port,
            "copy_pin",
            serde_json::json!({ "png_path": png_path }),
        )?;
        if reply.get("ok").and_then(serde_json::Value::as_bool).unwrap_or(false) {
            return Ok(());
        }
        return Err(reply
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("复制失败")
            .to_string());
    }
    let png = crate::clip::rgba_to_png(img).ok_or("PNG 编码失败")?;
    let replay = crate::clip::ReplayFormats {
        png: Some(png),
        unicode_text: Some(String::new()),
        ..Default::default()
    };
    crate::clip::write_replay(&replay)
}

fn save_png(img: &image::RgbaImage, dir: &str) -> Result<String, String> {
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败: {e}"))?;
    let path = dir.join(format!("Pin_{}.png", crate::models::now_ms().max(0)));
    let png = crate::clip::rgba_to_png(img).ok_or("PNG 编码失败")?;
    std::fs::write(&path, &png).map_err(|e| format!("写入失败: {e}"))?;
    Ok(path.to_string_lossy().to_string())
}

pub fn run_pin(args: &[String]) -> i32 {
    // 参数形态：--pin <png> [save_dir] [--port N]
    let mut positional: Vec<String> = Vec::new();
    let mut port: u16 = 0;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pin" => {}
            "--port" => {
                if let Some(v) = args.get(i + 1) {
                    port = v.parse().unwrap_or(0);
                }
                i += 1;
            }
            other => positional.push(other.to_string()),
        }
        i += 1;
    }
    let Some(path) = positional.first().cloned() else {
        eprintln!("Zephin 剪贴板: --pin 缺少图片路径");
        return 2;
    };
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("Zephin 剪贴板: 读取贴图失败: {err}");
            return 2;
        }
    };
    let img = match image::load_from_memory(&bytes) {
        Ok(i) => i.to_rgba8(),
        Err(err) => {
            eprintln!("Zephin 剪贴板: 解码贴图失败: {err}");
            return 2;
        }
    };
    let save_dir = positional.get(1).cloned().unwrap_or_default();
    let source_path = path.clone();
    let (w, h) = img.dimensions();
    let (lx, ly, lw, lh) = logical_work_area();
    let (cx, cy) = logical_cursor();
    let max_w = (lw / 3.0).max(200.0);
    let max_h = (lh / 3.0).max(150.0);
    let scale = (max_w / w as f32).min(max_h / h as f32).min(1.0);
    let img_size = egui::vec2(w as f32 * scale, h as f32 * scale);
    let x = (cx - img_size.x / 2.0)
        .clamp(lx, (lx + lw - img_size.x - GLOW_PAD * 2.0).max(lx));
    let y = (cy - img_size.y / 2.0)
        .clamp(ly, (ly + lh - img_size.y - GLOW_PAD * 2.0).max(ly));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Zephin 贴图")
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_resizable(false)
            .with_taskbar(false)
            .with_position(egui::pos2(x, y))
            .with_inner_size(egui::vec2(
                img_size.x + GLOW_PAD * 2.0,
                img_size.y + GLOW_PAD * 2.0,
            ))
            .with_active(true),
        ..Default::default()
    };
    let dark = theme::system_prefers_dark();
    match eframe::run_native(
        "Zephin 贴图",
        options,
        Box::new(move |cc| {
            theme::apply_theme(&cc.egui_ctx, dark);
            Ok(Box::new(PinApp::new(
                &cc.egui_ctx,
                img,
                img_size,
                save_dir,
                source_path,
                port,
            )))
        }),
    ) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("Zephin 剪贴板: 贴图窗口启动失败: {err}");
            1
        }
    }
}
