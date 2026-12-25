//! zcode-pet 主程序入口（RUST-REWRITE.md Phase 4 / 5）。
//!
//! 两个入口形态（同一 exe，单文件分发）：
//!   - `zcode-pet`（无参数）：GUI 桌宠主进程 —— 窗口/舞台/桥/托盘/设置；
//!   - `zcode-pet hook`：ZCode hook 子命令（Phase 5 起 `hooks.json` 直指本 exe + `args:["hook"]`；
//!     逻辑复用 zcode-pet-hook 的 lib，与独立 hook exe 完全一致：stdout 严格为空、永远 exit 0）。
//!
//! release 构建为 GUI 子系统（`windows_subsystem = "windows"`）：常驻桌宠不闪控制台窗口；
//! hook 子命令只走 stdin/stdout 管道（由父进程重定向），不依赖控制台。debug 构建保留控制台
//! 方便看日志。GUI 子系统下 stderr 写不出去，诊断以文件日志为准（services/log.rs）。
//
// 该属性只影响 release 可执行体的 PE 子系统类型，不改变代码逻辑。

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod fonts;
mod platform;
mod services;
mod settings;
mod stage;
mod trace;
mod tray;
mod video;
mod watchdog;

fn main() {
    // 打点基准（进程创建→main）必须最先测：ZCODE_PET_TRACE=1 时才有输出，平时零开销
    crate::trace::init();
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("hook") {
        // 与独立 zcode-pet-hook.exe 同一条代码路径：静默 panic + catch_unwind + 无条件 exit(0)
        std::panic::set_hook(Box::new(|_| {}));
        let _ = std::panic::catch_unwind(zcode_pet_hook::run);
        std::process::exit(0);
    }

    if let Err(e) = app::run() {
        eprintln!("[zcode-pet] 启动失败：{e}");
        std::process::exit(1);
    }
}

