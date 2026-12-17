//! 剪贴板插件 UI 渲染库：宿主 zephin 链接此 crate，把「历史」页内嵌渲染到扩展页。
//!
//! 数据经宿主 `invoke_raw("clip", {method, params})` 拉取；用户操作以
//! `actions: Vec<(method, params)>` 形式交还宿主转发给插件后台 Worker。

pub mod color_parse;
pub mod models;
pub mod panel_ui;
