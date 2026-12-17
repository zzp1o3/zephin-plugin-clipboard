//! 粘贴：重建条目负载写回剪贴板，再合成 Ctrl+V；写回前后暂停监听防自吸。

use std::sync::Arc;

use crate::clip::{ReplayFormats, simulate_paste, write_replay};
use crate::monitor::PauseGate;
use crate::models::{ClipItem, ContentKind};
use crate::store::Store;

/// 从数据库负载重建回放格式集。
pub fn build_replay(store: &Store, item: &ClipItem, plain: bool) -> Result<ReplayFormats, String> {
    let formats = store.load_formats(item.id)?;
    let mut replay = ReplayFormats::default();
    if plain {
        replay.unicode_text = Some(match item.kind {
            ContentKind::Text | ContentKind::RichText => item.text.clone(),
            ContentKind::File => {
                let paths: Vec<String> = serde_json::from_str(&item.text).unwrap_or_default();
                paths.join("\n")
            }
            ContentKind::Image => {
                // 图片条目的「纯文本」贴文件路径
                store
                    .image_path(&item.image_id)
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default()
            }
        });
        return Ok(replay);
    }
    for (name, data) in formats {
        match name.as_str() {
            "CF_UNICODETEXT" => {
                let mut wide = Vec::with_capacity(data.len() / 2);
                for pair in data.chunks_exact(2) {
                    wide.push(u16::from_le_bytes([pair[0], pair[1]]));
                }
                let text =
                    String::from_utf16_lossy(&wide).trim_end_matches('\0').to_string();
                replay.unicode_text = Some(text);
            }
            "HTML Format" => replay.html = Some(data),
            "Rich Text Format" => replay.rtf = Some(data),
            "PNG" => replay.png = Some(data),
            "CF_HDROP" => replay.hdrop_paths = Some(crate::clip::parse_hdrop(&data)),
            _ => {}
        }
    }
    // 图片条目：负载只有 PNG（落盘），从文件补
    if item.kind == ContentKind::Image {
        if replay.png.is_none() {
            if let Some(path) = store.image_path(&item.image_id) {
                replay.png = std::fs::read(&path).ok();
            }
        }
        if replay.unicode_text.is_none() {
            replay.unicode_text = Some(String::new());
        }
    }
    Ok(replay)
}

/// 多选合并：文本条目用 "\n\n" 连接（含 HTML 则一并连接）；文件条目合并为多文件；不支持图片与文本混排。
pub fn build_merge_replay(
    store: &Store,
    items: &[ClipItem],
) -> Result<ReplayFormats, String> {
    let has_image = items.iter().any(|i| i.kind == ContentKind::Image);
    let all_files = items.iter().all(|i| i.kind == ContentKind::File);
    if has_image && !items.iter().all(|i| i.kind == ContentKind::Image) {
        return Err("暂不支持图片与文本混合合并".into());
    }
    if all_files {
        let mut paths = Vec::new();
        for item in items {
            if let Ok(list) = serde_json::from_str::<Vec<String>>(&item.text) {
                paths.extend(list);
            }
        }
        return Ok(ReplayFormats {
            hdrop_paths: Some(paths),
            ..Default::default()
        });
    }
    let mut text = String::new();
    let mut html = String::new();
    let mut has_html = false;
    for item in items {
        let seg = match item.kind {
            ContentKind::File => {
                let paths: Vec<String> =
                    serde_json::from_str(&item.text).unwrap_or_default();
                paths.join("\n")
            }
            _ => item.text.clone(),
        };
        if !text.is_empty() {
            text.push_str("\n\n");
            if has_html {
                html.push_str("<br><br>");
            }
        }
        text.push_str(&seg);
        if item.kind == ContentKind::RichText {
            if let Ok(fmts) = store.load_formats(item.id) {
                for (name, data) in fmts {
                    if name == "HTML Format" {
                        has_html = true;
                        if let Some(body) = extract_cf_html_body(&data) {
                            html.push_str(&body);
                        }
                    }
                }
            }
        } else {
            let escaped = seg
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('\n', "<br>");
            html.push_str(&escaped);
        }
    }
    Ok(ReplayFormats {
        unicode_text: Some(text),
        html: has_html.then(|| rebuild_cf_html(&html)),
        ..Default::default()
    })
}

/// 提取 CF_HTML 片段的 body 部分（无版本头时原样返回）。
fn extract_cf_html_body(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let start_marker = "<!--StartFragment-->";
    let end_marker = "<!--EndFragment-->";
    let s = text.find(start_marker)? + start_marker.len();
    let e = text[s..].find(end_marker)? + s;
    Some(text[s..e].to_string())
}

/// 按 CF_HTML 规范重建完整片段（头索引由实际内容计算）。
fn rebuild_cf_html(body: &str) -> Vec<u8> {
    let start_html = 105usize;
    let full_start_fragment = start_html + "<html><body>\r\n<!--StartFragment-->".len();
    let end_fragment = full_start_fragment + body.len();
    let full = format!(
        "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{full_start_fragment:010}\r\nEndFragment:{end_fragment:010}\r\n<html><body>\r\n<!--StartFragment-->{body}<!--EndFragment-->\r\n</body>\r\n</html>",
        end_html = end_fragment + "<!--EndFragment-->\r\n</body>\r\n</html>".len(),
    );
    full.into_bytes()
}

/// 执行一次粘贴：写回 → 停顿让前台收到焦点 → Ctrl+V。`pause_ms` 防自吸窗口。
pub fn paste_replay(
    replay: &ReplayFormats,
    gate: &Arc<PauseGate>,
    pause_ms: u64,
) -> Result<(), String> {
    gate.pause_for(pause_ms + 400);
    write_replay(replay)?;
    gate.mark_own_write();
    // 让接收方读到新内容后再注入按键
    std::thread::sleep(std::time::Duration::from_millis(60));
    simulate_paste();
    std::thread::sleep(std::time::Duration::from_millis(50));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cf_html_roundtrip_body() {
        let body = "<p>你好 & 世界</p>";
        let full = rebuild_cf_html(body);
        assert_eq!(extract_cf_html_body(&full).as_deref(), Some(body));
        let header = String::from_utf8_lossy(&full[..100]).to_string();
        assert!(header.contains("StartHTML:"));
    }
}
