//! 剪贴板插件 UI 渲染库：宿主 zephin 链接此 crate，把「历史」页内嵌渲染到扩展页。
//!
//! 数据经宿主 `invoke_raw("clip", {method, params})` 拉取；用户操作以
//! `actions: Vec<(method, params)>` 形式交还宿主转发给插件后台 Worker。
//!
//! 分页样式复刻翻译插件的「翻译历史」：页头计数 + 二次确认全部清除、自适应每页行数
//! （按剩余视口高度并预留约一行）、`上一页 / 第 x/y 页 · 共 n 条 / 下一页` 分页栏。
//! 行内预览参考上游 QuickClipboard：文本多行省略预览、颜色/链接/代码等类型区分、
//! 图片缩略图（后台解码 + 缺失/失败占位）、文件列表（图标/名称/大小/路径/缺失提示）。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use egui::epaint::RectShape;
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Painter, Pos2, Rect, Sense, Stroke,
    StrokeKind, TextureOptions, Vec2,
};
use serde_json::{Value, json};

use zephin_ui::theme::{self, Palette};

use crate::color_parse::parse_color_value;
use crate::models::ContentKind;

const ROW_H: f32 = 80.0;
const ROW_GAP: f32 = 8.0;
const ROW_STEP: f32 = ROW_H + ROW_GAP;
const FOOTER_H: f32 = 34.0;

// ───────────────────────────── 状态

#[derive(Clone)]
enum ThumbEntry {
    /// 纹理 + 主色（等比缩放留白底色，2026-12-26）
    Ready(egui::TextureHandle, Color32),
    Failed(String),
}

struct ThumbStore {
    tx: Sender<(String, Result<(egui::ColorImage, Color32), String>)>,
    rx: Receiver<(String, Result<(egui::ColorImage, Color32), String>)>,
    cache: HashMap<String, ThumbEntry>,
    pending: HashSet<String>,
}

impl Default for ThumbStore {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            cache: HashMap::new(),
            pending: HashSet::new(),
        }
    }
}

impl ThumbStore {
    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((path, result)) = self.rx.try_recv() {
            self.pending.remove(&path);
            match result {
                Ok((image, dom)) => {
                    let tex = ctx.load_texture(
                        format!("zephin_clip_thumb_{}", path),
                        image,
                        TextureOptions::LINEAR,
                    );
                    self.cache.insert(path, ThumbEntry::Ready(tex, dom));
                }
                Err(err) => {
                    self.cache.insert(path, ThumbEntry::Failed(err));
                }
            }
        }
    }

    fn request(&mut self, ctx: &egui::Context, path: &str) {
        if path.trim().is_empty()
            || self.cache.contains_key(path)
            || self.pending.contains(path)
        {
            return;
        }
        self.pending.insert(path.to_string());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let path_owned = path.to_string();
        std::thread::spawn(move || {
            let result = decode_thumb(&path_owned);
            let _ = tx.send((path_owned, result));
            ctx.request_repaint();
        });
    }

    fn lookup(&self, path: &str) -> Option<&ThumbEntry> {
        self.cache.get(path)
    }
}

#[derive(Debug, Clone, Copy)]
struct FileProbe {
    exists: bool,
    is_dir: bool,
    len: u64,
}

/// 宿主侧保存的面板交互状态（query / 筛选 / 多选 / 分页 / 预览缓存）。
#[derive(Clone, Default)]
pub struct PanelUiState {
    pub query: String,
    /// 0=全部 1=文本 2=富文本 3=图片 4=文件
    pub filter: u8,
    pub favorites_only: bool,
    pub group_id: Option<i64>,
    pub selection: Vec<i64>,
    pub page: usize,
    pub confirm_clear: bool,
    thumb: Arc<Mutex<ThumbStore>>,
    file_meta: Arc<Mutex<HashMap<String, FileProbe>>>,
}

impl PanelUiState {
    /// 组装 recent 请求参数。
    pub fn request_params(&self, limit: i64) -> Value {
        json!({
            "limit": limit,
            "query": self.query,
            "favorites": self.favorites_only,
            "group_id": self.group_id,
        })
    }

    pub fn request_hash(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            self.query,
            self.filter,
            self.favorites_only,
            self.group_id.map(|g| g.to_string()).unwrap_or_default()
        )
    }
}

// ───────────────────────────── 数据解析与工具

#[derive(Clone, Debug)]
struct HistRowData {
    id: i64,
    kind: ContentKind,
    preview: String,
    text: String,
    source: String,
    created_at: i64,
    favorite: bool,
    image_path: Option<String>,
    image_w: i64,
    image_h: i64,
    char_count: i64,
    paths: Vec<String>,
}

impl HistRowData {
    fn from_value(item: &Value) -> Self {
        let kind = ContentKind::parse(item.get("kind").and_then(Value::as_str).unwrap_or("text"));
        let text = item
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let paths = item
            .get("paths")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| {
                if kind == ContentKind::File {
                    serde_json::from_str::<Vec<String>>(&text).unwrap_or_default()
                } else {
                    Vec::new()
                }
            });
        Self {
            id: item.get("id").and_then(Value::as_i64).unwrap_or(0),
            kind,
            preview: item
                .get("preview")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            text,
            source: item
                .get("source_app")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            created_at: item.get("created_at").and_then(Value::as_i64).unwrap_or(0),
            favorite: item
                .get("favorite")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            image_path: item
                .get("image_path")
                .and_then(Value::as_str)
                .map(String::from),
            image_w: item.get("image_w").and_then(Value::as_i64).unwrap_or(0),
            image_h: item.get("image_h").and_then(Value::as_i64).unwrap_or(0),
            char_count: item.get("char_count").and_then(Value::as_i64).unwrap_or(0),
            paths,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TextSubtype {
    Text,
    Link,
    Color,
    Code,
    Table,
}

fn kind_label(kind: ContentKind) -> &'static str {
    match kind {
        ContentKind::Text => "文本",
        ContentKind::RichText => "富文本",
        ContentKind::Image => "图片",
        ContentKind::File => "文件",
    }
}

fn kind_color(kind: ContentKind) -> Color32 {
    match kind {
        ContentKind::Text => Color32::from_rgb(86, 156, 214),
        ContentKind::RichText => Color32::from_rgb(156, 120, 220),
        ContentKind::Image => Color32::from_rgb(66, 180, 130),
        ContentKind::File => Color32::from_rgb(230, 150, 60),
    }
}

fn relative_time(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    let diff = (crate::models::now_ms() - ms).max(0) / 1000;
    match diff {
        0..=59 => "刚刚".into(),
        60..=3599 => format!("{} 分钟前", diff / 60),
        3600..=86399 => format!("{} 小时前", diff / 3600),
        86400..=172799 => "昨天".into(),
        _ => format!("{} 天前", diff / 86400),
    }
}

fn pretty_source(source: &str) -> String {
    let s = source.trim();
    if s.is_empty() {
        return "剪贴板".into();
    }
    let lower = s.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kb = bytes as f64 / 1024.0;
    if kb < 1024.0 {
        return format!("{kb:.1} KB");
    }
    let mb = kb / 1024.0;
    if mb < 1024.0 {
        return format!("{mb:.1} MB");
    }
    format!("{:.2} GB", mb / 1024.0)
}

fn file_name_of(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

fn file_ext_upper(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_uppercase())
        .unwrap_or_default()
}

/// 「可解码图片」扩展名（决定是否请求缩略图），与 panel_fan 同口径，
/// 必须与 Cargo.toml 里 image crate 启用的解码特性一致。
fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_uppercase().as_str(),
        "PNG" | "JPG" | "JPEG" | "JFIF" | "JPE" | "GIF" | "BMP" | "WEBP" | "TIF" | "TIFF"
            | "ICO"
    )
}

fn ext_color(ext: &str) -> Color32 {
    match ext.to_ascii_uppercase().as_str() {
        "PNG" | "JPG" | "JPEG" | "JFIF" | "JPE" | "GIF" | "BMP" | "WEBP" | "TIF" | "TIFF"
        | "ICO" | "SVG" | "AVIF" | "HEIC" | "HEIF" | "QOI" => Color32::from_rgb(72, 156, 242),
        "PDF" => Color32::from_rgb(238, 86, 86),
        "ZIP" | "RAR" | "7Z" | "TAR" | "GZ" => Color32::from_rgb(240, 163, 64),
        "FIG" | "SKETCH" | "XD" => Color32::from_rgb(168, 102, 240),
        "DOC" | "DOCX" | "RTF" => Color32::from_rgb(72, 140, 236),
        "XLS" | "XLSX" | "CSV" => Color32::from_rgb(64, 194, 142),
        "PPT" | "PPTX" => Color32::from_rgb(244, 128, 66),
        "MP3" | "WAV" | "FLAC" | "M4A" | "OGG" | "OPUS" | "APE" => Color32::from_rgb(236, 96, 164),
        "MP4" | "MKV" | "AVI" | "MOV" | "WEBM" | "MPG" | "MPEG" | "3GP" => {
            Color32::from_rgb(142, 112, 242)
        }
        "RS" | "PY" | "JS" | "TS" | "TSX" | "JSX" | "JSON" | "TOML" | "YAML" | "YML"
        | "XML" | "HTML" | "CSS" | "C" | "CPP" | "H" | "HPP" | "GO" | "JAVA" | "SH" => {
            Color32::from_rgb(60, 190, 214)
        }
        _ => Color32::from_rgb(126, 138, 158),
    }
}

fn detect_subtype(data: &HistRowData) -> TextSubtype {
    if data.kind != ContentKind::Text {
        return TextSubtype::Text;
    }
    let text = data.text.trim();
    if parse_color_value(text).is_some() {
        return TextSubtype::Color;
    }
    if !text.contains('\n') && (text.starts_with("http://") || text.starts_with("https://")) {
        return TextSubtype::Link;
    }
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(8)
        .collect();
    if lines.len() >= 2 {
        let tab_rows = lines.iter().filter(|l| l.matches('\t').count() >= 1).count();
        if tab_rows >= 2 {
            return TextSubtype::Table;
        }
        let comma_rows = lines
            .iter()
            .filter(|l| l.matches(',').count() >= 2)
            .count();
        if comma_rows >= 2 {
            return TextSubtype::Table;
        }
    }
    let code_hints = [
        "fn ",
        "def ",
        "class ",
        "import ",
        "const ",
        "let ",
        "var ",
        "function ",
        "#include",
        "SELECT ",
        "console.log",
        "=>",
        ";\n",
        "() {",
        "</",
    ];
    if (text.starts_with('{') && text.ends_with('}'))
        || (text.starts_with('[') && text.ends_with(']'))
        || code_hints.iter().any(|h| text.contains(h))
    {
        return TextSubtype::Code;
    }
    TextSubtype::Text
}

fn probe_file_cached(cache: &mut HashMap<String, FileProbe>, path: &str) -> FileProbe {
    if let Some(p) = cache.get(path) {
        return *p;
    }
    let p = match std::fs::metadata(path) {
        Ok(meta) => FileProbe {
            exists: true,
            is_dir: meta.is_dir(),
            len: meta.len(),
        },
        Err(_) => FileProbe {
            exists: false,
            is_dir: false,
            len: 0,
        },
    };
    cache.insert(path.to_string(), p);
    p
}

/// 简单平均色（跳过透明像素），作为等比缩放留白区的底色。
fn average_color(img: &image::RgbaImage) -> Color32 {
    let (mut total, mut r, mut g, mut b) = (0_u64, 0_u64, 0_u64, 0_u64);
    for px in img.pixels() {
        if px.0[3] < 128 {
            continue;
        }
        r += px.0[0] as u64;
        g += px.0[1] as u64;
        b += px.0[2] as u64;
        total += 1;
    }
    if total == 0 {
        Color32::from_rgb(128, 128, 128)
    } else {
        Color32::from_rgb((r / total) as u8, (g / total) as u8, (b / total) as u8)
    }
}

fn decode_thumb(path: &str) -> Result<(egui::ColorImage, Color32), String> {
    let meta = std::fs::metadata(path).map_err(|_| "文件不存在".to_string())?;
    if meta.len() > 80 * 1024 * 1024 {
        return Err("图片过大".into());
    }
    // 按字节内容猜格式（load_from_memory），不赌文件扩展名（与 panel_fan 同口径）。
    let bytes = std::fs::read(path).map_err(|_| "图片读取失败".to_string())?;
    let img = image::load_from_memory(&bytes)
        .map_err(|_| "图片加载失败".to_string())?
        .to_rgba8();
    let dom = average_color(&img);
    let (w, h) = img.dimensions();
    let max_side = 256u32;
    let thumb = if w > max_side || h > max_side {
        let scale = max_side as f32 / w.max(h) as f32;
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        image::imageops::thumbnail(&img, nw, nh)
    } else {
        img
    };
    Ok((
        egui::ColorImage::from_rgba_unmultiplied(
            [thumb.width() as usize, thumb.height() as usize],
            thumb.as_raw(),
        ),
        dom,
    ))
}

/// 等比 contain：返回纹理在 (x, y, w, h) 盒内的居中绘制盒（2026-12-26 替换 cover 裁切）。
fn contain_box(x: f32, y: f32, w: f32, h: f32, tex_w: f32, tex_h: f32) -> (f32, f32, f32, f32) {
    if tex_w <= 0.0 || tex_h <= 0.0 || w <= 1.0 || h <= 1.0 {
        return (x, y, w, h);
    }
    let aspect = (tex_w / tex_h).max(0.0001);
    let box_aspect = (w / h).max(0.0001);
    let (iw, ih) = if aspect > box_aspect {
        (w, w / aspect)
    } else {
        (h * aspect, h)
    };
    (x + (w - iw) * 0.5, y + (h - ih) * 0.5, iw, ih)
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn tile_bg(color: Color32, dark: bool) -> Color32 {
    if dark {
        mix(color, Color32::from_rgb(16, 16, 22), 0.66)
    } else {
        mix(color, Color32::WHITE, 0.80)
    }
}

fn tile_fg(color: Color32, dark: bool) -> Color32 {
    if dark {
        mix(color, Color32::WHITE, 0.74)
    } else {
        mix(color, Color32::from_rgb(16, 16, 24), 0.46)
    }
}

fn neutral_tile_bg(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(19, 19, 25)
    } else {
        Color32::from_rgb(238, 240, 246)
    }
}

fn paint_text_block(
    painter: &Painter,
    rect: Rect,
    text: &str,
    font: FontId,
    color: Color32,
    max_rows: usize,
) {
    if rect.width() < 4.0 || rect.height() < 4.0 || text.is_empty() {
        return;
    }
    let mut job = LayoutJob::default();
    job.wrap = TextWrapping {
        max_width: rect.width().max(8.0),
        max_rows: max_rows.max(1),
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    let galley = painter.layout_job(job);
    painter
        .with_clip_rect(rect)
        .galley(rect.left_top(), galley, color);
}

fn adaptive_page_size(list_top: f32, viewport_bottom: f32) -> usize {
    let usable = (viewport_bottom - list_top - FOOTER_H - ROW_STEP).max(ROW_STEP);
    ((usable / ROW_STEP).floor() as usize).max(1)
}

// ───────────────────────────── 行视觉

fn paint_rounded_tex(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    tex: &egui::TextureHandle,
    uv: Rect,
    tint: Color32,
) {
    painter.add(
        RectShape::new(
            rect,
            CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8),
            tint,
            Stroke::NONE,
            StrokeKind::Inside,
        )
        .with_texture(tex.id(), uv),
    );
}

fn paint_centered_text(
    painter: &Painter,
    rect: Rect,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) {
    if text.is_empty() || max_width < 4.0 {
        return;
    }
    let mut job = LayoutJob::default();
    job.wrap = TextWrapping {
        max_width: max_width.max(4.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    job.break_on_newline = false;
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    let galley = painter.layout_job(job);
    let pos = Pos2::new(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    painter.with_clip_rect(rect).galley(pos, galley, color);
}

fn draw_visual(
    painter: &Painter,
    rect: Rect,
    data: &HistRowData,
    thumbs: &ThumbStore,
    file_meta: &mut HashMap<String, FileProbe>,
    pal: &Palette,
    dark: bool,
) {
    let radius = 8.0_f32;
    let border = if dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 32)
    } else {
        Color32::from_rgba_unmultiplied(0, 0, 0, 26)
    };
    let draw_stroke = |painter: &Painter| {
        painter.rect_stroke(
            rect,
            CornerRadius::same(radius as u8),
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
    };
    match data.kind {
        ContentKind::Image => {
            let mut drew = false;
            if let Some(path) = &data.image_path {
                if let Some(ThumbEntry::Ready(tex, dom)) = thumbs.lookup(path) {
                    let size = tex.resolution();
                    let (tw, th) = (size[0] as f32, size[1] as f32);
                    if tw > 0.0 && th > 0.0 {
                        // 等比完整显示（2026-12-26）：主色铺底，宽图不再只看到中间
                        painter.rect_filled(rect, CornerRadius::same(radius as u8), *dom);
                        let (ix, iy, iw, ih) =
                            contain_box(rect.left(), rect.top(), rect.width(), rect.height(), tw, th);
                        let ir = radius.min(iw * 0.5).min(ih * 0.5);
                        paint_rounded_tex(
                            painter,
                            Rect::from_min_size(Pos2::new(ix, iy), Vec2::new(iw, ih)),
                            ir,
                            tex,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                        drew = true;
                    }
                }
            }
            if !drew {
                painter.rect_filled(
                    rect,
                    CornerRadius::same(radius as u8),
                    neutral_tile_bg(dark),
                );
                let status = match data.image_path.as_ref() {
                    None => "无图片".to_string(),
                    Some(path) => match thumbs.lookup(path) {
                        Some(ThumbEntry::Failed(reason)) => reason.clone(),
                        _ => "图片".to_string(),
                    },
                };
                let color = if status.contains("不存在")
                    || status.contains("失败")
                    || status.contains("过大")
                {
                    pal.danger
                } else {
                    pal.muted
                };
                paint_centered_text(
                    painter,
                    rect.shrink(4.0),
                    &status,
                    FontId::proportional(9.5),
                    color,
                    rect.width() - 8.0,
                );
            }
            draw_stroke(painter);
        }
        ContentKind::File => {
            let first_path = data.paths.first().map(String::as_str);
            let first_ext = first_path.map(file_ext_upper).unwrap_or_default();
            let missing = first_path
                .map(|p| !probe_file_cached(file_meta, p).exists)
                .unwrap_or(false);
            let image_thumb = first_path
                .filter(|p| is_image_ext(&file_ext_upper(p)))
                .and_then(|p| thumbs.lookup(p))
                .and_then(|e| match e {
                    ThumbEntry::Ready(tex, dom) => Some((tex, *dom)),
                    _ => None,
                });
            if let Some((tex, dom)) = image_thumb {
                let size = tex.resolution();
                let (tw, th) = (size[0] as f32, size[1] as f32);
                painter.rect_filled(rect, CornerRadius::same(radius as u8), dom);
                if tw > 0.0 && th > 0.0 {
                    let (ix, iy, iw, ih) =
                        contain_box(rect.left(), rect.top(), rect.width(), rect.height(), tw, th);
                    let ir = radius.min(iw * 0.5).min(ih * 0.5);
                    paint_rounded_tex(
                        painter,
                        Rect::from_min_size(Pos2::new(ix, iy), Vec2::new(iw, ih)),
                        ir,
                        tex,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                let badge = if first_ext.is_empty() {
                    "IMG".to_string()
                } else {
                    first_ext.chars().take(4).collect::<String>()
                };
                let badge_rect = Rect::from_min_size(
                    Pos2::new(rect.right() - 28.0, rect.bottom() - 15.0),
                    Vec2::new(23.0, 11.0),
                );
                painter.rect_filled(
                    badge_rect,
                    CornerRadius::same(3),
                    Color32::from_black_alpha(160),
                );
                paint_centered_text(
                    painter,
                    badge_rect,
                    &badge,
                    FontId::proportional(7.5),
                    Color32::WHITE,
                    22.0,
                );
            } else {
                painter.rect_filled(
                    rect,
                    CornerRadius::same(radius as u8),
                    neutral_tile_bg(dark),
                );
                let color = if missing {
                    pal.danger
                } else if first_ext.is_empty() {
                    pal.muted
                } else {
                    ext_color(&first_ext)
                };
                let cw = 30.0_f32;
                let ch = 20.0_f32;
                let back = Rect::from_min_size(
                    Pos2::new(
                        rect.center().x - cw * 0.5 + 4.0,
                        rect.center().y - ch * 0.5 - 5.0,
                    ),
                    Vec2::new(cw, ch),
                );
                let second_color = data
                    .paths
                    .get(1)
                    .map(|p| ext_color(&file_ext_upper(p)))
                    .unwrap_or(pal.muted);
                painter.rect_filled(
                    back,
                    CornerRadius::same(4),
                    tile_bg(second_color, dark).gamma_multiply(0.62),
                );
                let front = Rect::from_min_size(
                    Pos2::new(
                        rect.center().x - cw * 0.5 - 2.0,
                        rect.center().y - ch * 0.5 + 2.0,
                    ),
                    Vec2::new(cw, ch),
                );
                painter.rect_filled(front, CornerRadius::same(4), tile_bg(color, dark));
                let label = if first_ext.is_empty() {
                    "FILE".to_string()
                } else {
                    first_ext.chars().take(4).collect::<String>()
                };
                paint_centered_text(
                    painter,
                    front,
                    &label,
                    FontId::proportional(8.0),
                    tile_fg(color, dark),
                    cw - 4.0,
                );
                if data.paths.len() > 1 {
                    let count = format!("+{}", data.paths.len() - 1);
                    let badge = Rect::from_min_size(
                        Pos2::new(rect.right() - 20.0, rect.top() + 3.0),
                        Vec2::new(17.0, 13.0),
                    );
                    painter.rect_filled(
                        badge,
                        CornerRadius::same(4),
                        Color32::from_rgba_unmultiplied(0, 0, 0, if dark { 150 } else { 110 }),
                    );
                    paint_centered_text(
                        painter,
                        badge,
                        &count,
                        FontId::proportional(8.0),
                        Color32::WHITE,
                        16.0,
                    );
                }
            }
            draw_stroke(painter);
        }
        ContentKind::RichText => {
            let color = kind_color(ContentKind::RichText);
            painter.rect_filled(rect, CornerRadius::same(radius as u8), tile_bg(color, dark));
            paint_centered_text(
                painter,
                rect,
                "B/I",
                FontId::proportional(12.0),
                tile_fg(color, dark),
                rect.width() - 6.0,
            );
            draw_stroke(painter);
        }
        ContentKind::Text => {
            let subtype = detect_subtype(data);
            let color = match subtype {
                TextSubtype::Color => parse_color_value(&data.text)
                    .map(|(c, _)| c)
                    .unwrap_or(kind_color(ContentKind::Text)),
                TextSubtype::Link => Color32::from_rgb(58, 190, 214),
                TextSubtype::Code => Color32::from_rgb(156, 125, 245),
                TextSubtype::Table => Color32::from_rgb(64, 194, 142),
                TextSubtype::Text => kind_color(ContentKind::Text),
            };
            if subtype == TextSubtype::Color {
                painter.rect_filled(rect, CornerRadius::same(radius as u8), color);
            } else {
                painter.rect_filled(rect, CornerRadius::same(radius as u8), tile_bg(color, dark));
                let glyph = match subtype {
                    TextSubtype::Link => "↗",
                    TextSubtype::Code => "{ }",
                    TextSubtype::Table => "CSV",
                    _ => "T",
                };
                paint_centered_text(
                    painter,
                    rect,
                    glyph,
                    FontId::proportional(if glyph.len() > 2 { 9.5 } else { 12.0 }),
                    tile_fg(color, dark),
                    rect.width() - 6.0,
                );
            }
            draw_stroke(painter);
        }
    }
}

// ───────────────────────────── 主绘制入口

/// 内嵌绘制历史管理页。`state` 为插件 `recent` 响应。
pub fn draw_inline(
    ui: &mut egui::Ui,
    state: &Value,
    st: &mut PanelUiState,
    actions: &mut Vec<(String, Value)>,
) {
    let ctx = ui.ctx().clone();
    let dark = ui.visuals().dark_mode;
    let pal = theme::palette(dark);
    let items = state
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let fav_count = state.get("favorites").and_then(Value::as_i64).unwrap_or(0);
    let db_total = state.get("count").and_then(Value::as_i64).unwrap_or(0);
    let groups: Vec<(i64, String)> = state
        .get("groups")
        .and_then(Value::as_array)
        .map(|g| {
            g.iter()
                .map(|x| {
                    (
                        x.get("id").and_then(Value::as_i64).unwrap_or(0),
                        x.get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    let thumb_arc = st.thumb.clone();
    let mut thumbs = thumb_arc.lock().unwrap_or_else(|e| e.into_inner());
    let meta_arc = st.file_meta.clone();
    let mut file_meta = meta_arc.lock().unwrap_or_else(|e| e.into_inner());
    thumbs.poll(&ctx);

    let filter = st.filter;
    let rows: Vec<&Value> = items
        .iter()
        .filter(|item| {
            let kind = item.get("kind").and_then(Value::as_str).unwrap_or("text");
            match filter {
                1 => kind == "text",
                2 => kind == "rich_text",
                3 => kind == "image",
                4 => kind == "file",
                _ => true,
            }
        })
        .collect();

    let total_rows = rows.len();
    let mut delete_id: Option<i64> = None;
    let mut clear_all = false;
    let mut next_page: Option<usize> = None;

    // ── 页头：标题 + 数量 + 全部清除（二次确认），与「翻译历史」一致
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("剪贴板历史").strong().color(pal.text));
        ui.label(
            egui::RichText::new(format!("最近 {} 条", total_rows))
                .small()
                .color(pal.muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if db_total > 0 || !items.is_empty() {
                let label = if st.confirm_clear {
                    "确认清除"
                } else {
                    "全部清除"
                };
                if ui
                    .add(
                        zephin_ui::widgets::SoftButton::danger(label)
                            .small()
                            .min_size(Vec2::new(74.0, 24.0)),
                    )
                    .clicked()
                {
                    if st.confirm_clear {
                        clear_all = true;
                    } else {
                        st.confirm_clear = true;
                    }
                }
            }
        });
    });
    ui.add_space(4.0);

    // ── 搜索 + 收藏开关
    ui.horizontal(|ui| {
        let search_w = (ui.available_width() - 150.0).max(120.0);
        let search = ui.add_sized(
            [search_w, 28.0],
            egui::TextEdit::singleline(&mut st.query)
                .hint_text("搜索历史内容…")
                .font(FontId::proportional(13.0)),
        );
        if search.changed() {
            st.page = 0;
            st.confirm_clear = false;
            actions.push(("recent".into(), st.request_params(1000)));
        }
        if ui
            .selectable_label(st.favorites_only, format!("★ 收藏 {fav_count}"))
            .clicked()
        {
            st.favorites_only = !st.favorites_only;
            st.page = 0;
            st.confirm_clear = false;
            actions.push(("recent".into(), st.request_params(1000)));
        }
    });
    ui.add_space(2.0);

    // ── 类型筛选 + 分组 chips
    ui.horizontal_wrapped(|ui| {
        for (idx, label) in [
            (0u8, "全部"),
            (1, "文本"),
            (2, "富文本"),
            (3, "图片"),
            (4, "文件"),
        ] {
            if ui.selectable_label(st.filter == idx, label).clicked() && st.filter != idx {
                st.filter = idx;
                st.page = 0;
                st.confirm_clear = false;
                actions.push(("recent".into(), st.request_params(1000)));
            }
        }
        ui.separator();
        for (gid, name) in &groups {
            if ui
                .selectable_label(st.group_id == Some(*gid), name)
                .clicked()
            {
                st.group_id = if st.group_id == Some(*gid) {
                    None
                } else {
                    Some(*gid)
                };
                st.page = 0;
                st.confirm_clear = false;
                actions.push(("recent".into(), st.request_params(1000)));
            }
        }
    });
    ui.add_space(6.0);

    // ── 多选操作条
    if !st.selection.is_empty() {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("已选 {} 条", st.selection.len())).color(pal.accent),
            );
            if ui.button("合并复制").clicked() {
                actions.push((
                    "merge_copy".into(),
                    json!({ "ids": st.selection.clone() }),
                ));
                st.selection.clear();
            }
            if ui.button("取消选择").clicked() {
                st.selection.clear();
            }
            if ui.button("移到收藏").clicked() {
                for id in st.selection.clone() {
                    actions.push(("favorite".into(), json!({ "id": id })));
                }
                st.selection.clear();
            }
            if ui.button("删除所选").clicked() {
                for id in st.selection.clone() {
                    actions.push(("delete".into(), json!({ "id": id })));
                }
                st.selection.clear();
            }
        });
        ui.add_space(4.0);
    }

    // ── 自适应每页行数（复刻翻译历史的分页口径：从列表顶部到视口底部，扣掉分页栏并预留一行）
    let list_top = ui.cursor().top();
    let viewport_bottom = ctx.content_rect().bottom() - 24.0 - 16.0;
    let page_size = adaptive_page_size(list_top, viewport_bottom);
    let page_count = if total_rows == 0 {
        1
    } else {
        total_rows.div_ceil(page_size)
    };
    if st.page >= page_count {
        st.page = page_count - 1;
    }
    let page = st.page;

    if total_rows == 0 {
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(if db_total == 0 && items.is_empty() {
                "暂无剪贴板记录"
            } else {
                "没有匹配的记录"
            })
            .small()
            .color(pal.muted),
        );
    } else {
        let start = page * page_size;
        let end = (start + page_size).min(total_rows);
        let page_rows: Vec<HistRowData> = rows[start..end]
            .iter()
            .map(|v| HistRowData::from_value(v))
            .collect();
        // 预请求可见页的缩略图
        for data in &page_rows {
            match data.kind {
                ContentKind::Image => {
                    if let Some(path) = &data.image_path {
                        thumbs.request(&ctx, path);
                    }
                }
                ContentKind::File => {
                    if let Some(first) = data.paths.first() {
                        if is_image_ext(&file_ext_upper(first)) {
                            thumbs.request(&ctx, first);
                        }
                    }
                }
                _ => {}
            }
        }

        for data in &page_rows {
            let selected = st.selection.contains(&data.id);
            let row = draw_history_row(
                ui,
                data,
                selected,
                &pal,
                dark,
                &thumbs,
                &mut file_meta,
            );
            let action_clicked = row.star.clicked()
                || row.copy.clicked()
                || row.delete.clicked()
                || row.open_folder.as_ref().map(|r| r.clicked()).unwrap_or(false)
                || row.ocr.as_ref().map(|r| r.clicked()).unwrap_or(false);
            if row.row.clicked() && !action_clicked {
                if st.selection.contains(&data.id) {
                    st.selection.retain(|x| *x != data.id);
                } else {
                    st.selection.push(data.id);
                }
            }
            if row.star.clicked() {
                actions.push(("favorite".into(), json!({ "id": data.id })));
            }
            if row.copy.clicked() {
                actions.push(("copy".into(), json!({ "id": data.id })));
            }
            if let Some(open_folder) = &row.open_folder {
                if open_folder.clicked() {
                    actions.push(("reveal".into(), json!({ "id": data.id })));
                }
            }
            if let Some(ocr) = &row.ocr {
                if ocr.clicked() {
                    actions.push((
                        "ocr".into(),
                        json!({ "id": data.id, "copy_result": true }),
                    ));
                }
            }
            if row.delete.clicked() {
                delete_id = Some(data.id);
            }
            ui.add_space(ROW_GAP);
        }

        ui.add_space(2.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    page > 0,
                    zephin_ui::widgets::SoftButton::new("上一页")
                        .small()
                        .min_size(Vec2::new(62.0, 24.0)),
                )
                .clicked()
            {
                next_page = Some(page.saturating_sub(1));
            }
            ui.label(
                egui::RichText::new(format!(
                    "第 {}/{} 页 · 共 {} 条",
                    page + 1,
                    page_count,
                    total_rows
                ))
                .small()
                .color(pal.muted),
            );
            if ui
                .add_enabled(
                    page + 1 < page_count,
                    zephin_ui::widgets::SoftButton::new("下一页")
                        .small()
                        .min_size(Vec2::new(62.0, 24.0)),
                )
                .clicked()
            {
                next_page = Some(page + 1);
            }
        });
    }

    if let Some(id) = delete_id {
        actions.push(("delete".into(), json!({ "id": id })));
        st.selection.retain(|x| *x != id);
        st.confirm_clear = false;
    }
    if clear_all {
        actions.push(("clear".into(), json!({})));
        st.selection.clear();
        st.page = 0;
        st.confirm_clear = false;
    }
    if let Some(p) = next_page {
        st.page = p.min(page_count.saturating_sub(1));
    }
}

struct RowResponses {
    row: egui::Response,
    star: egui::Response,
    copy: egui::Response,
    open_folder: Option<egui::Response>,
    ocr: Option<egui::Response>,
    delete: egui::Response,
}

fn draw_small_button(
    ui: &mut egui::Ui,
    rect: Rect,
    label: &str,
    color: Color32,
    id: egui::Id,
) -> egui::Response {
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let painter = ui.painter_at(rect);
    let bg = if resp.hovered() {
        color.gamma_multiply(0.85)
    } else {
        color.gamma_multiply(0.55)
    };
    painter.rect_filled(rect, CornerRadius::same(6), bg);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(11.5),
        Color32::WHITE,
    );
    resp
}

fn draw_history_row(
    ui: &mut egui::Ui,
    data: &HistRowData,
    selected: bool,
    pal: &Palette,
    dark: bool,
    thumbs: &ThumbStore,
    file_meta: &mut HashMap<String, FileProbe>,
) -> RowResponses {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ROW_H), Sense::click());
    let hovered = resp.hovered();
    let row_resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(
            rect,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(
                pal.accent.r(),
                pal.accent.g(),
                pal.accent.b(),
                if dark { 42 } else { 28 },
            ),
        );
        painter.rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, pal.accent.gamma_multiply(0.55)),
            StrokeKind::Inside,
        );
    } else if hovered {
        painter.rect_filled(rect, CornerRadius::same(8), pal.card_hover.gamma_multiply(0.55));
    } else {
        painter.rect_filled(rect, CornerRadius::same(8), pal.row_alt);
    }

    // 右侧动作区
    let btn_h = 24.0_f32;
    let gap = 6.0_f32;
    let y = rect.center().y - btn_h * 0.5;
    let mut x = rect.right() - 10.0;
    let del_rect = Rect::from_min_size(Pos2::new(x - 28.0, y), Vec2::new(28.0, btn_h));
    x -= 28.0 + gap;
    let has_ocr = data.kind == ContentKind::Image;
    let ocr_rect = if has_ocr {
        let r = Rect::from_min_size(Pos2::new(x - 42.0, y), Vec2::new(42.0, btn_h));
        x -= 42.0 + gap;
        Some(r)
    } else {
        None
    };
    // 文件条目 / 已落盘的图片条目：打开所在文件夹（explorer /select 定位）
    let can_reveal = match data.kind {
        ContentKind::File => !data.paths.is_empty(),
        ContentKind::Image => data
            .image_path
            .as_ref()
            .is_some_and(|p| std::path::Path::new(p).exists()),
        _ => false,
    };
    let open_folder_rect = if can_reveal {
        let r = Rect::from_min_size(Pos2::new(x - 64.0, y), Vec2::new(64.0, btn_h));
        x -= 64.0 + gap;
        Some(r)
    } else {
        None
    };
    let copy_rect = Rect::from_min_size(Pos2::new(x - 50.0, y), Vec2::new(50.0, btn_h));
    x -= 50.0 + gap;
    let star_rect = Rect::from_min_size(Pos2::new(x - 24.0, y), Vec2::new(24.0, btn_h));
    x -= 24.0;
    let content_right = x - 8.0;

    // 左侧视觉 + 右侧预览
    let vis_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 10.0 + 26.0, rect.center().y),
        Vec2::new(52.0, 52.0),
    );
    draw_visual(&painter, vis_rect, data, thumbs, file_meta, pal, dark);

    let content_left = vis_rect.right() + 12.0;
    let meta_h = 13.0_f32;
    let meta_y = rect.bottom() - 7.0 - meta_h;
    let content_rect = Rect::from_min_max(
        Pos2::new(content_left, rect.top() + 8.0),
        Pos2::new(content_right, meta_y - 2.0),
    );

    if content_rect.width() > 20.0 {
        let body = content_rect;
        match data.kind {
            ContentKind::Image => {
                let mut line1 = if data.image_w > 0 && data.image_h > 0 {
                    format!("图片 · {} × {}", data.image_w, data.image_h)
                } else {
                    "图片".to_string()
                };
                let status: String;
                let mut status_danger = false;
                match data.image_path.as_ref() {
                    None => {
                        status = "无图片文件（未保存）".into();
                    }
                    Some(path) => {
                        let probe = probe_file_cached(file_meta, path);
                        if !probe.exists {
                            status = "图片文件不存在".into();
                            status_danger = true;
                        } else {
                            line1.push_str(&format!(" · {}", format_file_size(probe.len)));
                            match thumbs.lookup(path) {
                                Some(ThumbEntry::Failed(reason)) => {
                                    status = reason.clone();
                                    status_danger = true;
                                }
                                Some(ThumbEntry::Ready(_, _)) => status = "PNG 图片".into(),
                                None => status = "正在加载缩略图…".into(),
                            }
                        }
                    }
                }
                paint_text_block(
                    &painter,
                    Rect::from_min_size(body.min, Vec2::new(body.width(), 19.0)),
                    &line1,
                    FontId::proportional(13.0),
                    pal.text,
                    1,
                );
                paint_text_block(
                    &painter,
                    Rect::from_min_size(
                        Pos2::new(body.left(), body.top() + 21.0),
                        Vec2::new(body.width(), 16.0),
                    ),
                    &status,
                    FontId::proportional(10.5),
                    if status_danger { pal.danger } else { pal.muted },
                    1,
                );
            }
            ContentKind::File => {
                if data.paths.is_empty() {
                    paint_text_block(
                        &painter,
                        body,
                        "无文件信息",
                        FontId::proportional(12.5),
                        pal.muted,
                        1,
                    );
                } else {
                    let first = &data.paths[0];
                    let first_name = file_name_of(first);
                    let ext = file_ext_upper(first);
                    let probe = probe_file_cached(file_meta, first);
                    let mut line1 = first_name;
                    if data.paths.len() > 1 {
                        line1.push_str(&format!(" 等 {} 个文件", data.paths.len()));
                    }
                    let (line1_color, suffix) = if !probe.exists {
                        (pal.danger, "  · 文件不存在".to_string())
                    } else if probe.is_dir {
                        (pal.text, "  · 文件夹".to_string())
                    } else if ext.is_empty() {
                        (pal.text, format!("  · {}", format_file_size(probe.len)))
                    } else {
                        (
                            pal.text,
                            format!("  · {} · {}", ext, format_file_size(probe.len)),
                        )
                    };
                    if !suffix.is_empty() {
                        line1.push_str(&suffix);
                    }
                    paint_text_block(
                        &painter,
                        Rect::from_min_size(body.min, Vec2::new(body.width(), 18.0)),
                        &line1,
                        FontId::proportional(12.5),
                        line1_color,
                        1,
                    );
                    paint_text_block(
                        &painter,
                        Rect::from_min_size(
                            Pos2::new(body.left(), body.top() + 19.0),
                            Vec2::new(body.width(), 15.0),
                        ),
                        first,
                        FontId::proportional(10.5),
                        if probe.exists { pal.muted } else { pal.danger },
                        1,
                    );
                    if data.paths.len() > 1 && body.height() >= 46.0 {
                        let rest = data
                            .paths
                            .iter()
                            .skip(1)
                            .take(3)
                            .map(|p| file_name_of(p))
                            .collect::<Vec<_>>()
                            .join("、");
                        let text = format!("另有 {} 个文件：{}", data.paths.len() - 1, rest);
                        paint_text_block(
                            &painter,
                            Rect::from_min_size(
                                Pos2::new(body.left(), body.top() + 35.0),
                                Vec2::new(body.width(), 14.0),
                            ),
                            &text,
                            FontId::proportional(10.5),
                            pal.muted,
                            1,
                        );
                    }
                }
            }
            _ => {
                let preview = if data.text.trim().is_empty() {
                    data.preview.trim().to_string()
                } else {
                    data.text.trim().to_string()
                };
                paint_text_block(
                    &painter,
                    body,
                    &preview,
                    FontId::proportional(12.5),
                    pal.text,
                    3,
                );
            }
        }
    }

    // 底部元信息
    let mut meta_parts = vec![kind_label(data.kind).to_string()];
    meta_parts.push(pretty_source(&data.source));
    let time = relative_time(data.created_at);
    if !time.is_empty() {
        meta_parts.push(time);
    }
    if matches!(data.kind, ContentKind::Text | ContentKind::RichText) && data.char_count > 0 {
        meta_parts.push(format!("{} 字", data.char_count));
    } else if data.kind == ContentKind::File && !data.paths.is_empty() {
        meta_parts.push(format!("{} 个文件", data.paths.len()));
    }
    let meta_rect = Rect::from_min_max(
        Pos2::new(content_left, meta_y),
        Pos2::new(content_right, meta_y + meta_h),
    );
    paint_text_block(
        &painter,
        meta_rect,
        &meta_parts.join(" · "),
        FontId::proportional(10.5),
        pal.muted,
        1,
    );

    // 动作按钮
    let star_color = if data.favorite {
        Color32::from_rgb(255, 190, 60)
    } else {
        pal.muted.gamma_multiply(0.65)
    };
    painter.text(
        star_rect.center(),
        Align2::CENTER_CENTER,
        if data.favorite { "★" } else { "☆" },
        FontId::proportional(15.0),
        star_color,
    );
    let star = ui
        .interact(
            star_rect,
            egui::Id::unique(("clip_hist_star", data.id)),
            Sense::click(),
        )
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(if data.favorite { "取消收藏" } else { "收藏" });
    let copy = draw_small_button(
        ui,
        copy_rect,
        "复制",
        pal.accent,
        egui::Id::unique(("clip_hist_copy", data.id)),
    )
    .on_hover_text("复制到剪贴板（Ctrl+V 粘贴）");
    let open_folder = open_folder_rect.map(|r| {
        draw_small_button(
            ui,
            r,
            "打开位置",
            Color32::from_rgb(80, 148, 214),
            egui::Id::unique(("clip_hist_open", data.id)),
        )
        .on_hover_text(if data.kind == ContentKind::Image {
            "打开图片所在文件夹并定位"
        } else {
            "打开文件所在文件夹并定位"
        })
    });
    let ocr = ocr_rect.map(|r| {
        draw_small_button(
            ui,
            r,
            "OCR",
            Color32::from_rgb(66, 180, 130),
            egui::Id::unique(("clip_hist_ocr", data.id)),
        )
        .on_hover_text("识别图片文字并复制")
    });
    let delete = draw_small_button(
        ui,
        del_rect,
        "✕",
        pal.danger,
        egui::Id::unique(("clip_hist_del", data.id)),
    )
    .on_hover_text("删除此条");
    RowResponses {
        row: row_resp,
        star,
        copy,
        open_folder,
        ocr,
        delete,
    }
}

/// 文本行数限制辅助（列表展示最多两行）。
pub fn clamp_two_lines(text: &str) -> String {
    text.lines()
        .take(2)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_from(kind: &str, text: &str, paths: Vec<&str>) -> HistRowData {
        HistRowData {
            id: 1,
            kind: ContentKind::parse(kind),
            preview: String::new(),
            text: text.to_string(),
            source: "chrome.exe".into(),
            created_at: crate::models::now_ms(),
            favorite: false,
            image_path: None,
            image_w: 0,
            image_h: 0,
            char_count: text.chars().count() as i64,
            paths: paths.into_iter().map(String::from).collect(),
        }
    }

    #[test]
    fn detects_text_preview_subtypes() {
        assert_eq!(
            detect_subtype(&row_from("text", "#ff3b52", vec![])),
            TextSubtype::Color
        );
        for color in ["rgb(255, 59, 82)", "rgba(10, 20, 30, 0.5)", "hsl(120 100% 50%)", "0x56BEFF"] {
            assert_eq!(
                detect_subtype(&row_from("text", color, vec![])),
                TextSubtype::Color,
                "color={color}"
            );
        }
        assert_eq!(
            detect_subtype(&row_from("text", "https://example.com/a", vec![])),
            TextSubtype::Link
        );
        assert_eq!(
            detect_subtype(&row_from("text", "a\tb\tc\n1\t2\t3", vec![])),
            TextSubtype::Table
        );
        assert_eq!(
            detect_subtype(&row_from("text", "fn main() {\n    let x = 1;\n}", vec![])),
            TextSubtype::Code
        );
        assert_eq!(
            detect_subtype(&row_from("text", "普通文本", vec![])),
            TextSubtype::Text
        );
    }

    #[test]
    fn parses_row_paths_and_image_fields() {
        let v = json!({
            "id": 9,
            "kind": "file",
            "preview": "a.pdf、b.png",
            "image_w": 100,
            "image_h": 40,
            "source_app": "explorer.exe",
            "paths": ["C:/a.pdf", "C:/b.png"],
            "char_count": 0
        });
        let row = HistRowData::from_value(&v);
        assert_eq!(row.id, 9);
        assert_eq!(row.kind, ContentKind::File);
        assert_eq!(row.image_w, 100);
        assert_eq!(row.paths, vec!["C:/a.pdf", "C:/b.png"]);
        assert_eq!(file_name_of("C:/a.pdf"), "a.pdf");
        assert_eq!(file_ext_upper("C:/a.pdf"), "PDF");
        assert!(is_image_ext("png"));
        assert_eq!(format_file_size(1536), "1.5 KB");
    }

    #[test]
    fn adaptive_page_size_fills_viewport_with_one_row_reserve() {
        // 列表顶 200、视口底 800：可用 800-200-34-88=478 -> 478/88 = 5 行
        assert_eq!(adaptive_page_size(200.0, 800.0), 5);
        // 视口很矮时至少 1 行
        assert_eq!(adaptive_page_size(790.0, 800.0), 1);
        // 高度变化时页大小随之变化
        assert!(adaptive_page_size(100.0, 900.0) > adaptive_page_size(100.0, 600.0));
    }

    #[test]
    fn pagination_state_clamps_on_shrink_and_filters() {
        let ctx = egui::Context::default();
        let mut st = PanelUiState::default();
        let mut actions = Vec::new();
        let state = json!({
            "items": [
                {"id": 1, "kind": "text", "text": "hello", "preview": "hello", "source_app": "a.exe", "created_at": 1},
                {"id": 2, "kind": "image", "preview": "图片 10×10", "image_w": 10, "image_h": 10, "source_app": "b.exe", "created_at": 2},
                {"id": 3, "kind": "file", "preview": "x.pdf", "paths": ["C:/tmp/x.pdf"], "source_app": "c.exe", "created_at": 3},
                {"id": 4, "kind": "rich_text", "text": "<b>bold</b>", "preview": "bold", "source_app": "d.exe", "created_at": 4}
            ],
            "count": 4,
            "favorites": 0,
            "groups": []
        });
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 720.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw.clone(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                draw_inline(ui, &state, &mut st, &mut actions);
            });
        });
        out.textures_delta.clear();
        assert_eq!(st.page, 0);
        // 过滤到图片后不应崩溃，页面自动收敛
        st.filter = 3;
        st.page = 5;
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                draw_inline(ui, &state, &mut st, &mut actions);
            });
        });
        out.textures_delta.clear();
        assert_eq!(st.page, 0);
    }
}
