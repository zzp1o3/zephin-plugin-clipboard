"""把编译好的剪贴板插件 exe、音效素材与 package/ 目录打包为内置插件 zip。

共享 OCR worker 不再打进插件包，由宿主共享运行时（shared/runtimes/ocr-worker）
按需下载，旧的同目录 ocr-worker.exe 仍可被兼容读取。
"""
import json
import pathlib
import zipfile

root = pathlib.Path(__file__).resolve().parent
repo = root.parent.parent
exe = repo / "target" / "release" / "zephin-plugin-clipboard.exe"
version = json.loads((root / "package" / "zephin-plugin.json").read_text(encoding="utf-8"))["version"]
out = repo / "assets" / "plugins" / f"clipboard-{version}.zip"
if not exe.is_file():
    raise SystemExit(f"缺少插件可执行文件：{exe}（先运行 cargo build --release -p zephin-plugin-clipboard）")
out.parent.mkdir(parents=True, exist_ok=True)
pkg = root / "package"
assets = root / "assets"
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for path in sorted(pkg.rglob("*")):
        if path.is_file():
            z.write(path, path.relative_to(pkg).as_posix())
    for path in sorted(assets.rglob("*.wav")):
        z.write(path, f"assets/{path.name}")
    z.write(exe, "plugin.exe")
print(out, out.stat().st_size)
