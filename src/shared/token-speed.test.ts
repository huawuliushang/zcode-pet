/**
 * tokens 速度纯逻辑契约测试。数字锚点来自 2026-11-01 对本机真实用量库的样本验算
 * （见 src/shared/token-speed.ts 头注释），改算式前先想清楚这些锚点为什么是这个值。
 */
import test from 'node:test';
import assert from 'node:assert/strict';

import {
  MIN_WINDOW_MS,
  callSpeedPerSec,
  callTokens,
  formatSpeed,
  formatTokens,
  generationWindowMs,
  turnAveragePerSec,
  turnKey,
  turnPureSpeedPerSec,
  type ModelCallUsage,
  type TurnUsageRow,
} from './token-speed.ts';

/** 一次正常调用的夹具（数值取自真实库最近一轮的第一次调用：902 tok / 11.9s ≈ 76 tok/s）。 */
function call(over: Partial<ModelCallUsage> = {}): ModelCallUsage {
  return {
    id: 'call-1',
    sessionId: 'sess_x',
    turnId: 'turn_a',
    outputTokens: 902,
    reasoningTokens: 0,
    startedAt: 1_793_525_503_596,
    firstTokenAt: 1_793_525_504_100,
    completedAt: 1_793_525_515_501,
    durationMs: 11_905,
    timeToFirstTokenMs: 504,
    ...over,
  };
}

/** 一轮的夹具（真实库最近一轮：19997 tok，709.85s 轮时长，轮均 ≈ 28 tok/s）。 */
function turn(over: Partial<TurnUsageRow> = {}): TurnUsageRow {
  return {
    sessionId: 'sess_x',
    turnId: 'turn_a',
    startedAt: 1_793_525_502_730,
    firstModelStartAt: 1_793_525_503_596,
    completedAt: 1_793_525_621_258,
    outputTokens: 19_997,
    reasoningTokens: 0,
    ...over,
  };
}

// ---------- 单次调用速度 ----------

test('callSpeedPerSec 首选 completed − firstToken 窗口（纯生成段，剔 TTFT）', () => {
  // 夹具窗口 = 11_401ms、902 tok → ≈79.1 tok/s；真实库同轮样本按 completed−started
  // 口径是 ≈76 tok/s——两口径都合理，这里钉的是**实现口径**（剔 TTFT），防漂移。
  const c = call();
  const window = c.completedAt! - c.firstTokenAt!;
  assert.equal(generationWindowMs(c), window);
  assert.equal(callSpeedPerSec(c), (callTokens(c) / window) * 1000);
});

test('callSpeedPerSec 无 firstTokenAt 时退 duration − TTFT，再退 completed − started', () => {
  const c1 = call({ firstTokenAt: null });
  assert.equal(generationWindowMs(c1), c1.durationMs! - c1.timeToFirstTokenMs!);
  const c2 = call({ firstTokenAt: null, durationMs: null, timeToFirstTokenMs: null });
  assert.equal(generationWindowMs(c2), c2.completedAt! - c2.startedAt!);
});

test('callSpeedPerSec 三级窗口都拿不到（未完成）→ null', () => {
  assert.equal(callSpeedPerSec(call({ completedAt: null, durationMs: null })), null);
  assert.equal(generationWindowMs(call({ completedAt: null, durationMs: null })), null);
});

test(`callSpeedPerSec 窗口 < ${MIN_WINDOW_MS}ms 视为假尖峰，拒绝出数`, () => {
  // TTFT 占满窗口的极端：只吐了 3 个 token、窗口 200ms → 表面 15 tok/s，实为噪声
  assert.equal(callSpeedPerSec(call({ firstTokenAt: 0, completedAt: 200, outputTokens: 3 })), null);
  // 恰好压线（= 500ms）仍有效：阈值语义是「< MIN 无效」（与实现注释一致）
  assert.equal(callSpeedPerSec(call({ firstTokenAt: 0, completedAt: MIN_WINDOW_MS })), 1804);
});

test('callSpeedPerSec 零 token 行不出数（全零失败行不算生成）', () => {
  assert.equal(callSpeedPerSec(call({ outputTokens: 0 })), null);
});

test('callSpeedPerSec 推理 token 计入生成量', () => {
  assert.equal(callTokens({ outputTokens: 100, reasoningTokens: 50 }), 150);
});

// ---------- 轮级速度 ----------

test('turnPureSpeedPerSec：Σtokens ÷ Σ生成窗口，与实时同口径（每段从各自首 token 起算）', () => {
  // 锚点取自真实一轮：51,745 tok ÷ 352.6s 纯生成 ≈ 146.7 tok/s（墙钟口径只有 62.7——
  // 差出来的 472s 是工具执行时间，不应进速度分母，这正是改口径的原因）
  assert.equal(turnPureSpeedPerSec({ tokens: 51_745, genWindowMs: 352_600 }), (51_745 / 352_600) * 1000);
  assert.equal(turnPureSpeedPerSec({ tokens: 1000, genWindowMs: 10_000 }), 100);
});

test('turnPureSpeedPerSec：窗口合计无效（拿不到/过短）或零 token → null', () => {
  assert.equal(turnPureSpeedPerSec({ tokens: 1000, genWindowMs: null }), null);
  assert.equal(turnPureSpeedPerSec({ tokens: 1000, genWindowMs: MIN_WINDOW_MS }), null);
  assert.equal(turnPureSpeedPerSec({ tokens: 0, genWindowMs: 10_000 }), null);
});

test('turnAveragePerSec（回落口径）用 first_model_start_at 起算（剔除轮首开销）', () => {
  const row = turn();
  const duration = row.completedAt! - row.firstModelStartAt!;
  assert.equal(turnAveragePerSec(row, 0), (19_997 / duration) * 1000);
});

test('turnAveragePerSec 轮未结束（completedAt 空）用 now 兜底', () => {
  const row = turn({ completedAt: null });
  const now = row.firstModelStartAt! + 700_000; // 700s
  assert.equal(turnAveragePerSec(row, now), (19_997 / 700_000) * 1000);
});

test('turnAveragePerSec 零 token / 时长过短 → null', () => {
  assert.equal(turnAveragePerSec(turn({ outputTokens: 0 }), 0), null);
  assert.equal(turnAveragePerSec(turn({ completedAt: turn().startedAt + 100 }), 0), null);
});

// ---------- 格式化（渲染端角标文案的契约） ----------

test('formatTokens 短格式锚点', () => {
  assert.equal(formatTokens(842), '842');
  assert.equal(formatTokens(12345), '12.3k');
  assert.equal(formatTokens(19_997), '20k'); // .0 抹掉，别显示 20.0k
  assert.equal(formatTokens(1000), '1k');
  assert.equal(formatTokens(1_234_567), '1.2m');
  assert.equal(formatTokens(0), '0');
});

test('formatSpeed 短格式锚点：null 占位、小数保留一位、其余取整', () => {
  assert.equal(formatSpeed(null), '…');
  assert.equal(formatSpeed(9.44), '9.4 tok/s');
  assert.equal(formatSpeed(88.6), '89 tok/s');
  assert.equal(formatSpeed(28.17), '28 tok/s');
});

// ---------- 轮身份 ----------

test('turnKey：turn_id 可空（旧行兼容，不与任何真实轮撞键）', () => {
  assert.equal(turnKey('sess_x', 'turn_a'), 'sess_x/turn_a');
  assert.equal(turnKey('sess_x', null), 'sess_x/@unknown');
});
