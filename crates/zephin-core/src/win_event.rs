//! 全局 WinEvent 钩子（OUTOFCONTEXT），用于即时感知窗口移动/最小化/系统菜单等事件。
//!
//! 对齐上游 AlwaysOnTop 的 SetWinEventHook 用法：安装在拥有消息循环的线程
//! （主 UI 线程），回调把事件推给应用事件队列，避免 100ms 轮询造成的边框迟滞。

use std::sync::Mutex;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{
    HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent,
};
use windows::Win32::UI::WindowsAndMessaging::WINEVENT_OUTOFCONTEXT;

/// 捕获到的窗口事件。
#[derive(Debug, Clone, Copy)]
pub struct WinEvent {
    pub event: u32,
    pub hwnd: isize,
    pub id_object: i32,
    pub id_child: i32,
}

type Callback = Box<dyn Fn(WinEvent) + Send>;

static CALLBACK: Mutex<Option<Callback>> = Mutex::new(None);

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let info = WinEvent {
        event,
        hwnd: hwnd.0 as isize,
        id_object,
        id_child,
    };
    if let Ok(guard) = CALLBACK.lock() {
        if let Some(cb) = guard.as_ref() {
            cb(info);
        }
    }
}

/// 持有已安装的 WinEvent 钩子集合；Drop 时全部卸载。
pub struct WinEventHookGuard {
    hooks: Vec<HWINEVENTHOOK>,
}

impl Drop for WinEventHookGuard {
    fn drop(&mut self) {
        for hook in self.hooks.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        if let Ok(mut guard) = CALLBACK.lock() {
            *guard = None;
        }
    }
}

/// 安装一组 WinEvent 钩子；必须在有消息循环的线程调用。
pub fn install(
    events: &[u32],
    callback: impl Fn(WinEvent) + Send + 'static,
) -> Option<WinEventHookGuard> {
    if let Ok(mut guard) = CALLBACK.lock() {
        *guard = Some(Box::new(callback));
    }
    let mut hooks = Vec::new();
    for &event in events {
        let hook = unsafe {
            SetWinEventHook(
                event,
                event,
                None,
                Some(win_event_proc),
                0,
                0,
                // 不能跳过本进程：否则本程序自己的窗口（设置窗）右键系统菜单收不到 MENUPOPUPSTART，
                // "始终置顶" 菜单项不会插入。
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if !hook.0.is_null() {
            hooks.push(hook);
        }
    }
    if hooks.is_empty() {
        if let Ok(mut guard) = CALLBACK.lock() {
            *guard = None;
        }
        return None;
    }
    Some(WinEventHookGuard { hooks })
}
