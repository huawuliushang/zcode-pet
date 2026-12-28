//! 公共小工具：仓库定位 / cargo 探测 / 进程编排 / 目录体积。
//!
//! 原本散在 scripts/*.mjs 里（Node），2026-12 去 Node 化时随编排一起搬进 xtask。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// 仓库根（zcode-pet/）。xtask 编译期路径 = <仓库根>/rust/crates/xtask，向上找含
/// 默认配置的那层即可定位；主程序的 `ZCODE_PET_ROOT` 语义不掺和——编排只认源码仓布局。
pub fn root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        for dir in manifest.ancestors().skip(1) {
            if dir.join("assets").join("config.default.jsonc").is_file() {
                return dir.to_path_buf();
            }
        }
        eprintln!(
            "[xtask] 从 {} 向上找不到 assets/config.default.jsonc——不在源码仓里跑？",
            manifest.display()
        );
        std::process::exit(1);
    })
    .as_path()
}

/// Node `os.homedir()` 的替代：Windows 读 USERPROFILE，其余读 HOME。
/// 不引 dirs crate——这两个环境变量覆盖了本工具的全部场景。
pub fn home_dir() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => {
            eprintln!("[xtask] 读不到 {var}，定位不了用户主目录。");
            std::process::exit(1);
        }
    }
}

/// 平台可执行文件名（build / build-plugin / install 共用）。
pub fn bin_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

/// 找 cargo。`cargo xtask` 场景下 CARGO 环境变量必然有（cargo 拉起子进程时注入）；
/// 直接跑编译好的 xtask exe 时按原 build-rust.mjs 的兜底口径回落 ~/.cargo/bin，
/// 最后才交给 PATH 搜索。
pub fn cargo_exe() -> PathBuf {
    if let Ok(p) = std::env::var("CARGO")
        && !p.is_empty()
    {
        return PathBuf::from(p);
    }
    let name = if cfg!(windows) { "cargo.exe" } else { "cargo" };
    let candidate = home_dir().join(".cargo").join("bin").join(name);
    if candidate.is_file() {
        return candidate;
    }
    PathBuf::from(name)
}

/// 起一个 cargo 子进程，PATH 前置 cargo 所在目录。原 build-rust.mjs 说明：npm 经
/// cmd.exe 跑脚本看不到用户级 PATH 更新；cargo xtask 场景下只剩「直接跑 xtask exe」
/// 的兜底意义，保留是因为 cargo test/clippy 还要找同目录的 rustc。
pub fn cargo_command(cargo: &Path) -> Command {
    let mut cmd = Command::new(cargo);
    if let Some(dir) = cargo.parent() {
        let mut paths = vec![dir.to_path_buf()];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        if let Ok(joined) = std::env::join_paths(&paths) {
            cmd.env("PATH", joined);
        }
    }
    cmd
}

/// 跑一条命令并 inherit stdio，返回退出码（信号终止按 1，与原 JS `status ?? 1` 同口径）。
pub fn run_forward(cmd: &mut Command) -> i32 {
    match cmd.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("[xtask] 启动 {} 失败：{e}", cmd.get_program().to_string_lossy());
            1
        }
    }
}

/// 递归求目录字节数。量不出按 0 报（原 clean-plugin-cache.mjs 的口径）。
pub fn dir_size(dir: &Path) -> u64 {
    fn inner(dir: &Path, total: &mut u64) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                inner(&entry.path(), total)?;
            } else {
                *total += entry.metadata()?.len();
            }
        }
        Ok(())
    }
    let mut total = 0;
    let _ = inner(dir, &mut total);
    total
}

/// MB 展示口径（一位小数），与原脚本 `(bytes / 1024 / 1024).toFixed(1)` 一致。
pub fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}
