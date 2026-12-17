//! 多实例参数聚合：右键菜单逐文件拉起时，后续实例把路径投进 inbox，由首个实例的对话框统一处理。

use std::path::PathBuf;

use crate::paths;
use crate::single_instance::{NamedEvent, INBOX_EVENT};

pub fn inbox_dir(kind: &str) -> PathBuf {
    paths::inbox_dir().join(kind)
}

/// 投递一条参数（文本），并通知首个实例。
pub fn push(kind: &str, payload: &str) -> std::io::Result<()> {
    let dir = inbox_dir(kind);
    std::fs::create_dir_all(&dir)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = format!("{}-{nanos}.item", std::process::id());
    std::fs::write(dir.join(name), payload)?;
    NamedEvent::signal(INBOX_EVENT);
    Ok(())
}

/// 取出并删除 inbox 中所有条目，按文件名（时间序）排序。
pub fn drain(kind: &str) -> Vec<String> {
    let dir = inbox_dir(kind);
    let mut names: Vec<PathBuf> = match std::fs::read_dir(&dir) {
        Ok(rd) => rd.flatten().map(|e| e.path()).collect(),
        Err(_) => return Vec::new(),
    };
    names.sort();
    let mut out = Vec::new();
    for path in names {
        if let Ok(text) = std::fs::read_to_string(&path) {
            out.push(text);
        }
        let _ = std::fs::remove_file(&path);
    }
    out
}
