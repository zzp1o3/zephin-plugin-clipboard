//! 宿主共享的 OCR 模型资源：模型清单、下载、SHA-256 校验与旧目录兼容迁移。
//!
//! 共享模型目录约定为 `<shared_dir>/assets/ocr-models/<preset>`（preset: small / tiny）。
//! 旧版本把模型放在 `<data_dir>/translate/models/<preset>`，这里保留只读回退与
//! best-effort 迁移，避免升级后重复下载或读取失败。

use std::ffi::c_void;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_OPTION_CONNECT_TIMEOUT, WINHTTP_OPTION_IGNORE_CERT_REVOCATION_OFFLINE,
    WINHTTP_OPTION_RECEIVE_TIMEOUT, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS, WINHTTP_OPTION_SEND_TIMEOUT, WINHTTP_QUERY_CONTENT_LENGTH,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::core::PCWSTR;

/// 单个模型文件的清单条目。
#[derive(Debug, Clone, Copy)]
pub struct ModelFile {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub url: &'static str,
}

const TINY_FILES: &[ModelFile] = &[
    ModelFile {
        name: "PP-OCRv6_det_tiny.onnx",
        size: 1_829_618,
        sha256: "f42c0fbd294d95eac1a550e131b277dac97462c8025fa4b6c3cec1b7894bd3d5",
        url: "https://www.modelscope.cn/models/mgchao/SnowShotOCR/resolve/master/PP-OCRv6/tiny/PP-OCRv6_det_tiny.onnx",
    },
    ModelFile {
        name: "PP-OCRv6_rec_tiny.onnx",
        size: 4_489_813,
        sha256: "e16e242de5937ad92609223f19bc2aff3727ee40b095f996907c24749bad251b",
        url: "https://www.modelscope.cn/models/mgchao/SnowShotOCR/resolve/master/PP-OCRv6/tiny/PP-OCRv6_rec_tiny.onnx",
    },
    ModelFile {
        name: "ppocrv6_tiny_dict.txt",
        size: 27_156,
        sha256: "c5cbe34ef40c29c4df07ed012bf96569cb69a2d2a01a07027e9f13cb832bd9cd",
        url: "https://www.modelscope.cn/models/mgchao/SnowShotOCR/resolve/master/PP-OCRv6/tiny/ppocrv6_tiny_dict.txt",
    },
];

const SMALL_FILES: &[ModelFile] = &[
    ModelFile {
        name: "PP-OCRv6_det_small.onnx",
        size: 9_929_594,
        sha256: "090f04abcd9d9a7498bc4ebf677e4cb9bdce1fe4197ddb7e529f1ef44e1ff94f",
        url: "https://www.modelscope.cn/models/mgchao/SnowShotOCR/resolve/master/PP-OCRv6/small/PP-OCRv6_det_small.onnx",
    },
    ModelFile {
        name: "PP-OCRv6_rec_small.onnx",
        size: 21_234_383,
        sha256: "6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884",
        url: "https://www.modelscope.cn/models/mgchao/SnowShotOCR/resolve/master/PP-OCRv6/small/PP-OCRv6_rec_small.onnx",
    },
    ModelFile {
        name: "ppocrv6_dict.txt",
        size: 74_947,
        sha256: "b5f2bfe2bdd9448429e3e82b51c789775d9b42f2403d082b00662eb77e401c5d",
        url: "https://www.modelscope.cn/models/mgchao/SnowShotOCR/resolve/master/PP-OCRv6/small/ppocrv6_dict.txt",
    },
];

/// 归一化 preset：未知值沿用旧行为回落到 small。
fn preset_key(preset: &str) -> &'static str {
    match preset {
        "tiny" => "tiny",
        _ => "small",
    }
}

pub fn model_files(preset: &str) -> &'static [ModelFile] {
    match preset_key(preset) {
        "tiny" => TINY_FILES,
        _ => SMALL_FILES,
    }
}

pub fn model_label(preset: &str) -> &'static str {
    match preset_key(preset) {
        "tiny" => "PP-OCRv6 Tiny（约 6 MB）",
        _ => "PP-OCRv6 Small（约 31 MB）",
    }
}

/// 共享 OCR 模型目录：`<shared_dir>/assets/ocr-models/<preset>`。
pub fn model_dir(shared_dir: &Path, preset: &str) -> PathBuf {
    shared_dir
        .join("assets")
        .join("ocr-models")
        .join(preset_key(preset))
}

// ───────────────────────────── 独立 OCR worker 资产

/// 独立 OCR worker 文件名（GitHub Release 资产）。
const OCR_WORKER_FILE_NAME: &str = "ocr-worker.exe";
const OCR_WORKER_URL: &str =
    "https://github.com/zzp1o3/zephin-plugin-translate/releases/download/v0.1.1/ocr-worker.exe";
const OCR_WORKER_SHA256: &str =
    "0dd7634d3065182559162ac63c349f127b9ff6394141a2d60e4df72ef534d66a";
const OCR_WORKER_SIZE: u64 = 13_079_552;
/// 开发/调试时可覆盖 worker 路径的环境变量。
const OCR_WORKER_ENV: &str = "ZEPHIN_TRANSLATE_OCR_WORKER";
/// 同一 worker 资产的并发下载互斥体名。
const OCR_WORKER_LOCK: &str = "Local\\ZephinOcrWorkerLock";

/// 共享 OCR worker 运行时目录：`<shared_dir>/runtimes/ocr-worker`。
pub fn worker_dir(shared_dir: &Path) -> PathBuf {
    shared_dir.join("runtimes").join("ocr-worker")
}

/// 查找已存在的 OCR worker，顺序：共享目录 → 环境变量覆盖 → 各插件旧目录（install_dir）。
pub fn find_worker(shared_dir: &Path, legacy_dirs: &[&Path]) -> Option<PathBuf> {
    let shared = worker_dir(shared_dir).join(OCR_WORKER_FILE_NAME);
    if shared.is_file() {
        return Some(shared);
    }
    if let Ok(path) = std::env::var(OCR_WORKER_ENV) {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    for dir in legacy_dirs {
        let candidate = dir.join(OCR_WORKER_FILE_NAME);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// 确保 OCR worker 可用：缺失时从 GitHub Release 下载、校验 SHA-256 与大小后原子落盘到共享目录。
/// `progress(阶段文本, 已完成, 总量)`；失败会清理临时文件。
pub fn ensure_worker<F: FnMut(&str, u64, u64)>(
    shared_dir: &Path,
    legacy_dirs: &[&Path],
    mut progress: F,
) -> Result<PathBuf, String> {
    if let Some(path) = find_worker(shared_dir, legacy_dirs) {
        return Ok(path);
    }
    let dest = worker_dir(shared_dir).join(OCR_WORKER_FILE_NAME);
    let parent = dest
        .parent()
        .ok_or_else(|| "无效的 OCR worker 路径".to_string())?;
    std::fs::create_dir_all(parent).map_err(|e| format!("创建 OCR worker 目录失败：{e}"))?;
    // 同一 worker 的并发下载串行化；即使拿锁超时，唯一临时文件 + 校验后 rename 也不会互相踩坏
    let _guard = NamedMutex::acquire(OCR_WORKER_LOCK, 300_000);
    if _guard.is_none() {
        eprintln!("获取 OCR worker 下载锁超时，继续使用唯一临时文件下载");
    }
    // 拿到锁后重查一次：可能其它进程刚刚下载完成
    if let Some(path) = find_worker(shared_dir, legacy_dirs) {
        return Ok(path);
    }
    // 共享目录里已有校验一致的成品则直接复用
    if file_matches_expected(&dest, OCR_WORKER_SIZE, OCR_WORKER_SHA256) {
        progress(OCR_WORKER_FILE_NAME, OCR_WORKER_SIZE, OCR_WORKER_SIZE);
        return Ok(dest);
    }
    let stage = format!("下载 {OCR_WORKER_FILE_NAME}");
    progress(&stage, 0, OCR_WORKER_SIZE);
    let (temp_path, _) = download_to_temp(
        OCR_WORKER_URL,
        &dest,
        |done, total| {
            let total = if total > 0 { total } else { OCR_WORKER_SIZE };
            progress(&stage, done.min(total), total);
        },
        60_000,
        OCR_WORKER_SIZE,
    )?;
    commit_verified_file(
        &temp_path,
        &dest,
        OCR_WORKER_FILE_NAME,
        OCR_WORKER_SIZE,
        OCR_WORKER_SHA256,
    )?;
    let done_stage = format!("已校验 {OCR_WORKER_FILE_NAME}");
    progress(&done_stage, OCR_WORKER_SIZE, OCR_WORKER_SIZE);
    Ok(dest)
}

/// 强制校验共享目录中的 OCR worker：缺失或大小/SHA-256 不匹配时下载并校验后原子落盘。
/// 与 `ensure_worker` 不同，不会因为旧插件目录或环境变量里有 worker 就短路。
pub fn ensure_worker_verified<F: FnMut(&str, u64, u64)>(
    shared_dir: &Path,
    mut progress: F,
) -> Result<PathBuf, String> {
    let dest = worker_dir(shared_dir).join(OCR_WORKER_FILE_NAME);
    if file_matches_expected(&dest, OCR_WORKER_SIZE, OCR_WORKER_SHA256) {
        progress(OCR_WORKER_FILE_NAME, OCR_WORKER_SIZE, OCR_WORKER_SIZE);
        return Ok(dest);
    }
    let parent = dest
        .parent()
        .ok_or_else(|| "无效的 OCR worker 路径".to_string())?;
    std::fs::create_dir_all(parent).map_err(|e| format!("创建 OCR worker 目录失败：{e}"))?;
    let _guard = NamedMutex::acquire(OCR_WORKER_LOCK, 300_000);
    if _guard.is_none() {
        eprintln!("获取 OCR worker 下载锁超时，继续使用唯一临时文件下载");
    }
    if file_matches_expected(&dest, OCR_WORKER_SIZE, OCR_WORKER_SHA256) {
        progress(OCR_WORKER_FILE_NAME, OCR_WORKER_SIZE, OCR_WORKER_SIZE);
        return Ok(dest);
    }
    let stage = format!("下载 {OCR_WORKER_FILE_NAME}");
    progress(&stage, 0, OCR_WORKER_SIZE);
    let (temp_path, _) = download_to_temp(
        OCR_WORKER_URL,
        &dest,
        |done, total| {
            let total = if total > 0 { total } else { OCR_WORKER_SIZE };
            progress(&stage, done.min(total), total);
        },
        60_000,
        OCR_WORKER_SIZE,
    )?;
    commit_verified_file(
        &temp_path,
        &dest,
        OCR_WORKER_FILE_NAME,
        OCR_WORKER_SIZE,
        OCR_WORKER_SHA256,
    )?;
    let done_stage = format!("已校验 {OCR_WORKER_FILE_NAME}");
    progress(&done_stage, OCR_WORKER_SIZE, OCR_WORKER_SIZE);
    Ok(dest)
}

/// 给定模型目录推导三个文件路径。
fn paths_in_dir(dir: &Path, preset: &str) -> ModelPaths {
    let files = model_files(preset);
    ModelPaths {
        dir: dir.to_path_buf(),
        det: dir.join(files[0].name),
        rec: dir.join(files[1].name),
        dict: dir.join(files[2].name),
    }
}

/// 解析后的 OCR 模型路径集合。
#[derive(Debug, Clone)]
pub struct ModelPaths {
    pub dir: PathBuf,
    pub det: PathBuf,
    pub rec: PathBuf,
    pub dict: PathBuf,
}

impl ModelPaths {
    /// 三个模型文件是否都存在。
    fn all_present(&self) -> bool {
        self.det.is_file() && self.rec.is_file() && self.dict.is_file()
    }
}

/// 旧版本模型目录：`<data_dir>/translate/models/<preset>`。
fn legacy_model_dir(legacy_data_dir: &Path, preset: &str) -> PathBuf {
    legacy_data_dir
        .join("translate")
        .join("models")
        .join(preset_key(preset))
}

/// 查找已就绪的 OCR 模型：优先新共享目录；不存在时回退旧 translate 模型目录，
/// 并 best-effort 复制迁移到共享目录（迁移失败不影响读取旧目录）。
pub fn find_ready(
    shared_dir: &Path,
    legacy_data_dir: Option<&Path>,
    preset: &str,
) -> Option<ModelPaths> {
    let shared = paths_in_dir(&model_dir(shared_dir, preset), preset);
    if shared.all_present() {
        return Some(shared);
    }
    let legacy_root = legacy_data_dir?;
    let legacy = paths_in_dir(&legacy_model_dir(legacy_root, preset), preset);
    if !legacy.all_present() {
        return None;
    }
    migrate_best_effort(&legacy, &shared, preset);
    Some(legacy)
}

/// 把旧目录里尺寸与清单一致的模型文件尝试复制到共享目录；
/// 任何失败都静默忽略（读取方仍可使用旧目录），临时文件失败时清理。
fn migrate_best_effort(legacy: &ModelPaths, shared: &ModelPaths, preset: &str) {
    if std::fs::create_dir_all(&shared.dir).is_err() {
        return;
    }
    for file in model_files(preset) {
        let src = legacy.dir.join(file.name);
        let dest = shared.dir.join(file.name);
        if dest.is_file() {
            continue;
        }
        // 只迁移尺寸与清单一致的成品，避免把残缺/损坏文件带进共享目录
        let src_ok = std::fs::metadata(&src)
            .map(|m| m.len() == file.size)
            .unwrap_or(false);
        if !src_ok {
            continue;
        }
        let temp = unique_temp_path_for(&dest, "migrate");
        let copied = std::fs::copy(&src, &temp).is_ok();
        if !copied || rename_replace(&temp, &dest).is_err() {
            let _ = std::fs::remove_file(&temp);
        }
    }
}

// ───────────────────────────── 普通文件辅助

static UNIQUE_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{}-{}", std::process::id(), nanos, seq)
}

fn unique_temp_path_for(path: &Path, ext: &str) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    parent.join(format!("{name}.{}.{ext}", unique_token()))
}

/// 带短暂重试的原子替换 rename（目标被短暂占用时 Windows 会失败）。
fn rename_replace(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..5 {
        match std::fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_err = Some(err);
                if attempt < 4 {
                    std::thread::sleep(Duration::from_millis(12));
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("rename failed")))
}

/// 命名互斥体守卫：用于同一 preset 的并发下载串行化；进程异常退出系统会自动释放。
struct NamedMutex {
    handle: HANDLE,
    owned: bool,
}

impl NamedMutex {
    fn acquire(name: &str, timeout_ms: u32) -> Option<Self> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())).ok()? };
        let wait = unsafe { WaitForSingleObject(handle, timeout_ms) };
        // WAIT_OBJECT_0 = 0；WAIT_ABANDONED = 0x80（上一个持有者已退出）同样视为拿到锁
        if wait.0 == 0 || wait.0 == 0x80 {
            Some(Self {
                handle,
                owned: true,
            })
        } else {
            unsafe {
                let _ = CloseHandle(handle);
            }
            None
        }
    }
}

impl Drop for NamedMutex {
    fn drop(&mut self) {
        if self.owned {
            unsafe {
                let _ = ReleaseMutex(self.handle);
                let _ = CloseHandle(self.handle);
            }
        } else if !self.handle.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

// ───────────────────────────── SHA-256

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
    0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
    0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
    0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
    0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
    0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
    0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
    0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finish(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);
        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn finish_hex(self) -> String {
        let digest = self.finish();
        let mut out = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(out, "{b:02x}");
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finish_hex())
}

// ───────────────────────────── WinHTTP 下载

struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(url: &str) -> Result<ParsedUrl, String> {
    let url = url.trim();
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| format!("接口地址格式不正确：{url}"))?;
    let https = match scheme.to_ascii_lowercase().as_str() {
        "https" => true,
        "http" => false,
        _ => return Err(format!("不支持的协议：{scheme}")),
    };
    if rest.contains('@') {
        return Err("接口地址不支持用户名/密码".into());
    }
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err("接口地址缺少主机名".into());
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let (host, after) = stripped
            .split_once(']')
            .ok_or_else(|| "IPv6 地址格式不正确".to_string())?;
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>().map_err(|_| "端口格式不正确".to_string())?
        } else if https {
            443
        } else {
            80
        };
        (host.to_string(), port)
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        let port = port
            .parse::<u16>()
            .map_err(|_| format!("端口格式不正确：{port}"))?;
        (host.to_string(), port)
    } else {
        (
            authority.to_string(),
            if https { 443 } else { 80 },
        )
    };
    if host.is_empty() {
        return Err("接口地址缺少主机名".into());
    }
    let path = if path.is_empty() {
        "/".to_string()
    } else {
        path.to_string()
    };
    Ok(ParsedUrl {
        https,
        host,
        port,
        path,
    })
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_err(prefix: &str) -> String {
    let code = unsafe { GetLastError().0 };
    format!("{prefix}（WinHTTP 错误 {code}）")
}

struct Handles {
    session: *mut c_void,
    connect: Option<*mut c_void>,
    request: Option<*mut c_void>,
}

impl Drop for Handles {
    fn drop(&mut self) {
        unsafe {
            if let Some(req) = self.request.take() {
                let _ = WinHttpCloseHandle(req);
            }
            if let Some(conn) = self.connect.take() {
                let _ = WinHttpCloseHandle(conn);
            }
            if !self.session.is_null() {
                let _ = WinHttpCloseHandle(self.session);
            }
        }
    }
}

fn open_session(agent: &str, timeout_ms: u32) -> Result<*mut c_void, String> {
    let agent_w = wide(agent);
    let mut session = unsafe {
        WinHttpOpen(
            PCWSTR(agent_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if session.is_null() {
        session = unsafe {
            WinHttpOpen(
                PCWSTR(agent_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
    }
    if session.is_null() {
        return Err(last_err("初始化网络会话失败"));
    }
    unsafe {
        let t = timeout_ms.min(i32::MAX as u32) as i32;
        let _ = WinHttpSetTimeouts(session, t, t, t, t);
        // 离线环境下 CRL 吊销检查不可达时不阻断 HTTPS（下载仍会校验 SHA-256）
        let ignore_revocation: u32 = 1;
        let _ = WinHttpSetOption(
            Some(session),
            WINHTTP_OPTION_IGNORE_CERT_REVOCATION_OFFLINE,
            Some(&ignore_revocation.to_le_bytes()),
        );
        let _ = WinHttpSetOption(
            Some(session),
            WINHTTP_OPTION_CONNECT_TIMEOUT,
            Some(&t.to_le_bytes()),
        );
        let _ = WinHttpSetOption(
            Some(session),
            WINHTTP_OPTION_SEND_TIMEOUT,
            Some(&t.to_le_bytes()),
        );
        let _ = WinHttpSetOption(
            Some(session),
            WINHTTP_OPTION_RECEIVE_TIMEOUT,
            Some(&t.to_le_bytes()),
        );
    }
    Ok(session)
}

fn open_request(
    handles: &mut Handles,
    method: &str,
    url: &ParsedUrl,
    timeout_ms: u32,
) -> Result<*mut c_void, String> {
    let host = wide(&url.host);
    let connect = unsafe { WinHttpConnect(handles.session, PCWSTR(host.as_ptr()), url.port, 0) };
    if connect.is_null() {
        return Err(last_err("连接服务器失败"));
    }
    handles.connect = Some(connect);
    let method_w = wide(method);
    let path_w = wide(&url.path);
    let version_w = wide("HTTP/1.1");
    let flags = if url.https {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    let request = unsafe {
        WinHttpOpenRequest(
            connect,
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR(version_w.as_ptr()),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        )
    };
    if request.is_null() {
        return Err(last_err("创建请求失败"));
    }
    handles.request = Some(request);
    unsafe {
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        let _ = WinHttpSetOption(
            Some(request),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_le_bytes()),
        );
        let t = timeout_ms.min(i32::MAX as u32) as i32;
        let _ = WinHttpSetOption(
            Some(request),
            WINHTTP_OPTION_RECEIVE_TIMEOUT,
            Some(&t.to_le_bytes()),
        );
    }
    Ok(request)
}

fn query_status(request: *mut c_void) -> Result<u16, String> {
    let mut status: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        )
    }
    .map_err(|_| last_err("读取 HTTP 状态码失败"))?;
    Ok(status as u16)
}

fn query_content_length(request: *mut c_void) -> u64 {
    let mut length: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut length as *mut u32 as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        )
    };
    if ok.is_ok() {
        length as u64
    } else {
        0
    }
}

/// 下载 URL 到 `dest_hint` 同目录的唯一临时文件（`<文件名>.<pid-nanos-seq>.part`）。
/// 支持 HTTPS、自动代理、重定向、超时；超过 `max_size` 立即中止。
pub fn download_to_temp<F: FnMut(u64, u64)>(
    url: &str,
    dest_hint: &Path,
    mut progress: F,
    timeout_ms: u32,
    max_size: u64,
) -> Result<(PathBuf, u64), String> {
    let parsed = parse_url(url)?;
    let parent = dest_hint
        .parent()
        .ok_or_else(|| "无效的下载路径".to_string())?;
    std::fs::create_dir_all(parent).map_err(|e| format!("创建模型目录失败：{e}"))?;
    let part = unique_temp_path_for(dest_hint, "part");
    // 独占创建唯一临时文件，失败清理只会删到自己创建的文件
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part)
        .map_err(|e| format!("创建临时文件失败：{e}"))?;
    let result = (|| -> Result<u64, String> {
        let mut handles = Handles {
            session: open_session("ZephinCore/0.1", timeout_ms)?,
            connect: None,
            request: None,
        };
        let request = open_request(&mut handles, "GET", &parsed, timeout_ms)?;
        let header_w: Vec<u16> = "User-Agent: ZephinCore/0.1\r\nAccept: */*\r\n"
            .encode_utf16()
            .collect();
        unsafe {
            WinHttpSendRequest(request, Some(&header_w), None, 0, 0, 0)
                .map_err(|_| last_err("发送下载请求失败"))?;
            WinHttpReceiveResponse(request, std::ptr::null_mut())
                .map_err(|_| last_err("接收下载响应失败"))?;
        }
        let status = query_status(request)?;
        if status != 200 {
            return Err(format!("下载失败：HTTP {status}"));
        }
        let total = query_content_length(request);
        if total > max_size {
            return Err(format!(
                "模型文件过大（服务器返回 {total} 字节，上限 {max_size} 字节）"
            ));
        }
        let mut buf = [0u8; 64 * 1024];
        let mut written: u64 = 0;
        progress(0, total);
        loop {
            let mut available: u32 = 0;
            unsafe { WinHttpQueryDataAvailable(request, &mut available) }
                .map_err(|_| last_err("读取下载数据失败"))?;
            if available == 0 {
                break;
            }
            while available > 0 {
                let want = available.min(buf.len() as u32);
                let mut read: u32 = 0;
                unsafe {
                    WinHttpReadData(
                        request,
                        buf.as_mut_ptr() as *mut c_void,
                        want,
                        &mut read,
                    )
                }
                .map_err(|_| last_err("读取下载数据失败"))?;
                if read == 0 {
                    break;
                }
                written += read as u64;
                if written > max_size {
                    return Err(format!(
                        "模型文件过大（已接收 {written} 字节，上限 {max_size} 字节）"
                    ));
                }
                file.write_all(&buf[..read as usize])
                    .map_err(|e| format!("写入模型文件失败：{e}"))?;
                available -= read;
                progress(written, total);
            }
        }
        file.flush().map_err(|e| format!("刷新模型文件失败：{e}"))?;
        file.sync_all()
            .map_err(|e| format!("同步模型文件失败：{e}"))?;
        if total > 0 && written != total {
            return Err(format!("下载不完整（{written}/{total} 字节）"));
        }
        Ok(written)
    })();
    match result {
        Ok(written) => Ok((part, written)),
        Err(err) => {
            drop(file);
            let _ = std::fs::remove_file(&part);
            Err(err)
        }
    }
}

// ───────────────────────────── 校验与提交流程

/// 现有成品文件是否与期望的尺寸和 SHA-256 完全一致。
fn file_matches_expected(path: &Path, size: u64, sha256: &str) -> bool {
    std::fs::metadata(path)
        .map(|m| m.len() == size)
        .unwrap_or(false)
        && sha256_file(path)
            .map(|actual| actual == sha256)
            .unwrap_or(false)
}

/// 现有成品文件是否与清单中的尺寸和 SHA-256 完全一致。
fn file_matches(path: &Path, file: &ModelFile) -> bool {
    file_matches_expected(path, file.size, file.sha256)
}

/// 校验下载完成的临时文件（大小 + SHA-256），通过后原子替换到目标路径；
/// rename 失败时若目标位置已有校验通过的成品则复用之，任何失败分支都会清理临时文件。
fn commit_verified_file(
    temp: &Path,
    dest: &Path,
    label: &str,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<(), String> {
    let result = (|| -> Result<(), String> {
        let meta = std::fs::metadata(temp).map_err(|e| format!("读取下载临时文件失败：{e}"))?;
        if meta.len() != expected_size {
            return Err(format!(
                "文件 {label} 大小不符（期望 {expected_size}，实际 {}）",
                meta.len()
            ));
        }
        let actual = sha256_file(temp).map_err(|e| format!("校验文件失败：{e}"))?;
        if actual != expected_sha256 {
            return Err(format!(
                "文件 {label} 的 SHA-256 校验失败（期望 {expected_sha256}，实际 {actual}）"
            ));
        }
        match rename_replace(temp, dest) {
            Ok(()) => Ok(()),
            Err(rename_err) => {
                // 可能是其它进程已经放好了同名成品：校验一致就直接复用
                if file_matches_expected(dest, expected_size, expected_sha256) {
                    let _ = std::fs::remove_file(temp);
                    Ok(())
                } else {
                    Err(format!("保存文件失败：{rename_err}"))
                }
            }
        }
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

/// 模型文件版本：校验清单条目后原子落盘，失败清理临时文件。
fn commit_verified_temp(temp: &Path, dest: &Path, file: &ModelFile) -> Result<(), String> {
    commit_verified_file(temp, dest, file.name, file.size, file.sha256)
}

/// 确保指定 OCR 模型可用：缺失时下载并按 SHA-256 校验。
/// `progress(阶段文本, 已完成, 总量)`；优先复用共享目录与旧目录里的现有模型。
pub fn ensure_model<F: FnMut(&str, u64, u64)>(
    shared_dir: &Path,
    legacy_data_dir: Option<&Path>,
    preset: &str,
    mut progress: F,
) -> Result<ModelPaths, String> {
    if let Some(paths) = find_ready(shared_dir, legacy_data_dir, preset) {
        return Ok(paths);
    }
    let dir = model_dir(shared_dir, preset);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建模型目录失败：{e}"))?;
    // 同一 preset 的并发下载串行化；即使拿锁超时，唯一临时文件 + 校验后 rename 也不会互相踩坏
    let lock_name = format!("Local\\ZephinOcrModelLock_{}", preset_key(preset));
    let _guard = NamedMutex::acquire(&lock_name, 300_000);
    if _guard.is_none() {
        eprintln!("获取 OCR 模型下载锁超时，继续使用唯一临时文件下载");
    }
    // 拿到锁后重查一次：可能其它进程刚刚下载/迁移完成
    if let Some(paths) = find_ready(shared_dir, legacy_data_dir, preset) {
        return Ok(paths);
    }
    let paths = paths_in_dir(&dir, preset);
    for file in model_files(preset) {
        let dest = paths.dir.join(file.name);
        if file_matches(&dest, file) {
            progress(file.name, file.size, file.size);
            continue;
        }
        progress(&format!("下载 {}", file.name), 0, file.size);
        let (temp_path, _) = download_to_temp(
            file.url,
            &dest,
            |done, total| {
                let total = if total > 0 { total } else { file.size };
                progress(&format!("下载 {}", file.name), done.min(total), total);
            },
            60_000,
            file.size,
        )?;
        commit_verified_temp(&temp_path, &dest, file)?;
        progress(&format!("已校验 {}", file.name), file.size, file.size);
    }
    Ok(paths)
}

/// 强制校验共享目录中的 OCR 模型文件：逐个检查大小 + SHA-256，不匹配/缺失则重新下载并原子落盘。
/// 与 `ensure_model` 不同，不会因为共享或旧目录里“存在文件”就直接返回。
pub fn ensure_model_verified<F: FnMut(&str, u64, u64)>(
    shared_dir: &Path,
    _legacy_data_dir: Option<&Path>,
    preset: &str,
    mut progress: F,
) -> Result<ModelPaths, String> {
    let dir = model_dir(shared_dir, preset);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建模型目录失败：{e}"))?;
    // 同一 preset 的并发下载串行化
    let lock_name = format!("Local\\ZephinOcrModelLock_{}", preset_key(preset));
    let _guard = NamedMutex::acquire(&lock_name, 300_000);
    if _guard.is_none() {
        eprintln!("获取 OCR 模型下载锁超时，继续使用唯一临时文件下载");
    }
    let paths = paths_in_dir(&dir, preset);
    for file in model_files(preset) {
        let dest = paths.dir.join(file.name);
        if file_matches(&dest, file) {
            progress(file.name, file.size, file.size);
            continue;
        }
        progress(&format!("下载 {}", file.name), 0, file.size);
        let (temp_path, _) = download_to_temp(
            file.url,
            &dest,
            |done, total| {
                let total = if total > 0 { total } else { file.size };
                progress(&format!("下载 {}", file.name), done.min(total), total);
            },
            60_000,
            file.size,
        )?;
        commit_verified_temp(&temp_path, &dest, file)?;
        progress(&format!("已校验 {}", file.name), file.size, file.size);
    }
    Ok(paths)
}

/// 探测 URL 下载速度（字节/秒）：发送带 `Range` 的 GET，最多读取 `probe_bytes` 字节并计时。
/// 服务器忽略 Range 返回 200 时也读够即中止；一直无数据/超时返回错误，有部分字节但超时按已读字节估算。
pub fn probe_url_speed(url: &str, probe_bytes: u64, timeout_ms: u32) -> Result<f64, String> {
    if probe_bytes == 0 {
        return Err("探测字节数必须大于 0".into());
    }
    let parsed = parse_url(url)?;
    let timeout_ms = timeout_ms.max(1);
    let mut handles = Handles {
        session: open_session("ZephinCore/0.1", timeout_ms)?,
        connect: None,
        request: None,
    };
    let request = open_request(&mut handles, "GET", &parsed, timeout_ms)?;
    // 请求头不要带结尾 NUL，否则 WinHttpSendRequest 会报 0x80070057
    let range_header = format!(
        "User-Agent: ZephinCore/0.1\r\nAccept: */*\r\nRange: bytes=0-{}\r\n",
        probe_bytes.saturating_sub(1)
    );
    let header_w: Vec<u16> = range_header.encode_utf16().collect();
    let start = std::time::Instant::now();
    let deadline = start + Duration::from_millis(timeout_ms as u64);
    unsafe {
        WinHttpSendRequest(request, Some(&header_w), None, 0, 0, 0)
            .map_err(|_| last_err("发送测速请求失败"))?;
        WinHttpReceiveResponse(request, std::ptr::null_mut())
            .map_err(|_| last_err("接收测速响应失败"))?;
    }
    let status = query_status(request)?;
    if status != 200 && status != 206 {
        return Err(format!("测速失败：HTTP {status}"));
    }
    let mut buf = [0u8; 16 * 1024];
    let mut read_total: u64 = 0;
    let mut last_error: Option<String> = None;
    while read_total < probe_bytes {
        if std::time::Instant::now() >= deadline {
            last_error = Some("测速超时".to_string());
            break;
        }
        let mut available: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(request, &mut available) }.is_err() {
            last_error = Some(last_err("读取测速数据失败"));
            break;
        }
        if available == 0 {
            break;
        }
        let remaining = (probe_bytes - read_total).min(u32::MAX as u64) as u32;
        let want = available.min(buf.len() as u32).min(remaining);
        let mut read: u32 = 0;
        if unsafe {
            WinHttpReadData(
                request,
                buf.as_mut_ptr() as *mut c_void,
                want,
                &mut read,
            )
        }
        .is_err()
        {
            last_error = Some(last_err("读取测速数据失败"));
            break;
        }
        if read == 0 {
            break;
        }
        read_total += read as u64;
    }
    if read_total == 0 {
        return Err(last_error.unwrap_or_else(|| "测速未收到任何数据".to_string()));
    }
    // 有部分数据时（即便中途超时/出错）也按已读字节/已耗时估算速度，便于比较慢源
    let elapsed = start.elapsed().as_secs_f64().max(0.000_001);
    Ok(read_total as f64 / elapsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zephin-ocr-assets-test-{}-{}-{}",
            std::process::id(),
            tag,
            unique_token()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch_named(path: &Path, size: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = std::fs::File::create(path).unwrap();
        file.set_len(size).unwrap();
    }

    fn touch_manifest_dummies(dir: &Path, preset: &str) {
        for file in model_files(preset) {
            touch_named(&dir.join(file.name), file.size);
        }
    }

    #[test]
    fn manifests_have_three_files_and_sizes() {
        for preset in ["tiny", "small"] {
            let files = model_files(preset);
            assert_eq!(files.len(), 3);
            let total: u64 = files.iter().map(|f| f.size).sum();
            assert!(total > 1_000_000);
            assert!(
                files
                    .iter()
                    .all(|f| f.sha256.len() == 64 && f.url.starts_with("https://"))
            );
        }
    }

    #[test]
    fn model_dir_derivation() {
        let shared = Path::new("C:/data/shared");
        let small = model_dir(shared, "small");
        assert_eq!(small, shared.join("assets").join("ocr-models").join("small"));
        assert_eq!(model_dir(shared, "tiny"), shared.join("assets").join("ocr-models").join("tiny"));
        // 未知 preset 保持旧行为回落到 small
        assert_eq!(model_dir(shared, "unknown"), model_dir(shared, "small"));
        assert!(crate::paths::shared_dir().ends_with("shared"));
    }

    #[test]
    fn find_ready_prefers_new_shared_dir() {
        let root = temp_dir("new");
        let shared = root.join("shared");
        let legacy = root.join("data");
        let dir = model_dir(&shared, "tiny");
        touch_manifest_dummies(&dir, "tiny");
        let found = find_ready(&shared, Some(&legacy), "tiny").unwrap();
        assert_eq!(found.dir, dir);
        assert!(found.det.is_file() && found.rec.is_file() && found.dict.is_file());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn find_ready_falls_back_to_legacy_and_migrates() {
        let root = temp_dir("legacy");
        let shared = root.join("shared");
        let legacy = root.join("data");
        let legacy_dir = legacy.join("translate").join("models").join("small");
        touch_manifest_dummies(&legacy_dir, "small");
        let found = find_ready(&shared, Some(&legacy), "small").unwrap();
        assert_eq!(found.dir, legacy_dir);
        assert!(found.det.is_file());
        // best-effort 迁移后共享目录里也应有齐全文件
        let migrated = model_dir(&shared, "small");
        assert!(migrated.join("PP-OCRv6_det_small.onnx").is_file());
        assert!(migrated.join("PP-OCRv6_rec_small.onnx").is_file());
        assert!(migrated.join("ppocrv6_dict.txt").is_file());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn find_ready_missing_returns_none() {
        let root = temp_dir("missing");
        let shared = root.join("shared");
        let legacy = root.join("data");
        assert!(find_ready(&shared, Some(&legacy), "tiny").is_none());
        assert!(find_ready(&shared, None, "small").is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ensure_model_reports_error_when_dir_cannot_be_created() {
        // 用普通文件占住 shared_dir 路径，让创建目录失败；不触发任何网络请求
        let root = temp_dir("err");
        let shared_file = root.join("blocked");
        std::fs::write(&shared_file, b"x").unwrap();
        let err = ensure_model(&shared_file, None, "tiny", |_, _, _| {}).unwrap_err();
        assert!(err.contains("创建模型目录失败"), "实际错误：{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn commit_rejects_sha_mismatch_and_cleans_temp() {
        let dir = temp_dir("mismatch");
        let temp = dir.join("x.part");
        let dest = dir.join("x.onnx");
        std::fs::write(&temp, b"abc").unwrap();
        let wrong = ModelFile {
            name: "test.onnx",
            size: 3,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            url: "https://example.invalid/test.onnx",
        };
        let err = commit_verified_temp(&temp, &dest, &wrong).unwrap_err();
        assert!(err.contains("SHA-256"));
        assert!(!temp.exists());
        assert!(!dest.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn commit_moves_verified_file_into_place() {
        let dir = temp_dir("ok");
        let temp = dir.join("x.part");
        let dest = dir.join("x.onnx");
        std::fs::write(&temp, b"abc").unwrap();
        let good = ModelFile {
            name: "test.onnx",
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            url: "https://example.invalid/test.onnx",
        };
        commit_verified_temp(&temp, &dest, &good).unwrap();
        assert!(!temp.exists());
        assert!(file_matches(&dest, &good));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 测试期间隔离 OCR_WORKER 环境变量（避免开发机上的覆盖值影响 find_worker 顺序测试）。
    struct WorkerEnvGuard {
        saved: Option<std::ffi::OsString>,
    }

    impl WorkerEnvGuard {
        fn new() -> Self {
            let saved = std::env::var_os(OCR_WORKER_ENV);
            unsafe { std::env::remove_var(OCR_WORKER_ENV) };
            Self { saved }
        }

        fn set(&self, value: &Path) {
            unsafe { std::env::set_var(OCR_WORKER_ENV, value) };
        }
    }

    impl Drop for WorkerEnvGuard {
        fn drop(&mut self) {
            match &self.saved {
                Some(value) => unsafe { std::env::set_var(OCR_WORKER_ENV, value) },
                None => unsafe { std::env::remove_var(OCR_WORKER_ENV) },
            }
        }
    }

    static WORKER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn worker_dir_derivation() {
        let shared = Path::new("C:/data/shared");
        assert_eq!(
            worker_dir(shared),
            shared.join("runtimes").join("ocr-worker")
        );
        assert_eq!(
            worker_dir(shared).join(OCR_WORKER_FILE_NAME),
            shared.join("runtimes").join("ocr-worker").join("ocr-worker.exe")
        );
    }

    #[test]
    fn find_worker_orders_shared_env_and_legacy() {
        let _guard = WORKER_TEST_LOCK.lock().unwrap();
        let env = WorkerEnvGuard::new();
        let root = temp_dir("worker-find");
        let shared = root.join("shared");
        let legacy_a = root.join("legacy-a");
        let legacy_b = root.join("legacy-b");
        let env_worker = root.join("env").join(OCR_WORKER_FILE_NAME);
        let shared_worker = worker_dir(&shared).join(OCR_WORKER_FILE_NAME);
        let legacy_a_worker = legacy_a.join(OCR_WORKER_FILE_NAME);
        let legacy_b_worker = legacy_b.join(OCR_WORKER_FILE_NAME);

        // 什么都没有时返回 None
        assert!(find_worker(&shared, &[legacy_a.as_path(), legacy_b.as_path()]).is_none());

        // 只有 legacy：按传入顺序命中第一个存在的
        touch_named(&legacy_b_worker, 2);
        assert_eq!(
            find_worker(&shared, &[legacy_a.as_path(), legacy_b.as_path()]),
            Some(legacy_b_worker.clone())
        );
        touch_named(&legacy_a_worker, 2);
        assert_eq!(
            find_worker(&shared, &[legacy_a.as_path(), legacy_b.as_path()]),
            Some(legacy_a_worker.clone())
        );

        // 环境变量指向存在的文件时优先于 legacy
        touch_named(&env_worker, 2);
        env.set(&env_worker);
        assert_eq!(
            find_worker(&shared, &[legacy_a.as_path(), legacy_b.as_path()]),
            Some(env_worker.clone())
        );

        // 共享目录优先于环境变量与 legacy
        touch_named(&shared_worker, 2);
        assert_eq!(
            find_worker(&shared, &[legacy_a.as_path(), legacy_b.as_path()]),
            Some(shared_worker.clone())
        );
        // 删除共享目录文件后回落到环境变量
        std::fs::remove_file(&shared_worker).unwrap();
        assert_eq!(
            find_worker(&shared, &[legacy_a.as_path(), legacy_b.as_path()]),
            Some(env_worker.clone())
        );
        // 环境变量指向不存在的文件时跳过，继续 legacy
        env.set(&root.join("missing").join(OCR_WORKER_FILE_NAME));
        assert_eq!(
            find_worker(&shared, &[legacy_a.as_path(), legacy_b.as_path()]),
            Some(legacy_a_worker.clone())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn worker_constants_are_well_formed() {
        assert!(OCR_WORKER_URL.starts_with("https://"));
        assert!(OCR_WORKER_URL.ends_with("/ocr-worker.exe"));
        assert_eq!(OCR_WORKER_SHA256.len(), 64);
        assert!(OCR_WORKER_SHA256.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(OCR_WORKER_SIZE > 1_000_000);
    }

    #[test]
    fn worker_commit_rejects_sha_mismatch_and_cleans_temp() {
        let dir = temp_dir("worker-sha");
        let temp = dir.join("ocr-worker.exe.part");
        let dest = worker_dir(&dir.join("shared")).join(OCR_WORKER_FILE_NAME);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&temp, b"not a real worker").unwrap();
        let err = commit_verified_file(
            &temp,
            &dest,
            OCR_WORKER_FILE_NAME,
            b"not a real worker".len() as u64,
            OCR_WORKER_SHA256,
        )
        .unwrap_err();
        assert!(err.contains("SHA-256"), "实际错误：{err}");
        assert!(!temp.exists(), "校验失败必须清理临时文件");
        assert!(!dest.exists(), "校验失败不应落盘目标文件");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn worker_commit_moves_verified_file_into_place() {
        let dir = temp_dir("worker-ok");
        let temp = dir.join("ocr-worker.exe.part");
        let dest = worker_dir(&dir.join("shared")).join(OCR_WORKER_FILE_NAME);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&temp, b"abc").unwrap();
        let good_sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        commit_verified_file(&temp, &dest, OCR_WORKER_FILE_NAME, 3, good_sha).unwrap();
        assert!(!temp.exists());
        assert!(file_matches_expected(&dest, 3, good_sha));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ensure_model_verified_errors_without_network_when_dir_blocked() {
        // 用普通文件占住 shared_dir 路径，让创建目录失败；不触发任何网络请求
        let root = temp_dir("verified-model-err");
        let shared_file = root.join("blocked");
        std::fs::write(&shared_file, b"x").unwrap();
        let err = ensure_model_verified(&shared_file, None, "tiny", |_, _, _| {}).unwrap_err();
        assert!(err.contains("创建模型目录失败"), "实际错误：{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ensure_worker_verified_errors_without_network_when_dir_blocked() {
        // 共享目录被普通文件占用：不会去查环境变量/legacy，也不会发起网络请求
        let root = temp_dir("verified-worker-err");
        let shared_file = root.join("blocked");
        std::fs::write(&shared_file, b"x").unwrap();
        let err = ensure_worker_verified(&shared_file, |_, _, _| {}).unwrap_err();
        assert!(err.contains("创建 OCR worker 目录失败"), "实际错误：{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn probe_url_speed_validates_input_without_network() {
        // 0 字节与非法协议都在建连前失败，不访问网络
        assert!(probe_url_speed("https://example.invalid/x", 0, 1000).is_err());
        assert!(probe_url_speed("ftp://example.invalid/x", 1024, 1000).is_err());
    }
}
