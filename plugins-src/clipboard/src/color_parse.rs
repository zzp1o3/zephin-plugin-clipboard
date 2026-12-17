//! 剪贴板颜色代码解析：支持 HEX、RGB(A)、HSL(A)、HSV/HSB、HWB、CMYK 等常见格式。

use eframe::egui::Color32;

/// 解析颜色代码，返回 (颜色, 规范化十六进制字符串)。
/// 仅在整段文本（忽略首尾空白）确实是一种颜色表示时返回 Some，避免误判普通文本。
pub fn parse_color_value(text: &str) -> Option<(Color32, String)> {
    let t = text.trim();
    if t.is_empty() || t.contains('\n') || t.contains('\r') || t.len() > 96 {
        return None;
    }
    let (r, g, b, a) = if let Some(rgba) = parse_hex(t) {
        rgba
    } else {
        parse_functional(t)?
    };
    let alpha = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
    let color = Color32::from_rgba_unmultiplied(r, g, b, alpha);
    let hex = if alpha == 255 {
        format!("#{:02X}{:02X}{:02X}", r, g, b)
    } else {
        format!("#{:02X}{:02X}{:02X}{:02X}", r, g, b, alpha)
    };
    Some((color, hex))
}

fn parse_hex(text: &str) -> Option<(u8, u8, u8, f32)> {
    let raw = text
        .strip_prefix('#')
        .or_else(|| text.strip_prefix("0x"))
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    if raw.is_empty() || !raw.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let expand = |s: &str| -> Option<Vec<u8>> {
        s.chars()
            .map(|c| u8::from_str_radix(&format!("{c}{c}"), 16).ok())
            .collect()
    };
    match raw.len() {
        3 => {
            let v = expand(raw)?;
            Some((v[0], v[1], v[2], 1.0))
        }
        4 => {
            let v = expand(raw)?;
            Some((v[0], v[1], v[2], v[3] as f32 / 255.0))
        }
        6 => Some((
            u8::from_str_radix(&raw[0..2], 16).ok()?,
            u8::from_str_radix(&raw[2..4], 16).ok()?,
            u8::from_str_radix(&raw[4..6], 16).ok()?,
            1.0,
        )),
        8 => Some((
            u8::from_str_radix(&raw[0..2], 16).ok()?,
            u8::from_str_radix(&raw[2..4], 16).ok()?,
            u8::from_str_radix(&raw[4..6], 16).ok()?,
            u8::from_str_radix(&raw[6..8], 16).ok()? as f32 / 255.0,
        )),
        _ => None,
    }
}

fn split_function(text: &str) -> Option<(String, Vec<String>, Option<String>)> {
    let open = text.find('(')?;
    if !text.ends_with(')') {
        return None;
    }
    let name = text[..open].trim().to_ascii_lowercase();
    let inner = &text[open + 1..text.len() - 1];
    let mut tokens: Vec<String> = Vec::new();
    let mut alpha: Option<String> = None;
    for tok in inner.replace(',', " ").split_whitespace() {
        // 支持斜杠两侧有无空格的各种写法：`30 / 50%`、`30/50%`、`/ 50%`
        let mut parts = tok.split('/');
        if let Some(first) = parts.next() {
            if !first.is_empty() {
                tokens.push(first.to_string());
            }
        }
        for part in parts {
            if alpha.is_none() && !part.is_empty() {
                alpha = Some(part.to_string());
            }
        }
    }
    Some((name, tokens, alpha))
}

fn parse_percent_or_unit(tok: &str) -> Option<f64> {
    let t = tok.trim();
    if let Some(p) = t.strip_suffix('%') {
        return p.trim().parse::<f64>().ok().map(|v| v / 100.0);
    }
    t.parse::<f64>().ok()
}

fn parse_alpha(tok: &str) -> Option<f32> {
    let v = if let Some(p) = tok.trim().strip_suffix('%') {
        p.trim().parse::<f64>().ok()? / 100.0
    } else {
        tok.trim().parse::<f64>().ok()?
    };
    Some(v.clamp(0.0, 1.0) as f32)
}

fn parse_hue(tok: &str) -> Option<f64> {
    let t = tok.trim().to_ascii_lowercase();
    let (num, factor) = if let Some(v) = t.strip_suffix("deg") {
        (v, 1.0)
    } else if let Some(v) = t.strip_suffix("grad") {
        (v, 0.9)
    } else if let Some(v) = t.strip_suffix("rad") {
        (v, 180.0 / std::f64::consts::PI)
    } else if let Some(v) = t.strip_suffix("turn") {
        (v, 360.0)
    } else {
        (t.as_str(), 1.0)
    };
    let h = num.trim().parse::<f64>().ok()? * factor;
    Some(h.rem_euclid(360.0))
}

fn parse_functional(text: &str) -> Option<(u8, u8, u8, f32)> {
    let (name, mut tokens, mut alpha_tok) = split_function(text)?;
    // 兼容 rgba()/hsla() 的最后一个参数写法（逗号分隔已被转成空格）
    let expects_alpha_separately = matches!(name.as_str(), "rgb" | "rgba" | "hsl" | "hsla" | "hsv" | "hsb" | "hsva" | "hsba" | "hwb");
    if alpha_tok.is_none() && expects_alpha_separately && tokens.len() == 4 {
        alpha_tok = tokens.pop();
    }
    let alpha = match alpha_tok.as_deref() {
        Some(tok) => parse_alpha(tok)?,
        None => 1.0,
    };
    match name.as_str() {
        "rgb" | "rgba" => {
            if tokens.len() != 3 {
                return None;
            }
            let comp = |tok: &str| -> Option<u8> {
                let t = tok.trim();
                let v = if let Some(p) = t.strip_suffix('%') {
                    p.trim().parse::<f64>().ok()? / 100.0 * 255.0
                } else {
                    t.parse::<f64>().ok()?
                };
                Some(v.clamp(0.0, 255.0).round() as u8)
            };
            Some((comp(&tokens[0])?, comp(&tokens[1])?, comp(&tokens[2])?, alpha))
        }
        "hsl" | "hsla" => {
            if tokens.len() != 3 {
                return None;
            }
            let h = parse_hue(&tokens[0])?;
            let s = parse_percent_or_unit(&tokens[1])?;
            let l = parse_percent_or_unit(&tokens[2])?;
            if !(0.0..=1.0).contains(&s) || !(0.0..=1.0).contains(&l) {
                return None;
            }
            let (r, g, b) = hsl_to_rgb(h, s, l);
            Some((r, g, b, alpha))
        }
        "hsv" | "hsb" | "hsva" | "hsba" => {
            if tokens.len() != 3 {
                return None;
            }
            let h = parse_hue(&tokens[0])?;
            let s = parse_percent_or_unit(&tokens[1])?;
            let v = parse_percent_or_unit(&tokens[2])?;
            if !(0.0..=1.0).contains(&s) || !(0.0..=1.0).contains(&v) {
                return None;
            }
            let (r, g, b) = hsv_to_rgb(h, s, v);
            Some((r, g, b, alpha))
        }
        "hwb" | "hwba" => {
            if tokens.len() != 3 {
                return None;
            }
            let h = parse_hue(&tokens[0])?;
            let w = parse_percent_or_unit(&tokens[1])?;
            let bl = parse_percent_or_unit(&tokens[2])?;
            if w < 0.0 || bl < 0.0 {
                return None;
            }
            let (r, g, b) = hwb_to_rgb(h, w, bl);
            Some((r, g, b, alpha))
        }
        "cmyk" => {
            if tokens.len() != 4 {
                return None;
            }
            let has_pct = tokens.iter().any(|t| t.trim().ends_with('%'));
            let mut vals = [0.0f64; 4];
            for (i, tok) in tokens.iter().enumerate() {
                let v = parse_percent_or_unit(tok)?;
                vals[i] = if has_pct || v > 1.0 { v } else { v };
                if !(0.0..=1.0).contains(&vals[i]) {
                    return None;
                }
            }
            let (c, m, y, k) = (vals[0], vals[1], vals[2], vals[3]);
            let to_u8 = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            Some((
                to_u8((1.0 - c) * (1.0 - k)),
                to_u8((1.0 - m) * (1.0 - k)),
                to_u8((1.0 - y) * (1.0 - k)),
                alpha,
            ))
        }
        _ => None,
    }
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to_u8 = |v: f64| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    (to_u8(r1), to_u8(g1), to_u8(b1))
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (u8, u8, u8) {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to_u8 = |v: f64| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    (to_u8(r1), to_u8(g1), to_u8(b1))
}

fn hwb_to_rgb(h: f64, mut w: f64, mut b: f64) -> (u8, u8, u8) {
    if w + b >= 1.0 {
        let gray = w / (w + b);
        let g = (gray.clamp(0.0, 1.0) * 255.0).round() as u8;
        return (g, g, g);
    }
    w = w.clamp(0.0, 1.0);
    b = b.clamp(0.0, 1.0);
    let (r, g, bl) = hsv_to_rgb(h, 1.0, 1.0);
    let conv = |v: u8| -> u8 {
        let f = v as f64 / 255.0 * (1.0 - w - b) + w;
        (f.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    (conv(r), conv(g), conv(bl))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(text: &str) -> (u8, u8, u8) {
        let (c, _) = parse_color_value(text).unwrap_or_else(|| panic!("parse failed: {text}"));
        let [r, g, b, _] = c.to_srgba_unmultiplied();
        (r, g, b)
    }

    #[test]
    fn parses_hex_variants() {
        assert_eq!(rgb("#ff3b52"), (255, 59, 82));
        assert_eq!(rgb("#f35"), (255, 51, 85));
        assert_eq!(rgb("FF3B52"), (255, 59, 82));
        assert_eq!(rgb("0xff3b52"), (255, 59, 82));
        let (c, hex) = parse_color_value("#ff3b5280").unwrap();
        assert_eq!(hex, "#FF3B5280");
        assert!(c.a() > 0 && c.a() < 255);
    }

    #[test]
    fn parses_rgb_rgba_forms() {
        assert_eq!(rgb("rgb(255, 59, 82)"), (255, 59, 82));
        assert_eq!(rgb("rgb(255 59 82)"), (255, 59, 82));
        assert_eq!(rgb("rgb(100%, 0%, 50%)"), (255, 0, 128));
        assert_eq!(rgb("rgba(10, 20, 30, 0.5)"), (10, 20, 30));
        assert_eq!(rgb("rgb(10 20 30 / 50%)"), (10, 20, 30));
        assert_eq!(rgb("rgb(10 20 30/50%)"), (10, 20, 30));
        assert_eq!(rgb("RGB(255, 0, 0)"), (255, 0, 0));
        let (c, hex) = parse_color_value("rgba(10, 20, 30, 0.5)").unwrap();
        assert_eq!(hex, "#0A141E80");
        assert!(c.a() > 100 && c.a() < 200);
    }

    #[test]
    fn parses_hsl_hsv_hwb_cmyk() {
        assert_eq!(rgb("hsl(0, 100%, 50%)"), (255, 0, 0));
        assert_eq!(rgb("hsl(120 100% 50%)"), (0, 255, 0));
        assert_eq!(rgb("hsla(240, 100%, 50%, 0.5)"), (0, 0, 255));
        assert_eq!(rgb("hsv(0, 100%, 100%)"), (255, 0, 0));
        assert_eq!(rgb("hsb(120, 100%, 100%)"), (0, 255, 0));
        assert_eq!(rgb("hwb(0 0% 0%)"), (255, 0, 0));
        assert_eq!(rgb("hwb(0 50% 50%)"), (128, 128, 128));
        assert_eq!(rgb("cmyk(0%, 100%, 100%, 0%)"), (255, 0, 0));
        assert_eq!(rgb("cmyk(0, 1, 0, 0)"), (255, 0, 255));
    }

    #[test]
    fn rejects_plain_text() {
        assert!(parse_color_value("普通文本").is_none());
        assert!(parse_color_value("rgb(1,2)").is_none());
        assert!(parse_color_value("#12").is_none());
        assert!(parse_color_value("https://example.com").is_none());
    }
}
