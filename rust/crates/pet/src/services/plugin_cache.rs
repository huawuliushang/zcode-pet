//! 旧版本插件缓存清扫（原 `src/main/index.ts` 的 `cleanupStalePluginCopies` 移植）。
//!
//! ZCode 市场按版本各缓存一份插件（`~/.zcode/cli/plugins/cache/<市场>/zcode-pet/<版本>/`）
//! 且从不删除。桌宠从其中一份启动时，把**严格更旧**的同级版本目录删掉（新版本可能
//! 还没被拉到、或被旧实例占着锁，绝不碰；同版本可能是自己，也不动）。
//!
//! 判别用**当前 exe 的所在目录名**（`<版本>`），不用程序内置版本号——目录名才是 ZCode
//! 实际选中的那份；源码开发版的目录名是 `release`/`debug`，解析失败直接不动作。
//! 删除放后台线程：旧 Electron 副本 380MB，同步删会拖慢启动。

use std::path::{Path, PathBuf};
use std::time::Duration;

use zcode_pet_core::plugin_cache::pick_stale_version_dirs;

/// 清理同级旧版本目录；返回被删掉的版本目录名（测试/日志用）。
pub fn cleanup_stale_siblings(current_exe: &Path) -> Vec<String> {
    let Some(own_dir) = current_exe.parent() else {
        return Vec::new();
    };
    let Some(own_name) = own_dir.file_name().and_then(|s| s.to_str()) else {
        return Vec::new();
    };
    if zcode_pet_core::plugin_cache::parse_version(own_name).is_none() {
        return Vec::new();
    }
    let Some(parent) = own_dir.parent() else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    for e in rd.flatten() {
        if e.path().is_dir()
            && let Some(n) = e.file_name().to_str()
        {
            names.push(n.to_string());
        }
    }
    let stale = pick_stale_version_dirs(&names, own_name);
    let mut removed = Vec::new();
    for name in stale {
        let target = parent.join(&name);
        if remove_tree_with_retry(&target) {
            removed.push(name);
        } else {
            crate::services::log::warn(&format!(
                "旧版本插件缓存清理未生效（下次启动重试）：{}",
                target.display()
            ));
        }
    }
    removed
}

/// 后台线程执行清扫（启动时调用一次；失败只记日志，不影响启动）。
pub fn spawn_cleanup(current_exe: PathBuf) {
    std::thread::spawn(move || {
        let _ = cleanup_stale_siblings(&current_exe);
    });
}

/// 后序删除目录树 + 3 次短重试 + `exists` 复核（文件被占用时等Windows 释放）。
fn remove_tree_with_retry(target: &Path) -> bool {
    for attempt in 0..3 {
        if std::fs::remove_dir_all(target).is_ok() && !target.exists() {
            return true;
        }
        if !target.exists() {
            return true;
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    // 复核：remove_dir_all 可能报错但已删掉大部分；目录还在才算失败
    !target.exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_exe(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("zcode-pet.exe"), b"").unwrap();
    }

    #[test]
    fn 清理严格更旧同级目录_保留自己与更新() {
        let root = std::env::temp_dir().join(format!("zpet-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let plugin = root.join("cache").join("zcode-pet");
        for v in ["0.1.0", "0.2.8", "0.3.0", "0.4.0"] {
            std::fs::create_dir_all(plugin.join(v).join("assets")).unwrap();
            std::fs::write(plugin.join(v).join("assets").join("x.txt"), b"x").unwrap();
        }
        let own = plugin.join("0.3.0").join("zcode-pet.exe");
        std::fs::write(&own, b"").unwrap();
        // 无关目录不认
        std::fs::create_dir_all(plugin.join("app")).unwrap();

        let removed = cleanup_stale_siblings(&own);
        assert_eq!(removed, vec!["0.1.0".to_string(), "0.2.8".to_string()]);
        assert!(!plugin.join("0.1.0").exists());
        assert!(!plugin.join("0.2.8").exists());
        assert!(plugin.join("0.3.0").exists(), "绝不能删自己");
        assert!(plugin.join("0.4.0").exists(), "更新版本不能删");
        assert!(plugin.join("app").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn 源码开发版目录名不是版本号时不动作() {
        let root = std::env::temp_dir().join(format!("zpet-cache-dev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("rust").join("target").join("release");
        mk_exe(&dir);
        std::fs::create_dir_all(root.join("rust").join("target").join("0.1.0")).unwrap();
        let removed = cleanup_stale_siblings(&dir.join("zcode-pet.exe"));
        assert!(removed.is_empty());
        assert!(root.join("rust").join("target").join("0.1.0").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
