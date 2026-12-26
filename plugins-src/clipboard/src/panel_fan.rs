//! 快捷粘贴面板（`--panel --port N --data-dir <dir>`）：扇形滚轮选择器。
//!
//! 视觉/交互复刻自设计稿 Clipboard Fan Panel，并改用 Zephin 自身主题色板：
//! - 全屏透明覆盖层，扇面原点跟随光标；右侧空间不足自动向左展开；
//! - 6 张短条卡片绕原点放射，滚轮/方向键驱动欠阻尼弹簧切换（上 3 / 中 1 / 下 3）；
//! - 选中卡展开为富内容卡：图片缩略图、文件堆叠与文件信息、代码/表格/链接/颜色等预览，
//!   图片/文件预览口径参考上游 QuickClipboard（尺寸、文件列表、缺失状态、多文件计数）；
//! - 空格/回车/点击选中卡：先隐藏窗口把前台还给目标程序，再调用后台 Worker 粘贴并置顶为第 1 条；
//! - Esc / 点击空白：关闭面板。

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui::epaint::{RectShape, TextShape};
use eframe::egui::text::{LayoutJob, TextFormat, TextWrapping};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Painter, Pos2, Rect,
    Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2, ViewportCommand,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::{Value, json};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, SetWindowRgn};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, SetForegroundWindow,
    SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx, MSG, MSLLHOOKSTRUCT,
    SW_HIDE, WH_MOUSE_LL, WM_MOUSEWHEEL,
};

use zephin_ui::theme::{self, Palette};
use zephin_clipboard_ui::color_parse::parse_color_value;

use crate::models::ContentKind;

// ── 扇形几何常量（对齐设计稿）
const COMPACT_W: f32 = 164.0;
const COMPACT_H: f32 = 34.0;
/// 默认展开卡尺寸（Link / File 等沿用设计稿原值；各类型的分档见 `card_metrics`）
const ACTIVE_W: f32 = 354.0;
const ACTIVE_H: f32 = 118.0;
/// 展开卡/预览卡的尺寸上界。窗口包络矩形按这个最大档固定覆盖，
/// 切类型/预览展开全程不重调 SetWindowRgn（防撕裂铁律，见 fan_envelope 注释）。
const MAX_EXPANDED_W: f32 = 430.0;
const MAX_EXPANDED_H: f32 = 200.0;
const MAX_PREVIEW_W: f32 = 460.0;
const MAX_PREVIEW_H: f32 = 310.0;
/// dwell 预览：选中停稳超过该时长自动原位放大成大预览卡（2026-12-26 用户定）
const DWELL_DELAY_SECS: f64 = 2.5;
/// 预览展开时相邻紧凑条沿角度让位的度数
const YIELD_DEG: f32 = 7.0;
const PER_ANGLE_DEG: f32 = 19.5;
const RADIUS_BASE: f32 = 18.0;
const RADIUS_STEP: f32 = 3.2;
const ACTIVE_LIFT: f32 = 14.0;
const SHOW_RANGE: f32 = 3.82;
/// 展开方向翻转阈值（预览卡最大 460 宽 + 半径 + 留白）
const REACH: f32 = 500.0;
const OPEN_ANIM: f32 = 0.16;
/// 面板原点跟随光标的时间常数（越大越快，1/34 ≈ 29ms）
const FOLLOW_RATE: f32 = 34.0;

// ───────────────────────────── IPC 客户端

fn ipc_request(port: u16, method: &str, params: Value) -> Result<Value, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("连接后台失败: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| format!("设置超时失败: {e}"))?;
    let req = json!({ "method": method, "params": params });
    writeln!(stream, "{req}").map_err(|e| format!("发送请求失败: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("读取响应失败: {e}"))?;
    serde_json::from_str(line.trim()).map_err(|e| format!("解析响应失败: {e}"))
}

// ───────────────────────────── 全局滚轮钩子

/// 面板打开期间用低级鼠标钩子接管滚轮：即使因为窗口区域收窄、光标在轮盘外，
/// 或者光标正在快速移动，滚轮也能被面板收到，并且不会滚动到下面的窗口。
static WHEEL_EVENTS: Mutex<Vec<f32>> = Mutex::new(Vec::new());
static WHEEL_HOOK_STARTED: AtomicBool = AtomicBool::new(false);

fn start_wheel_hook() {
    if WHEEL_HOOK_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("clipboard-wheel-hook".into())
        .spawn(|| unsafe {
            let Ok(hmod) = GetModuleHandleW(None) else {
                return;
            };
            let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(wheel_hook_proc), Some(hmod.into()), 0)
            else {
                return;
            };
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnhookWindowsHookEx(hook);
        });
}

unsafe extern "system" fn wheel_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 && wparam.0 as u32 == WM_MOUSEWHEEL {
            let info = *(lparam.0 as *const MSLLHOOKSTRUCT);
            let delta = ((info.mouseData >> 16) & 0xFFFF) as u16 as i16;
            if delta != 0 {
                if let Ok(mut queue) = WHEEL_EVENTS.lock() {
                    queue.push(delta as f32);
                }
            }
            return LRESULT(1);
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

fn drain_wheel_events() -> Vec<f32> {
    WHEEL_EVENTS
        .lock()
        .map(|mut queue| std::mem::take(&mut *queue))
        .unwrap_or_default()
}

/// 时间步进的欠阻尼弹簧（不依赖刷新率，60/120/144Hz 手感一致）。
fn scroll_spring_step(pos: &mut f32, vel: &mut f32, target: f32, dt: f32) -> bool {
    let dt = dt.clamp(0.0005, 0.05);
    let steps = ((dt / 0.004).ceil() as usize).max(1);
    let h = dt / steps as f32;
    const K: f32 = 360.0;
    const C: f32 = 30.0;
    for _ in 0..steps {
        let accel = (target - *pos) * K - *vel * C;
        *vel += accel * h;
        *pos += *vel * h;
    }
    (*pos - target).abs() < 0.0008 && vel.abs() < 0.002
}

// ───────────────────────────── 数据

#[derive(Debug, Clone)]
struct ClipRow {
    id: i64,
    kind: ContentKind,
    preview: String,
    full_text: String,
    source_app: String,
    created_at: i64,
    favorite: bool,
    image_path: Option<String>,
    image_w: i64,
    image_h: i64,
    char_count: i64,
    paths: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextSubtype {
    Text,
    Rich,
    Link,
    Color,
    Code,
    /// JSON（整段文本能被 serde_json 解析才判定，展开卡/预览美化缩进展示）
    Json,
    /// Markdown（标题/代码围栏/列表等结构线索；本轮只做识别与排版，不做真渲染）
    Markdown,
    Table,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileProbe {
    exists: bool,
    is_dir: bool,
    len: u64,
}

#[derive(Clone)]
enum ThumbState {
    Loading,
    /// 纹理 + 主色（等比缩放留白底色）
    Ready(TextureHandle, Color32),
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineTone {
    Normal,
    Muted,
    Danger,
    Accent,
}

#[derive(Debug, Clone)]
struct CardLine {
    text: String,
    tone: LineTone,
}

#[derive(Debug, Clone)]
struct CardText {
    title: String,
    lines: Vec<CardLine>,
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
    let name = lower.strip_suffix(".exe").unwrap_or(&lower);
    if name.is_empty() {
        "剪贴板".into()
    } else {
        name.to_string()
    }
}

fn meta_line(row: &ClipRow) -> String {
    let mut parts: Vec<String> = Vec::new();
    let src = pretty_source(&row.source_app);
    if !src.is_empty() {
        parts.push(src);
    }
    let time = relative_time(row.created_at);
    if !time.is_empty() {
        parts.push(time);
    }
    if matches!(row.kind, ContentKind::Text | ContentKind::RichText) && row.char_count > 0 {
        parts.push(format!("{} 字", row.char_count));
    }
    if row.favorite {
        parts.push("★ 收藏".into());
    }
    if parts.is_empty() {
        "剪贴板".into()
    } else {
        parts.join(" · ")
    }
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn non_empty_lines(text: &str, max: usize) -> Vec<String> {
    text.lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .take(max)
        .collect()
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

/// 「可解码图片」扩展名（决定是否请求缩略图）。清单必须与 Cargo.toml 里
/// image crate 启用的解码特性一致；SVG/AVIF/HEIC 等 image 解不了的
/// 不进这里（否则白读一次文件必然失败），展示样式见 `ext_color`/`file_badge_meta`。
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

fn extract_domain(url: &str) -> Option<String> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    if host.is_empty() {
        return None;
    }
    let host = host.strip_prefix("www.").unwrap_or(host);
    Some(host.to_string())
}

/// 代码判定改为评分制（2026-12-26）：旧实现"含 return / => 等任一关键词即代码"，
/// 普通散文带一个 return 就被误判。现在需要结构信号（行尾标点 / 缩进 / 关键词种类）同时命中。
fn looks_like_code(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    let lines: Vec<&str> = t.lines().filter(|l| !l.trim().is_empty()).collect();
    let n = lines.len().max(1) as f32;
    // 单行：只认强信号（完整的语句形态）
    if lines.len() == 1 {
        let s = lines[0];
        if s.len() > 400 {
            return false;
        }
        const STRONG: &[&str] = &[
            "fn ", "def ", "class ", "function ", "#include", "console.log", "printf(",
            "println!", "SELECT ", "=>", "::", "->", ");", "();", "\");",
        ];
        if STRONG.iter().any(|k| s.contains(k)) {
            return true;
        }
        // JSON 解析失败的花括号包裹（{not json} 这类）仍按代码展示
        return (s.starts_with('{') && s.ends_with('}'))
            || (s.starts_with('[') && s.ends_with(']'));
    }
    let mut score = 0_i32;
    // 行尾代码标点（; { } 或 K&R 花括号）
    let punct = lines
        .iter()
        .filter(|l| {
            let s = l.trim_end();
            s.ends_with(';') || s.ends_with('{') || s.ends_with('}')
        })
        .count();
    if punct as f32 / n >= 0.34 {
        score += 2;
    }
    // 统一缩进
    let indented = lines
        .iter()
        .filter(|l| l.starts_with("  ") || l.starts_with('\t'))
        .count();
    if indented >= 2 && indented as f32 / n >= 0.25 {
        score += 1;
    }
    // 关键词种类数
    const KW: &[&str] = &[
        "fn ", "def ", "class ", "func ", "function ", "import ", "package ", "const ",
        "let ", "var ", "public ", "private ", "static ", "void ", "#include", "using ",
        "SELECT ", "console.log", "printf(", "println!", "elif", "endif", "=>", "->",
        "::", "&&", "||", "==", "!=", "+=",
    ];
    let kw_hits = KW.iter().filter(|k| t.contains(**k)).count();
    if kw_hits >= 3 {
        score += 2;
    } else if kw_hits >= 1 && (punct >= 2 || indented >= 2) {
        score += 1;
    }
    // 整体花括号/方括号包裹（JSON 已在更早分支解析判定）
    if (t.starts_with('{') && t.ends_with('}'))
        || (t.starts_with('[') && t.ends_with(']'))
    {
        score += 1;
    }
    score >= 3
}

/// Markdown 结构线索：ATX 标题、代码围栏、列表项 + 链接/强调组合。
fn looks_like_markdown(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    let mut fence = false;
    let mut heading = 0_usize;
    let mut list_item = 0_usize;
    let mut link = 0_usize;
    for line in t.lines() {
        let l = line.trim_start();
        if l.starts_with("```") {
            fence = true;
        }
        if l.starts_with("# ") || l.starts_with("## ") || l.starts_with("### ") {
            heading += 1;
        }
        if l.starts_with("- ") || l.starts_with("* ") || l.starts_with("+ ") {
            list_item += 1;
        }
        if l.contains("](") {
            link += 1;
        }
    }
    heading >= 1 || fence || (list_item >= 2 && (link >= 1 || heading >= 1))
}

/// JSON 判定：整段能被 serde_json 解析才认（128KB 上限防大负载卡判定）。
fn json_parse_ok(text: &str) -> bool {
    let t = text.trim();
    if !(t.starts_with('{') || t.starts_with('[')) || t.len() > 128 * 1024 {
        return false;
    }
    serde_json::from_str::<Value>(t).is_ok()
}

/// JSON 卡展示文本：美化缩进（一次性计算后按 id 缓存，见 FanPanelApp.json_cache）。
fn json_display_text(row: &ClipRow) -> String {
    let t = row.full_text.trim();
    match serde_json::from_str::<Value>(t) {
        Ok(v) => serde_json::to_string_pretty(&v).unwrap_or_else(|_| t.to_string()),
        Err(_) => t.to_string(),
    }
}

/// 无文件名时的语言猜测（只做提示性高亮，猜不中回落纯文本单色）。
fn guess_syntax_name(text: &str) -> &'static str {
    let t = text.trim_start();
    if t.starts_with("<!DOCTYPE") || t.starts_with("<html") {
        return "HTML";
    }
    if t.starts_with("<?xml") {
        return "XML";
    }
    let has = |n: &str| t.contains(n);
    if has("fn ") && (has("let ") || has("impl ") || has("->")) {
        return "Rust";
    }
    if (has("def ") || has("self.")) && (has(":\n") || has("):") || has(":")) && !has(";") {
        return "Python";
    }
    if (has("const ") || has("let ")) && (has("=>") || has("function") || has("async ")) {
        return "JavaScript";
    }
    if has("public ") && (has("class ") || has("void ")) {
        return "Java";
    }
    if has("#include") || has("std::") {
        return "C++";
    }
    if (has("SELECT ") || has("select ")) && (has(" FROM ") || has(" from ")) {
        return "SQL";
    }
    "Plain Text"
}

fn detect_subtype(row: &ClipRow) -> TextSubtype {
    if row.kind == ContentKind::RichText {
        return TextSubtype::Rich;
    }
    if row.kind != ContentKind::Text {
        return TextSubtype::Text;
    }
    let text = row.full_text.trim();
    if text.is_empty() {
        return TextSubtype::Text;
    }
    if parse_color_value(text).is_some() {
        return TextSubtype::Color;
    }
    if !text.contains('\n')
        && (text.starts_with("http://") || text.starts_with("https://"))
    {
        return TextSubtype::Link;
    }
    if json_parse_ok(text) {
        return TextSubtype::Json;
    }
    if looks_like_markdown(text) {
        return TextSubtype::Markdown;
    }
    let lines = non_empty_lines(text, 8);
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
    if looks_like_code(text) {
        return TextSubtype::Code;
    }
    TextSubtype::Text
}

/// 解析 tab/逗号分隔表格，max_rows 为含表头的最大行数。
fn parse_table(text: &str, max_rows: usize) -> (Vec<String>, Vec<Vec<String>>) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let sep = if line.contains('\t') { '\t' } else { ',' };
        let cells: Vec<String> = line
            .split(sep)
            .map(|c| c.trim().trim_matches('"').to_string())
            .collect();
        if cells.len() >= 2 {
            rows.push(cells);
        }
        if rows.len() >= max_rows.max(1) {
            break;
        }
    }
    if rows.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let headers = rows.remove(0);
    (headers, rows)
}

/// 行数上限放宽到 6（2026-12-26 适配重做）：实际绘制时按卡片高度裁掉放不下的行，
/// 文本列高度由 CardMetrics 分档决定，不再全局硬顶 3 行。
fn finish_card(title: String, mut lines: Vec<CardLine>) -> CardText {
    lines.truncate(6);
    CardText {
        title: single_line(&title),
        lines,
    }
}

/// 展开卡/预览卡的尺寸分档。卡片尺寸按类型（图片再按宽高比）分档而不是全局一套，
/// 窗口包络按最大档固定覆盖（MAX_EXPANDED / MAX_PREVIEW），切换类型时区域不变。
#[derive(Debug, Clone, Copy, PartialEq)]
struct CardMetrics {
    active_w: f32,
    active_h: f32,
    preview_w: f32,
    preview_h: f32,
}

fn image_aspect(row: &ClipRow) -> f32 {
    if row.image_w > 0 && row.image_h > 0 {
        (row.image_w as f32 / row.image_h as f32).clamp(0.2, 8.0)
    } else {
        1.0
    }
}

fn card_metrics(row: &ClipRow, subtype: TextSubtype) -> CardMetrics {
    match row.kind {
        ContentKind::Image => {
            let aspect = image_aspect(row);
            // 宽图加宽、竖图加高、方图居中；预览档为大图 + 底部信息条
            let (ew, eh) = if aspect >= 1.5 {
                (430.0, 176.0)
            } else if aspect <= 0.75 {
                (300.0, 200.0)
            } else {
                (360.0, 186.0)
            };
            let (pw, ph) = if aspect >= 1.5 {
                (460.0, 292.0)
            } else if aspect <= 0.75 {
                (300.0, 310.0)
            } else {
                (390.0, 302.0)
            };
            CardMetrics {
                active_w: ew,
                active_h: eh,
                preview_w: pw,
                preview_h: ph,
            }
        }
        ContentKind::File => {
            if row.paths.len() > 1 {
                CardMetrics {
                    active_w: 360.0,
                    active_h: 132.0,
                    preview_w: 400.0,
                    preview_h: 190.0,
                }
            } else {
                CardMetrics {
                    active_w: 360.0,
                    active_h: 126.0,
                    preview_w: 390.0,
                    preview_h: 176.0,
                }
            }
        }
        ContentKind::RichText => CardMetrics {
            active_w: 384.0,
            active_h: 150.0,
            preview_w: 420.0,
            preview_h: 240.0,
        },
        ContentKind::Text => match subtype {
            TextSubtype::Code | TextSubtype::Json => CardMetrics {
                active_w: 400.0,
                active_h: 182.0,
                preview_w: 430.0,
                preview_h: 292.0,
            },
            TextSubtype::Table => CardMetrics {
                active_w: 404.0,
                active_h: 186.0,
                preview_w: 432.0,
                preview_h: 294.0,
            },
            TextSubtype::Markdown => CardMetrics {
                active_w: 384.0,
                active_h: 152.0,
                preview_w: 420.0,
                preview_h: 244.0,
            },
            TextSubtype::Color => CardMetrics {
                active_w: 330.0,
                active_h: 138.0,
                preview_w: 360.0,
                preview_h: 186.0,
            },
            TextSubtype::Link => CardMetrics {
                active_w: 354.0,
                active_h: 118.0,
                preview_w: 400.0,
                preview_h: 150.0,
            },
            TextSubtype::Text => CardMetrics {
                active_w: 384.0,
                active_h: 150.0,
                preview_w: 420.0,
                preview_h: 240.0,
            },
            // Text kind 下不会出现 Rich（detect 只给 RichText kind），补齐穷尽性
            TextSubtype::Rich => CardMetrics {
                active_w: 384.0,
                active_h: 150.0,
                preview_w: 420.0,
                preview_h: 240.0,
            },
        },
    }
}

fn build_card_text(
    row: &ClipRow,
    subtype: TextSubtype,
    file_meta: &HashMap<String, FileProbe>,
) -> CardText {
    let meta = CardLine {
        text: meta_line(row),
        tone: LineTone::Muted,
    };
    match row.kind {
        ContentKind::Image => {
            let mut lines = Vec::new();
            let dims = if row.image_w > 0 && row.image_h > 0 {
                format!("{} × {}", row.image_w, row.image_h)
            } else {
                String::new()
            };
            let size = row
                .image_path
                .as_ref()
                .and_then(|p| file_meta.get(p))
                .filter(|p| p.exists)
                .map(|p| format_file_size(p.len));
            let detail = match (dims.is_empty(), size) {
                (false, Some(sz)) => format!("{dims} · {sz}"),
                (false, None) => dims,
                (true, Some(sz)) => sz,
                (true, None) => String::new(),
            };
            let title = if row.image_w > 0 && row.image_h > 0 {
                format!("图片 · {} × {}", row.image_w, row.image_h)
            } else {
                "剪贴板图片".into()
            };
            lines.push(CardLine {
                text: if detail.is_empty() {
                    "PNG 图片".into()
                } else {
                    detail
                },
                tone: LineTone::Normal,
            });
            lines.push(meta);
            lines.push(CardLine {
                text: if row.favorite {
                    "★ 已收藏 · PNG".into()
                } else {
                    "PNG · 图片".into()
                },
                tone: if row.favorite {
                    LineTone::Accent
                } else {
                    LineTone::Muted
                },
            });
            finish_card(title, lines)
        }
        ContentKind::File => {
            let n = row.paths.len();
            if n == 0 {
                return finish_card(
                    "文件".into(),
                    vec![CardLine {
                        text: "无文件信息".into(),
                        tone: LineTone::Muted,
                    }],
                );
            }
            let first = &row.paths[0];
            let first_name = file_name_of(first);
            let ext = file_ext_upper(first);
            let title = if n > 1 {
                format!("{first_name} 等 {n} 个文件")
            } else {
                first_name
            };
            let mut lines = Vec::new();
            lines.push(CardLine {
                text: first.clone(),
                tone: LineTone::Muted,
            });
            match file_meta.get(first) {
                Some(p) if !p.exists => lines.push(CardLine {
                    text: "文件不存在".into(),
                    tone: LineTone::Danger,
                }),
                Some(p) => {
                    let mut detail = if p.is_dir {
                        "文件夹".to_string()
                    } else if ext.is_empty() {
                        format_file_size(p.len)
                    } else {
                        format!("{} · {}", ext, format_file_size(p.len))
                    };
                    if n > 1 && !p.is_dir {
                        detail.push_str(&format!(" · 共 {n} 个"));
                    }
                    lines.push(CardLine {
                        text: detail,
                        tone: LineTone::Normal,
                    });
                }
                None => lines.push(CardLine {
                    text: if ext.is_empty() {
                        "文件".into()
                    } else {
                        format!("{ext} 文件")
                    },
                    tone: LineTone::Normal,
                }),
            }
            lines.push(meta);
            finish_card(title, lines)
        }
        ContentKind::RichText => {
            let content = non_empty_lines(&row.full_text, 4);
            let title = content
                .first()
                .cloned()
                .unwrap_or_else(|| "富文本".into());
            let mut lines: Vec<CardLine> = content
                .iter()
                .skip(1)
                .take(2)
                .cloned()
                .map(|text| CardLine {
                    text,
                    tone: LineTone::Normal,
                })
                .collect();
            lines.push(meta);
            finish_card(title, lines)
        }
        ContentKind::Text => match subtype {
            TextSubtype::Link => {
                let mut lines = Vec::new();
                let first_line = non_empty_lines(&row.full_text, 2);
                let url = first_line.first().cloned().unwrap_or_default();
                let title = extract_domain(&url).unwrap_or_else(|| {
                    if url.is_empty() {
                        "链接".into()
                    } else {
                        url.clone()
                    }
                });
                if !url.is_empty() {
                    lines.push(CardLine {
                        text: url,
                        tone: LineTone::Normal,
                    });
                }
                if let Some(second) = first_line.get(1) {
                    lines.push(CardLine {
                        text: second.clone(),
                        tone: LineTone::Normal,
                    });
                }
                lines.push(meta);
                finish_card(title, lines)
            }
            TextSubtype::Color => {
                let (color, hex) = parse_color_value(&row.full_text).unwrap_or((
                    Color32::from_rgb(255, 59, 82),
                    "#FF3B52".into(),
                ));
                let mut lines = vec![
                    CardLine {
                        text: format!("RGB {}, {}, {}", color.r(), color.g(), color.b()),
                        tone: LineTone::Normal,
                    },
                    CardLine {
                        text: format!("HEX {hex}"),
                        tone: LineTone::Normal,
                    },
                ];
                lines.push(meta);
                finish_card(format!("颜色 {hex}"), lines)
            }
            TextSubtype::Table => {
                let (headers, rows) = parse_table(&row.full_text, 3);
                let cols = headers
                    .len()
                    .max(rows.iter().map(Vec::len).max().unwrap_or(0));
                let title = format!("表格 · {} 行 × {} 列", rows.len(), cols);
                let mut lines = Vec::new();
                if !headers.is_empty() {
                    lines.push(CardLine {
                        text: format!("表头：{}", headers.join(" / ")),
                        tone: LineTone::Normal,
                    });
                }
                if let Some(r) = rows.first() {
                    lines.push(CardLine {
                        text: r.join(" / "),
                        tone: LineTone::Normal,
                    });
                }
                lines.push(meta);
                finish_card(title, lines)
            }
            TextSubtype::Json => {
                let content = non_empty_lines(&row.full_text, 4);
                let total = row.full_text.lines().count().max(1);
                let mut lines: Vec<CardLine> = content
                    .iter()
                    .take(3)
                    .cloned()
                    .map(|text| CardLine {
                        text,
                        tone: LineTone::Normal,
                    })
                    .collect();
                lines.push(meta);
                finish_card(format!("JSON · {total} 行"), lines)
            }
            TextSubtype::Markdown => {
                let content = non_empty_lines(&row.full_text, 4);
                let title = content
                    .first()
                    .map(|l| {
                        let stripped = l.trim_start_matches('#').trim();
                        single_line(if stripped.is_empty() { l } else { stripped })
                    })
                    .unwrap_or_else(|| "Markdown".into());
                let mut lines: Vec<CardLine> = content
                    .iter()
                    .skip(1)
                    .take(3)
                    .cloned()
                    .map(|text| CardLine {
                        text,
                        tone: LineTone::Normal,
                    })
                    .collect();
                lines.push(meta);
                finish_card(title, lines)
            }
            TextSubtype::Code => {
                let content = non_empty_lines(&row.full_text, 6);
                let title = content.first().cloned().unwrap_or_else(|| "代码".into());
                let mut lines: Vec<CardLine> = content
                    .iter()
                    .skip(1)
                    .take(2)
                    .cloned()
                    .map(|text| CardLine {
                        text,
                        tone: LineTone::Normal,
                    })
                    .collect();
                lines.push(meta);
                finish_card(title, lines)
            }
            _ => {
                let content = non_empty_lines(&row.full_text, 4);
                let title = content
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "空文本".into());
                let mut lines: Vec<CardLine> = content
                    .iter()
                    .skip(1)
                    .take(2)
                    .cloned()
                    .map(|text| CardLine {
                        text,
                        tone: LineTone::Normal,
                    })
                    .collect();
                lines.push(meta);
                finish_card(title, lines)
            }
        },
    }
}

fn fetch_rows(port: u16) -> Result<Vec<ClipRow>, String> {
    let reply = ipc_request(
        port,
        "recent",
        json!({ "limit": 60, "query": "", "favorites": false }),
    )?;
    if !reply.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        return Err(reply
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("未知错误")
            .to_string());
    }
    let rows = reply
        .get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    let paths = item
                        .get("paths")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(String::from)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    ClipRow {
                        id: item.get("id").and_then(Value::as_i64).unwrap_or(0),
                        kind: ContentKind::parse(
                            item.get("kind").and_then(Value::as_str).unwrap_or("text"),
                        ),
                        preview: item
                            .get("preview")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        full_text: item
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        source_app: item
                            .get("source_app")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        created_at: item
                            .get("created_at")
                            .and_then(Value::as_i64)
                            .unwrap_or(0),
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
                        char_count: item
                            .get("char_count")
                            .and_then(Value::as_i64)
                            .unwrap_or(0),
                        paths,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(rows)
}

fn probe_file(path: &str) -> FileProbe {
    match std::fs::metadata(path) {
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
    }
}

/// 简单平均色（跳过透明像素），作为等比缩放留白区的底色（2026-12-26 定）。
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
        Color32::from_rgb(
            (r / total) as u8,
            (g / total) as u8,
            (b / total) as u8,
        )
    }
}

/// 后台线程解码缩略图（最长边 512，避免把大图整幅塞进 UI 线程），同时返回主色。
fn load_thumb_image(path: &str) -> Result<(egui::ColorImage, Color32), String> {
    let meta = std::fs::metadata(path).map_err(|_| "文件不存在".to_string())?;
    if meta.len() > 80 * 1024 * 1024 {
        return Err("图片过大".into());
    }
    // 按字节内容猜格式（load_from_memory），不赌文件扩展名——
    // 扩展名与实际格式不符或清单外扩展名（如 .jfif）也能正确解码。
    let bytes = std::fs::read(path).map_err(|_| "图片读取失败".to_string())?;
    let img = image::load_from_memory(&bytes)
        .map_err(|_| "图片加载失败".to_string())?
        .to_rgba8();
    let dom = average_color(&img);
    let (w, h) = img.dimensions();
    let max_side = 512u32;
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

// ───────────────────────────── 颜色 / 主题样式

fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn fade(c: Color32, a: f32) -> Color32 {
    rgba(c.r(), c.g(), c.b(), a)
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn cr(radius: f32) -> CornerRadius {
    CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8)
}

struct FanStyle {
    dark: bool,
    pal: Palette,
}

impl FanStyle {
    fn new(dark: bool) -> Self {
        Self {
            dark,
            pal: theme::palette(dark),
        }
    }

    fn card_bg(&self, active: f32, tint: Color32, hover: f32) -> Color32 {
        if self.dark {
            let base = mix(self.pal.card, Color32::from_rgb(13, 14, 19), 0.22);
            let tinted = mix(base, tint, 0.035 + 0.045 * hover);
            let active_bg = mix(self.pal.card_hover, tint, 0.11);
            mix(tinted, active_bg, active)
        } else {
            let base = mix(Color32::WHITE, self.pal.bg, 0.18);
            let tinted = mix(base, tint, 0.028 + 0.035 * hover);
            mix(tinted, Color32::WHITE, active)
        }
    }

    fn card_border(&self, active: f32, alpha: f32, hover: f32, tint: Color32) -> Color32 {
        let base = if self.dark {
            mix(self.pal.border, tint, 0.26 + active * 0.48)
        } else {
            mix(self.pal.border_strong, tint, 0.20 + active * 0.52)
        };
        let mut a = alpha * (0.52 + active * 0.44);
        a = (a + 0.26 * hover * (1.0 - active * 0.35)).min(1.0);
        fade(base, a)
    }

    fn line_color(&self, tone: LineTone) -> Color32 {
        match tone {
            LineTone::Normal => mix(self.pal.text, self.pal.muted, 0.15),
            LineTone::Muted => self.pal.muted,
            LineTone::Danger => self.pal.danger,
            LineTone::Accent => self.pal.accent,
        }
    }

    fn compact_title(&self, active: f32, hover: f32) -> Color32 {
        mix(
            self.pal.muted,
            self.pal.text,
            (0.18 + active * 0.72 + hover * 0.24).min(1.0),
        )
    }

    fn tile_bg(&self, color: Color32) -> Color32 {
        if self.dark {
            mix(color, Color32::from_rgb(15, 16, 22), 0.68)
        } else {
            mix(color, Color32::WHITE, 0.82)
        }
    }

    fn tile_fg(&self, color: Color32) -> Color32 {
        if self.dark {
            mix(color, Color32::WHITE, 0.78)
        } else {
            mix(color, Color32::from_rgb(14, 15, 22), 0.42)
        }
    }

    fn neutral_tile_bg(&self) -> Color32 {
        if self.dark {
            Color32::from_rgb(18, 19, 25)
        } else {
            Color32::from_rgb(238, 241, 247)
        }
    }

    fn tile_stroke(&self, alpha: f32) -> Color32 {
        if self.dark {
            rgba(255, 255, 255, 0.16 * alpha)
        } else {
            rgba(0, 0, 0, 0.10 * alpha)
        }
    }

    /// 窄托盘底色（深色模式深盘 / 浅色模式白瓷盘），轻微染类型色。
    fn tray_bg(&self, tint: Color32) -> Color32 {
        if self.dark {
            mix(Color32::from_rgb(13, 14, 19), tint, 0.05)
        } else {
            mix(Color32::from_rgb(244, 246, 251), tint, 0.035)
        }
    }

    /// 立牌投影（单层实心，无模糊）。
    fn projection(&self) -> Color32 {
        if self.dark {
            rgba(0, 0, 0, 0.46)
        } else {
            rgba(28, 36, 54, 0.18)
        }
    }

    /// 视觉区与文本列之间的分隔竖线。
    fn separator(&self) -> Color32 {
        if self.dark {
            rgba(255, 255, 255, 0.10)
        } else {
            rgba(0, 0, 0, 0.10)
        }
    }

    /// 高光斜切三角强度。
    fn gloss_alpha(&self) -> f32 {
        if self.dark { 0.20 } else { 0.30 }
    }

}
fn kind_base_color(row: &ClipRow, subtype: TextSubtype) -> Color32 {
    match row.kind {
        ContentKind::Image => Color32::from_rgb(72, 156, 242),
        ContentKind::File => Color32::from_rgb(240, 163, 64),
        ContentKind::RichText => Color32::from_rgb(168, 130, 240),
        ContentKind::Text => match subtype {
            TextSubtype::Link => Color32::from_rgb(58, 190, 214),
            TextSubtype::Color => parse_color_value(&row.full_text)
                .map(|(c, _)| c)
                .unwrap_or(Color32::from_rgb(240, 96, 110)),
            TextSubtype::Code => Color32::from_rgb(156, 125, 245),
            TextSubtype::Json => Color32::from_rgb(64, 186, 160),
            TextSubtype::Markdown => Color32::from_rgb(146, 142, 242),
            TextSubtype::Table => Color32::from_rgb(64, 194, 142),
            _ => Color32::from_rgb(108, 168, 232),
        },
    }
}

// ───────────────────────────── 扇形几何

#[derive(Clone, Copy)]
struct Slot {
    #[allow(dead_code)]
    d: f32,
    abs_d: f32,
    active: f32,
    edge_fade: f32,
    width: f32,
    height: f32,
    rot: f32,
    center: Pos2,
    z: f32,
    /// 从扇面原点指向卡片中心的方向（悬停抬升用）
    lift_dir: Vec2,
    /// 该卡片的入场透明度（错峰展开）
    reveal: f32,
}

impl Slot {
    fn map(&self, x: f32, y: f32) -> Pos2 {
        let lx = x - self.width * 0.5;
        let ly = y - self.height * 0.5;
        let (s, c) = self.rot.sin_cos();
        Pos2::new(
            self.center.x + lx * c - ly * s,
            self.center.y + lx * s + ly * c,
        )
    }

    fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        let center = self.map(x + w * 0.5, y + h * 0.5);
        Rect::from_center_size(center, Vec2::new(w, h))
    }

    fn contains(&self, p: Pos2) -> bool {
        let dx = p.x - self.center.x;
        let dy = p.y - self.center.y;
        let (s, c) = self.rot.sin_cos();
        let lx = dx * c + dy * s;
        let ly = -dx * s + dy * c;
        lx.abs() <= self.width * 0.5 && ly.abs() <= self.height * 0.5
    }
}

fn wrap_delta(index: usize, current: f32, count: usize) -> f32 {
    if count == 0 {
        return 0.0;
    }
    let n = count as f32;
    let diff = index as f32 - current;
    (diff + n * 0.5).rem_euclid(n) - n * 0.5
}

fn smooth01(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 带轻微回弹的缓动（近似 cubic-bezier(.34, 1.56, .64, 1)，与 zephin-ui 组件一致）。
fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let c1 = 1.70158_f32;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

/// 欠阻尼弹簧积分，返回是否仍在运动。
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

fn selected_index(current: f32, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let n = count as i64;
    let r = ((current.round() as i64 % n) + n) % n;
    Some(r as usize)
}

#[allow(clippy::too_many_arguments)]
fn compute_slot(
    index: usize,
    count: usize,
    current: f32,
    origin: Pos2,
    side: f32,
    appear: f32,
    metrics: CardMetrics,
    // 该卡片的预览展开量（0..1；只有 preview_index 对应的卡片 >0）
    preview: f32,
    // 全局预览量（驱动相邻卡让位，与 preview 可不同）
    yield_push: f32,
) -> Option<Slot> {
    let d = wrap_delta(index, current, count);
    let abs_d = d.abs();
    let edge_fade = ((SHOW_RANGE - abs_d) / 1.38).clamp(0.0, 1.0).powf(1.25);
    if edge_fade <= 0.002 {
        return None;
    }
    let active = (-(d / 0.56).powi(2)).exp();
    let dark_t = (abs_d / 3.0).clamp(0.0, 1.0);
    // 预览让位：峰在 |d|≈1 的相邻卡沿角度向外推，靠近中心/远端衰减到 0
    let yield_w = (-((abs_d - 1.0_f32) / 0.8).powi(2)).exp() * (abs_d * 1.4).clamp(0.0, 1.0);
    let raw_angle = d.signum() * abs_d.powf(1.03) * PER_ANGLE_DEG.to_radians()
        + d.signum() * YIELD_DEG.to_radians() * yield_w * yield_push.clamp(0.0, 1.0);
    let rot = raw_angle * side;
    let start_radius = RADIUS_BASE + abs_d * RADIUS_STEP + active * ACTIVE_LIFT;
    let appear = appear.clamp(0.0, 1.0);
    let appear_radius = start_radius * (0.64 + 0.36 * ease_out_back(appear));
    // 尺寸：紧凑 → 类型展开档 → 预览档（preview 只在选中卡生效，乘 active 防中途错配撑大）
    let width = COMPACT_W - dark_t * 8.0
        + active * (metrics.active_w - COMPACT_W)
        + preview.clamp(0.0, 1.0) * active * (metrics.preview_w - metrics.active_w);
    let height = COMPACT_H + active * (metrics.active_h - COMPACT_H)
        + preview.clamp(0.0, 1.0) * active * (metrics.preview_h - metrics.active_h)
        - (1.0 - edge_fade) * 4.0;
    let along = appear_radius + width * 0.5;
    let (sin, cos) = rot.sin_cos();
    let lift_dir = Vec2::new(cos * side, sin * side);
    let center = origin + lift_dir * along;
    let z = 100.0 - abs_d * 14.0 + active * 210.0;
    Some(Slot {
        d,
        abs_d,
        active,
        edge_fade,
        width,
        height,
        rot,
        center,
        z,
        lift_dir,
        reveal: smooth01(appear),
    })
}

// ───────────────────────────── 绘制原语

fn paint_rect(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    fill: Color32,
    stroke: Stroke,
) {
    let rect = slot.rect(x, y, w, h);
    painter.add(
        RectShape::new(rect, cr(radius), fill, stroke, StrokeKind::Inside).with_angle(slot.rot),
    );
}

fn paint_rect_at(
    painter: &Painter,
    slot: &Slot,
    cx: f32,
    cy: f32,
    w: f32,
    h: f32,
    radius: f32,
    fill: Color32,
    stroke: Stroke,
    extra_angle: f32,
) {
    let center = slot.map(cx, cy);
    let rect = Rect::from_center_size(center, Vec2::new(w, h));
    painter.add(
        RectShape::new(rect, cr(radius), fill, stroke, StrokeKind::Inside)
            .with_angle(slot.rot + extra_angle),
    );
}

fn layout_ellipsis(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::default();
    job.text = String::new();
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
    painter.layout_job(job)
}

fn paint_galley(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y: f32,
    galley: std::sync::Arc<egui::Galley>,
    color: Color32,
) {
    let pos = slot.map(x, y);
    painter.add(Shape::Text(
        TextShape::new(pos, galley, color).with_angle(slot.rot),
    ));
}

fn paint_galley_centered(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y: f32,
    galley: std::sync::Arc<egui::Galley>,
    color: Color32,
    extra_angle: f32,
) {
    let center = slot.map(x, y);
    let pos = center - galley.size() * 0.5;
    painter.add(Shape::Text(
        TextShape::new(pos, galley, color)
            .with_angle_and_anchor(slot.rot + extra_angle, Align2::CENTER_CENTER),
    ));
}

fn paint_label_centered(
    painter: &Painter,
    slot: &Slot,
    cx: f32,
    cy: f32,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) {
    if text.is_empty() {
        return;
    }
    let galley = layout_ellipsis(painter, text, font, color, max_width);
    paint_galley_centered(painter, slot, cx, cy, galley, color, 0.0);
}

/// 等比 contain：返回纹理在 (x, y, w, h) 盒内的居中绘制盒（宽不裁剪、高不裁剪）。
/// 2026-12-26 替换旧的 cover_uv 裁切口径——宽图不再只看到中间部分。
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

fn paint_tex_rect(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    tex: &TextureHandle,
    uv: Rect,
    opacity: f32,
    stroke: Stroke,
) {
    if opacity <= 0.002 {
        return;
    }
    let rect = slot.rect(x, y, w, h);
    let tint = rgba(255, 255, 255, opacity);
    painter.add(
        RectShape::new(rect, cr(radius), tint, stroke, StrokeKind::Inside)
            .with_angle(slot.rot)
            .with_texture(tex.id(), uv),
    );
}

/// 等比贴图：主色铺满整盒做留白底，图片等比居中其上（不再裁切）。
fn paint_contain_tex(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    tex: &TextureHandle,
    dom: Color32,
    opacity: f32,
    stroke: Stroke,
) {
    let size = tex.resolution();
    let (tw, th) = (size[0] as f32, size[1] as f32);
    if tw <= 0.0 || th <= 0.0 {
        return;
    }
    let (ix, iy, iw, ih) = contain_box(x, y, w, h, tw, th);
    let inner_radius = radius.min(iw * 0.5).min(ih * 0.5);
    // 主色留白（只填 image 盒与绘制盒之间的差值区域，直接整盒铺底最省图元）
    paint_rect(painter, slot, x, y, w, h, radius, fade(dom, opacity), Stroke::NONE);
    paint_tex_rect(
        painter,
        slot,
        ix,
        iy,
        iw,
        ih,
        inner_radius,
        tex,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        opacity,
        stroke,
    );
}

// ───────────────────────────── 视觉融合 helper（2026-12-17 三次视觉升级）
// 约束（防撕裂回归）：全部为静态矩形/圆/多边形图元，无模糊阴影（用单层实心
// 投影替代），无逐帧变形内容；所有内容保持在卡片矩形内（包络留白 25px 内）。

fn cr4(nw: f32, ne: f32, sw: f32, se: f32) -> CornerRadius {
    CornerRadius {
        nw: nw.round().clamp(0.0, 255.0) as u8,
        ne: ne.round().clamp(0.0, 255.0) as u8,
        sw: sw.round().clamp(0.0, 255.0) as u8,
        se: se.round().clamp(0.0, 255.0) as u8,
    }
}

/// 横向三段渐变圆角块（左 c1 / 中 mix / 右 c2，重叠 0.8px 防缝隙）。
fn paint_grad_h(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    c1: Color32,
    c2: Color32,
    opacity: f32,
) {
    let ov = 0.8_f32;
    let mw = (w * 0.5).max(1.0);
    let cm = mix(c1, c2, 0.5);
    let seg = |sx: f32, sw2: f32, corner: CornerRadius, col: Color32| {
        painter.add(
            RectShape::new(
                slot.rect(sx, y, sw2, h),
                corner,
                fade(col, opacity),
                Stroke::NONE,
                StrokeKind::Inside,
            )
            .with_angle(slot.rot),
        );
    };
    seg(x, mw + ov, cr4(radius, 0.0, radius, 0.0), c1);
    seg(x + mw - ov, (w - mw + ov * 2.0).max(1.0), cr4(0.0, 0.0, 0.0, 0.0), cm);
    seg(x + w - mw - ov, mw + ov, cr4(0.0, radius, 0.0, radius), c2);
}

/// 左上高光斜切三角（玻璃立牌质感）。
fn paint_gloss_triangle(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    alpha: f32,
    opacity: f32,
) {
    let a = slot.map(x, y);
    let b = slot.map(x + w, y);
    let c = slot.map(x, y + h);
    painter.add(Shape::convex_polygon(
        vec![a, b, c],
        fade(Color32::WHITE, alpha * opacity),
        Stroke::NONE,
    ));
}

/// 徽章右上折角（亮色翻面三角 + 对角折线）。
fn paint_fold_corner(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y: f32,
    w: f32,
    s: f32,
    fold_fill: Color32,
    fold_line: Color32,
    opacity: f32,
) {
    let p1 = slot.map(x + w - s, y);
    let p2 = slot.map(x + w, y + s);
    let p3 = slot.map(x + w - s, y + s);
    painter.add(Shape::convex_polygon(
        vec![p1, p2, p3],
        fade(fold_fill, opacity),
        Stroke::NONE,
    ));
    painter.line_segment([p1, p2], Stroke::new(1.0, fade(fold_line, opacity)));
}

/// 压缩包拉链齿纹（中央竖向白条序列）。
fn paint_zip_teeth(painter: &Painter, slot: &Slot, cx: f32, y0: f32, y1: f32, opacity: f32) {
    let tooth_w = 6.0_f32;
    let step = 6.5_f32;
    let mut y = y0;
    while y + 2.2 <= y1 {
        paint_rect(
            painter,
            slot,
            cx - tooth_w * 0.5,
            y,
            tooth_w,
            2.2,
            1.0,
            fade(Color32::WHITE, 0.5 * opacity),
            Stroke::NONE,
        );
        y += step;
    }
}

/// 右上角 +N 数量角标。
fn paint_plus_badge(
    painter: &Painter,
    slot: &Slot,
    right_x: f32,
    top_y: f32,
    text: &str,
    tint: Color32,
    opacity: f32,
) {
    if text.is_empty() || opacity <= 0.002 {
        return;
    }
    let white = fade(Color32::WHITE, opacity);
    let galley = painter.layout_no_wrap(text.to_string(), FontId::proportional(9.0), white);
    let bw = galley.size().x + 10.0;
    let bh = galley.size().y + 5.0;
    paint_rect(
        painter,
        slot,
        right_x - bw,
        top_y,
        bw,
        bh,
        6.0,
        fade(tint, opacity),
        Stroke::new(1.0, fade(Color32::WHITE, 0.4 * opacity)),
    );
    paint_galley(painter, slot, right_x - bw + 5.0, top_y + 2.5, galley, white);
}

/// 视频中央圆形播放按钮。
fn paint_play_button(painter: &Painter, slot: &Slot, cx: f32, cy: f32, r: f32, opacity: f32) {
    let c = slot.map(cx, cy);
    painter.circle_filled(c, r, fade(rgba(0, 0, 0, 0.55), opacity));
    painter.circle_stroke(
        c,
        r,
        Stroke::new(1.5, fade(Color32::WHITE, 0.72 * opacity)),
    );
    let s = r * 0.52;
    let tri = vec![
        slot.map(cx - s * 0.55, cy - s),
        slot.map(cx - s * 0.55, cy + s),
        slot.map(cx + s * 1.05, cy),
    ];
    painter.add(Shape::convex_polygon(
        tri,
        fade(Color32::WHITE, opacity),
        Stroke::NONE,
    ));
}

/// 竖向渐变引用条（上 tint / 下亮 tint）。
fn paint_quote_bar(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y0: f32,
    y1: f32,
    w: f32,
    tint: Color32,
    opacity: f32,
) {
    let h = (y1 - y0).max(4.0);
    let c_hi = mix(tint, Color32::WHITE, 0.45);
    let half = h * 0.5;
    painter.add(
        RectShape::new(
            slot.rect(x, y0, w, half + 0.5),
            cr4(w * 0.5, w * 0.5, 0.0, 0.0),
            fade(tint, opacity),
            Stroke::NONE,
            StrokeKind::Inside,
        )
        .with_angle(slot.rot),
    );
    painter.add(
        RectShape::new(
            slot.rect(x, y0 + half - 0.5, w, half + 0.5),
            cr4(0.0, 0.0, w * 0.5, w * 0.5),
            fade(c_hi, opacity),
            Stroke::NONE,
            StrokeKind::Inside,
        )
        .with_angle(slot.rot),
    );
}

fn is_video_ext(ext: &str) -> bool {
    matches!(
        ext,
        "MP4" | "MKV" | "AVI" | "MOV" | "WEBM" | "M4V" | "FLV" | "WMV" | "MPG" | "MPEG" | "3GP"
    )
}

/// 文件类型徽章元数据：扩展名 → (类型小字, 是否压缩包)。
fn file_badge_meta(ext: &str) -> (&'static str, bool) {
    match ext {
        "PDF" => ("DOCUMENT", false),
        "DOC" | "DOCX" | "RTF" | "ODT" | "PAGES" => ("WORD", false),
        "ZIP" | "RAR" | "7Z" | "TAR" | "GZ" | "BZ2" | "XZ" | "ISO" | "DMG" | "TGZ" => {
            ("ARCHIVE", true)
        }
        "XLS" | "XLSX" | "CSV" | "TSV" | "ODS" | "NUMBERS" => ("SHEET", false),
        "PPT" | "PPTX" | "KEY" | "ODP" => ("SLIDES", false),
        "FIG" | "PSD" | "AI" | "SKETCH" | "XD" | "EPS" | "SVG" => ("DESIGN", false),
        "EXE" | "MSI" | "APK" | "IPA" | "APP" | "DEB" | "RPM" | "BIN" => ("APP", false),
        "MP4" | "MKV" | "AVI" | "MOV" | "WEBM" | "MPG" | "MPEG" | "3GP" => ("VIDEO", false),
        "MD" | "MARKDOWN" => ("MARKDOWN", false),
        "MP3" | "WAV" | "FLAC" | "M4A" | "OGG" | "OPUS" | "APE" => ("AUDIO", false),
        "RS" | "PY" | "JS" | "TS" | "TSX" | "JSON" | "TOML" | "YAML" | "YML" | "XML"
        | "HTML" | "CSS" | "C" | "CPP" | "H" | "GO" | "JAVA" | "SH" => ("CODE", false),
        "PNG" | "JPG" | "JPEG" | "JFIF" | "JPE" | "GIF" | "BMP" | "WEBP" | "TIF" | "TIFF"
        | "ICO" | "AVIF" | "HEIC" | "HEIF" | "QOI" => ("IMAGE", false),
        _ => ("FILE", false),
    }
}

// ───────────────────────────── 语法高亮（syntect，2026-12-26 新增）

struct SynRuntime {
    ss: syntect::parsing::SyntaxSet,
    theme: syntect::highlighting::Theme,
}

/// 语法集与主题只加载一次（首次约几十 ms，后台无关 UI；面板进程短生命周期可接受）。
fn syn_runtime() -> &'static SynRuntime {
    static RT: OnceLock<SynRuntime> = OnceLock::new();
    RT.get_or_init(|| SynRuntime {
        ss: syntect::parsing::SyntaxSet::load_defaults_newlines(),
        theme: syntect::highlighting::ThemeSet::load_defaults()
            .themes
            .remove("base16-ocean.dark")
            .unwrap_or_default(),
    })
}

fn syntax_for(lang: &str) -> &'static syntect::parsing::SyntaxReference {
    let rt = syn_runtime();
    rt.ss
        .find_syntax_by_name(lang)
        .or_else(|| rt.ss.find_syntax_by_token(lang))
        .unwrap_or_else(|| rt.ss.find_syntax_plain_text())
}

/// 超长单行截断（压缩 JSON 之类的一行可能上百 KB，layout 前先剪）。
fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// 按行高亮（跨行状态连续，块注释/字符串能正确接续），返回每行 galley。
fn highlighted_code_lines(
    painter: &Painter,
    lines: &[String],
    lang: &str,
    mono: &FontId,
    max_w: f32,
    opacity: f32,
) -> Vec<std::sync::Arc<egui::Galley>> {
    let rt = syn_runtime();
    let syntax = syntax_for(lang);
    let mut hl = syntect::easy::HighlightLines::new(syntax, &rt.theme);
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let clipped = clip_chars(line, 400);
        let mut job = LayoutJob::default();
        job.wrap = TextWrapping {
            max_width: max_w.max(4.0),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        job.break_on_newline = false;
        let mut appended = false;
        // newlines 语法集要求带换行喂入；末尾换行不参与排版
        let fed = format!("{clipped}\n");
        if let Ok(spans) = hl.highlight_line(&fed, &rt.ss) {
            for (style, text) in spans {
                let text = text.trim_end_matches('\n');
                if text.is_empty() {
                    continue;
                }
                let fg = style.foreground;
                job.append(
                    text,
                    0.0,
                    TextFormat {
                        font_id: mono.clone(),
                        color: fade(Color32::from_rgb(fg.r, fg.g, fg.b), opacity),
                        ..Default::default()
                    },
                );
                appended = true;
            }
        }
        if !appended {
            job.append(
                clipped.as_str(),
                0.0,
                TextFormat {
                    font_id: mono.clone(),
                    color: fade(Color32::from_rgb(200, 205, 216), opacity),
                    ..Default::default()
                },
            );
        }
        out.push(painter.layout_job(job));
    }
    out
}

// ───────────────────────────── 卡片渲染

fn draw_card_shell(
    painter: &Painter,
    slot: &Slot,
    style: &FanStyle,
    root_alpha: f32,
    hover_t: f32,
    tint: Color32,
) {
    let radius = 11.0 + slot.active * 4.5;
    let rect = slot.rect(0.0, 0.0, slot.width, slot.height);
    let crr = cr(radius);
    let dark = style.dark;
    let active = slot.active.clamp(0.0, 1.0);
    let hover_t = hover_t.clamp(0.0, 1.0);

    // 撕裂修复（2026-12-17 二次修正）：
    // 1) 不绘制半透明阴影/辉光层（egui glow 在透明窗口上多层羽化矩形滚动时
    //    曾出现黑白撕裂），层次感由描边承担；
    // 2) 卡片底色跟随 root_alpha 渐隐。此前用 `.max(0.97)` 把扇形边缘的
    //    渐隐抬成近实心，导致边缘卡以"近乎不透明的空白条"形态突现/突消
    //    （compute_slot 在 edge_fade<=0.002 时整卡丢弃），滚动时轮盘边缘
    //    黑白闪烁——实测复现：边缘楔形区像素以毫秒级在桌面色与卡底色间振荡。
    //    egui glow 的混合链路本身是预乘 alpha 正确的（from_rgba_unmultiplied
    //    内部预乘 + blend(ONE, ONE_MINUS_SRC_ALPHA)），渐隐的卡条与桌面合成
    //    不会产生暗斑，实测滚动全程无黑斑/白丝。
    let bg_rgb = style.card_bg(active, tint, hover_t);
    let bg = fade(bg_rgb, root_alpha);
    let border = style.card_border(active, root_alpha, hover_t, tint);
    painter.add(
        RectShape::new(
            rect,
            crr,
            bg,
            Stroke::new(1.0 + active * 0.45 + hover_t * 0.25, border),
            StrokeKind::Inside,
        )
        .with_angle(slot.rot),
    );

    // 顶部内高光 + 选中卡内描边，做出玻璃层次
    if active > 0.04 || hover_t > 0.04 {
        let inner = slot.rect(
            1.5,
            1.5,
            (slot.width - 3.0).max(0.0),
            (slot.height - 3.0).max(0.0),
        );
        let hl = if dark {
            rgba(
                255,
                255,
                255,
                (0.06 + active * 0.12 + hover_t * 0.04) * root_alpha,
            )
        } else {
            rgba(255, 255, 255, (0.30 + active * 0.25) * root_alpha)
        };
        painter.add(
            RectShape::stroke(
                inner,
                cr((radius - 1.2).max(0.0)),
                Stroke::new(1.0, hl),
                StrokeKind::Inside,
            )
            .with_angle(slot.rot),
        );
    }
}

/// 在扇形卡片局部坐标系里画类型图标（全矢量线条，避免直接印英文字母的廉价感）。
fn draw_type_icon(
    painter: &Painter,
    slot: &Slot,
    cx: f32,
    cy: f32,
    size: f32,
    row: &ClipRow,
    subtype: TextSubtype,
    style: &FanStyle,
    opacity: f32,
) {
    let base = kind_base_color(row, subtype);
    let fg = fade(style.tile_fg(base), opacity);
    let s = size;
    let p = |ox: f32, oy: f32| slot.map(cx + ox * s, cy + oy * s);
    let sw = (s * 0.062).clamp(1.35, 1.9);
    let stroke = Stroke::new(sw, fg);
    let poly = |pts: &[(f32, f32)]| {
        for win in pts.windows(2) {
            painter.line_segment([p(win[0].0, win[0].1), p(win[1].0, win[1].1)], stroke);
        }
    };
    match row.kind {
        ContentKind::Image => {
            let sun = p(-0.17, -0.17);
            painter.circle_filled(sun, (s * 0.085).max(1.2), fg);
            poly(&[
                (-0.34, 0.24),
                (-0.10, -0.02),
                (0.03, 0.12),
                (0.13, 0.02),
                (0.34, 0.24),
            ]);
        }
        ContentKind::File => {
            poly(&[
                (-0.25, -0.31),
                (0.07, -0.31),
                (0.26, -0.12),
                (0.26, 0.31),
                (-0.25, 0.31),
                (-0.25, -0.31),
            ]);
            poly(&[(0.07, -0.31), (0.07, -0.12), (0.26, -0.12)]);
            poly(&[(-0.13, 0.05), (0.14, 0.05)]);
            poly(&[(-0.13, 0.18), (0.08, 0.18)]);
        }
        ContentKind::RichText => {
            paint_label_centered(
                painter,
                slot,
                cx,
                cy - 0.02 * s,
                "Aa",
                FontId::proportional((s * 0.46).max(8.0)),
                fg,
                s * 0.82,
            );
        }
        ContentKind::Text => match subtype {
            TextSubtype::Link => {
                let r = s * 0.34;
                painter.circle_stroke(slot.map(cx, cy), r, Stroke::new(sw * 0.9, fg));
                poly(&[(-0.15, 0.15), (0.16, -0.16)]);
                poly(&[(0.03, -0.16), (0.16, -0.16), (0.16, -0.03)]);
            }
            TextSubtype::Code => {
                poly(&[(-0.07, -0.19), (-0.23, 0.0), (-0.07, 0.19)]);
                poly(&[(0.07, -0.19), (0.23, 0.0), (0.07, 0.19)]);
                poly(&[(0.13, -0.24), (-0.13, 0.24)]);
            }
            TextSubtype::Json => {
                // 花括号：JSON 结构
                poly(&[
                    (-0.10, -0.26),
                    (-0.20, -0.26),
                    (-0.20, -0.08),
                    (-0.28, 0.0),
                    (-0.20, 0.08),
                    (-0.20, 0.26),
                    (-0.10, 0.26),
                ]);
                poly(&[
                    (0.10, -0.26),
                    (0.20, -0.26),
                    (0.20, -0.08),
                    (0.28, 0.0),
                    (0.20, 0.08),
                    (0.20, 0.26),
                    (0.10, 0.26),
                ]);
            }
            TextSubtype::Markdown => {
                // 标题条 + 列表点：Markdown 结构
                poly(&[(-0.26, -0.20), (0.26, -0.20)]);
                poly(&[(-0.26, -0.02), (0.10, -0.02)]);
                painter.circle_filled(p(-0.22, 0.18), (s * 0.05).max(1.2), fg);
                poly(&[(-0.10, 0.18), (0.26, 0.18)]);
            }
            TextSubtype::Table => {
                let x0 = cx - 0.27 * s;
                let y0 = cy - 0.25 * s;
                let w = 0.54 * s;
                let h = 0.50 * s;
                let rect = slot.rect(x0, y0, w, h);
                painter.add(
                    RectShape::stroke(
                        rect,
                        cr(2.5),
                        Stroke::new(sw * 0.85, fg),
                        StrokeKind::Inside,
                    )
                    .with_angle(slot.rot),
                );
                for rx in [1.0 / 3.0, 2.0 / 3.0] {
                    let x = x0 + w * rx;
                    painter.line_segment(
                        [slot.map(x, y0), slot.map(x, y0 + h)],
                        Stroke::new(sw * 0.7, fg),
                    );
                }
                let y = y0 + h * 0.42;
                painter.line_segment(
                    [slot.map(x0, y), slot.map(x0 + w, y)],
                    Stroke::new(sw * 0.7, fg),
                );
            }
            TextSubtype::Color => {
                let ring = fade(Color32::WHITE, 0.85 * opacity);
                painter.circle_stroke(
                    slot.map(cx, cy),
                    s * 0.30,
                    Stroke::new(sw * 0.85, ring),
                );
            }
            _ => {
                for (oy, half) in [(-0.19, 0.26), (0.0, 0.19), (0.19, 0.23)] {
                    let rect = slot.rect(
                        cx - half * s,
                        cy + oy * s - (sw * 0.7),
                        half * 2.0 * s,
                        sw * 1.5,
                    );
                    painter.add(
                        RectShape::new(rect, cr(sw * 0.8), fg, Stroke::NONE, StrokeKind::Inside)
                            .with_angle(slot.rot),
                    );
                }
            }
        },
    }
}

fn fill_tile(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    fill: Color32,
    stroke: Stroke,
) {
    paint_rect(painter, slot, x, y, w, h, radius, fill, stroke);
    // 顶部细内高光，让色块看起来有玻璃质感
    if w > 6.0 && h > 6.0 {
        let inner = slot.rect(x + 1.0, y + 1.0, w - 2.0, h - 2.0);
        painter.add(
            RectShape::stroke(
                inner,
                cr((radius - 1.0).max(0.0)),
                Stroke::new(1.0, rgba(255, 255, 255, 0.10)),
                StrokeKind::Inside,
            )
            .with_angle(slot.rot),
        );
    }
}

/// 紧凑条类型短标签（角标化类型标识，替代过去的纯色点）。
fn compact_chip(row: &ClipRow, subtype: TextSubtype) -> String {
    match row.kind {
        ContentKind::Image => {
            let ext = row
                .image_path
                .as_deref()
                .map(file_ext_upper)
                .unwrap_or_default();
            if ext.is_empty() {
                "IMG".to_string()
            } else {
                ext.chars().take(4).collect()
            }
        }
        ContentKind::File => {
            let ext = row
                .paths
                .first()
                .map(|p| file_ext_upper(p))
                .unwrap_or_default();
            if ext.is_empty() {
                "FILE".to_string()
            } else {
                ext.chars().take(4).collect()
            }
        }
        ContentKind::RichText => "RICH".to_string(),
        ContentKind::Text => match subtype {
            TextSubtype::Link => "URL".to_string(),
            TextSubtype::Color => "HEX".to_string(),
            TextSubtype::Table => {
                if row.full_text.contains('\t') {
                    "TSV".to_string()
                } else {
                    "CSV".to_string()
                }
            }
            TextSubtype::Code => "CODE".to_string(),
            TextSubtype::Json => "JSON".to_string(),
            TextSubtype::Markdown => "MD".to_string(),
            TextSubtype::Text => "TXT".to_string(),
            TextSubtype::Rich => "RICH".to_string(),
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_compact_content(
    painter: &Painter,
    slot: &Slot,
    row: &ClipRow,
    subtype: TextSubtype,
    style: &FanStyle,
    thumbs: &HashMap<String, ThumbState>,
    opacity: f32,
    hover_t: f32,
    number: Option<usize>,
) {
    if opacity <= 0.002 {
        return;
    }
    let h = slot.height;
    let pad = 8.0_f32;
    let base = kind_base_color(row, subtype);
    let hover_t = hover_t.clamp(0.0, 1.0);

    // 图片：等比缩略图（宽图块宽可扩到 44，条高不变；2026-12-26 去除 cover 裁切）
    let is_image = row.kind == ContentKind::Image;
    let tile_w = if is_image && image_aspect(row) > 1.4 { 44.0 } else { 26.0 };
    let tile_h = 26.0_f32;
    let tile_y = (h - tile_h) * 0.5;

    let ready = if is_image {
        row.image_path
            .as_ref()
            .and_then(|p| thumbs.get(p))
            .and_then(|s| match s {
                ThumbState::Ready(tex, dom) => Some((tex, *dom)),
                _ => None,
            })
    } else {
        None
    };

    if let Some((tex, dom)) = ready {
        paint_contain_tex(
            painter,
            slot,
            pad,
            tile_y,
            tile_w,
            tile_h,
            7.5,
            tex,
            dom,
            opacity,
            Stroke::new(1.0, style.tile_stroke(opacity)),
        );
    } else if subtype == TextSubtype::Color && row.kind == ContentKind::Text {
        let (color, _) = parse_color_value(&row.full_text)
            .unwrap_or((Color32::from_rgb(240, 96, 110), String::new()));
        fill_tile(
            painter,
            slot,
            pad,
            tile_y,
            tile_w,
            tile_h,
            7.5,
            fade(color, opacity),
            Stroke::new(1.0, fade(Color32::WHITE, 0.28 * opacity)),
        );
        draw_type_icon(
            painter,
            slot,
            pad + tile_w * 0.5,
            tile_y + tile_h * 0.5,
            tile_w * 0.72,
            row,
            subtype,
            style,
            opacity,
        );
    } else {
        let tile_fill = mix(style.tile_bg(base), base, 0.05 * hover_t);
        fill_tile(
            painter,
            slot,
            pad,
            tile_y,
            tile_w,
            tile_h,
            7.5,
            fade(tile_fill, opacity),
            Stroke::new(1.0, style.tile_stroke(opacity)),
        );
        draw_type_icon(
            painter,
            slot,
            pad + tile_w * 0.5,
            tile_y + tile_h * 0.5,
            if is_image { tile_w * 0.78 } else { tile_w * 0.80 },
            row,
            subtype,
            style,
            opacity,
        );
    }

    // 类型短标签 chip
    let chip = compact_chip(row, subtype);
    let chip_font = FontId::new(7.5, FontFamily::Monospace);
    let chip_galley = painter.layout_no_wrap(
        chip.clone(),
        chip_font,
        fade(style.tile_fg(base), opacity),
    );
    let chip_w = (chip_galley.size().x + 8.0).max(20.0);
    let chip_h = 13.0_f32;
    let chip_x = pad + tile_w + 6.0;
    let chip_y = (h - chip_h) * 0.5;
    paint_rect(
        painter,
        slot,
        chip_x,
        chip_y,
        chip_w,
        chip_h,
        4.0,
        fade(mix(style.tile_bg(base), base, 0.16), opacity * 0.92),
        Stroke::new(1.0, style.tile_stroke(opacity * 0.8)),
    );
    paint_galley(
        painter,
        slot,
        chip_x + (chip_w - chip_galley.size().x) * 0.5,
        chip_y + (chip_h - chip_galley.size().y) * 0.5,
        chip_galley,
        fade(style.tile_fg(base), opacity),
    );

    let title = compact_title(row, subtype);
    let tx = chip_x + chip_w + 6.0;
    let max_w = (slot.width - tx - 10.0).max(12.0);
    let color = fade(style.compact_title(slot.active, hover_t), opacity);
    let galley = layout_ellipsis(
        painter,
        &title,
        FontId::proportional(11.5),
        color,
        max_w,
    );
    let gh = galley.size().y;
    paint_galley(painter, slot, tx, (h - gh) * 0.5, galley, color);

    // 数字直选角标：最近 1-9 条在左上角显示数字徽章（按数字=选中，空格粘贴）
    if let Some(n) = number.filter(|n| *n <= 9) {
        let c = slot.map(10.0, 4.0);
        painter.circle_filled(c, 7.5, fade(style.pal.accent, opacity));
        painter.circle_stroke(c, 7.5, Stroke::new(1.0, fade(Color32::WHITE, 0.55 * opacity)));
        let g = painter.layout_no_wrap(
            n.to_string(),
            FontId::new(8.5, FontFamily::Monospace),
            fade(Color32::WHITE, opacity),
        );
        paint_galley_centered(painter, slot, 10.0, 4.0, g, fade(Color32::WHITE, opacity), 0.0);
    }
}

fn compact_title(row: &ClipRow, subtype: TextSubtype) -> String {
    match row.kind {
        ContentKind::Image => {
            if row.image_w > 0 && row.image_h > 0 {
                format!("图片 {}×{}", row.image_w, row.image_h)
            } else {
                "剪贴板图片".into()
            }
        }
        ContentKind::File => {
            if row.paths.is_empty() {
                "文件".into()
            } else if row.paths.len() > 1 {
                format!(
                    "{} 等 {} 个文件",
                    file_name_of(&row.paths[0]),
                    row.paths.len()
                )
            } else {
                file_name_of(&row.paths[0])
            }
        }
        ContentKind::RichText => {
            let first = non_empty_lines(&row.full_text, 1)
                .first()
                .cloned()
                .unwrap_or_else(|| "富文本".into());
            single_line(&first)
        }
        ContentKind::Text => match subtype {
            TextSubtype::Link => {
                let first = non_empty_lines(&row.full_text, 1)
                    .first()
                    .cloned()
                    .unwrap_or_default();
                extract_domain(&first).unwrap_or_else(|| single_line(&first))
            }
            TextSubtype::Color => parse_color_value(&row.full_text)
                .map(|(_, hex)| format!("颜色 {hex}"))
                .unwrap_or_else(|| "颜色".into()),
            TextSubtype::Table => "表格".into(),
            TextSubtype::Json => {
                let total = row.full_text.lines().count().max(1);
                format!("JSON · {total} 行")
            }
            TextSubtype::Markdown => {
                let first = non_empty_lines(&row.full_text, 1)
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "Markdown".into());
                let stripped = first.trim_start_matches('#').trim();
                single_line(if stripped.is_empty() { &first } else { stripped })
            }
            TextSubtype::Code => {
                let first = non_empty_lines(&row.full_text, 1)
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "代码".into());
                single_line(&first)
            }
            _ => {
                let first = non_empty_lines(&row.full_text, 1)
                    .first()
                    .cloned()
                    .unwrap_or_else(|| row.preview.clone());
                single_line(&first)
            }
        },
    }
}

/// 展开卡/预览卡分派（2026-12-26 适配重做）：
/// - 文本/富文本/Markdown → 全卡 prose；表格 → 全卡 mini 表格（6 列 × 至多 6 行）；
/// - 代码/JSON → 全卡编辑器（syntect 高亮，行数随卡片高度）；
/// - 图片 → 等比相框（宽高比决定卡片分档），预览档整幅大图 + 信息条；
/// - 文件/链接/颜色 → 视觉区（随卡片宽度自适应）+ 文本列。
#[allow(clippy::too_many_arguments)]
fn draw_expanded_content(
    painter: &Painter,
    slot: &Slot,
    row: &ClipRow,
    subtype: TextSubtype,
    style: &FanStyle,
    file_meta: &HashMap<String, FileProbe>,
    thumbs: &HashMap<String, ThumbState>,
    json_text: Option<&str>,
    opacity: f32,
) {
    if opacity <= 0.002 {
        return;
    }
    match row.kind {
        ContentKind::Image => {
            draw_image_card(painter, slot, row, subtype, style, file_meta, thumbs, opacity);
        }
        ContentKind::File => {
            draw_two_column_card(
                painter,
                slot,
                row,
                subtype,
                style,
                file_meta,
                thumbs,
                opacity,
            );
        }
        ContentKind::RichText | ContentKind::Text => match subtype {
            TextSubtype::Table => draw_table_card(painter, slot, row, style, opacity),
            TextSubtype::Code | TextSubtype::Json => {
                draw_code_card(painter, slot, row, subtype, style, json_text, opacity)
            }
            TextSubtype::Link | TextSubtype::Color => {
                draw_two_column_card(
                    painter,
                    slot,
                    row,
                    subtype,
                    style,
                    file_meta,
                    thumbs,
                    opacity,
                );
            }
            _ => draw_prose_card(painter, slot, row, subtype, style, opacity),
        },
    }
}

/// 两栏卡：左视觉区（随卡片宽度自适应）+ 分隔竖线 + 信息文本列。
/// 文件 / 链接 / 颜色三类走这个布局。
#[allow(clippy::too_many_arguments)]
fn draw_two_column_card(
    painter: &Painter,
    slot: &Slot,
    row: &ClipRow,
    subtype: TextSubtype,
    style: &FanStyle,
    file_meta: &HashMap<String, FileProbe>,
    thumbs: &HashMap<String, ThumbState>,
    opacity: f32,
) {
    let pad_l = 10.0_f32;
    let pad_t = 10.0_f32;
    let pad_r = 14.0_f32;
    let inner_h = (slot.height - pad_t - 10.0).max(10.0);
    let vis_w = if slot.width >= 380.0 { 140.0 } else { 112.0 };
    draw_active_visual(
        painter,
        slot,
        pad_l,
        pad_t,
        vis_w,
        inner_h,
        row,
        subtype,
        style,
        file_meta,
        thumbs,
        opacity,
    );
    let text_x = pad_l + vis_w + 12.0;
    let text_w = (slot.width - text_x - pad_r).max(12.0);
    if text_w < 20.0 {
        return;
    }
    // 参考设计 img-info 的 border-left：视觉区与文本列之间的分隔竖线
    painter.line_segment(
        [
            slot.map(text_x - 6.0, pad_t + 3.0),
            slot.map(text_x - 6.0, pad_t + inner_h - 3.0),
        ],
        Stroke::new(1.0, fade(style.separator(), opacity)),
    );
    draw_text_column(
        painter,
        slot,
        text_x,
        pad_t,
        text_w,
        inner_h,
        row,
        subtype,
        file_meta,
        style,
        opacity,
    );
}

/// 视觉区右侧的文本列（标题 + 按高度自适应的行数，整体垂直居中）。
#[allow(clippy::too_many_arguments)]
fn draw_text_column(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y0: f32,
    col_w: f32,
    col_h: f32,
    row: &ClipRow,
    subtype: TextSubtype,
    file_meta: &HashMap<String, FileProbe>,
    style: &FanStyle,
    opacity: f32,
) {
    let card = build_card_text(row, subtype, file_meta);
    let title_color = fade(style.pal.text, opacity);
    let body_font = FontId::proportional(11.3);
    let title_galley = layout_ellipsis(
        painter,
        &card.title,
        FontId::proportional(14.5),
        title_color,
        col_w,
    );
    let title_h = title_galley.size().y;
    let line_gap = 3.5_f32;
    let title_gap = 5.0_f32;
    let avail = (col_h - title_h - title_gap).max(0.0);
    let mut line_galleys: Vec<(std::sync::Arc<egui::Galley>, Color32)> = Vec::new();
    let mut used = 0.0_f32;
    for line in card.lines.iter() {
        let color = fade(style.line_color(line.tone), opacity);
        let galley = layout_ellipsis(painter, &line.text, body_font.clone(), color, col_w);
        let step = galley.size().y + line_gap;
        if !line_galleys.is_empty() && used + step > avail {
            break;
        }
        used += step;
        line_galleys.push((galley, color));
        if line_galleys.len() >= 6 {
            break;
        }
    }
    let lines_h: f32 = line_galleys
        .iter()
        .map(|(g, _)| g.size().y)
        .sum::<f32>()
        + line_gap * line_galleys.len().saturating_sub(1) as f32;
    let total_h = title_h
        + if line_galleys.is_empty() {
            0.0
        } else {
            title_gap + lines_h
        };
    let mut y = y0 + ((col_h - total_h) * 0.5).max(0.0);
    paint_galley(painter, slot, x, y, title_galley, title_color);
    y += title_h + title_gap;
    for (galley, color) in line_galleys {
        let gh = galley.size().y;
        paint_galley(painter, slot, x, y, galley, color);
        y += gh + line_gap;
    }
}

/// 图片卡：等比完整显示（白边相框 + 主色留白），不再裁切。
/// 展开档 = 等比相框 + 信息文本列；预览档（高 ≥236）= 整幅大图 + 底部信息条。
#[allow(clippy::too_many_arguments)]
fn draw_image_card(
    painter: &Painter,
    slot: &Slot,
    row: &ClipRow,
    subtype: TextSubtype,
    style: &FanStyle,
    file_meta: &HashMap<String, FileProbe>,
    thumbs: &HashMap<String, ThumbState>,
    opacity: f32,
) {
    let w = slot.width;
    let h = slot.height;
    let thumb_state = row
        .image_path
        .as_ref()
        .map(|p| thumbs.get(p).unwrap_or(&ThumbState::Loading));
    let Some(ThumbState::Ready(tex, dom)) = thumb_state else {
        // 加载 / 失败 / 无路径：图标 + 状态文案居中（失败时保留"空格仍可粘贴"提示）
        draw_type_icon(
            painter,
            slot,
            w * 0.5,
            h * 0.34,
            30.0,
            row,
            subtype,
            style,
            opacity * 0.7,
        );
        let (label, color, hint) = match thumb_state {
            Some(ThumbState::Failed(reason)) => (reason.clone(), style.pal.danger, true),
            Some(ThumbState::Loading) => ("加载预览…".to_string(), style.pal.muted, false),
            _ => ("无图片预览".to_string(), style.pal.muted, false),
        };
        paint_label_centered(
            painter,
            slot,
            w * 0.5,
            h * 0.56,
            &label,
            FontId::proportional(10.5),
            fade(color, opacity),
            w - 20.0,
        );
        if hint {
            paint_label_centered(
                painter,
                slot,
                w * 0.5,
                h * 0.70,
                "空格仍可粘贴",
                FontId::proportional(9.0),
                fade(style.pal.muted, opacity),
                w - 20.0,
            );
        }
        return;
    };
    let size = tex.resolution();
    let (tw, th) = (size[0] as f32, size[1] as f32);
    let preview = h >= 236.0;
    let ext = row
        .image_path
        .as_ref()
        .map(|p| {
            let ext = file_ext_upper(p);
            if ext.is_empty() { "PNG".to_string() } else { ext }
        })
        .unwrap_or_else(|| "PNG".into());
    if preview {
        // 预览档：整幅大图相框 + 底部信息条
        let pad = 12.0_f32;
        let meta_h = 28.0_f32;
        let area_w = (w - pad * 2.0 - 6.0).max(20.0);
        let area_h = (h - pad * 2.0 - meta_h - 6.0).max(20.0);
        let (ix, iy, iw, ih) = contain_box(
            w * 0.5 - area_w * 0.5 + 3.0,
            pad + 3.0,
            area_w,
            area_h,
            tw,
            th,
        );
        let st_cx = ix + iw * 0.5;
        let st_cy = iy + ih * 0.5;
        paint_rect_at(
            painter,
            slot,
            st_cx,
            st_cy + 4.0,
            iw + 8.0,
            ih + 8.0,
            12.0,
            fade(style.projection(), opacity),
            Stroke::NONE,
            0.0,
        );
        paint_rect_at(
            painter,
            slot,
            st_cx,
            st_cy,
            iw + 5.0,
            ih + 5.0,
            10.0,
            fade(Color32::WHITE, 0.94 * opacity),
            Stroke::new(1.0, style.tile_stroke(opacity)),
            0.0,
        );
        paint_contain_tex(painter, slot, ix, iy, iw, ih, 7.0, tex, *dom, opacity, Stroke::NONE);
        paint_gloss_triangle(painter, slot, ix, iy, iw, ih * 0.4, style.gloss_alpha(), opacity);
        draw_pill_label(
            painter,
            slot,
            ix + 21.0,
            iy + ih - 11.0,
            46.0,
            &ext,
            FontId::new(8.5, FontFamily::Proportional),
            fade(Color32::WHITE, opacity),
            rgba(0, 0, 0, 0.60),
            Stroke::NONE,
            opacity,
        );
        let dims = if row.image_w > 0 && row.image_h > 0 {
            format!("{} × {}", row.image_w, row.image_h)
        } else {
            String::new()
        };
        let sz = row
            .image_path
            .as_ref()
            .and_then(|p| file_meta.get(p))
            .filter(|p| p.exists)
            .map(|p| format_file_size(p.len))
            .unwrap_or_default();
        let mut meta_parts: Vec<String> = Vec::new();
        if !dims.is_empty() {
            meta_parts.push(dims);
        }
        if !sz.is_empty() {
            meta_parts.push(sz);
        }
        let meta = meta_line(row);
        if !meta.is_empty() {
            meta_parts.push(meta);
        }
        let meta_g = layout_ellipsis(
            painter,
            &meta_parts.join(" · "),
            FontId::proportional(10.0),
            fade(style.pal.muted, opacity),
            w - pad * 2.0,
        );
        paint_galley(
            painter,
            slot,
            w * 0.5 - meta_g.size().x * 0.5,
            h - meta_h + 2.0,
            meta_g,
            fade(style.pal.muted, opacity),
        );
    } else {
        // 展开档：等比相框 + 信息文本列（视觉区宽随卡片分档变化）
        let pad_l = 10.0_f32;
        let pad_t = 10.0_f32;
        let pad_r = 14.0_f32;
        let inner_h = (h - pad_t - 10.0).max(10.0);
        let vis_w = (w - 206.0).clamp(96.0, 240.0);
        let (ix, iy, iw, ih) = contain_box(
            pad_l + 3.0,
            pad_t + 3.0,
            (vis_w - 6.0).max(20.0),
            (inner_h - 6.0).max(20.0),
            tw,
            th,
        );
        let st_cx = ix + iw * 0.5;
        let st_cy = iy + ih * 0.5;
        paint_rect_at(
            painter,
            slot,
            st_cx,
            st_cy + 4.5,
            iw + 8.0,
            ih + 8.0,
            10.0,
            fade(style.projection(), opacity),
            Stroke::NONE,
            0.0,
        );
        paint_rect_at(
            painter,
            slot,
            st_cx,
            st_cy,
            iw + 5.0,
            ih + 5.0,
            9.0,
            fade(Color32::WHITE, 0.94 * opacity),
            Stroke::new(1.0, style.tile_stroke(opacity)),
            0.0,
        );
        paint_contain_tex(painter, slot, ix, iy, iw, ih, 7.0, tex, *dom, opacity, Stroke::NONE);
        paint_gloss_triangle(painter, slot, ix, iy, iw, ih * 0.45, style.gloss_alpha(), opacity);
        draw_pill_label(
            painter,
            slot,
            ix + 21.0,
            iy + ih - 11.0,
            46.0,
            &ext,
            FontId::new(8.5, FontFamily::Proportional),
            fade(Color32::WHITE, opacity),
            rgba(0, 0, 0, 0.60),
            Stroke::NONE,
            opacity,
        );
        let text_x = pad_l + vis_w + 12.0;
        let text_w = (w - text_x - pad_r).max(12.0);
        if text_w < 20.0 {
            return;
        }
        painter.line_segment(
            [
                slot.map(text_x - 6.0, pad_t + 3.0),
                slot.map(text_x - 6.0, pad_t + inner_h - 3.0),
            ],
            Stroke::new(1.0, fade(style.separator(), opacity)),
        );
        draw_text_column(
            painter,
            slot,
            text_x,
            pad_t,
            text_w,
            inner_h,
            row,
            subtype,
            file_meta,
            style,
            opacity,
        );
    }
}

/// 代码 / JSON 全卡编辑器：顶栏三点 + 行数标签，正文 syntect 高亮（行数随卡片高度），
/// 预览档（高 ≥240）底部附来源信息条。
#[allow(clippy::too_many_arguments)]
fn draw_code_card(
    painter: &Painter,
    slot: &Slot,
    row: &ClipRow,
    subtype: TextSubtype,
    style: &FanStyle,
    json_text: Option<&str>,
    opacity: f32,
) {
    let w = slot.width;
    let h = slot.height;
    let base = kind_base_color(row, subtype);
    let bg = if style.dark {
        Color32::from_rgb(15, 14, 22)
    } else {
        Color32::from_rgb(26, 24, 36)
    };
    paint_rect(
        painter,
        slot,
        0.0,
        0.0,
        w,
        h,
        13.0,
        fade(bg, opacity),
        Stroke::new(1.0, style.tile_stroke(opacity)),
    );
    let dots = [
        Color32::from_rgb(236, 106, 94),
        Color32::from_rgb(236, 184, 88),
        Color32::from_rgb(98, 196, 118),
    ];
    for (i, c) in dots.iter().enumerate() {
        painter.circle_filled(
            slot.map(14.0 + i as f32 * 8.0, 12.0),
            2.3,
            fade(*c, opacity * 0.82),
        );
    }
    let body_src = match subtype {
        TextSubtype::Json => json_text.unwrap_or(&row.full_text).to_string(),
        _ => row.full_text.clone(),
    };
    let raw_lines: Vec<String> = body_src
        .lines()
        .map(|l| l.trim_end().to_string())
        .skip_while(|l| l.trim().is_empty())
        .collect();
    let label = match subtype {
        TextSubtype::Json => format!("JSON · {} 行", raw_lines.len().max(1)),
        _ => format!("{} 行", raw_lines.len().max(1)),
    };
    let label_color = fade(mix(base, Color32::WHITE, 0.42), opacity * 0.85);
    let label_g = painter.layout_no_wrap(label, FontId::new(8.5, FontFamily::Monospace), label_color);
    paint_galley(
        painter,
        slot,
        w - 12.0 - label_g.size().x,
        8.0,
        label_g,
        label_color,
    );
    painter.line_segment(
        [slot.map(8.0, 21.0), slot.map(w - 8.0, 21.0)],
        Stroke::new(1.0, rgba(255, 255, 255, 0.07 * opacity)),
    );
    let mono_size = if h >= 240.0 { 10.0 } else { 8.8 };
    let mono = FontId::new(mono_size, FontFamily::Monospace);
    let meta_h = if h >= 240.0 { 26.0 } else { 0.0 };
    let body_top = 26.0_f32;
    let body_bottom = h - meta_h - 8.0;
    if raw_lines.is_empty() {
        for i in 0..4 {
            paint_rect(
                painter,
                slot,
                10.0,
                27.0 + i as f32 * 14.0,
                (w - 22.0) * (0.72 - i as f32 * 0.10),
                4.5,
                2.2,
                rgba(255, 255, 255, 0.13 * opacity),
                Stroke::NONE,
            );
        }
        return;
    }
    let probe = painter.layout_no_wrap("Mg".to_string(), mono.clone(), Color32::WHITE);
    let adv = probe.size().y + 2.0;
    let max_lines = (((body_bottom - body_top) / adv).floor() as usize).clamp(1, 18);
    let lines: Vec<String> = raw_lines.iter().take(max_lines).cloned().collect();
    let lang = match subtype {
        TextSubtype::Json => "JSON",
        _ => guess_syntax_name(&row.full_text),
    };
    let number_color = fade(mix(base, Color32::WHITE, 0.28), opacity * 0.62);
    let code_x = 30.0_f32;
    let max_w = (w - code_x - 10.0).max(20.0);
    let galleys = highlighted_code_lines(painter, &lines, lang, &mono, max_w, opacity);
    let mut y = body_top;
    for (i, g) in galleys.iter().enumerate() {
        if y + g.size().y > body_bottom {
            break;
        }
        let num = format!("{:02}", i + 1);
        let num_g = painter.layout_no_wrap(num, mono.clone(), number_color);
        paint_galley(painter, slot, 8.0, y, num_g, number_color);
        paint_galley(painter, slot, code_x, y, g.clone(), Color32::WHITE);
        y += adv;
    }
    if meta_h > 0.0 {
        let meta_g = painter.layout_no_wrap(
            meta_line(row),
            FontId::proportional(9.5),
            fade(style.pal.muted, opacity),
        );
        paint_galley(
            painter,
            slot,
            14.0,
            h - 18.0,
            meta_g,
            fade(style.pal.muted, opacity),
        );
    }
}

fn paint_visual_panel(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    style: &FanStyle,
    tint: Color32,
    opacity: f32,
) {
    let fill = if style.dark {
        mix(style.neutral_tile_bg(), tint, 0.10)
    } else {
        mix(style.neutral_tile_bg(), tint, 0.06)
    };
    paint_rect(
        painter,
        slot,
        x,
        y,
        w,
        h,
        radius,
        fade(fill, opacity),
        Stroke::new(1.0, style.tile_stroke(opacity)),
    );
    let inner = slot.rect(x + 1.0, y + 1.0, (w - 2.0).max(0.0), (h - 2.0).max(0.0));
    let hl = if style.dark {
        rgba(255, 255, 255, 0.06 * opacity)
    } else {
        rgba(255, 255, 255, 0.35 * opacity)
    };
    painter.add(
        RectShape::stroke(
            inner,
            cr((radius - 1.0).max(0.0)),
            Stroke::new(1.0, hl),
            StrokeKind::Inside,
        )
        .with_angle(slot.rot),
    );
}

/// 参考视觉 §5/§6：纯文本/富文本/Markdown 全卡布局——左渐变引用竖条 + 标题/字数 + 真实摘要 + 来源。
/// 内容块整体垂直居中：单行文本不会出现"标题贴顶、来源贴底、中间空洞"的散架布局。
/// 2026-12-26：正文行数随卡片高度自适应（展开 ~4 行，预览档最多 9 行）。
fn draw_prose_card(
    painter: &Painter,
    slot: &Slot,
    row: &ClipRow,
    subtype: TextSubtype,
    style: &FanStyle,
    opacity: f32,
) {
    let w = slot.width;
    let h = slot.height;
    let base = kind_base_color(row, subtype);
    let content = non_empty_lines(&row.full_text, 10);
    if content.is_empty() {
        return;
    }
    let is_rich = subtype == TextSubtype::Rich;
    let is_md = subtype == TextSubtype::Markdown;
    let bar_w = if is_rich {
        3.0
    } else if is_md {
        3.5
    } else {
        4.5
    };
    paint_quote_bar(painter, slot, 11.0, 15.0, h - 15.0, bar_w, base, opacity);
    let tx = 25.0_f32;
    let title_font = FontId::proportional(if is_rich { 14.5 } else { 14.0 });
    let title_color = fade(style.pal.text, opacity);
    let title_text = if is_md {
        let first = &content[0];
        let stripped = first.trim_start_matches('#').trim();
        single_line(if stripped.is_empty() { first } else { stripped })
    } else {
        single_line(&content[0])
    };
    let title_g = layout_ellipsis(painter, &title_text, title_font, title_color, w - tx - 64.0);
    let title_h = title_g.size().y;
    let muted_color = fade(style.pal.muted, opacity);
    let chars_g = if !is_rich && row.char_count > 0 {
        Some(painter.layout_no_wrap(
            format!("{} 字", row.char_count),
            FontId::new(9.5, FontFamily::Monospace),
            muted_color,
        ))
    } else {
        None
    };
    let body_font = FontId::proportional(11.3);
    let body_color = fade(style.line_color(LineTone::Normal), opacity);
    let body_max = (((h - 78.0) / 20.5).floor() as usize).clamp(2, 9);
    let body_galleys: Vec<std::sync::Arc<egui::Galley>> = content
        .iter()
        .skip(1)
        .take(body_max)
        .map(|line| layout_ellipsis(painter, line, body_font.clone(), body_color, w - tx - 16.0))
        .collect();
    let src_g = painter.layout_no_wrap(meta_line(row), FontId::proportional(10.0), muted_color);

    // 先算内容总高再整体居中（上下各留至少 12px）
    let title_gap = 6.0_f32;
    let line_gap = 5.5_f32;
    let src_gap = 9.0_f32;
    let body_h: f32 = body_galleys
        .iter()
        .map(|g| g.size().y)
        .sum::<f32>()
        + line_gap * body_galleys.len().saturating_sub(1) as f32;
    let body_part = if body_galleys.is_empty() {
        0.0
    } else {
        title_gap + body_h + src_gap
    };
    let total_h = title_h + body_part + src_g.size().y;
    let y0 = ((h - total_h) * 0.5).clamp(12.0, (h - total_h - 12.0).max(12.0));
    paint_galley(painter, slot, tx, y0, title_g, title_color);
    if let Some(g) = &chars_g {
        let cy_off = ((title_h - g.size().y).max(0.0)) * 0.5;
        paint_galley(painter, slot, w - 14.0 - g.size().x, y0 + cy_off, g.clone(), muted_color);
    }
    let mut y = y0 + title_h + title_gap;
    for g in &body_galleys {
        let gh = g.size().y;
        paint_galley(painter, slot, tx, y, g.clone(), body_color);
        y += gh + line_gap;
    }
    let src_y = y0 + title_h + body_part;
    paint_galley(painter, slot, tx, src_y, src_g, muted_color);
}

/// 参考视觉 §7：表格全卡布局——标题 + 真实 mini 表格（表头类型色染底 + 数据行 + 分隔线）。
/// 2026-12-26：列扩到 6、数据行随卡片高度（最多 6 行）；滚轮被切卡占用，不做内部滚动。
fn draw_table_card(
    painter: &Painter,
    slot: &Slot,
    row: &ClipRow,
    style: &FanStyle,
    opacity: f32,
) {
    let w = slot.width;
    let h = slot.height;
    let base = kind_base_color(row, TextSubtype::Table);
    let (headers, rows) = parse_table(&row.full_text, 7);
    let cols = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);
    let show_cols = cols.min(6);
    let title_color = fade(style.pal.text, opacity);
    let title_g = painter.layout_no_wrap(
        format!("表格 · {} 行 × {} 列", rows.len(), cols),
        FontId::proportional(12.5),
        title_color,
    );
    paint_galley(painter, slot, 14.0, 11.0, title_g, title_color);
    let row_h = 21.0_f32;
    let ty = 32.0_f32;
    let avail = (h - ty - 8.0).max(row_h * 3.0);
    let show_rows = ((avail / row_h).floor() as usize)
        .saturating_sub(1)
        .clamp(2, 6);
    let dim_color = fade(style.pal.muted, opacity);
    let dim_g = painter.layout_no_wrap(
        format!("{}×{} 预览", rows.len().min(show_rows), cols.min(show_cols)),
        FontId::new(9.5, FontFamily::Monospace),
        dim_color,
    );
    paint_galley(painter, slot, w - 14.0 - dim_g.size().x, 12.5, dim_g, dim_color);

    let tx0 = 14.0_f32;
    let tw = w - 28.0;
    let cw = tw / show_cols as f32;
    painter.add(
        RectShape::new(
            slot.rect(tx0, ty, tw, row_h),
            cr4(6.0, 6.0, 0.0, 0.0),
            fade(base, (if style.dark { 0.20 } else { 0.13 }) * opacity),
            Stroke::NONE,
            StrokeKind::Inside,
        )
        .with_angle(slot.rot),
    );
    let head_color = fade(mix(base, style.pal.text, 0.35), opacity);
    for c in 0..show_cols {
        let text = headers.get(c).cloned().unwrap_or_default();
        let g = layout_ellipsis(painter, &text, FontId::proportional(9.5), head_color, cw - 10.0);
        paint_galley(painter, slot, tx0 + c as f32 * cw + 5.0, ty + 4.5, g, head_color);
    }
    let body_color = fade(style.line_color(LineTone::Normal), opacity);
    let sep = fade(style.separator(), opacity);
    for r in 0..show_rows {
        let ry = ty + row_h * (r as f32 + 1.0);
        painter.line_segment(
            [slot.map(tx0, ry), slot.map(tx0 + tw, ry)],
            Stroke::new(1.0, sep),
        );
        let data = rows.get(r);
        for c in 0..show_cols {
            let text = data
                .and_then(|cells| cells.get(c).cloned())
                .unwrap_or_default();
            let g = layout_ellipsis(painter, &text, FontId::proportional(9.5), body_color, cw - 10.0);
            paint_galley(painter, slot, tx0 + c as f32 * cw + 5.0, ry + 4.5, g, body_color);
        }
    }
    let bottom = ty + row_h * (show_rows + 1) as f32;
    painter.line_segment(
        [slot.map(tx0, bottom), slot.map(tx0 + tw, bottom)],
        Stroke::new(1.0, sep),
    );
    painter.add(
        RectShape::stroke(
            slot.rect(tx0, ty, tw, row_h * (show_rows + 1) as f32),
            cr(6.0),
            Stroke::new(1.0, sep),
            StrokeKind::Inside,
        )
        .with_angle(slot.rot),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_pill_label(
    painter: &Painter,
    slot: &Slot,
    cx: f32,
    cy: f32,
    max_w: f32,
    text: &str,
    font: FontId,
    fg: Color32,
    bg: Color32,
    stroke: Stroke,
    opacity: f32,
) {
    if text.is_empty() || max_w < 8.0 {
        return;
    }
    let galley = layout_ellipsis(painter, text, font, fg, (max_w - 12.0).max(4.0));
    let bw = (galley.size().x + 12.0).min(max_w);
    let bh = (galley.size().y + 6.0).max(16.0);
    let bx = cx - bw * 0.5;
    let by = cy - bh * 0.5;
    paint_rect(
        painter,
        slot,
        bx,
        by,
        bw,
        bh,
        5.0,
        fade_rgba(bg, opacity),
        Stroke::new(stroke.width, fade(stroke.color, stroke.color.a() as f32 / 255.0 * opacity)),
    );
    paint_galley_centered(painter, slot, cx, cy, galley, fg, 0.0);
}

#[allow(clippy::too_many_arguments)]
fn draw_active_visual(
    painter: &Painter,
    slot: &Slot,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    row: &ClipRow,
    subtype: TextSubtype,
    style: &FanStyle,
    file_meta: &HashMap<String, FileProbe>,
    thumbs: &HashMap<String, ThumbState>,
    opacity: f32,
) {
    let radius = 10.0_f32;
    let base = kind_base_color(row, subtype);
    match row.kind {
        ContentKind::File => {
            let first_path = row.paths.first().map(String::as_str);
            let first_ext = first_path.map(file_ext_upper).unwrap_or_default();
            let first_probe = first_path.and_then(|p| file_meta.get(p));
            let missing_first = first_probe.map(|p| !p.exists).unwrap_or(false);
            let first_thumb = first_path
                .filter(|p| is_image_ext(&file_ext_upper(p)))
                .and_then(|p| thumbs.get(p))
                .and_then(|s| match s {
                    ThumbState::Ready(tex, dom) => Some((tex, *dom)),
                    _ => None,
                });
            let n = row.paths.len();
            // 窄托盘（多文件叠卡时不画，保留叠卡视觉）
            let draw_tray = |tint: Color32| {
                let tray_x = x + 6.0;
                let tray_w = w - 12.0;
                let tray_h = 60.0;
                let tray_y = (h - tray_h) * 0.5;
                paint_rect(
                    painter,
                    slot,
                    tray_x,
                    tray_y,
                    tray_w,
                    tray_h,
                    9.0,
                    fade(style.tray_bg(tint), opacity),
                    Stroke::new(
                        1.0,
                        fade(tint, (if style.dark { 0.48 } else { 0.30 }) * opacity),
                    ),
                );
                let tray_inner = slot.rect(
                    tray_x + 1.0,
                    tray_y + 1.0,
                    (tray_w - 2.0).max(0.0),
                    (tray_h - 2.0).max(0.0),
                );
                painter.add(
                    RectShape::stroke(
                        tray_inner,
                        cr(8.0),
                        Stroke::new(
                            1.0,
                            rgba(
                                255,
                                255,
                                255,
                                (if style.dark { 0.05 } else { 0.30 }) * opacity,
                            ),
                        ),
                        StrokeKind::Inside,
                    )
                    .with_angle(slot.rot),
                );
            };
            if n <= 1 && (first_thumb.is_some() || is_video_ext(&first_ext)) {
                // 参考视觉 §1/§2：图片文件封面立牌 / 视频文件银幕立牌
                let tint = if missing_first { style.pal.danger } else { base };
                draw_tray(tint);
                let st_w = 82.0_f32;
                let st_h = 90.0_f32;
                let st_cx = x + w * 0.5;
                let st_cy = y + h * 0.5;
                paint_rect_at(
                    painter,
                    slot,
                    st_cx,
                    st_cy + 4.5,
                    st_w + 3.0,
                    st_h + 3.0,
                    10.0,
                    fade(style.projection(), opacity),
                    Stroke::NONE,
                    0.0,
                );
                paint_rect_at(
                    painter,
                    slot,
                    st_cx,
                    st_cy,
                    st_w,
                    st_h,
                    9.0,
                    fade(Color32::WHITE, 0.94 * opacity),
                    Stroke::new(1.0, style.tile_stroke(opacity)),
                    0.0,
                );
                let ix = st_cx - st_w * 0.5 + 2.5;
                let iy = st_cy - st_h * 0.5 + 2.5;
                let iw = st_w - 5.0;
                let ih = st_h - 5.0;
                let badge = if first_ext.is_empty() {
                    "IMG".to_string()
                } else {
                    first_ext.chars().take(4).collect::<String>()
                };
                if let Some((tex, dom)) = first_thumb {
                    paint_contain_tex(
                        painter,
                        slot,
                        ix,
                        iy,
                        iw,
                        ih,
                        7.5,
                        tex,
                        dom,
                        opacity,
                        Stroke::NONE,
                    );
                    paint_gloss_triangle(
                        painter,
                        slot,
                        ix,
                        iy,
                        iw,
                        ih * 0.52,
                        style.gloss_alpha(),
                        opacity,
                    );
                } else {
                    // 视频银幕：深色底 + 播放按钮 + 底部格式/大小条 + 进度线
                    let screen = if style.dark {
                        Color32::from_rgb(17, 16, 22)
                    } else {
                        Color32::from_rgb(30, 32, 42)
                    };
                    paint_rect(painter, slot, ix, iy, iw, ih, 7.5, fade(screen, opacity), Stroke::NONE);
                    paint_gloss_triangle(
                        painter,
                        slot,
                        ix,
                        iy,
                        iw,
                        ih * 0.5,
                        style.gloss_alpha() * 0.55,
                        opacity,
                    );
                    paint_play_button(painter, slot, ix + iw * 0.5, iy + ih * 0.42, 15.0, opacity);
                    let bar_h = 21.0_f32;
                    painter.add(
                        RectShape::new(
                            slot.rect(ix, iy + ih - bar_h, iw, bar_h),
                            cr4(0.0, 0.0, 7.0, 7.0),
                            fade(rgba(0, 0, 0, 0.55), opacity),
                            Stroke::NONE,
                            StrokeKind::Inside,
                        )
                        .with_angle(slot.rot),
                    );
                    let size_text = first_probe
                        .filter(|p| p.exists)
                        .map(|p| format_file_size(p.len))
                        .unwrap_or_default();
                    let fmt_g = painter.layout_no_wrap(
                        if first_ext.is_empty() { "VIDEO".to_string() } else { first_ext.clone() },
                        FontId::new(7.5, FontFamily::Monospace),
                        fade(Color32::WHITE, 0.92 * opacity),
                    );
                    paint_galley(painter, slot, ix + 5.0, iy + ih - bar_h + 4.0, fmt_g, fade(Color32::WHITE, 0.92 * opacity));
                    if !size_text.is_empty() {
                        let sz_g = painter.layout_no_wrap(
                            size_text,
                            FontId::new(7.5, FontFamily::Monospace),
                            fade(Color32::WHITE, 0.72 * opacity),
                        );
                        paint_galley(
                            painter,
                            slot,
                            ix + iw - 5.0 - sz_g.size().x,
                            iy + ih - bar_h + 4.0,
                            sz_g,
                            fade(Color32::WHITE, 0.72 * opacity),
                        );
                    }
                    // 进度线（静态示意）
                    paint_rect(
                        painter,
                        slot,
                        ix + 5.0,
                        iy + ih - 5.5,
                        (iw - 10.0).max(4.0),
                        2.4,
                        1.2,
                        fade(rgba(255, 255, 255, 0.24), opacity),
                        Stroke::NONE,
                    );
                    paint_rect(
                        painter,
                        slot,
                        ix + 5.0,
                        iy + ih - 5.5,
                        ((iw - 10.0) * 0.38).max(3.0),
                        2.4,
                        1.2,
                        fade(base, opacity),
                        Stroke::NONE,
                    );
                }
                draw_pill_label(
                    painter,
                    slot,
                    ix + 21.0,
                    iy + ih - 11.0,
                    46.0,
                    &badge,
                    FontId::new(8.5, FontFamily::Proportional),
                    fade(Color32::WHITE, opacity),
                    rgba(0, 0, 0, 0.60),
                    Stroke::NONE,
                    opacity,
                );
            } else if n <= 1 {
                // 参考视觉 §3：单文件大号折角渐变徽章（扩展名 + 类型小字 + 拉链纹）
                draw_tray(base);
                let (sub, is_archive) = file_badge_meta(&first_ext);
                let c1 = if missing_first {
                    style.pal.danger
                } else if first_ext.is_empty() {
                    Color32::from_rgb(126, 138, 158)
                } else {
                    ext_color(&first_ext)
                };
                let c2 = mix(c1, Color32::from_rgb(14, 16, 24), 0.45);
                let bw = 62.0_f32;
                let bh = 84.0_f32;
                let bx = x + w * 0.5 - bw * 0.5;
                let by = y + h * 0.5 - bh * 0.5;
                paint_rect_at(
                    painter,
                    slot,
                    bx + bw * 0.5,
                    by + bh * 0.5 + 4.0,
                    bw + 3.0,
                    bh + 3.0,
                    10.0,
                    fade(style.projection(), opacity),
                    Stroke::NONE,
                    0.0,
                );
                paint_grad_h(painter, slot, bx, by, bw, bh, 9.0, c1, c2, opacity);
                paint_fold_corner(
                    painter,
                    slot,
                    bx,
                    by,
                    bw,
                    15.0,
                    mix(c1, Color32::WHITE, 0.34),
                    rgba(0, 0, 0, 0.32),
                    opacity,
                );
                if is_archive {
                    paint_zip_teeth(painter, slot, bx + bw * 0.5, by + 8.0, by + bh - 30.0, opacity);
                }
                let label = if first_ext.is_empty() {
                    "FILE".to_string()
                } else {
                    first_ext.chars().take(4).collect::<String>()
                };
                let fg = fade(Color32::WHITE, opacity);
                let ext_g = painter.layout_no_wrap(
                    label,
                    FontId::proportional(if first_ext.len() > 3 { 14.0 } else { 16.5 }),
                    fg,
                );
                paint_galley_centered(
                    painter,
                    slot,
                    bx + bw * 0.5,
                    by + bh * 0.42,
                    ext_g,
                    fg,
                    0.0,
                );
                let sub_g = painter.layout_no_wrap(
                    sub.to_string(),
                    FontId::new(7.5, FontFamily::Monospace),
                    fade(Color32::WHITE, 0.82 * opacity),
                );
                paint_galley_centered(
                    painter,
                    slot,
                    bx + bw * 0.5,
                    by + bh * 0.42 + 15.0,
                    sub_g,
                    fade(Color32::WHITE, 0.82 * opacity),
                    0.0,
                );
                if missing_first {
                    let danger = style.pal.danger;
                    draw_pill_label(
                        painter,
                        slot,
                        bx + bw * 0.5,
                        by + bh + 10.0,
                        76.0,
                        "文件不存在",
                        FontId::proportional(9.0),
                        fade(danger, opacity),
                        rgba(danger.r(), danger.g(), danger.b(), 0.14),
                        Stroke::new(1.0, fade(danger, 0.35)),
                        opacity,
                    );
                }
            } else {
                // 参考视觉 §4：多文件错位叠卡 + 右上 +N 角标
                let cx = x + w * 0.5;
                let sheet_w = (w * 0.56).clamp(48.0, 64.0);
                let sheet_h = (h * 0.46).clamp(32.0, 46.0);
                let cy = y + h * 0.44;
                let first_color = if missing_first {
                    style.pal.danger
                } else if first_ext.is_empty() {
                    style.pal.muted
                } else {
                    ext_color(&first_ext)
                };
                let third_color = row
                    .paths
                    .get(2)
                    .map(|p| ext_color(&file_ext_upper(p)))
                    .unwrap_or_else(|| mix(base, style.pal.muted, 0.45));
                let second_color = row
                    .paths
                    .get(1)
                    .map(|p| ext_color(&file_ext_upper(p)))
                    .unwrap_or(third_color);
                // 后两层文件卡（最多显示 3 张，体现多文件堆叠）
                paint_rect_at(
                    painter,
                    slot,
                    cx + 7.5,
                    cy - sheet_h * 0.22,
                    sheet_w * 0.94,
                    sheet_h * 0.92,
                    7.0,
                    fade(style.tile_bg(third_color), opacity * 0.42),
                    Stroke::new(1.0, style.tile_stroke(opacity * 0.42)),
                    0.09,
                );
                paint_rect_at(
                    painter,
                    slot,
                    cx + 4.0,
                    cy - sheet_h * 0.08,
                    sheet_w * 0.97,
                    sheet_h * 0.96,
                    7.0,
                    fade(style.tile_bg(second_color), opacity * 0.62),
                    Stroke::new(1.0, style.tile_stroke(opacity * 0.58)),
                    0.045,
                );
                // 顶层文件卡
                paint_rect_at(
                    painter,
                    slot,
                    cx - 3.0,
                    cy + sheet_h * 0.08,
                    sheet_w,
                    sheet_h,
                    7.5,
                    fade(style.tile_bg(first_color), opacity),
                    Stroke::new(1.0, style.tile_stroke(opacity)),
                    -0.025,
                );
                let label = if first_ext.is_empty() {
                    "FILE".to_string()
                } else {
                    first_ext.chars().take(4).collect::<String>()
                };
                let fg = fade(style.tile_fg(first_color), opacity);
                let galley = layout_ellipsis(
                    painter,
                    &label,
                    FontId::proportional(14.5),
                    fg,
                    sheet_w - 18.0,
                );
                paint_galley_centered(
                    painter,
                    slot,
                    cx - 3.0,
                    cy + sheet_h * 0.08,
                    galley,
                    fg,
                    -0.025,
                );
                // 右上角折角装饰
                let fx = cx - 3.0 + sheet_w * 0.5 - 12.0;
                let fy = cy + sheet_h * 0.08 - sheet_h * 0.5 + 5.0;
                let fold = Stroke::new(1.2, fade(first_color, opacity * 0.55));
                painter.line_segment([slot.map(fx - 12.0, fy), slot.map(fx, fy)], fold);
                painter.line_segment([slot.map(fx, fy), slot.map(fx, fy + 12.0)], fold);
                // 右上角 +N 数量角标（替代底部数量 pill）
                if missing_first {
                    draw_pill_label(
                        painter,
                        slot,
                        x + w * 0.5,
                        y + h * 0.82,
                        w - 14.0,
                        "文件不存在",
                        FontId::proportional(9.5),
                        fade(style.pal.danger, opacity),
                        rgba(style.pal.danger.r(), style.pal.danger.g(), style.pal.danger.b(), 0.14),
                        Stroke::new(1.0, fade(style.pal.danger, 0.35)),
                        opacity,
                    );
                } else {
                    let badge_text = format!("+{}", row.paths.len() - 1);
                    paint_plus_badge(
                        painter,
                        slot,
                        x + w - 4.0,
                        y + 5.0,
                        &badge_text,
                        base,
                        opacity,
                    );
                }
            }
        }
        _ => match subtype {
            TextSubtype::Link => {
                paint_visual_panel(painter, slot, x, y, w, h, radius, style, base, opacity);
                let fg = fade(mix(base, Color32::WHITE, 0.42), opacity);
                let cx = x + w * 0.5;
                let cy = y + h * 0.36;
                let r = (w * 0.21).clamp(15.0, 21.0);
                let center = slot.map(cx, cy);
                let stroke = Stroke::new(2.0, fg);
                painter.circle_stroke(center, r, stroke);
                painter.line_segment(
                    [slot.map(cx - r + 2.0, cy), slot.map(cx + r - 2.0, cy)],
                    Stroke::new(1.3, fg),
                );
                // 经线椭圆
                let rx = r * 0.44;
                let mut prev: Option<Pos2> = None;
                for i in 0..=24 {
                    let t = i as f32 / 24.0 * std::f32::consts::TAU;
                    let p = slot.map(cx + rx * t.sin(), cy - r * t.cos());
                    if let Some(pp) = prev {
                        painter.line_segment([pp, p], Stroke::new(1.3, fg));
                    }
                    prev = Some(p);
                }
                let domain = extract_domain(&row.full_text)
                    .unwrap_or_else(|| compact_title(row, subtype));
                draw_pill_label(
                    painter,
                    slot,
                    x + w * 0.5,
                    y + h * 0.79,
                    w - 14.0,
                    &domain,
                    FontId::proportional(10.0),
                    fade(style.tile_fg(base), opacity),
                    rgba(base.r(), base.g(), base.b(), 0.18),
                    Stroke::new(1.0, fade(base, 0.34)),
                    opacity,
                );
            }
            TextSubtype::Color => {
                // 参考视觉 §9：窄托盘 + 同色光晕立体色块（glow 为单层描边矩形）
                let (color, hex) = parse_color_value(&row.full_text).unwrap_or((
                    Color32::from_rgb(240, 96, 110),
                    "#F0606E".into(),
                ));
                let tray_x = x + 6.0;
                let tray_w = w - 12.0;
                let tray_h = 60.0;
                let tray_y = (h - tray_h) * 0.5;
                paint_rect(
                    painter,
                    slot,
                    tray_x,
                    tray_y,
                    tray_w,
                    tray_h,
                    9.0,
                    fade(style.tray_bg(color), opacity),
                    Stroke::new(
                        1.0,
                        fade(color, (if style.dark { 0.52 } else { 0.34 }) * opacity),
                    ),
                );
                let sw_w = 74.0_f32;
                let sw_h = 84.0_f32;
                let sw_cx = x + w * 0.5;
                let sw_cy = y + h * 0.5;
                // 同色环境光晕（单层，外扩）
                paint_rect_at(
                    painter,
                    slot,
                    sw_cx,
                    sw_cy,
                    sw_w + 10.0,
                    sw_h + 10.0,
                    15.0,
                    fade(color, 0.16 * opacity),
                    Stroke::NONE,
                    0.0,
                );
                // 白边立体色块
                paint_rect_at(
                    painter,
                    slot,
                    sw_cx,
                    sw_cy,
                    sw_w,
                    sw_h,
                    11.0,
                    fade(Color32::WHITE, 0.94 * opacity),
                    Stroke::new(1.0, style.tile_stroke(opacity)),
                    0.0,
                );
                paint_rect_at(
                    painter,
                    slot,
                    sw_cx,
                    sw_cy,
                    sw_w - 5.0,
                    sw_h - 5.0,
                    9.0,
                    fade(color, opacity),
                    Stroke::NONE,
                    0.0,
                );
                paint_gloss_triangle(
                    painter,
                    slot,
                    sw_cx - (sw_w - 5.0) * 0.5,
                    sw_cy - (sw_h - 5.0) * 0.5,
                    sw_w - 5.0,
                    (sw_h - 5.0) * 0.5,
                    style.gloss_alpha(),
                    opacity,
                );
                draw_pill_label(
                    painter,
                    slot,
                    sw_cx,
                    sw_cy + sw_h * 0.5 - 13.0,
                    56.0,
                    &hex,
                    FontId::new(9.0, FontFamily::Monospace),
                    fade(Color32::WHITE, opacity),
                    rgba(0, 0, 0, 0.58),
                    Stroke::NONE,
                    opacity,
                );
            }
            _ => {}
        },
    }
}

fn draw_empty(
    painter: &Painter,
    full: Rect,
    style: &FanStyle,
    loaded: bool,
    error: Option<&str>,
    appear: f32,
) {
    let appear = appear.clamp(0.0, 1.0);
    if appear <= 0.002 {
        return;
    }
    let title = if !loaded {
        "正在读取剪贴板历史…"
    } else if error.is_some() {
        "无法读取剪贴板历史"
    } else {
        "还没有剪贴板记录"
    };
    let sub = if let Some(err) = error {
        format!("{err} · 稍后自动重试")
    } else if loaded {
        "先复制一些内容，再呼出面板".to_string()
    } else {
        String::new()
    };
    let card_w = 360.0_f32;
    let card_h = if sub.is_empty() { 106.0 } else { 124.0 };
    let rect = Rect::from_center_size(full.center(), Vec2::new(card_w, card_h));
    let crr = cr(20.0);
    // 空状态卡随入场动画渐显（egui glow 预乘管线正确，半透明合成无黑斑）
    painter.add(RectShape::new(
        rect,
        crr,
        fade(style.card_bg(1.0, style.pal.accent, 0.0), appear),
        Stroke::new(
            1.0,
            style.card_border(1.0, appear, 0.0, style.pal.accent),
        ),
        StrokeKind::Inside,
    ));

    // 顶部圆形图标
    let icon_center = Pos2::new(rect.center().x, rect.top() + 34.0);
    let accent = if error.is_some() {
        style.pal.danger
    } else {
        style.pal.accent
    };
    painter.circle_filled(
        icon_center,
        18.0,
        rgba(accent.r(), accent.g(), accent.b(), 0.14 * appear),
    );
    painter.circle_stroke(
        icon_center,
        18.0,
        Stroke::new(1.2, rgba(accent.r(), accent.g(), accent.b(), 0.48 * appear)),
    );
    let glyph_color = fade(accent, appear);
    if error.is_some() {
        paint_centered_text_simple(
            painter,
            icon_center,
            "!",
            FontId::proportional(17.0),
            glyph_color,
        );
    } else {
        // 简约剪贴板图标
        let board = Rect::from_center_size(icon_center, Vec2::new(17.0, 21.0));
        painter.rect_stroke(
            board,
            cr(4.0),
            Stroke::new(1.5, glyph_color),
            StrokeKind::Inside,
        );
        let clip = Rect::from_center_size(
            Pos2::new(icon_center.x, board.top() + 1.0),
            Vec2::new(9.0, 5.0),
        );
        painter.rect_filled(clip, cr(2.0), fade(style.card_bg(1.0, accent, 0.0), appear));
        painter.rect_stroke(clip, cr(2.0), Stroke::new(1.4, glyph_color), StrokeKind::Inside);
        for i in 0..2 {
            let y = icon_center.y - 1.0 + i as f32 * 5.0;
            painter.line_segment(
                [
                    Pos2::new(icon_center.x - 4.5, y),
                    Pos2::new(icon_center.x + 4.5, y),
                ],
                Stroke::new(1.3, glyph_color),
            );
        }
    }

    let title_color = fade(style.pal.text, appear);
    let sub_color = fade(
        if error.is_some() {
            style.pal.danger
        } else {
            style.pal.muted
        },
        appear,
    );
    let title_galley = layout_ellipsis(
        painter,
        title,
        FontId::proportional(14.5),
        title_color,
        card_w - 32.0,
    );
    let title_h = title_galley.size().y;
    let title_y = rect.top() + 64.0;
    let tw = title_galley.size().x;
    painter.galley(
        Pos2::new(rect.center().x - tw * 0.5, title_y),
        title_galley,
        title_color,
    );
    if !sub.is_empty() {
        let sub_galley = layout_ellipsis(
            painter,
            &sub,
            FontId::proportional(11.5),
            sub_color,
            card_w - 32.0,
        );
        let sw = sub_galley.size().x;
        painter.galley(
            Pos2::new(
                rect.center().x - sw * 0.5,
                title_y + title_h + 5.0,
            ),
            sub_galley,
            sub_color,
        );
    }
}

fn paint_centered_text_simple(
    painter: &Painter,
    center: Pos2,
    text: &str,
    font: FontId,
    color: Color32,
) {
    let galley = painter.layout_no_wrap(text.to_string(), font, color);
    painter.galley(center - galley.size() * 0.5, galley, color);
}

fn fade_rgba(c: Color32, alpha: f32) -> Color32 {
    let base_a = c.a() as f32 / 255.0;
    fade(c, base_a * alpha)
}

// ───────────────────────────── 窗口外形（只保留轮盘包络区域，其余交给桌面）

/// 轮盘整体包络（origin 相对，DIP，side=+1 时扇形朝 +x）：
/// 覆盖任意滚动相位下所有可见卡条，含入场回弹约 3.6% 的半径超调、
/// 悬停抬升（2.6/1.6/0.8）与描边、抗锯齿外沿。
/// 2026-12-26 适配重做：尺寸按类型分档后，包络固定按「最大展开档 + 最大预览档」
/// 覆盖（中心 |d|≤0.55 过渡带按预览档计，邻卡让位角度全量计入），
/// 因此滚轮切换 / 切类型 / dwell 预览展开全程区域不变化，不触发 SetWindowRgn。
fn fan_envelope(count: usize, side: f32) -> Rect {
    let yield_rad = YIELD_DEG.to_radians();
    let max_d = SHOW_RANGE.min(count as f32 * 0.5);
    let mut min_x = f32::MAX;
    let mut max_x = f32::MIN;
    let mut min_y = f32::MAX;
    let mut max_y = f32::MIN;
    let steps = 64;
    for i in 0..=steps {
        let d = -max_d + (2.0 * max_d) * (i as f32) / (steps as f32);
        let abs_d = d.abs();
        let edge_fade = ((SHOW_RANGE - abs_d) / 1.38).clamp(0.0, 1.0).powf(1.25);
        if edge_fade <= 0.002 {
            continue;
        }
        let active = (-(d / 0.56).powi(2)).exp();
        let dark_t = (abs_d / 3.0).clamp(0.0, 1.0);
        let yield_w = (-((abs_d - 1.0_f32) / 0.8).powi(2)).exp() * (abs_d * 1.4).clamp(0.0, 1.0);
        let raw_angle = d.signum() * abs_d.powf(1.03) * PER_ANGLE_DEG.to_radians()
            + d.signum() * yield_rad * yield_w;
        let rot = raw_angle * side;
        let start_radius = RADIUS_BASE + abs_d * RADIUS_STEP + active * ACTIVE_LIFT;
        // 0.64 + 0.36 * ease_out_back 峰值（≈1.1）
        let appear_radius = start_radius * 1.036;
        // 预览卡只出现在中心；|d|≤0.55 的过渡带按最大预览档计
        let (width, height) = if abs_d <= 0.55 {
            (MAX_PREVIEW_W, MAX_PREVIEW_H)
        } else {
            (
                COMPACT_W - dark_t * 8.0 + active * (MAX_EXPANDED_W - COMPACT_W),
                COMPACT_H + active * (MAX_EXPANDED_H - COMPACT_H),
            )
        };
        let along = appear_radius + width * 0.5;
        let (sin, cos) = rot.sin_cos();
        let cx = cos * side * along;
        let cy = sin * side * along;
        let ex = width * 0.5 * cos.abs() + height * 0.5 * sin.abs() + 3.0;
        let ey = width * 0.5 * sin.abs() + height * 0.5 * cos.abs() + 3.0;
        min_x = min_x.min(cx - ex);
        max_x = max_x.max(cx + ex);
        min_y = min_y.min(cy - ey);
        max_y = max_y.max(cy + ey);
    }
    // 边距：跟随移动时单帧位移（快扫 ~3000px/s ≈ 25 DIP/帧）、量化步进与 AA
    const MARGIN: f32 = 44.0;
    Rect::from_min_max(
        Pos2::new(min_x - MARGIN, min_y - MARGIN),
        Pos2::new(max_x + MARGIN, max_y + MARGIN),
    )
}

/// 把窗口区域设为一个圆角矩形（客户区物理像素坐标）。
/// 区域之外不可见且鼠标点击穿透；由调用方按量化网格在内容变化时调用。
fn apply_region_rect(hwnd: isize, x0: i32, y0: i32, x1: i32, y1: i32) {
    if hwnd == 0 || x1 <= x0 || y1 <= y0 {
        return;
    }
    unsafe {
        let rgn = CreateRoundRectRgn(x0, y0, x1, y1, 56, 56);
        if rgn.0.is_null() {
            return;
        }
        let ok = SetWindowRgn(HWND(hwnd as *mut core::ffi::c_void), Some(rgn), true);
        if ok == 0 {
            let _ = DeleteObject(rgn.into());
        }
    }
}

// ───────────────────────────── 面板 App

struct FanPanelApp {
    port: u16,
    data_dir: PathBuf,
    sound_enabled: bool,
    rows: Vec<ClipRow>,
    loaded: bool,
    load_error: Option<String>,
    last_retry: Instant,

    current: f32,
    target: i64,
    velocity: f32,
    origin: Pos2,
    origin_init: bool,
    cursor: Pos2,
    side: f32,
    wheel_accum: f32,
    last_roll_sound: Instant,
    opened_at: Instant,
    closing: bool,

    monitor_origin: (i32, i32),
    scale: f32,

    shown: bool,
    hwnd_cache: isize,
    dwm_fixed: bool,
    focus_until: Option<Instant>,
    had_focus: bool,
    focus_lost_since: Option<Instant>,
    esc_was_down: bool,
    lb_was_down: bool,
    region_key: Vec<i32>,

    meta_tx: Sender<(String, FileProbe)>,
    meta_rx: Receiver<(String, FileProbe)>,
    meta_requested: HashSet<String>,
    file_meta: HashMap<String, FileProbe>,
    thumb_tx: Sender<(String, Result<(egui::ColorImage, Color32), String>)>,
    thumb_rx: Receiver<(String, Result<(egui::ColorImage, Color32), String>)>,
    thumb_cache: HashMap<String, ThumbState>,
    /// 每张卡片的悬停动画（位置 + 速度）
    hover_anim: HashMap<i64, (f32, f32)>,

    // ── 2026-12-26 适配重做：类型/尺寸分档缓存 + dwell 预览 + 数字直选
    /// 每行的子类型（fetch 时算好，避免每帧重复解析 JSON 等）
    subtypes: Vec<TextSubtype>,
    /// 每行的卡片尺寸分档
    metrics: Vec<CardMetrics>,
    /// dwell 预览：上次滚动目标（变化即重置计时）
    last_seen_target: i64,
    dwell_started: Instant,
    preview_anim: f32,
    preview_vel: f32,
    /// 正在预览的行索引（收起后对齐当前目标）
    preview_index: usize,
    /// 数字直选 1-9 的键状态位（边沿检测）
    digit_mask: u16,
    /// JSON 条目的美化文本缓存（按行 id）
    json_cache: HashMap<i64, String>,
}

impl FanPanelApp {
    fn new(
        port: u16,
        data_dir: PathBuf,
        sound_enabled: bool,
        monitor_origin: (i32, i32),
        scale: f32,
        initial_cursor: Pos2,
    ) -> Self {
        let (meta_tx, meta_rx) = mpsc::channel();
        let (thumb_tx, thumb_rx) = mpsc::channel();
        Self {
            port,
            data_dir,
            sound_enabled,
            rows: Vec::new(),
            loaded: false,
            load_error: None,
            last_retry: Instant::now() - Duration::from_secs(10),
            current: 0.0,
            target: 0,
            velocity: 0.0,
            origin: initial_cursor,
            origin_init: false,
            cursor: initial_cursor,
            side: 1.0,
            wheel_accum: 0.0,
            last_roll_sound: Instant::now() - Duration::from_secs(1),
            opened_at: Instant::now(),
            closing: false,
            monitor_origin,
            scale,
            shown: false,
            hwnd_cache: 0,
                dwm_fixed: false,
            focus_until: None,
            had_focus: false,
            focus_lost_since: None,
            esc_was_down: false,
            lb_was_down: false,
            region_key: Vec::new(),
            meta_tx,
            meta_rx,
            meta_requested: HashSet::new(),
            file_meta: HashMap::new(),
            thumb_tx,
            thumb_rx,
            thumb_cache: HashMap::new(),
            hover_anim: HashMap::new(),
            subtypes: Vec::new(),
            metrics: Vec::new(),
            last_seen_target: 0,
            dwell_started: Instant::now(),
            preview_anim: 0.0,
            preview_vel: 0.0,
            preview_index: 0,
            digit_mask: 0,
            json_cache: HashMap::new(),
        }
    }

    fn physical_cursor_local(&self) -> Pos2 {
        let (cx, cy) = zephin_core::win::cursor_position();
        Pos2::new(
            (cx - self.monitor_origin.0) as f32 / self.scale,
            (cy - self.monitor_origin.1) as f32 / self.scale,
        )
    }

    fn play_roll(&mut self) {
        if !self.sound_enabled {
            return;
        }
        let now = Instant::now();
        if now.duration_since(self.last_roll_sound) >= Duration::from_millis(70) {
            self.last_roll_sound = now;
            crate::sound::play_roll(&self.data_dir);
        }
    }

    fn fetch(&mut self) {
        match fetch_rows(self.port) {
            Ok(rows) => {
                // 子类型/尺寸分档一次性算好（JSON 解析等重活不进每帧绘制）
                self.subtypes = rows.iter().map(detect_subtype).collect();
                self.metrics = rows
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        let st = self.subtypes.get(i).copied().unwrap_or(TextSubtype::Text);
                        card_metrics(r, st)
                    })
                    .collect();
                self.rows = rows;
                self.preview_index = self
                    .preview_index
                    .min(self.rows.len().saturating_sub(1));
                self.load_error = None;
                self.loaded = true;
            }
            Err(err) => {
                self.load_error = Some(err);
                self.loaded = true;
                self.last_retry = Instant::now();
            }
        }
    }

    fn poll_async(&mut self, ctx: &egui::Context) {
        while let Ok((path, probe)) = self.meta_rx.try_recv() {
            self.meta_requested.remove(&path);
            self.file_meta.insert(path, probe);
        }
        while let Ok((path, result)) = self.thumb_rx.try_recv() {
            match result {
                Ok((image, dom)) => {
                    let tex = ctx.load_texture(
                        format!("zephin_fan_thumb_{}", path),
                        image,
                        TextureOptions::LINEAR,
                    );
                    self.thumb_cache.insert(path, ThumbState::Ready(tex, dom));
                }
                Err(err) => {
                    self.thumb_cache.insert(path, ThumbState::Failed(err));
                }
            }
        }
    }

    fn ensure_thumb(&mut self, ctx: &egui::Context, path: &str) {
        if self.thumb_cache.contains_key(path) {
            return;
        }
        self.thumb_cache
            .insert(path.to_string(), ThumbState::Loading);
        let tx = self.thumb_tx.clone();
        let ctx = ctx.clone();
        let path_owned = path.to_string();
        std::thread::spawn(move || {
            let result = load_thumb_image(&path_owned);
            let _ = tx.send((path_owned, result));
            ctx.request_repaint();
        });
    }

    fn request_meta_batch(&mut self, ctx: &egui::Context, paths: Vec<String>) {
        let mut fresh = Vec::new();
        for p in paths {
            if self.file_meta.contains_key(&p) || self.meta_requested.contains(&p) {
                continue;
            }
            self.meta_requested.insert(p.clone());
            fresh.push(p);
        }
        if fresh.is_empty() {
            return;
        }
        let tx = self.meta_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for p in fresh {
                let probe = probe_file(&p);
                if tx.send((p, probe)).is_err() {
                    break;
                }
            }
            ctx.request_repaint();
        });
    }

    fn ensure_visible_assets(&mut self, ctx: &egui::Context, slots: &[(usize, Slot)]) {
        let mut probe_paths = Vec::new();
        let mut thumb_paths = Vec::new();
        for (idx, _) in slots {
            let Some(row) = self.rows.get(*idx) else {
                continue;
            };
            match row.kind {
                ContentKind::Image => {
                    if let Some(path) = &row.image_path {
                        probe_paths.push(path.clone());
                        thumb_paths.push(path.clone());
                    }
                }
                ContentKind::File => {
                    for p in row.paths.iter().take(4) {
                        probe_paths.push(p.clone());
                    }
                    if let Some(first) = row.paths.first() {
                        if is_image_ext(&file_ext_upper(first)) {
                            thumb_paths.push(first.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        self.request_meta_batch(ctx, probe_paths);
        for p in thumb_paths {
            self.ensure_thumb(ctx, &p);
        }
    }

    fn hide_window_now(&self) {
        if self.hwnd_cache != 0 {
            unsafe {
                let _ = ShowWindow(HWND(self.hwnd_cache as *mut core::ffi::c_void), SW_HIDE);
            }
        }
    }

    fn hwnd_cache_or_frame(&self, frame: &eframe::Frame) -> isize {
        if self.hwnd_cache != 0 {
            return self.hwnd_cache;
        }
        match frame.window_handle().ok().map(|h| h.as_raw()) {
            Some(RawWindowHandle::Win32(h)) => h.hwnd.get() as isize,
            _ => 0,
        }
    }

    /// 先隐藏窗口把前台还给目标程序，再同步调用 Worker 粘贴并等待完成后再退出，
    /// 避免面板进程提前退出把粘贴线程一起带走。
    fn paste_and_exit(&mut self, id: i64, ctx: &egui::Context) {
        if self.closing {
            return;
        }
        self.closing = true;
        self.hide_window_now();
        let params = json!({ "id": id, "plain": false, "wait_before_ms": 260 });
        let _ = ipc_request(self.port, "paste", params);
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    fn request_paste(&mut self, id: i64, ctx: &egui::Context) {
        self.paste_and_exit(id, ctx);
    }
}

impl eframe::App for FanPanelApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let hwnd = self.hwnd_cache_or_frame(frame);
        self.hwnd_cache = hwnd;
        if hwnd != 0 && !self.dwm_fixed {
            self.dwm_fixed = true;
            strip_window_border(hwnd);
        }
        if self.closing {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }

        let full = ui.max_rect();
        let now = Instant::now();
        let dark = ui.visuals().dark_mode;
        let style = FanStyle::new(dark);
        let painter = ui.painter().clone();

        // 数据加载 / 重试
        if !self.loaded {
            self.fetch();
        } else if self.rows.is_empty() && self.load_error.is_some() {
            if now.duration_since(self.last_retry) >= Duration::from_millis(800) {
                self.fetch();
            }
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        self.poll_async(&ctx);

        // 全局 Esc 轮询（窗口偶尔抢不到焦点时也能关闭）
        let esc_down = unsafe { (GetAsyncKeyState(0x1B) & 0x8000u16 as i16) != 0 };
        if esc_down && !self.esc_was_down {
            self.closing = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        self.esc_was_down = esc_down;

        // 数字直选（2026-12-26）：1-9（大键盘/小键盘）选中最近第 N 条，再空格/回车粘贴。
        // 数字徽章只画在最近 9 条的紧凑条上；轮询 GetAsyncKeyState 做边沿检测，
        // 不依赖窗口键盘事件（窗口区域收窄后 egui 事件不可靠）。
        let mut digit_mask = 0_u16;
        let mut digit_press: Option<usize> = None;
        for i in 0..9_usize {
            let main_down = unsafe { (GetAsyncKeyState(0x31 + i as i32) & 0x8000u16 as i16) != 0 };
            let pad_down = unsafe { (GetAsyncKeyState(0x61 + i as i32) & 0x8000u16 as i16) != 0 };
            if main_down || pad_down {
                digit_mask |= 1 << i;
                if self.digit_mask & (1 << i) == 0 {
                    digit_press = Some(i);
                }
            }
        }
        self.digit_mask = digit_mask;
        if let Some(i) = digit_press {
            let n = i + 1;
            if self.rows.len() >= n {
                self.target = n as i64 - 1;
                self.play_roll();
                self.dwell_started = Instant::now();
            }
        }

        // 指针 / 原点 / 展开方向
        // 用物理光标统一换算坐标：窗口外轮廓收窄到轮盘后，光标在区域外
        // 不会再有 egui 指针事件，只有全屏坐标始终可靠。
        let phys_cursor = self.physical_cursor_local();
        let cursor = phys_cursor;
        let cursor = Pos2::new(
            cursor.x.clamp(full.left(), full.right()),
            cursor.y.clamp(full.top(), full.bottom()),
        );
        self.cursor = cursor;
        if !self.origin_init {
            self.origin = cursor;
            self.origin_init = true;
        } else {
            // 时间步进的指数平滑：快速跟手且没有生硬跳变
            let dt = ctx.input(|i| i.stable_dt).clamp(0.001, 0.05);
            let alpha = 1.0 - (-dt * FOLLOW_RATE).exp();
            let delta = cursor - self.origin;
            if delta.length_sq() > 0.0009 {
                self.origin += delta * alpha;
            } else {
                self.origin = cursor;
            }
        }
        let space_right = full.right() - cursor.x;
        let space_left = cursor.x - full.left();
        self.side = if space_right < REACH && space_left >= space_right {
            -1.0
        } else {
            1.0
        };
        let fan_origin = Pos2::new(
            self.origin.x,
            self.origin.y.clamp(
                full.top() + 190.0_f32.min(full.height() * 0.36),
                full.bottom() - 190.0_f32.min(full.height() * 0.36),
            ),
        );

        // 输入事件
        let mut click_pos: Option<Pos2> = None;
        let mut wheel_notches = 0.0_f32;
        let mut key_paste = false;
        let mut key_close = false;
        let mut key_step = 0_i64;
        // 全局低级鼠标钩子收到的滚轮（哪怕光标在轮盘区域外/正在移动）
        for delta in drain_wheel_events() {
            wheel_notches += delta / 120.0;
        }
        ctx.input(|i| {
            for ev in &i.events {
                match ev {
                    egui::Event::MouseWheel { unit, delta, .. } => {
                        // 钩子失效时的兜底路径；钩子生效时滚轮会被吞掉不会走到这里
                        wheel_notches += match unit {
                            egui::MouseWheelUnit::Line => delta.y,
                            egui::MouseWheelUnit::Point => delta.y / 40.0,
                            egui::MouseWheelUnit::Page => delta.y,
                        };
                    }
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat,
                        ..
                    } => match key {
                        egui::Key::Escape => key_close = true,
                        egui::Key::Space | egui::Key::Enter => {
                            if !repeat {
                                key_paste = true;
                            }
                        }
                        egui::Key::ArrowDown => key_step += 1,
                        egui::Key::ArrowUp => key_step -= 1,
                        _ => {}
                    },
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        ..
                    } => click_pos = Some(*pos),
                    _ => {}
                }
            }
        });
        if key_close {
            self.closing = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if wheel_notches != 0.0 && !self.rows.is_empty() {
            // 滚轮正值（向上）切到上一条；每满一格立即推进，不做时间锁/节流
            self.wheel_accum += wheel_notches;
            let mut moved = false;
            while self.wheel_accum >= 1.0 {
                self.target -= 1;
                self.wheel_accum -= 1.0;
                moved = true;
            }
            while self.wheel_accum <= -1.0 {
                self.target += 1;
                self.wheel_accum += 1.0;
                moved = true;
            }
            if moved {
                self.play_roll();
            }
        }
        if key_step != 0 && !self.rows.is_empty() {
            self.target += key_step;
            self.play_roll();
        }

        // 弹簧积分（按真实时间步进，保证不同刷新率下手感一致且顺滑）
        let spring_dt = ctx.input(|i| i.stable_dt).clamp(0.0005, 0.05);
        let settled = scroll_spring_step(
            &mut self.current,
            &mut self.velocity,
            self.target as f32,
            spring_dt,
        );
        if settled {
            self.current = self.target as f32;
            self.velocity = 0.0;
        } else {
            ctx.request_repaint();
        }

        // dwell 详情预览（2026-12-26）：滚动目标一变即重置计时；
        // 停稳超过 DWELL_DELAY_SECS 后选中卡原位放大成大预览（弹簧动画）。
        let dwell_count = self.rows.len();
        if self.target != self.last_seen_target {
            self.last_seen_target = self.target;
            self.dwell_started = now;
            if self.preview_anim < 0.02 {
                self.preview_index = self.target.rem_euclid(dwell_count.max(1) as i64) as usize;
            }
        }
        let dwell_elapsed = now.duration_since(self.dwell_started).as_secs_f64();
        let preview_target = if !self.rows.is_empty() && dwell_elapsed >= DWELL_DELAY_SECS {
            1.0
        } else {
            0.0
        };
        if spring_step(
            &mut self.preview_anim,
            &mut self.preview_vel,
            preview_target,
            spring_dt,
        ) {
            ctx.request_repaint();
        }
        if self.preview_anim < 0.015 {
            self.preview_anim = 0.0;
            self.preview_vel = 0.0;
            let want = self.target.rem_euclid(dwell_count.max(1) as i64) as usize;
            if self.preview_index != want {
                self.preview_index = want;
            }
        }

        let open_t = self.opened_at.elapsed().as_secs_f32();
        let appear_raw = (open_t / OPEN_ANIM).clamp(0.0, 1.0);
        let appear = 1.0 - (1.0 - appear_raw).powi(3);
        if open_t < OPEN_ANIM + 0.14 {
            ctx.request_repaint();
        }

        // 计算可见槽位：每张卡片按距选中卡的距离错峰弹出
        let count = self.rows.len();
        let preview_anim = self.preview_anim.clamp(0.0, 1.0);
        let mut slots: Vec<(usize, Slot)> = Vec::new();
        for i in 0..count {
            let delay = wrap_delta(i, self.current, count).abs() * 0.028;
            let local_t = ((open_t - delay) / OPEN_ANIM).clamp(0.0, 1.0);
            let m = self.metrics.get(i).copied().unwrap_or(CardMetrics {
                active_w: ACTIVE_W,
                active_h: ACTIVE_H,
                preview_w: MAX_PREVIEW_W,
                preview_h: MAX_PREVIEW_H,
            });
            let pv = if i == self.preview_index { preview_anim } else { 0.0 };
            if let Some(slot) =
                compute_slot(i, count, self.current, fan_origin, self.side, local_t, m, pv, preview_anim)
            {
                slots.push((i, slot));
            }
        }
        slots.sort_by(|a, b| a.1.z.partial_cmp(&b.1.z).unwrap_or(std::cmp::Ordering::Equal));
        self.ensure_visible_assets(&ctx, &slots);
        // 可见 JSON 条目预热美化文本（一次性，绘制每帧读缓存）
        for (idx, _) in &slots {
            if self.subtypes.get(*idx).copied() == Some(TextSubtype::Json) {
                let row = &self.rows[*idx];
                if !self.json_cache.contains_key(&row.id) {
                    self.json_cache.insert(row.id, json_display_text(row));
                }
            }
        }

        // 窗口区域 = 轮盘整体包络（量化到物理 24px 网格），区域外不可见且点击穿透。
        // 旧方案是"逐卡多边形、每帧重设"：滚动/跟随时区域逐帧变化，DWM 会拿
        // "新区域 × 上一帧已呈现内容"合成，卡条边缘被瞬时裁切/露出——表现为
        // 黑白闪烁与白丝（静止时区域不变所以正常）。包络方案下：
        // - 滚动切换：卡片整体在包络内运动，区域完全不变（无任何区域抖动）；
        // - 鼠标跟随：区域仅按 24px 网格步进，且变化只发生在包络边缘的透明留白上。
        let pp = ctx.pixels_per_point();
        let region = if self.rows.is_empty() {
            Rect::from_center_size(full.center(), Vec2::new(360.0 + 36.0, 124.0 + 36.0))
        } else {
            let env = fan_envelope(count, self.side);
            Rect::from_min_max(
                Pos2::new(fan_origin.x + env.min.x, fan_origin.y + env.min.y),
                Pos2::new(fan_origin.x + env.max.x, fan_origin.y + env.max.y),
            )
        };
        let qx = |v: f32| ((v * pp) / 24.0).floor() * 24.0;
        let (rx0, ry0, rx1, ry1) = (
            qx(region.min.x) as i32,
            qx(region.min.y) as i32,
            qx(region.max.x) as i32,
            qx(region.max.y) as i32,
        );
        let key: Vec<i32> = vec![rx0, ry0, rx1, ry1];
        if key != self.region_key {
            self.region_key = key;
            apply_region_rect(hwnd, rx0, ry0, rx1, ry1);
        }

        // 悬停 / 点击命中（从上层往下找）
        let hovered = slots
            .iter()
            .rev()
            .find(|(_, slot)| slot.contains(cursor))
            .map(|(i, _)| *i);
        if hovered.is_some() {
            ctx.set_cursor_icon(CursorIcon::PointingHand);
        }
        // 区域外的点击会穿透给下层窗口；这里同步感知并关闭面板（含点击桌面）
        let lb_down = unsafe { (GetAsyncKeyState(0x01) & 0x8000u16 as i16) != 0 };
        if self.shown && lb_down && !self.lb_was_down {
            let hit_card = slots.iter().rev().any(|(_, slot)| slot.contains(cursor));
            if !hit_card {
                self.closing = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            }
        }
        self.lb_was_down = lb_down;
        // 悬停过渡（弹簧平滑上浮/发光）
        let dt = ctx.input(|i| i.stable_dt).clamp(0.0, 0.05);
        let hovered_id = hovered.and_then(|i| self.rows.get(i)).map(|r| r.id);
        let mut hover_unstable = false;
        for row in &self.rows {
            let target = if Some(row.id) == hovered_id { 1.0 } else { 0.0 };
            let entry = self.hover_anim.entry(row.id).or_insert((0.0, 0.0));
            let (mut pos, mut vel) = *entry;
            if (pos - target).abs() > 0.001 || vel.abs() > 0.01 {
                let unstable = spring_step(&mut pos, &mut vel, target, dt);
                hover_unstable |= unstable;
            } else {
                pos = target;
                vel = 0.0;
            }
            *entry = (pos, vel);
        }
        if hover_unstable {
            ctx.request_repaint();
        }
        if key_paste {
            if let Some(idx) = selected_index(self.current, count) {
                if let Some(row) = self.rows.get(idx) {
                    self.request_paste(row.id, &ctx);
                    return;
                }
            }
        }
        if let Some(pos) = click_pos {
            if let Some((idx, slot)) = slots.iter().rev().find(|(_, slot)| slot.contains(pos)) {
                if slot.abs_d < 0.45 {
                    if let Some(row) = self.rows.get(*idx) {
                        self.request_paste(row.id, &ctx);
                        return;
                    }
                } else if count > 0 {
                    let n = count as i64;
                    let mut delta = (*idx as i64 - self.target).rem_euclid(n);
                    if delta > n / 2 {
                        delta -= n;
                    }
                    self.target += delta;
                    self.play_roll();
                }
            } else {
                self.closing = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            }
        }

        // 绘制
        draw_scene(
            &painter,
            full,
            &slots,
            &self.rows,
            &self.subtypes,
            &self.file_meta,
            &self.thumb_cache,
            &self.json_cache,
            &style,
            &self.hover_anim,
            self.loaded,
            self.load_error.as_deref(),
            appear,
        );

        // 首帧隐藏渲染后显示，避免透明覆盖层闪一下黑/白
        if !self.shown {
            self.shown = true;
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            self.focus_until = Some(Instant::now() + Duration::from_millis(900));
            if hwnd != 0 {
                unsafe {
                    let _ = SetForegroundWindow(HWND(hwnd as *mut core::ffi::c_void));
                }
            }
            ctx.request_repaint();
        }
        if self.shown && hwnd != 0 {
            let fg = unsafe { GetForegroundWindow() };
            if fg.0 as isize == hwnd {
                self.had_focus = true;
                self.focus_lost_since = None;
            }
            if let Some(until) = self.focus_until {
                if Instant::now() < until {
                    if fg.0 as isize != hwnd {
                        unsafe {
                            let _ = SetForegroundWindow(HWND(hwnd as *mut core::ffi::c_void));
                        }
                    }
                    ctx.request_repaint_after(Duration::from_millis(50));
                } else {
                    self.focus_until = None;
                }
            } else if self.had_focus && fg.0 as isize != hwnd {
                // 点击了别的窗口（区域外点击穿透）导致失焦：短暂防抖后关闭面板
                let since = *self.focus_lost_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_millis(120) {
                    self.closing = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                    return;
                }
                ctx.request_repaint_after(Duration::from_millis(30));
            }
        }
        // 高频轮询全局光标/全局滚轮（窗口裁剪后区域外没有指针事件），保证跟随顺滑
        ctx.request_repaint_after(Duration::from_millis(8));
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn draw_scene(
    painter: &Painter,
    full: Rect,
    slots: &[(usize, Slot)],
    rows: &[ClipRow],
    subtypes: &[TextSubtype],
    file_meta: &HashMap<String, FileProbe>,
    thumbs: &HashMap<String, ThumbState>,
    json_cache: &HashMap<i64, String>,
    style: &FanStyle,
    hover_anim: &HashMap<i64, (f32, f32)>,
    loaded: bool,
    load_error: Option<&str>,
    appear: f32,
) {
    if rows.is_empty() {
        draw_empty(painter, full, style, loaded, load_error, appear);
        return;
    }
    for (idx, slot) in slots {
        let Some(row) = rows.get(*idx) else {
            continue;
        };
        let hover_t = hover_anim
            .get(&row.id)
            .map(|(p, _)| p.clamp(0.0, 1.0))
            .unwrap_or(0.0);
        // 悬停时紧凑卡沿扇面径向轻微抬升（弹簧驱动）
        let lift = hover_t * (1.0 - slot.active.clamp(0.0, 1.0) * 0.8);
        let mut draw_slot = *slot;
        if lift > 0.001 {
            draw_slot.center += slot.lift_dir * (2.6 * lift);
            draw_slot.width += 1.6 * lift;
            draw_slot.height += 0.8 * lift;
        }
        let root = slot.edge_fade * (0.88 + 0.12 * slot.active) * slot.reveal;
        if root <= 0.002 {
            continue;
        }
        let subtype = subtypes.get(*idx).copied().unwrap_or(TextSubtype::Text);
        let tint = kind_base_color(row, subtype);
        draw_card_shell(painter, &draw_slot, style, root, hover_t, tint);
        let compact_alpha = (1.0 - slot.active * 2.2).clamp(0.0, 1.0);
        let expanded_alpha = ((slot.active - 0.16) * 1.85).clamp(0.0, 1.0);
        if compact_alpha > 0.01 {
            draw_compact_content(
                painter,
                &draw_slot,
                row,
                subtype,
                style,
                thumbs,
                root * compact_alpha,
                hover_t,
                // 数字直选角标：最近 9 条按序号标注
                (*idx < 9).then(|| *idx + 1),
            );
        }
        if expanded_alpha > 0.01 {
            let json_text = json_cache.get(&row.id).map(String::as_str);
            draw_expanded_content(
                painter,
                &draw_slot,
                row,
                subtype,
                style,
                file_meta,
                thumbs,
                json_text,
                root * expanded_alpha,
            );
        }
    }
}

// ───────────────────────────── 入口

pub fn run_panel(args: &[String]) -> i32 {
    let get = |flag: &str| -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let port: u16 = get("--port").and_then(|s| s.parse().ok()).unwrap_or(0);
    if port == 0 {
        eprintln!("Zephin 剪贴板: --panel 缺少 --port");
        return 2;
    }
    let data_dir = get("--data-dir").map(PathBuf::from).unwrap_or_default();
    let sound_enabled = get("--sound-enabled").map(|v| v != "0").unwrap_or(true);

    // 打开面板期间接管全局滚轮（面板区域收窄后，区域外滚轮也能切卡片）
    start_wheel_hook();
    // 覆盖光标所在显示器的整个工作区，扇面原点跟随光标
    let (cx, cy) = zephin_core::win::cursor_position();
    let (wx, wy, ww, wh, scale) = zephin_core::win::monitor_work_area_at_point(cx, cy);
    let scale = if scale > 0.25 { scale } else { 1.0 };
    let pos = egui::pos2(wx as f32 / scale, wy as f32 / scale);
    let size = egui::vec2(ww as f32 / scale, wh as f32 / scale);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Zephin 剪贴板面板")
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_resizable(false)
            .with_taskbar(false)
            .with_position(pos)
            .with_inner_size(size)
            .with_visible(false),
        ..Default::default()
    };
    let dark = theme::system_prefers_dark();
    let initial_cursor = Pos2::new((cx - wx) as f32 / scale, (cy - wy) as f32 / scale);
    match eframe::run_native(
        "Zephin 剪贴板面板",
        options,
        Box::new(move |cc| {
            theme::apply_theme(&cc.egui_ctx, dark);
            theme::install_fonts(&cc.egui_ctx);
            Ok(Box::new(FanPanelApp::new(
                port,
                data_dir,
                sound_enabled,
                (wx, wy),
                scale,
                initial_cursor,
            )))
        }),
    ) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("Zephin 剪贴板: 面板启动失败: {err}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_row(kind: ContentKind, text: &str) -> ClipRow {
        ClipRow {
            id: 1,
            kind,
            preview: String::new(),
            full_text: text.to_string(),
            source_app: "chrome.exe".into(),
            created_at: crate::models::now_ms(),
            favorite: false,
            image_path: None,
            image_w: 0,
            image_h: 0,
            char_count: text.chars().count() as i64,
            paths: Vec::new(),
        }
    }

    #[test]
    fn wrap_delta_handles_fractional_and_wrapping() {
        assert!((wrap_delta(0, 0.0, 5) - 0.0).abs() < 1e-4);
        assert!((wrap_delta(4, 0.2, 5) + 1.2).abs() < 1e-4);
        assert!((wrap_delta(1, 0.2, 5) - 0.8).abs() < 1e-4);
        assert!((wrap_delta(0, -0.4, 3) - 0.4).abs() < 1e-4);
    }

    #[test]
    fn scroll_spring_converges_smoothly_at_60fps() {
        let mut pos = 0.0_f32;
        let mut vel = 0.0_f32;
        let mut settled_at = None;
        for frame in 0..90 {
            let settled = scroll_spring_step(&mut pos, &mut vel, 1.0, 1.0 / 60.0);
            if settled {
                settled_at = Some(frame);
                break;
            }
        }
        assert!(settled_at.expect("spring should settle") < 60);
        assert!((pos - 1.0).abs() < 0.01);
        // 跨多格连续滚动也能稳定收敛
        let mut pos = 0.0_f32;
        let mut vel = 0.0_f32;
        for _ in 0..120 {
            scroll_spring_step(&mut pos, &mut vel, 5.0, 1.0 / 60.0);
        }
        assert!((pos - 5.0).abs() < 0.05);
    }

    fn base_metrics() -> CardMetrics {
        CardMetrics {
            active_w: ACTIVE_W,
            active_h: ACTIVE_H,
            preview_w: ACTIVE_W,
            preview_h: ACTIVE_H,
        }
    }

    fn max_metrics() -> CardMetrics {
        CardMetrics {
            active_w: MAX_EXPANDED_W,
            active_h: MAX_EXPANDED_H,
            preview_w: MAX_PREVIEW_W,
            preview_h: MAX_PREVIEW_H,
        }
    }

    #[test]
    fn active_slot_is_centered_and_expanded() {
        let origin = Pos2::new(200.0, 300.0);
        let slot = compute_slot(0, 5, 0.0, origin, 1.0, 1.0, base_metrics(), 0.0, 0.0)
            .expect("slot");
        assert!(slot.active > 0.99);
        assert!((slot.width - ACTIVE_W).abs() < 0.1);
        assert!((slot.height - ACTIVE_H).abs() < 0.1);
        assert!(slot.rot.abs() < 1e-4);
        assert!(slot.center.x > origin.x + 100.0);
        assert!((slot.center.y - origin.y).abs() < 1e-3);
    }

    #[test]
    fn compact_slots_fan_out_and_fade_at_edge() {
        let origin = Pos2::new(200.0, 300.0);
        let up = compute_slot(4, 7, 0.0, origin, 1.0, 1.0, base_metrics(), 0.0, 0.0)
            .expect("up slot");
        let down = compute_slot(1, 7, 0.0, origin, 1.0, 1.0, base_metrics(), 0.0, 0.0)
            .expect("down slot");
        assert!(up.d < 0.0 && down.d > 0.0);
        assert!(up.rot < 0.0 && down.rot > 0.0);
        assert!(up.center.y < origin.y && down.center.y > origin.y);
        assert!(up.width < ACTIVE_W && up.height < ACTIVE_H);
        assert!(up.edge_fade > 0.0 && up.edge_fade < 1.0);
        // 左侧展开时水平镜像、纵向顺序不变
        let mirrored = compute_slot(4, 7, 0.0, origin, -1.0, 1.0, base_metrics(), 0.0, 0.0)
            .expect("mirrored");
        assert!(mirrored.center.x < origin.x);
        assert!((mirrored.center.y - up.center.y).abs() < 0.01);
        assert!(mirrored.rot > 0.0);
    }

    /// 预览展开：选中卡长到预览档、相邻卡沿角度向外让位、选中卡本身不被推走。
    #[test]
    fn preview_state_grows_center_and_yields_neighbors() {
        let origin = Pos2::new(200.0, 300.0);
        let m = CardMetrics {
            active_w: 400.0,
            active_h: 180.0,
            preview_w: 430.0,
            preview_h: 290.0,
        };
        let center = compute_slot(0, 5, 0.0, origin, 1.0, 1.0, m, 1.0, 1.0).expect("center");
        assert!((center.width - 430.0).abs() < 0.1);
        assert!((center.height - 290.0).abs() < 0.1);
        assert!(center.rot.abs() < 1e-4);
        let base_up = compute_slot(4, 5, 0.0, origin, 1.0, 1.0, m, 0.0, 0.0).expect("base up");
        let yield_up = compute_slot(4, 5, 0.0, origin, 1.0, 1.0, m, 0.0, 1.0).expect("yield up");
        assert!(yield_up.rot < base_up.rot, "邻卡应沿角度向外让位");
        assert!((yield_up.width - base_up.width).abs() < 0.1, "邻卡尺寸不该被撑大");
        // 中间收起时 preview_index 归零后尺寸回到展开档
        let collapsed = compute_slot(0, 5, 0.0, origin, 1.0, 1.0, m, 0.0, 0.0).expect("collapsed");
        assert!((collapsed.width - 400.0).abs() < 0.1);
    }

    #[test]
    fn fan_envelope_covers_every_slot_in_any_scroll_phase() {
        // 最坏情况：所有卡按最大档尺寸 + 预览/让位全量生效（真实绘制是其子集）
        for count in [3usize, 7, 10] {
            let env = fan_envelope(count, 1.0);
            for cur in [0.0_f32, 1.0, 2.37, -1.63, 4.5] {
                for i in 0..count {
                    let Some(slot) =
                        compute_slot(i, count, cur, Pos2::ZERO, 1.0, 1.0, max_metrics(), 1.0, 1.0)
                    else {
                        continue;
                    };
                    // 含悬停抬升后的外沿（draw_scene 的 lift 最大 2.6/1.6/0.8）
                    let card = Rect::from_center_size(
                        slot.center,
                        Vec2::new(slot.width + 4.0, slot.height + 4.0),
                    );
                    assert!(
                        env.contains_rect(card),
                        "count={count} cur={cur} i={i}: 卡片 {card:?} 超出包络 {env:?}"
                    );
                }
            }
        }
        // 左侧展开同样被覆盖
        let env_l = fan_envelope(10, -1.0);
        let slot = compute_slot(2, 10, 1.0, Pos2::ZERO, -1.0, 1.0, max_metrics(), 1.0, 1.0)
            .expect("slot");
        assert!(env_l.contains_rect(Rect::from_center_size(
            slot.center,
            Vec2::new(slot.width + 4.0, slot.height + 4.0)
        )));
    }

    /// 类型/宽高比分档都不超过包络用的最大档。
    #[test]
    fn card_metrics_stay_within_envelope_max() {
        let aspects = [0.3_f32, 0.7, 1.0, 1.6, 3.5];
        for aspect in aspects {
            let mut row = sample_row(ContentKind::Image, "");
            row.image_w = (aspect * 1000.0) as i64;
            row.image_h = 1000;
            let m = card_metrics(&row, TextSubtype::Text);
            assert!(m.active_w <= MAX_EXPANDED_W + 0.1 && m.active_h <= MAX_EXPANDED_H + 0.1);
            assert!(m.preview_w <= MAX_PREVIEW_W + 0.1 && m.preview_h <= MAX_PREVIEW_H + 0.1);
        }
        for kind in [ContentKind::File, ContentKind::RichText, ContentKind::Text] {
            for st in [
                TextSubtype::Text,
                TextSubtype::Code,
                TextSubtype::Json,
                TextSubtype::Table,
                TextSubtype::Markdown,
                TextSubtype::Link,
                TextSubtype::Color,
            ] {
                let m = card_metrics(&sample_row(kind, "x"), st);
                assert!(m.active_w <= MAX_EXPANDED_W + 0.1 && m.active_h <= MAX_EXPANDED_H + 0.1);
                assert!(m.preview_w <= MAX_PREVIEW_W + 0.1 && m.preview_h <= MAX_PREVIEW_H + 0.1);
            }
        }
    }

    #[test]
    fn contain_box_is_aspect_true_and_centered() {
        let (x, y, w, h) = contain_box(0.0, 0.0, 100.0, 50.0, 200.0, 100.0);
        assert!((x - 0.0).abs() < 1e-4 && (y - 0.0).abs() < 1e-4);
        assert!((w - 100.0).abs() < 1e-4 && (h - 50.0).abs() < 1e-4);
        // 宽图在竖盒里等比：宽贴满、高按比例并垂直居中
        let (x, y, w, h) = contain_box(0.0, 0.0, 100.0, 50.0, 400.0, 100.0);
        assert!((w - 100.0).abs() < 1e-4);
        assert!((h - 25.0).abs() < 1e-4);
        assert!((y - 12.5).abs() < 1e-4);
        assert!((x - 0.0).abs() < 1e-4);
    }

    #[test]
    fn detects_text_subtypes() {
        let cases = [
            ("https://github.com/zzp1o3", TextSubtype::Link),
            ("#56BEFF", TextSubtype::Color),
            ("rgb(255, 59, 82)", TextSubtype::Color),
            ("rgba(10, 20, 30, 0.5)", TextSubtype::Color),
            ("hsl(120 100% 50%)", TextSubtype::Color),
            ("0x56BEFF", TextSubtype::Color),
            ("a\tb\tc\n1\t2\t3", TextSubtype::Table),
            ("a,b,c\n1,2,3\n4,5,6", TextSubtype::Table),
            ("fn main() {\n    let x = 1;\n}", TextSubtype::Code),
            ("普通文本内容", TextSubtype::Text),
            ("{\n  \"name\": \"zephin\",\n  \"age\": 3\n}", TextSubtype::Json),
            ("{\"k\": 1, \"v\": [1, 2, 3]}", TextSubtype::Json),
            ("{invalid json}", TextSubtype::Code),
            ("# 标题\n\n- 列表项一\n- 列表项二", TextSubtype::Markdown),
            ("```rust\nfn a() {}\n```", TextSubtype::Markdown),
            ("今天天气不错\n我们出去玩\n挺好的\n心情愉快", TextSubtype::Text),
        ];
        for (text, expected) in cases {
            let row = sample_row(ContentKind::Text, text);
            assert_eq!(detect_subtype(&row), expected, "text={text:?}");
        }
        let rich = sample_row(ContentKind::RichText, "hello");
        assert_eq!(detect_subtype(&rich), TextSubtype::Rich);
    }

    /// 代码判定评分制的负例：散文里带一个 return / => 不该被当成代码。
    #[test]
    fn code_detection_resists_prose() {
        assert!(!looks_like_code("请把状态 return 回去就好\n然后我们再看看\n别的都没问题"));
        assert!(!looks_like_code("他说 => 这个写法很怪\n不过也还行\n先记下来"));
        assert!(looks_like_code("printf(\"%d\\n\", x);"));
        assert!(looks_like_code("{not json}"));
        assert!(looks_like_code("if (a == b) {\n    return c;\n}\nprocess();"));
    }

    #[test]
    fn json_helpers_parse_and_pretty() {
        assert!(json_parse_ok("{\"a\": 1}"));
        assert!(json_parse_ok("[1, 2, 3]"));
        assert!(!json_parse_ok("{oops}"));
        assert!(!json_parse_ok("plain text"));
        let mut row = sample_row(ContentKind::Text, "{\"b\":1,\"a\":{\"c\":[1,2]}}");
        row.id = 7;
        let pretty = json_display_text(&row);
        assert!(pretty.contains('\n'));
        assert!(pretty.contains("  \"a\""));
    }

    #[test]
    fn guess_syntax_maps_common_cues() {
        assert_eq!(guess_syntax_name("fn main() { let x = 1; }"), "Rust");
        assert_eq!(
            guess_syntax_name("const x = () => { return 1; };"),
            "JavaScript"
        );
        assert_eq!(guess_syntax_name("#include <stdio.h>\nint main() {}"), "C++");
        assert_eq!(
            guess_syntax_name("SELECT id, name FROM users WHERE id = 1;"),
            "SQL"
        );
        assert_eq!(guess_syntax_name("只是普通的一句话"), "Plain Text");
    }

    /// 文件类型识别清单回归（2026-12-26：曾只启用 png 解码器，jpg 文件被当普通文件徽章）。
    #[test]
    fn file_type_lists_cover_common_formats() {
        for ext in [
            "PNG", "JPG", "JPEG", "JFIF", "JPE", "GIF", "BMP", "WEBP", "TIF", "TIFF", "ICO",
        ] {
            assert!(is_image_ext(ext), "is_image_ext 缺 {ext}");
        }
        // image crate 解不了的格式不进缩略图请求清单（必然白读一次文件再失败）
        for ext in ["SVG", "AVIF", "HEIC", "HEIF", "EXE"] {
            assert!(!is_image_ext(ext), "is_image_ext 不该请求 {ext} 的缩略图");
        }
        // 展示样式仍要把它们认成图片（SVG 走 DESIGN 组）
        for ext in ["JPG", "JFIF", "TIF", "AVIF", "HEIC", "HEIF", "QOI"] {
            assert!(
                matches!(file_badge_meta(ext), ("IMAGE", _)),
                "file_badge_meta 缺 {ext}"
            );
            assert!(
                ext_color(ext) != Color32::from_rgb(126, 138, 158),
                "ext_color 缺 {ext}"
            );
        }
        assert!(matches!(file_badge_meta("SVG"), ("DESIGN", _)));
        for ext in ["MP4", "MPG", "MPEG", "3GP", "MKV", "WEBM"] {
            assert!(is_video_ext(ext), "is_video_ext 缺 {ext}");
        }
    }

    /// jpeg 解码能力守卫：本测试依赖 Cargo.toml 显式启用 image 的 jpeg 特性，
    /// 谁把它删掉这条就编译/运行失败（2026-12-26 jpg 缩略图事故的防回归线）。
    #[test]
    fn jpeg_decode_capability_is_enabled() {
        let img = image::RgbImage::from_pixel(4, 4, image::Rgb([255, 0, 0]));
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut buf, image::ImageFormat::Jpeg)
            .expect("jpeg 编码器可用");
        let decoded = image::load_from_memory(buf.get_ref()).expect("按内容解码 jpeg");
        assert_eq!((decoded.width(), decoded.height()), (4, 4));
    }

    #[test]
    fn formats_sizes_and_colors() {
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(1536), "1.5 KB");
        assert_eq!(format_file_size(5 * 1024 * 1024), "5.0 MB");
        let (c, hex) = parse_color_value(" #f0a ").expect("color");
        assert_eq!(hex, "#FF00AA");
        assert_eq!((c.r(), c.g(), c.b()), (255, 0, 170));
        assert_eq!(extract_domain("https://www.example.com/a/b?x=1"), Some("example.com".into()));
    }

    #[test]
    fn image_and_file_card_text_matches_upstream_preview_fields() {
        let mut img = sample_row(ContentKind::Image, "");
        img.image_w = 1920;
        img.image_h = 1080;
        img.image_path = Some("C:/tmp/pic.png".into());
        let mut meta = HashMap::new();
        meta.insert(
            "C:/tmp/pic.png".into(),
            FileProbe {
                exists: true,
                is_dir: false,
                len: 2048,
            },
        );
        let card = build_card_text(&img, TextSubtype::Text, &meta);
        assert!(card.title.contains("1920 × 1080"));
        assert!(card.lines[0].text.contains("1920 × 1080"));
        assert!(card.lines[0].text.contains("2.0 KB"));

        let mut file = sample_row(ContentKind::File, "");
        file.paths = vec!["C:/tmp/report.pdf".into(), "C:/tmp/chart.png".into()];
        meta.insert(
            "C:/tmp/report.pdf".into(),
            FileProbe {
                exists: true,
                is_dir: false,
                len: 4 * 1024 * 1024,
            },
        );
        let card = build_card_text(&file, TextSubtype::Text, &meta);
        assert!(card.title.contains("report.pdf"));
        assert!(card.title.contains("2 个文件"));
        assert!(card.lines[1].text.contains("PDF"));
        assert!(card.lines[1].text.contains("4.0 MB"));
    }

    #[test]
    fn missing_file_is_flagged() {
        let mut file = sample_row(ContentKind::File, "");
        file.paths = vec!["C:/tmp/gone.txt".into()];
        let mut meta = HashMap::new();
        meta.insert(
            "C:/tmp/gone.txt".into(),
            FileProbe {
                exists: false,
                is_dir: false,
                len: 0,
            },
        );
        let card = build_card_text(&file, TextSubtype::Text, &meta);
        assert!(card.lines.iter().any(|l| l.tone == LineTone::Danger));
        assert!(card.lines.iter().any(|l| l.text.contains("文件不存在")));
    }
}

/// 去掉 DWM 系统边框高光与系统圆角（透明窗口上它们会呈现白边/白闪）。
fn strip_window_border(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let hwnd = HWND(hwnd as *mut _);
    let none = DWMWA_COLOR_NONE;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &none as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let no_round = 1u32; // DWMWCP_DONOTROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &no_round as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
}
