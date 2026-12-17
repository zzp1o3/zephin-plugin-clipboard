//! 热键配置的解析、显示与到 global-hotkey 的转换。

use serde::de::{self, Deserializer};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// 以字符串形式持久化的热键，例如 "Win+Shift+C"、"Ctrl+Space"；空字符串表示未绑定。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HotkeySpec {
    pub win: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// 规范化后的键名：A-Z、0-9、F1-F24、Space、Tab、Enter、Esc、Plus、Minus 等
    pub key: String,
}

impl Default for HotkeySpec {
    fn default() -> Self {
        Self {
            win: false,
            ctrl: false,
            shift: false,
            alt: false,
            key: String::new(),
        }
    }
}

impl HotkeySpec {
    pub fn is_empty(&self) -> bool {
        self.key.is_empty()
    }

    /// 是否为不带任何修饰键的单独 Space（速览空格激活模式，由全局空格钩子按前台上下文触发）。
    pub fn is_bare_space(&self) -> bool {
        !self.win && !self.ctrl && !self.alt && !self.shift && self.key == "Space"
    }

    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Ok(Self::default());
        }
        let mut spec = Self::default();
        let parts: Vec<&str> = trimmed.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            return Err("空热键".into());
        }
        for (idx, part) in parts.iter().enumerate() {
            let lower = part.to_ascii_lowercase();
            let is_last = idx == parts.len() - 1;
            match lower.as_str() {
                "win" | "windows" | "super" | "meta" => spec.win = true,
                "ctrl" | "control" => spec.ctrl = true,
                "shift" => spec.shift = true,
                "alt" => spec.alt = true,
                _ => {
                    if !is_last {
                        return Err(format!("未知修饰键: {part}"));
                    }
                    spec.key = normalize_key(part)?;
                }
            }
        }
        if spec.key.is_empty() {
            return Err("缺少主键".into());
        }
        Ok(spec)
    }

    /// 转换为 Windows 虚拟键码（用于低级键盘钩子回退）；无法识别时返回 None。
    pub fn to_vk(&self) -> Option<u32> {
        let key = self.key.as_str();
        if key.chars().count() == 1 {
            let ch = key.chars().next().unwrap().to_ascii_uppercase();
            if ch.is_ascii_alphabetic() || ch.is_ascii_digit() {
                return Some(ch as u32);
            }
        }
        let vk = match key {
            "Space" => 0x20,
            "Tab" => 0x09,
            "Enter" => 0x0D,
            "Esc" => 0x1B,
            "Plus" => 0xBB,
            "Minus" => 0xBD,
            "Left" => 0x25,
            "Up" => 0x26,
            "Right" => 0x27,
            "Down" => 0x28,
            "Home" => 0x24,
            "End" => 0x23,
            "PageUp" => 0x21,
            "PageDown" => 0x22,
            "Delete" => 0x2E,
            "Backspace" => 0x08,
            "Insert" => 0x2D,
            _ => {
                if let Some(rest) = key.strip_prefix('F') {
                    if let Ok(n) = rest.parse::<u32>() {
                        if (1..=24).contains(&n) {
                            return Some(0x70 + n - 1);
                        }
                    }
                }
                return None;
            }
        };
        Some(vk)
    }

    /// 转换为 global-hotkey 的热键定义；未绑定或无法识别时返回 None。
    pub fn to_global(&self) -> Option<global_hotkey::hotkey::HotKey> {
        use global_hotkey::hotkey::{HotKey, Modifiers};
        let code = key_to_code(&self.key)?;
        let mut mods = Modifiers::empty();
        if self.win {
            mods |= Modifiers::META;
        }
        if self.ctrl {
            mods |= Modifiers::CONTROL;
        }
        if self.shift {
            mods |= Modifiers::SHIFT;
        }
        if self.alt {
            mods |= Modifiers::ALT;
        }
        Some(HotKey::new(Some(mods), code))
    }
}

impl fmt::Display for HotkeySpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts: Vec<&str> = Vec::new();
        if self.win {
            parts.push("Win");
        }
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if !self.key.is_empty() {
            parts.push(&self.key);
        }
        write!(f, "{}", parts.join("+"))
    }
}

impl FromStr for HotkeySpec {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for HotkeySpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for HotkeySpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        HotkeySpec::parse(&s).map_err(de::Error::custom)
    }
}

fn normalize_key(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("缺少主键".into());
    }
    let upper = trimmed.to_ascii_uppercase();
    // 单字符字母/数字
    if trimmed.chars().count() == 1 {
        let ch = trimmed.chars().next().unwrap();
        if ch.is_ascii_alphabetic() || ch.is_ascii_digit() {
            return Ok(upper);
        }
        return match ch {
            '+' => Ok("Plus".into()),
            '-' => Ok("Minus".into()),
            _ => Err(format!("不支持的按键: {trimmed}")),
        };
    }
    let named = match upper.as_str() {
        "SPACE" | "SPACEBAR" => "Space",
        "TAB" => "Tab",
        "ENTER" | "RETURN" => "Enter",
        "ESC" | "ESCAPE" => "Esc",
        "PLUS" | "EQUAL" => "Plus",
        "MINUS" => "Minus",
        "LEFT" => "Left",
        "RIGHT" => "Right",
        "UP" => "Up",
        "DOWN" => "Down",
        "HOME" => "Home",
        "END" => "End",
        "PAGEUP" | "PGUP" => "PageUp",
        "PAGEDOWN" | "PGDN" => "PageDown",
        "DELETE" | "DEL" => "Delete",
        "BACKSPACE" | "BACK" => "Backspace",
        "INSERT" | "INS" => "Insert",
        _ => {
            if let Some(rest) = upper.strip_prefix('F') {
                if let Ok(n) = rest.parse::<u32>() {
                    if (1..=24).contains(&n) {
                        return Ok(format!("F{n}"));
                    }
                }
            }
            return Err(format!("不支持的按键: {trimmed}"));
        }
    };
    Ok(named.to_string())
}

/// 仅供测试与转换使用：把规范键名映射为 global-hotkey 的 Code。
fn key_to_code(key: &str) -> Option<global_hotkey::hotkey::Code> {
    use global_hotkey::hotkey::Code;
    if key.chars().count() == 1 {
        let ch = key.chars().next().unwrap();
        if ch.is_ascii_alphabetic() {
            return Some(match ch.to_ascii_uppercase() {
                'A' => Code::KeyA,
                'B' => Code::KeyB,
                'C' => Code::KeyC,
                'D' => Code::KeyD,
                'E' => Code::KeyE,
                'F' => Code::KeyF,
                'G' => Code::KeyG,
                'H' => Code::KeyH,
                'I' => Code::KeyI,
                'J' => Code::KeyJ,
                'K' => Code::KeyK,
                'L' => Code::KeyL,
                'M' => Code::KeyM,
                'N' => Code::KeyN,
                'O' => Code::KeyO,
                'P' => Code::KeyP,
                'Q' => Code::KeyQ,
                'R' => Code::KeyR,
                'S' => Code::KeyS,
                'T' => Code::KeyT,
                'U' => Code::KeyU,
                'V' => Code::KeyV,
                'W' => Code::KeyW,
                'X' => Code::KeyX,
                'Y' => Code::KeyY,
                'Z' => Code::KeyZ,
                _ => return None,
            });
        }
        if ch.is_ascii_digit() {
            return Some(match ch {
                '0' => Code::Digit0,
                '1' => Code::Digit1,
                '2' => Code::Digit2,
                '3' => Code::Digit3,
                '4' => Code::Digit4,
                '5' => Code::Digit5,
                '6' => Code::Digit6,
                '7' => Code::Digit7,
                '8' => Code::Digit8,
                '9' => Code::Digit9,
                _ => return None,
            });
        }
    }
    Some(match key {
        "Space" => Code::Space,
        "Tab" => Code::Tab,
        "Enter" => Code::Enter,
        "Esc" => Code::Escape,
        "Plus" => Code::Equal,
        "Minus" => Code::Minus,
        "Left" => Code::ArrowLeft,
        "Right" => Code::ArrowRight,
        "Up" => Code::ArrowUp,
        "Down" => Code::ArrowDown,
        "Home" => Code::Home,
        "End" => Code::End,
        "PageUp" => Code::PageUp,
        "PageDown" => Code::PageDown,
        "Delete" => Code::Delete,
        "Backspace" => Code::Backspace,
        "Insert" => Code::Insert,
        _ => {
            if let Some(rest) = key.strip_prefix('F') {
                return rest.parse::<u8>().ok().and_then(|n| match n {
                    1 => Some(Code::F1),
                    2 => Some(Code::F2),
                    3 => Some(Code::F3),
                    4 => Some(Code::F4),
                    5 => Some(Code::F5),
                    6 => Some(Code::F6),
                    7 => Some(Code::F7),
                    8 => Some(Code::F8),
                    9 => Some(Code::F9),
                    10 => Some(Code::F10),
                    11 => Some(Code::F11),
                    12 => Some(Code::F12),
                    13 => Some(Code::F13),
                    14 => Some(Code::F14),
                    15 => Some(Code::F15),
                    16 => Some(Code::F16),
                    17 => Some(Code::F17),
                    18 => Some(Code::F18),
                    19 => Some(Code::F19),
                    20 => Some(Code::F20),
                    21 => Some(Code::F21),
                    22 => Some(Code::F22),
                    23 => Some(Code::F23),
                    24 => Some(Code::F24),
                    _ => None,
                });
            }
            return None;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_default_color_picker_hotkey() {
        let spec = HotkeySpec::parse("Win+Shift+C").unwrap();
        assert!(spec.win && spec.shift && !spec.ctrl && !spec.alt);
        assert_eq!(spec.key, "C");
        assert_eq!(spec.to_string(), "Win+Shift+C");
    }

    #[test]
    fn parse_bare_space() {
        let spec = HotkeySpec::parse("Space").unwrap();
        assert!(spec.is_bare_space());
        assert_eq!(spec.to_string(), "Space");
        let combo = HotkeySpec::parse("Ctrl+Space").unwrap();
        assert!(!combo.is_bare_space());
    }

    #[test]
    fn parse_plus_key() {
        let spec = HotkeySpec::parse("Win+Ctrl+Plus").unwrap();
        assert_eq!(spec.key, "Plus");
        assert_eq!(spec.to_string(), "Win+Ctrl+Plus");
    }

    #[test]
    fn empty_hotkey_is_unbound() {
        let spec = HotkeySpec::default();
        assert!(spec.is_empty());
        assert_eq!(spec.to_string(), "");
        assert!(spec.to_global().is_none());
    }

    #[test]
    fn invalid_is_error() {
        assert!(HotkeySpec::parse("Win+Foo+Bar").is_err());
    }

    #[test]
    fn roundtrip_via_json() {
        let spec = HotkeySpec::parse("Ctrl+Space").unwrap();
        let json = serde_json::to_string(&spec).unwrap();
        assert_eq!(json, "\"Ctrl+Space\"");
        let back: HotkeySpec = serde_json::from_str(&json).unwrap();
        assert_eq!(spec, back);
    }

    #[test]
    fn converts_to_global_hotkey() {
        let spec = HotkeySpec::parse("Win+Shift+C").unwrap();
        assert!(spec.to_global().is_some());
    }

    #[test]
    fn function_keys_extend_to_f24() {
        // global-hotkey 0.11 的 Code 枚举包含 F13..F24，解析与转换都应完整支持
        for key in ["F13", "F24"] {
            let spec = HotkeySpec::parse(key).unwrap();
            assert_eq!(spec.key, key);
            assert!(spec.to_vk().is_some());
            assert!(spec.to_global().is_some(), "{key} 应能转换为全局热键");
        }
    }
}
