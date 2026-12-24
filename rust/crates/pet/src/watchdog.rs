//! 生命周期看门狗：把桌宠绑到 ZCode 宿主上（RUST-REWRITE.md §4.6 生命周期）。
//!
//! 规则（与 Electron 版 shared/lifecycle 口径一致）：
//!   - `ZCODE_PET_BOUND_TO_ZCODE=1` 时才启用；手动启动（无该 env）保持独立常驻；
//!   - `ZCODE_PET_OWNER_PID` 显式绑定：只探这个 PID，死了立即退出；非法值忽略；
//!   - 自动绑定：每 2s 一次 tasklist 扫描取最小 ZCode.exe PID（连续 3 次找不到 → 退出；
//!     ZCode 重启找到新 PID 自动改绑；2s 内不并发扫描——单线程循环天然满足）。
//!
//! 解析器（parse_pid / pick_zcode_pid）在 core::lifecycle，有测试钉住。

use std::process::Command;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use zcode_pet_core::lifecycle::{parse_pid, pick_zcode_pid};

use crate::platform;

/// 探活周期（ms）
pub const POLL_MS: u64 = 2000;
/// 连续找不到 ZCode 多少次后退出
pub const MISS_LIMIT: u32 = 3;

/// 当前绑定的 ZCode PID（-1 = 尚未绑定/未知）；`/state` 的 lifecycle.ownerPid 读它。
static OWNER_PID: AtomicI64 = AtomicI64::new(-1);

fn store_owner(pid: Option<i64>) {
    OWNER_PID.store(pid.unwrap_or(-1), Ordering::Relaxed);
}

/// 是否处于「跟随 ZCode 生命周期」的绑定模式（`ZCODE_PET_BOUND_TO_ZCODE=1`）。
pub fn is_bound() -> bool {
    std::env::var("ZCODE_PET_BOUND_TO_ZCODE").map(|v| v == "1").unwrap_or(false)
}

/// 当前绑定到的 ZCode PID（None = 未绑定/未探测到）。`/state` 排查用。
pub fn owner_pid() -> Option<i64> {
    let v = OWNER_PID.load(Ordering::Relaxed);
    (v >= 0).then_some(v)
}

/// 若处于绑定模式则启动后台看门狗线程（非绑定模式什么都不做）。
pub fn spawn_if_bound() {
    if !is_bound() {
        return;
    }
    let explicit = parse_pid(std::env::var("ZCODE_PET_OWNER_PID").ok().as_deref());
    store_owner(explicit);
    let _ = std::thread::Builder::new()
        .name("watchdog".into())
        .spawn(move || watch_loop(explicit));
}

fn watch_loop(explicit: Option<i64>) {
    let mut bound_pid: Option<i64> = explicit;
    let mut misses: u32 = 0;
    loop {
        std::thread::sleep(Duration::from_millis(POLL_MS));
        if let Some(pid) = bound_pid
            && !platform::process_alive(pid) {
                if explicit.is_some() {
                    // 显式绑定：死了立即退（不重扫）
                    std::process::exit(0);
                }
                // 自动绑定：丢失当前 PID → 回扫描（下一拍重找并改绑）
                bound_pid = None;
                store_owner(None);
            }
        if bound_pid.is_none() {
            match scan_zcode_pid() {
                Some(pid) => {
                    bound_pid = Some(pid);
                    store_owner(Some(pid));
                    misses = 0;
                }
                None => {
                    misses += 1;
                    if explicit.is_none() && misses >= MISS_LIMIT {
                        std::process::exit(0);
                    }
                }
            }
        }
    }
}

/// 跑一次 tasklist 取 ZCode.exe 最小 PID（解析口径在 core::lifecycle，有测试）。
fn scan_zcode_pid() -> Option<i64> {
    let mut cmd = Command::new("tasklist");
    cmd.args(["/FO", "CSV", "/NH"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    pick_zcode_pid(&text)
}
