//! 资源管理器右键菜单接入。
//!
//! Windows 11 的新右键菜单只显示实现了 `IExplorerCommand` 的 COM 处理器；
//! 静态 `shell\verb\command` 动词只出现在「显示更多选项」的经典菜单里。
//! 这里同时注册：
//! - `HKCU\Software\Classes\CLSID\{clsid}\InprocServer32` 指向随程序发布的 `zephin_ctxmenu.dll`；
//! - 动词键的 `ExplorerCommandHandler={clsid}` + 空 `CommandStateSync`（进入新菜单的关键，
//!   与 Notepad++ 等第三方程序同款 registry 方案）；
//! - 经典 `command` 子键（旧菜单 / 未找到 DLL 时的回退）。

use std::io;
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

const RESIZE_VERB: &str = "ZephinImageResize";
const RENAME_VERB: &str = "ZephinPowerRename";

const RESIZE_CLSID: &str = "7e5a6c1a-2f0b-4e7b-9a0d-3b9b7e5c4d01";
const RENAME_CLSID: &str = "7e5a6c1a-2f0b-4e7b-9a0d-3b9b7e5c4d02";

fn exe_path() -> io::Result<String> {
    Ok(std::env::current_exe()?.display().to_string())
}

/// 随 zephin.exe 同目录发布的 COM 处理器 DLL。
fn ctxmenu_dll_path() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let dll = exe.parent()?.join("zephin_ctxmenu.dll");
    if dll.exists() {
        Some(dll.display().to_string())
    } else {
        None
    }
}

fn register_com_server(clsid: &str, dll_path: &str, title: &str) -> io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let cls = format!(r"Software\Classes\CLSID\{{{clsid}}}");
    let (key, _) = hkcu.create_subkey(&cls)?;
    key.set_value("", &title)?;
    let (inproc, _) = key.create_subkey("InprocServer32")?;
    inproc.set_value("", &dll_path)?;
    inproc.set_value("ThreadingModel", &"Apartment")?;
    Ok(())
}

fn unregister_com_server(clsid: &str) {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let cls = format!(r"Software\Classes\CLSID\{{{clsid}}}");
    let _ = hkcu.delete_subkey_all(cls);
}

fn create_verb(
    parent: &str,
    verb: &str,
    title: &str,
    command: &str,
    clsid: Option<&str>,
) -> io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let base = format!(r"Software\Classes\{parent}\shell\{verb}");
    let (key, _) = hkcu.create_subkey(&base)?;
    key.set_value("MUIVerb", &title)?;
    key.set_value("MultiSelectModel", &"Player")?;
    if let Some(clsid) = clsid {
        // Windows 11 新右键菜单入口（IExplorerCommand）
        key.set_value("ExplorerCommandHandler", &format!("{{{clsid}}}"))?;
        // 空字符串：让 GetState 返回的 ECS_HIDDEN 能正确隐藏项
        key.set_value("CommandStateSync", &"")?;
    }
    let (cmd, _) = key.create_subkey("command")?;
    cmd.set_value("", &command)?;
    Ok(())
}

fn delete_verb(parent: &str, verb: &str) {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let path = format!(r"Software\Classes\{parent}\shell\{verb}");
    let _ = hkcu.delete_subkey_all(&path);
}

/// 按模块启用状态同步右键菜单。
pub fn sync(image_resizer_enabled: bool, power_rename_enabled: bool) {
    let exe = match exe_path() {
        Ok(exe) => exe,
        Err(err) => {
            tracing::warn!("获取自身路径失败，跳过右键菜单注册: {err}");
            return;
        }
    };
    let dll = ctxmenu_dll_path();
    if let Some(dll_path) = &dll {
        if let Err(err) = register_com_server(
            RESIZE_CLSID,
            dll_path,
            "Zephin Image Resizer Context Menu",
        ) {
            tracing::warn!("注册图像缩放 COM 处理器失败: {err}");
        }
        if let Err(err) = register_com_server(
            RENAME_CLSID,
            dll_path,
            "Zephin PowerRename Context Menu",
        ) {
            tracing::warn!("注册重命名 COM 处理器失败: {err}");
        }
    } else {
        tracing::warn!("未找到 zephin_ctxmenu.dll，Windows 11 新右键菜单将不可用（仅经典菜单）");
    }

    if image_resizer_enabled {
        let cmd = format!("\"{exe}\" --verb resize \"%1\"");
        // 新的 Win11 菜单按 * 全部文件类型注册，由 GetState 只对图片显示（与上游一致）
        if let Err(err) = create_verb(
            "*",
            RESIZE_VERB,
            "使用 Zephin tool 调整图像大小",
            &cmd,
            dll.as_deref().map(|_| RESIZE_CLSID),
        ) {
            tracing::warn!("注册图像缩放右键菜单失败: {err}");
        }
        // 清理旧版注册位置，避免经典菜单里出现重复项
        delete_verb(r"SystemFileAssociations\image", RESIZE_VERB);
    } else {
        delete_verb("*", RESIZE_VERB);
        delete_verb(r"SystemFileAssociations\image", RESIZE_VERB);
        unregister_com_server(RESIZE_CLSID);
    }

    if power_rename_enabled {
        let cmd = format!("\"{exe}\" --verb rename \"%1\"");
        for parent in ["*", "Directory"] {
            if let Err(err) = create_verb(
                parent,
                RENAME_VERB,
                "使用 Zephin tool 重命名",
                &cmd,
                dll.as_deref().map(|_| RENAME_CLSID),
            ) {
                tracing::warn!("注册重命名右键菜单失败({parent}): {err}");
            }
        }
    } else {
        delete_verb("*", RENAME_VERB);
        delete_verb("Directory", RENAME_VERB);
        unregister_com_server(RENAME_CLSID);
    }
}
