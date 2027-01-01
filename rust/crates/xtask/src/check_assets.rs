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
//!
//! 语音包对账同一轮做（[`check_voice`]）：台词 ↔ `assets/voice/<包>/<状态>/<台词>.mp3`，
//! 以及出厂预关联指向的文件是否存在。改了台词忘跑 `cargo xtask voice-pack --force` 的
//! 症状是运行期「关联失配 → 随机播」，编译期和类型检查同样抓不到。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::Value;
use zcode_pet_core::config::parse_jsonc_text;
use zcode_pet_core::types::WORK_STATES;
use zcode_pet_core::voice_pack::{DEFAULT_PACK_ID, clip_file_name, parse_builtin_packs};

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

    // ---------- 语音包对账（语音随仓库提交，不随 webm 一起降级）----------
    let voice_clips = match check_voice(root, &config) {
        Ok(n) => n,
        Err(problems) => {
            eprintln!("[check-assets] 语音包对账失败：");
            for p in &problems {
                eprintln!("  - {p}");
            }
            eprintln!(
                "\n改了台词就跑 `cargo xtask voice-pack --force` 重新合成；孤儿语音会被同一条命令清掉。"
            );
            return 1;
        }
    };
    if voice_clips == 0 {
        eprintln!("[check-assets] 语音包：没有 assets/voice 目录（语音功能会整包静音）");
    } else {
        println!("[check-assets] 语音包 OK —— {voice_clips} 句台词全部有对应 mp3，无孤儿");
    }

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

/// 语音包对账：返回对上的台词数；有任何问题 → 全部问题一起返回（一次看全）。
/// 没有 assets/voice 目录 → Ok(0)（调用方打降级提示）。核对四项：
///   - 默认内置包：config.default.jsonc 的 workStatusTexts 每句（模板占位行 `{tool}` 没有
///     固定录音稿，不合成）↔ assets/voice/default/<状态>/<台词>.mp3；
///   - 其它内置包：assets/voice/packs.json 每句 ↔ assets/voice/<id>/<状态>/<台词>.mp3，
///     清单里有包定义被跳过（非法 / 撞名）也算问题；
///   - 出厂预关联 voiceLineBindings 指向的文件必须存在；
///   - 目录里有、清单里没有的 mp3（孤儿）要报：死文件白吃包体积。
fn check_voice(root: &Path, config: &serde_json::Map<String, Value>) -> Result<usize, Vec<String>> {
    let voice_root = root.join("assets").join("voice");
    if !voice_root.is_dir() {
        return Ok(0);
    }
    let mut problems = Vec::new();
    // 包 id →（状态 → 应有的文件名，小写比对——Windows 文件名不区分大小写）
    let mut expected: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();

    let Some(default_texts) = config.get("workStatusTexts").and_then(Value::as_object) else {
        return Err(vec!["默认配置缺 workStatusTexts 段".into()]);
    };
    for w in WORK_STATES {
        let Some(lines) = default_texts.get(w.as_str()).and_then(Value::as_array) else {
            continue;
        };
        for line in lines.iter().filter_map(Value::as_str) {
            if line.contains('{') || line.trim().is_empty() {
                continue;
            }
            expected
                .entry(DEFAULT_PACK_ID.to_string())
                .or_default()
                .entry(w.as_str().to_string())
                .or_default()
                .insert(clip_file_name(line).to_lowercase());
        }
    }

    let packs_path = voice_root.join("packs.json");
    if let Ok(src) = std::fs::read_to_string(&packs_path) {
        let declared = serde_json::from_str::<Value>(&src)
            .ok()
            .and_then(|v| v.get("packs").and_then(Value::as_array).map(Vec::len))
            .unwrap_or(0);
        match parse_builtin_packs(&src) {
            Some(defs) => {
                if defs.len() != declared {
                    problems.push(format!(
                        "{} 里有 {} 个包定义非法被跳过（id / 名字 / 7 档台词 / 文件名撞名），只认出 {} 个",
                        packs_path.display(),
                        declared,
                        defs.len()
                    ));
                }
                for d in defs {
                    for w in WORK_STATES {
                        for line in d.texts_of(w.as_str()) {
                            expected
                                .entry(d.id.clone())
                                .or_default()
                                .entry(w.as_str().to_string())
                                .or_default()
                                .insert(clip_file_name(line).to_lowercase());
                        }
                    }
                }
            }
            None => problems.push(format!("{} 不是合法 JSON / 没有 packs 数组", packs_path.display())),
        }
    }

    let mut matched = 0usize;
    for (id, states) in &expected {
        for (state, want) in states {
            let dir = voice_root.join(id).join(state);
            let mut have: BTreeSet<String> = std::fs::read_dir(&dir)
                .map(|rd| {
                    rd.flatten()
                        .filter(|e| e.path().is_file())
                        .map(|e| e.file_name().to_string_lossy().to_lowercase())
                        .filter(|n| n.ends_with(".mp3"))
                        .collect()
                })
                .unwrap_or_default();
            for f in want {
                if have.remove(f) {
                    matched += 1;
                } else {
                    problems.push(format!("缺语音：{}/{state}/{f}", dir.display()));
                }
            }
            for extra in have {
                problems.push(format!("孤儿语音（清单里没有这句）：{}/{state}/{extra}", dir.display()));
            }
        }
    }

    if let Some(bindings) = config.get("voiceLineBindings").and_then(Value::as_object) {
        for (state, inner) in bindings {
            let Some(m) = inner.as_object() else {
                continue;
            };
            for (line, clip) in m {
                let Some(clip) = clip.as_str() else {
                    continue;
                };
                let path = voice_root.join(DEFAULT_PACK_ID).join(state).join(clip);
                if !path.is_file() {
                    problems.push(format!(
                        "出厂预关联指向不存在的语音：「{line}」→ {}",
                        path.display()
                    ));
                }
            }
        }
    }

    if problems.is_empty() {
        Ok(matched)
    } else {
        Err(problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("zpet-check-voice-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn touch(p: &std::path::Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }

    #[test]
    fn 语音包对账_缺文件_孤儿_预关联失配_被跳过的包都报出来() {
        let root = tree("problems");
        assert_eq!(check_voice(&root, &serde_json::Map::new()).unwrap(), 0, "没有 voice 目录 → 降级");
        let voice = root.join("assets").join("voice");
        touch(&voice.join("default/done/有录音.mp3"));
        touch(&voice.join("default/done/多出来的.mp3"));
        let mut texts = serde_json::Map::new();
        for w in WORK_STATES {
            texts.insert(w.as_str().into(), Value::Array(Vec::new()));
        }
        texts.insert("done".into(), serde_json::json!(["有录音", "没录音", "工具 {tool} 好了"]));
        let mut config = serde_json::Map::new();
        config.insert("workStatusTexts".into(), Value::Object(texts));
        config.insert(
            "voiceLineBindings".into(),
            serde_json::json!({ "done": { "有录音": "有录音.mp3", "没录音": "没录音.mp3" } }),
        );
        let problems = check_voice(&root, &config).unwrap_err();
        let joined = problems.join("\n");
        assert!(joined.contains("缺语音") && joined.contains("没录音.mp3"), "{joined}");
        assert!(joined.contains("孤儿语音") && joined.contains("多出来的.mp3"), "{joined}");
        assert!(joined.contains("出厂预关联指向不存在的语音") && joined.contains("没录音"), "{joined}");
        assert!(!joined.contains("{tool}"), "模板占位行不该要求有录音：{joined}");
        // 全部补齐 → 只剩孤儿；清掉孤儿 → OK 且计 2 句
        touch(&voice.join("default/done/没录音.mp3"));
        std::fs::remove_file(voice.join("default/done/多出来的.mp3")).unwrap();
        assert_eq!(check_voice(&root, &config).unwrap(), 2);
        // packs.json 里有非法包定义 → 被跳过也要点名
        std::fs::write(voice.join("packs.json"), r#"{"packs":[{"id":"bad"}]}"#).unwrap();
        let joined = check_voice(&root, &config).unwrap_err().join("\n");
        assert!(joined.contains("包定义非法被跳过"), "{joined}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
