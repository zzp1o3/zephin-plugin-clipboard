//! Win32 小工具封装：提权检测、runas、主题广播、置顶与透明度。

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, WPARAM};
use windows::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcessToken};
use windows::Win32::UI::Input::KeyboardAndMouse::{keybd_event, KEYBD_EVENT_FLAGS, VK_MENU};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic,
    SendMessageTimeoutW, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_BROADCAST, HWND_NOTOPMOST, HWND_TOPMOST,
    LWA_ALPHA, SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_RESTORE, SW_SHOW,
    SW_SHOWNORMAL, WM_SETTINGCHANGE, WS_EX_LAYERED, WS_EX_TOPMOST,
};
use windows::core::PCWSTR;

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 在资源管理器中打开指定文件夹。
pub fn open_in_explorer(path: &std::path::Path) -> Result<(), String> {
    let op_w = to_wide("open");
    let path_w = to_wide(&path.to_string_lossy());
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!("资源管理器打开失败（错误码 {}）", result.0 as isize))
    }
}

/// 弹出系统文件夹选择框；取消返回 Ok(None)。
pub fn pick_folder(title: &str) -> Result<Option<String>, String> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
        SIGDN_FILESYSPATH,
    };
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = hr.is_ok();
        let result = (|| -> Result<Option<String>, String> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("创建文件夹选择框失败：{e}"))?;
            let options = dialog.GetOptions().unwrap_or_default();
            dialog
                .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
                .map_err(|e| format!("设置文件夹选择框失败：{e}"))?;
            let title_w = to_wide(title);
            let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
            let owner = GetForegroundWindow();
            let owner = if owner.0.is_null() { None } else { Some(owner) };
            if dialog.Show(owner).is_err() {
                return Ok(None);
            }
            let item = dialog
                .GetResult()
                .map_err(|e| format!("获取所选文件夹失败：{e}"))?;
            let name = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|e| format!("读取所选文件夹路径失败：{e}"))?;
            let path = name
                .to_string()
                .map_err(|e| format!("解析所选文件夹路径失败：{e}"))?;
            CoTaskMemFree(Some(name.0 as *const std::ffi::c_void));
            Ok(Some(path))
        })();
        if should_uninit {
            CoUninitialize();
        }
        result
    }
}

/// 当前进程是否以管理员权限运行。
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut std::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// 以管理员身份启动自身（UAC 提示）。
pub fn run_as_admin(args: &str) -> bool {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return false,
    };
    let file_w = to_wide(&exe.to_string_lossy());
    let verb_w = to_wide("runas");
    let args_w = to_wide(args);
    unsafe {
        let result = ShellExecuteW(
            None,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(file_w.as_ptr()),
            PCWSTR(args_w.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        result.0 as isize > 32
    }
}

/// 广播系统设置变更，让资源管理器等窗口刷新主题/环境变量。
pub fn broadcast_setting_change(param: &str) {
    let wide = to_wide(param);
    unsafe {
        let mut result = 0usize;
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(wide.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            5000,
            Some(&mut result as *mut usize),
        );
    }
}

/// 当前前台窗口句柄。
pub fn foreground_window() -> HWND {
    unsafe { GetForegroundWindow() }
}

/// 强制把窗口带到前台并取得输入焦点。
/// 后台进程直接 SetForegroundWindow 会被前台锁拒绝；这里先尝试 AttachThreadInput，
/// 仍失败时注入一次 Alt 按键解锁窗口轮转再设置。
pub fn force_foreground(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        if GetForegroundWindow() == hwnd {
            return;
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() == hwnd {
            return;
        }
        let current_tid = GetCurrentThreadId();
        let foreground = GetForegroundWindow();
        let mut fg_pid = 0u32;
        let fg_tid = GetWindowThreadProcessId(foreground, Some(&mut fg_pid));
        if fg_tid != 0 && fg_tid != current_tid {
            let _ = AttachThreadInput(fg_tid, current_tid, true);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(fg_tid, current_tid, false);
        }
        if GetForegroundWindow() == hwnd {
            return;
        }
        // 注入一次 Alt 按下/抬起，解除系统的前台锁定限制
        keybd_event(VK_MENU.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(VK_MENU.0 as u8, 0, KEYBD_EVENT_FLAGS(2), 0);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
}

/// 切换窗口置顶状态，返回切换后的状态（true=已置顶）。
pub fn toggle_topmost(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let is_topmost = ex & WS_EX_TOPMOST.0 == WS_EX_TOPMOST.0;
        let insert_after = if is_topmost { HWND_NOTOPMOST } else { HWND_TOPMOST };
        let ok = SetWindowPos(
            hwnd,
            Some(insert_after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .is_ok();
        ok && !is_topmost
    }
}

/// 设置窗口透明度（0-255，255 为不透明）。
pub fn set_window_opacity(hwnd: HWND, alpha: u8) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_LAYERED.0 == 0 {
            let new_ex = (ex | WS_EX_LAYERED.0) as isize;
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
        }
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
    }
}

/// 当前光标位置（物理像素）。
pub fn cursor_position() -> (i32, i32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

/// 系统当前是否为深色主题（AppsUseLightTheme == 0）。
pub fn system_prefers_dark() -> bool {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    match hkcu.open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        KEY_READ,
    ) {
        Ok(key) => key
            .get_value::<u32, _>("AppsUseLightTheme")
            .map(|v| v == 0)
            .unwrap_or(false),
        Err(_) => false,
    }
}

/// 当前实时按下的修饰键：(win, ctrl, alt, shift)。
/// 用于热键捕获：egui 的 Modifiers 不暴露 Win 键，这里直接读系统按键状态。
pub fn pressed_modifiers() -> (bool, bool, bool, bool) {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    let down = |vk: i32| unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 };
    (
        down(0x5B) || down(0x5C), // VK_LWIN / VK_RWIN
        down(0x11),               // VK_CONTROL
        down(0x12),               // VK_MENU (Alt)
        down(0x10),               // VK_SHIFT
    )
}

/// 光标所在显示器的工作区（物理像素）与缩放系数：(x, y, width, height, scale)。
pub fn monitor_work_area_at_cursor() -> (i32, i32, i32, i32, f32) {
    let (cx, cy) = cursor_position();
    monitor_work_area_at_point(cx, cy)
}

/// 指定物理坐标点所在显示器的工作区（物理像素）与缩放系数：(x, y, width, height, scale)。
pub fn monitor_work_area_at_point(px: i32, py: i32) -> (i32, i32, i32, i32, f32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: px, y: py }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let ok = GetMonitorInfoW(monitor, &mut info).as_bool();
        let rect = if ok { info.rcWork } else { info.rcMonitor };
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x as f32 / 96.0).max(1.0);
        (
            rect.left,
            rect.top,
            (rect.right - rect.left).max(1),
            (rect.bottom - rect.top).max(1),
            scale,
        )
    }
}

/// 读取窗口当前透明度（无分层属性时视为 255）。
pub fn get_window_opacity(hwnd: HWND) -> u8 {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_LAYERED.0 == 0 {
            return 255;
        }
        let mut alpha: u8 = 255;
        let mut flags = windows::Win32::UI::WindowsAndMessaging::LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        let _ = windows::Win32::UI::WindowsAndMessaging::GetLayeredWindowAttributes(
            hwnd,
            None,
            Some(&mut alpha),
            Some(&mut flags),
        );
        alpha
    }
}

/// 读取窗口的扩展样式与分层属性快照，便于取消置顶时完整还原。
#[derive(Debug, Clone, Copy)]
pub struct LayeredSnapshot {
    pub had_layered: bool,
    pub alpha: u8,
    pub color_key: COLORREF,
    pub flags: windows::Win32::UI::WindowsAndMessaging::LAYERED_WINDOW_ATTRIBUTES_FLAGS,
}

/// 捕获窗口当前的分层属性（未分层时记录 had_layered=false）。
pub fn get_window_layered_state(hwnd: HWND) -> LayeredSnapshot {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetLayeredWindowAttributes, GWL_EXSTYLE, LAYERED_WINDOW_ATTRIBUTES_FLAGS, WS_EX_LAYERED,
    };
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_LAYERED.0 == 0 {
            return LayeredSnapshot {
                had_layered: false,
                alpha: 255,
                color_key: COLORREF(0),
                flags: LAYERED_WINDOW_ATTRIBUTES_FLAGS(0),
            };
        }
        let mut alpha = 255u8;
        let mut key = COLORREF(0);
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        let ok = GetLayeredWindowAttributes(hwnd, Some(&mut key), Some(&mut alpha), Some(&mut flags)).is_ok();
        LayeredSnapshot {
            had_layered: true,
            alpha: if ok { alpha } else { 255 },
            color_key: key,
            flags,
        }
    }
}

/// 还原窗口原有的分层属性。
pub fn restore_window_layered_state(hwnd: HWND, snap: &LayeredSnapshot) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, GWL_EXSTYLE, LWA_ALPHA, WS_EX_LAYERED,
    };
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        if snap.had_layered {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if ex & WS_EX_LAYERED.0 == 0 {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex | WS_EX_LAYERED.0) as isize);
            }
            let flags = if snap.flags.0 == 0 { LWA_ALPHA } else { snap.flags };
            let _ = SetLayeredWindowAttributes(hwnd, snap.color_key, snap.alpha, flags);
        } else {
            // 原本不是分层窗口：先写回 255 再移除 WS_EX_LAYERED
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if ex & WS_EX_LAYERED.0 != 0 {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_LAYERED.0) as isize);
            }
        }
    }
}

/// 窗口是否带有 WS_EX_TOPMOST。
pub fn window_is_topmost(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        ex & WS_EX_TOPMOST.0 == WS_EX_TOPMOST.0
    }
}

/// 设置或取消窗口置顶。
pub fn set_window_topmost(hwnd: HWND, topmost: bool) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let insert_after = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
    unsafe {
        SetWindowPos(
            hwnd,
            Some(insert_after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

/// 窗口所属进程的完整路径（失败返回空串）。
pub fn window_process_path(hwnd: HWND) -> String {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    if hwnd.0.is_null() {
        return String::new();
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return String::new();
        }
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(process);
        if ok {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

/// 窗口标题文本。
pub fn window_title(hwnd: HWND) -> String {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, GetWindowTextW};
    if hwnd.0.is_null() {
        return String::new();
    }
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

/// DWM 扩展边框矩形 (left, top, right, bottom)。
pub fn window_extended_bounds(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    if hwnd.0.is_null() {
        return None;
    }
    let mut rect = RECT::default();
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    }
    .is_ok();
    if ok && rect.right > rect.left && rect.bottom > rect.top {
        Some((rect.left, rect.top, rect.right, rect.bottom))
    } else {
        None
    }
}

/// 窗口的 DPI（未处理时 96）。
pub fn window_dpi(hwnd: HWND) -> u32 {
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    if hwnd.0.is_null() {
        return 96;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}

/// 读取 DWM 窗口圆角偏好（0=default 1=donotround 2=round 3=roundsmall）。
pub fn window_corner_preference(hwnd: HWND) -> u32 {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE};
    if hwnd.0.is_null() {
        return 0;
    }
    let mut pref: u32 = 0;
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &mut pref as *mut u32 as *mut std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        )
    }
    .is_ok();
    if ok { pref } else { 0 }
}

/// Windows 游戏模式：当前正在运行全屏 D3D 应用。
pub fn is_game_mode() -> bool {
    use windows::Win32::UI::Shell::{
        SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN,
    };
    unsafe {
        matches!(SHQueryUserNotificationState(), Ok(state) if state == QUNS_RUNNING_D3D_FULL_SCREEN)
    }
}

/// Windows 强调色（用于置顶边框默认颜色），失败回退 PowerToys 默认蓝。
pub fn accent_color() -> [u8; 3] {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for (path, name) in [
        (r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent", "AccentColorMenu"),
        (r"Software\Microsoft\Windows\CurrentVersion\DWM", "AccentColor"),
    ] {
        if let Ok(key) = hkcu.open_subkey_with_flags(path, KEY_READ) {
            if let Ok(v) = key.get_value::<u32, _>(name) {
                // 0xAABBGGRR
                return [(v & 0xFF) as u8, ((v >> 8) & 0xFF) as u8, ((v >> 16) & 0xFF) as u8];
            }
        }
    }
    [0, 173, 239]
}
