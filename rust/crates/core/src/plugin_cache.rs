//! 插件缓存版本目录的识别与比较（纯逻辑）。
//!
//! 为什么需要这层：ZCode 市场安装插件时按版本各缓存一份
//! （`~/.zcode/cli/plugins/cache/<marketplace>/zcode-pet/<版本>/`），装新版**不删旧版**。
//! 每份插件自带运行时 + 素材，装三次就是上 GB 的死重。桌宠启动时用这里挑出
//! 比自己旧的同级版本目录删掉。
//!
//! 关键取舍——**用目录名，不用 app 版本**：缓存目录名跟的是插件清单（plugin.json）
//! 的版本，而应用内 version 是另一套号。若按应用版本比较，会把包括自己在内的所有
//! 目录判成"过期"，直接自杀。目录名是 ZCode 实际拉起时选中的那个号，用它比较天然自洽。
//!
//! 版本号只支持本插件实际使用的形态：`x.y.z` 或 `x.y.z-预发布`，不做完整 semver。

/// 宽松 semver 形态：`主.次.补丁` + 可选 `-预发布`。解析失败返回 None。
#[derive(Debug, Clone, PartialEq)]
pub struct PluginVersion {
    pub major: i64,
    pub minor: i64,
    pub patch: i64,
    /// 预发布段按 `.` 拆开的标识符；正式版为空。
    pub pre: Vec<String>,
}

fn is_all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// 解析版本目录名；不是版本形态（如 `zcode-pet`、`app`）返回 None。
pub fn parse_version(name: &str) -> Option<PluginVersion> {
    let (core, pre): (&str, Vec<String>) = match name.find('-') {
        Some(dash) => {
            let pre_part = &name[dash + 1..];
            let pre: Vec<String> = pre_part.split('.').map(str::to_string).collect();
            // 空预发布段（形如 `0.2.3-`）不认，避免奇怪的目录名混进来
            if pre.len() == 1 && pre[0].is_empty() {
                return None;
            }
            (&name[..dash], pre)
        }
        None => (name, Vec::new()),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    if !parts.iter().all(|p| is_all_digits(p)) {
        return None;
    }
    let nums: Vec<i64> = parts.iter().map(|p| p.parse::<i64>().unwrap_or(0)).collect();
    Some(PluginVersion {
        major: nums[0],
        minor: nums[1],
        patch: nums[2],
        pre,
    })
}

/// 预发布段：纯数字标识符按数值比且小于字母标识符；都相同时段数少的小。
fn compare_pre(a: &[String], b: &[String]) -> std::cmp::Ordering {
    
    let len = a.len().min(b.len());
    let kind = |id: &str| if is_all_digits(id) { 0 } else { 1 };
    for i in 0..len {
        let (x, y) = (&a[i], &b[i]);
        if x == y {
            continue;
        }
        if kind(x) != kind(y) {
            return kind(x).cmp(&kind(y));
        }
        return if kind(x) == 0 {
            x.parse::<i64>().unwrap_or(0).cmp(&y.parse::<i64>().unwrap_or(0))
        } else {
            x.cmp(y)
        };
    }
    a.len().cmp(&b.len())
}

/// 按 semver 优先级比较：非预发布 > 预发布，数字段按数值比（0.10 > 0.9）。
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let va = parse_version(a);
    let vb = parse_version(b);
    // 不可解析的名字排最后（调用方应该先用 parse_version 过滤，这里只是兜底有序）
    match (&va, &vb) {
        (Some(_), None) => return Ordering::Less,
        (None, Some(_)) => return Ordering::Greater,
        (None, None) => return Ordering::Equal,
        _ => {}
    }
    let va = va.unwrap();
    let vb = vb.unwrap();
    if va.major != vb.major {
        return va.major.cmp(&vb.major);
    }
    if va.minor != vb.minor {
        return va.minor.cmp(&vb.minor);
    }
    if va.patch != vb.patch {
        return va.patch.cmp(&vb.patch);
    }
    // 正式版 > 预发布（semver 规则：1.0.0 > 1.0.0-alpha）
    if va.pre.is_empty() || vb.pre.is_empty() {
        return vb.pre.len().cmp(&va.pre.len());
    }
    compare_pre(&va.pre, &vb.pre)
}

/// 从同级目录名里挑出**严格更旧**的版本目录（按 semver 升序返回）。
///
/// 只删"严格更旧"是安全边界：
///   - 同版本：可能是自己，绝不动；
///   - 更新版本：可能是装完还没启动的新版（旧实例还占着单实例锁时新实例起不来），
///     删了会让下次会话拉不起桌宠。
///
/// 不含版本形态的名字（如源码仓的 `zcode-pet`、发行目录的 `app`）一律忽略。
pub fn pick_stale_version_dirs(names: &[String], own_version: &str) -> Vec<String> {
    if parse_version(own_version).is_none() {
        return Vec::new();
    }
    let mut stale: Vec<String> = names
        .iter()
        .filter(|name| parse_version(name).is_some() && compare_versions(name, own_version) == std::cmp::Ordering::Less)
        .cloned()
        .collect();
    stale.sort_by(|a, b| compare_versions(a, b));
    stale
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(names: &[&str], own: &str) -> Vec<String> {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        pick_stale_version_dirs(&names, own)
    }

    #[test]
    fn compare_versions_按数值比较不受位数影响() {
        assert!(compare_versions("0.2.0", "0.2.1") == std::cmp::Ordering::Less);
        assert!(compare_versions("0.2.2", "0.2.10") == std::cmp::Ordering::Less);
        assert!(compare_versions("0.10.0", "0.9.9") == std::cmp::Ordering::Greater);
        assert!(compare_versions("1.0.0", "0.99.99") == std::cmp::Ordering::Greater);
        assert_eq!(compare_versions("0.2.2", "0.2.2"), std::cmp::Ordering::Equal);
    }

    #[test]
    fn compare_versions_预发布版低于正式版() {
        assert!(compare_versions("0.2.3-alpha", "0.2.3") == std::cmp::Ordering::Less);
        assert!(compare_versions("0.2.3", "0.2.3-rc.1") == std::cmp::Ordering::Greater);
        // 预发布段里的数字标识符按数值比
        assert!(compare_versions("0.2.3-2", "0.2.3-10") == std::cmp::Ordering::Less);
        assert!(compare_versions("0.2.3-alpha", "0.2.3-beta") == std::cmp::Ordering::Less);
    }

    #[test]
    fn pick_stale_真实缓存场景三份共存() {
        assert_eq!(v(&["0.2.0", "0.2.1", "0.2.2"], "0.2.2"), ["0.2.0", "0.2.1"]);
    }

    #[test]
    fn pick_stale_自己是唯一版本时返回空数组() {
        assert!(v(&["0.2.2"], "0.2.2").is_empty());
    }

    #[test]
    fn pick_stale_绝不包含同版本与更新版本() {
        // 自己重复出现（重装覆盖失败留下的同名目录）不动
        assert!(v(&["0.2.2", "0.2.2"], "0.2.2").is_empty());
        // 降级场景：自己是 0.2.2、旁边还有 0.2.3（可能等着下次启动）→ 什么都不删
        assert!(v(&["0.2.2", "0.2.3"], "0.2.2").is_empty());
    }

    #[test]
    fn pick_stale_非版本形态的名字一律忽略() {
        // 源码仓/发行目录的父层会混进这些名字
        assert_eq!(v(&["zcode-pet", "app", "runtime", "0.2.0", "latest", "0.2"], "0.2.1"), ["0.2.0"]);
    }

    #[test]
    fn pick_stale_自己所在目录名不是版本号时不挑任何东西() {
        // 从源码跑（父目录叫 zcode-pet）时的防线：返回空，什么都不删
        assert!(v(&["0.1.0", "0.2.0"], "zcode-pet").is_empty());
    }
}
