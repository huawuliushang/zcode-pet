//! `cargo xtask voice-pack`：**内置语音包生成**（← 无 Node 时代的直接 Rust 实现）。
//!
//! 目录模型（与运行期 voice.rs 一致）：assets/voice/<包 id>/<状态类型>/<台词>.mp3，
//! 类型名 = core `WORK_STATES` 的 as_str（idle/thinking/working/result/waiting/error/done），
//! 文件名 = 台词原文（经 core `voice_pack::clip_file_name` 安全化）——设置页里看到的
//! 就是这句话本身。
//!
//! 内置包分两类：
//!   - `default`（默认内置「微甜」）：台词稿 = assets/config.default.jsonc 的
//!     workStatusTexts（模板占位行 `{tool}` 等跳过不合成）。
//!   - 其他内置包（`clip` 高糖 夹子音 / `dongbei` 加辣 东北大姑娘）：台词稿 = assets/voice/packs.json
//!     ——自带一套专属台词，运行期按同一份清单显式成对播放（说到哪句播哪句）；
//!     这里补上每包的合成配方。
//!
//! 合成走 edge-tts（微软 Read Aloud 在线接口的社区客户端，免费）。配方（音色/音高/
//! 语速）锁死在下方 `recipe_for`：按包独立，整包听感统一；改动 = 该包重生成，配合
//! --force 全量重跑。生成同时做**孤儿清理**：本包类型目录里不在当前台词集合内的文件
//! 一律删除；旧平铺布局（assets/voice/<类型>/ 与根级哈希 mp3）也一并清掉——本目录
//! 是纯生成产物，死文件不清理会白白吃包体积。
//!
//! 运行前提：本机 `python -m edge_tts` 可用（`pip install edge-tts`；微软 2026-10
//! 收紧 v2 token 后需较新版本）。包随仓库提交，CI 不需要 Python。

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use zcode_pet_core::config::{assert_complete_config, parse_jsonc_text};
use zcode_pet_core::types::WORK_STATES;
use zcode_pet_core::voice_pack::{clip_file_name, parse_builtin_packs, DEFAULT_PACK_ID};

use crate::util;

/// 一个内置语音包的合成配方。
#[derive(Debug, Clone, Copy)]
struct PackRecipe {
    id: &'static str,
    voice: &'static str,
    pitch: &'static str,
    rate: &'static str,
}

/// 默认内置包（微甜）：2026-12-31 试听定版 Xiaoyi +15Hz / -6%。
const DEFAULT_RECIPE: PackRecipe = PackRecipe {
    id: DEFAULT_PACK_ID,
    voice: "zh-CN-XiaoyiNeural",
    pitch: "+15Hz",
    rate: "-6%",
};

/// 按包 id 取配方（新增 packs.json 里的内置包时在这里补一行）。
/// 返回 None = 新包没配配方（报错退出，避免悄悄用别人的声音）。
fn recipe_for(id: &str) -> Option<PackRecipe> {
    match id {
        DEFAULT_PACK_ID => Some(DEFAULT_RECIPE),
        // 高糖（夹子音）：2026-12-31 试听定版（与默认包同一音色，音调再拉高）
        "clip" => Some(PackRecipe {
            id: "clip",
            voice: "zh-CN-XiaoyiNeural",
            pitch: "+40Hz",
            rate: "-6%",
        }),
        // 加辣（东北大姑娘）：2026-12-31 试听定版 B（辽宁小北 + 语速 +12% / 音高 +6Hz）
        "dongbei" => Some(PackRecipe {
            id: "dongbei",
            voice: "zh-CN-liaoning-XiaobeiNeural",
            pitch: "+6Hz",
            rate: "+12%",
        }),
        _ => None,
    }
}

/// 一条台词是否值得进语音包：非空且不含模板占位符（`{tool}`/`{error}` 这类运行期
/// 替换行不存在固定录音稿；占位行不影响运行期——类型池是按条随机抽的）。
fn voiceable_line(text: &str) -> bool {
    !text.is_empty() && !text.contains('{')
}

/// 默认内置包的类型 → 文案池（配置段字段与 WORK_STATES 顺序解耦，这里显式对上）。
fn pool_of(cfg: &zcode_pet_core::config::PetConfig, state: zcode_pet_core::types::WorkState) -> &[String] {
    use zcode_pet_core::types::WorkState;
    let t = &cfg.work_status_texts;
    match state {
        WorkState::Idle => &t.idle,
        WorkState::Thinking => &t.thinking,
        WorkState::Working => &t.working,
        WorkState::Result => &t.result,
        WorkState::Waiting => &t.waiting,
        WorkState::Error => &t.error,
        WorkState::Done => &t.done,
    }
}

/// 一个待生成的包：配方 + 每状态台词表（顺序 = WORK_STATES）。
struct PackJob {
    recipe: PackRecipe,
    states: Vec<(String, Vec<String>)>,
}

pub fn run(args: &[String]) -> i32 {
    let force = args.iter().any(|a| a == "--force");
    let root = util::root();
    let out_root = root.join("assets").join("voice");

    // ---- 默认内置包：台词来自 config.default.jsonc ----
    let default_path = root.join("assets").join("config.default.jsonc");
    let Ok(src) = std::fs::read_to_string(&default_path) else {
        eprintln!("[voice-pack] 读不到 {}", default_path.display());
        return 1;
    };
    let Ok(raw) = parse_jsonc_text(&src) else {
        eprintln!("[voice-pack] config.default.jsonc 不是合法 JSONC");
        return 1;
    };
    let Ok(cfg) = assert_complete_config(&raw) else {
        eprintln!("[voice-pack] 内置默认配置非法");
        return 1;
    };
    let mut default_states: Vec<(String, Vec<String>)> = Vec::new();
    let mut default_total = 0usize;
    let mut skipped_template = 0usize;
    for state in WORK_STATES {
        let lines: Vec<String> = pool_of(&cfg, state)
            .iter()
            .filter(|t| {
                if voiceable_line(t) {
                    true
                } else {
                    if !t.is_empty() {
                        skipped_template += 1;
                    }
                    false
                }
            })
            .cloned()
            .collect();
        default_total += lines.len();
        default_states.push((state.as_str().to_string(), lines));
    }
    if default_total == 0 {
        eprintln!("[voice-pack] 默认包文案池没有可合成的台词");
        return 1;
    }
    let mut jobs: Vec<PackJob> = vec![PackJob {
        recipe: DEFAULT_RECIPE,
        states: default_states,
    }];

    // ---- 其他内置包：台词来自 assets/voice/packs.json（与运行期同一份清单） ----
    let packs_path = out_root.join("packs.json");
    let builtin_ids: Vec<String> = match std::fs::read_to_string(&packs_path) {
        Ok(src) => {
            let Some(defs) = parse_builtin_packs(&src) else {
                eprintln!("[voice-pack] {} 不是合法 JSON / 结构不对", packs_path.display());
                return 1;
            };
            let mut ids = Vec::new();
            for def in &defs {
                let Some(recipe) = recipe_for(&def.id) else {
                    eprintln!(
                        "[voice-pack] 内置包「{}」没有合成配方：在 rust/crates/xtask/src/voice_pack.rs 的 recipe_for 里补一行",
                        def.id
                    );
                    return 1;
                };
                let states: Vec<(String, Vec<String>)> = WORK_STATES
                    .iter()
                    .map(|w| (w.as_str().to_string(), def.texts_of(w.as_str()).to_vec()))
                    .collect();
                jobs.push(PackJob { recipe, states });
                ids.push(def.id.clone());
            }
            ids
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("[voice-pack] 没找到 {}（只生成默认内置包）", packs_path.display());
            Vec::new()
        }
        Err(e) => {
            eprintln!("[voice-pack] 读不到 {}：{e}", packs_path.display());
            return 1;
        }
    };

    println!(
        "[voice-pack] 内置包 {} 个（{}{}）；默认台词 {default_total} 句（模板占位跳过 {skipped_template} 句）",
        jobs.len(),
        DEFAULT_PACK_ID,
        if builtin_ids.is_empty() {
            String::new()
        } else {
            format!("、{}", builtin_ids.join("、"))
        }
    );

    let mut done = 0usize;
    let mut kept = 0usize;
    let mut failed: Vec<String> = Vec::new();
    let mut keep_sets: BTreeMap<String, Vec<(String, Vec<String>)>> = BTreeMap::new();
    for job in &jobs {
        let id = job.recipe.id;
        let r = job.recipe;
        let out_dir = out_root.join(id);
        if let Err(e) = std::fs::create_dir_all(&out_dir) {
            eprintln!("[voice-pack] 建不了 {}：{e}", out_dir.display());
            return 1;
        }
        let total: usize = job.states.iter().map(|(_, l)| l.len()).sum();
        println!(
            "[voice-pack] 包 {id}：{} pitch={} rate={}，台词 {total} 句",
            r.voice, r.pitch, r.rate
        );
        let mut per_ty: Vec<(String, Vec<String>)> = Vec::new();
        for (ty, lines) in &job.states {
            let ty_dir = out_dir.join(ty);
            if let Err(e) = std::fs::create_dir_all(&ty_dir) {
                eprintln!("[voice-pack] 建不了 {}：{e}", ty_dir.display());
                return 1;
            }
            let mut used: Vec<String> = Vec::new();
            for text in lines {
                // 命名规则与运行期同源（core::voice_pack::clip_file_name）：内置包的台词
                // 与片段文件名显式成对，文件名撞名属于清单错误，直接报错不悄悄加后缀。
                let file = clip_file_name(text);
                if used.iter().any(|u| u.eq_ignore_ascii_case(&file)) {
                    eprintln!("[voice-pack] {id}/{ty} 台词安全化后文件名撞名：{file}（{text}）");
                    return 1;
                }
                used.push(file.clone());
                let dst = ty_dir.join(&file);
                if dst.is_file() && !force {
                    kept += 1;
                    continue;
                }
                match synthesize(text, &dst, r) {
                    Ok(()) => {
                        done += 1;
                        let size = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
                        println!("[voice-pack] ✓ {id}/{ty}/{}（{} KB）", file, size / 1024);
                    }
                    Err(e) => {
                        eprintln!("[voice-pack] ✗ {id}/{ty}/{}：{e}", file);
                        failed.push(format!("{id}/{ty}/{file}：{text}"));
                    }
                }
            }
            per_ty.push((ty.clone(), used));
        }
        keep_sets.insert(id.to_string(), per_ty);
    }

    if !failed.is_empty() {
        eprintln!(
            "[voice-pack] {} 句失败。先确认 `python -m edge_tts --list-voices` 可用 \
            （pip install edge-tts；接口被微软改动时需升级包），网络通后重跑即可续传。",
            failed.len()
        );
        return 1;
    }

    let pruned = prune_orphans(&out_root, &keep_sets);
    let legacy = prune_legacy_flat_layout(&out_root);

    println!(
        "[voice-pack] 完成：新合成 {done}、已有保留 {kept}、清理孤儿 {pruned} + 旧布局 {legacy}，包目录 {}",
        out_root.display()
    );
    0
}

/// 孤儿清理：各内置包的类型目录里不在当前台词集合内的文件一律删除；packs.json 里
/// 已删除的包目录（旧包）也一并删掉（纯生成产物，不留死文件）。
fn prune_orphans(out_root: &Path, keep_sets: &BTreeMap<String, Vec<(String, Vec<String>)>>) -> usize {
    let mut pruned = 0usize;
    for (id, types) in keep_sets {
        let pack_dir = out_root.join(id);
        for (ty, keep) in types {
            let ty_dir = pack_dir.join(ty);
            if let Ok(rd) = std::fs::read_dir(&ty_dir) {
                for entry in rd.filter_map(|e| e.ok()) {
                    let path = entry.path();
                    if !path.is_file() {
                        continue;
                    }
                    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if !keep.iter().any(|k| k.eq_ignore_ascii_case(name))
                        && std::fs::remove_file(&path).is_ok()
                    {
                        pruned += 1;
                    }
                }
            }
        }
    }
    // 清单里已经没有的旧内置包目录（default 永远保留）
    if let Ok(rd) = std::fs::read_dir(out_root) {
        for entry in rd.filter_map(|e| e.ok()) {
            let p = entry.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let known = name == DEFAULT_PACK_ID || keep_sets.contains_key(name);
            if p.is_dir() && !known && !name.starts_with('.') {
                remove_tree(&p);
                pruned += 1;
            }
        }
    }
    pruned
}

/// 旧平铺布局清理：早期默认包直接放在 assets/voice/<类型>/，以及更早的根级哈希 mp3。
fn prune_legacy_flat_layout(out_root: &Path) -> usize {
    let mut pruned = 0usize;
    for state in WORK_STATES {
        let p = out_root.join(state.as_str());
        if p.is_dir() {
            remove_tree(&p);
            pruned += 1;
        }
    }
    if let Ok(rd) = std::fs::read_dir(out_root) {
        for entry in rd.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| x.eq_ignore_ascii_case("mp3"))
                && std::fs::remove_file(&path).is_ok()
            {
                pruned += 1;
            }
        }
    }
    pruned
}

fn remove_tree(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.is_dir() {
                remove_tree(&p);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
}

/// 合成一句：edge-tts CLI 写到目标路径（先写临时文件再改名，避免半截文件被当成品）。
fn synthesize(text: &str, dst: &Path, recipe: PackRecipe) -> Result<(), String> {
    let tmp = dst.with_extension("mp3.part");
    let mut last_err = String::new();
    for attempt in 0..2 {
        let r = Command::new("python")
            .args([
                "-m",
                "edge_tts",
                "--voice",
                recipe.voice,
                "--pitch",
                recipe.pitch,
                "--rate",
                recipe.rate,
                "--text",
                text,
                "--write-media",
            ])
            .arg(&tmp)
            .output();
        match r {
            Ok(out) if out.status.success() && tmp.is_file() => {
                // edge-tts 偶尔失败时也会留 0 字节文件，这里一并挡掉
                let size = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
                if size < 256 {
                    last_err = format!("输出过小（{size}B），疑似接口失败");
                } else {
                    return std::fs::rename(&tmp, dst).map_err(|e| format!("改名失败：{e}"));
                }
            }
            Ok(out) => {
                last_err = format!(
                    "exit={} {}",
                    out.status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            Err(e) => last_err = format!("起不了 python：{e}"),
        }
        if attempt == 0 {
            std::thread::sleep(std::time::Duration::from_millis(800));
        }
    }
    let _ = std::fs::remove_file(&tmp);
    Err(last_err)
}
