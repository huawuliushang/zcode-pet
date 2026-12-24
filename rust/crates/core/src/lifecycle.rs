//! 桌宠生命周期：把独立桌宠进程绑到 ZCode 宿主上（纯逻辑半侧）。
//!
//! 为什么需要这层：ZCode 的插件体系没有 UI 注入槽，桌宠只能作为独立进程跑。但"独立"
//! 不等于"永久驻留"——用户关掉 ZCode 后，桌宠应该跟着退出，否则桌面上会留下一个
//! 没人管的进程。插件拉起桌宠时设置 `ZCODE_PET_BOUND_TO_ZCODE=1`，
//! 主进程用这里的纯函数解析 `tasklist` 输出，找到 ZCode 主进程并定期探活。
//!
//! 解析器必须容忍这些真实输出：
//!   - 正常 CSV 行：`"ZCode.exe","1234","Console","1","123,456 K"`
//!   - 没有匹配进程时 tasklist 会打印本地化的 `INFO: No tasks...`
//!   - Electron 的 helper 进程也叫 `ZCode.exe`（带 `--type=`），它们和主进程
//!     同生共死，所以取最小 PID 就够；即使绑到 helper，helper 退出后看守逻辑
//!     会重新扫描并改绑，行为会自愈。
//!
//! （Rust 侧 Phase 4 可换 CreateToolhelp32Snapshot 实现，本解析器语义保留兜底。）

/// 从环境变量里解析一个正整数 PID；非法值返回 None。
/// JS 的 `parseInt` 前缀语义保留：`12abc` → 12，` 42 ` → 42。
pub fn parse_pid(value: Option<&str>) -> Option<i64> {
    let value = value?;
    let trimmed = value.trim_start();
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None; // 一位数字都没有（NaN）
    }
    let parsed: i64 = trimmed[..i].parse().ok()?;
    if parsed > 0 {
        Some(parsed)
    } else {
        None
    }
}

/// 从 `tasklist /FO CSV /NH` 的输出里挑一个 ZCode.exe 的 PID。
/// 取最小的 PID：主进程先于 helper 启动；即使选到 helper，同生共死 + 自动改绑
/// 也能保证"ZCode 全退 → 桌宠退出"。
pub fn pick_zcode_pid(csv: &str) -> Option<i64> {
    let mut best: Option<i64> = None;

    for line in csv.split(['\r', '\n']) {
        // CSV 字段都带双引号；只看前两列（映像名、PID）
        let quoted: Vec<&str> = line.split('"').collect();
        // split('"') 的形状：[pre, f1, mid, f2, post, ...]——奇数下标是引号内内容
        if quoted.len() < 4 {
            continue;
        }
        let image = quoted[1].trim().to_lowercase();
        if image != "zcode.exe" {
            continue;
        }
        let pid_text = quoted[3].trim();
        if !pid_text.bytes().all(|b| b.is_ascii_digit()) || pid_text.is_empty() {
            continue;
        }
        let pid: i64 = pid_text.parse().ok()?;
        if pid <= 0 {
            continue;
        }
        if best.is_none() || pid < best.unwrap() {
            best = Some(pid);
        }
    }

    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_pid_合法正整数通过其余返回_none() {
        assert_eq!(parse_pid(Some("1234")), Some(1234));
        assert_eq!(parse_pid(Some(" 42 ")), Some(42));
        assert_eq!(parse_pid(None), None);
        assert_eq!(parse_pid(Some("")), None);
        assert_eq!(parse_pid(Some("0")), None);
        assert_eq!(parse_pid(Some("-1")), None);
        assert_eq!(parse_pid(Some("12abc")), Some(12)); // parseInt 的前缀语义
        assert_eq!(parse_pid(Some("abc")), None);
    }

    #[test]
    fn pick_zcode_pid_解析单行() {
        let csv = "\"ZCode.exe\",\"1234\",\"Console\",\"1\",\"123,456 K\"\r\n";
        assert_eq!(pick_zcode_pid(csv), Some(1234));
    }

    #[test]
    fn pick_zcode_pid_多个进程取最小_pid() {
        let csv = [
            "\"ZCode.exe\",\"9000\",\"Console\",\"1\",\"100,000 K\"",
            "\"ZCode.exe\",\"1200\",\"Console\",\"1\",\"200,000 K\"",
            "\"ZCode.exe\",\"7300\",\"Console\",\"1\",\"150,000 K\"",
        ]
        .join("\r\n");
        assert_eq!(pick_zcode_pid(&csv), Some(1200));
    }

    #[test]
    fn pick_zcode_pid_映像名大小写不敏感() {
        assert_eq!(pick_zcode_pid("\"zcode.exe\",\"77\",\"Console\",\"1\",\"1 K\""), Some(77));
    }

    #[test]
    fn pick_zcode_pid_忽略其它进程和本地化提示行() {
        let csv = [
            "INFO: No tasks are running which match the specified criteria.",
            "\"node.exe\",\"111\",\"Console\",\"1\",\"10,000 K\"",
            "\"ZCode.exe\",\"222\",\"Console\",\"1\",\"20,000 K\"",
        ]
        .join("\r\n");
        assert_eq!(pick_zcode_pid(&csv), Some(222));
    }

    #[test]
    fn pick_zcode_pid_空输出畸形行返回_none() {
        assert_eq!(pick_zcode_pid(""), None);
        assert_eq!(pick_zcode_pid("INFO: No tasks are running"), None);
        assert_eq!(pick_zcode_pid("\"ZCode.exe\"\r\n\"ZCode.exe\",\"abc\""), None);
    }
}
