//! 剪贴板历史独立窗口（`--history --port N --data-dir <dir> --shared-dir <dir>`）：
//! 普通窗口，内容复用库 crate 的 `zephin_clipboard_ui::panel_ui::draw_inline`，
//! 通过本地 IPC（与快捷面板同一套协议）向后台 Worker 拉取列表并回传操作。

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use eframe::egui;
use serde_json::{Value, json};
use zephin_clipboard_ui::panel_ui::{PanelUiState, draw_inline};
use zephin_ui::theme::{self, palette};

/// 本地 IPC 请求：与 panel.rs / panel_fan.rs 相同的逐行 JSON 协议。
/// OCR 可能耗时数秒（首次还需要下载模型/引擎），因此单独放宽读超时。
fn ipc_request(port: u16, method: &str, params: Value) -> Result<Value, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("连接后台失败: {e}"))?;
    let timeout = if method == "ocr" {
        Duration::from_secs(300)
    } else {
        Duration::from_secs(10)
    };
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| format!("设置超时失败: {e}"))?;
    let req = json!({ "method": method, "params": params });
    writeln!(stream, "{req}").map_err(|e| format!("发送请求失败: {e}"))?;
    stream.flush().map_err(|e| format!("发送请求失败: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("读取响应失败: {e}"))?;
    if line.trim().is_empty() {
        return Err("后台没有返回结果".into());
    }
    serde_json::from_str(line.trim()).map_err(|e| format!("解析响应失败: {e}"))
}

fn initial_state() -> Value {
    json!({ "items": [], "count": 0, "favorites": 0, "groups": [] })
}

struct HistoryApp {
    port: u16,
    ui_state: PanelUiState,
    state: Value,
    last_sig: String,
    last_refresh: Instant,
    /// 顶部提示（操作结果/失败），(文本, 是否错误, 产生时刻)
    feedback: Option<(String, bool, Instant)>,
    /// 后台连接错误（成功刷新后清空）
    conn_error: Option<String>,
}

impl HistoryApp {
    fn new(port: u16) -> Self {
        Self {
            port,
            ui_state: PanelUiState::default(),
            state: initial_state(),
            last_sig: String::new(),
            last_refresh: Instant::now() - Duration::from_secs(10),
            feedback: None,
            conn_error: None,
        }
    }

    fn set_feedback(&mut self, text: impl Into<String>, is_err: bool) {
        self.feedback = Some((text.into(), is_err, Instant::now()));
    }

    /// 拉取（或刷新）历史列表；返回本次是否成功。
    fn refresh_recent(&mut self, now: Instant) -> bool {
        let params = self.ui_state.request_params(1000);
        self.last_refresh = now;
        self.last_sig = self.ui_state.request_hash();
        match ipc_request(self.port, "recent", params) {
            Ok(reply) => {
                if reply.get("ok").and_then(Value::as_bool).unwrap_or(true) {
                    self.state = reply;
                    self.conn_error = None;
                    true
                } else {
                    let msg = reply
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("刷新历史失败")
                        .to_string();
                    self.set_feedback(msg, true);
                    false
                }
            }
            Err(err) => {
                self.conn_error = Some(err);
                false
            }
        }
    }
}

impl eframe::App for HistoryApp {
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        let c = visuals.panel_fill;
        [
            c.r() as f32 / 255.0,
            c.g() as f32 / 255.0,
            c.b() as f32 / 255.0,
            1.0,
        ]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        let dark = ui.visuals().dark_mode;
        let pal = palette(dark);

        // 定时刷新（350ms）或筛选条件变化时立即重新拉取
        let sig = self.ui_state.request_hash();
        let due = sig != self.last_sig
            || now.duration_since(self.last_refresh) >= Duration::from_millis(350);
        if due {
            self.refresh_recent(now);
        }

        // 过期提示清理
        if let Some((_, _, at)) = &self.feedback {
            if at.elapsed() >= Duration::from_secs(3) {
                self.feedback = None;
            }
        }

        let full = ui.max_rect();
        let mut root = ui.new_child(egui::UiBuilder::new().max_rect(full));
        egui::Frame::NONE
            .fill(pal.bg)
            .inner_margin(16)
            .show(&mut root, |ui| {
                if let Some(err) = &self.conn_error {
                    ui.label(
                        egui::RichText::new(format!("无法连接剪贴板后台：{err}"))
                            .color(pal.danger)
                            .size(12.5),
                    );
                    ui.add_space(4.0);
                }
                if let Some((text, is_err, _)) = &self.feedback {
                    ui.label(
                        egui::RichText::new(text.clone())
                            .color(if *is_err { pal.danger } else { pal.success })
                            .size(12.5),
                    );
                    ui.add_space(4.0);
                }
                let mut actions: Vec<(String, Value)> = Vec::new();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        draw_inline(ui, &self.state, &mut self.ui_state, &mut actions);
                    });

                // 处理 draw_inline 产生的动作：recent 只标记刷新，其余转发给后台 Worker
                let mut refreshed = false;
                for (method, params) in actions {
                    if method == "recent" {
                        refreshed = true;
                        continue;
                    }
                    match ipc_request(self.port, &method, params) {
                        Ok(reply) => {
                            let ok = reply.get("ok").and_then(Value::as_bool).unwrap_or(true);
                            if !ok {
                                let msg = reply
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("操作失败")
                                    .to_string();
                                self.set_feedback(msg, true);
                            } else if method == "clear" {
                                self.set_feedback("已清空历史", false);
                            } else if method == "copy" {
                                self.set_feedback("已复制到剪贴板", false);
                            } else if method == "merge_copy" {
                                self.set_feedback("已合并复制", false);
                            }
                        }
                        Err(err) => self.set_feedback(format!("操作失败：{err}"), true),
                    }
                    refreshed = true;
                }
                if refreshed {
                    // 操作/筛选变化后立即刷新列表
                    self.last_refresh = Instant::now();
                    let _ = self.refresh_recent(now);
                } else {
                    // 让定时刷新与提示过期能继续驱动重绘
                    ctx.request_repaint_after(Duration::from_millis(400));
                }
            });
    }
}

pub fn run_history(args: &[String]) -> i32 {
    let get = |flag: &str| -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let port: u16 = get("--port").and_then(|s| s.parse().ok()).unwrap_or(0);
    if port == 0 {
        eprintln!("Zephin 剪贴板: --history 缺少 --port");
        return 2;
    }
    // 兼容接口参数：窗口本身只经 IPC 访问后台，不直接读写数据目录
    let _data_dir = get("--data-dir").unwrap_or_default();
    let _shared_dir = get("--shared-dir").unwrap_or_default();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("剪贴板历史")
            .with_inner_size([760.0, 720.0])
            .with_min_inner_size([520.0, 420.0])
            .with_active(true),
        ..Default::default()
    };
    let dark = theme::system_prefers_dark();
    match eframe::run_native(
        "剪贴板历史",
        options,
        Box::new(move |cc| {
            theme::apply_theme(&cc.egui_ctx, dark);
            theme::install_fonts(&cc.egui_ctx);
            Ok(Box::new(HistoryApp::new(port)))
        }),
    ) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("Zephin 剪贴板: 历史窗口启动失败: {err}");
            1
        }
    }
}
