//! SessionStart 自启：桥没在监听时把桌宠拉起来（Phase 5 起拉的是 **Rust 主 exe**）。
//!
//! 启动链路（Phase 5 实测后的回落形态）：
//!
//!   - hooks.json 实际直指 `${ZCODE_PLUGIN_ROOT}\zcode-pet-hook.exe`（无 args）——
//!     主 exe 进程初始化 ~80ms（25 个导入 DLL），不能上工具调用热路径；
//!     `zcode-pet.exe hook` 子命令保留作备用入口（下面的注释是当时备选方案存档）；
//!   - hook 模式的 `current_exe` 就是桌宠主 exe 本身：SessionStart 投递失败时，
//!     **无参重起同一个 exe** 即进入 GUI 主程序——不再需要单独拷一份 hook 二进制；
//!   - 彻底删掉了 Electron 时代的运行时哨兵（icudtl.dat / v8_context_snapshot.bin）、
//!     `default_app.asar.pack` 还原与 `runtime/` 目录。
//!
//! 判据：`assets/config.default.jsonc` 存在（与主程序 `find_root_dir` 同源）——只看 exe
//! 存在会把「exe 拷了、assets 没拷」的半残目录当可用，启动后静默失败查不到原因。
//!
//! 子进程仍剔除 `ELECTRON_RUN_AS_NODE` / `NODE_OPTIONS`（宿主链路可能注入的环境变量，
//! 留着只会污染子进程），并设置 `ZCODE_PET_BOUND_TO_ZCODE=1`：桌宠是「被 ZCode 拉起来的」，
//! 主程序按 shared/lifecycle.ts 的规则跟随宿主退出/改绑。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, PartialEq)]
pub struct LaunchTarget {
    pub exe: PathBuf,
}

pub enum LaunchOutcome {
    Launched { exe: PathBuf, pid: u32 },
    /// 找不到可用的桌宠 exe + assets 组合
    NoRuntime,
    /// spawn 同步失败（Rust 没有异步 error 事件，统一落 launch-throw）
    SpawnError(String),
}

/// exe 所在目录（或最多 6 层祖先内）是否有 `assets/config.default.jsonc`。
/// 与 `app::find_root_dir` 的上溯口径一致：覆盖发行版（同目录）与源码开发版
/// （`rust/target/release/zcode-pet.exe` 上溯 4 层回到仓库根）。
pub fn exe_has_assets(exe: &Path) -> bool {
    let Some(mut dir) = exe.parent() else {
        return false;
    };
    for _ in 0..6 {
        if dir.join("assets").join("config.default.jsonc").exists() {
            return true;
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => break,
        }
    }
    false
}

/// exe 存在且旁边（或祖先目录）能找到 assets/config.default.jsonc——可启动的桌宠。
pub fn is_usable_pet_exe(exe: &Path) -> bool {
    exe.is_file() && exe_has_assets(exe)
}

/// 找要拉起的桌宠 exe：
///   1. `current_exe` 本身是主 exe（`zcode-pet.exe hook`）且能找到 assets → 重启自己进 GUI；
///   2. 独立 hook 二进制（开发/回落）→ 插件根下的 `zcode-pet.exe`。
pub fn find_launch_target(current_exe: Option<&Path>, plugin_root: Option<&Path>) -> Option<LaunchTarget> {
    if let Some(exe) = current_exe {
        let stem = exe.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if stem == "zcode-pet" && exe.exists() && exe_has_assets(exe) {
            return Some(LaunchTarget {
                exe: exe.to_path_buf(),
            });
        }
    }
    if let Some(root) = plugin_root {
        let exe = root.join("zcode-pet.exe");
        if exe.exists() && exe_has_assets(&exe) {
            return Some(LaunchTarget { exe });
        }
    }
    None
}

/// 拉起桌宠（detached + stdio 全 null）。返回结果供调用方写 hook.log。
pub fn launch_pet(plugin_root: Option<&Path>) -> LaunchOutcome {
    let current = std::env::current_exe().ok();
    let Some(target) = find_launch_target(current.as_deref(), plugin_root) else {
        return LaunchOutcome::NoRuntime;
    };
    spawn_pet(&target.exe, true)
}

/// 桌面启动器用：按指定 exe 以**非绑定**模式拉起（不跟 ZCode 生命周期）。
pub fn launch_standalone(exe: &Path) -> LaunchOutcome {
    if !is_usable_pet_exe(exe) {
        return LaunchOutcome::NoRuntime;
    }
    spawn_pet(exe, false)
}

fn spawn_pet(exe: &Path, bound: bool) -> LaunchOutcome {
    let mut cmd = Command::new(exe);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_remove("ELECTRON_RUN_AS_NODE")
        .env_remove("NODE_OPTIONS");
    if bound {
        cmd.env("ZCODE_PET_BOUND_TO_ZCODE", "1");
    } else {
        // 父进程环境若遗留绑定标记要剔除：桌面启动的实例独立常驻
        cmd.env_remove("ZCODE_PET_BOUND_TO_ZCODE");
    }
    #[cfg(windows)]
    {
        // 无控制台、独立进程组：hook/启动器自己马上退，桌宠活到用户关或 ZCode 退出。
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }

    match cmd.spawn() {
        // Child 不 wait：Windows 无僵尸问题，直接放手让它独立跑
        Ok(child) => LaunchOutcome::Launched {
            exe: exe.to_path_buf(),
            pid: child.id(),
        },
        Err(err) => LaunchOutcome::SpawnError(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    #[test]
    fn 主exe_子命令重启自己进_gui() {
        let dir = std::env::temp_dir().join(format!("zpet-launch-self-{}", std::process::id()));
        let plugin = dir.join("plugin");
        let exe = plugin.join("zcode-pet.exe");
        touch(&exe);
        touch(&plugin.join("assets").join("config.default.jsonc"));

        let target = find_launch_target(Some(&exe), Some(&plugin)).expect("主 exe 应命中自己");
        assert_eq!(target.exe, exe);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 独立_hook_走插件根下的主_exe() {
        let dir = std::env::temp_dir().join(format!("zpet-launch-root-{}", std::process::id()));
        let plugin = dir.join("plugin");
        let main_exe = plugin.join("zcode-pet.exe");
        let hook_exe = plugin.join("hooks").join("zcode-pet-hook.exe");
        touch(&main_exe);
        touch(&hook_exe);
        touch(&plugin.join("assets").join("config.default.jsonc"));

        let target = find_launch_target(Some(&hook_exe), Some(&plugin)).expect("应回落插件根主 exe");
        assert_eq!(target.exe, main_exe);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 缺资产哨兵时不算可启动() {
        let dir = std::env::temp_dir().join(format!("zpet-launch-sent-{}", std::process::id()));
        let plugin = dir.join("plugin");
        let exe = plugin.join("zcode-pet.exe");
        touch(&exe); // 故意缺 assets/config.default.jsonc
        assert_eq!(find_launch_target(Some(&exe), Some(&plugin)), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 源码开发版布局沿_exe_上溯找_assets() {
        let dir = std::env::temp_dir().join(format!("zpet-launch-dev-{}", std::process::id()));
        let repo = dir.join("repo");
        let exe = repo
            .join("rust")
            .join("target")
            .join("release")
            .join("zcode-pet.exe");
        touch(&exe);
        touch(&repo.join("assets").join("config.default.jsonc"));

        let target = find_launch_target(Some(&exe), Some(&repo.join("plugin"))).expect("开发版应命中");
        assert_eq!(target.exe, exe);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 无插件根且不是主_exe_返回无运行时() {
        assert!(matches!(launch_pet(None), LaunchOutcome::NoRuntime));
    }
}
