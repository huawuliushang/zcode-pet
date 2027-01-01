//! 内置语音包清单（`assets/voice/packs.json`）与「台词 → 片段文件名」命名约定。
//!
//! 目录模型（内置包）：`assets/voice/<id>/<状态类型>/<台词>.mp3`；默认内置包 id 固定
//! 为 `default`（`voice.pack` 用空串表示），其余内置包 id 写在 packs.json 里、
//! 配置值用 `builtin:<id>`（用户包名以目录名为准且不允许 `:`，两边永不撞名）。
//! 每个内置包自带一套台词（7 档齐全）——台词与语音片段一一对应（片段文件名由
//! [`clip_file_name`] 从台词原文生成，打包/生成时同一份规则），所以「换了包」
//! 就是整套文案 + 语音一起换；运行期不做任何内容推导，只按这份显式清单查表。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::types::WORK_STATES;
use crate::user_assets::is_asset_anim_name;

/// 默认内置包的固定 id（`voice.pack` 空串即选中它）。
pub const DEFAULT_PACK_ID: &str = "default";
/// 默认内置包的展示名（下拉 / 提示文案统一用它）。
pub const DEFAULT_PACK_NAME: &str = "微甜";
/// 非默认内置包在配置 `voice.pack` 里的前缀：`builtin:<id>`。
pub const BUILTIN_PREFIX: &str = "builtin:";

/// 台词 → 片段文件名主干：文件名即文案（与 voice_pack.rs 共用的唯一规则）。
/// Windows 文件名非法字符（\/:*?"<>| 与控制符）替换成「-」，结尾的点/空格裁掉
/// （Windows 不允许）；空串兜底为「未命名」。
pub fn clip_stem(text: &str) -> String {
    let mut s: String = text
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if (c as u32) < 0x20 => '-',
            c => c,
        })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    let s = s.trim().to_string();
    if s.is_empty() { "未命名".into() } else { s }
}

/// 台词 → 片段文件名（含 .mp3）。
pub fn clip_file_name(text: &str) -> String {
    format!("{}.mp3", clip_stem(text))
}

/// 配置里的 `voice.pack` 值 → 内置包 id（`builtin:<id>` → `Some(id)`；其余 → None）。
pub fn parse_builtin_pack_value(pack: &str) -> Option<&str> {
    let id = pack.strip_prefix(BUILTIN_PREFIX)?.trim();
    (!id.is_empty()).then_some(id)
}

/// 内置包 id → 配置里的 `voice.pack` 值（`builtin:<id>`）。
pub fn builtin_pack_value(id: &str) -> String {
    format!("{BUILTIN_PREFIX}{id}")
}

/// 一个非默认内置语音包的定义（packs.json 里的数组元素，由 `cargo xtask voice-pack`
/// 读取来合成语音，运行期由主进程读取来确定台词与语音的显式对应）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuiltinPackDef {
    pub id: String,
    pub name: String,
    /// 下拉里的小字风格标签（如「夹子音」「东北大姑娘」；可空）。
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub desc: String,
    /// 状态名 → 台词列表（7 档齐全，顺序即展示顺序；文件名按 [`clip_file_name`]）。
    pub texts: BTreeMap<String, Vec<String>>,
}

impl BuiltinPackDef {
    /// 某状态的台词（未知状态 → 空切片）。
    pub fn texts_of(&self, state: &str) -> &[String] {
        self.texts.get(state).map(Vec::as_slice).unwrap_or(&[])
    }

    /// 定义自检：id 可用且非保留字、名字非空、7 档齐全且每句非空、不含模板占位 `{`
    /// （内置包台词是固定录音稿）、台词映射出的文件名在包内不撞名。
    pub fn valid(&self) -> bool {
        if self.id.trim().is_empty()
            || self.id == DEFAULT_PACK_ID
            || !is_asset_anim_name(&self.id)
            || self.name.trim().is_empty()
        {
            return false;
        }
        WORK_STATES.iter().all(|w| {
            let lines = self.texts_of(w.as_str());
            if lines.is_empty() {
                return false;
            }
            let mut seen: Vec<String> = Vec::new();
            for t in lines {
                let t = t.trim();
                if t.is_empty() || t.contains('{') {
                    return false;
                }
                let f = clip_file_name(t).to_lowercase();
                if seen.contains(&f) {
                    return false;
                }
                seen.push(f);
            }
            true
        })
    }
}

/// 解析 `assets/voice/packs.json`：`{ "packs": [BuiltinPackDef, ...] }`。
/// 宽容处理：整体非法（非 JSON / 没有 packs 数组）→ None；单个包结构不对、非法或
/// id 重复 → 跳过该包（其余照常可用）。
pub fn parse_builtin_packs(src: &str) -> Option<Vec<BuiltinPackDef>> {
    let v: serde_json::Value = serde_json::from_str(src).ok()?;
    let arr = v.get("packs")?.as_array()?;
    let mut out: Vec<BuiltinPackDef> = Vec::new();
    for el in arr {
        let Ok(p) = serde_json::from_value::<BuiltinPackDef>(el.clone()) else {
            continue;
        };
        if p.valid() && !out.iter().any(|q| q.id == p.id) {
            out.push(p);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_stem_非法字符替换_结尾裁点_空兜底() {
        assert_eq!(clip_stem("搞定啦，主人快来看看成果"), "搞定啦，主人快来看看成果");
        assert_eq!(clip_file_name("a/b:c"), "a-b-c.mp3");
        assert_eq!(clip_stem("尾巴...  "), "尾巴");
        assert_eq!(clip_stem("   "), "未命名");
        assert_eq!(clip_stem("换行\n测试"), "换行-测试");
    }

    #[test]
    fn pack_value_前缀互逆_保留字与非法_id_拒绝() {
        assert_eq!(builtin_pack_value("clip"), "builtin:clip");
        assert_eq!(parse_builtin_pack_value("builtin:clip"), Some("clip"));
        assert_eq!(parse_builtin_pack_value("builtin:"), None);
        assert_eq!(parse_builtin_pack_value("clip"), None);
        assert_eq!(parse_builtin_pack_value(""), None);

        let mk = |id: &str| BuiltinPackDef {
            id: id.into(),
            name: "测试包".into(),
            tag: String::new(),
            desc: String::new(),
            texts: WORK_STATES
                .iter()
                .map(|w| (w.as_str().to_string(), vec![format!("{} 的台词", w.as_str())]))
                .collect(),
        };
        assert!(mk("clip").valid());
        assert!(!mk("default").valid()); // 保留字
        assert!(!mk("a:b").valid()); // 冒号非法
        assert!(!mk("").valid());
        let mut empty_state = mk("clip");
        empty_state.texts.insert("idle".into(), vec![]);
        assert!(!empty_state.valid());
        let mut template = mk("clip");
        template.texts.insert("idle".into(), vec!["工具 {tool} 好了".into()]);
        assert!(!template.valid());
        let mut dup = mk("clip");
        dup.texts.insert("idle".into(), vec!["同一句".into(), "同一句".into()]);
        assert!(!dup.valid());
    }

    #[test]
    fn parse_builtin_packs_跳过非法与重复_id_整体非法返回_none() {
        let good = |id: &str| {
            let mut texts = serde_json::Map::new();
            for w in WORK_STATES {
                texts.insert(
                    w.as_str().into(),
                    serde_json::json!([format!("{} 句", w.as_str())]),
                );
            }
            serde_json::json!({ "id": id, "name": format!("{id} 包"), "texts": texts })
        };
        let src = serde_json::json!({
            "packs": [good("clip"), good("clip"), good("dongbei"), { "id": "bad" }]
        })
        .to_string();
        let parsed = parse_builtin_packs(&src).expect("整体合法");
        let ids: Vec<&str> = parsed.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["clip", "dongbei"]);
        assert!(parse_builtin_packs("{不是 json").is_none());
        assert!(parse_builtin_packs("{}").is_none());
    }
}
