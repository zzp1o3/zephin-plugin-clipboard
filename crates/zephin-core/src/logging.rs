//! 文件日志初始化（%LOCALAPPDATA%\ZephinTool\logs\zephin.log）。

use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// 初始化日志；返回的 guard 需在进程生命周期内持有，否则后台写线程会退出。
pub fn init() -> tracing_appender::non_blocking::WorkerGuard {
    let dir = crate::paths::log_dir();
    let _ = std::fs::create_dir_all(&dir);
    let file_appender = tracing_appender::rolling::daily(&dir, "zephin.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
    let _ = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_writer(non_blocking).with_ansi(false))
        .with(tracing_subscriber::filter::LevelFilter::INFO)
        .try_init();
    guard
}
