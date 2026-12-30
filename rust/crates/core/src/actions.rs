//! 「换个动作」点播目录：动作名（= 素材文件名）+ 菜单显示用中文名。
//!
//! 为什么放 core：右键菜单与托盘菜单都必须展示同一份列表、同一套名字——
//! 放任何一端另一端都够不着。
//!
//! 为什么是手工清单而不是并集推导：菜单要的是**带中文名的固定目录**（用户点的是字，
//! 不是动画文件名），顺序即菜单顺序，想隐藏哪个/调整哪个都在这一处改。
//! 走路（move-*）是位移素材，脱离漫游单播很怪，不进目录。
//!
//! 用户素材经 merge_menu_actions 并入：内置条目（含中文名与人工顺序）在前，
//! 用户文件的新名字以文件名当 label 按序追加；与内置同名的用户素材复用内置条目
//! （同名本就走「用户优先」的文件解析，菜单无需两份）。

#[derive(Debug, Clone, PartialEq)]
pub struct MenuAction {
    /// 动画名 = 素材文件名（不含扩展名）。
    pub anim: &'static str,
    /// 菜单里显示的中文名。
    pub label: &'static str,
}

pub const MENU_ACTIONS: &[MenuAction] = &[
    MenuAction { anim: "emotion-cheerful", label: "开心雀跃" },
    MenuAction { anim: "wave", label: "挥手" },
    MenuAction { anim: "emotion-starry", label: "星星眼" },
    MenuAction { anim: "emotion-shy", label: "害羞" },
    MenuAction { anim: "emotion-angry", label: "生气鼓鼓" },
    MenuAction { anim: "emotion-exasperated", label: "无语" },
    MenuAction { anim: "emotion-frightened", label: "吓一跳" },
    MenuAction { anim: "emotion-confused", label: "疑惑歪头" },
    MenuAction { anim: "emotion-serious", label: "严肃脸" },
    MenuAction { anim: "jump", label: "蹦一下" },
    MenuAction { anim: "look", label: "东张西望" },
    MenuAction { anim: "land-recover", label: "落地站稳" },
    MenuAction { anim: "throw-start", label: "蓄力一抛" },
    MenuAction { anim: "sleep-enter", label: "打瞌睡" },
    MenuAction { anim: "sleep-loop", label: "睡死过去" },
    MenuAction { anim: "wake", label: "睡醒起身" },
    MenuAction { anim: "reviewing", label: "埋头查看" },
    MenuAction { anim: "emotion-laugh", label: "开怀大笑" },
    MenuAction { anim: "emotion-cry", label: "委屈大哭" },
    MenuAction { anim: "emotion-smug", label: "得意洋洋" },
    MenuAction { anim: "emotion-sleepy", label: "犯困哈欠" },
    MenuAction { anim: "nod", label: "点头如捣蒜" },
    MenuAction { anim: "shake-head", label: "摇头拒绝" },
    MenuAction { anim: "finger-heart", label: "比心" },
    MenuAction { anim: "clap", label: "拍手鼓掌" },
    MenuAction { anim: "celebrate", label: "撒花庆祝" },
    MenuAction { anim: "dance", label: "跳个舞" },
    MenuAction { anim: "maid-clean", label: "擦桌掸灰" },
    MenuAction { anim: "maid-tea", label: "端茶奉客" },
    MenuAction { anim: "maid-bow", label: "鞠躬迎宾" },
];

/// 完整点播目录条目（合并结果；内置条目借用常量，用户条目持有）。
#[derive(Debug, Clone, PartialEq)]
pub struct MergedAction {
    pub anim: String,
    pub label: String,
}

/// 内置目录 ∪ 用户动画名 → 完整点播目录。
///   - 与内置同名的用户动画：跳过（复用内置条目，label 保留中文名）；
///   - 新名字：以动画名（=文件名）当 label，按序追加在内置目录之后；
///   - base 是只读常量，绝不被改动。
pub fn merge_menu_actions(base: &[MenuAction], user_anims: &[String]) -> Vec<MergedAction> {
    let mut out: Vec<MergedAction> = base
        .iter()
        .map(|a| MergedAction {
            anim: a.anim.to_string(),
            label: a.label.to_string(),
        })
        .collect();
    let known = |anim: &str| base.iter().any(|a| a.anim == anim);
    // 去重 + 稳定序（对齐 TS 侧 localeCompare 的 ASCII 行为）
    let mut extra: Vec<&String> = user_anims.iter().filter(|a| !a.is_empty() && !known(a)).collect();
    extra.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
    extra.dedup();
    for anim in extra {
        out.push(MergedAction {
            anim: anim.clone(),
            label: anim.clone(),
        });
    }
    out
}

/// 功能位动画的中文名（只服务设置页「动画与形象」清单的 label 列）。
///
/// 为什么不进 MENU_ACTIONS：idle/working/waiting/fail 是工作状态档、throw-loop 是
/// 拖拽飞行循环、move-* 是位移素材——脱离状态机单播观感很怪，不该出现在「换个动作」
/// 点播目录里；但清单显示的是**当前角色引用的全部**动画，没有中文名就是一张纯英文卡
/// （2026-10-27 用户点名过）。所以单独一张表：进清单、不进点播目录。
pub fn functional_anim_label(anim: &str) -> Option<&'static str> {
    Some(match anim {
        "idle" => "待机呼吸",
        "working" => "埋头工作",
        "waiting" => "等待批准",
        "fail" => "出错懊恼",
        "throw-loop" => "被拎起来（飞行循环）",
        "move-left" => "向左走",
        "move-right" => "向右走",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn 点播目录足够丰富() {
        assert!(MENU_ACTIONS.len() >= 12, "目录只有 {} 个动作", MENU_ACTIONS.len());
    }

    #[test]
    fn 每个动作中文名非空且动画名不重复() {
        let anims: Vec<&str> = MENU_ACTIONS.iter().map(|a| a.anim).collect();
        let mut uniq = anims.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(uniq.len(), anims.len(), "动画名有重复");
        let labels: Vec<&str> = MENU_ACTIONS.iter().map(|a| a.label).collect();
        let mut uniq_l = labels.clone();
        uniq_l.sort_unstable();
        uniq_l.dedup();
        assert_eq!(uniq_l.len(), labels.len(), "中文名有重复");
        assert!(labels.iter().all(|l| !l.trim().is_empty()), "存在空白 label");
    }

    #[test]
    fn merge_menu_actions_同名复用内置条目_新名按序追加() {
        let base = &[
            MenuAction { anim: "wave", label: "挥手" },
            MenuAction { anim: "jump", label: "蹦一下" },
        ][..];
        // 排序断言只用 ASCII 名（localeCompare 的中文序随系统 locale 漂，钉不稳）
        let merged = merge_menu_actions(base, &s(&["wave", "b", "a", ""]));
        let anims: Vec<&str> = merged.iter().map(|a| a.anim.as_str()).collect();
        assert_eq!(anims, ["wave", "jump", "a", "b"]);
        // 与内置同名的用户动画不新加条目，中文名不丢
        assert_eq!(merged[0].label, "挥手");
        // 新动作以动画名（=文件名）当 label，用户点播的气泡报名用它
        assert_eq!(merged[2].label, "a");
        // 基座是模块级只读常量，合并绝不能原地改
        assert_eq!(base.len(), 2);
    }

    #[test]
    fn merge_menu_actions_空列表返回与基座同内容的副本() {
        let merged = merge_menu_actions(MENU_ACTIONS, &[]);
        assert_eq!(merged.len(), MENU_ACTIONS.len());
        for (m, b) in merged.iter().zip(MENU_ACTIONS) {
            assert_eq!(m.anim, b.anim);
            assert_eq!(m.label, b.label);
        }
    }

    #[test]
    fn functional_anim_label_覆盖七个功能位() {
        for anim in ["idle", "working", "waiting", "fail", "throw-loop", "move-left", "move-right"] {
            assert!(functional_anim_label(anim).is_some(), "{anim} 缺中文名");
        }
        assert!(functional_anim_label("wave").is_none()); // wave 走点播目录
    }
}
