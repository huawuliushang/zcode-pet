//! 素材校验（原 scripts/check-assets.mjs）：确认**被引用的每一个动画名**都有对应的
//! assets/webm/<名>.webm。
//!
//! 为什么需要：动画名是字符串，写错一个字的症状是「点下去没反应」，编译期和类型
//! 检查都抓不到。这里在 verify 里做一次静态核对。
//!
//! 动画名的出处：
//!   - assets/config.default.jsonc 的 animations 段（idle/turn/drag/moveLeft/moveRight/
//!     三个池/events 映射）——JSONC 去注释后真解析（复用 core::config::parse_jsonc_text，
//!     与主程序同一份解析器，不再像原 JS 那样另写一份去注释器）；
//!   - rust/crates/core/src/actions.rs：`MENU_ACTIONS` 点播目录（`anim: "xxx"`）与
//!     `functional_anim_label` 的功能位动画名（`"xxx" =>`）。两条模式手写字符串扫描，
//!     不为这一处引 regex。
//!
//! 素材目录为空（克隆后未跑转码脚本）按降级处理：提示 + 退出 0；部分缺失才报错退出 1。

use std::collections::BTreeSet;
use std::path::Path;

use zcode_pet_core::config::parse_jsonc_text;

pub fn run(root: &Path) -> i32 {
    let webm_dir = root.join("assets").join("webm");
    let mut available = BTreeSet::new();
    if let Ok(entries) = std::fs::read_dir(&webm_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(stem) = name.strip_suffix(".webm") {
                available.insert(stem.to_string());
            }
        }
    }

    let mut referenced = BTreeSet::new();

    // ---------- 默认配置的 animations 段 ----------
    let config_path = root.join("assets").join("config.default.jsonc");
    let src = match std::fs::read_to_string(&config_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[check-assets] 读不到 {}: {e}", config_path.display());
            return 1;
        }
    };
    let config = match parse_jsonc_text(&src) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[check-assets] 解析 {}: {e}", config_path.display());
            return 1;
        }
    };
    let Some(anims) = config.get("animations").and_then(|v| v.as_object()) else {
        eprintln!("[check-assets] 默认配置缺 animations 段");
        return 1;
    };
    for key in ["idle", "turn", "drag", "moveLeft", "moveRight"] {
        if let Some(name) = anims.get(key).and_then(|v| v.as_str())
            && !name.is_empty()
        {
            referenced.insert(name.to_string());
        }
    }
    for key in ["clickResponses", "randomActions", "noMirror"] {
        if let Some(pool) = anims.get(key).and_then(|v| v.as_array()) {
            for n in pool {
                if let Some(s) = n.as_str()
                    && !s.is_empty()
                {
                    referenced.insert(s.to_string());
                }
            }
        }
    }
    if let Some(events) = anims.get("events").and_then(|v| v.as_object()) {
        for name in events.values().filter_map(|v| v.as_str()) {
            if !name.is_empty() {
                referenced.insert(name.to_string());
            }
        }
    }

    // ---------- Rust 侧点播目录 + 功能位动画名 ----------
    let actions_path = root.join("rust").join("crates").join("core").join("src").join("actions.rs");
    let actions_text = match std::fs::read_to_string(&actions_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[check-assets] 读不到 {}: {e}", actions_path.display());
            return 1;
        }
    };
    scan_anim_refs(&actions_text, &mut referenced);

    let missing: Vec<&String> = referenced.difference(&available).collect();

    if available.is_empty() {
        eprintln!(
            "[check-assets] 降级：assets/webm 为空——共 {} 个引用待补。\
             跑 `cargo xtask port-glm <素材源发行包路径>` 转码，或放自制 webm（见 README）。",
            referenced.len()
        );
        return 0;
    }
    if !missing.is_empty() {
        eprintln!("[check-assets] 引用了不存在的动画：");
        for n in missing {
            eprintln!("  - {n}");
        }
        eprintln!("\n把对应的 webm 放进 assets/webm/，或改掉引用。");
        return 1;
    }
    println!(
        "[check-assets] OK —— {} 个引用全部有对应素材（共 {} 个可用动画）",
        referenced.len(),
        available.len()
    );
    0
}

/// 等价于原 JS 的两条正则：`anim:\s*"([a-z0-9-]+)"` 与 `"([a-z0-9-]+)"\s*=>`。
/// 动画名约定只含 [a-z0-9-]，按这个约束扫字符串字面量即可，语义与正则一致。
fn scan_anim_refs(text: &str, out: &mut BTreeSet<String>) {
    let bytes = text.as_bytes();
    let is_name_char = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';

    // 从 start_quote 处的 `"` 读一个完整的 [a-z0-9-]+ 字面量，返回（名字，收尾下标）。
    // 字面量里混了别的字符或没闭合都返回 None——与正则「整体匹配失败」同口径。
    let read_name = |start_quote: usize| -> Option<(String, usize)> {
        let mut j = start_quote + 1;
        while j < bytes.len() && is_name_char(bytes[j]) {
            j += 1;
        }
        if j > start_quote + 1 && j < bytes.len() && bytes[j] == b'"' {
            Some((String::from_utf8_lossy(&bytes[start_quote + 1..j]).into_owned(), j + 1))
        } else {
            None
        }
    };

    let mut i = 0;
    while i < bytes.len() {
        // 注意必须按字节比对、不能 text[i..] 切片——i 逐字节推进，切在多字节
        // 字符（中文注释）中间会 panic（本机首跑就踩了「位于 '「' 内」）
        if bytes[i..].starts_with(b"anim:") {
            let mut j = i + 5;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"'
                && let Some((name, end)) = read_name(j)
            {
                out.insert(name);
                i = end;
                continue;
            }
        } else if bytes[i] == b'"'
            && let Some((name, end)) = read_name(i)
        {
            let mut j = end;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if bytes[j..].starts_with(b"=>") {
                out.insert(name);
                i = end;
                continue;
            }
        }
        i += 1;
    }
}
