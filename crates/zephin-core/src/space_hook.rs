//! 速览「空格键激活」全局低级键盘钩子。
//!
//! 对齐上游 PowerToys Peek 的 `EnableSpaceToActivate`（单空格键激活）与 PeekIt 的空格钩子：
//! 仅在「速览窗口 / 资源管理器窗口 / 桌面」为前台时处理单独的 Space，其它程序（游戏、
//! 浏览器、编辑器等）里 Space 原样放行，避免影响正常输入；焦点在输入框（重命名/搜索）时也放行。
//! - 速览窗口在前台：按 Space 关闭速览（与上游 Peek 再次按快捷键关闭一致）。
//! - 资源管理器/桌面在前台：按 Space 触发速览（回调由宿主查询选中项后打开/切换/关闭）。

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{CloseHandle, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, FindWindowExW, GA_ROOT, GetAncestor, GetClassNameW, GetForegroundWindow,
    GetGUIThreadInfo, GetWindowTextW, GetWindowThreadProcessId, GUITHREADINFO, HHOOK,
    KBDLLHOOKSTRUCT, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
};
use windows::core::{PWSTR, w};

const WM_KEYDOWN: usize = 0x0100;
const WM_KEYUP: usize = 0x0101;
const WM_SYSKEYDOWN: usize = 0x0104;
const WM_SYSKEYUP: usize = 0x0105;

const VK_SPACE: u32 = 0x20;
const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;
const VK_LWIN: i32 = 0x5B;
const VK_RWIN: i32 = 0x5C;

/// 速览窗口标题（`app.rs::show_peek_viewport` 固定使用）。
const PEEK_WINDOW_TITLE: &str = "Zephin - 预览";
const GUI_CARETBLINKING: u32 = 0x0001;

static SPACE_DOWN: AtomicBool = AtomicBool::new(false);

struct HookState {
    /// 参数：true 表示当前前台是速览窗口（请求关闭），false 表示资源管理器/桌面（请求触发）。
    callback: Box<dyn Fn(bool) + Send>,
}

// 低级键盘钩子回调在安装线程上执行；用线程局部保存状态，避免跨线程竞争。
thread_local! {
    static SPACE_HOOK_STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

/// 持有已安装的空格激活钩子；Drop 时卸载。
pub struct SpaceActivationGuard {
    hook: HHOOK,
}

impl Drop for SpaceActivationGuard {
    fn drop(&mut self) {
        SPACE_HOOK_STATE.with(|cell| {
            *cell.borrow_mut() = None;
        });
        SPACE_DOWN.store(false, Ordering::SeqCst);
        if !self.hook.0.is_null() {
            unsafe {
                let _ = UnhookWindowsHookEx(self.hook);
            }
        }
    }
}

fn window_class(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn window_title(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 128];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn any_modifier_down() -> bool {
    [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
        .iter()
        .any(|&vk| unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 })
}

fn is_explorer_process(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(process);
        if !ok {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
        path.ends_with("\\explorer.exe")
    }
}

fn is_desktop_window(hwnd: HWND) -> bool {
    let cls = window_class(hwnd);
    if cls != "Progman" && cls != "WorkerW" {
        return false;
    }
    // 与上游 Peek is_desktop_window 一致：要求桌面图标视图子窗口存在
    unsafe {
        FindWindowExW(
            Some(hwnd),
            None::<HWND>,
            w!("SHELLDLL_DefView"),
            windows::core::PCWSTR::null(),
        )
        .is_ok()
    }
}

fn is_typing_text(foreground: HWND) -> bool {
    let tid = unsafe { GetWindowThreadProcessId(foreground, None) };
    if tid == 0 {
        return false;
    }
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(tid, &mut info) }.is_err() {
        return false;
    }
    let focus = info.hwndFocus;
    if focus.0.is_null() {
        return false;
    }
    let cls = window_class(focus).to_ascii_lowercase();
    if cls.contains("edit") || cls.contains("input") {
        return true;
    }
    // 兜底：其它文本输入控件（类名不含 Edit/Input 但光标闪烁）
    info.flags.0 & GUI_CARETBLINKING != 0
}

/// 判断前台窗口是否应处理本次 Space：
/// `Some(true)` = 速览窗口（关闭），`Some(false)` = 资源管理器/桌面（触发），`None` = 放行。
fn space_target() -> Option<bool> {
    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() {
        return None;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(fg, Some(&mut pid));
    }
    if pid == std::process::id() {
        // 只认速览窗口；设置页等自身其它窗口里的空格正常放行
        if window_title(fg) != PEEK_WINDOW_TITLE {
            return None;
        }
        // 焦点在文本输入框（例如归档筛选框）时放行空格，避免输入空格被吞并关闭速览
        if is_typing_text(fg) {
            return None;
        }
        return Some(true);
    }
    // 先做便宜的类名判断：游戏/浏览器/普通程序直接放行
    let cls = window_class(fg);
    let root = unsafe { GetAncestor(fg, GA_ROOT) };
    let root_cls = window_class(root);
    let looks_explorer = cls == "CabinetWClass"
        || root_cls == "CabinetWClass"
        || is_desktop_window(fg)
        || is_desktop_window(root);
    if !looks_explorer || !is_explorer_process(pid) {
        return None;
    }
    if is_typing_text(fg) {
        return None;
    }
    Some(false)
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if is_down || is_up {
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            if kb.vkCode == VK_SPACE {
                if is_up {
                    SPACE_DOWN.store(false, Ordering::SeqCst);
                    return unsafe { CallNextHookEx(None, code, wparam, lparam) };
                }
                if any_modifier_down() {
                    SPACE_DOWN.store(false, Ordering::SeqCst);
                    return unsafe { CallNextHookEx(None, code, wparam, lparam) };
                }
                let target = space_target();
                let Some(peek_focused) = target else {
                    SPACE_DOWN.store(false, Ordering::SeqCst);
                    return unsafe { CallNextHookEx(None, code, wparam, lparam) };
                };
                if SPACE_DOWN.swap(true, Ordering::SeqCst) {
                    // 按住自动重复：只吞掉，不重复触发
                    return LRESULT(1);
                }
                SPACE_HOOK_STATE.with(|cell| {
                    if let Some(state) = cell.borrow().as_ref() {
                        (state.callback)(peek_focused);
                    }
                });
                return LRESULT(1);
            } else if is_down {
                // 其它键按下说明用户可能在组合输入，清掉防重复状态
                SPACE_DOWN.store(false, Ordering::SeqCst);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// 安装空格激活钩子；必须由拥有消息循环的线程调用（主 UI 线程）。
pub fn install_space_activation(
    callback: impl Fn(bool) + Send + 'static,
) -> Result<SpaceActivationGuard, String> {
    SPACE_DOWN.store(false, Ordering::SeqCst);
    SPACE_HOOK_STATE.with(|cell| {
        *cell.borrow_mut() = Some(HookState {
            callback: Box::new(callback),
        });
    });
    let module = unsafe { GetModuleHandleW(None) }.ok();
    let hook = unsafe {
        SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(hook_proc),
            module.map(|m| HINSTANCE(m.0)),
            0,
        )
    }
    .map_err(|err| {
        SPACE_HOOK_STATE.with(|cell| {
            *cell.borrow_mut() = None;
        });
        format!("安装空格激活钩子失败: {err}")
    })?;
    Ok(SpaceActivationGuard { hook })
}
