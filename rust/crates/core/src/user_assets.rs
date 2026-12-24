//! 用户素材层的纯逻辑（自定义动画 / 人物套件）：文件名 ⇄ 动画名、套件目录名约定。
//!
//! 为什么放 core：目录约定是主进程（扫描/服务）与文档/测试共用的契约，
//! 藏在主逻辑里没法单测；这里只做字符串变换，不碰文件系统。
//!
//! 目录约定（与 dsh-pet 的 pet pack 同款，适配单宠）：
//!   <userData>/animations/              散装动作，永远生效
//!   <userData>/pets/<套件名>-animation/  整套素材，配置 assetPack 选用其一
//! 动画名 = webm 文件名去扩展名；解析顺序散装 → 套件 → 内置，同名用户优先。

/// 套件名合法性：非空、不以点开头（挡 `..`/隐藏目录）、不含路径分隔符与盘符冒号。
/// 这一层挡的是「配置里手写穿越路径」——套件名最终要拼进目录路径，坏名字必须在这里死掉。
pub fn pack_dir_name(pack: &str) -> Option<String> {
    let name = pack.trim();
    if name.is_empty()
        || name.starts_with('.')
        || name.chars().any(|c| c == '/' || c == '\\' || c == ':')
    {
        return None;
    }
    Some(format!("{name}-animation"))
}

/// 目录名 → 套件名（去 `-animation` 后缀）；不符合约定的目录不是套件，返回 None。
pub fn pack_name_from_dir(dir: &str) -> Option<String> {
    let name = dir.strip_suffix("-animation")?;
    // 名字必须能反过来拼出合法目录名（`.animation`/`..-animation` 这类在此被拒）
    if pack_dir_name(name).as_deref() == Some(dir) {
        Some(name.to_string())
    } else {
        None
    }
}

/// 目录文件名列表 → 动画名列表：只留 webm（扩展名大小写不限）、去扩展名、去空名、
/// 去重、按显示序排序。排序保证「换个动作」目录在两次扫描间不跳序。
/// （排序语义对齐 TS 侧 `localeCompare`：测试只用 ASCII 钉序，中文序由调用方展示层兜底。）
pub fn webm_stems(files: &[&str]) -> Vec<String> {
    let mut stems: Vec<String> = Vec::new();
    for f in files {
        if !f.to_lowercase().ends_with(".webm") {
            continue;
        }
        let stem = &f[..f.len() - 5];
        if !stem.is_empty() && !stems.iter().any(|s| s == stem) {
            stems.push(stem.to_string());
        }
    }
    stems.sort_by(|a, b| natural_cmp(a.as_str(), b.as_str()));
    stems
}

/// ASCII 稳定排序（与测试锚点对齐；大小写不敏感的宽松序，接近 localeCompare 的拉丁行为）。
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

/// 动画名是否可用作文件名（删除/预览等 IPC 入参的第一道校验）：
/// 不以点开头（挡 `..`/隐藏名），不含路径分隔符、盘符冒号与控制字符。
/// 中文名、内嵌点都合法（Windows 文件名本来就允许）。
pub fn is_asset_anim_name(name: &str) -> bool {
    let bad = |c: char| c == '/' || c == '\\' || c == ':' || (c as u32) <= 0x1f;
    let head_ok = match name.chars().next() {
        None => false,
        Some(first) => first != '.' && !bad(first),
    };
    head_ok && !name.chars().any(bad)
}

// ---------- 动画清单（设置页「动画与形象」） ----------

/// 设置页清单里一个动画的样子。
#[derive(Debug, Clone, PartialEq)]
pub struct AssetItem {
    pub anim: String,
    /// 内置点播目录的中文名；不在目录里（含全部用户动画）为 None，界面回落显示动画名。
    pub label: Option<String>,
    /// 实际解析到的来源，与回落链同序：散装 > 当前套件 > 内置。
    pub source: AssetSource,
    /// 顶掉了同名内置素材（散装/套件里存在同名文件，"换形象"就是这么发生的）。
    pub r#override: bool,
}

/// 素材来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetSource {
    Builtin,
    Loose,
    Pack,
}

/// 一个套件的概要（「当前形象」下拉用）。
#[derive(Debug, Clone, PartialEq)]
pub struct AssetPackInfo {
    pub name: String,
    /// 套件里的 webm 数量。
    pub count: usize,
}

/// 设置页「动画与形象」分区的全部数据。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AssetsInventory {
    /// 当前启用的套件名；空串 = 仅内置。
    pub active_pack: String,
    pub packs: Vec<AssetPackInfo>,
    pub items: Vec<AssetItem>,
}

/// 配置 animations 段里引用动画的各池（referenced_anim_names 的入参打包）。
pub struct AnimRefs<'a> {
    pub idle: &'a str,
    pub turn: &'a str,
    pub drag: &'a str,
    pub move_left: &'a str,
    pub move_right: &'a str,
    pub click_responses: &'a [String],
    pub random_actions: &'a [String],
    pub no_mirror: &'a [String],
    pub events: &'a [String],
}

/// 配置的 animations 段引用到的全部动画名。
///
/// 这是「内置角色清单」的定义来源：以"配置引用了谁"为准，而不是扫目录全量——
/// 目录里可能混入未被引用的文件（原鱼素材曾因此在清单里露脸，2026-10-27 已整体
/// 迁出留档）。口径本身保留：将来目录再混入杂物不外漏，用户层配置点名了某个内置
/// 素材它也自然出现（引用即生效）。
pub fn referenced_anim_names(refs: &AnimRefs<'_>, extras: &[String]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut push = |s: &str| {
        if !s.is_empty() && !names.iter().any(|n| n == s) {
            names.push(s.to_string());
        }
    };
    push(refs.idle);
    push(refs.turn);
    push(refs.drag);
    push(refs.move_left);
    push(refs.move_right);
    for s in refs
        .click_responses
        .iter()
        .chain(refs.random_actions)
        .chain(refs.no_mirror)
        .chain(refs.events)
        .chain(extras)
    {
        push(s);
    }
    names
}

/// 三层来源 → 展示清单。内置名字排前（认脸方便），同名被用户素材顶掉时条目留在内置
/// 区但 source/override 标注实际来源；散装、套件各自的独有名字按序追加。
/// 纯函数：扫描在主逻辑（扫描层），这里只做并集与标注，好钉测试。
pub fn build_asset_items(
    builtin: &[String],
    loose: &[String],
    pack: &[String],
    labels: &std::collections::HashMap<String, String>,
) -> Vec<AssetItem> {
    let eff_source = |anim: &str| -> AssetSource {
        if loose.iter().any(|s| s == anim) {
            AssetSource::Loose
        } else if pack.iter().any(|s| s == anim) {
            AssetSource::Pack
        } else {
            AssetSource::Builtin
        }
    };
    let mut items: Vec<AssetItem> = Vec::new();
    let mut push = |anim: &str| {
        if items.iter().any(|i| i.anim == anim) {
            return;
        }
        let source = eff_source(anim);
        items.push(AssetItem {
            anim: anim.to_string(),
            label: labels.get(anim).cloned(),
            source,
            r#override: source != AssetSource::Builtin && builtin.iter().any(|s| s == anim),
        });
    };
    for a in builtin {
        push(a);
    }
    for a in loose {
        push(a);
    }
    for a in pack {
        push(a);
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn webm_stems_只留_webm_去扩展名与重复_排序() {
        // 顺序断言只用纯 ASCII 输入：localeCompare 的中文序随系统 locale 漂
        let files = ["b.webm", "a.webm", "a.webm", "c.txt", "d", ".webm"];
        assert_eq!(webm_stems(&files), ["a", "b"]);
        // 中文文件名合法（dsh 的 pet pack 就是中文名素材），单独验过滤与在场
        assert_eq!(webm_stems(&["打滚.webm", "e.txt"]), ["打滚"]);
        assert!(webm_stems(&[]).is_empty());
    }

    #[test]
    fn pack_dir_name_套件名转目录名_穿越盘符隐藏名拒绝() {
        assert_eq!(pack_dir_name("pig").as_deref(), Some("pig-animation"));
        assert_eq!(pack_dir_name("  拼接  ").as_deref(), Some("拼接-animation")); // 首尾空白容忍
        assert_eq!(pack_dir_name(""), None);
        assert_eq!(pack_dir_name("   "), None);
        assert_eq!(pack_dir_name(".."), None); // 不以点开头：挡 `..` 与隐藏目录
        assert_eq!(pack_dir_name("../x"), None);
        assert_eq!(pack_dir_name("a/b"), None);
        assert_eq!(pack_dir_name("a\\b"), None);
        assert_eq!(pack_dir_name("a:b"), None); // Windows 盘符/ADS 冒号
    }

    #[test]
    fn pack_name_from_dir_目录名转套件名_不符合约定不是套件() {
        assert_eq!(pack_name_from_dir("pig-animation").as_deref(), Some("pig"));
        assert_eq!(pack_name_from_dir("a-b-animation").as_deref(), Some("a-b"));
        assert_eq!(pack_name_from_dir("animations"), None); // 没有名字部分
        assert_eq!(pack_name_from_dir(".-animation"), None); // 名字以点开头，反推不合法
        assert_eq!(pack_name_from_dir("plain-dir"), None);
    }

    #[test]
    fn is_asset_anim_name_常规名字合法_路径成分盘符点开头拒绝() {
        assert!(is_asset_anim_name("idle"));
        assert!(is_asset_anim_name("打滚"));
        assert!(is_asset_anim_name("my.action"));
        assert!(is_asset_anim_name("a-b_c"));
        assert!(!is_asset_anim_name(""));
        assert!(!is_asset_anim_name("."));
        assert!(!is_asset_anim_name(".."));
        assert!(!is_asset_anim_name(".hidden"));
        assert!(!is_asset_anim_name("a/b"));
        assert!(!is_asset_anim_name("a\\b"));
        assert!(!is_asset_anim_name("a:b"));
    }

    #[test]
    fn referenced_anim_names_去重并集与附加名单() {
        let refs = AnimRefs {
            idle: "idle",
            turn: "look",
            drag: "throw-loop",
            move_left: "move-left",
            move_right: "move-right",
            click_responses: &["wave".into(), "idle".into()], // idle 与待机段重复
            random_actions: &["wave".into(), "写代码".into()],
            no_mirror: &[],
            events: &["idle".into(), "reviewing".into()],
        };
        let names = referenced_anim_names(&refs, &["emotion-exasperated".into(), "wake".into()]);
        let expect: Vec<String> = [
            "idle",
            "look",
            "throw-loop",
            "move-left",
            "move-right",
            "wave",
            "写代码",
            "reviewing",
            "emotion-exasperated",
            "wake",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let mut got = names.clone();
        got.sort();
        let mut want = expect.clone();
        want.sort();
        assert_eq!(got, want);
        assert_eq!(names.len(), 10); // 不重复
    }

    #[test]
    fn build_asset_items_内置排前_同名顶掉标注_override_独有名字按来源追加() {
        let labels = map(&[("wave", "挥手"), ("idle", "待机")]);
        let items = build_asset_items(
            &["idle".into(), "wave".into()], // 内置
            &["idle".into(), "打滚".into()], // 散装：idle 顶掉内置，打滚是独有
            &["wave".into(), "劈叉".into()], // 套件：wave 顶掉内置，劈叉是独有
            &labels,
        );
        let flat: Vec<(String, AssetSource, bool, Option<String>)> = items
            .iter()
            .map(|i| (i.anim.clone(), i.source, i.r#override, i.label.clone()))
            .collect();
        assert_eq!(
            flat,
            [
                ("idle".to_string(), AssetSource::Loose, true, Some("待机".to_string())),
                ("wave".to_string(), AssetSource::Pack, true, Some("挥手".to_string())),
                ("打滚".to_string(), AssetSource::Loose, false, None),
                ("劈叉".to_string(), AssetSource::Pack, false, None),
            ]
        );
        assert_eq!(items.len(), 4); // 同名不重复出条目
    }

    #[test]
    fn build_asset_items_空来源与全空清单() {
        assert!(build_asset_items(&[], &[], &[], &HashMap::new()).is_empty());
        let items = build_asset_items(&["idle".into()], &[], &[], &HashMap::new());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source, AssetSource::Builtin);
        assert!(!items[0].r#override);
    }
}
