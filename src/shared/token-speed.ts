/**
 * tokens 速度（tok/s）纯逻辑层：从 ZCode 用量库的行数据算出「生成速度」与格式化。
 *
 * 数据源（为什么是 DB 而不是 hook）：ZCode 的 hook 载荷不带任何 token 用量
 * （fox-widget 同样不依赖 hook 拿用量），但 ZCode 自己会把每次模型调用落库到
 * `~/.zcode/cli/db/db.sqlite`（env ZCODE_HOME 可覆盖）：
 *   - model_usage 一行 = 一次模型调用，真实库带 first_token_at / completed_at /
 *     duration_ms / time_to_first_token_ms（毫秒）——比 zcode-fox-widget 手写的
 *     fixture 丰富，可以算**精确的单次生成速度**（2026-11-01 对本机真实库
 *     PRAGMA table_info 定案，样本验算 76~90 tok/s 稳定合理）；
 *   - turn_usage 一行 = 一轮（agent 循环），**只在轮结束后落行**（真实库状态分布
 *     只有 completed/cancelled/error，没有 running）——所以实时速度盯 model_usage，
 *     轮汇总才用 turn_usage。
 *
 * 口径：
 *   - 「生成窗口」= completed_at − first_token_at（剔除首字延迟 TTFT，才是纯生成时间）；
 *     拿不到时退 duration_ms − time_to_first_token_ms，再退 completed_at − started_at
 *     （含 TTFT，略低估但可用）。
 *   - tokens = output_tokens + reasoning_tokens（推理与可见输出同属"这次生成了多少"）。
 *   - 窗口 < MIN_WINDOW_MS（500ms）视为无有效样本：TTFT 占满窗口/空回复会造成
 *     "3 个 token ÷ 0.2s = 15 tok/s" 式的假尖峰，宁可不出数。
 *   - **不做相邻行差分**：两次调用之间的差值区间包含工具执行与排队时间，不是生成时间，
 *     严重失真（fox-widget 对成本同样按行累计、不做差分）。
 *   - 本文件只吃「已从 DB 行映射好的纯数据」，不 import node:sqlite——读库是主进程的
 *     薄壳（src/main/usage-watcher.ts），这里保持可在测试环境直接跑。
 */

/** model_usage 一行的最小映射（只取速度计算要用的列；毫秒时间戳）。 */
export interface ModelCallUsage {
  /** 调用身份（model_usage.id），轮询去重用；测试可留空串。 */
  id: string;
  sessionId: string;
  turnId: string | null;
  outputTokens: number;
  reasoningTokens: number;
  startedAt: number;
  firstTokenAt: number | null;
  completedAt: number | null;
  durationMs: number | null;
  timeToFirstTokenMs: number | null;
}

/** turn_usage 一行的最小映射（轮级汇总用；毫秒时间戳）。 */
export interface TurnUsageRow {
  sessionId: string;
  turnId: string | null;
  startedAt: number;
  /** 首次模型调用开始时刻——轮均分母用它，剔除轮首的非模型开销。 */
  firstModelStartAt: number | null;
  completedAt: number | null;
  outputTokens: number;
  reasoningTokens: number;
}

/** 主进程 → 渲染端的速度样本（IPC `pet:token-speed` 的载荷）。 */
export type TokenSpeedPhase = 'live' | 'final';

export interface TokenSpeedSample {
  phase: TokenSpeedPhase;
  /** 轮身份 `session/turn`；渲染端只显示数值，身份供 /state 观测与去重。 */
  turnKey: string;
  /** tok/s；null = 这次样本算不出有效速度（窗口过短等），渲染端按无数字处理。 */
  tokPerSec: number | null;
  /** live = 触发本样本的那次调用的 tokens；final = 整轮累计。 */
  tokens: number;
  /** 样本产生时刻（ms epoch）。 */
  at: number;
}

/** 轮身份键：session/turn。旧行 turn_id 可空（fox-widget 同款兼容）。 */
export const turnKey = (sessionId: string, turnId: string | null): string =>
  `${sessionId}/${turnId ?? '@unknown'}`;

/** 一次调用的生成 token 数（输出 + 推理）。 */
export const callTokens = (call: Pick<ModelCallUsage, 'outputTokens' | 'reasoningTokens'>): number =>
  call.outputTokens + call.reasoningTokens;

/** 生成窗口下限（ms）：更短的窗口当无效样本，防 TTFT/空回复假尖峰。 */
export const MIN_WINDOW_MS = 500;

/**
 * 单次调用的生成窗口（ms）：completed − firstToken 为首选（纯生成段），
 * 逐级退到 duration − TTFT、completed − started；都拿不到 → null。
 */
export function generationWindowMs(call: ModelCallUsage): number | null {
  if (call.completedAt !== null && call.firstTokenAt !== null) {
    const w = call.completedAt - call.firstTokenAt;
    if (w > 0) return w;
  }
  if (call.durationMs !== null && call.timeToFirstTokenMs !== null) {
    const w = call.durationMs - call.timeToFirstTokenMs;
    if (w > 0) return w;
  }
  if (call.completedAt !== null) {
    const w = call.completedAt - call.startedAt;
    if (w > 0) return w;
  }
  return null;
}

/** 单次调用的生成速度（tok/s）；窗口无效或过短 → null。 */
export function callSpeedPerSec(call: ModelCallUsage): number | null {
  const window = generationWindowMs(call);
  if (window === null || window < MIN_WINDOW_MS) return null;
  const tokens = callTokens(call);
  if (tokens <= 0) return null;
  return (tokens / window) * 1000;
}

/**
 * 轮级纯生成速度（tok/s）：Σtokens ÷ Σ生成窗口。每一段都从该次调用的**首 token**
 * 起算（TTFT 不进分母），与实时口径 callSpeedPerSec 同语义——收工定格的数字和
 * 干活时看到的数字可以直接比（2026-11-01 按用户反馈从墙钟口径改过来：墙钟分母
 * 含工具执行时间，模型没吐字钟照走，轮均会被系统性拉低一大截，两个数没法对）。
 * 生成窗口合计拿不到（旧版 ZCode 无 first_token_at）→ null，调用方回落墙钟口径。
 */
export function turnPureSpeedPerSec(agg: TurnGenAggregate): number | null {
  if (agg.genWindowMs === null || agg.genWindowMs <= MIN_WINDOW_MS) return null;
  if (agg.tokens <= 0) return null;
  return (agg.tokens / agg.genWindowMs) * 1000;
}

/** 一轮的聚合用量（由调用方从 model_usage 行 SUM 而来；分子分母统计**同一批行**）。 */
export interface TurnGenAggregate {
  /** Σ(output + reasoning)，只统计带有效生成窗口的行。 */
  tokens: number;
  /** Σ(completed_at − first_token_at)（ms，纯生成段合计）；聚合不可用为 null。 */
  genWindowMs: number | null;
}

/**
 * 墙钟轮均（tok/s）：分母 = first_model_start_at → completed_at（结束不了的行用 nowMs 兜底）。
 * **回落口径**：仅当库里拿不到每次调用的首 token 时间（旧版 ZCode）才用——含工具执行
 * 时间与各次 TTFT，会明显低于纯生成速度，展示时语义与实时不同。
 */
export function turnAveragePerSec(row: TurnUsageRow, nowMs: number): number | null {
  const tokens = row.outputTokens + row.reasoningTokens;
  if (tokens <= 0) return null;
  const end = row.completedAt ?? nowMs;
  const start = row.firstModelStartAt ?? row.startedAt;
  const duration = end - start;
  if (duration <= MIN_WINDOW_MS) return null;
  return (tokens / duration) * 1000;
}

/** token 总量的短格式：842 → "842"，12345 → "12.3k"，19997 → "20k"，1234567 → "1.2m"。 */
export function formatTokens(n: number): string {
  if (!Number.isFinite(n) || n < 0) return '0';
  const trim = (s: string): string => s.replace(/\.0$/, '');
  if (n < 1000) return String(Math.round(n));
  if (n < 1_000_000) return `${trim((n / 1000).toFixed(1))}k`;
  return `${trim((n / 1_000_000).toFixed(1))}m`;
}

/** 速度短格式：null → "…"（占位，表"有样本但算不出数"），<10 保留一位小数，其余取整。 */
export function formatSpeed(v: number | null): string {
  if (v === null || !Number.isFinite(v) || v < 0) return '…';
  const s = v < 10 ? v.toFixed(1) : String(Math.round(v));
  return `${s} tok/s`;
}
