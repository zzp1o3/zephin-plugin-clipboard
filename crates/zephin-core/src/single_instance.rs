//! 单实例互斥体与跨进程命名事件。

use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
};
use windows::core::w;

pub const MUTEX_NAME: &str = "Local\\ZephinTool_InstanceMutex";
pub const SHOW_SETTINGS_EVENT: &str = "Local\\ZephinTool_ShowSettings_Event";
pub const INBOX_EVENT: &str = "Local\\ZephinTool_Inbox_Event";

/// 持有单实例互斥体；Drop 时释放。
pub struct InstanceGuard {
    handle: HANDLE,
}

impl InstanceGuard {
    /// 尝试获取实例互斥体；已有实例时返回 None。
    pub fn acquire() -> Option<Self> {
        unsafe {
            let handle = match CreateMutexW(None, false, w!("Local\\ZephinTool_InstanceMutex")) {
                Ok(h) => h,
                Err(err) => {
                    tracing::error!("创建实例互斥体失败: {err}");
                    return None;
                }
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                None
            } else {
                Some(Self { handle })
            }
        }
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

/// 命名自动重置事件（用于首实例与后续实例通信）。
pub struct NamedEvent {
    handle: HANDLE,
}

impl NamedEvent {
    pub fn create(name: &str) -> Option<Self> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            match CreateEventW(None, false, false, windows::core::PCWSTR(wide.as_ptr())) {
                Ok(handle) => Some(Self { handle }),
                Err(err) => {
                    tracing::error!("创建事件 {name} 失败: {err}");
                    None
                }
            }
        }
    }

    /// 触发指定名称的事件（用于第二实例唤起首实例）。
    pub fn signal(name: &str) -> bool {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            match OpenEventW(EVENT_MODIFY_STATE, false, windows::core::PCWSTR(wide.as_ptr())) {
                Ok(handle) => {
                    let ok = SetEvent(handle).is_ok();
                    let _ = CloseHandle(handle);
                    ok
                }
                Err(_) => false,
            }
        }
    }
}

impl Drop for NamedEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

/// 第二实例尝试唤起首实例的设置窗口。
pub fn signal_show_settings() -> bool {
    NamedEvent::signal(SHOW_SETTINGS_EVENT)
}

/// 在后台线程阻塞等待命名事件（自动重置），每次触发调用 `on_signal`。
/// 这样即使事件循环空闲，也能被跨进程事件唤醒。
pub fn spawn_waiter<F>(name: &'static str, on_signal: F)
where
    F: Fn() + Send + 'static,
{
    let _ = std::thread::spawn(move || {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        loop {
            let handle = unsafe {
                OpenEventW(
                    windows::Win32::System::Threading::SYNCHRONIZATION_SYNCHRONIZE,
                    false,
                    windows::core::PCWSTR(wide.as_ptr()),
                )
            };
            match handle {
                Ok(handle) => {
                    loop {
                        let result = unsafe { WaitForSingleObject(handle, u32::MAX) };
                        if result == WAIT_OBJECT_0 {
                            on_signal();
                        } else {
                            break;
                        }
                    }
                    unsafe {
                        let _ = CloseHandle(handle);
                    }
                }
                Err(_) => {
                    // 首实例可能尚未创建事件，稍后重试
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            }
        }
    });
}
