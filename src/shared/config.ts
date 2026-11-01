/**
 * 配置层纯逻辑：类型定义、JSONC 解析、字段校验、默认 ← 用户层合并。
 *
 * 与 dsh-pet 的 src/host/config.ts 同一套语义（那份的注释写得更全，此处只留要点）：
 *   - 内置默认（assets/config.default.jsonc）是唯一默认值来源，代码里**不**再放一份默认常量
 *     ——两份必然漂移，「绝对正确的默认」只能有一个出处；
 *   - 用户层写了 → 整段用自己的；没写 → 静默取默认；**显式写了但非法 → 告警 + 取默认**
 *     （保证返回值永远填满且合法，消费端不做任何兜底）；
 *   - 对象字段**整段替换**，不做子键回填（结构性约定，注释见 assets/config.default.jsonc）。
 *
 * 为什么放 shared：主进程（读盘/合并/写盘/设置页 IPC）与渲染端（消费动画池/物理/文案）
 * 都要认同一份类型与校验规则；本文件是纯函数（唯一依赖 node 无关的类型与其他 shared 模块），
 * 渲染端 bundle 可以直接打进。读盘/写盘的 node 侧实现在 src/main/config-store.ts。
 */
import type { PhysicsParams } from './physics.ts';
import type { RollWeights } from './pickers.ts';
import type { WorkState } from './types.ts';
import type { Corner } from './motion.ts';
import { DEFAULT_PET_SIZE } from './constants.ts';

/** 宠物朝向。`left` = 素材原样（GLM 素材原生朝左），`right` = 镜像。 */
export type PetFacing = 'left' | 'right';

/** 七个工作档位（键集合与 WorkState 严格一致，缺一档即整段非法）。 */
const WORK_STATES: readonly WorkState[] = ['idle', 'thinking', 'working', 'result', 'waiting', 'error', 'done'];

const CORNERS: readonly Corner[] = ['top-left', 'top-right', 'bottom-left', 'bottom-right'];

/** 尺寸缩放合法区间（百分比，含端点）：25% 小到点不中，400% 盖满大半屏——用户拍板的上下限。 */
export const PET_SCALE_MIN = 25;
export const PET_SCALE_MAX = 400;

/** 百分比 → 实际宠物宽度（DIP）。100% = DEFAULT_PET_SIZE（原尺寸锚点）。 */
export const petDipSize = (scale: number): number => (DEFAULT_PET_SIZE * scale) / 100;

/** 完整配置成品（所有字段已填满、已校验）。 */
export interface PetConfig {
  pet: {
    /** 尺寸缩放（百分比）：100 = 原尺寸（DEFAULT_PET_SIZE DIP），区间 [25, 400]。 */
    scale: number;
    position: { corner: Corner; marginX: number; marginY: number };
    persistPosition: boolean;
  };
  physics: PhysicsParams;
  animationWeights: RollWeights;
  animations: {
    idle: string;
    turn: string;
    drag: string;
    moveLeft: string;
    moveRight: string;
    clickResponses: string[];
    randomActions: string[];
    noMirror: string[];
    events: Record<WorkState, string>;
  };
  workStatusTexts: Record<WorkState, string[]>;
  /** ZCode 主程序路径；空串 = 自动探测。 */
  zcodeExe: string;
  /**
   * 素材套件名（<userData>/pets/<名>-animation/，5.4）；空串 = 不启用套件。
   * 只影响 webm 的解析顺序（散装 → 套件 → 内置，同名用户优先）；目录不存在由
   * 主进程扫描时兜底（告警 + 按空串处理），这里不校验存在性。
   */
  assetPack: string;
  /**
   * tokens 速度角标（⚡ 42 tok/s）：数据来自主进程对 ZCode 用量库的只读轮询。
   * 关掉只隐藏角标——轮询照跑（2.5s 两条小查询，实测 ≈18ms，不值得为它接
   * 配置热重载的生命周期），对用量库永远零写入。
   */
  tokenSpeed: { enabled: boolean };
}

/**
 * 运行时状态（userData/state.json）——**不是**用户偏好，不进 config.jsonc：
 * 朝向和上次位置由主进程在拖拽/抛掷停稳后防抖写盘，频率远高于设置变更，
 * 混进 config.jsonc 会把用户手写的注释反复重写掉。
 */
export interface PetState {
  /** 上次停留位置（宠物包围盒左上角，屏幕 DIP）；null = 没有记录，启动按 position 角落锚定。 */
  lastPosition: { x: number; y: number } | null;
  facing: PetFacing;
}

// ---------- JSONC 解析 ----------

/**
 * 仅删除字符串之外的 JSONC 注释，保留字符串转义与相邻 JSON token 的分隔
 * （照搬 dsh-pet 的实现：块注释只抹字符保换行，行注释整行换空格）。
 */
export function stripJsonc(src: string): string {
  let out = '';
  let inString = false;
  for (let i = 0; i < src.length; i++) {
    const ch = src[i];
    if (inString) {
      out += ch;
      if (ch === '\\' && i + 1 < src.length) {
        out += src[++i];
      } else if (ch === '"') {
        inString = false;
      }
    } else if (ch === '"') {
      inString = true;
      out += ch;
    } else if (ch === '/' && src[i + 1] === '/') {
      out += ' ';
      while (i + 1 < src.length && src[i + 1] !== '\r' && src[i + 1] !== '\n') i++;
    } else if (ch === '/' && src[i + 1] === '*') {
      const end = src.indexOf('*/', i + 2);
      if (end === -1) throw new SyntaxError('Unterminated JSONC block comment');
      out += src.slice(i, end + 2).replace(/[^\r\n]/g, ' ');
      i = end + 1;
    } else {
      out += ch;
    }
  }
  return out.trim();
}

/** 解析 JSONC 文本为普通对象；语法错误抛异常（调用方决定告警还是回落）。 */
export function parseJsoncText(src: string): Record<string, unknown> {
  const raw = JSON.parse(stripJsonc(src)) as unknown;
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new SyntaxError('JSONC 顶层必须是对象');
  }
  return raw as Record<string, unknown>;
}

// ---------- 校验（读取侧与设置页保存侧共用同一份规则） ----------

const isObj = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v);
const isFiniteNum = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v);
const isNonEmptyStr = (v: unknown): v is string => typeof v === 'string' && v.length > 0;
/** 非空字符串数组；empty=false 时空数组也非法（点击池/文案池空了没有意义）。 */
const isStrArray = (v: unknown, empty = false): v is string[] =>
  Array.isArray(v) && (empty || v.length > 0) && v.every((s) => isNonEmptyStr(s));

const isPetField = (v: unknown): v is PetConfig['pet'] => {
  if (!isObj(v)) return false;
  const scale = v.scale;
  if (!isFiniteNum(scale) || scale < PET_SCALE_MIN || scale > PET_SCALE_MAX) return false;
  const pos = v.position;
  if (!isObj(pos)) return false;
  if (typeof pos.corner !== 'string' || !CORNERS.includes(pos.corner as Corner)) return false;
  if (!isFiniteNum(pos.marginX) || !isFiniteNum(pos.marginY)) return false;
  return typeof v.persistPosition === 'boolean';
};

/** 物理段校验与 dsh 同口径（gravity ≥ 0、restitution ∈ [0,1]、throwPower > 0）。 */
const isPhysicsField = (v: unknown): v is PetConfig['physics'] => {
  if (!isObj(v)) return false;
  const { gravity, restitution, groundFriction, ceilingBounce, throwPower } = v;
  return (
    isFiniteNum(gravity) &&
    gravity >= 0 &&
    isFiniteNum(restitution) &&
    restitution >= 0 &&
    restitution <= 1 &&
    isFiniteNum(groundFriction) &&
    groundFriction >= 0 &&
    typeof ceilingBounce === 'boolean' &&
    isFiniteNum(throwPower) &&
    throwPower > 0
  );
};

const isWeightsField = (v: unknown): v is PetConfig['animationWeights'] => {
  if (!isObj(v)) return false;
  for (const key of ['idle', 'turn', 'move'] as const) {
    const w = v[key];
    if (!isFiniteNum(w) || w < 0) return false;
  }
  return true;
};

const isAnimationsField = (v: unknown): v is PetConfig['animations'] => {
  if (!isObj(v)) return false;
  for (const key of ['idle', 'turn', 'drag', 'moveLeft', 'moveRight'] as const) {
    if (!isNonEmptyStr(v[key])) return false;
  }
  if (!isStrArray(v.clickResponses) || !isStrArray(v.randomActions)) return false;
  if (!isStrArray(v.noMirror, true)) return false;
  const events = v.events;
  if (!isObj(events)) return false;
  // 七档必须写全：少一档渲染端播 undefined 动画，等于静默坏一个工作状态
  return WORK_STATES.every((s) => isNonEmptyStr(events[s]));
};

const isTextsField = (v: unknown): v is PetConfig['workStatusTexts'] => {
  if (!isObj(v)) return false;
  return WORK_STATES.every((s) => isStrArray(v[s]));
};

const isZcodeExeField = (v: unknown): v is string => typeof v === 'string';
const isAssetPackField = (v: unknown): v is string => typeof v === 'string';

const isTokenSpeedField = (v: unknown): v is PetConfig['tokenSpeed'] => {
  if (!isObj(v)) return false;
  return typeof v.enabled === 'boolean';
};

/** 顶层字段校验入口：合法返回 true。设置页保存与读取合并共用，不各写一套。 */
export function configFieldValid(key: string, value: unknown): boolean {
  switch (key) {
    case 'pet':
      return isPetField(value);
    case 'physics':
      return isPhysicsField(value);
    case 'animationWeights':
      return isWeightsField(value);
    case 'animations':
      return isAnimationsField(value);
    case 'workStatusTexts':
      return isTextsField(value);
    case 'zcodeExe':
      return isZcodeExeField(value);
    case 'assetPack':
      return isAssetPackField(value);
    case 'tokenSpeed':
      return isTokenSpeedField(value);
    default:
      return false; // 未知顶层字段一律不认（也不透传进成品）
  }
}

/** 已知的顶层字段清单（合并与保存透传都按这份走）。 */
export const CONFIG_KEYS = [
  'pet',
  'physics',
  'animationWeights',
  'animations',
  'workStatusTexts',
  'zcodeExe',
  'assetPack',
  'tokenSpeed',
] as const;

/**
 * 断言一份原始对象是**完整合法**的配置（内置默认文件用；非法即安装损坏，直接抛）。
 * 与 configFieldValid 的区别：前者认「单段」，这里要求所有段齐全——内置默认必须填满
 * 所有字段，否则用户层永远补不回缺省值。
 */
export function assertCompleteConfig(raw: unknown): asserts raw is PetConfig {
  if (!isObj(raw)) throw new Error('配置顶层必须是对象');
  for (const key of CONFIG_KEYS) {
    if (!(key in raw)) throw new Error(`内置默认配置缺 ${key} 段`);
    if (!configFieldValid(key, raw[key])) throw new Error(`内置默认配置的 ${key} 段非法`);
  }
}

/**
 * 默认 ← 用户层合并：顶层逐字段（没写 → 默认；写了非法 → 告警 + 默认）。
 * 用户层整体不是对象（解析失败）→ 原样返回默认（告警由调用方在读文件时发，这里不重复）。
 * 未知顶层字段被忽略（成品只含已知字段）。
 */
export function mergeConfig(base: PetConfig, overlay: unknown, warn?: (message: string) => void): PetConfig {
  if (!isObj(overlay)) return base;
  const out: PetConfig = { ...base, pet: { ...base.pet, position: { ...base.pet.position } } };
  for (const [key, raw] of Object.entries(overlay)) {
    if (raw === undefined) continue; // 没写：静默取默认（结构性常态，不告警）
    // 每段用自己的类型守卫窄化（configFieldValid 只回布尔，赋值处需要证明类型）；
    // 显式写了但非法 → 告警 + 保留默认
    switch (key) {
      case 'pet':
        if (isPetField(raw)) out.pet = raw;
        else warn?.('配置 pet 段非法，已取默认值');
        break;
      case 'physics':
        if (isPhysicsField(raw)) out.physics = raw;
        else warn?.('配置 physics 段非法，已取默认值');
        break;
      case 'animationWeights':
        if (isWeightsField(raw)) out.animationWeights = raw;
        else warn?.('配置 animationWeights 段非法，已取默认值');
        break;
      case 'animations':
        if (isAnimationsField(raw)) out.animations = raw;
        else warn?.('配置 animations 段非法，已取默认值');
        break;
      case 'workStatusTexts':
        if (isTextsField(raw)) out.workStatusTexts = raw;
        else warn?.('配置 workStatusTexts 段非法，已取默认值');
        break;
      case 'zcodeExe':
        if (isZcodeExeField(raw)) out.zcodeExe = raw;
        else warn?.('配置 zcodeExe 非法，已取默认值');
        break;
      case 'assetPack':
        if (isAssetPackField(raw)) out.assetPack = raw;
        else warn?.('配置 assetPack 非法，已取默认值');
        break;
      case 'tokenSpeed':
        if (isTokenSpeedField(raw)) out.tokenSpeed = raw;
        else warn?.('配置 tokenSpeed 段非法，已取默认值');
        break;
      default:
        break; // 未知顶层字段：忽略（成品只含已知字段）
    }
  }
  return out;
}

/**
 * 设置页保存的白名单重建（dsh 语义：**传了才算白名单**）：
 *   - 提交里**真的带了**的管理字段（pet/physics/animationWeights/workStatusTexts/zcodeExe）
 *     → 校验后写入；带了但非法 → 返回 null（调用方回错误给设置页，绝不落半份配置）；
 *   - 提交里没带的字段（含设置页不管理的 animations 等手改高级配置）→ 从磁盘现有
 *     用户层原样透传——否则设置页每保存一次，用户手改的动画池/漏传的字段就被抹回默认一次。
 */
export function buildUserConfig(
  patch: unknown,
  existing: Record<string, unknown> | undefined,
): Record<string, unknown> | null {
  if (!isObj(patch)) return null;
  const out: Record<string, unknown> = {};
  const bodyOwned = new Set<string>();
  for (const key of CONFIG_KEYS) {
    const own = patch[key];
    if (own !== undefined) {
      if (!configFieldValid(key, own)) return null;
      out[key] = own;
      bodyOwned.add(key);
      continue;
    }
    // 没提交的已知字段：磁盘上写了什么就保留什么（没写则该键不出现在用户层）
    if (existing && existing[key] !== undefined) out[key] = existing[key];
  }
  // 已知字段之外的顶层键（未来新增的手改字段）也原样带过，不丢弃用户内容
  if (existing) {
    for (const key of Object.keys(existing)) {
      if (!CONFIG_KEYS.includes(key as (typeof CONFIG_KEYS)[number])) out[key] = existing[key];
    }
  }
  return out;
}
