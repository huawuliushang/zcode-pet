//! `ZCODE_PET_TRACE=1` 时的启动/解码分段打点（默认零开销）。
//!
//! 输出到 `<user_data>/trace.log` 而不是 stderr：release 构建是 GUI 子系统
//! （`windows_subsystem = "windows"`），stderr 无处可写（见 main.rs 头注）。
//!
//! 所有 [`mark`] 的偏移基准是**进程创建时刻**（`GetProcessTimes` 的 creation 时间，
//! 含 loader 解析 25 个导入 DLL 的开销），段与段直接相减即可拆冷启动构成；
//! video 侧用 [`enabled`] 判断是否打印解码 read 计数。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

static ENABLED: AtomicBool = AtomicBool::new(false);
/// main() 起步时刻；mark 偏移 = proc_init + elapsed(START)。
static START: OnceLock<Instant> = OnceLock::new();
static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
/// 进程创建 → main() 起步的偏移（ms）。
static PROC_INIT_MS: AtomicU64 = AtomicU64::new(0);

/// main() 最先调用：读 env、记 proc_init。未设 `ZCODE_PET_TRACE=1` 时全程 no-op。
pub fn init() {
    ENABLED.store(
        std::env::var("ZCODE_PET_TRACE").is_ok_and(|v| v == "1"),
        Ordering::Relaxed,
    );
    let _ = START.set(Instant::now());
    if !enabled() {
        return;
    }
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if GetProcessTimes(GetCurrentProcess(), &mut creation, &mut exit, &mut kernel, &mut user)
            .is_ok()
        {
            // FILETIME 纪元是 1601-01-01，与 UNIX 时间戳差 11644473600 秒——两边先统一成
            // 「1601 起的 100ns tick」再相减（直接拿 UNIX 秒比会得 0，saturating 掩盖了错误）。
            let created = ((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            let now_ticks = (now.as_secs() + 11_644_473_600) * 10_000_000 + now.subsec_nanos() as u64 / 100;
            PROC_INIT_MS.store(
                now_ticks.saturating_sub(created) / 10_000,
                Ordering::Relaxed,
            );
        }
    }
}

/// app::run 里尽早调用：给定 trace.log 路径并写入 proc_init 头一行。
/// 在这之前的 mark 只进 stderr（GUI release 下丢失）——所以 run() 要在第一个 mark 前调用。
pub fn set_file(path: &Path) {
    let _ = LOG_PATH.set(path.to_path_buf());
    if !enabled() {
        return;
    }
    // user_data 目录此时多半还不存在（首个写它的通常是 state.json 防抖，~1.5s 后）——
    // 不建目录的话早期 mark 全部静默写丢（实测踩过：文件第一行出现在 +1898ms）。
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    write_line(&format!(
        "=== 进程创建→main ≈{}ms（含 loader 解析导入 DLL）===",
        PROC_INIT_MS.load(Ordering::Relaxed)
    ));
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn mark(label: &str) {
    if !enabled() {
        return;
    }
    let base = PROC_INIT_MS.load(Ordering::Relaxed);
    let rel = START.get().map_or(0, |t| t.elapsed().as_millis() as u64);
    let line = format!("+{}ms {label}", base.saturating_add(rel));
    eprintln!("[zcode-pet][trace] {line}"); // debug 构建下直接可见
    write_line(&line);
}

fn write_line(line: &str) {
    let Some(path) = LOG_PATH.get() else { return };
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[zcode-pet][trace] {line}");
    }
}
