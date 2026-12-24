//! 黑匣子日志：`<userData>/zcode-pet.log`（原 `src/main/blackbox.ts` 口径）。
//!
//! 纪律：只记 warn/error；`ZCODE_PET_LOG=0` 关闭；启动时超过 5MiB 轮转为 `.1`；
//! 写入异常全吞（取证手段绝不能反过来弄挂桌宠）；行前缀固定 `[zcode-pet]`。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// 启动轮转阈值：5MiB。
pub const ROTATE_BYTES: u64 = 5 * 1024 * 1024;

static ENABLED: AtomicBool = AtomicBool::new(true);
static LOG_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// 初始化：定路径 + 启动轮转。`disabled` 由调用方按 `ZCODE_PET_LOG=0` 判定。
pub fn init(user_data_dir: &Path, disabled: bool) {
    let enabled = !disabled;
    ENABLED.store(enabled, Ordering::Relaxed);
    if !enabled {
        return;
    }
    let file = user_data_dir.join("zcode-pet.log");
    if let Ok(meta) = std::fs::metadata(&file)
        && meta.len() > ROTATE_BYTES {
            let old = user_data_dir.join("zcode-pet.log.1");
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(&file, &old);
        }
    if let Ok(mut guard) = LOG_FILE.lock() {
        *guard = Some(file);
    }
}

/// 环境变量口径：`ZCODE_PET_LOG=0` → 关闭。
pub fn env_disabled() -> bool {
    std::env::var("ZCODE_PET_LOG").map(|v| v == "0").unwrap_or(false)
}

pub fn warn(msg: &str) {
    write_line("WARN", msg);
}

#[allow(dead_code)] // 错误级落盘接入点（解码/桥等错误路径陆续接）
pub fn error(msg: &str) {
    write_line("ERROR", msg);
}

fn write_line(level: &str, msg: &str) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Ok(guard) = LOG_FILE.lock() else { return };
    let Some(file) = guard.as_ref() else { return };
    let line = format!("{} {level} [zcode-pet] {msg}\n", iso_now());
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// ISO-8601 UTC（毫秒）——与 hook.log 同格式（civil_from_days 的迷你版搬过来）。
fn iso_now() -> String {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let da = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{mo:02}-{da:02}T{:02}:{:02}:{:02}.{:03}Z",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60,
        d.subsec_millis()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 写行与轮转口径() {
        let dir = std::env::temp_dir().join(format!("zpet-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        init(&dir, false);
        warn("测试告警");
        let text = std::fs::read_to_string(dir.join("zcode-pet.log")).unwrap();
        assert!(text.contains("[zcode-pet] 测试告警"));
        assert!(text.contains("WARN"));
        // 超 5MiB 的旧文件启动时轮转为 .1
        let _ = std::fs::write(dir.join("zcode-pet.log"), vec![b'x'; (ROTATE_BYTES + 10) as usize]);
        init(&dir, false);
        assert!(dir.join("zcode-pet.log.1").exists());
        assert!(!dir.join("zcode-pet.log").exists());
        // 关闭后不写
        init(&dir, true);
        warn("不该写入");
        assert!(!dir.join("zcode-pet.log").exists());
        let _ = std::fs::remove_dir_all(&dir);
        init(&std::env::temp_dir(), true);
        ENABLED.store(true, Ordering::Relaxed);
    }
}
