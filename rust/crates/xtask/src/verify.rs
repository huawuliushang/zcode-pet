//! 验证链（原 scripts/verify.mjs）：
//!   1. 素材校验（check-assets，进程内直调，不再起子进程）
//!   2. `cargo test --workspace`（core / hook / pet 单测）
//!   3. `cargo clippy --workspace --all-targets -- -D warnings`（0 告警门禁）
//!   4. CHANGELOG.md 规范（子标题只允许「### 新增」/「### 修复」，见 release_notes）
//!
//! 原 JS 版备注「不混 prettier」——2026-12 去 Node 化后 prettier 已随 npm 一起移除，
//! Markdown 长文档格式靠手写自律，验证链只剩这三步。

use crate::{check_assets, release_notes, util};

pub fn run() -> i32 {
    let root = util::root();
    let rust_dir = root.join("rust");
    let cargo = util::cargo_exe();

    println!("[verify] 素材校验");
    let code = check_assets::run(root);
    if code != 0 {
        return code;
    }

    println!("[verify] 更新日志规范");
    let code = release_notes::lint_file();
    if code != 0 {
        return code;
    }

    let mut cmd = util::cargo_command(&cargo);
    cmd.current_dir(&rust_dir).args(["test", "--workspace"]);
    println!("[verify] cargo test: {} test --workspace", cargo.display());
    let code = util::run_forward(&mut cmd);
    if code != 0 {
        return code;
    }

    let mut cmd = util::cargo_command(&cargo);
    cmd.current_dir(&rust_dir)
        .args(["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]);
    println!(
        "[verify] cargo clippy: {} clippy --workspace --all-targets -- -D warnings",
        cargo.display()
    );
    let code = util::run_forward(&mut cmd);
    if code != 0 {
        return code;
    }

    println!("[verify] 全部通过");
    0
}
