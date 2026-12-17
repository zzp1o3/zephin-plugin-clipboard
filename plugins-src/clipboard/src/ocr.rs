//! 本地 OCR（PaddleOCR PP-OCRv6）：复用 translate 插件体系的 ocr-worker 子进程与模型。
//!
//! worker 协议见 plugins-src/translate-ocr/src/main.rs：stdin 一行 JSON 请求，stdout 一行 JSON 结果；
//! 模型存放在宿主共享目录 `<shared_dir>/assets/ocr-models/<preset>`（与 translate 插件共用一份），
//! 并兼容读取旧路径 `<data_dir>/translate/models/<preset>`；缺失时在 OCR 线程内自动下载。

use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;
use zephin_core::ocr_assets::{
    ModelPaths, ensure_model, ensure_worker, find_ready, find_worker,
};

const PRESETS: &[&str] = &["small", "tiny"];
/// OCR 子进程总超时：模型加载 + 推理；超时强制 kill，避免挂起的引擎拖住调用方。
const OCR_TIMEOUT: Duration = Duration::from_secs(60);

/// 插件自身所在目录（旧版把 ocr-worker.exe 与 plugin.exe 放在一起，保留兼容）。
fn exe_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("获取插件路径失败：{e}"))?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "无法确定插件目录".to_string())
}

/// 定位 OCR worker：优先共享目录 `<shared_dir>/runtimes/ocr-worker/ocr-worker.exe`，
/// 回退环境变量与旧版插件目录；不触发下载。
fn locate_worker(shared_dir: &Path) -> Result<PathBuf, String> {
    let dir = exe_dir()?;
    find_worker(shared_dir, &[dir.as_path()]).ok_or_else(|| {
        format!(
            "缺少本地 OCR 引擎：共享目录 {} 与插件目录 {} 均未找到 ocr-worker.exe",
            zephin_core::ocr_assets::worker_dir(shared_dir).display(),
            dir.display()
        )
    })
}

/// 确保 OCR worker 可用：找不到时在后台 OCR 线程内自动下载共享 worker。
fn ensure_worker_path(shared_dir: &Path) -> Result<PathBuf, String> {
    let dir = exe_dir()?;
    ensure_worker(shared_dir, &[dir.as_path()], |_, _, _| {})
        .map_err(|e| format!("本地 OCR 引擎缺失，自动下载失败：{e}"))
}

/// 查找已就绪的模型：优先共享目录，回退旧 translate 模型目录；preset 顺序 small -> tiny。
fn locate_ready(shared_dir: &Path, data_dir: &Path) -> Option<ModelPaths> {
    PRESETS
        .iter()
        .find_map(|preset| find_ready(shared_dir, Some(data_dir), preset))
}

/// 确保模型可用：没有就自动下载（在调用方后台 OCR 线程里执行，不阻塞主线程）。
fn ensure_ready_model(shared_dir: &Path, data_dir: &Path) -> Result<ModelPaths, String> {
    if let Some(paths) = locate_ready(shared_dir, data_dir) {
        return Ok(paths);
    }
    let mut last_err = String::new();
    for preset in PRESETS {
        match ensure_model(shared_dir, Some(data_dir), preset, |_, _, _| {}) {
            Ok(paths) => return Ok(paths),
            Err(err) => last_err = format!("{preset}: {err}"),
        }
    }
    Err(format!("OCR 模型未就绪，自动下载失败：{last_err}"))
}

#[derive(Deserialize)]
struct OcrLine {
    text: String,
    #[serde(default)]
    #[allow(dead_code)]
    score: f32,
    /// 行框四个角点（左上/右上/右下/左下，取自 OCR worker 的 detection.points）
    #[serde(default)]
    points: Vec<[f32; 2]>,
}

#[derive(Deserialize)]
struct OcrReply {
    ok: bool,
    #[serde(default)]
    error: String,
    #[serde(default)]
    lines: Vec<OcrLine>,
}

/// 按行框坐标排序：同页从上到下、同一行内从左到右；缺失坐标的行保持原顺序追加在末尾。
fn sort_ocr_lines(lines: Vec<OcrLine>) -> Vec<String> {
    struct Positioned {
        text: String,
        top: f32,
        bottom: f32,
        left: f32,
        order: usize,
    }
    let mut positioned: Vec<Positioned> = lines
        .into_iter()
        .filter(|l| !l.text.trim().is_empty())
        .enumerate()
        .map(|(order, l)| {
            if let (Some(min_x), Some(min_y), Some(max_y)) = (
                l.points.iter().map(|p| p[0]).reduce(f32::min),
                l.points.iter().map(|p| p[1]).reduce(f32::min),
                l.points.iter().map(|p| p[1]).reduce(f32::max),
            ) {
                Positioned {
                    text: l.text,
                    top: min_y,
                    bottom: max_y.max(min_y),
                    left: min_x,
                    order,
                }
            } else {
                Positioned {
                    text: l.text,
                    top: f32::INFINITY,
                    bottom: f32::INFINITY,
                    left: order as f32,
                    order,
                }
            }
        })
        .collect();
    positioned.sort_by(|a, b| {
        a.top
            .total_cmp(&b.top)
            .then_with(|| a.order.cmp(&b.order))
    });
    let mut out = Vec::with_capacity(positioned.len());
    let mut i = 0;
    while i < positioned.len() {
        let mut j = i + 1;
        if positioned[i].top.is_finite() {
            let anchor_top = positioned[i].top;
            let anchor_bottom = positioned[i].bottom.max(anchor_top + 1.0);
            let tolerance = ((anchor_bottom - anchor_top) * 0.5).max(2.0);
            let anchor_center = (anchor_top + anchor_bottom) * 0.5;
            while j < positioned.len() && positioned[j].top.is_finite() {
                let l = &positioned[j];
                let center = (l.top + l.bottom) * 0.5;
                let overlap = l.top < anchor_bottom && l.bottom > anchor_top;
                if overlap || (center - anchor_center).abs() <= tolerance {
                    j += 1;
                } else {
                    break;
                }
            }
        }
        positioned[i..j].sort_by(|a, b| {
            a.left
                .total_cmp(&b.left)
                .then_with(|| a.top.total_cmp(&b.top))
                .then_with(|| a.order.cmp(&b.order))
        });
        out.extend(positioned[i..j].iter().map(|l| l.text.clone()));
        i = j;
    }
    out
}

/// 等待子进程结束，超时则强制 kill 并返回错误。
fn wait_for_child(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Result<std::process::ExitStatus, String> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("OCR 引擎超时（{} 秒）", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("等待 OCR 引擎失败：{err}"));
            }
        }
    }
}

/// 识别一张图片，返回按 y 排序拼接的文本。
pub fn recognize(shared_dir: &Path, data_dir: &Path, image_path: &Path) -> Result<String, String> {
    let paths = ensure_ready_model(shared_dir, data_dir)?;
    // 优先复用共享/旧版目录里已有的 worker；缺失时在后台 OCR 线程内自动下载共享 worker
    let worker = match locate_worker(shared_dir) {
        Ok(path) => path,
        Err(_) => ensure_worker_path(shared_dir)?,
    };
    let mut child = Command::new(&worker)
        .arg("--det")
        .arg(&paths.det)
        .arg("--rec")
        .arg(&paths.rec)
        .arg("--dict")
        .arg(&paths.dict)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动 OCR 引擎失败：{e}"))?;
    let request = json!({ "id": 1, "image_path": image_path.to_string_lossy() });
    if let Some(mut stdin) = child.stdin.take() {
        let line = serde_json::to_string(&request).map_err(|e| e.to_string())?;
        let _ = stdin.write_all(line.as_bytes());
        let _ = stdin.write_all(b"\n");
        let _ = stdin.flush();
    }
    let stdout = child.stdout.take();
    let out_text = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(stdout) = stdout {
            let _ = BufReader::new(stdout).read_to_string(&mut text);
        }
        text
    });
    let stderr = child.stderr.take();
    let err_text = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(stderr) = stderr {
            let _ = BufReader::new(stderr).read_to_string(&mut text);
        }
        text
    });
    let status = match wait_for_child(&mut child, OCR_TIMEOUT) {
        Ok(status) => status,
        Err(err) => return Err(err),
    };
    let out = out_text
        .join()
        .map_err(|_| "OCR 输出读取失败".to_string())?;
    let err_out = err_text.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("OCR 引擎退出异常（{}）：{}", status, err_out.trim()));
    }
    let reply: OcrReply = serde_json::from_str(out.trim())
        .map_err(|e| format!("解析 OCR 结果失败：{e}"))?;
    if !reply.ok {
        return Err(format!("OCR 识别失败：{}", reply.error));
    }
    Ok(sort_ocr_lines(reply.lines).join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, x0: f32, y0: f32, x1: f32, y1: f32) -> OcrLine {
        OcrLine {
            text: text.to_string(),
            score: 0.9,
            points: vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]],
        }
    }

    #[test]
    fn sorts_lines_top_to_bottom_and_left_to_right() {
        // 输入乱序：先下方行，再右侧、左侧、中间（同一行）
        let lines = vec![
            line("下", 10.0, 100.0, 90.0, 120.0),
            line("右上", 150.0, 10.0, 250.0, 28.0),
            line("左上", 10.0, 13.0, 100.0, 31.0),
            line("上中", 100.0, 11.0, 140.0, 29.0),
        ];
        let sorted = sort_ocr_lines(lines);
        assert_eq!(sorted, vec!["左上", "上中", "右上", "下"]);
    }

    #[test]
    fn lines_without_points_keep_original_order_at_end() {
        let lines = vec![
            OcrLine {
                text: "无框一".into(),
                score: 0.5,
                points: vec![],
            },
            line("有框", 0.0, 0.0, 10.0, 10.0),
            OcrLine {
                text: "无框二".into(),
                score: 0.5,
                points: vec![],
            },
        ];
        let sorted = sort_ocr_lines(lines);
        assert_eq!(sorted, vec!["有框", "无框一", "无框二"]);
    }

    #[test]
    fn locate_ready_falls_back_to_legacy_translate_models() {
        let root = std::env::temp_dir().join(format!(
            "zephin-clipboard-ocr-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let shared = root.join("shared");
        let data_dir = root.join("data");
        let legacy = data_dir.join("translate").join("models").join("small");
        std::fs::create_dir_all(&legacy).unwrap();
        for name in [
            "PP-OCRv6_det_small.onnx",
            "PP-OCRv6_rec_small.onnx",
            "ppocrv6_dict.txt",
        ] {
            std::fs::write(legacy.join(name), b"x").unwrap();
        }
        let found = locate_ready(&shared, &data_dir).expect("应回退旧目录");
        assert_eq!(found.dir, legacy);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(windows)]
    #[test]
    fn wait_for_child_kills_hung_process_on_timeout() {
        let mut child = Command::new("cmd")
            .args(["/C", "ping -n 20 127.0.0.1 > nul"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cmd");
        let started = Instant::now();
        let result = wait_for_child(&mut child, Duration::from_millis(200));
        assert!(result.is_err(), "超时应返回错误");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "超时后应迅速杀死子进程"
        );
    }
}
