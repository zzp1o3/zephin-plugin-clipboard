//! 开机自启：HKCU\Software\Microsoft\Windows\CurrentVersion\Run。

use std::path::Path;

use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "ZephinTool";

pub fn is_enabled() -> bool {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    match hkcu.open_subkey_with_flags(RUN_KEY, KEY_READ) {
        Ok(key) => key.get_value::<String, _>(VALUE_NAME).is_ok(),
        Err(_) => false,
    }
}

/// 为指定 exe 路径写入/移除自启动项（安装器/卸载器使用）。
pub fn set_enabled_for(exe: &Path, enabled: bool) -> std::io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu.create_subkey(RUN_KEY)?;
    if enabled {
        let cmd = format!("\"{}\"", exe.display());
        key.set_value(VALUE_NAME, &cmd)?;
    } else {
        match key.delete_value(VALUE_NAME) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(2) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn set_enabled(enabled: bool) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    set_enabled_for(&exe, enabled)
}
