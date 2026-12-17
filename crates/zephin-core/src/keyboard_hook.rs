//! 低级键盘钩子（WH_KEYBOARD_LL）作为全局热键的回退方案。
//!
//! RegisterHotKey 在组合键已被其它程序占用时会失败（例如 Win+Shift+C），
//! 上游 PowerToys 的颜色选择器因此改用低级键盘钩子匹配组合键。
//! 这里把「RegisterHotKey 注册不上的热键」交给该钩子处理：钩子运行在安装它的
//! 线程（主 UI 线程有消息循环）上，匹配时吞掉按键并回调。

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
    SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, KBDLLHOOKSTRUCT, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK,
    WH_KEYBOARD_LL,
};

use crate::hotkey::HotkeySpec;

const WM_KEYDOWN: usize = 0x0100;
const WM_KEYUP: usize = 0x0101;
const WM_SYSKEYDOWN: usize = 0x0104;
const WM_SYSKEYUP: usize = 0x0105;

const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;
const VK_LWIN: i32 = 0x5B;
const VK_RWIN: i32 = 0x5C;

struct LlBinding {
    id: u32,
    vk: u32,
    win: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    pressed: bool,
    /// Ctrl+Shift / Alt+Shift 组合需要发送一个无功能按键，打断 Windows 的“仅修饰键切换输入法”
    disguise_layout_switch: bool,
}

static LAYOUT_GUARD_IDS: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();

fn layout_guard_ids() -> &'static Mutex<HashSet<u32>> {
    LAYOUT_GUARD_IDS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 登记需要通过 dummy key 阻止 Windows 输入法切换的 RegisterHotKey id。
pub fn set_layout_guard_ids(ids: impl IntoIterator<Item = u32>) {
    if let Ok(mut guard) = layout_guard_ids().lock() {
        *guard = ids.into_iter().collect();
    }
}

/// 该热键 id 是否为 Ctrl+Shift / Alt+Shift 组合（需阻止系统输入法切换）。
pub fn requires_layout_guard(id: u32) -> bool {
    layout_guard_ids()
        .lock()
        .map(|guard| guard.contains(&id))
        .unwrap_or(false)
}

/// 向系统注入一个无映射的 VK 0xFF 按键事件。
///
/// Windows 的 Ctrl+Shift / Alt+Shift 输入法切换是“仅修饰键”热键，在第二个修饰键松开时生效；
/// 但 RegisterHotKey 会吞掉主键，系统误以为只按了修饰键，从而在截图快捷键（如 Ctrl+Shift+S）
/// 触发后切换输入法。插入一次无功能按键事件可打断该判定，且不会向前台应用输入字符。
pub fn send_layout_switch_cancel_key() {
    let make = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0xFF),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0x5A45_5048_494E_0001,
            },
        },
    };
    let inputs = [make(KEYBD_EVENT_FLAGS(0)), make(KEYEVENTF_KEYUP)];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

struct HookState {
    bindings: Vec<LlBinding>,
    /// 命中热键时只把 id 投递给工作线程，避免在钩子回调里执行加锁/重绘等重活触发 LowLevelHooksTimeout
    tx: SyncSender<u32>,
}

// 低级键盘钩子回调在安装线程上执行；用线程局部保存状态，避免跨线程竞争。
thread_local! {
    static HOOK_STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

static NEXT_SYNTHETIC_ID: AtomicU32 = AtomicU32::new(0x7FFF_0000);

/// 为每个需要钩子匹配的绑定分配一个不会与 RegisterHotKey id 冲突的合成 id。
pub fn next_synthetic_id() -> u32 {
    NEXT_SYNTHETIC_ID.fetch_add(1, Ordering::Relaxed)
}

/// 持有已安装的低级键盘钩子；Drop 时卸载。
pub struct LowLevelHookGuard {
    hook: HHOOK,
    /// 消费热键 id 并执行回调的工作线程
    worker: Option<JoinHandle<()>>,
}

impl Drop for LowLevelHookGuard {
    fn drop(&mut self) {
        // 先丢弃 tx，让工作线程的 recv 返回 Err 后自然退出
        HOOK_STATE.with(|cell| {
            *cell.borrow_mut() = None;
        });
        if !self.hook.0.is_null() {
            unsafe {
                let _ = UnhookWindowsHookEx(self.hook);
            }
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn key_down(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if is_down || is_up {
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let vk = kb.vkCode;
            let (swallow, disguise_layout) = HOOK_STATE.with(|cell| {
                let mut guard = cell.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return (false, false);
                };
                if is_up {
                    for b in &mut state.bindings {
                        if b.vk == vk {
                            b.pressed = false;
                        }
                    }
                    return (false, false);
                }
                let mods = (
                    key_down(VK_LWIN) || key_down(VK_RWIN),
                    key_down(VK_CONTROL),
                    key_down(VK_MENU),
                    key_down(VK_SHIFT),
                );
                for b in &mut state.bindings {
                    if b.vk == vk
                        && b.win == mods.0
                        && b.ctrl == mods.1
                        && b.alt == mods.2
                        && b.shift == mods.3
                    {
                        let disguise = b.disguise_layout_switch;
                        if !b.pressed {
                            b.pressed = true;
                            // 只投递 id（非阻塞），真正的回调在工作线程执行
                            let _ = state.tx.try_send(b.id);
                        }
                        return (true, disguise);
                    }
                }
                (false, false)
            });
            if swallow {
                if disguise_layout {
                    send_layout_switch_cancel_key();
                }
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// 安装低级键盘钩子。必须由拥有消息循环的线程调用（主 UI 线程）。
/// `bindings` 中每项为 (热键, 合成 id)。
pub fn install(
    bindings: Vec<(HotkeySpec, u32)>,
    callback: impl Fn(u32) + Send + 'static,
) -> Result<LowLevelHookGuard, String> {
    let prepared: Vec<LlBinding> = bindings
        .into_iter()
        .filter_map(|(spec, id)| {
            let vk = spec.to_vk()?;
            Some(LlBinding {
                id,
                vk,
                win: spec.win,
                ctrl: spec.ctrl,
                alt: spec.alt,
                shift: spec.shift,
                pressed: false,
                disguise_layout_switch: (spec.ctrl && spec.shift) || (spec.alt && spec.shift),
            })
        })
        .collect();
    if prepared.is_empty() {
        return Err("没有可用的按键映射".into());
    }
    // 工作线程负责消费热键 id 并执行回调，钩子过程里不再直接调用回调
    let (tx, rx) = sync_channel::<u32>(64);
    let worker = std::thread::Builder::new()
        .name("zephin-ll-hook".into())
        .spawn(move || {
            while let Ok(id) = rx.recv() {
                callback(id);
            }
        })
        .map_err(|err| format!("启动低级键盘钩子处理线程失败: {err}"))?;
    HOOK_STATE.with(|cell| {
        *cell.borrow_mut() = Some(HookState {
            bindings: prepared,
            tx,
        });
    });
    let module = unsafe { GetModuleHandleW(None) }.ok();
    let hook = match unsafe {
        SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(hook_proc),
            module.map(|m| HINSTANCE(m.0)),
            0,
        )
    } {
        Ok(hook) => hook,
        Err(err) => {
            // 清掉状态释放 tx，让工作线程退出后再返回错误
            HOOK_STATE.with(|cell| {
                *cell.borrow_mut() = None;
            });
            let _ = worker.join();
            return Err(format!("安装低级键盘钩子失败: {err}"));
        }
    };
    Ok(LowLevelHookGuard { hook, worker: Some(worker) })
}
