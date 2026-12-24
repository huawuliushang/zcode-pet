//! 纯选择逻辑：随机挑选，不依赖任何平台，可独立单测。
//! 随机性经 [`crate::rng::Rng`] 注入（TS 侧是 `Math.random()` 全局态，Rust 显式传参）。

use crate::rng::Rng;

/// 从字符串池里等概率随机抽一个；exclude 排除某个名字（避免连续重复）。
/// 排除后池空（单元素池 + 排除自己）：退回原池抽——宁可重复，也不要返回 None。
pub fn pick<'a, T>(rng: &mut dyn Rng, pool: &'a [T], exclude: Option<&T>) -> &'a T
where
    T: PartialEq,
{
    let entries: Vec<&T> = match exclude {
        Some(e) => pool.iter().filter(|n| *n != e).collect(),
        None => pool.iter().collect(),
    };
    let src: Vec<&T> = if entries.is_empty() { pool.iter().collect() } else { entries };
    let idx = (rng.next_f64() * src.len() as f64).floor() as usize;
    // f64 → usize 在极边界（next_f64 理论最大 0.999…）不会越界，防御性 clamp
    src[idx.min(src.len() - 1)]
}

/// 生成 [min, max) 区间内的随机整数
pub fn random_between(rng: &mut dyn Rng, min: i64, max: i64) -> i64 {
    (min as f64 + rng.next_f64() * ((max - min) as f64)).floor() as i64
}

/// 掷骰结果：下一个动画类别。
/// 权重来自 idle / turn / move 三档，剩余概率归入 `Action`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollKind {
    Idle,
    Turn,
    Move,
    Action,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RollWeights {
    pub idle: f64,
    pub turn: f64,
    /// JS 侧字段名是 `move`（保留字，Rust 侧加下划线 + serde rename 对齐）
    #[serde(rename = "move")]
    pub move_: f64,
}

/// 按权重掷骰。`fixed`（宠物固定在角落）为真时 turn/move 两档按 0 算，
/// 只可能返回 `Idle` 或 `Action`。
pub fn roll_kind(roll: f64, w: &RollWeights, fixed: bool) -> RollKind {
    let turn = if fixed { 0.0 } else { w.turn };
    let mv = if fixed { 0.0 } else { w.move_ };
    let top_end = (w.idle + turn + mv) / 100.0;
    if roll < w.idle / 100.0 {
        RollKind::Idle
    } else if roll < (w.idle + turn) / 100.0 {
        RollKind::Turn
    } else if roll < top_end {
        RollKind::Move
    } else {
        RollKind::Action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::SeqRng;

    #[test]
    fn pick_排除与回退() {
        let pool = ["a", "b", "c"];
        // 第一个随机数 0.0 → 取第一个
        assert_eq!(pick(&mut SeqRng::new([0.0]), &pool, None), &"a");
        // 排除 a：0.0 → 取 b
        assert_eq!(pick(&mut SeqRng::new([0.0]), &pool, Some(&"a")), &"b");
        // 单元素池排除自己 → 回退原池
        assert_eq!(pick(&mut SeqRng::new([0.0]), &["a"], Some(&"a")), &"a");
    }

    #[test]
    fn random_between_区间语义() {
        assert_eq!(random_between(&mut SeqRng::new([0.0]), 60, 220), 60);
        // 0.9999 → max-1（[min, max)）
        assert_eq!(random_between(&mut SeqRng::new([0.999_999]), 60, 220), 219);
    }

    #[test]
    fn roll_kind_权重边界与_fixed_归零() {
        let w = RollWeights { idle: 62.0, turn: 10.0, move_: 8.0 };
        assert_eq!(roll_kind(0.0, &w, false), RollKind::Idle);
        assert_eq!(roll_kind(0.619, &w, false), RollKind::Idle);
        assert_eq!(roll_kind(0.62, &w, false), RollKind::Turn);
        assert_eq!(roll_kind(0.719, &w, false), RollKind::Turn);
        assert_eq!(roll_kind(0.72, &w, false), RollKind::Move);
        assert_eq!(roll_kind(0.799, &w, false), RollKind::Move);
        assert_eq!(roll_kind(0.80, &w, false), RollKind::Action);
        assert_eq!(roll_kind(0.999, &w, false), RollKind::Action);
        // fixed：turn/move 归零 → roll 落在 idle 权重内仍是 idle，超出直接 action
        assert_eq!(roll_kind(0.60, &w, true), RollKind::Idle);
        assert_eq!(roll_kind(0.80, &w, true), RollKind::Action);
    }
}
