//! 应用数据目录：独立于现有 PowerToys，使用 %LOCALAPPDATA%\ZephinTool。

use std::path::PathBuf;

pub const APP_NAME: &str = "ZephinTool";

pub fn config_dir() -> PathBuf {
    // 测试/便携场景可用 ZEPHIN_CONFIG_DIR 覆盖配置目录
    if let Some(dir) = std::env::var_os("ZEPHIN_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    match std::env::var_os("LOCALAPPDATA") {
        Some(local) => PathBuf::from(local).join(APP_NAME),
        None => std::env::temp_dir().join(APP_NAME),
    }
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.json")
}

pub fn log_dir() -> PathBuf {
    config_dir().join("logs")
}

/// 插件之间共享的资源目录（目前存放共享 OCR 模型）：`<config_dir>/shared`。
pub fn shared_dir() -> PathBuf {
    config_dir().join("shared")
}

pub fn tmp_dir() -> PathBuf {
    config_dir().join("tmp")
}

pub fn backup_dir() -> PathBuf {
    config_dir().join("backups")
}

pub fn inbox_dir() -> PathBuf {
    config_dir().join("inbox")
}

pub fn ensure_dirs() {
    let _ = std::fs::create_dir_all(config_dir());
    let _ = std::fs::create_dir_all(tmp_dir());
}
