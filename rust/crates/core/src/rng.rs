//! 随机源注入：TS 侧的 `Math.random()` 在 Rust 里必须显式化。
//!
//! 为什么不直接引 rand crate：纯逻辑层对随机的全部需求只是「一个 [0,1) 的 f64」，
//! 一段 splitmix64 就够——换来的是单测可以喂定值序列（同一条测试两种语言跑出
//! 同一个数），而且 core 保持零平台依赖。
//!
//! 运行时用 [`SystemRng`]（以纳秒时钟播种）；单测喂 [`SeqRng`]（返回预设序列）。

/// 随机源抽象：`next_f64` 返回 `[0, 1)`。
pub trait Rng {
    fn next_f64(&mut self) -> f64;
}

/// splitmix64：4 行代码、全周期、输出质量对桌宠的抽签/漫游完全够用。
/// 只做运行时随机，不当密码学用途。
#[derive(Debug, Clone)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    /// 以任意熵播种（运行时传纳秒时间戳之类）。
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }
}

impl Rng for SplitMix64 {
    fn next_f64(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        // 取高 53 位 → [0,1)，与 Math.random() 的值域对齐
        ((z >> 11) as f64) / (1u64 << 53) as f64
    }
}

/// 运行时默认源：纳秒时钟播种。桌宠的「随机」是氛围性的（抽动画/漫游距离），
/// 熵质量要求低，时钟播种足够且省去系统熵 API 依赖。
pub struct SystemRng(pub std::sync::Mutex<SplitMix64>);

impl SystemRng {
    pub fn new() -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x1234_5678_9ABC_DEF0);
        Self(std::sync::Mutex::new(SplitMix64::new(seed ^ 0x5DEE_CE66_D000_0000)))
    }
}

impl Default for SystemRng {
    fn default() -> Self {
        Self::new()
    }
}

impl Rng for SystemRng {
    fn next_f64(&mut self) -> f64 {
        self.0.lock().map(|mut s| s.next_f64()).unwrap_or(0.0)
    }
}

/// 单测用定值序列：按序吐出预设值，耗尽后重复最后一个。
/// 测试用它把「随机」变成确定结果（`pick` 抽中谁、`randomBetween` 给出多少）。
pub struct SeqRng {
    values: Vec<f64>,
    idx: usize,
}

impl SeqRng {
    pub fn new(values: impl Into<Vec<f64>>) -> Self {
        Self {
            values: values.into(),
            idx: 0,
        }
    }
}

impl Rng for SeqRng {
    fn next_f64(&mut self) -> f64 {
        if self.values.is_empty() {
            return 0.0;
        }
        let v = self.values[self.idx.min(self.values.len() - 1)];
        self.idx += 1;
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seq_rng_按序吐值() {
        let mut rng = SeqRng::new([0.1, 0.5, 0.9]);
        assert_eq!(rng.next_f64(), 0.1);
        assert_eq!(rng.next_f64(), 0.5);
        assert_eq!(rng.next_f64(), 0.9);
        // 耗尽后停在最后一个
        assert_eq!(rng.next_f64(), 0.9);
    }

    #[test]
    fn splitmix64_值域与确定性() {
        let mut a = SplitMix64::new(42);
        let mut b = SplitMix64::new(42);
        for _ in 0..1000 {
            let v = a.next_f64();
            assert!((0.0..1.0).contains(&v), "越界值 {v}");
            assert_eq!(v, b.next_f64(), "同种子必须同序列");
        }
    }
}
