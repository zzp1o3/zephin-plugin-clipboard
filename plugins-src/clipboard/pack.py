"""把编译好的剪贴板插件 exe（含 OCR worker）与 package/ 目录打包为内置插件 zip。"""
import os
import pathlib
import tempfile
import zipfile

root = pathlib.Path(__file__).resolve().parent
repo = root.parent.parent
exe = repo / "target" / "release" / "zephin-plugin-clipboard.exe"
ocr_worker = repo / "target" / "release" / "zephin-translate-ocr.exe"
out = repo / "assets" / "plugins" / "clipboard-0.1.0.zip"
out.parent.mkdir(parents=True, exist_ok=True)
pkg = root / "package"
assets = root / "assets"
with tempfile.TemporaryDirectory() as tmp:
    tmp = pathlib.Path(tmp)
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for path in sorted(pkg.rglob("*")):
            if path.is_file():
                z.write(path, path.relative_to(pkg).as_posix())
        for path in sorted(assets.rglob("*.wav")):
            z.write(path, f"assets/{path.name}")
        z.write(exe, "plugin.exe")
        if not ocr_worker.is_file():
            # 未单独构建时从 translate 插件安装目录复用
            installed = pathlib.Path(
                pathlib.Path(os.environ.get("LOCALAPPDATA", "")) / "ZephinTool/plugins/com.zephin.translate/0.1.0/ocr-worker.exe"
            )
            if installed.is_file():
                ocr_worker = installed
        if ocr_worker.is_file():
            # OCR worker 与 plugin.exe 同目录（worker_path 定位 ocr-worker.exe）
            z.write(ocr_worker, "ocr-worker.exe")
        else:
            print("warn: OCR worker 缺失，跳过（OCR 功能将不可用）")
print(out, out.stat().st_size)
