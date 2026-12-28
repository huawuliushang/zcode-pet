//! 桌面快捷方式的稳定启动器（`zcode-pet-launcher.exe`）。
//!
//! 为什么不让桌面 `.lnk` 直接指向 `zcode-pet.exe`：插件装在 ZCode 的**版本缓存目录**
//! （`<zcode_home>/cli/plugins/cache/<市场>/zcode-pet/<版本>/`）里，升级会换目录，旧版本
//! 还会被主程序的缓存清扫删掉——直接指向绝对路径的快捷方式升级后就是死链。
//!
//! 所以快捷方式固定指向放到 `<userData>/bin/` 下的稳定副本；这个副本本身不带版本逻辑，
//! 只负责找当前最新的桌宠 exe：
//!   1. 优先读 `<userData>/launcher-target.txt`（hook 在 SessionStart、桌宠在启动时更新）；
//!   2. 指针缺失/失效时兜底扫 ZCode 插件缓存，取版本号最高的可用 `zcode-pet.exe`；
//!   3. 以**非绑定**模式拉起（不设 `ZCODE_PET_BOUND_TO_ZCODE`）——桌面启动的桌宠独立常驻，
//!      ZCode 退出也不跟着退；已有实例在跑时由主程序的单实例机制唤起显示。
//!
//! 找不到可执行体时静默退出（桌面双击场景不弹控制台/对话框），只在 `<userData>/launcher.log`
//! 留一行失败原因方便排查。

use std::path::{Path, PathBuf};

use crate::launch::{self, LaunchOutcome};
use crate::startup;

/// 桌面启动入口：解析桌宠 exe 并以独立常驻模式拉起。
pub fn run_desktop_launch() -> Option<LaunchOutcome> {
    let user_data = startup::user_data_dir();
    let zcode_home = zcode_home_dir();
    let Some(exe) = resolve_pet_exe_from(&user_data, &zcode_home) else {
        log_failure(&user_data, "找不到可用的 zcode-pet.exe（指针与插件缓存都未命中）");
        return None;
    };
    let out = launch::launch_standalone(&exe);
    if let LaunchOutcome::SpawnError(err) = &out {
        log_failure(&user_data, &format!("拉起失败：{err}"));
    }
    Some(out)
}

/// ZCode 根目录（`.zcode` 这一层），与 `pet::services::usage` 同口径。
fn zcode_home_dir() -> PathBuf {
    std::env::var_os("ZCODE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(|p| PathBuf::from(p).join(".zcode"))
        })
        .unwrap_or_else(std::env::temp_dir)
}

/// 解析顺序：有效指针 → 插件缓存扫描（最高版本）。
pub fn resolve_pet_exe_from(user_data: &Path, zcode_home: &Path) -> Option<PathBuf> {
    if let Some(p) = startup::read_pointer(user_data)
        && launch::is_usable_pet_exe(&p)
    {
        return Some(p);
    }
    let cache_root = zcode_home.join("cli").join("plugins").join("cache");
    find_latest_in_cache(&cache_root)
}

/// 扫 `<cache>/<市场>/zcode-pet/<版本>/zcode-pet.exe`，返回版本号最高的可用 exe。
/// 也兼容 `<cache>/zcode-pet/<版本>`（市场目录名恰好就是插件名的情况）。
pub fn find_latest_in_cache(cache_root: &Path) -> Option<PathBuf> {
    let mut best: Option<((u64, u64, u64), PathBuf)> = None;
    let markets = std::fs::read_dir(cache_root).ok()?;
    for market in markets.flatten() {
        let market_path = market.path();
        if !market_path.is_dir() {
            continue;
        }
        let mut plugin_dirs = vec![market_path.join("zcode-pet")];
        if market.file_name().to_string_lossy() == "zcode-pet" {
            plugin_dirs.push(market_path.clone());
        }
        for plugin_dir in plugin_dirs {
            let Ok(versions) = std::fs::read_dir(&plugin_dir) else {
                continue;
            };
            for entry in versions.flatten() {
                let vdir = entry.path();
                if !vdir.is_dir() {
                    continue;
                }
                let Some(name) = vdir.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                let Some(ver) = parse_version(name) else {
                    continue;
                };
                let exe = vdir.join("zcode-pet.exe");
                if !launch::is_usable_pet_exe(&exe) {
                    continue;
                }
                if best.as_ref().is_none_or(|(cur, _)| ver > *cur) {
                    best = Some((ver, exe));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

/// 版本目录名 → 数值版本（至少三段数字；带 `v` 前缀也认）。解析失败返回 None。
fn parse_version(name: &str) -> Option<(u64, u64, u64)> {
    let core = name.strip_prefix('v').unwrap_or(name);
    let mut it = core.split('.');
    let a = it.next()?.parse().ok()?;
    let b = it.next()?.parse().ok()?;
    let c = it.next()?.parse().ok()?;
    Some((a, b, c))
}

fn log_failure(user_data: &Path, msg: &str) {
    let path = user_data.join("launcher.log");
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let line = format!("[{}]{msg}\n", timestamp());
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix:{secs}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(path, b"x").unwrap();
    }

    fn make_plugin(cache_root: &Path, market: &str, version: &str) -> PathBuf {
        let dir = cache_root.join(market).join("zcode-pet").join(version);
        let exe = dir.join("zcode-pet.exe");
        touch(&exe);
        touch(&dir.join("assets").join("config.default.jsonc"));
        exe
    }

    #[test]
    fn 版本解析与比较() {
        assert_eq!(parse_version("0.3.2"), Some((0, 3, 2)));
        assert_eq!(parse_version("v0.10.0"), Some((0, 10, 0)));
        assert_eq!(parse_version("release"), None);
        assert_eq!(parse_version("0.3"), None);
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
    }

    #[test]
    fn 缓存扫描取最高版本且跳过缺资产的目录() {
        let root = std::env::temp_dir().join(format!("zpet-launcher-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = root.join("cache");
        let _v1 = make_plugin(&cache, "zcode-pet-market", "0.1.0");
        let v3 = make_plugin(&cache, "zcode-pet-market", "0.10.0");
        // 更高版本但缺 assets 哨兵：不能选
        touch(&cache.join("zcode-pet-market").join("zcode-pet").join("9.9.9").join("zcode-pet.exe"));
        // 另一个市场目录里的较低版本也不能赢
        let _v2 = make_plugin(&cache, "dev-pet", "0.3.2");
        assert_eq!(find_latest_in_cache(&cache), Some(v3));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn 指针有效优先_失效回落缓存() {
        let root = std::env::temp_dir().join(format!("zpet-launcher-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let user_data = root.join("user");
        let zcode_home = root.join("zcode");
        let cache = zcode_home.join("cli").join("plugins").join("cache");
        let cached = make_plugin(&cache, "zcode-pet-market", "0.3.2");
        // 无指针：回落缓存
        assert_eq!(resolve_pet_exe_from(&user_data, &zcode_home), Some(cached.clone()));

        // 指针指向可用 exe：优先指针
        let custom = root.join("custom").join("zcode-pet.exe");
        touch(&custom);
        touch(&root.join("custom").join("assets").join("config.default.jsonc"));
        startup::write_pointer_if_changed(&user_data, &custom);
        assert_eq!(resolve_pet_exe_from(&user_data, &zcode_home), Some(custom));

        // 指针指向已不存在的路径：回落缓存
        startup::write_pointer_if_changed(&user_data, &root.join("gone").join("zcode-pet.exe"));
        assert_eq!(resolve_pet_exe_from(&user_data, &zcode_home), Some(cached));
        let _ = std::fs::remove_dir_all(&root);
    }
}
