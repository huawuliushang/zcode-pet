//! zcode-pet 的 hook 逻辑（RUST-REWRITE.md Phase 0 起步 / Phase 5 并入主 exe）。
//!
//! 这个 crate 仍独立成 lib：主程序 `zcode-pet.exe hook` 子命令与独立回落二进制
//! `zcode-pet-hook.exe` 跑的是同一份代码。它挡在 ZCode 每次工具调用之前，**必须秒回**：
//!
//!   1. stdout 严格为空——ZCode 会把 stdout 解析成 JSON 校验，多一个字符都算失败；
//!   2. 任何异常都吞掉；
//!   3. 退出码永远是 0。
//!
//! 事件流向：stdin JSON → 提取顶层 `hook_event_name` →
//! `POST http://127.0.0.1:{port}/event`（800ms 超时、不等响应体）→
//! 仅 `SessionStart` 投递失败时 detached 拉起桌宠。
//!
//! 按风险表保持**零外部依赖**：JSON 只做顶层键提取（透传原文拼接请求体），
//! HTTP 用 std TcpStream 手写一条 `Connection: close` 的 POST。

pub mod event;
pub mod hooklog;
pub mod launch;
pub mod launcher;
pub mod net;
pub mod startup;

use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// stdin 兜底时长：与旧 notify.mjs 的 `setTimeout(300)` 同口径——某些宿主不关闭 stdin。
pub const STDIN_CAP: Duration = Duration::from_millis(300);

/// 桥端口。主程序桥固定 7411（见 RUST-REWRITE.md §3.5）；`ZCODE_PET_PORT` 兼容保留：
/// 非法值一律回落 7411。
pub fn bridge_port() -> u16 {
    std::env::var("ZCODE_PET_PORT")
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
        .unwrap_or(7411)
}

/// hook 进程的插件根（给独立 hook exe 回落用）：新布局主 exe 就在插件根（返回它自己），
/// 旧/开发布局 exe 在 `<plugin>/hooks/` 下则上溯一层。
fn plugin_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    if dir.join("assets").join("config.default.jsonc").exists() {
        return Some(dir.to_path_buf());
    }
    dir.parent().map(|p| p.to_path_buf())
}

/// 一次完整 hook 执行（panic 也被 main 兜住，这里只写正常路径）。
pub fn run() {
    let raw = read_stdin_capped(STDIN_CAP);

    // 载荷里没有顶层事件名：没有东西可推，直接放弃（等价旧 notify.mjs 的 return）。
    let Some(event) = event::extract_event_name(&raw) else {
        return;
    };

    let body = event::build_body(event, raw.trim());
    let delivered = net::post_event(bridge_port(), &body);

    // 只有新会话才自动拉起：用户在托盘主动退出后，不会被下一次工具调用弹回来。
    // SessionStart 是低频事件，分支展开只为留取证痕迹。
    if event == "SessionStart" {
        let root = plugin_root();
        let user_data = startup::user_data_dir();
        // 每次 SessionStart 都刷新桌面启动器指针（即使不走自启）：关掉 withZcode 的用户靠
        // 桌面图标启动，插件升级换版本目录后，指针也要跟着指到新版本。
        if let Some(dir) = root.as_deref() {
            let exe = dir.join("zcode-pet.exe");
            if launch::is_usable_pet_exe(&exe) {
                let _ = startup::write_pointer_if_changed(&user_data, &exe);
            }
        }
        if delivered {
            hooklog::record("session-start: 桌宠已在运行，仅转发事件");
        } else if autostart_disabled() {
            hooklog::record("session-start: ZCODE_PET_DISABLE_AUTOSTART=1，跳过自启");
        } else if !startup::read_with_zcode(&user_data) {
            hooklog::record("session-start: 配置 startup.withZcode=false，跳过自启");
        } else {
            match launch::launch_pet(root.as_deref()) {
                launch::LaunchOutcome::Launched { exe, pid } => {
                    hooklog::record(&format!("launch: {} pid={pid}", exe.display()));
                }
                launch::LaunchOutcome::NoRuntime => {
                    hooklog::record("launch-skip: 找不到桌宠可执行体（zcode-pet.exe 或 assets 哨兵缺失）");
                }
                launch::LaunchOutcome::SpawnError(err) => {
                    hooklog::record(&format!("launch-throw: {err}"));
                }
            }
        }
    }
}

/// `ZCODE_PET_DISABLE_AUTOSTART` 的 JS 真值语义：空字符串算「没设」，
/// 非空（包括 "0"）都算关掉自启——与 notify.mjs 的 `if (process.env.X)` 一致。
fn autostart_disabled() -> bool {
    std::env::var_os("ZCODE_PET_DISABLE_AUTOSTART").is_some_and(|v| !v.is_empty())
}

/// 读 stdin 全部内容，最多等 `cap`：EOF 先到就用完整数据，300ms 兜底先到就用已有字节。
/// notify.mjs 的 `end` 事件与 setTimeout 赛跑正是这个语义。
/// 读到非法 UTF-8 用 lossy 容错（含非法字节时 JSON 提取必然失败，与解析失败同路）。
fn read_stdin_capped(cap: Duration) -> String {
    let buf = Arc::new(Mutex::new(Vec::new()));
    // 只在「读到 EOF / 出错」时发信号：中途发会让 300ms 上限形同虚设。
    let (tx, rx) = mpsc::channel::<()>();
    {
        let buf = Arc::clone(&buf);
        thread::spawn(move || {
            let mut buf = match buf.lock() {
                Ok(b) => b,
                Err(_) => return, // 主线程已放弃（超时取走后中毒）：静默收摊
            };
            let mut stdin = std::io::stdin().lock();
            let mut chunk = [0u8; 8192];
            loop {
                match stdin.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            drop(buf);
            let _ = tx.send(());
        });
    }
    let _ = rx.recv_timeout(cap);
    let bytes = buf.lock().map(|b| b.clone()).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}
