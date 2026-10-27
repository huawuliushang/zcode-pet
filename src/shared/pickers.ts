/**
 * 纯选择逻辑：随机挑选，不依赖 DOM，可独立单测。
 */

/** 从字符串池里等概率随机抽一个；exclude 排除某个名字（避免连续重复） */
export const pick = <T>(pool: T[], exclude?: T): T => {
  const entries = exclude ? pool.filter((n) => n !== exclude) : pool;
  // 排除后池空（单元素池 + 排除自己）：退回原池抽——宁可重复，也不要返回 undefined
  const src = entries.length ? entries : pool;
  return src[Math.floor(Math.random() * src.length)];
};

/** 生成 [min, max) 区间内的随机整数 */
export const randomBetween = (min: number, max: number): number => Math.floor(min + Math.random() * (max - min));

/**
 * 掷骰：roll ∈ [0,1) → 下一个动画类别（纯函数，可单测）。
 * 权重来自 idle / turn / move 三档，剩余概率归入 'action'。
 */
export type RollKind = 'idle' | 'turn' | 'move' | 'action';

export interface RollWeights {
  idle: number;
  turn: number;
  move: number;
}

/**
 * 按权重掷骰。fixed（宠物固定在角落）为真时 turn/move 两档按 0 算，
 * 只可能返回 'idle' 或 'action'。
 */
export const rollKind = (roll: number, w: RollWeights, fixed?: boolean): RollKind => {
  const turn = fixed ? 0 : w.turn;
  const move = fixed ? 0 : w.move;
  const topEnd = (w.idle + turn + move) / 100;
  if (roll < w.idle / 100) return 'idle';
  if (roll < (w.idle + turn) / 100) return 'turn';
  if (roll < topEnd) return 'move';
  return 'action';
};
