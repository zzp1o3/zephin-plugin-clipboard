//! Zephin 剪贴板插件：JSON-RPC over stdio 与宿主通信；
//! 后台 Worker 监听剪贴板与维护历史库；呼出面板 / 贴图以独立子进程运行（不创建托盘图标）。

mod clip;
mod history;
mod ipc;
mod monitor;
mod models;
mod ocr;
mod panel;
mod panel_fan;
mod paste;
mod paste_sound;
mod session;
mod sound;
mod store;

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::models::Settings;
use crate::session::{WorkerCmd, start_worker};

const PLUGIN_ID: &str = "com.zephin.clipboard";

/// 由插件数据目录推导默认共享目录：`<data_dir>/../shared`（旧宿主兼容）。
fn default_shared_dir(data_dir: &std::path::Path) -> PathBuf {
    match data_dir.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("shared"),
        _ => PathBuf::from("shared"),
    }
}

/// 插件日志是否已在本次进程内清理过旧文件（best-effort，一次即可）。
static LOG_PRUNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

/// 插件日志落盘：`<data_dir>/logs/clipboard-YYYYMMDD.log`，按天分文件、保留 7 天。
/// 2026-12-22 之前日志只进宿主内存环形缓冲，进程退出即丢——坏库问题四天无据可查的根因之一。
fn append_log_file(data_dir: &std::path::Path, lines: &[String]) {
    use std::fs::OpenOptions;
    let log_dir = data_dir.join("logs");
    if std::fs::create_dir_all(&log_dir).is_err() {
        return;
    }
    if LOG_PRUNED.get().is_none() {
        prune_old_logs(&log_dir);
        let _ = LOG_PRUNED.set(());
    }
    let (y, m, d) = local_today();
    let path = log_dir.join(format!("clipboard-{y:04}{m:02}{d:02}.log"));
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|v| v.as_secs())
            .unwrap_or(0);
        for line in lines {
            let _ = writeln!(file, "[{secs}] {line}");
        }
    }
}

/// 清理 7 天前的旧日志（按文件修改时间判断，best-effort）。
fn prune_old_logs(log_dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(log_dir) else {
        return;
    };
    let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 86_400);
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                if let Ok(modified) = meta.modified() {
                    if modified < cutoff {
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
            }
        }
    }
}

/// 本地日期（年, 月, 日），取自 Win32 GetLocalTime。
fn local_today() -> (u16, u16, u16) {
    // SAFETY: 系统调用，无副作用
    let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (st.wYear, st.wMonth, st.wDay)
}

struct Runner {
    settings_value: Value,
    data_dir: PathBuf,
    /// 宿主共享资源目录（OCR 模型）；默认由 data_dir 推导，可由 initialize 的 shared_dir 覆盖
    shared_dir: PathBuf,
    shared_dir_explicit: bool,
    settings: Arc<Mutex<Settings>>,
    worker: Option<session::WorkerHandle>,
    ipc: Option<ipc::IpcHandle>,
    ipc_port: Option<u16>,
    panel_child: Option<Child>,
    history_child: Option<Child>,
    pin_child: Option<Child>,
    paste_sound_started: bool,
}

impl Runner {
    fn new() -> Self {
        Self {
            settings_value: Value::Null,
            data_dir: PathBuf::from("."),
            shared_dir: PathBuf::from("shared"),
            shared_dir_explicit: false,
            settings: Arc::new(Mutex::new(Settings::default())),
            worker: None,
            ipc: None,
            ipc_port: None,
            panel_child: None,
            history_child: None,
            pin_child: None,
            paste_sound_started: false,
        }
    }

    /// 启动全局粘贴音效监听（原生 Raw Input：Ctrl+V / Shift+Insert）。
    fn ensure_paste_sound_listener(&mut self) {
        if self.paste_sound_started {
            return;
        }
        self.paste_sound_started = true;
        // 音效兜底目录与 Store 的 data_dir 口径一致：<host data_dir>/clipboard
        crate::paste_sound::start(
            self.settings.clone(),
            self.data_dir.join("clipboard"),
        );
    }

    fn apply_settings(&mut self, params: &Value) {
        if let Some(dir) = params.get("data_dir").and_then(Value::as_str) {
            if !dir.trim().is_empty() {
                self.data_dir = PathBuf::from(dir);
                if !self.shared_dir_explicit {
                    self.shared_dir = default_shared_dir(&self.data_dir);
                }
            }
        }
        if let Some(dir) = params.get("shared_dir").and_then(Value::as_str) {
            if !dir.trim().is_empty() {
                self.shared_dir = PathBuf::from(dir);
                self.shared_dir_explicit = true;
            }
        }
        if let Some(settings) = params.get("settings") {
            self.settings_value = settings.clone();
            let parsed = Settings::from_value(settings);
            if let Ok(mut guard) = self.settings.lock() {
                *guard = parsed;
            }
        }
        // 设置变化实时同步到监听总闸
        let enabled = Settings::from_value(&self.settings_value).monitor_enabled;
        monitor::MONITOR_ENABLED.store(enabled, std::sync::atomic::Ordering::SeqCst);
    }

    fn ensure_worker(&mut self) -> Result<(), String> {
        if self.worker.is_some() {
            return Ok(());
        }
        let parsed = Settings::from_value(&self.settings_value);
        if let Ok(mut guard) = self.settings.lock() {
            *guard = parsed;
        }
        let handle = start_worker(
            self.settings.clone(),
            self.data_dir.clone(),
            self.shared_dir.clone(),
        )?;
        let ipc_handle = match ipc::start_server(handle.cmd_tx.clone()) {
            Ok(h) => h,
            Err(err) => {
                // IPC 起不来时回收已启动的 Worker/监听线程，避免泄漏
                let mut handle = handle;
                handle.stop();
                return Err(err);
            }
        };
        self.ipc_port = Some(ipc_handle.port());
        self.ipc = Some(ipc_handle);
        self.worker = Some(handle);
        Ok(())
    }

    fn poll_host_logs(&mut self) {
        let mut lines = Vec::new();
        if let Some(worker) = self.worker.as_ref() {
            while let Ok(line) = worker.log_rx.try_recv() {
                lines.push(line);
            }
        }
        if lines.is_empty() {
            return;
        }
        append_log_file(&self.data_dir, &lines);
        for line in lines {
            let msg = json!({
                "jsonrpc": "2.0",
                "method": "host.log",
                "params": { "message": line }
            });
            println!("{msg}");
            let _ = std::io::stdout().flush();
        }
    }

    fn poll_children(&mut self) {
        if let Some(child) = self.panel_child.as_mut() {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => self.panel_child = None,
                Ok(None) => {}
            }
        }
        if let Some(child) = self.history_child.as_mut() {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => self.history_child = None,
                Ok(None) => {}
            }
        }
        if let Some(child) = self.pin_child.as_mut() {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => self.pin_child = None,
                Ok(None) => {}
            }
        }
    }

    fn spawn_detached(&mut self, args: &[String]) -> Result<(), String> {
        self.poll_children();
        let exe = std::env::current_exe().map_err(|e| format!("获取插件路径失败: {e}"))?;
        let mut cmd = Command::new(&exe);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let child = cmd.spawn().map_err(|e| format!("启动子进程失败: {e}"))?;
        match args.first().map(|s| s.as_str()) {
            Some("--panel") => self.panel_child = Some(child),
            Some("--history") => self.history_child = Some(child),
            _ => self.pin_child = Some(child),
        }
        Ok(())
    }

    fn worker_request(&mut self, method: &str, params: Value) -> Value {
        if let Err(err) = self.ensure_worker() {
            return json!({ "ok": false, "message": err });
        }
        let worker = self.worker.as_ref().expect("worker");
        let (tx, rx) = std::sync::mpsc::channel();
        if worker
            .cmd_tx
            .send(WorkerCmd::Request {
                method: method.to_string(),
                params,
                resp: tx,
            })
            .is_err()
        {
            return json!({ "ok": false, "message": "后台已退出" });
        }
        // OCR 可能先自动下载模型（约 31 MB），等待上限放宽到 300 秒
        rx.recv_timeout(if method == "ocr" {
            std::time::Duration::from_secs(300)
        } else {
            std::time::Duration::from_secs(10)
        })
        .unwrap_or_else(|_| {
            if method == "ocr" {
                json!({ "ok": false, "message": "OCR 处理超时（模型下载或识别耗时过长）" })
            } else {
                json!({ "ok": false, "message": "后台响应超时" })
            }
        })
    }

    fn invoke(&mut self, command: &str, args: Value) -> Value {
        match command {
            "open_panel" => {
                if let Err(err) = self.ensure_worker() {
                    return json!({ "ok": false, "message": err });
                }
                // 再次呼出等同关闭（与设计稿 togglePanel 一致），避免叠开多个全屏面板
                self.poll_children();
                if let Some(child) = self.panel_child.as_mut() {
                    let _ = child.kill();
                    let _ = child.wait();
                    self.panel_child = None;
                    return json!({ "ok": true, "message": "面板已关闭" });
                }
                let port = self.ipc_port.unwrap_or(0);
                // 面板音效兜底目录与 Store 的 data_dir 口径一致
                let data_dir = self.data_dir.join("clipboard").to_string_lossy().to_string();
                let sound_enabled = self
                    .settings
                    .lock()
                    .map(|s| s.sound_enabled)
                    .unwrap_or(true);
                match self.spawn_detached(&[
                    "--panel".into(),
                    "--port".into(),
                    port.to_string(),
                    "--data-dir".into(),
                    data_dir,
                    "--sound-enabled".into(),
                    if sound_enabled { "1".into() } else { "0".into() },
                ]) {
                    Ok(()) => json!({ "ok": true, "message": "面板已呼出" }),
                    Err(err) => json!({ "ok": false, "message": err }),
                }
            }
            "open_history" => {
                if let Err(err) = self.ensure_worker() {
                    return json!({ "ok": false, "message": err });
                }
                self.poll_children();
                // 已有历史窗口时再次点击视为关闭，避免叠开多个窗口
                if let Some(child) = self.history_child.as_mut() {
                    let _ = child.kill();
                    let _ = child.wait();
                    self.history_child = None;
                    return json!({ "ok": true, "message": "历史窗口已关闭" });
                }
                let port = self.ipc_port.unwrap_or(0);
                if port == 0 {
                    return json!({ "ok": false, "message": "后台 IPC 未启动" });
                }
                let data_dir = self.data_dir.join("clipboard").to_string_lossy().to_string();
                let shared_dir = self.shared_dir.to_string_lossy().to_string();
                match self.spawn_detached(&[
                    "--history".into(),
                    "--port".into(),
                    port.to_string(),
                    "--data-dir".into(),
                    data_dir,
                    "--shared-dir".into(),
                    shared_dir,
                ]) {
                    Ok(()) => json!({ "ok": true, "message": "历史窗口已打开" }),
                    Err(err) => json!({ "ok": false, "message": err }),
                }
            }
            "pin" => {
                // args: { id } —— 导出图片到临时文件后拉起贴图窗口
                let reply = self.worker_request("detail", args.clone());
                let Some(path) = reply
                    .get("item")
                    .and_then(|item| item.get("image_path"))
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                else {
                    return json!({ "ok": false, "message": "该条目没有可贴图的图片" });
                };
                let save_dir = self.data_dir.join("clipboard").to_string_lossy().to_string();
                let port = self.ipc_port.unwrap_or(0);
                match self.spawn_detached(&[
                    "--pin".into(),
                    path.to_string_lossy().to_string(),
                    save_dir,
                    "--port".into(),
                    port.to_string(),
                ]) {
                    Ok(()) => json!({ "ok": true, "message": "已贴图" }),
                    Err(err) => json!({ "ok": false, "message": err }),
                }
            }
            "toggle_monitor" => self.worker_request("monitor", args),
            "paste_plain_text" => self.worker_request("paste_plain_text", args),
            // 宿主内嵌历史页直连后台 Worker 的通用查询/操作通道
            "clip" => {
                let method = args.get("method").and_then(Value::as_str).unwrap_or("");
                let params = args.get("params").cloned().unwrap_or(Value::Null);
                self.worker_request(method, params)
            }
            "refresh" => json!({ "ok": true, "message": "已刷新" }),
            _ => json!({ "ok": false, "message": format!("未知命令 {command}") }),
        }
    }

    fn stop_worker(&mut self) {
        // 先结束面板/贴图子进程，避免它们持有 IPC 连接拖住收尾
        if let Some(child) = self.panel_child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(child) = self.history_child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(child) = self.pin_child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.panel_child = None;
        self.history_child = None;
        self.pin_child = None;
        // 关闭 IPC 监听（释放端口，带超时 join）
        if let Some(mut ipc) = self.ipc.take() {
            ipc.stop();
        }
        self.ipc_port = None;
        // 停止 Worker 与剪贴板监听窗口/线程（带超时 join，避免宿主退出被无限阻塞）
        if let Some(mut worker) = self.worker.take() {
            worker.stop();
        }
    }
}

fn selftest(runner: &mut Runner) -> Value {
    let worker_ok = runner.ensure_worker().is_ok();
    let store_exists = runner.data_dir.join("clipboard").exists();
    json!({
        "plugin": PLUGIN_ID,
        "worker": worker_ok,
        "store_ready": store_exists,
        "data_dir": runner.data_dir.display().to_string(),
        "shared_dir": runner.shared_dir.display().to_string(),
    })
}

fn main() {
    // 常驻低延迟提示音播放器预热：提前打开音频流，避免首次/空闲后播放短音被设备唤醒延迟吞掉。
    zephin_core::audio::warmup();
    // 面板/贴图窗口与热键都按物理像素对齐，必须在建窗/取坐标前声明 Per-Monitor V2
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("--panel") => {
            let code = clipboard_panel::run_panel(&args);
            std::process::exit(code);
        }
        Some("--pin") => {
            let code = clipboard_panel::run_pin(&args);
            std::process::exit(code);
        }
        Some("--history") => {
            let code = history::run_history(&args);
            std::process::exit(code);
        }
        Some("--selftest") => {
            let mut runner = Runner::new();
            if let Some(dir) = args.iter().position(|a| a == "--data-dir").and_then(|i| args.get(i + 1)) {
                runner.data_dir = PathBuf::from(dir);
            }
            if let Some(dir) = args.iter().position(|a| a == "--shared-dir").and_then(|i| args.get(i + 1)) {
                runner.shared_dir = PathBuf::from(dir);
                runner.shared_dir_explicit = true;
            } else {
                runner.shared_dir = default_shared_dir(&runner.data_dir);
            }
            let v = selftest(&mut runner);
            println!("{v}");
            let _ = std::io::stdout().flush();
            std::process::exit(0);
        }
        _ => {}
    }
    run_server();
}

fn run_server() {
    let mut runner = Runner::new();
    let mut initialized = false;
    // stdin 读线程 + 200ms 超时轮询：空闲时也能排空 Worker 日志（此前 read_line 阻塞，
    // 日志要等下一条请求才被 poll——落盘与 host.log 都会无限滞后）
    let (req_tx, req_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut line = String::new();
        loop {
            line.clear();
            match stdin.lock().read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if req_tx.send(line.clone()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    loop {
        let line = match req_rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(line) => line,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                runner.poll_host_logs();
                runner.poll_children();
                continue;
            }
            // stdin 关闭（宿主退出）：排空剩余日志再走
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                runner.poll_host_logs();
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(line.trim()) {
            Ok(v) => v,
            Err(err) => {
                eprintln!("无效 JSON: {err}");
                continue;
            }
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let mut should_exit = false;
        let reply = match method {
            "initialize" => {
                runner.apply_settings(&req.clone().get("params").cloned().unwrap_or(Value::Null));
                runner.ensure_paste_sound_listener();
                json!({ "jsonrpc": "2.0", "id": id, "result": { "name": "剪贴板", "version": env!("CARGO_PKG_VERSION") } })
            }
            "activate" => {
                // 剪贴板监听需要常驻：激活即启动 Worker（不像按需型插件那样等首次调用）
                if let Err(err) = runner.ensure_worker() {
                    eprintln!("剪贴板 Worker 启动失败: {err}");
                }
                runner.ensure_paste_sound_listener();
                initialized = true;
                json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } })
            }
            "deactivate" => {
                runner.stop_worker();
                json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } })
            }
            "shutdown" => {
                runner.stop_worker();
                should_exit = true;
                json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } })
            }
            "settings_changed" => {
                runner.apply_settings(&req.clone().get("params").cloned().unwrap_or(Value::Null));
                runner.ensure_paste_sound_listener();
                json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } })
            }
            "invoke" => {
                if !initialized {
                    runner.apply_settings(&Value::Null);
                    initialized = true;
                }
                let params = req.get("params").cloned().unwrap_or(Value::Null);
                let command = params
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let args = params.get("args").cloned().unwrap_or(Value::Null);
                let result = runner.invoke(&command, args);
                json!({ "jsonrpc": "2.0", "id": id, "result": result })
            }
            _ => {
                json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32601, "message": "Method not found" }
                })
            }
        };
        println!("{reply}");
        let _ = std::io::stdout().flush();
        runner.poll_host_logs();
        runner.poll_children();
        if should_exit {
            break;
        }
    }
    runner.stop_worker();
}

// 呼出面板与贴图窗口（M1 实现，独立模块二进制内联）
mod clipboard_panel {
    pub fn run_panel(args: &[String]) -> i32 {
        crate::panel_fan::run_panel(args)
    }
    pub fn run_pin(args: &[String]) -> i32 {
        crate::panel::run_pin(args)
    }
}
