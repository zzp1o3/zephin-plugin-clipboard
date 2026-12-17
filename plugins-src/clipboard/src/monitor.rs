//! 剪贴板监听线程：隐形消息窗口 + AddClipboardFormatListener + WM_CLIPBOARDUPDATE。

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, PostMessageW,
    PostQuitMessage, RegisterClassW, TranslateMessage, CW_USEDEFAULT, MSG, WINDOW_EX_STYLE,
    WM_CLIPBOARDUPDATE, WM_CLOSE, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_POPUP,
};
use windows::core::w;

const CLASS_NAME: windows::core::PCWSTR = w!("ZephinClipMonitorWindow");

/// 暂停监听的时间闸：记录「暂停到什么时候」，is_paused 即时查询（自吸防护）。
#[derive(Debug, Default)]
pub struct PauseGate {
    until_ms: std::sync::Mutex<u64>,
    /// 插件自己写回剪贴板后的序列号：Worker 恢复扫描时据此跳过自吸，
    /// 避免写回内容被当成一次新的「复制」再次入库/播放复制音效。
    own_seq: AtomicU32,
}

impl PauseGate {
    /// 暂停一段时长（重复调用取最远期限）。
    pub fn pause_for(&self, ms: u64) {
        let until = crate::models::now_ms().max(0) as u64 + ms;
        if let Ok(mut guard) = self.until_ms.lock() {
            *guard = (*guard).max(until);
        }
    }

    pub fn is_paused(&self) -> bool {
        self.until_ms
            .lock()
            .map(|g| {
                (crate::models::now_ms().max(0) as u64) < *g
            })
            .unwrap_or(false)
    }

    /// 记录一次插件自身写回剪贴板（写回完成后调用）。
    pub fn mark_own_write(&self) {
        self.own_seq
            .store(crate::clip::sequence_number(), Ordering::SeqCst);
    }

    /// 若是插件自己写回产生的序列号则消费并返回 true。
    pub fn take_own_write(&self, seq: u32) -> bool {
        let own = self.own_seq.swap(0, Ordering::SeqCst);
        own != 0 && own == seq
    }
}

/// 监听器总开关（设置页「启用剪贴板记录」）。
pub static MONITOR_ENABLED: AtomicBool = AtomicBool::new(true);

/// 可停止的监听线程句柄：停止时关闭隐藏窗口并 join（带超时，避免退出被无限阻塞）。
pub struct MonitorHandle {
    stop: std::sync::Arc<AtomicBool>,
    hwnd: std::sync::Arc<AtomicIsize>,
    done: Receiver<()>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl MonitorHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let raw = self.hwnd.load(Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut _)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        if let Some(join) = self.join.take() {
            if self.done.recv_timeout(Duration::from_secs(2)).is_ok() {
                let _ = join.join();
            }
            // 超时则 detach，不让宿主退出被无限阻塞
        }
    }
}

impl Drop for MonitorHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn start(sender: Sender<()>, gate: std::sync::Arc<PauseGate>) -> Result<MonitorHandle, String> {
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let hwnd_slot = std::sync::Arc::new(AtomicIsize::new(0));
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let thread_stop = stop.clone();
    let thread_hwnd = hwnd_slot.clone();
    let join = std::thread::Builder::new()
        .name("clipboard-monitor".into())
        .spawn(move || {
            run_monitor(sender, gate, thread_stop, thread_hwnd);
            let _ = done_tx.send(());
        })
        .map_err(|e| format!("启动监听线程失败: {e}"))?;
    Ok(MonitorHandle {
        stop,
        hwnd: hwnd_slot,
        done: done_rx,
        join: Some(join),
    })
}

fn run_monitor(
    sender: Sender<()>,
    gate: std::sync::Arc<PauseGate>,
    stop: std::sync::Arc<AtomicBool>,
    hwnd_slot: std::sync::Arc<AtomicIsize>,
) {
    unsafe {
        let instance = match GetModuleHandleW(None) {
            Ok(h) => h.into(),
            Err(_) => return,
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_NAME,
            w!(""),
            WS_POPUP | WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
        .unwrap_or(HWND::default());
        if hwnd.is_invalid() {
            return;
        }
        if AddClipboardFormatListener(hwnd).is_err() {
            let _ = DestroyWindow(hwnd);
            return;
        }
        // 把窗口句柄与共享状态传给回调（线程局部足够：监听窗口只在这条线程处理消息）
        *HWND_BOX.lock().unwrap() = Some(Box::new(MonitorCtx { sender, gate }));
        hwnd_slot.store(hwnd.0 as isize, Ordering::SeqCst);
        // 与 stop() 的 store/load 形成 SeqCst 握手：要么这里看到 stop，
        // 要么 stop 已看到 hwnd 并通过 PostMessage 唤醒消息循环
        if !stop.load(Ordering::SeqCst) {
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        hwnd_slot.store(0, Ordering::SeqCst);
        let _ = RemoveClipboardFormatListener(hwnd);
        let _ = DestroyWindow(hwnd);
        if let Ok(mut guard) = HWND_BOX.lock() {
            *guard = None;
        }
    }
}

struct MonitorCtx {
    sender: Sender<()>,
    gate: std::sync::Arc<PauseGate>,
}

static HWND_BOX: std::sync::Mutex<Option<Box<MonitorCtx>>> = std::sync::Mutex::new(None);

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if msg == WM_CLIPBOARDUPDATE {
            if let Ok(boxed) = HWND_BOX.lock() {
                if let Some(ctx) = boxed.as_ref() {
                    if MONITOR_ENABLED.load(Ordering::SeqCst) && !ctx.gate.is_paused() {
                        // 忽略由调用方带过的事件负载；去重与防抖在 worker 侧做
                        let _ = ctx.sender.send(());
                    }
                }
            }
        }
        if msg == WM_CLOSE {
            let _ = RemoveClipboardFormatListener(hwnd);
            PostQuitMessage(0);
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_write_sequence_is_consumed_once() {
        let gate = PauseGate::default();
        gate.own_seq.store(42, Ordering::SeqCst);
        assert!(gate.take_own_write(42));
        assert!(!gate.take_own_write(42));
        // 外部复制的序列号不会命中自写序列
        gate.own_seq.store(43, Ordering::SeqCst);
        assert!(!gate.take_own_write(44));
        // 过期自写序列已被清除，不会误伤后续同号事件
        gate.own_seq.store(45, Ordering::SeqCst);
        assert!(!gate.take_own_write(46));
        assert!(!gate.take_own_write(45));
    }
}
