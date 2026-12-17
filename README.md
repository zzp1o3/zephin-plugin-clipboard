# 剪贴板（Zephin 插件）

- 插件 ID：`com.zephin.clipboard` · 版本：`0.1.0`
- 从 Zephin 安装：在「插件市场 → 社区下载」粘贴 `https://github.com/zzp1o3/zephin-plugin-clipboard`，或下载本仓库 Latest Release 的 `zephin-plugin-clipboard-0.1.0-windows-x64.zip` 离线安装。

Zephin Tool 的剪贴板历史与快捷取用插件：

- 记录文本 / 图片 / 文件 / 富文本历史，支持搜索、收藏、分组、合并粘贴与历史分页。
- 全局热键呼出扇形快捷面板（`Alt+C`），滚轮切换、空格/回车粘贴，支持图片预览、文件预览、颜色代码预览（HEX/RGB/HSL/HSV/HWB/CMYK）、代码/表格/链接预览。
- 支持贴图窗口、OCR 识别、复制/粘贴/滚动提示音（自适应蓝牙/声卡冷启动的常驻低延迟音频引擎）。
- 数据存储在 `%LOCALAPPDATA%\ZephinTool\plugin-state\clipboard\`（SQLite 历史库与图片文件）。
- 设置存储由宿主管理：`%LOCALAPPDATA%\ZephinTool\plugin-state\com.zephin.clipboard.json`。

## 插件规范

- 清单：`../zephin-plugin.json`（`api_version: 1`）
- 协议：stdin/stdout JSON Lines（JSON-RPC 2.0）
- 入口：`plugin.exe`（打包时由 `zephin-plugin-clipboard` 编译产物提供）

MIT
