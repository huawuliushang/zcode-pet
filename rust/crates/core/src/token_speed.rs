//! tokens 速度（tok/s）纯逻辑层：从 ZCode 用量库的行数据算出「生成速度」与格式化。
//!
//! 数据源（为什么是 DB 而不是 hook）：ZCode 的 hook 载荷不带任何 token 用量，
//! 但 ZCode 自己会把每次模型调用落库到 `~/.zcode/cli/db/db.sqlite`（env ZCODE_HOME
//! 可覆盖）：
//!   - model_usage 一行 = 一次模型调用，带 first_token_at / completed_at / duration_ms /
//!     time_to_first_token_ms（毫秒）——可以算**精确的单次生成速度**；
//!   - turn_usage 一行 = 一轮（agent 循环），**只在轮结束后落行**——所以实时速度盯
//!     model_usage，轮汇总才用 turn_usage。
//!
//! 口径：
//!   - 「生成窗口」= completed_at − first_token_at（剔除首字延迟 TTFT，才是纯生成时间）；
//!     拿不到时退 duration_ms − time_to_first_token_ms，再退 completed_at − started_at
//!     （含 TTFT，略低估但可用）。
//!   - tokens = output_tokens + reasoning_tokens（推理与可见输出同属"这次生成了多少"）。
//!   - 窗口 < MIN_WINDOW_MS（500ms）视为无有效样本：TTFT 占满窗口/空回复会造成
//!     "3 个 token ÷ 0.2s = 15 tok/s" 式的假尖峰，宁可不出数。
//!   - **不做相邻行差分**：两次调用之间的差值区间包含工具执行与排队时间，不是生成时间，
//!     严重失真。
//!   - 本模块只吃「已从 DB 行映射好的纯数据」——读库是主进程服务层的薄壳，
//!     这里保持平台无关可单测。

/// model_usage 一行的最小映射（只取速度计算要用的列；毫秒时间戳）。
#[derive(Debug, Clone, PartialEq)]
pub struct ModelCallUsage {
    /// 调用身份（model_usage.id），轮询去重用；测试可留空串。
    pub id: String,
    pub session_id: String,
    pub turn_id: Option<String>,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,
    pub started_at: i64,
    pub first_token_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub duration_ms: Option<i64>,
    pub time_to_first_token_ms: Option<i64>,
}

/// turn_usage 一行的最小映射（轮级汇总用；毫秒时间戳）。
#[derive(Debug, Clone, PartialEq)]
pub struct TurnUsageRow {
    pub session_id: String,
    pub turn_id: Option<String>,
    pub started_at: i64,
    /// 首次模型调用开始时刻——轮均分母用它，剔除轮首的非模型开销。
    pub first_model_start_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,
}

/// 主进程 → 渲染端的速度样本载荷。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TokenSpeedPhase {
    Live,
    Final,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TokenSpeedSample {
    pub phase: TokenSpeedPhase,
    /// 轮身份 `session/turn`；渲染端只显示数值，身份供 /state 观测与去重。
    pub turn_key: String,
    /// tok/s；None = 这次样本算不出有效速度（窗口过短等），渲染端按无数字处理。
    pub tok_per_sec: Option<f64>,
    /// live = 触发本样本的那次调用的 tokens；final = 整轮累计。
    pub tokens: i64,
    /// 样本产生时刻（ms epoch）。
    pub at: i64,
}

/// 轮身份键：session/turn。旧行 turn_id 可空（兼容）。
pub fn turn_key(session_id: &str, turn_id: Option<&str>) -> String {
    format!("{}/{}", session_id, turn_id.unwrap_or("@unknown"))
}

/// 一次调用的生成 token 数（输出 + 推理）。
pub fn call_tokens(output_tokens: i64, reasoning_tokens: i64) -> i64 {
    output_tokens + reasoning_tokens
}

/// 生成窗口下限（ms）：更短的窗口当无效样本，防 TTFT/空回复假尖峰。
pub const MIN_WINDOW_MS: i64 = 500;

/// 单次调用的生成窗口（ms）：completed − firstToken 为首选（纯生成段），
/// 逐级退到 duration − TTFT、completed − started；都拿不到 → None。
pub fn generation_window_ms(call: &ModelCallUsage) -> Option<i64> {
    if let (Some(completed), Some(first)) = (call.completed_at, call.first_token_at) {
        let w = completed - first;
        if w > 0 {
            return Some(w);
        }
    }
    if let (Some(duration), Some(ttft)) = (call.duration_ms, call.time_to_first_token_ms) {
        let w = duration - ttft;
        if w > 0 {
            return Some(w);
        }
    }
    if let Some(completed) = call.completed_at {
        let w = completed - call.started_at;
        if w > 0 {
            return Some(w);
        }
    }
    None
}

/// 单次调用的生成速度（tok/s）；窗口无效或过短 → None。
pub fn call_speed_per_sec(call: &ModelCallUsage) -> Option<f64> {
    let window = generation_window_ms(call)?;
    if window < MIN_WINDOW_MS {
        return None;
    }
    let tokens = call_tokens(call.output_tokens, call.reasoning_tokens);
    if tokens <= 0 {
        return None;
    }
    Some(tokens as f64 / window as f64 * 1000.0)
}

/// 一轮的聚合用量（由调用方从 model_usage 行 SUM 而来；分子分母统计**同一批行**）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TurnGenAggregate {
    /// Σ(output + reasoning)，只统计带有效生成窗口的行。
    pub tokens: i64,
    /// Σ(completed_at − first_token_at)（ms，纯生成段合计）；聚合不可用为 None。
    pub gen_window_ms: Option<i64>,
}

/// 轮级纯生成速度（tok/s）：Σtokens ÷ Σ生成窗口。每一段都从该次调用的**首 token**
/// 起算（TTFT 不进分母），与实时口径 callSpeedPerSec 同语义——收工定格的数字和
/// 干活时看到的数字可以直接比（2026-11-01 按用户反馈从墙钟口径改过来：墙钟分母
/// 含工具执行时间，模型没吐字钟照走，轮均会被系统性拉低一大截，两个数没法对）。
/// 生成窗口合计拿不到（旧版 ZCode 无 first_token_at）→ None，调用方回落墙钟口径。
pub fn turn_pure_speed_per_sec(agg: &TurnGenAggregate) -> Option<f64> {
    let window = agg.gen_window_ms?;
    if window <= MIN_WINDOW_MS {
        return None;
    }
    if agg.tokens <= 0 {
        return None;
    }
    Some(agg.tokens as f64 / window as f64 * 1000.0)
}

/// 墙钟轮均（tok/s）：分母 = first_model_start_at → completed_at（结束不了的行用 now_ms 兜底）。
/// **回落口径**：仅当库里拿不到每次调用的首 token 时间（旧版 ZCode）才用——含工具执行
/// 时间与各次 TTFT，会明显低于纯生成速度，展示时语义与实时不同。
pub fn turn_average_per_sec(row: &TurnUsageRow, now_ms: i64) -> Option<f64> {
    let tokens = call_tokens(row.output_tokens, row.reasoning_tokens);
    if tokens <= 0 {
        return None;
    }
    let end = row.completed_at.unwrap_or(now_ms);
    let start = row.first_model_start_at.unwrap_or(row.started_at);
    let duration = end - start;
    if duration <= MIN_WINDOW_MS {
        return None;
    }
    Some(tokens as f64 / duration as f64 * 1000.0)
}

/// JS `toFixed(1)` 的近似：`{:.1}` 格式化。两者对同一 f64 的十进制舍入一致
/// （都按二进制精确值就近舍入），测试锚点钉住边界。
fn to_fixed_1(v: f64) -> String {
    format!("{v:.1}")
}

/// token 总量的短格式：842 → "842"，12345 → "12.3k"，19997 → "20k"，1234567 → "1.2m"。
pub fn format_tokens(n: f64) -> String {
    if !n.is_finite() || n < 0.0 {
        return "0".into();
    }
    let trim_dot_zero = |s: String| -> String {
        s.strip_suffix(".0").map(str::to_string).unwrap_or(s)
    };
    if n < 1000.0 {
        return format!("{}", n.round() as i64);
    }
    if n < 1_000_000.0 {
        return format!("{}k", trim_dot_zero(to_fixed_1(n / 1000.0)));
    }
    format!("{}m", trim_dot_zero(to_fixed_1(n / 1_000_000.0)))
}

/// 速度短格式：None → "…"（占位，表"有样本但算不出数"），<10 保留一位小数，其余取整。
pub fn format_speed(v: Option<f64>) -> String {
    let Some(v) = v else {
        return "…".into();
    };
    if !v.is_finite() || v < 0.0 {
        return "…".into();
    }
    let s = if v < 10.0 {
        to_fixed_1(v)
    } else {
        format!("{}", v.round() as i64)
    };
    format!("{s} tok/s")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一次正常调用的夹具（数值取自真实库最近一轮的第一次调用：902 tok / 11.9s ≈ 76 tok/s）。
    fn call(over: impl FnOnce(&mut ModelCallUsage)) -> ModelCallUsage {
        let mut c = ModelCallUsage {
            id: "call-1".into(),
            session_id: "sess_x".into(),
            turn_id: Some("turn_a".into()),
            output_tokens: 902,
            reasoning_tokens: 0,
            started_at: 1_793_525_503_596,
            first_token_at: Some(1_793_525_504_100),
            completed_at: Some(1_793_525_515_501),
            duration_ms: Some(11_905),
            time_to_first_token_ms: Some(504),
        };
        over(&mut c);
        c
    }

    /// 一轮的夹具（真实库最近一轮：19997 tok，709.85s 轮时长，轮均 ≈ 28 tok/s）。
    fn turn(over: impl FnOnce(&mut TurnUsageRow)) -> TurnUsageRow {
        let mut t = TurnUsageRow {
            session_id: "sess_x".into(),
            turn_id: Some("turn_a".into()),
            started_at: 1_793_525_502_730,
            first_model_start_at: Some(1_793_525_503_596),
            completed_at: Some(1_793_525_621_258),
            output_tokens: 19_997,
            reasoning_tokens: 0,
        };
        over(&mut t);
        t
    }

    #[test]
    fn call_speed_首选_completed_firsttoken_窗口() {
        // 夹具窗口 = 11_401ms、902 tok → ≈79.1 tok/s；真实库同轮样本按 completed−started
        // 口径是 ≈76 tok/s——两口径都合理，这里钉的是**实现口径**（剔 TTFT），防漂移。
        let c = call(|_| {});
        let window = c.completed_at.unwrap() - c.first_token_at.unwrap();
        assert_eq!(generation_window_ms(&c), Some(window));
        assert_eq!(call_speed_per_sec(&c), Some(call_tokens(902, 0) as f64 / window as f64 * 1000.0));
    }

    #[test]
    fn call_speed_无_firsttoken_逐级退窗口() {
        let c1 = call(|c| c.first_token_at = None);
        assert_eq!(
            generation_window_ms(&c1),
            Some(c1.duration_ms.unwrap() - c1.time_to_first_token_ms.unwrap())
        );
        let c2 = call(|c| {
            c.first_token_at = None;
            c.duration_ms = None;
            c.time_to_first_token_ms = None;
        });
        assert_eq!(generation_window_ms(&c2), Some(c2.completed_at.unwrap() - c2.started_at));
    }

    #[test]
    fn call_speed_三级窗口都拿不到_返回_none() {
        let c = call(|c| {
            c.completed_at = None;
            c.duration_ms = None;
        });
        assert_eq!(call_speed_per_sec(&c), None);
        assert_eq!(generation_window_ms(&c), None);
    }

    #[test]
    fn call_speed_窗口低于下限视为假尖峰() {
        // TTFT 占满窗口的极端：只吐了 3 个 token、窗口 200ms → 表面 15 tok/s，实为噪声
        let c = call(|c| {
            c.first_token_at = Some(0);
            c.completed_at = Some(200);
            c.output_tokens = 3;
        });
        assert_eq!(call_speed_per_sec(&c), None);
        // 恰好压线（= 500ms）仍有效：阈值语义是「< MIN 无效」（与实现注释一致）
        let c2 = call(|c| {
            c.first_token_at = Some(0);
            c.completed_at = Some(MIN_WINDOW_MS);
        });
        assert_eq!(call_speed_per_sec(&c2), Some(1804.0));
    }

    #[test]
    fn call_speed_零_token_行不出数() {
        let c = call(|c| c.output_tokens = 0);
        assert_eq!(call_speed_per_sec(&c), None);
    }

    #[test]
    fn call_tokens_推理计入生成量() {
        assert_eq!(call_tokens(100, 50), 150);
    }

    #[test]
    fn turn_pure_speed_与实时同口径() {
        // 锚点取自真实一轮：51,745 tok ÷ 352.6s 纯生成 ≈ 146.7 tok/s（墙钟口径只有 62.7——
        // 差出来的 472s 是工具执行时间，不应进速度分母，这正是改口径的原因）
        let agg = TurnGenAggregate { tokens: 51_745, gen_window_ms: Some(352_600) };
        assert_eq!(
            turn_pure_speed_per_sec(&agg),
            Some(51_745.0 / 352_600.0 * 1000.0)
        );
        let agg2 = TurnGenAggregate { tokens: 1000, gen_window_ms: Some(10_000) };
        assert_eq!(turn_pure_speed_per_sec(&agg2), Some(100.0));
    }

    #[test]
    fn turn_pure_speed_窗口无效或零_token_返回_none() {
        assert_eq!(turn_pure_speed_per_sec(&TurnGenAggregate { tokens: 1000, gen_window_ms: None }), None);
        assert_eq!(turn_pure_speed_per_sec(&TurnGenAggregate { tokens: 1000, gen_window_ms: Some(MIN_WINDOW_MS) }), None);
        assert_eq!(turn_pure_speed_per_sec(&TurnGenAggregate { tokens: 0, gen_window_ms: Some(10_000) }), None);
    }

    #[test]
    fn turn_average_用_first_model_start_起算() {
        let row = turn(|_| {});
        let duration = row.completed_at.unwrap() - row.first_model_start_at.unwrap();
        assert_eq!(turn_average_per_sec(&row, 0), Some(19_997.0 / duration as f64 * 1000.0));
    }

    #[test]
    fn turn_average_未结束用_now_兜底() {
        let row = turn(|t| t.completed_at = None);
        let now = row.first_model_start_at.unwrap() + 700_000; // 700s
        assert_eq!(turn_average_per_sec(&row, now), Some(19_997.0 / 700_000.0 * 1000.0));
    }

    #[test]
    fn turn_average_零_token_或时长过短_返回_none() {
        assert_eq!(turn_average_per_sec(&turn(|t| t.output_tokens = 0), 0), None);
        let started = turn(|_| {}).started_at;
        assert_eq!(turn_average_per_sec(&turn(|t| t.completed_at = Some(started + 100)), 0), None);
    }

    #[test]
    fn format_tokens_短格式锚点() {
        assert_eq!(format_tokens(842.0), "842");
        assert_eq!(format_tokens(12345.0), "12.3k");
        assert_eq!(format_tokens(19_997.0), "20k"); // .0 抹掉，别显示 20.0k
        assert_eq!(format_tokens(1000.0), "1k");
        assert_eq!(format_tokens(1_234_567.0), "1.2m");
        assert_eq!(format_tokens(0.0), "0");
    }

    #[test]
    fn format_speed_短格式锚点() {
        assert_eq!(format_speed(None), "…");
        assert_eq!(format_speed(Some(9.44)), "9.4 tok/s");
        assert_eq!(format_speed(Some(88.6)), "89 tok/s");
        assert_eq!(format_speed(Some(28.17)), "28 tok/s");
    }

    #[test]
    fn turn_key_可空兼容() {
        assert_eq!(turn_key("sess_x", Some("turn_a")), "sess_x/turn_a");
        assert_eq!(turn_key("sess_x", None), "sess_x/@unknown");
    }
}
