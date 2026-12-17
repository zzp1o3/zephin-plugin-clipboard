//! 配置文件模型：单一 config.json，serde 默认值 + 原子保存。

use crate::hotkey::HotkeySpec;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub general: GeneralConfig,
    pub modules: ModulesConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GeneralConfig {
    pub theme: ThemeMode,
    pub autostart: bool,
    pub show_tray_icon: bool,
    pub enable_quick_access: bool,
    pub quick_access_shortcut: HotkeySpec,
    /// 快速访问浮层尺寸（逻辑像素）
    pub quick_access_width: f32,
    pub quick_access_height: f32,
    /// 快速访问浮层上次位置（物理屏幕像素 [x, y]）；None 表示默认停在右下角
    pub quick_access_pos: Option<[f32; 2]>,
    /// 快速访问首页卡片顺序（旧字段，保留兼容；新逻辑使用 quick_access_pinned）
    pub quick_access_order: Vec<String>,
    /// 快速访问中展示的工具（有序，包含内置模块与自己固定到首页的扩展工具）；
    /// None 表示尚未配置过，使用默认的 5 个保留模块。
    pub quick_access_pinned: Option<Vec<String>>,
    /// 设置页左侧导航顺序（key = "分组::标签"）
    pub sidebar_order: Vec<String>,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            autostart: false,
            show_tray_icon: true,
            enable_quick_access: true,
            quick_access_shortcut: HotkeySpec::default(),
            quick_access_width: 400.0,
            quick_access_height: 516.0,
            quick_access_pos: None,
            quick_access_order: Vec::new(),
            quick_access_pinned: None,
            sidebar_order: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

impl Default for ThemeMode {
    fn default() -> Self {
        ThemeMode::System
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ModulesConfig {
    pub always_on_top: AlwaysOnTopConfig,
    pub color_picker: ColorPickerConfig,
    pub measure_tool: MeasureToolConfig,
    pub light_switch: LightSwitchConfig,
    pub hosts: HostsConfig,
    pub environment_variables: EnvironmentVariablesConfig,
    pub image_resizer: ImageResizerConfig,
    pub power_rename: PowerRenameConfig,
    pub peek: PeekConfig,
    pub cmd_not_found: CmdNotFoundConfig,
}

impl Default for ModulesConfig {
    fn default() -> Self {
        Self {
            always_on_top: AlwaysOnTopConfig::default(),
            color_picker: ColorPickerConfig::default(),
            measure_tool: MeasureToolConfig::default(),
            light_switch: LightSwitchConfig::default(),
            hosts: HostsConfig::default(),
            environment_variables: EnvironmentVariablesConfig::default(),
            image_resizer: ImageResizerConfig::default(),
            power_rename: PowerRenameConfig::default(),
            peek: PeekConfig::default(),
            cmd_not_found: CmdNotFoundConfig::default(),
        }
    }
}

// ---------- 颜色选择器 ----------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ColorFormat {
    Hex,
    Rgb,
    Hsl,
    Hsv,
    Hwb,
    Cmyk,
    Hsi,
    Xyz,
    Lab,
    Oklab,
    Oklch,
    Vec4,
    Decimal,
    HexInt,
}

impl Default for ColorFormat {
    fn default() -> Self {
        ColorFormat::Hex
    }
}

/// 激活颜色选择器时打开取色覆盖层还是颜色编辑器。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ColorPickerActivation {
    Overlay,
    Editor,
}

impl Default for ColorPickerActivation {
    fn default() -> Self {
        ColorPickerActivation::Overlay
    }
}

/// 取色覆盖层上的鼠标按键动作。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ColorPickerClickAction {
    PickAndClose,
    PickThenEditor,
    Close,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ColorPickerConfig {
    pub enabled: bool,
    pub hotkey: HotkeySpec,
    pub copy_format: ColorFormat,
    pub show_color_name: bool,
    pub activation_action: ColorPickerActivation,
    pub primary_action: ColorPickerClickAction,
    pub middle_action: ColorPickerClickAction,
    pub secondary_action: ColorPickerClickAction,
    pub history_limit: u32,
}

impl Default for ColorPickerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: "Win+Shift+C".parse().unwrap(),
            copy_format: ColorFormat::Hex,
            show_color_name: false,
            activation_action: ColorPickerActivation::Overlay,
            primary_action: ColorPickerClickAction::PickAndClose,
            middle_action: ColorPickerClickAction::PickAndClose,
            secondary_action: ColorPickerClickAction::Close,
            history_limit: 20,
        }
    }
}

// ---------- 屏幕标尺 ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MeasureToolConfig {
    pub enabled: bool,
    pub hotkey: HotkeySpec,
    /// 默认测量模式：0=无 1=框选 2=间距 3=水平间距 4=垂直间距
    pub default_style: u8,
    /// 额外单位：0=仅像素 1=英寸 2=厘米 3=毫米 4=DIP
    pub units: u8,
    /// 边缘检测容差 0..255
    pub pixel_tolerance: u8,
    /// 测量期间持续抓屏
    pub continuous_capture: bool,
    /// 逐通道颜色差异
    pub per_channel_edge_detection: bool,
    /// 在十字线端点绘制短脚
    pub draw_feet_on_cross: bool,
    /// 测量线颜色 #RRGGBB
    pub cross_color: String,
}

impl Default for MeasureToolConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: "Win+Ctrl+Shift+M".parse().unwrap(),
            default_style: 0,
            units: 0,
            pixel_tolerance: 30,
            continuous_capture: false,
            per_channel_edge_detection: false,
            draw_feet_on_cross: true,
            cross_color: "#FF4500".into(),
        }
    }
}

// ---------- 置顶 ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AlwaysOnTopConfig {
    pub enabled: bool,
    pub hotkey: HotkeySpec,
    pub opacity_increase: HotkeySpec,
    pub opacity_decrease: HotkeySpec,
    /// 每次调整的透明度百分比步进（5..=50）
    pub opacity_step: u8,
    /// 固定/取消固定时播放系统音效
    pub sound_enabled: bool,
    /// 为固定窗口显示边框
    pub frame_enabled: bool,
    /// 边框厚度（逻辑像素，1..=30）
    pub frame_thickness: u32,
    /// 自定义边框颜色 #RRGGBB
    pub frame_color: String,
    /// 边框不透明度 0..=100
    pub frame_opacity: u8,
    /// 使用 Windows 系统强调色（而非自定颜色）
    pub frame_accent_color: bool,
    /// 圆角边框
    pub round_corners_enabled: bool,
    /// 游戏模式（全屏 D3D）下禁用置顶
    pub block_in_game_mode: bool,
    /// 在窗口系统菜单（右键标题栏 / Alt+Space）显示置顶/取消置顶
    pub show_in_system_menu: bool,
    /// 排除的应用（每行一个进程名/路径/窗口标题包含）
    pub excluded_apps: String,
}

impl Default for AlwaysOnTopConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: "Win+Ctrl+T".parse().unwrap(),
            opacity_increase: "Win+Ctrl+Plus".parse().unwrap(),
            opacity_decrease: "Win+Ctrl+Minus".parse().unwrap(),
            opacity_step: 10,
            sound_enabled: true,
            frame_enabled: true,
            frame_thickness: 4,
            frame_color: "#00ADEF".into(),
            frame_opacity: 100,
            frame_accent_color: true,
            round_corners_enabled: true,
            block_in_game_mode: true,
            show_in_system_menu: true,
            excluded_apps: String::new(),
        }
    }
}

// ---------- Light Switch ----------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ScheduleMode {
    Off,
    FixedHours,
    SunsetToSunrise,
    FollowNightLight,
}

impl Default for ScheduleMode {
    fn default() -> Self {
        ScheduleMode::Off
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LightSwitchConfig {
    pub enabled: bool,
    pub hotkey: HotkeySpec,
    pub schedule: ScheduleMode,
    /// 切换为浅色主题的时间，HH:MM（日出模式会写回计算出的日出时间）
    pub light_time: String,
    /// 切换为深色主题的时间，HH:MM（日落模式会写回计算出的日落时间）
    pub dark_time: String,
    /// 应用深色到系统界面（任务栏/开始菜单等）
    pub change_system: bool,
    /// 应用深色到应用
    pub change_apps: bool,
    /// 日出偏移（分钟，正数表示推迟切换为浅色）
    pub sunrise_offset: i32,
    /// 日落偏移（分钟，正数表示推迟切换为深色）
    pub sunset_offset: i32,
    pub latitude: f64,
    pub longitude: f64,
}

impl Default for LightSwitchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hotkey: "Win+Ctrl+Shift+D".parse().unwrap(),
            schedule: ScheduleMode::Off,
            light_time: "07:00".into(),
            dark_time: "19:00".into(),
            change_system: true,
            change_apps: true,
            sunrise_offset: 0,
            sunset_offset: 0,
            latitude: 0.0,
            longitude: 0.0,
        }
    }
}

// ---------- Hosts ----------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HostsAdditionalPosition {
    Top,
    Bottom,
}

impl Default for HostsAdditionalPosition {
    fn default() -> Self {
        HostsAdditionalPosition::Top
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HostsEncoding {
    Utf8,
    Utf8Bom,
}

impl Default for HostsEncoding {
    fn default() -> Self {
        HostsEncoding::Utf8
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HostsBackupCleanup {
    Never,
    Count,
    Age,
}

impl Default for HostsBackupCleanup {
    fn default() -> Self {
        HostsBackupCleanup::Age
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HostsConfig {
    pub enabled: bool,
    /// 保存前自动备份 hosts（沿用旧字段名，保持配置兼容）
    pub backup: bool,
    /// 打开编辑器时先显示警告
    pub show_startup_warning: bool,
    /// 把 127.0.0.1 / ::1 等回环地址也视为重复项
    pub loopback_duplicates: bool,
    /// 无法解析的额外内容（文件头注释等）写回时放在顶部还是底部
    pub additional_position: HostsAdditionalPosition,
    /// 写回编码
    pub encoding: HostsEncoding,
    /// 启用行是否不加两个前导空格（默认与 "# " 对齐）
    pub no_leading_spaces: bool,
    /// 备份目录；留空使用应用配置目录下的 backups
    pub backup_dir: String,
    /// 自动清理备份策略
    pub backup_cleanup: HostsBackupCleanup,
    /// Age 模式保留天数
    pub backup_days: u32,
    /// 保留的最新备份数量（Count / Age 模式的保底数量）
    pub backup_count: u32,
}

impl Default for HostsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            backup: true,
            show_startup_warning: true,
            loopback_duplicates: false,
            additional_position: HostsAdditionalPosition::Top,
            encoding: HostsEncoding::Utf8,
            no_leading_spaces: false,
            backup_dir: String::new(),
            backup_cleanup: HostsBackupCleanup::Age,
            backup_days: 15,
            backup_count: 5,
        }
    }
}

// ---------- 环境变量 ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EnvironmentVariablesConfig {
    pub enabled: bool,
}

impl Default for EnvironmentVariablesConfig {
    fn default() -> Self {
        Self { enabled: false }
    }
}

// ---------- 图像大小调整器 ----------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ResizeFit {
    Fit,
    Fill,
    Stretch,
}

impl Default for ResizeFit {
    fn default() -> Self {
        ResizeFit::Fit
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ResizeUnit {
    Pixel,
    Percent,
    Inch,
    Centimeter,
}

impl Default for ResizeUnit {
    fn default() -> Self {
        ResizeUnit::Pixel
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ResizePreset {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fit: ResizeFit,
    pub unit: ResizeUnit,
}

impl Default for ResizePreset {
    fn default() -> Self {
        Self {
            name: "自定义".into(),
            width: 800,
            height: 600,
            fit: ResizeFit::Fit,
            unit: ResizeUnit::Pixel,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ImageResizerConfig {
    pub enabled: bool,
    pub presets: Vec<ResizePreset>,
    pub jpeg_quality: u8,
    /// 只缩小，不放大
    pub shrink_only: bool,
    /// 替换原文件
    pub replace_original: bool,
    /// 忽略 EXIF 方向（关闭则按 EXIF 自动旋转）
    pub ignore_orientation: bool,
    /// 移除元数据（关闭则尽量保留 EXIF/ICC 等）
    pub remove_metadata: bool,
    /// 保留原文件修改时间
    pub keep_date_modified: bool,
    /// 输出文件名模板：%1 原文件名 %2 尺寸名 %3 宽 %4 高 %5 原宽 %6 原高
    pub file_name_template: String,
}

impl Default for ImageResizerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            presets: vec![
                ResizePreset { name: "Small".into(), width: 854, height: 480, fit: ResizeFit::Fit, unit: ResizeUnit::Pixel },
                ResizePreset { name: "Medium".into(), width: 1366, height: 768, fit: ResizeFit::Fit, unit: ResizeUnit::Pixel },
                ResizePreset { name: "Large".into(), width: 1920, height: 1080, fit: ResizeFit::Fit, unit: ResizeUnit::Pixel },
                ResizePreset { name: "Phone".into(), width: 320, height: 568, fit: ResizeFit::Fit, unit: ResizeUnit::Pixel },
            ],
            jpeg_quality: 90,
            shrink_only: false,
            replace_original: false,
            ignore_orientation: true,
            remove_metadata: false,
            keep_date_modified: false,
            file_name_template: "%1 (%2)".into(),
        }
    }
}

// ---------- PowerRename ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PowerRenameConfig {
    pub enabled: bool,
    pub context_menu: bool,
}

impl Default for PowerRenameConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            context_menu: true,
        }
    }
}

// ---------- Peek ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PeekConfig {
    pub enabled: bool,
    pub hotkey: HotkeySpec,
    pub always_on_top: bool,
    pub show_taskbar_icon: bool,
    pub close_after_losing_focus: bool,
    pub confirm_file_delete: bool,
    pub show_file_preview_tooltip: bool,
    pub source_code_wrap_text: bool,
    /// 预览字体大小 2..=100
    pub font_size: u32,
    pub sticky_scroll: bool,
}

impl Default for PeekConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: "Ctrl+Space".parse().unwrap(),
            always_on_top: false,
            show_taskbar_icon: true,
            close_after_losing_focus: false,
            confirm_file_delete: true,
            show_file_preview_tooltip: true,
            source_code_wrap_text: false,
            font_size: 14,
            sticky_scroll: true,
        }
    }
}

// ---------- Command Not Found ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CmdNotFoundConfig {
    pub enabled: bool,
}

impl Default for CmdNotFoundConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl Config {
    pub fn load_from(path: &PathBuf) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse_or_recover(&text, path),
            Err(_) => Config::default(),
        }
    }

    /// 逐段容错解析：先尝试完整解析；失败时把原始内容备份到 `.bak`，
    /// 再把 JSON 解析为 Value，按 general 与各模块块分别解析，只把失败的那一块回落默认值。
    fn parse_or_recover(text: &str, path: &PathBuf) -> Self {
        match serde_json::from_str::<Config>(text) {
            Ok(cfg) => cfg,
            Err(err) => {
                tracing::warn!("配置完整解析失败，尝试逐段恢复: {err}");
                Self::backup_broken_config(text, path);
                let Ok(root) = serde_json::from_str::<serde_json::Value>(text) else {
                    tracing::warn!("配置 JSON 语法损坏，全部使用默认值");
                    return Config::default();
                };
                Self::recover_from_value(&root)
            }
        }
    }

    /// 把解析失败的原始配置原文备份到 `<path>.bak`（如 config.json.bak）。
    fn backup_broken_config(text: &str, path: &PathBuf) {
        let backup = path.with_extension("json.bak");
        match std::fs::write(&backup, text) {
            Ok(()) => tracing::warn!("已把原始配置备份到 {}", backup.display()),
            Err(err) => tracing::warn!("备份原始配置到 {} 失败: {err}", backup.display()),
        }
    }

    /// 从通用的 JSON Value 逐块恢复配置，解析失败的块回落默认值。
    fn recover_from_value(root: &serde_json::Value) -> Self {
        let mut cfg = Config::default();
        if let Some(general) = root.get("general") {
            match serde_json::from_value::<GeneralConfig>(general.clone()) {
                Ok(v) => cfg.general = v,
                Err(err) => tracing::warn!("general 配置块解析失败，使用默认值: {err}"),
            }
        }
        let Some(modules) = root.get("modules").and_then(|v| v.as_object()) else {
            // modules 缺失或不是对象：保留默认模块配置
            return cfg;
        };
        macro_rules! recover_module {
            ($key:literal, $field:ident, $ty:ty) => {
                if let Some(value) = modules.get($key) {
                    match serde_json::from_value::<$ty>(value.clone()) {
                        Ok(v) => cfg.modules.$field = v,
                        Err(err) => {
                            tracing::warn!("modules.{} 配置块解析失败，使用默认值: {err}", $key)
                        }
                    }
                }
            };
        }
        recover_module!("always_on_top", always_on_top, AlwaysOnTopConfig);
        recover_module!("color_picker", color_picker, ColorPickerConfig);
        recover_module!("measure_tool", measure_tool, MeasureToolConfig);
        recover_module!("light_switch", light_switch, LightSwitchConfig);
        recover_module!("hosts", hosts, HostsConfig);
        recover_module!("environment_variables", environment_variables, EnvironmentVariablesConfig);
        recover_module!("image_resizer", image_resizer, ImageResizerConfig);
        recover_module!("power_rename", power_rename, PowerRenameConfig);
        recover_module!("peek", peek, PeekConfig);
        recover_module!("cmd_not_found", cmd_not_found, CmdNotFoundConfig);
        cfg
    }

    pub fn load() -> Self {
        Self::load_from(&crate::paths::config_file())
    }

    pub fn save_to(&self, path: &PathBuf) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&crate::paths::config_file())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_roundtrip() {
        let cfg = Config::default();
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg, back);
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let cfg: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg, Config::default());
        assert_eq!(cfg.modules.color_picker.hotkey.to_string(), "Win+Shift+C");
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("zephin-core-test-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut cfg = Config::default();
        cfg.modules.color_picker.copy_format = ColorFormat::Rgb;
        cfg.general.theme = ThemeMode::Dark;
        cfg.save_to(&path).unwrap();
        let loaded = Config::load_from(&path);
        assert_eq!(cfg, loaded);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_enabled_states_match_upstream() {
        let m = ModulesConfig::default();
        assert!(m.always_on_top.enabled);
        assert!(m.color_picker.enabled);
        assert!(m.measure_tool.enabled);
        assert!(m.image_resizer.enabled);
        assert!(m.power_rename.enabled);
        assert!(m.peek.enabled);
        assert!(m.cmd_not_found.enabled);
        assert!(!m.light_switch.enabled);
        assert!(!m.hosts.enabled);
        assert!(!m.environment_variables.enabled);
    }

    #[test]
    fn bad_hotkey_only_resets_its_module_block() {
        let dir = std::env::temp_dir().join(format!("zephin-core-partial-{}", std::process::id()));
        let path = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();
        let text = r#"{
            "general": { "theme": "dark", "quick_access_shortcut": "Ctrl+Alt+Q" },
            "modules": {
                "color_picker": { "enabled": false, "hotkey": "Win+NotAKey" },
                "always_on_top": { "enabled": false, "hotkey": "Win+Alt+T" }
            }
        }"#;
        std::fs::write(&path, text).unwrap();

        let loaded = Config::load_from(&path);
        // general 有效字段保留
        assert_eq!(loaded.general.theme, ThemeMode::Dark);
        assert_eq!(loaded.general.quick_access_shortcut.to_string(), "Ctrl+Alt+Q");
        // 坏热键所在的模块整块回落默认值
        assert_eq!(loaded.modules.color_picker, ColorPickerConfig::default());
        // 其他有效模块保留
        assert!(!loaded.modules.always_on_top.enabled);
        assert_eq!(loaded.modules.always_on_top.hotkey.to_string(), "Win+Alt+T");
        // 原始配置已备份
        let backup = path.with_extension("json.bak");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), text);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_json_syntax_defaults_and_backs_up() {
        let dir = std::env::temp_dir().join(format!("zephin-core-syntax-{}", std::process::id()));
        let path = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();
        let text = "{ not valid json";
        std::fs::write(&path, text).unwrap();

        let loaded = Config::load_from(&path);
        assert_eq!(loaded, Config::default());
        let backup = path.with_extension("json.bak");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), text);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
