/**
 * 拖拽抛掷物理（弹簧跟手 + 甩抛 + 重力反弹）——纯计算，无 DOM / rAF。
 *
 * 本文件移植自 dsh-pet 的 src/shared/physics.ts，手感参数与公式逐条保持一致：
 * 那套参数在 dsh-pet 里被单元测试"钉死"（抛掷初速锚点等），改公式必须同步改测试。
 * 之所以整体搬过来而不是重写：桌宠的抛掷手感是产品的一部分，
 * 两个项目对同一段物理给出不同的数字会让用户觉得"换了只宠物手就变了"。
 *
 * 坐标语义：全部为"宠物包围盒左上角"的像素坐标（工作区 px）。
 * 初速估算的轨迹样本用**指针**绝对坐标（screenX/screenY）——
 * 去掉两端的常数偏移后速度一致。
 */
import type { Rect } from './types.ts';
import { HIT_BOX } from './constants.ts';
import { indexAtPoint, nearestIndex, rectBottom, rectRight } from './displays.ts';

/** 拖拽弹簧刚度：越大跟手越紧 */
export const SPRING_K = 200;
/** 拖拽弹簧阻尼：ζ = c/(2√k) ≈ 1.06，过阻尼，不 overshoot */
export const SPRING_C = 30;

/** 拖拽轨迹保留窗口（ms）：只留最近这一段做初速估算 */
export const TRAIL_KEEP_MS = 200;
/** 初速估算窗口（ms） */
export const RELEASE_WINDOW_MS = 150;
/** 松手前停顿超过它 = 温柔放下（不带残余速度），即使之前甩过 */
export const RELEASE_STALE_MS = 150;
/** 窗口太短视为不可估算（ms） */
export const MIN_SPAN_MS = 20;
/** 分段速度的最小 dt（ms）：过小 dt 会把抖动放大成虚假峰值，短段向前合并 */
export const SEG_MIN_DT_MS = 8;
/** 低于此速度 = 不抛（原地放下），px/s */
export const DEAD_ZONE_SPEED = 500;
/** 甩出速度软上限（px/s）：cap*(1-e^(-s/cap))，任意力度下仍单调可区分，渐近不超过 cap */
export const MAX_THROW_SPEED = 3600;
/** 初速大小 = 端点均值*(1-w) + 窗口峰值*w（弥补快甩时位移集中在窗口内一小段的低估） */
export const PEAK_WEIGHT = 0.5;
/** 参考加速度（px/s²）：末段加速达到它即吃满增益 */
export const ACCEL_REF = 8000;
/** 加速度增益上限：仍在加速的甩动最多放大 60% */
export const ACCEL_GAIN_MAX = 0.6;

/** 抛掷重力（px/s²） */
export const GRAVITY = 1400;
/** 碰边恢复系数：每次反弹保留约 78% 速度 */
export const RESTITUTION = 0.78;
/** 地面水平摩擦（/s） */
export const GROUND_FRICTION = 2.5;

/** 抛掷物理参数。 */
export interface PhysicsParams {
  gravity: number;
  restitution: number;
  groundFriction: number;
  ceilingBounce: boolean;
  throwPower: number;
}

/** 默认物理参数（与内置配置一致）。 */
export const DEFAULT_PHYSICS: PhysicsParams = {
  gravity: GRAVITY,
  restitution: RESTITUTION,
  groundFriction: GROUND_FRICTION,
  ceilingBounce: true,
  throwPower: 1,
};

/** 总力度默认量（throwPower=1 即现状） */
export const DEFAULT_THROW_POWER = 1;
/** 落地时 |vy| 小于它直接停竖直 */
export const REST_VY = 40;
/** 地面上 |vx| 小于它认为已静止 */
export const REST_VX = 15;
/** 单步最大 dt（s）：防后台标签页/卡顿后恢复的巨帧跳变 */
export const MAX_STEP_DT = 0.05;

// ---- Q 弹挤压（squash & stretch）：点击回应 / 抛掷落地时角色垂直压扁再回弹 ----
/** 下压幅度：高度压到 55% */
export const SQ_SQUASH = 0.55;
/** 挤压时长（ms） */
export const SQ_DURATION_MS = 220;
/** 落地冲击速度基准：低于此 = 轻落 */
export const SQ_SOFT_SPEED = 300;
/** 落地冲击速度上限：达到/超过此 = 重砸 */
export const SQ_HARD_SPEED = 1500;
/** 落地最大下压幅度 */
export const SQ_MAX_SQUASH = 0.55;

/**
 * 落地冲击速度 → 下压幅度 scaleY 值（速度越大压得越狠）。
 */
export const landingSquash = (impactSpeed: number): number => {
  const t = Math.min(Math.max((Math.abs(impactSpeed) - SQ_SOFT_SPEED) / (SQ_HARD_SPEED - SQ_SOFT_SPEED), 0), 1);
  return Math.min(0.8, 1 - t * (1 - SQ_MAX_SQUASH));
};

/**
 * Q 弹挤压曲线：u∈[0,1] 进度 → scaleY 值。
 * 下压段（0~0.45）ease-in 压缩；回弹段（0.45~1）easeOutBack 带回弹过冲（~4%）。
 */
export const squashScale = (u: number, squash: number = SQ_SQUASH): number => {
  if (u < 0.45) {
    const p = u / 0.45;
    return 1 - (1 - squash) * p * p;
  }
  const p = (u - 0.45) / 0.55;
  const c1 = 1.70158;
  const c3 = c1 + 1;
  const f = 1 + c3 * Math.pow(p - 1, 3) + c1 * Math.pow(p - 1, 2);
  return Math.min(1.12, squash + (1 - squash) * Math.max(f, 0));
};

/** 一次轨迹采样（t = performance.now() 时间戳 ms；x/y = 指针绝对坐标 px） */
export interface DragSample {
  t: number;
  x: number;
  y: number;
}

/** 抛掷边界：包围盒左上角的允许活动范围。 */
export interface ThrowBounds {
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
}

/** 抛体当前状态（包围盒左上角 px + 速度 px/s） */
export interface ThrowState {
  x: number;
  y: number;
  vx: number;
  vy: number;
}

/** 由 W/H/size 计算抛掷碰撞边界：身体（盒内缩 sideAllow）贴屏幕边缘才反弹 */
export const throwBounds = (o: { W: number; H: number; size: number; sideAllow: number }): ThrowBounds => {
  const h = (o.size * 9) / 16;
  return { minX: -o.sideAllow, minY: 0, maxX: o.W - o.size + o.sideAllow, maxY: o.H - h };
};

/** 同 throwBounds，但基于任意一块工作区矩形（原点不必是 0）。 */
export const throwBoundsIn = (area: Rect, size: number, sideAllow: number): ThrowBounds => {
  const h = (size * 9) / 16;
  return {
    minX: area.x - sideAllow,
    minY: area.y,
    maxX: rectRight(area) - size + sideAllow,
    maxY: rectBottom(area) - h,
  };
};

/**
 * 抛掷空间：**每块屏一套 AABB**，而不是整个桌面一个大 AABB。
 * 不规则多屏布局下外接矩形含空洞，用它当边界会让宠物飞进不可见区域。
 */
export interface ThrowSpace {
  /** 逐屏的包围盒左上角允许范围（与 areas 同序） */
  bounds: ThrowBounds[];
  /** 逐屏工作区 */
  areas: Rect[];
  /** 逐屏完整面板（含任务栏区，与 areas 同序） */
  panels: Rect[];
  /** 宠物包围盒宽 */
  size: number;
  /** 身体相对包围盒左右各内缩的量 */
  sideAllow: number;
}

/** 由工作区列表构造抛掷空间（单块屏时等价于 throwBounds） */
export const throwSpace = (o: { areas: Rect[]; panels?: Rect[]; size: number; sideAllow: number }): ThrowSpace => ({
  bounds: o.areas.map((a) => throwBoundsIn(a, o.size, o.sideAllow)),
  areas: o.areas,
  panels: o.panels && o.panels.length === o.areas.length ? o.panels : o.areas,
  size: o.size,
  sideAllow: o.sideAllow,
});

/** 宠物当前该归属哪块屏：身体中心所在屏，落在空洞里时取最近的一块 */
export const screenOfBox = (space: ThrowSpace, x: number, y: number): number => {
  const cx = x + space.size / 2;
  const cy = y + (space.size * 9) / 16 / 2;
  const hit = indexAtPoint(space.areas, cx, cy);
  return hit >= 0 ? hit : nearestIndex(space.areas, cx, cy);
};

/** 剔除超过保留窗口的旧采样（顺带排序去重） */
export const trimTrail = (trail: DragSample[], now: number): DragSample[] => {
  const cutoff = now - TRAIL_KEEP_MS;
  let i = 0;
  while (i < trail.length && trail[i].t < cutoff) i++;
  return i === 0 ? trail : trail.slice(i);
};

/** 过阻尼弹簧单轴速度步进：调用方随后 x += v*dt。 */
export const springStep = (
  v: number,
  x: number,
  target: number,
  dt: number,
  power: number = DEFAULT_THROW_POWER,
): number => {
  const k = SPRING_K * power;
  const c = SPRING_C * power;
  const a = -k * (x - target) - c * v;
  return v + a * dt;
};

/** 速度软上限：任意输入都单调映射到 [0, cap)，渐近不超过 cap。 */
export const softClampSpeed = (speed: number): number => {
  const cap = MAX_THROW_SPEED;
  return cap * (1 - Math.exp(-Math.abs(speed) / cap)) * Math.sign(speed);
};

/** 抛掷初速锚点：用于测试与手感回归。 */
export const THROW_SPEED_ANCHOR = 1200;

/**
 * 弹弓换算：拉开的距离 → 初速。
 * 参考锚点：拉开 size*0.6（SLINGSHOT_REF_RATIO）时初速 = THROW_SPEED_ANCHOR。
 */
export const SLINGSHOT_REF_RATIO = 0.6;
export const slingshotRefDist = (size: number): number => (size > 0 ? size * SLINGSHOT_REF_RATIO : 0);

/** 弹弓力度（0~1 归一化后乘 throwPower）。 */
export const slingshotPower = (dist: number, size: number): number => {
  const ref = slingshotRefDist(size);
  if (ref <= 0) return 0;
  return Math.min(1, Math.max(0, dist / ref));
};

/** 拉拽方向 → 角度（度）。 */
export const pullAngle = (pullX: number, pullY: number): number => (Math.atan2(pullY, -pullX) * 180) / Math.PI;

/** 弹弓方向 + 力度 → 初速向量。 */
export const slingshotVelocity = (
  pullX: number,
  pullY: number,
  size: number,
  power: number = DEFAULT_THROW_POWER,
): { vx: number; vy: number } => {
  const dist = Math.hypot(pullX, pullY);
  const speed = slingshotPower(dist, size) * THROW_SPEED_ANCHOR * power;
  const angle = pullAngle(pullX, pullY);
  const rad = (angle * Math.PI) / 180;
  return { vx: Math.cos(rad) * speed, vy: Math.sin(rad) * speed };
};

/**
 * 估算松手时的初速。
 *
 * 取最后 RELEASE_WINDOW_MS 内的轨迹样本：端点均值与窗口峰值按 PEAK_WEIGHT 混合。
 * 若松手前停顿超过 RELEASE_STALE_MS（"温柔放下"），返回零速度。
 */
export const estimateReleaseVelocity = (
  trail: DragSample[],
  now: number,
  opts?: { releaseStaleMs?: number; minSpanMs?: number },
): { vx: number; vy: number } => {
  const staleMs = opts?.releaseStaleMs ?? RELEASE_STALE_MS;
  const minSpan = opts?.minSpanMs ?? MIN_SPAN_MS;
  if (trail.length < 2) return { vx: 0, vy: 0 };

  const last = trail[trail.length - 1];
  // 松手前停顿：最后一段样本距离 now 太久 = 手已经稳住了 = 原地放下
  if (now - last.t > staleMs) return { vx: 0, vy: 0 };

  const cutoff = now - RELEASE_WINDOW_MS;
  const win = trail.filter((s) => s.t >= cutoff);
  if (win.length < 2) return { vx: 0, vy: 0 };

  const span = win[win.length - 1].t - win[0].t;
  if (span < minSpan) return { vx: 0, vy: 0 };

  // 逐段速度（分段求均值再平均，避免单个抖动的 dt 极小时把速度放大到天上）
  let sumVx = 0;
  let sumVy = 0;
  let peakV = 0;
  let peakVx = 0;
  let peakVy = 0;
  let segs = 0;

  for (let i = 1; i < win.length; i++) {
    const dt = win[i].t - win[i - 1].t;
    if (dt < SEG_MIN_DT_MS) continue;
    const vx = ((win[i].x - win[i - 1].x) / dt) * 1000;
    const vy = ((win[i].y - win[i - 1].y) / dt) * 1000;
    sumVx += vx;
    sumVy += vy;
    segs++;
    const mag = Math.hypot(vx, vy);
    if (mag > peakV) {
      peakV = mag;
      peakVx = vx;
      peakVy = vy;
    }
  }

  if (segs === 0) return { vx: 0, vy: 0 };

  const meanVx = sumVx / segs;
  const meanVy = sumVy / segs;
  let vx = meanVx * (1 - PEAK_WEIGHT) + peakVx * PEAK_WEIGHT;
  let vy = meanVy * (1 - PEAK_WEIGHT) + peakVy * PEAK_WEIGHT;

  // 仍在加速的甩动：按参考加速度给一点额外增益（最多 60%）
  const lastSeg = win[win.length - 1];
  const prevSeg = win[win.length - 2];
  const dtSeg = lastSeg.t - prevSeg.t;
  if (dtSeg >= SEG_MIN_DT_MS) {
    const ax = ((lastSeg.x - prevSeg.x) / dtSeg) * 1000;
    const ay = ((lastSeg.y - prevSeg.y) / dtSeg) * 1000;
    const accel = Math.hypot(ax, ay);
    const gain = 1 + Math.min(accel / ACCEL_REF, 1) * ACCEL_GAIN_MAX;
    vx *= gain;
    vy *= gain;
  }

  const mag = Math.hypot(vx, vy);
  if (mag < DEAD_ZONE_SPEED) return { vx: 0, vy: 0 };

  // 软上限
  const clamped = softClampSpeed(mag);
  const ratio = clamped / mag;
  return { vx: vx * ratio, vy: vy * ratio };
};

/**
 * 抛掷步进：重力 + 地面摩擦 + 边界反弹。
 * 返回新状态；落地（|vy| 小于 REST_VY）时 vy 归零并施加地面摩擦。
 */
export const throwStep = (
  state: ThrowState,
  dt: number,
  bounds: ThrowBounds,
  params: PhysicsParams = DEFAULT_PHYSICS,
): ThrowState => {
  const step = Math.min(dt, MAX_STEP_DT);
  let { x, y, vx, vy } = state;

  vy += params.gravity * step;
  x += vx * step;
  y += vy * step;

  // 地面
  if (y >= bounds.maxY) {
    y = bounds.maxY;
    if (Math.abs(vy) < REST_VY) {
      vy = 0;
    } else {
      vy = -vy * params.restitution;
    }
    vx *= Math.max(0, 1 - params.groundFriction * step);
    if (Math.abs(vx) < REST_VX) vx = 0;
  }

  // 天花板
  if (params.ceilingBounce && y <= bounds.minY) {
    y = bounds.minY;
    if (vy < 0) vy = -vy * params.restitution;
  }

  // 左右
  if (x <= bounds.minX) {
    x = bounds.minX;
    if (vx < 0) vx = -vx * params.restitution;
  } else if (x >= bounds.maxX) {
    x = bounds.maxX;
    if (vx > 0) vx = -vx * params.restitution;
  }

  return { x, y, vx, vy };
};

/**
 * 逐屏版抛掷步进：宠物在"当前所在屏"内弹，越界时探测邻屏。
 * 找不到邻屏则当墙反弹。
 */
export const throwStepRegion = (
  state: ThrowState,
  dt: number,
  space: ThrowSpace,
  params: PhysicsParams = DEFAULT_PHYSICS,
): ThrowState => {
  const idx = screenOfBox(space, state.x, state.y);
  const bounds = space.bounds[idx] ?? space.bounds[0];
  if (!bounds) return state;
  const next = throwStep(state, dt, bounds, params);

  // 身体中心跑出当前屏 → 探测邻屏（用完整面板并集，任务栏挖掉的条带不当墙）
  const cx = next.x + space.size / 2;
  const cy = next.x + space.size / 2 + (space.size * 9) / 16 / 2;
  const hit = indexAtPoint(space.panels, cx, cy);
  if (hit >= 0 && hit !== idx) {
    const nb = space.bounds[hit];
    if (nb) {
      // 落到邻屏：把坐标平移过去，再在邻屏的边界内收敛
      const clamped = throwStep({ x: next.x, y: next.y, vx: next.vx, vy: next.vy }, 0, nb, params);
      return { ...clamped, x: Math.min(Math.max(clamped.x, nb.minX), nb.maxX) };
    }
  }
  return next;
};

/** 子步长（px）：高速抛掷时按位移分步，避免穿墙。 */
export const SUBSTEP_PX = 8;
/** 单帧最大子步数 */
export const SUBSTEP_MAX = 64;

/** 按位移计算需要的子步数。 */
export const throwSubsteps = (vx: number, vy: number, dt: number): number => {
  const dist = Math.hypot(vx * dt, vy * dt);
  return Math.min(SUBSTEP_MAX, Math.max(1, Math.ceil(dist / SUBSTEP_PX)));
};

/** 命中区（HIT_BOX）按宠物尺寸换算成窗口坐标。 */
export const hitBoxIn = (size: number, bottomPad: number): { x: number; y: number; w: number; h: number } => {
  const height = (size * 9) / 16;
  return {
    x: (HIT_BOX.x0 / 640) * size,
    y: bottomPad + (HIT_BOX.y0 / 360) * height,
    w: ((HIT_BOX.x1 - HIT_BOX.x0) / 640) * size,
    h: ((HIT_BOX.y1 - HIT_BOX.y0) / 360) * height,
  };
};
