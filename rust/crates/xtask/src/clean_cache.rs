//! 手动清扫 ZCode 插件缓存里的 zcode-pet 旧版本副本（原 scripts/clean-plugin-cache.mjs）。
//!
//! 背景：ZCode 市场安装是按版本各缓存一份
//! （`~/.zcode/cli/plugins/cache/<marketplace>/zcode-pet/<版本>/`）且**从不删除**，
//! 每份自带主程序 + 随包素材（现在约 35MB；旧 Electron 版约 380MB）。Rust 桌宠主程序
//! 启动时会自动清比自己旧的副本（见 core::plugin_cache 与 pet 侧调用），本命令是它
//! 的人工兜底：桌宠跑在源码目录时、或者卸载插件后想收回磁盘时用它。
//!
//! 用法：
//!   cargo xtask clean-cache              各 marketplace 里只保留最新版本，删更旧的
//!   cargo xtask clean-cache --all        连最新版一起删（卸载插件后彻底清场）
//!   cargo xtask clean-cache --dry-run    只打印要删什么，不动磁盘
//!
//! 安全边界：
//!   - 只碰每个 marketplace 下名为 zcode-pet 的这一层，别的插件的缓存（官方市场等）
//!     绝不看第二眼；
//!   - 只删版本形态的目录名（semver 口径直接复用 core::plugin_cache——复制一份
//!     迟早漂移，那边还有测试钉住）；
//!   - 删之前探一下本机桌宠端口，桌宠在跑就提示——虽然正在运行的副本通常因为
//!     文件占用删不干净，但**素材是可以被删掉的**（webm 是按需读取的），删到
//!     正在跑的那份会让动画中途 404。

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use zcode_pet_core::plugin_cache::{compare_versions, parse_version, pick_stale_version_dirs};

use crate::util;

pub fn run(args: &[String]) -> i32 {
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let remove_all = args.iter().any(|a| a == "--all");

    let cache_root = util::home_dir().join(".zcode").join("cli").join("plugins").join("cache");
    let marketplaces: Vec<String> = match std::fs::read_dir(&cache_root) {
        Ok(entries) => entries
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(e) => {
            eprintln!("[clean-cache] 读不到插件缓存目录 {}：{e}", cache_root.display());
            return 1;
        }
    };

    // 汇总每个 marketplace 下 zcode-pet 的版本目录
    let mut groups: Vec<(String, std::path::PathBuf, Vec<String>)> = Vec::new();
    for market in &marketplaces {
        let plugin_dir = cache_root.join(market).join("zcode-pet");
        let Ok(entries) = std::fs::read_dir(&plugin_dir) else {
            continue; // 这个 marketplace 下没装过 zcode-pet
        };
        let versions: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| parse_version(n).is_some())
            .collect();
        if versions.is_empty() {
            continue;
        }
        let mut sorted = versions.clone();
        sorted.sort_by(|a, b| compare_versions(a, b));
        let stale = if remove_all {
            sorted
        } else {
            match sorted.last() {
                Some(keep) => pick_stale_version_dirs(&versions, keep),
                None => continue,
            }
        };
        if !stale.is_empty() {
            groups.push((market.clone(), plugin_dir, stale));
        }
    }

    if groups.is_empty() {
        println!("[clean-cache] 没有需要清理的旧版本缓存。");
        return 0;
    }

    if pet_alive() {
        eprintln!("[clean-cache] 检测到桌宠正在运行。");
        eprintln!("           正在运行的副本若在待删目录里，素材被删后动画会 404；");
        eprintln!("           建议先从托盘退出桌宠再跑一次。继续执行，5 秒后开始……");
        std::thread::sleep(Duration::from_secs(5));
    }

    let mut freed = 0u64;
    let mut failed = 0u32;
    for (market, plugin_dir, stale) in &groups {
        for name in stale {
            let target = plugin_dir.join(name);
            let size = util::dir_size(&target);
            println!(
                "[clean-cache] {} {}/{}（{}）",
                if dry_run { "将删除" } else { "删除" },
                market,
                name,
                util::mb(size)
            );
            if dry_run {
                freed += size;
                continue;
            }
            match remove_tree(&target) {
                Ok(()) => {
                    if target.exists() {
                        failed += 1;
                        eprintln!("[clean-cache] 删除未生效（rm 静默失败，可能有文件被占用）：{}", target.display());
                    } else {
                        freed += size;
                    }
                }
                Err(e) => {
                    failed += 1;
                    eprintln!("[clean-cache] 删除失败（可能有文件被占用）：{} —— {e}", target.display());
                }
            }
        }
    }

    println!(
        "[clean-cache] {} {}{}",
        if dry_run { "（dry-run）将释放" } else { "已释放" },
        util::mb(freed),
        if failed > 0 { format!("，{failed} 个目录删除失败") } else { String::new() }
    );
    0
}

/// 后序遍历删整棵目录树，单步删除带重试。
///
/// 语义照搬 clean-plugin-cache.mjs（3 次重试、200ms 间隔、ENOENT 视为已删、删后复核）。
/// 原 JS 手写遍历是为了绕 Node rmSync 在「Windows + 中文用户名路径」下静默假成功的
/// bug；Rust std::fs::remove_dir_all 没有这个毛病（RUST-REWRITE.md 有存档），但重试 +
/// 删后复核的防御语义保留——Windows 上文件被占用照样会让删除失败。
fn remove_tree(target: &Path) -> std::io::Result<()> {
    const RETRIES: u32 = 3;
    const RETRY_DELAY: Duration = Duration::from_millis(200);

    fn with_retry(op: impl Fn() -> std::io::Result<()>) -> std::io::Result<()> {
        let mut attempt = 0;
        loop {
            match op() {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
                Err(e) if attempt >= RETRIES => return Err(e),
                Err(_) => {}
            }
            attempt += 1;
            std::thread::sleep(RETRY_DELAY);
        }
    }

    let entries = match std::fs::read_dir(target) {
        Ok(es) => es,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let child = entry.path();
        if entry.file_type()?.is_dir() {
            remove_tree(&child)?;
        } else {
            with_retry(|| std::fs::remove_file(&child))?;
        }
    }
    with_retry(|| std::fs::remove_dir(target))
}

/// 桌宠事件桥是否在线（GET /state，800ms 内 200 算在跑）。探不动就当没在跑。
///
/// 不复用 hook 的 iphlpapi 快失败预检：那是为「挡在工具调用前」的热路径做的毫秒级
/// 优化，这里是开发者手动跑的一次性探测——桌宠没开时 Windows 对回环死端口吞 RST
/// （坑见 hook/src/net.rs 头注释），connect_timeout 会等满 800ms 超时后按「没在跑」
/// 处理，语义正确，只是慢半秒，可接受。
fn pet_alive() -> bool {
    use std::io::{Read, Write};
    let addr = SocketAddr::from(([127, 0, 0, 1], 7411));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(800)) else {
        return false;
    };
    if stream.set_write_timeout(Some(Duration::from_millis(800))).is_err()
        || stream.set_read_timeout(Some(Duration::from_millis(800))).is_err()
    {
        return false;
    }
    let request = "GET /state HTTP/1.1\r\nHost: 127.0.0.1:7411\r\nConnection: close\r\n\r\n";
    if stream.write_all(request.as_bytes()).is_err() || stream.flush().is_err() {
        return false;
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let head = String::from_utf8_lossy(&buf);
    head.lines().next().and_then(|line| line.split(' ').nth(1)) == Some("200")
}
