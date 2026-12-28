//! 构建与运行（原 scripts/build-rust.mjs + start.mjs）。

use std::process::Command;

use crate::util;

/// 构建 release：同时构建主程序 zcode-pet（GUI 桌宠）+ zcode-pet-hook（极小 hook 入口）。
///
/// 为什么 hook 不直接走 `zcode-pet.exe hook` 子命令：主程序链接了 egui/托盘/SQLite 等
/// 一大套依赖，单次进程启动 ~80ms；hook 挡在每次工具调用前必须 ≤5ms，独立小 exe
/// 实测 ~4ms。构建产物：`rust/target/release/` 下的两个 exe（`hook` 子命令仍在主 exe 里）。
pub fn build(extra_args: &[String]) -> i32 {
    let root = util::root();
    let rust_dir = root.join("rust");
    let cargo = util::cargo_exe();
    let mut cmd = util::cargo_command(&cargo);
    cmd.current_dir(&rust_dir)
        .args(["build", "--release", "-p", "zcode-pet", "-p", "zcode-pet-hook"])
        .args(extra_args);
    let extra_display = extra_args.join(" ");
    println!(
        "[build] {} build --release -p zcode-pet -p zcode-pet-hook {}（cwd={}）",
        cargo.display(),
        extra_display,
        rust_dir.display()
    );
    match cmd.status() {
        Ok(status) if status.success() => 0,
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("[build] 启动 cargo 失败：{e}");
            eprintln!("[build] 请安装 Rust 工具链（https://rustup.rs），并确保 cargo 在 PATH。");
            1
        }
    }
}

/// 构建后直接运行桌宠（原 start.mjs）。
///
/// 注意单实例语义：已有 zcode-pet 在跑（或 ZCode 插件的桌宠在跑）时新实例会把
/// 「显示桌宠」信号发给已有实例后退出，不会出现两只宠物。要重启开发版请先从托盘
/// 「退出」已有实例。这里启动的实例不设 `ZCODE_PET_BOUND_TO_ZCODE`，是独立常驻模式。
pub fn start(extra_args: &[String]) -> i32 {
    let code = build(&[]);
    if code != 0 {
        return code;
    }
    let root = util::root();
    let exe = root
        .join("rust")
        .join("target")
        .join("release")
        .join(util::bin_name("zcode-pet"));
    if !exe.is_file() {
        eprintln!("[start] 构建完成但找不到 {}", exe.display());
        return 1;
    }
    let mut cmd = Command::new(&exe);
    cmd.args(extra_args);
    match cmd.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("[start] 启动失败：{e}");
            1
        }
    }
}
