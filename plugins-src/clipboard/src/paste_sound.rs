//! 全局粘贴音效：后台 Raw Input 键盘监听。
//!
//! 参考上游 QuickClipboard `services/system/raw_input.rs`：通过 `RIDEV_INPUTSINK`
//! 在任意前台程序里捕获物理键盘的 `Ctrl+V` / `Shift+Insert`，播放粘贴音效。
//! 粘贴音效统一由本监听器播放：物理 Ctrl+V / Shift+Insert，以及插件自己模拟粘贴
//! （`clip::simulate_paste` 给按键打上 `PASTE_INPUT_MARKER`）都只在这里响一次；
//! Worker 负责写回/注入，不再自己播粘贴音，避免双声。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_INSERT, VK_SHIFT,
};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
    RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW,
    TranslateMessage, CW_USEDEFAULT, MSG, WINDOW_EX_STYLE, WM_INPUT, WM_KEYDOWN, WM_KEYUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};

use crate::models::Settings;
use crate::sound;

const CLASS_NAME: PCWSTR = w!("ZephinClipboardPasteSoundWindow");

struct ListenerCtx {
    settings: Arc<Mutex<Settings>>,
    data_dir: PathBuf,
    v_down: bool,
    insert_down: bool,
}

static LISTENER_CTX: Mutex<Option<Box<ListenerCtx>>> = Mutex::new(None);

fn is_key_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

/// 判断一次物理按键是否为普通粘贴快捷键（不含带标记的模拟按键）。
fn paste_shortcut_match(
    vkey: u16,
    is_keydown: bool,
    ctrl: bool,
    shift: bool,
    marker: u32,
) -> Option<u16> {
    if !is_keydown || marker as usize == sound::PASTE_INPUT_MARKER {
        return None;
    }
    let vk = vkey as u32;
    let is_v = vk == b'V' as u32 || vk == b'v' as u32;
    let is_insert = vk == VK_INSERT.0 as u32;
    if (ctrl && is_v) || (shift && is_insert) {
        Some(vkey)
    } else {
        None
    }
}

/// 插件自己模拟的粘贴按键（带 PASTE_INPUT_MARKER）中的 V / Insert 按下事件。
fn is_marked_paste_key(vkey: u16, is_keydown: bool, marker: u32) -> bool {
    if !is_keydown || marker as usize != sound::PASTE_INPUT_MARKER {
        return false;
    }
    let vk = vkey as u32;
    vk == b'V' as u32 || vk == b'v' as u32 || vk == VK_INSERT.0 as u32
}

fn play_paste_if_enabled(ctx: &ListenerCtx) {
    let sound_on = ctx
        .settings
        .lock()
        .map(|s| (s.sound_enabled, s.paste_sound_path.clone()))
        .unwrap_or((false, String::new()));
    if sound_on.0 {
        sound::play_paste(&ctx.data_dir, &sound_on.1);
    }
}

pub fn start(settings: Arc<Mutex<Settings>>, data_dir: PathBuf) {
    let Ok(mut guard) = LISTENER_CTX.lock() else {
        return;
    };
    if guard.is_some() {
        return;
    }
    *guard = Some(Box::new(ListenerCtx {
        settings,
        data_dir,
        v_down: false,
        insert_down: false,
    }));
    drop(guard);
    let _ = std::thread::Builder::new()
        .name("clipboard-paste-sound".into())
        .spawn(move || run_listener());
}

fn run_listener() {
    unsafe {
        let Ok(h_module) = GetModuleHandleW(None) else {
            return;
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: h_module.into(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_NAME,
            w!(""),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(h_module.into()),
            None,
        ) {
            Ok(h) if !h.is_invalid() => h,
            _ => return,
        };
        let devices = [RAWINPUTDEVICE {
            usUsagePage: 0x01, // Generic Desktop Controls
            usUsage: 0x06,     // Keyboard
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        }];
        if RegisterRawInputDevices(
            &devices,
            std::mem::size_of::<RAWINPUTDEVICE>() as u32,
        )
        .is_err()
        {
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_INPUT {
        unsafe {
            handle_raw_input(lparam);
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe fn handle_raw_input(lparam: LPARAM) {
    let mut size = 0u32;
    let query = unsafe {
        GetRawInputData(
            HRAWINPUT(lparam.0 as *mut _),
            RID_INPUT,
            None,
            &mut size,
            std::mem::size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if query == u32::MAX || size == 0 {
        return;
    }
    // RAWINPUT 含 8 字节对齐成员，用 u64 缓冲保证对齐
    let words = (size as usize).div_ceil(8);
    let mut buf = vec![0u64; words];
    let read = unsafe {
        GetRawInputData(
            HRAWINPUT(lparam.0 as *mut _),
            RID_INPUT,
            Some(buf.as_mut_ptr() as *mut _),
            &mut size,
            std::mem::size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if read == u32::MAX {
        return;
    }
    let raw = unsafe { &*(buf.as_ptr() as *const RAWINPUT) };
    if raw.header.dwType != 1 {
        return; // RIM_TYPEKEYBOARD
    }
    let kb = unsafe { raw.data.keyboard };
    let vkey = kb.VKey;
    let message = kb.Message;
    let is_keydown = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
    let is_keyup = message == WM_KEYUP || message == WM_SYSKEYUP;
    let Ok(mut guard) = LISTENER_CTX.lock() else {
        return;
    };
    let Some(ctx) = guard.as_mut() else {
        return;
    };
    if kb.ExtraInformation as usize == sound::PASTE_INPUT_MARKER {
        if is_marked_paste_key(vkey, is_keydown, kb.ExtraInformation) {
            ctx.v_down = false;
            ctx.insert_down = false;
            play_paste_if_enabled(ctx);
        }
        return;
    }
    if is_keyup {
        let vk = vkey as u32;
        if vk == b'V' as u32 || vk == b'v' as u32 {
            ctx.v_down = false;
        } else if vk == VK_INSERT.0 as u32 {
            ctx.insert_down = false;
        }
        return;
    }
    let ctrl = is_key_down(VK_CONTROL.0);
    let shift = is_key_down(VK_SHIFT.0);
    let Some(vk) = paste_shortcut_match(vkey, is_keydown, ctrl, shift, kb.ExtraInformation)
    else {
        return;
    };
    let is_v = vk as u32 == b'V' as u32 || vk as u32 == b'v' as u32;
    if is_v {
        if ctx.v_down {
            return; // 忽略长按重复事件
        }
        ctx.v_down = true;
    } else {
        if ctx.insert_down {
            return;
        }
        ctx.insert_down = true;
    }
    play_paste_if_enabled(ctx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_plain_paste_shortcuts_and_skips_marked_input() {
        assert!(paste_shortcut_match(b'V' as u16, true, true, false, 0).is_some());
        assert!(paste_shortcut_match(b'v' as u16, true, true, false, 0).is_some());
        assert!(paste_shortcut_match(VK_INSERT.0, true, false, true, 0).is_some());
        assert!(paste_shortcut_match(b'V' as u16, false, true, false, 0).is_none());
        assert!(paste_shortcut_match(b'V' as u16, true, false, false, 0).is_none());
        assert!(paste_shortcut_match(
            b'V' as u16,
            true,
            true,
            false,
            sound::PASTE_INPUT_MARKER as u32
        )
        .is_none());
        assert!(paste_shortcut_match(b'C' as u16, true, true, false, 0).is_none());
    }

    #[test]
    fn marked_simulated_v_key_plays_once_and_ignores_other_keys() {
        let marker = sound::PASTE_INPUT_MARKER as u32;
        assert!(is_marked_paste_key(b'V' as u16, true, marker));
        assert!(is_marked_paste_key(b'v' as u16, true, marker));
        assert!(is_marked_paste_key(VK_INSERT.0, true, marker));
        assert!(!is_marked_paste_key(b'V' as u16, false, marker));
        assert!(!is_marked_paste_key(VK_CONTROL.0, true, marker));
        // 没有标记的普通 V 不走模拟按键分支
        assert!(!is_marked_paste_key(b'V' as u16, true, 0));
    }
}
