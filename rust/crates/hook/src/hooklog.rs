//! hook 黑匣子日志：`~/.zcode/zcode-pet/hook.log`，保留最后 100 行。
//!
//! hook 本体零输出，「桌宠为什么没出来」只能靠落盘取证（借鉴 zcode-fox-widget 的
//! autostart.log）。两条纪律：
//!   - 只在 SessionStart（低频）和自启失败时写，日志量可忽略；
//!   - 写入全程吞异常——取证手段绝不能反过来弄挂 hook。
//!
//! 写在用户目录而不是插件目录，是插件更新会整目录替换，正好把要排查的现场一起删掉。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const KEEP_LINES: usize = 100;

/// 默认落点：`~/.zcode/zcode-pet/hook.log`（USERPROFILE 优先，HOME 兜底）。
pub fn log_file() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))?;
    Some(PathBuf::from(home).join(".zcode").join("zcode-pet").join("hook.log"))
}

/// 追加一行并裁剪到 `KEEP_LINES`。任何失败静默（含目录创建 / 读回裁剪）。
pub fn record(text: &str) {
    if let Some(file) = log_file() {
        record_in(&file, text);
    }
}

pub fn record_in(file: &Path, text: &str) {
    let result = (|| -> std::io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let line = format!("{} {}\n", iso_now(), text);
        append_line(file, &line)?;
        trim(file, KEEP_LINES)?;
        Ok(())
    })();
    let _ = result; // 静默：取证不能弄挂 hook
}

/// append + 裁剪共用「手工逐层删」以外的普通文件 API 即可——这里是单文件追加/覆写，
/// 不涉及递归删目录（中文路径 rmSync 假成功那个坑只影响 recursive 删除）。
fn append_line(file: &Path, line: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
    f.write_all(line.as_bytes())
}

/// 超行数裁剪：读回 → 去空行 → 保留最后 `keep` 行 → 覆写。
fn trim(file: &Path, keep: usize) -> std::io::Result<()> {
    let mut content = String::new();
    std::fs::File::open(file)?.read_to_string(&mut content)?;
    let lines: Vec<&str> = content.split(['\r', '\n']).filter(|l| !l.is_empty()).collect();
    if lines.len() <= keep {
        return Ok(());
    }
    std::fs::write(file, lines[lines.len() - keep..].join("\n") + "\n")
}

/// 当前 UTC 时间的 ISO8601（毫秒精度，`Z` 结尾），与 JS `new Date().toISOString()` 对齐。
/// 不引 chrono：民用时间的历法换算一段 civil_from_days 就够（Howard Hinnant 算法）。
pub fn iso_now() -> String {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (y, mo, da) = civil_from_days(secs.div_euclid(86_400));
    let sod = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{mo:02}-{da:02}T{:02}:{:02}:{:02}.{:03}Z",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60,
        d.subsec_millis()
    )
}

/// 天数（自 1970-01-01）→ (年, 月, 日)。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 历法换算锚点() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        // 2024-02-29（闰年）、2026-12-24（今天）；天数按 19723(2024-01-01) + 59 校过
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(civil_from_days(20_811), (2026, 12, 24));
    }

    #[test]
    fn iso_格式形状() {
        // 只钉形状（YYYY-MM-DDTHH:mm:ss.mmmZ），不钉具体时刻
        let s = iso_now();
        assert_eq!(s.len(), 24, "实际值：{s}");
        assert!(s.ends_with('Z'));
        assert_eq!(&s[4..5], "-");
        assert_eq!(&s[10..11], "T");
    }

    #[test]
    fn 追加与裁剪() {
        let dir = std::env::temp_dir().join(format!("zcode-pet-hook-test-{}", std::process::id()));
        let file = dir.join("hook.log");
        let _ = std::fs::remove_file(&file);
        for i in 0..130 {
            record_in(&file, &format!("line-{i}"));
        }
        let content = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), KEEP_LINES);
        assert!(lines[0].ends_with("line-30"));
        assert!(lines[KEEP_LINES - 1].ends_with("line-129"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
