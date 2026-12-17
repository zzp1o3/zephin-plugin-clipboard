//! Win32 剪贴板多格式读取与写回。
//!
//! 采集策略照上游经验：枚举格式名与读取数据分离、只留关键格式原始字节、
//! 打不开剪贴板时重试（防写者持锁）；图片条目落盘 PNG、回放时重建 CF_DIB + PNG 双格式。

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardOwner,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::{PCWSTR, PWSTR};

pub const CF_DIB: u32 = 8;
pub const CF_UNICODETEXT: u32 = 13;
pub const CF_HDROP: u32 = 15;
pub const CF_DIBV5: u32 = 17;
/// 单格式读取上限（32 MB），防止异常写者占用内存。
const MAX_FORMAT_BYTES: usize = 32 * 1024 * 1024;

/// 一次复制采集到的关键格式原始负载。
#[derive(Debug, Default, Clone)]
pub struct CapturedFormats {
    pub unicode_text: Option<String>,
    pub html: Option<Vec<u8>>,
    pub rtf: Option<Vec<u8>>,
    pub png: Option<Vec<u8>>,
    pub dib: Option<Vec<u8>>,
    pub files: Option<Vec<String>>,
}

impl CapturedFormats {
    pub fn is_empty(&self) -> bool {
        self.unicode_text.is_none()
            && self.html.is_none()
            && self.rtf.is_none()
            && self.png.is_none()
            && self.dib.is_none()
            && self.files.is_none()
    }
}

/// 回放格式集（粘贴时写回剪贴板）。
#[derive(Debug, Default, Clone)]
pub struct ReplayFormats {
    pub unicode_text: Option<String>,
    pub html: Option<Vec<u8>>,
    pub rtf: Option<Vec<u8>>,
    pub png: Option<Vec<u8>>,
    pub hdrop_paths: Option<Vec<String>>,
}

fn open_clipboard() -> bool {
    for _ in 0..20 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    false
}

fn read_hglobal(handle: HANDLE, max: usize) -> Option<Vec<u8>> {
    if handle.0.is_null() {
        return None;
    }
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 || size > max {
        return None;
    }
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return None;
    }
    let data = unsafe { std::slice::from_raw_parts(ptr as *const u8, size).to_vec() };
    unsafe { let _ = GlobalUnlock(hglobal); }
    Some(data)
}

/// 仅读取白名单格式（不得对任意注册格式/延迟格式调用 GetClipboardData，
/// 否则会触发写者按需渲染并与持锁写者互相等待；调用方需处于持锁状态）。
fn read_whitelisted(format: u32) -> Option<Vec<u8>> {
    unsafe {
        // 先查询格式可用性，不可用就完全不去触碰数据与延迟渲染
        if IsClipboardFormatAvailable(format).is_err() {
            return None;
        }
        let handle = GetClipboardData(format).ok()?;
        read_hglobal(handle, MAX_FORMAT_BYTES)
    }
}

/// 解析 CF_HDROP 字节为文件路径列表。
pub fn parse_hdrop(bytes: &[u8]) -> Vec<String> {
    if bytes.len() < 20 {
        return Vec::new();
    }
    let offset = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let wide = bytes.get(offset.min(bytes.len())..).unwrap_or(&[]);
    let wide = if wide.len() >= 2 && wide[0] == 0xFF && wide[1] == 0xFE {
        wide[2..].to_vec()
    } else {
        wide.to_vec()
    };
    let mut chars = Vec::with_capacity(wide.len() / 2);
    for pair in wide.chunks_exact(2) {
        chars.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    let joined = String::from_utf16_lossy(&chars);
    joined
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

/// 从 HDROP 路径列表重建回放字节（DROPFILES + 宽字符双零结尾）。
pub fn build_hdrop(paths: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&20u32.to_le_bytes()); // pFiles offset
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    out.extend_from_slice(&0u32.to_le_bytes()); // fNC
    out.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for p in paths {
        let mut wide: Vec<u16> = p.encode_utf16().collect();
        wide.push(0);
        for w in wide {
            out.extend_from_slice(&w.to_le_bytes());
        }
    }
    out.extend_from_slice(&[0, 0]);
    out
}

fn utf16_bytes(text: &str) -> Vec<u8> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    wide.push(0);
    let mut out = Vec::with_capacity(wide.len() * 2);
    for w in wide {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

/// 当前剪贴板序列号（用于启动时基线化，避免把启动前已有内容当成一次「复制」）。
pub fn sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// 持锁期间只拷贝原始 HGLOBAL 字节，解码/解析全部留到关锁之后。
struct RawCapture {
    text: Option<Vec<u8>>,
    html: Option<Vec<u8>>,
    rtf: Option<Vec<u8>>,
    png: Option<Vec<u8>>,
    dib: Option<Vec<u8>>,
    hdrop: Option<Vec<u8>>,
}

/// 读取当前剪贴板的关键格式（采集入口）。返回 (seq, 内容)。
pub fn capture() -> Option<(u32, CapturedFormats)> {
    // 只读取实际支持的白名单格式，避免触碰任意注册格式/延迟渲染
    let html_fmt = register_format("HTML Format");
    let rtf_fmt = register_format("Rich Text Format");
    let png_fmt = register_format("PNG");
    if !open_clipboard() {
        return None;
    }
    let (seq, raw) = unsafe {
        // 序列号在持锁期间读取，保证与本次读到的内容对应
        let seq = GetClipboardSequenceNumber();
        let text = read_whitelisted(CF_UNICODETEXT);
        let html = read_whitelisted(html_fmt);
        let rtf = read_whitelisted(rtf_fmt);
        let png = read_whitelisted(png_fmt);
        // 优先 DIBV5（含 alpha 掩码），没有时再退回 CF_DIB
        let dib = read_whitelisted(CF_DIBV5).or_else(|| read_whitelisted(CF_DIB));
        let hdrop = read_whitelisted(CF_HDROP);
        let _ = CloseClipboard();
        let raw = RawCapture {
            text,
            html,
            rtf,
            png,
            dib: dib.filter(|d| d.len() >= 40),
            hdrop,
        };
        (seq, raw)
    };
    // 以下全部在锁外完成：UTF-16 解码、HDROP 解析
    let unicode_text = raw.text.and_then(|bytes| {
        let mut wide = Vec::with_capacity(bytes.len() / 2);
        for pair in bytes.chunks_exact(2) {
            wide.push(u16::from_le_bytes([pair[0], pair[1]]));
        }
        let text = String::from_utf16_lossy(&wide)
            .trim_end_matches('\0')
            .to_string();
        (!text.trim().is_empty()).then_some(text)
    });
    let files = raw.hdrop.and_then(|bytes| {
        let paths = parse_hdrop(&bytes);
        (!paths.is_empty()).then_some(paths)
    });
    let out = CapturedFormats {
        unicode_text,
        html: raw.html,
        rtf: raw.rtf,
        png: raw.png,
        dib: raw.dib,
        files,
    };
    if out.is_empty() {
        return None;
    }
    Some((seq, out))
}

/// 复制来源进程名（剪贴板所有者，取不到退回前台窗口进程）。
pub fn source_process() -> String {
    fn process_name_from_hwnd(hwnd: HWND) -> Option<String> {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == 0 {
            return None;
        }
        let process = unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?
        };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        };
        unsafe { let _ = windows::Win32::Foundation::CloseHandle(process); };
        if ok.is_ok() && len > 0 {
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            std::path::Path::new(&full)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
        } else {
            None
        }
    }
    unsafe {
        if let Ok(owner) = GetClipboardOwner() {
            if let Some(name) = process_name_from_hwnd(owner) {
                return name;
            }
        }
        if let Some(name) = process_name_from_hwnd(GetForegroundWindow()) {
            return name;
        }
    }
    "unknown".to_string()
}

// ───────────────────────────── DIB → PNG

fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn read_i32(b: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const BI_ALPHABITFIELDS: u32 = 6;

/// 从 32bpp 像素按位域掩码提取 8 位通道值（支持任意位移与位宽）。
fn mask_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max = mask >> shift;
    let v = (pixel >> shift) & max;
    if max == 0xFF {
        v as u8
    } else {
        ((v as u64 * 255 + max as u64 / 2) / max as u64) as u8
    }
}

/// CF_DIB / CF_DIBV5 字节解码为 RGBA。
/// 支持 32/24/8/4/1 bpp、top-down 负高度、BI_BITFIELDS（头后或头内掩码）与 BI_ALPHABITFIELDS。
/// 所有偏移/长度均做边界检查，损坏数据返回 None 而不是 panic。
pub fn dib_to_rgba(dib: &[u8]) -> Option<image::RgbaImage> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = read_u32(dib, 0) as usize;
    if header_size < 40 || header_size > dib.len() {
        return None;
    }
    let width_raw = read_i32(dib, 4);
    let height_raw = read_i32(dib, 8);
    let planes = read_u16(dib, 12);
    let bit_count = read_u16(dib, 14);
    let compression = read_u32(dib, 16);
    let clr_used = read_u32(dib, 32);
    if width_raw <= 0 || planes == 0 || height_raw == 0 || height_raw == i32::MIN {
        return None;
    }
    let top_down = height_raw < 0;
    let width = width_raw as usize;
    let height = height_raw.unsigned_abs() as usize;
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return None;
    }
    let bpp = bit_count as usize;
    if !matches!(bpp, 32 | 24 | 8 | 4 | 1) {
        return None;
    }
    let mut masks = [0u32; 4];
    let mut mask_bytes = 0usize;
    match compression {
        BI_RGB => {}
        BI_BITFIELDS | BI_ALPHABITFIELDS => {
            // 仅支持 32bpp 位域（16bpp 不在支持范围）
            if bpp != 32 {
                return None;
            }
            if header_size >= 52 {
                // V2/V3/V4/V5 头：掩码位于头部内 40..52；V3/V4/V5 另含 alpha 掩码（偏移 52）
                masks[0] = read_u32(dib, 40);
                masks[1] = read_u32(dib, 44);
                masks[2] = read_u32(dib, 48);
                if header_size >= 56 {
                    masks[3] = read_u32(dib, 52);
                }
            } else {
                // 40 字节头：紧跟在头后的掩码区（BI_BITFIELDS 3 个，BI_ALPHABITFIELDS 4 个）
                let count = if compression == BI_ALPHABITFIELDS { 4 } else { 3 };
                mask_bytes = count * 4;
                if header_size.checked_add(mask_bytes)? > dib.len() {
                    return None;
                }
                for (i, m) in masks.iter_mut().take(count).enumerate() {
                    *m = read_u32(dib, header_size + i * 4);
                }
            }
        }
        _ => return None,
    }
    let palette_entries = if bpp <= 8 {
        if clr_used > 0 && clr_used as usize <= (1usize << bpp) {
            clr_used as usize
        } else {
            1usize << bpp
        }
    } else {
        0
    };
    let palette_size = palette_entries.checked_mul(4)?;
    let palette_start = header_size.checked_add(mask_bytes)?;
    let pixel_offset = palette_start.checked_add(palette_size)?;
    if pixel_offset > dib.len() {
        return None;
    }
    let row_bytes = width.checked_mul(bpp)?.checked_add(31)? / 32 * 4;
    let total = row_bytes.checked_mul(height)?;
    if pixel_offset.checked_add(total)? > dib.len() {
        return None;
    }
    let pixel_origin = &dib[pixel_offset..pixel_offset + total];
    let palette = |idx: usize| -> [u8; 4] {
        if idx < palette_entries {
            let off = palette_start + idx * 4;
            if off + 4 <= dib.len() {
                return [dib[off + 2], dib[off + 1], dib[off], 255]; // BGRA → RGBA
            }
        }
        [0, 0, 0, 255]
    };
    let mut img = image::RgbaImage::new(width as u32, height as u32);
    if bpp == 32 {
        let mut pixels: Vec<[u8; 4]> = Vec::with_capacity(width * height);
        let mut has_alpha = false;
        let mut has_rgb = false;
        for y in 0..height {
            let src_y = if top_down { y } else { height - 1 - y };
            let row = &pixel_origin[src_y * row_bytes..(src_y + 1) * row_bytes];
            for x in 0..width {
                let off = x * 4;
                let (r, g, b, a) = if compression == BI_RGB {
                    let b = row[off];
                    let g = row[off + 1];
                    let r = row[off + 2];
                    let a = row[off + 3];
                    (r, g, b, a)
                } else {
                    let px = u32::from_le_bytes([
                        row[off],
                        row[off + 1],
                        row[off + 2],
                        row[off + 3],
                    ]);
                    let a = if masks[3] != 0 {
                        mask_channel(px, masks[3])
                    } else {
                        255
                    };
                    (
                        mask_channel(px, masks[0]),
                        mask_channel(px, masks[1]),
                        mask_channel(px, masks[2]),
                        a,
                    )
                };
                if a != 0 {
                    has_alpha = true;
                }
                if r != 0 || g != 0 || b != 0 {
                    has_rgb = true;
                }
                pixels.push([r, g, b, a]);
            }
        }
        // 32bpp 常见「alpha 全 0 但 RGB 非零」：说明写者未提供 alpha，按不透明处理
        let force_opaque = !has_alpha && has_rgb;
        for y in 0..height {
            for x in 0..width {
                let mut p = pixels[y * width + x];
                if force_opaque {
                    p[3] = 255;
                }
                img.put_pixel(x as u32, y as u32, image::Rgba(p));
            }
        }
        return Some(img);
    }
    for y in 0..height {
        let src_y = if top_down { y } else { height - 1 - y };
        let row = &pixel_origin[src_y * row_bytes..(src_y + 1) * row_bytes];
        for x in 0..width {
            let px = match bpp {
                24 => {
                    let off = x * 3;
                    [row[off + 2], row[off + 1], row[off], 255]
                }
                8 => palette(row[x] as usize),
                4 => {
                    let byte = row[x / 2];
                    let idx = if x % 2 == 0 { byte >> 4 } else { byte & 0x0F };
                    palette(idx as usize)
                }
                1 => {
                    let bit = (row[x / 8] >> (7 - (x % 8))) & 1;
                    palette(bit as usize)
                }
                _ => [0, 0, 0, 255],
            };
            img.put_pixel(x as u32, y as u32, image::Rgba(px));
        }
    }
    Some(img)
}

/// PNG 字节解码为 RGBA。
pub fn png_to_rgba(bytes: &[u8]) -> Option<image::RgbaImage> {
    image::load_from_memory(bytes).ok().map(|i| i.to_rgba8())
}

/// RGBA 编码为 PNG 字节。
pub fn rgba_to_png(img: &image::RgbaImage) -> Option<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()
        .map(|_| out.into_inner())
}

// ───────────────────────────── 写回

/// 把一组格式写回剪贴板（先 Empty）。写回后调用方负责 Close（本函数自包含）。
/// 所有编码/解码（含 PNG 解码重建 DIB）与 HGLOBAL 分配都在锁外完成，
/// 持锁期间只做 EmptyClipboard + SetClipboardData，尽量缩短持锁时间。
pub fn write_replay(replay: &ReplayFormats) -> Result<(), String> {
    let mut payloads: Vec<(u32, Vec<u8>)> = Vec::new();
    if let Some(text) = &replay.unicode_text {
        payloads.push((CF_UNICODETEXT, utf16_bytes(text)));
    }
    if let Some(html) = &replay.html {
        payloads.push((register_format("HTML Format"), html.clone()));
    }
    if let Some(rtf) = &replay.rtf {
        payloads.push((register_format("Rich Text Format"), rtf.clone()));
    }
    if let Some(png) = &replay.png {
        payloads.push((register_format("PNG"), png.clone()));
        // 大多数接收方期望 DIB；从 PNG 重建一份（锁外解码，失败不阻塞）
        if let Some(img) = png_to_rgba(png) {
            payloads.push((CF_DIB, rgba_to_dib(&img)));
        }
    }
    if let Some(paths) = &replay.hdrop_paths {
        payloads.push((CF_HDROP, build_hdrop(paths)));
    }

    // 锁外预分配并填充 HGLOBAL
    let mut pending: Vec<(u32, HGLOBAL)> = Vec::with_capacity(payloads.len());
    for (format, data) in &payloads {
        match alloc_hglobal(data) {
            Ok(hmem) => pending.push((*format, hmem)),
            Err(err) => {
                for (_, h) in &pending {
                    unsafe { GlobalFree_inner(*h) };
                }
                return Err(err);
            }
        }
    }

    if !open_clipboard() {
        for (_, h) in &pending {
            unsafe { GlobalFree_inner(*h) };
        }
        return Err("剪贴板被占用，写回失败".into());
    }
    let result = (|| {
        unsafe {
            EmptyClipboard().map_err(|e| format!("清空剪贴板失败: {e}"))?;
        }
        let mut iter = pending.into_iter();
        while let Some((format, hmem)) = iter.next() {
            let res = unsafe { SetClipboardData(format, Some(HANDLE(hmem.0))) };
            if let Err(e) = res {
                // 失败：该句柄与尚未写入的句柄都要释放；已成功交给系统的不能再释放
                unsafe { GlobalFree_inner(hmem) };
                for (_, rest) in iter {
                    unsafe { GlobalFree_inner(rest) };
                }
                return Err(format!("写入剪贴板格式 {format} 失败: {e}"));
            }
        }
        Ok(())
    })();
    unsafe { let _ = CloseClipboard(); }
    result
}

fn register_format(name: &str) -> u32 {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) }
}

/// 分配可移动到剪贴板的全局内存并拷贝字节（不依赖剪贴板锁）。
fn alloc_hglobal(data: &[u8]) -> Result<HGLOBAL, String> {
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1))
            .map_err(|e| format!("分配内存失败: {e}"))?;
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = GlobalFree_inner(hmem);
            return Err("锁定内存失败".into());
        }
        if data.is_empty() {
            std::ptr::write_bytes(ptr as *mut u8, 0, 1);
        } else {
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
        }
        let _ = GlobalUnlock(hmem);
        Ok(hmem)
    }
}

#[allow(non_snake_case)]
unsafe fn GlobalFree_inner(hmem: HGLOBAL) {
    use windows::Win32::Foundation::GlobalFree;
    unsafe {
        let _ = GlobalFree(Some(hmem));
    }
}

/// RGBA 编码为 CF_DIB 字节（32bpp BI_RGB，bottom-up）。
pub fn rgba_to_dib(img: &image::RgbaImage) -> Vec<u8> {
    let (w, h) = img.dimensions();
    let mut header = Vec::with_capacity(40);
    header.extend_from_slice(&40u32.to_le_bytes());
    header.extend_from_slice(&(w as i32).to_le_bytes());
    header.extend_from_slice(&(h as i32).to_le_bytes()); // 正高度 = bottom-up
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&32u16.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&0i32.to_le_bytes());
    header.extend_from_slice(&0i32.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    let row_bytes = (w as usize * 4 + 3) / 4 * 4;
    let mut pixels = Vec::with_capacity(row_bytes * h as usize);
    for y in (0..h).rev() {
        let mut row = Vec::with_capacity(row_bytes);
        for x in 0..w {
            let p = img.get_pixel(x, y);
            row.push(p[2]);
            row.push(p[1]);
            row.push(p[0]);
            row.push(p[3]);
        }
        row.resize(row_bytes, 0);
        pixels.extend_from_slice(&row);
    }
    header.extend_from_slice(&pixels);
    header
}

// ───────────────────────────── 粘贴键注入

/// 合成一次 Ctrl+V 交给前台程序（上游 simulate_paste 同款）。
pub fn simulate_paste() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_V,
    };
    unsafe fn send_marked(vk: u16, up: bool) {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                    time: 0,
                    dwExtraInfo: crate::sound::PASTE_INPUT_MARKER,
                },
            },
        };
        unsafe {
            SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
        }
    }
    unsafe {
        send_marked(VK_CONTROL.0, true); // 防止用户还按着 Ctrl 导致双击
        send_marked(VK_CONTROL.0, false);
        std::thread::sleep(std::time::Duration::from_millis(30));
        send_marked(VK_V.0, false);
        std::thread::sleep(std::time::Duration::from_millis(30));
        send_marked(VK_V.0, true);
        send_marked(VK_CONTROL.0, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdrop_roundtrip() {
        let paths = vec!["C:\\a\\b.txt".to_string(), "D:\\测试 图.png".to_string()];
        let bytes = build_hdrop(&paths);
        assert_eq!(parse_hdrop(&bytes), paths);
        assert_eq!(read_u32(&bytes, 0), 20);
    }

    #[test]
    fn utf16_bytes_null_terminated() {
        let b = utf16_bytes("ab");
        assert_eq!(b.len(), 8); // 2 chars + double NUL（4 个 u16）
        assert_eq!(&b[4..], &[0, 0, 0, 0]);
    }

    #[test]
    fn dib_roundtrip_32bpp() {
        let img = image::RgbaImage::from_pixel(3, 2, image::Rgba([255, 0, 0, 255]));
        let dib = rgba_to_dib(&img);
        let back = dib_to_rgba(&dib).expect("decode");
        assert_eq!(back.dimensions(), (3, 2));
        assert_eq!(back.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn dib_top_down_and_24bpp() {
        // 3x1 24bpp top-down（负高度），补全 40 字节 BITMAPINFOHEADER
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes()); // size
        dib.extend_from_slice(&3i32.to_le_bytes()); // width
        dib.extend_from_slice(&(-1i32).to_le_bytes()); // height（top-down）
        dib.extend_from_slice(&1u16.to_le_bytes()); // planes
        dib.extend_from_slice(&24u16.to_le_bytes()); // bit count
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib.extend_from_slice(&0u32.to_le_bytes()); // size image
        dib.extend_from_slice(&0i32.to_le_bytes()); // x pels
        dib.extend_from_slice(&0i32.to_le_bytes()); // y pels
        dib.extend_from_slice(&0u32.to_le_bytes()); // clr used
        dib.extend_from_slice(&0u32.to_le_bytes()); // clr important
        // 行按 top-down 直接排：3 像素 BGR + 3 字节行尾填充
        dib.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 0, 0, 0]);
        let back = dib_to_rgba(&dib).expect("decode");
        assert_eq!(back.get_pixel(0, 0).0, [3, 2, 1, 255]);
        assert_eq!(back.get_pixel(2, 0).0, [9, 8, 7, 255]);
    }

    /// 构造 40 字节 BITMAPINFOHEADER 的 DIB，掩码紧跟在头后（40 字节头格式）。
    fn build_dib40(
        width: i32,
        height: i32,
        bpp: u16,
        compression: u32,
        masks: &[u32],
        pixels: &[u8],
    ) -> Vec<u8> {
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&width.to_le_bytes());
        dib.extend_from_slice(&height.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&bpp.to_le_bytes());
        dib.extend_from_slice(&compression.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        for m in masks {
            dib.extend_from_slice(&m.to_le_bytes());
        }
        dib.extend_from_slice(pixels);
        dib
    }

    #[test]
    fn dib_bitfields_masks_are_not_pixels() {
        // 4x1 32bpp BI_BITFIELDS：3 个掩码跟在 40 字节头后，像素必须从偏移 52 开始
        let masks = [0x00FF_0000u32, 0x0000_FF00, 0x0000_00FF];
        let pixels = [
            0x00, 0x00, 0xFF, 0x00, // 红
            0x00, 0xFF, 0x00, 0x00, // 绿
            0xFF, 0x00, 0x00, 0x00, // 蓝
            0xFF, 0xFF, 0xFF, 0x00, // 白
        ];
        let dib = build_dib40(4, 1, 32, 3, &masks, &pixels);
        let back = dib_to_rgba(&dib).expect("decode bitfields");
        assert_eq!(back.dimensions(), (4, 1));
        assert_eq!(back.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(back.get_pixel(1, 0).0, [0, 255, 0, 255]);
        assert_eq!(back.get_pixel(2, 0).0, [0, 0, 255, 255]);
        assert_eq!(back.get_pixel(3, 0).0, [255, 255, 255, 255]);
    }

    #[test]
    fn dib_alphabitfields_keeps_semi_transparency() {
        // 4x1 32bpp BI_ALPHABITFIELDS：4 个掩码（含 alpha）跟在头后
        let masks = [0x00FF_0000u32, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000];
        let pixels = [
            0x00, 0x00, 0xFF, 0xFF, // 不透明红
            0x00, 0xFF, 0x00, 0xFF, // 不透明绿
            0xFF, 0x00, 0x00, 0xFF, // 不透明蓝
            0x00, 0x00, 0xFF, 0x80, // 半透明红
        ];
        let dib = build_dib40(4, 1, 32, 6, &masks, &pixels);
        let back = dib_to_rgba(&dib).expect("decode alphabitfields");
        assert_eq!(back.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(back.get_pixel(1, 0).0, [0, 255, 0, 255]);
        assert_eq!(back.get_pixel(2, 0).0, [0, 0, 255, 255]);
        assert_eq!(back.get_pixel(3, 0).0, [255, 0, 0, 128]);
    }

    #[test]
    fn dib_32bpp_zero_alpha_rgb_nonzero_becomes_opaque() {
        // BI_RGB 32bpp：alpha 字节全 0 但 RGB 非零 → 置不透明
        let pixels = [
            0x00, 0x00, 0xFF, 0x00, // 红
            0x00, 0xFF, 0x00, 0x00, // 绿
            0xFF, 0x00, 0x00, 0x00, // 蓝
            0xFF, 0xFF, 0xFF, 0x00, // 白
        ];
        let dib = build_dib40(4, 1, 32, 0, &[], &pixels);
        let back = dib_to_rgba(&dib).expect("decode bgrx");
        assert_eq!(back.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(back.get_pixel(1, 0).0, [0, 255, 0, 255]);
        assert_eq!(back.get_pixel(2, 0).0, [0, 0, 255, 255]);
        assert_eq!(back.get_pixel(3, 0).0, [255, 255, 255, 255]);
    }

    #[test]
    fn dib_32bpp_explicit_alpha_is_preserved() {
        let pixels = [0x00, 0x00, 0xFF, 0x80];
        let dib = build_dib40(1, 1, 32, 0, &[], &pixels);
        let back = dib_to_rgba(&dib).expect("decode bgra");
        assert_eq!(back.get_pixel(0, 0).0, [255, 0, 0, 128]);
    }

    #[test]
    fn dib_truncated_or_invalid_returns_none_without_panicking() {
        let masks = [0x00FF_0000u32, 0x0000_FF00, 0x0000_00FF];
        let pixels = [0x00, 0x00, 0xFF, 0x00];
        let dib = build_dib40(1, 1, 32, 3, &masks, &pixels);
        // 头部后缺掩码/缺像素
        assert!(dib_to_rgba(&dib[..48]).is_none());
        assert!(dib_to_rgba(&dib[..52]).is_none());
        assert!(dib_to_rgba(&dib[..dib.len() - 1]).is_none());
        // 头部尺寸非法
        let mut bad = dib.clone();
        bad[0..4].copy_from_slice(&12u32.to_le_bytes());
        assert!(dib_to_rgba(&bad).is_none());
        // 宽度溢出上限
        let mut bad = dib.clone();
        bad[4..8].copy_from_slice(&20000i32.to_le_bytes());
        assert!(dib_to_rgba(&bad).is_none());
    }
}
