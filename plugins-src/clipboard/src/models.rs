//! 剪贴板条目模型与插件设置。

use serde_json::{Value, json};

/// 条目主类型（与上游口径一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentKind {
    Text,
    RichText,
    Image,
    File,
}

impl ContentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ContentKind::Text => "text",
            ContentKind::RichText => "rich_text",
            ContentKind::Image => "image",
            ContentKind::File => "file",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "rich_text" => ContentKind::RichText,
            "image" => ContentKind::Image,
            "file" => ContentKind::File,
            _ => ContentKind::Text,
        }
    }
}

impl Default for ContentKind {
    fn default() -> Self {
        ContentKind::Text
    }
}

/// 一条剪贴板历史。
#[derive(Debug, Clone, Default)]
#[allow(dead_code)] // hash/last_used_at 供调试与后续 UI 使用
pub struct ClipItem {
    pub id: i64,
    pub kind: ContentKind,
    /// 文本条目的正文；富文本条目的纯文本版本；文件条目为 JSON 路径数组；
    /// 图片条目为空。
    pub text: String,
    /// 内容哈希（去重用）。
    pub hash: String,
    /// 图片条目在 clipboard_images/ 下的文件名（不含扩展名）。
    pub image_id: String,
    pub image_w: i64,
    pub image_h: i64,
    /// 来源应用进程名（如 "chrome.exe"）。
    pub source_app: String,
    pub char_count: i64,
    pub created_at: i64,
    pub last_used_at: i64,
    pub favorite: bool,
    pub group_id: Option<i64>,
}

impl ClipItem {
    /// 列表预览用的单行文本。
    pub fn preview(&self) -> String {
        match self.kind {
            ContentKind::Image => {
                format!("图片 {}×{}", self.image_w, self.image_h)
            }
            ContentKind::File => {
                let paths: Vec<String> =
                    serde_json::from_str(&self.text).unwrap_or_default();
                let names: Vec<String> = paths
                    .iter()
                    .map(|p| {
                        std::path::Path::new(p)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| p.clone())
                    })
                    .collect();
                names.join("、")
            }
            _ => self
                .text
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(120)
                .collect(),
        }
    }

    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "id": self.id,
            "kind": self.kind.as_str(),
            "preview": self.preview(),
            "text": if self.kind == ContentKind::File { Value::Null } else { Value::String(self.text.clone()) },
            "image_id": self.image_id,
            "image_w": self.image_w,
            "image_h": self.image_h,
            "source_app": self.source_app,
            "char_count": self.char_count,
            "created_at": self.created_at,
            "favorite": self.favorite,
            "group_id": self.group_id,
        });
        if self.kind == ContentKind::File {
            // 扇形快捷面板需要完整文件路径列表（用于图标/大小/存在性预览）
            v["paths"] = serde_json::from_str::<Value>(&self.text).unwrap_or(json!([]));
        }
        v
    }

    /// 展示用完整负载（宿主内嵌页预览 / OCR / 贴图）。
    pub fn to_detail_json(&self, image_path: Option<&str>) -> Value {
        let mut v = self.to_json();
        if let Some(p) = image_path {
            v["image_path"] = json!(p);
        }
        if self.kind == ContentKind::File {
            v["paths"] = serde_json::from_str::<Value>(&self.text).unwrap_or(json!([]));
        }
        v
    }
}

/// 插件设置（manifest settings + 默认值）。
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub monitor_enabled: bool,
    pub history_limit: i64,
    pub save_images: bool,
    pub image_max_size_mb: i64,
    pub excluded_apps: Vec<String>,
    pub paste_with_format: bool,
    pub paste_pause_ms: u64,
    pub sound_enabled: bool,
    pub copy_sound_path: String,
    pub paste_sound_path: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            monitor_enabled: true,
            history_limit: 100,
            save_images: true,
            image_max_size_mb: 15,
            excluded_apps: Vec::new(),
            paste_with_format: true,
            paste_pause_ms: 800,
            sound_enabled: true,
            copy_sound_path: String::new(),
            paste_sound_path: String::new(),
        }
    }
}

impl Settings {
    pub fn from_value(v: &Value) -> Self {
        let mut s = Self::default();
        s.monitor_enabled = v
            .get("monitor_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(s.monitor_enabled);
        s.history_limit = v
            .get("history_limit")
            .and_then(Value::as_i64)
            .unwrap_or(s.history_limit)
            .clamp(10, 1000);
        s.save_images = v
            .get("save_images")
            .and_then(Value::as_bool)
            .unwrap_or(s.save_images);
        s.image_max_size_mb = v
            .get("image_max_size_mb")
            .and_then(Value::as_i64)
            .unwrap_or(s.image_max_size_mb)
            .clamp(2, 50);
        s.excluded_apps = v
            .get("excluded_apps")
            .and_then(Value::as_str)
            .unwrap_or("")
            .split(|c| c == ',' || c == '，')
            .map(|x| x.trim().trim_start_matches('*').to_lowercase())
            .filter(|x| !x.is_empty())
            .collect();
        s.paste_with_format = v
            .get("paste_with_format")
            .and_then(Value::as_bool)
            .unwrap_or(s.paste_with_format);
        s.paste_pause_ms = v
            .get("paste_pause_ms")
            .and_then(Value::as_u64)
            .unwrap_or(s.paste_pause_ms)
            .clamp(300, 2000);
        s.sound_enabled = v
            .get("sound_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(s.sound_enabled);
        s.copy_sound_path = v
            .get("copy_sound_path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        s.paste_sound_path = v
            .get("paste_sound_path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        s
    }
}

/// 自制 FNV-1a 64 位哈希（去重用，非安全用途）。
pub fn fnv1a(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// 现在的毫秒时间戳。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_parse_defaults_and_excluded() {
        let s = Settings::from_value(&json!({
            "excluded_apps": "1Password, KeepPass，*Bitwarden",
            "history_limit": 5000,
        }));
        assert!(s.monitor_enabled);
        assert_eq!(s.history_limit, 1000);
        assert_eq!(s.excluded_apps, vec!["1password", "keeppass", "bitwarden"]);
        assert_eq!(Settings::from_value(&json!({})), Settings::default());
    }

    #[test]
    fn fnv1a_is_stable() {
        assert_eq!(fnv1a(b"hello"), fnv1a(b"hello"));
        assert_ne!(fnv1a(b"hello"), fnv1a(b"Hello"));
    }

    #[test]
    fn preview_variants() {
        let mut item = ClipItem {
            kind: ContentKind::File,
            ..Default::default()
        };
        item.text = json!(["C:\\a\\b.txt", "C:\\c.png"]).to_string();
        assert_eq!(item.preview(), "b.txt、c.png");
        item = ClipItem {
            kind: ContentKind::Text,
            text: "第一行\n第二行".into(),
            ..Default::default()
        };
        assert_eq!(item.preview(), "第一行");
        item = ClipItem {
            kind: ContentKind::Image,
            image_w: 1920,
            image_h: 1080,
            ..Default::default()
        };
        assert_eq!(item.preview(), "图片 1920×1080");
    }
}
