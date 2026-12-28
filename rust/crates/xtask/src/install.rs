//! 把 zcode-pet 的 hooks 装进 ZCode 用户配置（~/.zcode/cli/config.json）
//! （原 scripts/install-plugin.mjs）。
//!
//! 为什么还保留这条路：本地开发时改一行 hook 就要重新打包 30MB 的插件太麻烦；
//! 配置文件的 hooks 段是 ZCode 文档里支持的正式入口，改完下次会话即生效。
//! 面向用户安装请优先用 `cargo xtask build-plugin` + 本地插件市场（见 README）。
//! 注意：两种方式不要同时装，否则同一事件会被上报两次——所以检测到市场里已装
//! zcode-pet 时本命令直接拒绝安装，确实要临时双装请显式加 --force。
//!
//! 安全措施（这个命令会改用户的全局配置，必须小心）：
//!   - 写之前先备份成 config.json.zcode-pet.bak（覆盖上一次的备份）
//!   - 只动 hooks 段里**自己写的条目**（按 args/command 里是否含 zcode-pet 识别），
//!     别人的 hook 原样保留
//!   - 写之前把 hooks.enabled 置 true（配置文件的 hook 默认是关的，不置 true 整段不执行）
//!   - 写完立刻读回来重新 parse 一次，parse 失败就回滚
//!
//! serde_json 必须开 preserve_order：Map 默认 BTreeMap 会把用户的 config.json 整篇
//! 按字母序重排，语义没变但 diff 全是噪音；JS 版靠 JSON.stringify 的插入序天然保序。

use std::path::PathBuf;

use serde_json::{json, Map, Value};

use crate::util;

/// ZCode 支持的七个事件（与本项目 hooks.json 严格一致）。
const EVENTS: [&str; 7] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PermissionRequest",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
];

pub fn run(args: &[String], uninstall_alias: bool) -> i32 {
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let uninstall = uninstall_alias || args.iter().any(|a| a == "--uninstall");
    let force = args.iter().any(|a| a == "--force");

    let root = util::root();
    let config_path = util::home_dir().join(".zcode").join("cli").join("config.json");
    // Phase 5（RUST-REWRITE.md）：hook 是独立的极小 exe（~4ms/次）——主 exe 链接
    // egui/托盘/SQLite 后仅进程初始化就 ~80ms，不能走 hook 热路径。全局 hooks 直指
    // 构建产物 rust/target/release/zcode-pet-hook.exe；`cargo xtask build` 重建后无需再拷。
    let hook_exe = root
        .join("rust")
        .join("target")
        .join("release")
        .join(util::bin_name("zcode-pet-hook"));

    if !config_path.is_file() {
        eprintln!("[install] 找不到 ZCode 配置：{}", config_path.display());
        eprintln!("先启动一次 ZCode 客户端让它生成配置，再回来跑这个命令。");
        return 1;
    }

    // hook exe 还没构建就直说，别把一个指到不存在文件的 hooks 段写进全局配置
    if !uninstall && !hook_exe.is_file() {
        eprintln!("[install] 找不到 hook 入口：{}", hook_exe.display());
        eprintln!("[install] 先运行 cargo xtask build（需要 Rust 工具链，见 rust/ 目录）。");
        return 1;
    }

    // 已装插件时拒绝再写全局 hooks：两套同时生效会让每个事件上报两次。
    if !uninstall && !force
        && let Some((id, install_path)) = find_installed_pet()
    {
        eprintln!("[install] 检测到市场里已安装 {}。", id.unwrap_or_else(|| "zcode-pet".into()));
        eprintln!("[install] 位置：{}", install_path.unwrap_or_else(|| "(未知)".into()));
        eprintln!("[install] 插件 hooks 与全局 hooks 同时生效会让每个事件上报两次；");
        eprintln!("          保留插件 hooks 就不要装全局 hooks。确实要临时双装请加 --force。");
        return 1;
    }

    let raw = match std::fs::read_to_string(&config_path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[install] 读不到配置文件：{e}");
            return 1;
        }
    };
    let mut config: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[install] 配置文件不是合法 JSON，不敢动它：{e}");
            return 1;
        }
    };
    let Some(config_obj) = config.as_object_mut() else {
        eprintln!("[install] 配置文件顶层不是 JSON 对象，不敢动它。");
        return 1;
    };

    // 取 hooks 段；不是对象（或缺失）就换成一个新空对象（与 JS `typeof === 'object' ? : {}` 同义）
    if !config_obj.get("hooks").is_some_and(Value::is_object) {
        config_obj.insert("hooks".to_string(), Value::Object(Map::new()));
    }
    {
        let hooks = config_obj.get_mut("hooks").and_then(Value::as_object_mut).expect("hooks 已确保为对象");
        if !hooks.get("events").is_some_and(Value::is_object) {
            hooks.insert("events".to_string(), Value::Object(Map::new()));
        }
    }

    // 本项目的 hook 条目。hook 小 exe 直调，不经过 cmd.exe / Node。
    let hook_entry = json!({
        "type": "process",
        "command": hook_exe.display().to_string(),
        "args": [],
        "timeoutMs": 2500
    });

    // 逐事件改写
    {
        let events = config_obj
            .get_mut("hooks")
            .and_then(Value::as_object_mut)
            .expect("hooks 已确保为对象")
            .get_mut("events")
            .and_then(Value::as_object_mut)
            .expect("events 已确保为对象");
        for name in EVENTS {
            let groups: Vec<Value> = events.get(name).and_then(Value::as_array).cloned().unwrap_or_default();
            // 先剔掉我们之前写过的条目（幂等）；旧条目（args 里的 notify.mjs / 独立 hook exe）
            // 与新条目（主 exe + hook）都要认
            let mut cleaned: Vec<Value> = Vec::new();
            for g in groups {
                let Some(obj) = g.as_object() else { continue };
                let inner: Vec<Value> = obj
                    .get("hooks")
                    .and_then(Value::as_array)
                    .map(|hs| hs.iter().filter(|h| !is_ours(h)).cloned().collect())
                    .unwrap_or_default();
                if inner.is_empty() {
                    continue;
                }
                let mut new_obj = obj.clone();
                new_obj.insert("hooks".to_string(), Value::Array(inner));
                cleaned.push(Value::Object(new_obj));
            }

            if uninstall {
                if cleaned.is_empty() {
                    // shift_remove 保持其余键的相对顺序（swap_remove 会乱序）
                    events.shift_remove(name);
                } else {
                    events.insert(name.to_string(), Value::Array(cleaned));
                }
            } else {
                cleaned.push(json!({ "hooks": [hook_entry.clone()] }));
                events.insert(name.to_string(), Value::Array(cleaned));
            }
        }
    }

    let hooks = config_obj.get_mut("hooks").and_then(Value::as_object_mut).expect("hooks 已确保为对象");
    if uninstall {
        // 只剩空对象就把整个 hooks 段收掉，恢复成没装过的样子
        let events_empty = hooks.get("events").and_then(Value::as_object).is_none_or(Map::is_empty);
        if events_empty {
            hooks.shift_remove("events");
        }
        if hooks.is_empty() {
            config_obj.shift_remove("hooks");
        }
    } else {
        hooks.insert("enabled".to_string(), Value::Bool(true));
    }

    let next = serde_json::to_string_pretty(&config).expect("Value 序列化不会失败");

    if dry_run {
        println!("[install] --dry-run，将写入：");
        println!("{next}");
        return 0;
    }

    // 备份 → 写 → 读回校验（失败回滚）
    let bak_path: PathBuf = config_path.with_extension("json.zcode-pet.bak");
    if let Err(e) = std::fs::copy(&config_path, &bak_path) {
        eprintln!("[install] 备份失败，不敢动配置：{e}");
        return 1;
    }
    if let Err(e) = std::fs::write(&config_path, next.as_bytes()) {
        eprintln!("[install] 写入失败：{e}");
        return 1;
    }
    let readback: Result<(), String> = match std::fs::read_to_string(&config_path) {
        Ok(s) => serde_json::from_str::<Value>(&s).map(|_| ()).map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    if let Err(e) = readback {
        let _ = std::fs::copy(&bak_path, &config_path);
        eprintln!("[install] 写回后校验失败，已回滚：{e}");
        return 1;
    }

    if uninstall {
        println!("[install] 已移除 zcode-pet 的 hooks。");
        println!("（备份留在 {}）", bak_path.display());
    } else {
        println!("[install] 已装好。ZCode 下次启动时会调用：");
        println!("           {}", hook_exe.display());
        println!("（备份留在 {}）", bak_path.display());
        println!("[install] 桌宠没开也不影响 ZCode —— 连不上时 hook 直接静默退出。");
    }
    0
}

/// 市场里已经装了 zcode-pet 吗（任意 marketplace）？读不到/坏 JSON 都当没装。
/// 返回 (id, installPath)。
fn find_installed_pet() -> Option<(Option<String>, Option<String>)> {
    let path = util::home_dir()
        .join(".zcode")
        .join("cli")
        .join("plugins")
        .join("installed_plugins.json");
    let text = std::fs::read_to_string(path).ok()?;
    let data: Value = serde_json::from_str(&text).ok()?;
    let plugins = data.get("plugins").and_then(Value::as_array)?;
    plugins
        .iter()
        .find(|p| {
            p.get("name").and_then(Value::as_str) == Some("zcode-pet")
                || p.get("id").and_then(Value::as_str).is_some_and(|s| s.starts_with("zcode-pet@"))
        })
        .map(|p| {
            (
                p.get("id").and_then(Value::as_str).map(String::from),
                p.get("installPath").and_then(Value::as_str).map(String::from),
            )
        })
}

/// 判断一条 hook 是不是我们写的（按 args/command 里含 zcode-pet 子串）。
fn is_ours(h: &Value) -> bool {
    let Some(obj) = h.as_object() else { return false };
    let args_hit = obj
        .get("args")
        .and_then(Value::as_array)
        .is_some_and(|args| args.iter().any(|a| a.as_str().is_some_and(|s| s.contains("zcode-pet"))));
    let command = obj.get("command").and_then(Value::as_str).unwrap_or("");
    args_hit || command.contains("zcode-pet")
}
