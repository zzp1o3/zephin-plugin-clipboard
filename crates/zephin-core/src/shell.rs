//! 资源管理器右键菜单接入。
//!
//! 右键菜单注册（HKCU 注册表路线）：
//! - `HKCU\Software\Classes\CLSID\{clsid}\InprocServer32` 指向随程序发布的 `zephin_ctxmenu_<版本>.dll`；
//! - 动词键写入 `MUIVerb` + `ExplorerCommandHandler={clsid}` + 空 `CommandStateSync`，
//!   并保留经典 `command` 子键作为回退；
//! - **系统版本限制（实测 Win11 25H2/26H2 26300）**：新右键菜单的「应用扩展」只收录带包身份
//!   （MSIX/稀疏包）的扩展，纯注册表 `ExplorerCommandHandler` 不再进入新菜单顶层；
//!   当前注册表路线在「显示更多选项」（Shift+F10）的经典菜单中生效。
//!   如需进入新菜单，需要额外做稀疏 MSIX 包并注册 COM 服务器。
//!
//! 安装器/更新器进程的 `current_exe()` 不是 `zephin.exe`，所以路径全部走显式参数的
//! `sync_for`，只有应用内调用 `sync` 时才用当前 exe 推导。

use std::io;
use std::path::Path;

use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

const RESIZE_VERB: &str = "ZephinImageResize";
const RENAME_VERB: &str = "ZephinPowerRename";

const RESIZE_CLSID: &str = "7e5a6c1a-2f0b-4e7b-9a0d-3b9b7e5c4d01";
const RENAME_CLSID: &str = "7e5a6c1a-2f0b-4e7b-9a0d-3b9b7e5c4d02";

/// 把版本号转成文件名安全片段：`0.2.0` → `0_2_0`。
pub fn compact_version(version: &str) -> String {
    version
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// 版本化右键菜单 DLL 文件名：`zephin_ctxmenu_0_2_0.dll`。
/// Explorer 会加载进程内 COM 组件，每次版本独占文件名可避免更新覆盖冲突。
pub fn ctxmenu_dll_filename(version: &str) -> String {
    format!("zephin_ctxmenu_{}.dll", compact_version(version))
}

/// 在指定目录里定位右键菜单 DLL：优先当前版本文件名，兼容旧的无版本文件名。
pub fn ctxmenu_dll_path_in(dir: &Path, version: &str) -> Option<String> {
    let versioned = dir.join(ctxmenu_dll_filename(version));
    if versioned.is_file() {
        return Some(versioned.display().to_string());
    }
    let legacy = dir.join("zephin_ctxmenu.dll");
    if legacy.is_file() {
        return Some(legacy.display().to_string());
    }
    None
}

/// 随 zephin.exe 同目录发布的 COM 处理器 DLL。
fn ctxmenu_dll_path() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    ctxmenu_dll_path_in(dir, env!("CARGO_PKG_VERSION"))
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

/// 按模块启用状态同步右键菜单（应用内使用当前 exe 路径）。
pub fn sync(image_resizer_enabled: bool, power_rename_enabled: bool) {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            tracing::warn!("获取自身路径失败，跳过右键菜单注册: {err}");
            return;
        }
    };
    let dll = ctxmenu_dll_path();
    sync_for(
        &exe,
        dll.as_deref(),
        image_resizer_enabled,
        power_rename_enabled,
    );
}

/// 显式传入目标 exe 与 DLL 路径的右键菜单同步（安装器/更新器复用）。
pub fn sync_for(
    exe: &Path,
    dll: Option<&str>,
    image_resizer_enabled: bool,
    power_rename_enabled: bool,
) {
    let exe = exe.display().to_string();
    if let Some(dll_path) = dll {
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
        tracing::warn!("未找到 zephin_ctxmenu DLL，Windows 11 新右键菜单将不可用（仅经典菜单）");
    }

    if image_resizer_enabled {
        let cmd = format!("\"{exe}\" --verb resize \"%1\"");
        // 新的 Win11 菜单按 * 全部文件类型注册，由 GetState 只对图片显示（与上游一致）
        if let Err(err) = create_verb(
            "*",
            RESIZE_VERB,
            "使用 Zephin tool 调整图像大小",
            &cmd,
            dll.map(|_| RESIZE_CLSID),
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
                dll.map(|_| RENAME_CLSID),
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

/// 卸载时彻底清理两个右键菜单 verb 与 COM 类注册项。
pub fn unregister_all() {
    delete_verb("*", RESIZE_VERB);
    delete_verb(r"SystemFileAssociations\image", RESIZE_VERB);
    delete_verb("*", RENAME_VERB);
    delete_verb("Directory", RENAME_VERB);
    unregister_com_server(RESIZE_CLSID);
    unregister_com_server(RENAME_CLSID);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versioned_dll_filename_is_compact() {
        assert_eq!(compact_version("0.2.0"), "0_2_0");
        assert_eq!(ctxmenu_dll_filename("1.2.3-beta"), "zephin_ctxmenu_1_2_3_beta.dll");
    }
}
