//! 音效反馈：走 `zephin_core::audio` 的常驻低延迟播放器（waveOut 持续静音流 + 软件混音）。
//!
//! 蓝牙耳机/声卡在空闲后启动音频流有数百毫秒延迟，直接按次播放 0.157s 的短提示音时开头会被吞掉
//! （表现为"单次没声音、快速连按第二下才有声音"）。常驻输出流一直保持热状态，每次复制/粘贴/滚动
//! 请求到达后立即混入下一个音频缓冲，不引入预卷延迟，也不会丢音。
//! 内置音效复用 PowerToys 精简版剪贴板模块的 copy / paste / roll 三个提示音（MIT，见 NOTICE）。

use std::path::Path;

use zephin_core::audio;

const BUILTIN_COPY: &[u8] = include_bytes!("../assets/copy.wav");
const BUILTIN_PASTE: &[u8] = include_bytes!("../assets/paste.wav");
const BUILTIN_ROLL: &[u8] = include_bytes!("../assets/roll.wav");

/// 插件自身通过 SendInput 合成的模拟粘贴按键所带的 dwExtraInfo 标记；
/// 全局粘贴音效监听据此跳过，避免与 Worker 的粘贴音效重复播放。
pub const PASTE_INPUT_MARKER: usize = 0x5A48_4350;

/// 复制采集音效。`custom` 非空时优先使用自定义 wav。
pub fn play_copy(data_dir: &Path, custom: &str) {
    play_named(data_dir, "copy", custom, BUILTIN_COPY);
}

/// 粘贴成功音效。
pub fn play_paste(data_dir: &Path, custom: &str) {
    play_named(data_dir, "paste", custom, BUILTIN_PASTE);
}

/// 滚轮滚动切换音效（面板内调用）。
pub fn play_roll(data_dir: &Path) {
    play_named(data_dir, "roll", "", BUILTIN_ROLL);
}

fn play_named(data_dir: &Path, name: &str, custom: &str, builtin: &[u8]) {
    let base_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let Some(path) = resolve_sound_path(base_dir.as_deref(), data_dir, name, custom, builtin) else {
        return;
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return;
    };
    audio::play_wav_bytes(bytes);
}

/// 解析实际使用的音效文件路径。
/// 优先级：自定义路径 > 插件安装目录 assets/<name>.wav > 内嵌音效兜底（落盘到数据目录）。
pub(crate) fn resolve_sound_path(
    exe_dir: Option<&Path>,
    data_dir: &Path,
    name: &str,
    custom: &str,
    builtin: &[u8],
) -> Option<std::path::PathBuf> {
    if !custom.trim().is_empty() {
        return Some(std::path::PathBuf::from(custom.trim()));
    }
    if let Some(dir) = exe_dir {
        let asset = dir.join("assets").join(format!("{name}.wav"));
        if asset.is_file() {
            return Some(asset);
        }
    }
    ensure_written(data_dir, name, builtin)
}

/// 把内置 wav 写到数据目录（首次启动时落盘一次，之后直接播放）。
fn ensure_written(data_dir: &Path, name: &str, bytes: &[u8]) -> Option<std::path::PathBuf> {
    let dir = data_dir.join("sounds");
    let path = dir.join(format!("{name}.wav"));
    if path.is_file() {
        return Some(path);
    }
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_wavs_are_valid_riff() {
        for bytes in [BUILTIN_COPY, BUILTIN_PASTE, BUILTIN_ROLL] {
            assert_eq!(&bytes[0..4], b"RIFF");
            assert_eq!(&bytes[8..12], b"WAVE");
            let riff_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
            assert_eq!(riff_len, bytes.len() - 8);
        }
    }

    #[test]
    fn prefers_custom_then_installed_assets_then_builtin_fallback() {
        let root = std::env::temp_dir().join(format!("clip_sound_resolve_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let exe_dir = root.join("plugin");
        let assets = exe_dir.join("assets");
        let data_dir = root.join("state");
        std::fs::create_dir_all(&assets).unwrap();
        let installed_copy = assets.join("copy.wav");
        std::fs::write(&installed_copy, BUILTIN_COPY).unwrap();

        // 默认（未配自定义路径）优先插件安装目录的 assets/<name>.wav
        let picked = resolve_sound_path(Some(&exe_dir), &data_dir, "copy", "", BUILTIN_COPY)
            .expect("asset path");
        assert_eq!(picked, installed_copy);

        // 自定义路径优先
        let custom = root.join("custom_copy.wav");
        let picked = resolve_sound_path(Some(&exe_dir), &data_dir, "copy", &custom.to_string_lossy(), BUILTIN_COPY)
            .expect("custom path");
        assert_eq!(picked, custom);

        // 安装目录没有 assets 时回落到内嵌音效写盘
        let picked = resolve_sound_path(Some(&exe_dir), &data_dir, "paste", "", BUILTIN_PASTE)
            .expect("fallback path");
        assert!(picked.starts_with(data_dir.join("sounds")));
        assert_eq!(std::fs::metadata(&picked).unwrap().len() as usize, BUILTIN_PASTE.len());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn writes_builtin_to_data_dir_once() {
        let dir = std::env::temp_dir().join(format!("clip_sound_test_{}", std::process::id()));
        let path = ensure_written(&dir, "copy", BUILTIN_COPY).expect("write");
        assert!(path.is_file());
        assert_eq!(std::fs::metadata(&path).unwrap().len() as usize, BUILTIN_COPY.len());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
