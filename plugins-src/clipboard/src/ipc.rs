//! 本地 IPC：呼出面板 / 贴图子进程通过 TCP 与插件主进程通信（转发到后台 Worker）。

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use serde_json::{Value, json};

/// 可停止的 IPC 监听句柄：停止标志 + join（带超时），端口随 listener 析构关闭。
pub struct IpcHandle {
    port: u16,
    stop: Arc<AtomicBool>,
    done: Receiver<()>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl IpcHandle {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            if self.done.recv_timeout(Duration::from_secs(2)).is_ok() {
                let _ = join.join();
            }
            // 超时则 detach，避免宿主退出被无限阻塞
        }
    }
}

impl Drop for IpcHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 启动 IPC 服务器（127.0.0.1 随机端口，逐行 JSON 请求/响应）。
pub fn start_server(cmd_tx: Sender<crate::session::WorkerCmd>) -> Result<IpcHandle, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("IPC 绑定失败: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("IPC 地址失败: {e}"))?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("设置 IPC 非阻塞失败: {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let join = std::thread::Builder::new()
        .name("clipboard-ipc".into())
        .spawn(move || {
            loop {
                if thread_stop.load(Ordering::SeqCst) {
                    break;
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let tx = cmd_tx.clone();
                        let conn_stop = thread_stop.clone();
                        std::thread::Builder::new()
                            .name("clipboard-ipc-conn".into())
                            .spawn(move || serve_conn(stream, tx, conn_stop))
                            .ok();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    Err(_) => break,
                }
            }
            // listener 在此析构，端口随之释放
            let _ = done_tx.send(());
        })
        .map_err(|e| format!("启动 IPC 线程失败: {e}"))?;
    Ok(IpcHandle {
        port,
        stop,
        done: done_rx,
        join: Some(join),
    })
}

fn serve_conn(
    stream: TcpStream,
    cmd_tx: Sender<crate::session::WorkerCmd>,
    stop: Arc<AtomicBool>,
) {
    let writer = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    let mut writer = writer;
    let reader = BufReader::new(stream);
    for line in reader.lines().map_while(Result::ok) {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => {
                let _ = write_reply(&mut writer, &json!({ "ok": false, "message": "请求不是合法 JSON" }));
                continue;
            }
        };
        let method = req.get("method").and_then(Value::as_str).unwrap_or("").to_string();
        let params = req.get("params").cloned().unwrap_or(Value::Null);
        let is_ocr = method == "ocr";
        let (tx, rx) = std::sync::mpsc::channel();
        if cmd_tx
            .send(crate::session::WorkerCmd::Request { method, params, resp: tx })
            .is_err()
        {
            let _ = write_reply(&mut writer, &json!({ "ok": false, "message": "后台已退出" }));
            break;
        }
        // 面板操作（粘贴等）可能耗时几百毫秒；OCR 含自动下载模型可能较久，等待上限 300 秒
        let wait = if is_ocr {
            Duration::from_secs(300)
        } else {
            Duration::from_secs(5)
        };
        let reply = rx.recv_timeout(wait).unwrap_or_else(|_| {
            if is_ocr {
                json!({ "ok": false, "message": "OCR 处理超时（模型下载或识别耗时过长）" })
            } else {
                json!({ "ok": false, "message": "后台响应超时" })
            }
        });
        if write_reply(&mut writer, &reply).is_err() {
            break;
        }
    }
}

fn write_reply(writer: &mut dyn Write, reply: &Value) -> std::io::Result<()> {
    writeln!(writer, "{reply}")?;
    writer.flush()
}
