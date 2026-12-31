//! 后台 Worker：监听采集 → 去重入库 → 上限淘汰 → 音效；处理宿主/面板的查询与操作请求。

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::clip::{self, ReplayFormats};
use crate::models::{ContentKind, Settings, fnv1a, now_ms};
use crate::monitor::{MONITOR_ENABLED, MonitorHandle, PauseGate};
use crate::paste;
use crate::sound;
use crate::store::{Store, classify};

#[allow(dead_code)] // shared/gate 供宿主侧扩展使用
pub struct WorkerHandle {
    pub cmd_tx: Sender<WorkerCmd>,
    pub shared: Arc<Shared>,
    pub log_rx: Receiver<String>,
    done_rx: Receiver<()>,
    join: Option<std::thread::JoinHandle<()>>,
    monitor: Option<MonitorHandle>,
}

impl WorkerHandle {
    /// 停止 Worker（发送 Shutdown → 停止监听线程 → 带超时 join，避免宿主退出被无限阻塞）。
    pub fn stop(&mut self) {
        let _ = self.cmd_tx.send(WorkerCmd::Shutdown);
        if let Some(mut monitor) = self.monitor.take() {
            monitor.stop();
        }
        if let Some(join) = self.join.take() {
            if self.done_rx.recv_timeout(Duration::from_secs(3)).is_ok() {
                let _ = join.join();
            }
            // 超时则 detach，不让宿主退出被无限阻塞
        }
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(dead_code)]
pub struct Shared {
    /// 最近一次采集结果摘要（宿主设置页展示用）。
    pub last_capture: Mutex<Value>,
    /// 暂停总闸共享句柄（粘贴防自吸也用它）。
    pub gate: Arc<PauseGate>,
}

pub enum WorkerCmd {
    Shutdown,
    Request {
        method: String,
        params: Value,
        resp: Sender<Value>,
    },
}

pub fn start_worker(
    settings: Arc<Mutex<Settings>>,
    data_dir: PathBuf,
    shared_dir: PathBuf,
) -> Result<WorkerHandle, String> {
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    let (event_tx, event_rx) = std::sync::mpsc::channel::<()>();
    let (log_tx, log_rx) = std::sync::mpsc::channel();
    let gate = Arc::new(PauseGate::default());
    let shared = Arc::new(Shared {
        last_capture: Mutex::new(Value::Null),
        gate: gate.clone(),
    });
    let monitor = crate::monitor::start(event_tx, gate.clone())?;
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let worker_settings = settings.clone();
    let worker_shared = shared.clone();
    let join = std::thread::Builder::new()
        .name("clipboard-worker".into())
        .spawn(move || {
            run_loop(
                worker_settings,
                data_dir,
                shared_dir,
                cmd_rx,
                event_rx,
                log_tx,
                gate,
                worker_shared,
            );
            let _ = done_tx.send(());
        })
        .map_err(|e| format!("启动 Worker 失败: {e}"))?;
    Ok(WorkerHandle {
        cmd_tx,
        shared,
        log_rx,
        done_rx,
        join: Some(join),
        monitor: Some(monitor),
    })
}

fn run_loop(
    settings: Arc<Mutex<Settings>>,
    data_dir: PathBuf,
    shared_dir: PathBuf,
    cmd_rx: Receiver<WorkerCmd>,
    event_rx: Receiver<()>,
    log_tx: Sender<String>,
    gate: Arc<PauseGate>,
    shared: Arc<Shared>,
) {
    let store = match Store::open(&data_dir) {
        Ok(s) => Arc::new(s),
        Err(err) => {
            let _ = log_tx.send(format!("剪贴板存储初始化失败：{err}"));
            return;
        }
    };
    for note in &store.init_notes {
        let _ = log_tx.send(format!("剪贴板存储：{note}"));
    }
    let _ = log_tx.send("剪贴板监听已启动".into());
    // 启动时以当前剪贴板序列号为基线：启动前就躺在剪贴板里的内容不算一次新复制，
    // 不重复入库也不播放复制音效。
    let mut last_seq: u32 = crate::clip::sequence_number();
    loop {
        // 每轮先排空命令队列：事件风暴下宿主/面板的查询与粘贴命令不会被饿死
        loop {
            match cmd_rx.try_recv() {
                Ok(WorkerCmd::Shutdown) => return,
                Ok(WorkerCmd::Request { method, params, resp }) => {
                    if method == "ocr" {
                        // OCR 可能耗时数秒甚至子进程挂起，放到独立线程执行并回传结果
                        start_ocr_async(
                            &store,
                            &settings,
                            &data_dir,
                            &shared_dir,
                            &gate,
                            &log_tx,
                            &params,
                            resp,
                        );
                    } else {
                        let reply = handle_request(
                            &store, &settings, &data_dir, &gate, &mut last_seq, &log_tx,
                            &method, &params,
                        );
                        let _ = resp.send(reply);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        // 等待剪贴板事件；短超时保证及时回到命令轮询
        match event_rx.recv_timeout(Duration::from_millis(40)) {
            Ok(()) => {
                // 采集前防抖：让按需渲染的写者把持锁渲染做完（上游实测教训），
                // 同时把防抖期间堆积的重复事件合并掉
                std::thread::sleep(Duration::from_millis(60));
                while event_rx.try_recv().is_ok() {}
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                // 监听线程已退出：只等命令，避免空转占满 CPU
                std::thread::sleep(Duration::from_millis(60));
                continue;
            }
        }
        if gate.is_paused() || !MONITOR_ENABLED.load(std::sync::atomic::Ordering::SeqCst) {
            continue;
        }
        // 有新内容？seq 变了才采集
        if let Some((seq, cap)) = clip::capture() {
            if seq == last_seq {
                continue;
            }
            last_seq = seq;
            if gate.take_own_write(seq) {
                // 插件自己写回剪贴板（粘贴/仅复制/OCR 复制/贴图复制）产生的变更：
                // 只推进基线，不当成用户的新复制，不重复入库也不播复制音效。
                continue;
            }
            let settings_snapshot = settings.lock().ok().map(|g| g.clone()).unwrap_or_default();
            match ingest(&store, &settings_snapshot, cap) {
                Ok(summary) => {
                    if let Ok(mut guard) = shared.last_capture.lock() {
                        *guard = summary;
                    }
                }
                Err(err) => {
                    let _ = log_tx.send(format!("采集入库失败：{err}"));
                }
            }
        }
    }
}

/// 异步执行 OCR：取条目/图片路径后交给独立线程识别并回传结果，不阻塞主循环。
fn start_ocr_async(
    store: &Arc<Store>,
    settings: &Arc<Mutex<Settings>>,
    data_dir: &PathBuf,
    shared_dir: &PathBuf,
    gate: &Arc<PauseGate>,
    log_tx: &Sender<String>,
    params: &Value,
    resp: Sender<Value>,
) {
    let id = params.get("id").and_then(Value::as_i64).unwrap_or(0);
    let copy_result = params
        .get("copy_result")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let item = match store.get_item(id) {
        Ok(Some(item)) => item,
        Ok(None) => {
            let _ = resp.send(json!({ "ok": false, "message": "条目不存在" }));
            return;
        }
        Err(err) => {
            let _ = resp.send(json!({ "ok": false, "message": err }));
            return;
        }
    };
    if item.kind != ContentKind::Image {
        let _ = resp.send(json!({ "ok": false, "message": "只有图片条目可以 OCR" }));
        return;
    }
    let Some(path) = store.image_path(&item.image_id) else {
        let _ = resp.send(json!({ "ok": false, "message": "图片文件不存在" }));
        return;
    };
    let data_dir = data_dir.clone();
    let shared_dir = shared_dir.clone();
    let gate = gate.clone();
    let store_data_dir = store.data_dir.clone();
    let settings = settings.clone();
    let log_tx = log_tx.clone();
    let resp_thread = resp.clone();
    let spawn = std::thread::Builder::new()
        .name("clipboard-ocr".into())
        .spawn(move || {
            let reply = match crate::ocr::recognize(&shared_dir, &data_dir, &path) {
                Ok(text) if text.is_empty() => {
                    json!({ "ok": false, "message": "没有识别到文字" })
                }
                Ok(text) => {
                    if copy_result {
                        gate.pause_for(1500);
                        let replay = ReplayFormats {
                            unicode_text: Some(text.clone()),
                            ..Default::default()
                        };
                        match crate::clip::write_replay(&replay) {
                            Ok(()) => gate.mark_own_write(),
                            Err(err) => {
                                let _ = resp_thread.send(
                                    json!({ "ok": false, "message": err }),
                                );
                                return;
                            }
                        }
                    }
                    let (sound_on, copy_sound_path) = settings
                        .lock()
                        .map(|g| (g.sound_enabled, g.copy_sound_path.clone()))
                        .unwrap_or((false, String::new()));
                    if sound_on {
                        sound::play_copy(&store_data_dir, &copy_sound_path);
                    }
                    json!({ "ok": true, "text": text })
                }
                Err(err) => json!({ "ok": false, "message": err }),
            };
            let _ = resp_thread.send(reply);
        });
    if let Err(err) = spawn {
        let _ = log_tx.send(format!("启动 OCR 线程失败：{err}"));
        let _ = resp.send(json!({ "ok": false, "message": format!("启动 OCR 线程失败：{err}") }));
    }
}

/// 采集结果入库（含图片落盘、上限淘汰、音效），返回摘要供 shared 展示。
fn ingest(
    store: &Arc<Store>,
    settings: &Settings,
    cap: clip::CapturedFormats,
) -> Result<Value, String> {
    let Some((kind, text, hash)) = classify(&cap) else {
        return Ok(Value::Null);
    };
    let source = clip::source_process();
    if settings
        .excluded_apps
        .iter()
        .any(|x| source.to_lowercase().contains(x.as_str()))
    {
        return Ok(json!({ "skipped": true, "source": source }));
    }
    // 图片条目：PNG 优先，否则从 DIB 转 PNG 落盘
    let mut image_id = String::new();
    let mut image_w = 0i64;
    let mut image_h = 0i64;
    let mut saved_formats: Vec<(&str, Vec<u8>)> = Vec::new();
    if kind == ContentKind::Image {
        let png_bytes = match (&cap.png, &cap.dib) {
            (Some(png), _) => png.clone(),
            (None, Some(dib)) => {
                let Some(img) = clip::dib_to_rgba(dib) else {
                    return Ok(Value::Null);
                };
                clip::rgba_to_png(&img).ok_or_else(|| "PNG 编码失败".to_string())?
            }
            _ => return Ok(Value::Null),
        };
        if settings.save_images {
            let max_bytes = settings.image_max_size_mb * 1024 * 1024;
            if png_bytes.len() as i64 > max_bytes {
                return Ok(json!({
                    "skipped": true,
                    "reason": format!(
                        "图片 {} MB 超过上限 {} MB",
                        png_bytes.len() / 1024 / 1024,
                        settings.image_max_size_mb
                    ),
                }));
            }
            let (w, h) = clip::png_to_rgba(&png_bytes)
                .map(|img| {
                    let (w, h) = img.dimensions();
                    (w as i64, h as i64)
                })
                .unwrap_or((0, 0));
            image_w = w;
            image_h = h;
            image_id = format!("{}{:x}", fnv1a(&png_bytes), now_ms().max(0) as u64 & 0xFFFF);
            let path = store.image_dir.join(format!("{image_id}.png"));
            std::fs::write(&path, &png_bytes).map_err(|e| format!("图片落盘失败: {e}"))?;
        } else if let Some(img) = cap
            .png
            .as_ref()
            .and_then(|b| clip::png_to_rgba(b))
            .or_else(|| cap.dib.as_ref().and_then(|b| clip::dib_to_rgba(b)))
        {
            let (w, h) = img.dimensions();
            image_w = w as i64;
            image_h = h as i64;
        }
        if let Some(png) = &cap.png {
            saved_formats.push(("PNG", png.clone()));
        }
    }
    if let Some(t) = &cap.unicode_text {
        saved_formats.push(("CF_UNICODETEXT", utf16_for_store(t)));
    }
    if let Some(html) = &cap.html {
        saved_formats.push(("HTML Format", html.clone()));
    }
    if let Some(rtf) = &cap.rtf {
        saved_formats.push(("Rich Text Format", rtf.clone()));
    }
    if let Some(files) = &cap.files {
        saved_formats.push(("CF_HDROP", clip::build_hdrop(files)));
    }
    let id = store.insert(
        kind,
        &text,
        &hash,
        &image_id,
        image_w,
        image_h,
        &source,
        &saved_formats,
    )?;
    store.limit_history(settings.history_limit)?;
    if settings.sound_enabled {
        sound::play_copy(&store.data_dir, &settings.copy_sound_path);
    }
    Ok(json!({
        "last_id": id,
        "kind": kind.as_str(),
        "source": source,
        "image": !image_id.is_empty(),
    }))
}

/// 存储用 UTF-16LE 双零结尾字节。
fn utf16_for_store(text: &str) -> Vec<u8> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    wide.push(0);
    let mut out = Vec::with_capacity(wide.len() * 2);
    for w in wide {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

// ───────────────────────────── 请求处理

fn handle_request(
    store: &Arc<Store>,
    settings: &Arc<Mutex<Settings>>,
    data_dir: &PathBuf,
    gate: &Arc<PauseGate>,
    last_seq: &mut u32,
    log_tx: &Sender<String>,
    method: &str,
    params: &Value,
) -> Value {
    match method {
        "recent" => {
            let limit = params.get("limit").and_then(Value::as_i64).unwrap_or(50);
            let query = params
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let favorites = params
                .get("favorites")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let group_id = params.get("group_id").and_then(Value::as_i64);
            match store.recent(limit, &query, favorites, group_id) {
                Ok(items) => {
                    let groups = store
                        .list_groups()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(id, name, color)| json!({ "id": id, "name": name, "color": color }))
                        .collect::<Vec<_>>();
                    let rows = items
                        .iter()
                        .map(|i| {
                            let mut v = i.to_json();
                            if let Some(path) = store.image_path(&i.image_id) {
                                v["image_path"] = json!(path.display().to_string());
                            }
                            v
                        })
                        .collect::<Vec<_>>();
                    json!({
                        "ok": true,
                        "items": rows,
                        "count": store.count().unwrap_or(0),
                        "favorites": store.count_favorites().unwrap_or(0),
                        "groups": groups,
                    })
                }
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "detail" => {
            let id = params.get("id").and_then(Value::as_i64).unwrap_or(0);
            match store.get_item(id) {
                Ok(Some(item)) => {
                    let path = store.image_path(&item.image_id);
                    json!({
                        "ok": true,
                        "item": item.to_detail_json(path.as_ref().map(|p| p.display().to_string()).as_deref()),
                    })
                }
                Ok(None) => json!({ "ok": false, "message": "条目不存在" }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "paste" => {
            let id = params.get("id").and_then(Value::as_i64).unwrap_or(0);
            let plain = params.get("plain").and_then(Value::as_bool).unwrap_or(false);
            // 面板路径：呼出面板先关窗再执行，等窗口退出把前台还给目标程序
            let wait_before = params
                .get("wait_before_ms")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if wait_before > 0 {
                std::thread::sleep(Duration::from_millis(wait_before));
            }
            match do_paste(store, settings, data_dir, gate, id, plain, false) {
                Ok(()) => json!({ "ok": true, "message": "已粘贴" }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "merge_paste" => {
            let ids: Vec<i64> = params
                .get("ids")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default();
            match do_merge_paste(store, settings, data_dir, gate, &ids) {
                Ok(()) => json!({ "ok": true, "message": "已合并粘贴" }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "merge_copy" => {
            // 多条记录合并复制：只写回剪贴板不注入粘贴
            let ids: Vec<i64> = params
                .get("ids")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default();
            match do_merge_copy(store, settings, data_dir, gate, &ids) {
                Ok(()) => json!({ "ok": true, "message": "已合并复制" }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "reveal" => {
            // 打开文件所在文件夹并定位
            let id = params.get("id").and_then(Value::as_i64).unwrap_or(0);
            match do_reveal(store, id) {
                Ok(()) => json!({ "ok": true, "message": "已打开所在文件夹" }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "copy" => {
            // 只写回剪贴板不注入粘贴（右键菜单「复制」用）
            let id = params.get("id").and_then(Value::as_i64).unwrap_or(0);
            let plain = params.get("plain").and_then(Value::as_bool).unwrap_or(false);
            match do_copy_only(store, settings, data_dir, gate, id, plain) {
                Ok(()) => json!({ "ok": true, "message": "已复制" }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "copy_pin" => {
            // 贴图子进程的「复制」走这里：与 Worker 共用 PauseGate / own_seq，
            // 写回后不会被当成新的用户复制再次入库或播放音效。
            let png_path = params
                .get("png_path")
                .and_then(Value::as_str)
                .unwrap_or("");
            match std::fs::read(png_path) {
                Ok(bytes) => {
                    let replay = ReplayFormats {
                        png: Some(bytes),
                        unicode_text: Some(String::new()),
                        ..Default::default()
                    };
                    gate.pause_for(500);
                    match crate::clip::write_replay(&replay) {
                        Ok(()) => {
                            gate.mark_own_write();
                            json!({ "ok": true, "message": "已复制到剪贴板" })
                        }
                        Err(err) => json!({ "ok": false, "message": err }),
                    }
                }
                Err(err) => json!({ "ok": false, "message": format!("读取贴图失败：{err}") }),
            }
        }
        "favorite" => {
            let id = params.get("id").and_then(Value::as_i64).unwrap_or(0);
            match store.toggle_favorite(id) {
                Ok(now) => json!({ "ok": true, "favorite": now }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "delete" => {
            let id = params.get("id").and_then(Value::as_i64).unwrap_or(0);
            match store.delete(id) {
                Ok(()) => json!({ "ok": true }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "clear" => match store.clear() {
            Ok(n) => json!({ "ok": true, "removed": n }),
            Err(err) => json!({ "ok": false, "message": err }),
        },
        "groups" => match store.list_groups() {
            Ok(rows) => json!({
                "ok": true,
                "groups": rows
                    .into_iter()
                    .map(|(id, name, color)| json!({ "id": id, "name": name, "color": color }))
                    .collect::<Vec<_>>(),
            }),
            Err(err) => json!({ "ok": false, "message": err }),
        },
        "create_group" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("新分组")
                .trim()
                .to_string();
            if name.is_empty() {
                return json!({ "ok": false, "message": "分组名不能为空" });
            }
            match store.create_group(&name, params.get("color").and_then(Value::as_str).unwrap_or("")) {
                Ok(id) => json!({ "ok": true, "id": id }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "rename_group" => {
            let id = params.get("id").and_then(Value::as_i64).unwrap_or(0);
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            match store.rename_group(id, name.trim()) {
                Ok(()) => json!({ "ok": true }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "delete_group" => {
            let id = params.get("id").and_then(Value::as_i64).unwrap_or(0);
            match store.delete_group(id) {
                Ok(()) => json!({ "ok": true }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "set_group" => {
            let id = params.get("id").and_then(Value::as_i64).unwrap_or(0);
            let group_id = params.get("group_id").and_then(Value::as_i64);
            match store.set_group(id, group_id) {
                Ok(()) => json!({ "ok": true }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "monitor" => {
            // 暂停/恢复总闸（面板或热键用）
            let enable = params.get("enable").and_then(Value::as_bool);
            let state = match enable {
                Some(v) => {
                    MONITOR_ENABLED.store(v, std::sync::atomic::Ordering::SeqCst);
                    v
                }
                None => !MONITOR_ENABLED.load(std::sync::atomic::Ordering::SeqCst),
            };
            MONITOR_ENABLED.store(state, std::sync::atomic::Ordering::SeqCst);
            json!({ "ok": true, "enabled": state })
        }
        "monitor_state" => {
            json!({
                "ok": true,
                "enabled": MONITOR_ENABLED.load(std::sync::atomic::Ordering::SeqCst),
                "paused_by_paste": gate.is_paused(),
            })
        }
        "paste_plain_text" => {
            // 全局热键：把当前剪贴板内容转为纯文本后重新粘贴
            match paste_plain_current(store, settings, data_dir, gate) {
                Ok(()) => json!({ "ok": true, "message": "已以纯文本粘贴" }),
                Err(err) => json!({ "ok": false, "message": err }),
            }
        }
        "maintenance" => {
            let mut out = json!({ "ok": true });
            if params.get("purge_images").and_then(Value::as_bool).unwrap_or(false) {
                match store.purge_unreferenced_images() {
                    Ok(n) => out["purged_images"] = json!(n),
                    Err(err) => out["purge_error"] = json!(err),
                }
            }
            if params.get("vacuum").and_then(Value::as_bool).unwrap_or(false) {
                if let Err(err) = store.vacuum() {
                    out["vacuum_error"] = json!(err);
                }
            }
            out
        }
        "seq" => {
            *last_seq = params
                .get("seq")
                .and_then(Value::as_u64)
                .unwrap_or(*last_seq as u64) as u32;
            json!({ "ok": true })
        }
        _ => {
            let _ = log_tx.send(format!("未知请求 method={method}"));
            json!({ "ok": false, "message": "未知请求" })
        }
    }
}

fn do_paste(
    store: &Arc<Store>,
    settings: &Arc<Mutex<Settings>>,
    _data_dir: &PathBuf,
    gate: &Arc<PauseGate>,
    id: i64,
    plain: bool,
    _mark: bool,
) -> Result<(), String> {
    let item = store
        .get_item(id)?
        .ok_or_else(|| "条目不存在".to_string())?;
    let s = settings.lock().ok().map(|g| g.clone()).unwrap_or_default();
    let plain = plain || !s.paste_with_format;
    let replay = paste::build_replay(store, &item, plain)?;
    paste::paste_replay(&replay, gate, s.paste_pause_ms)?;
    store.mark_pasted(id)?;
    // 粘贴音效由 paste_sound 全局监听器在模拟 Ctrl+V 时播放一次（含标记防重）
    Ok(())
}

fn do_merge_paste(
    store: &Arc<Store>,
    settings: &Arc<Mutex<Settings>>,
    _data_dir: &PathBuf,
    gate: &Arc<PauseGate>,
    ids: &[i64],
) -> Result<(), String> {
    let mut items = Vec::new();
    for id in ids {
        let item = store.get_item(*id)?.ok_or("条目不存在")?;
        items.push(item);
    }
    let s = settings.lock().ok().map(|g| g.clone()).unwrap_or_default();
    let replay = paste::build_merge_replay(store, &items)?;
    paste::paste_replay(&replay, gate, s.paste_pause_ms)?;
    for id in ids {
        let _ = store.mark_pasted(*id);
    }
    Ok(())
}

fn do_copy_only(
    store: &Arc<Store>,
    settings: &Arc<Mutex<Settings>>,
    _data_dir: &PathBuf,
    gate: &Arc<PauseGate>,
    id: i64,
    plain: bool,
) -> Result<(), String> {
    let item = store.get_item(id)?.ok_or("条目不存在")?;
    let s = settings.lock().ok().map(|g| g.clone()).unwrap_or_default();
    let replay = paste::build_replay(store, &item, plain)?;
    gate.pause_for(s.paste_pause_ms);
    crate::clip::write_replay(&replay)?;
    gate.mark_own_write();
    if s.sound_enabled {
        // 仅写回剪贴板不注入粘贴：按「复制」音效反馈
        sound::play_copy(&store.data_dir, &s.copy_sound_path);
    }
    Ok(())
}

/// 多条记录合并复制（只写回剪贴板不注入粘贴）：文本按行合并、文件多路径 HDROP。
/// 合并顺序按历史列表显示顺序（created_at 降序，与用户从上往下选择的顺序一致）。
fn do_merge_copy(
    store: &Arc<Store>,
    settings: &Arc<Mutex<Settings>>,
    _data_dir: &PathBuf,
    gate: &Arc<PauseGate>,
    ids: &[i64],
) -> Result<(), String> {
    let mut items = Vec::new();
    for id in ids {
        let item = store.get_item(*id)?.ok_or("条目不存在")?;
        items.push(item);
    }
    items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let s = settings.lock().ok().map(|g| g.clone()).unwrap_or_default();
    let replay = paste::build_merge_replay(store, &items)?;
    gate.pause_for(s.paste_pause_ms);
    crate::clip::write_replay(&replay)?;
    gate.mark_own_write();
    for id in ids {
        let _ = store.mark_pasted(*id);
    }
    if s.sound_enabled {
        sound::play_copy(&store.data_dir, &s.copy_sound_path);
    }
    Ok(())
}

/// 打开所在文件夹并定位（explorer /select）：
/// 文件条目取第一个存在的文件；图片条目定位其落盘的 PNG 文件。
fn do_reveal(store: &Arc<Store>, id: i64) -> Result<(), String> {
    let item = store.get_item(id)?.ok_or("条目不存在")?;
    if item.kind == ContentKind::Image {
        let Some(path) = store.image_path(&item.image_id) else {
            return Err("图片文件不存在".into());
        };
        let status = std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn();
        return match status {
            Ok(_) => Ok(()),
            Err(err) => Err(format!("打开文件夹失败: {err}")),
        };
    }
    let paths: Vec<String> = serde_json::from_str(&item.text).unwrap_or_default();
    for raw in &paths {
        let path = std::path::Path::new(raw);
        if path.exists() {
            let status = std::process::Command::new("explorer")
                .arg(format!("/select,{}", path.display()))
                .spawn();
            return match status {
                Ok(_) => Ok(()),
                Err(err) => Err(format!("打开文件夹失败: {err}")),
            };
        }
    }
    // 没有存在文件：退而打开首个路径的父目录
    if let Some(first) = paths.first() {
        let path = std::path::Path::new(first);
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        let status = std::process::Command::new("explorer")
            .arg(dir.display().to_string())
            .spawn();
        return match status {
            Ok(_) => Ok(()),
            Err(err) => Err(format!("打开文件夹失败: {err}")),
        };
    }
    Err("条目没有文件路径".into())
}

/// 当前剪贴板内容转纯文本再粘贴（全局热键路径）：只留文本负载重写 + Ctrl+V。
fn paste_plain_current(
    _store: &Arc<Store>,
    settings: &Arc<Mutex<Settings>>,
    _data_dir: &PathBuf,
    gate: &Arc<PauseGate>,
) -> Result<(), String> {
    let s = settings.lock().ok().map(|g| g.clone()).unwrap_or_default();
    // 尝试匹配最近同文本条目（可直接复用其文本）
    let replay = match clip::capture() {
        Some((_, cap)) => {
            let text = cap.unicode_text.clone().unwrap_or_default();
            if text.is_empty() {
                return Err("当前剪贴板没有文本内容".into());
            }
            ReplayFormats {
                unicode_text: Some(text),
                ..Default::default()
            }
        }
        None => return Err("读取剪贴板失败".into()),
    };
    paste::paste_replay(&replay, gate, s.paste_pause_ms)?;
    Ok(())
}
