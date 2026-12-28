//! 桌面快捷方式的稳定启动器入口（GUI 子系统，双击不弹控制台）。
//!
//! 只做一件事：委托 `zcode_pet_hook::launcher::run_desktop_launch()` 找最新桌宠 exe 并以
//! 独立常驻模式拉起。任何错误都吞掉、永远 exit 0（桌面图标双击场景不给用户抛黑框）。

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    let _ = zcode_pet_hook::launcher::run_desktop_launch();
    std::process::exit(0);
}
