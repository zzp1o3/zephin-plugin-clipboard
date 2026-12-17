# 剪贴板（Zephin 插件）

- 插件 ID：`com.zephin.clipboard` · 版本：`0.1.1`
- 从 Zephin 安装：在「插件市场 → 官方插件 / 社区下载」粘贴 `https://github.com/zzp1o3/zephin-plugin-clipboard`，或下载本仓库 Latest Release 的 `zephin-plugin-clipboard-0.1.1-windows-x64.zip` 离线安装。

剪贴板历史与快速取用：文本 / 图片 / 文件记录，热键面板与空格粘贴，支持合并粘贴、贴图、OCR 与音效。

## 数据与依赖

- OCR 模型缓存在 Zephin 共享目录 `%LOCALAPPDATA%\ZephinTool\sharedssets\ocr-models`，首次 OCR 时自动下载并校验 SHA-256。
- 插件自带 `ocr-worker.exe`，不依赖其他插件进程。

MIT
