//! 桌面快捷方式与稳定启动器同步。
//!
//! 桌面图标固定是 `桌面目录\ZCode 桌宠.lnk`，指向 `<userData>/bin/zcode-pet-launcher.exe`：
//!   - 为什么不直接指向 `zcode-pet.exe`：真实安装路径在 ZCode 的版本缓存目录里
//!     （`.../plugins/cache/<市场>/zcode-pet/<版本>/`），插件升级换目录、旧目录还会被
//!     清扫删掉，直接链接升级后就成死链；
//!   - 启动器本身不带版本逻辑（极小 GUI exe，不闪控制台），按 `<userData>/launcher-target.txt`
//!     找最新桌宠 exe，指针失效时兜底扫插件缓存；所以升级后只要 hook SessionStart 或桌宠
//!     启动时刷新过指针，桌面图标就能继续用；
//!   - 图标用复制到 `<userData>/icon.ico` 的稳定副本（来自插件 `assets/icon.ico`），
//!     同样不会随版本目录清理失效；
//!   - 桌面目录走 Win32 Known Folder（`SHGetKnownFolderPath(FOLDERID_Desktop)`），兼容
//!     OneDrive 重定向与中文用户名，不硬编码 `%USERPROFILE%\Desktop`。
//!
//! 快捷方式存在与否就是「桌面图标开没开」的唯一真相：文件被用户删掉后设置页检测到不存在，
//! 再次勾选会重新复制启动器/图标并重建 `.lnk`——这里不做任何自动重建，避免违背用户意愿。

use std::path::{Path, PathBuf};

/// 桌面快捷方式文件名。
pub const SHORTCUT_NAME: &str = "ZCode 桌宠.lnk";
/// 稳定启动器文件名（与 hook crate 构建的 bin 同名）。
pub const LAUNCHER_EXE: &str = "zcode-pet-launcher.exe";
/// 快捷方式图标文件名（复制到 userData 后使用）。
pub const ICON_FILE: &str = "icon.ico";
/// 启动器在 userData 下的存放目录名。
pub const BIN_DIR: &str = "bin";

/// 桌面目录（Known Folder）；进程期内缓存，设置页每帧查勾选状态不重复走 COM 分配。
pub fn desktop_dir() -> Option<PathBuf> {
    static DESKTOP: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DESKTOP
        .get_or_init(|| {
            #[cfg(windows)]
            {
                win::desktop_dir()
            }
            #[cfg(not(windows))]
            {
                None
            }
        })
        .clone()
}

/// 桌面快捷方式完整路径。
pub fn shortcut_path() -> Option<PathBuf> {
    desktop_dir().map(|d| d.join(SHORTCUT_NAME))
}

/// 桌面快捷方式当前是否真正可用：`.lnk` 与 `<userData>/bin/zcode-pet-launcher.exe`
/// 都在才算「已创建」；少了任何一样都视为未创建，重新勾选会一起补齐重建。
pub fn shortcut_exists() -> bool {
    let Some(lnk) = shortcut_path() else {
        return false;
    };
    let user_data = zcode_pet_hook::startup::user_data_dir();
    lnk.is_file() && user_data.join(BIN_DIR).join(LAUNCHER_EXE).is_file()
}

/// 创建桌面快捷方式：复制启动器与图标到 userData 稳定路径、刷新指针、写 `.lnk`。
/// 重复调用会覆盖重建（用户删掉后再勾选走同一条路径）。
pub fn create_desktop_shortcut(user_data: &Path, root_dir: &Path, current_exe: &Path) -> Result<PathBuf, String> {
    let desktop = desktop_dir().ok_or_else(|| "找不到桌面目录（Known Folder 不可用）".to_string())?;
    create_shortcut_in(&desktop, user_data, root_dir, current_exe)
}

/// 与 [`create_desktop_shortcut`] 同逻辑，但桌面目录由调用方给（测试用临时目录，不碰真实桌面）。
fn create_shortcut_in(
    desktop: &Path,
    user_data: &Path,
    root_dir: &Path,
    current_exe: &Path,
) -> Result<PathBuf, String> {
    let launcher_src = current_exe
        .parent()
        .ok_or_else(|| "取当前程序目录失败".to_string())?
        .join(LAUNCHER_EXE);
    if !launcher_src.is_file() {
        return Err(format!(
            "找不到启动器 {}（插件目录缺少 {LAUNCHER_EXE}）",
            launcher_src.display()
        ));
    }
    let icon_src = root_dir.join("assets").join(ICON_FILE);
    if !icon_src.is_file() {
        return Err(format!(
            "找不到图标 {}（插件目录缺少 assets/{ICON_FILE}）",
            icon_src.display()
        ));
    }

    let bin_dir = user_data.join(BIN_DIR);
    let launcher_dst = bin_dir.join(LAUNCHER_EXE);
    copy_if_changed(&launcher_src, &launcher_dst)?;
    let icon_dst = user_data.join(ICON_FILE);
    copy_if_changed(&icon_src, &icon_dst)?;

    // 指针指向当前正在跑的版本：桌面图标立刻可用；后续升级由新版本启动/hook 刷新
    let _ = zcode_pet_hook::startup::write_pointer_if_changed(user_data, current_exe);

    let lnk = desktop.join(SHORTCUT_NAME);
    #[cfg(windows)]
    win::create_lnk(&lnk, &launcher_dst, &icon_dst, &bin_dir)?;
    #[cfg(not(windows))]
    return Err("仅支持 Windows".to_string());
    Ok(lnk)
}

/// 删除桌面快捷方式；返回是否真的删掉了（本来就不存在返回 false）。
pub fn remove_desktop_shortcut() -> Result<bool, String> {
    let desktop = desktop_dir().ok_or_else(|| "找不到桌面目录（Known Folder 不可用）".to_string())?;
    let lnk = desktop.join(SHORTCUT_NAME);
    match std::fs::remove_file(&lnk) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("删除快捷方式失败：{e}")),
    }
}

/// 桌宠启动时调用（best-effort，失败不打断启动）：
///   - 刷新 launcher 指针为当前运行的 exe（升级后桌面快捷方式仍指到最新版本）；
///   - 若用户已经创建过快捷方式（`bin/` 里有启动器副本），同步一份最新启动器过去。
pub fn sync_on_startup(user_data: &Path, current_exe: &Path) {
    let _ = zcode_pet_hook::startup::write_pointer_if_changed(user_data, current_exe);
    let Some(src_dir) = current_exe.parent() else {
        return;
    };
    let launcher_src = src_dir.join(LAUNCHER_EXE);
    let bin_dir = user_data.join(BIN_DIR);
    let launcher_dst = bin_dir.join(LAUNCHER_EXE);
    if launcher_src.is_file() && launcher_dst.is_file() {
        // 启动器可能正在短暂运行（双击后拉起桌宠即退出）：复制失败忽略，下次再同步
        let _ = copy_if_changed(&launcher_src, &launcher_dst);
    }
}

/// 内容不同才写，避免每次启动都重写几百 KB 的 exe 副本 / 图标。
fn copy_if_changed(src: &Path, dst: &Path) -> Result<(), String> {
    let bytes = std::fs::read(src).map_err(|e| format!("读取 {} 失败：{e}", src.display()))?;
    if let Ok(existing) = std::fs::read(dst)
        && existing == bytes
    {
        return Ok(());
    }
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建目录 {} 失败：{e}", dir.display()))?;
    }
    std::fs::write(dst, bytes).map_err(|e| format!("写入 {} 失败：{e}", dst.display()))
}

#[cfg(windows)]
mod win {
    use std::path::Path;

    use windows::core::{PCWSTR, Interface};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink};

    fn wide(path: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn desktop_dir() -> Option<std::path::PathBuf> {
        unsafe {
            let path = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).ok()?;
            let s = path.to_string().ok();
            CoTaskMemFree(Some(path.0 as *const core::ffi::c_void));
            s.map(std::path::PathBuf::from)
        }
    }

    /// 用 COM `IShellLinkW` + `IPersistFile` 写 `.lnk`。
    pub fn create_lnk(lnk: &Path, target: &Path, icon: &Path, work_dir: &Path) -> Result<(), String> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let should_uninit = hr.is_ok();
            let result = (|| -> Result<(), String> {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("创建 ShellLink 失败：{e}"))?;
                let target_w = wide(target);
                let icon_w = wide(icon);
                let work_w = wide(work_dir);
                let desc_w = wide(std::path::Path::new("ZCode 桌宠"));
                link.SetPath(PCWSTR(target_w.as_ptr()))
                    .map_err(|e| format!("设置快捷方式目标失败：{e}"))?;
                link.SetWorkingDirectory(PCWSTR(work_w.as_ptr()))
                    .map_err(|e| format!("设置工作目录失败：{e}"))?;
                link.SetDescription(PCWSTR(desc_w.as_ptr()))
                    .map_err(|e| format!("设置说明失败：{e}"))?;
                link.SetIconLocation(PCWSTR(icon_w.as_ptr()), 0)
                    .map_err(|e| format!("设置图标失败：{e}"))?;
                let persist: IPersistFile = link
                    .cast()
                    .map_err(|e| format!("获取 IPersistFile 失败：{e}"))?;
                let lnk_w = wide(lnk);
                persist
                    .Save(PCWSTR(lnk_w.as_ptr()), true)
                    .map_err(|e| format!("保存快捷方式失败：{e}"))?;
                Ok(())
            })();
            if should_uninit {
                CoUninitialize();
            }
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 快捷方式文件名固定() {
        assert_eq!(SHORTCUT_NAME, "ZCode 桌宠.lnk");
    }

    #[cfg(windows)]
    #[test]
    fn 能解析桌面目录_known_folder() {
        let dir = desktop_dir().expect("Windows 应能解析桌面 Known Folder");
        assert!(dir.is_absolute());
        assert!(shortcut_path().is_some());
    }

    #[test]
    fn 内容相同不重写文件() {
        let dir = std::env::temp_dir().join(format!("zpet-shortcut-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("a.bin");
        let dst = dir.join("b.bin");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&src, b"abc").unwrap();
        copy_if_changed(&src, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"abc");
        let before = std::fs::metadata(&dst).unwrap().modified().ok();
        copy_if_changed(&src, &dst).unwrap();
        let after = std::fs::metadata(&dst).unwrap().modified().ok();
        assert_eq!(before, after);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn 创建快捷方式全流程_复制启动器图标指针并写lnk() {
        let dir = std::env::temp_dir().join(format!("zpet-shortcut-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let desktop = dir.join("desktop");
        let user_data = dir.join("user");
        let root = dir.join("root");
        let exe_dir = root.join("plugin");
        std::fs::create_dir_all(&desktop).unwrap();
        std::fs::create_dir_all(&exe_dir).unwrap();
        let exe = exe_dir.join("zcode-pet.exe");
        std::fs::write(&exe, b"pet").unwrap();
        std::fs::write(exe_dir.join(LAUNCHER_EXE), b"launcher").unwrap();
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("assets").join("icon.ico"), b"icon").unwrap();

        let lnk = create_shortcut_in(&desktop, &user_data, &root, &exe).unwrap();
        assert!(lnk.is_file(), "应在指定桌面目录生成 .lnk");
        assert_eq!(std::fs::read(user_data.join(BIN_DIR).join(LAUNCHER_EXE)).unwrap(), b"launcher");
        assert_eq!(std::fs::read(user_data.join(ICON_FILE)).unwrap(), b"icon");
        assert_eq!(
            zcode_pet_hook::startup::read_pointer(&user_data).as_deref(),
            Some(exe.as_path())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn 生成并删除_lnk_文件() {
        let dir = std::env::temp_dir().join(format!("zpet-shortcut-lnk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("zcode-pet-launcher.exe");
        let icon = dir.join("icon.ico");
        std::fs::write(&target, b"x").unwrap();
        std::fs::write(&icon, b"x").unwrap();
        let lnk = dir.join(SHORTCUT_NAME);
        win::create_lnk(&lnk, &target, &icon, &dir).unwrap();
        assert!(lnk.is_file(), "应生成 .lnk 文件");
        assert!(std::fs::metadata(&lnk).unwrap().len() > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
