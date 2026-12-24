//! 拖拽抛掷物理（弹簧跟手 + 甩抛 + 重力反弹）——纯计算，无窗口/渲染依赖。
//!
//! 本文件移植自 dsh-pet 的 src/shared/physics.ts，手感参数与公式逐条保持一致：
//! 那套参数在 dsh-pet 里被单元测试"钉死"（抛掷初速锚点等），改公式必须同步改测试。
//! 之所以整体搬过来而不是重写：桌宠的抛掷手感是产品的一部分，
//! 两个项目对同一段物理给出不同的数字会让用户觉得"换了只宠物手就变了"。
//!
//! 坐标语义：全部为"宠物包围盒左上角"的像素坐标（工作区 DIP）。
//! 初速估算的轨迹样本用**指针**绝对坐标——去掉两端的常数偏移后速度一致。

use crate::displays::{index_at_point, nearest_index, rect_bottom, rect_right};
use crate::constants::HIT_BOX;
use crate::types::Rect;

/// 拖拽弹簧刚度：越大跟手越紧
pub const SPRING_K: f64 = 200.0;
/// 拖拽弹簧阻尼：ζ = c/(2√k) ≈ 1.06，过阻尼，不 overshoot
pub const SPRING_C: f64 = 30.0;

/// 拖拽轨迹保留窗口（ms）：只留最近这一段做初速估算
pub const TRAIL_KEEP_MS: f64 = 200.0;
/// 初速估算窗口（ms）
pub const RELEASE_WINDOW_MS: f64 = 150.0;
/// 松手前停顿超过它 = 温柔放下（不带残余速度），即使之前甩过
pub const RELEASE_STALE_MS: f64 = 150.0;
/// 窗口太短视为不可估算（ms）
pub const MIN_SPAN_MS: f64 = 20.0;
/// 分段速度的最小 dt（ms）：过小 dt 会把抖动放大成虚假峰值，短段向前合并
pub const SEG_MIN_DT_MS: f64 = 8.0;
/// 低于此速度 = 不抛（原地放下），px/s
pub const DEAD_ZONE_SPEED: f64 = 500.0;
/// 甩出速度软上限（px/s）：cap*(1-e^(-s/cap))，任意力度下仍单调可区分，渐近不超过 cap
pub const MAX_THROW_SPEED: f64 = 3600.0;
/// 初速大小 = 端点均值*(1-w) + 窗口峰值*w（弥补快甩时位移集中在窗口内一小段的低估）
pub const PEAK_WEIGHT: f64 = 0.5;
/// 参考加速度（px/s²）：末段加速达到它即吃满增益
pub const ACCEL_REF: f64 = 8000.0;
/// 加速度增益上限：仍在加速的甩动最多放大 60%
pub const ACCEL_GAIN_MAX: f64 = 0.6;

/// 抛掷重力（px/s²）
pub const GRAVITY: f64 = 1400.0;
/// 碰边恢复系数：每次反弹保留约 78% 速度
pub const RESTITUTION: f64 = 0.78;
/// 地面水平摩擦（/s）
pub const GROUND_FRICTION: f64 = 2.5;

/// 抛掷物理参数。
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhysicsParams {
    pub gravity: f64,
    pub restitution: f64,
    pub ground_friction: f64,
    pub ceiling_bounce: bool,
    pub throw_power: f64,
}

/// 默认物理参数（与内置配置一致）。
pub const DEFAULT_PHYSICS: PhysicsParams = PhysicsParams {
    gravity: GRAVITY,
    restitution: RESTITUTION,
    ground_friction: GROUND_FRICTION,
    ceiling_bounce: true,
    throw_power: 1.0,
};

/// 总力度默认量（throw_power=1 即现状）
pub const DEFAULT_THROW_POWER: f64 = 1.0;
/// 落地时 |vy| 小于它直接停竖直
pub const REST_VY: f64 = 40.0;
/// 地面上 |vx| 小于它认为已静止
pub const REST_VX: f64 = 15.0;
/// 单步最大 dt（s）：防后台标签页/卡顿后恢复的巨帧跳变
pub const MAX_STEP_DT: f64 = 0.05;

// ---- Q 弹挤压（squash & stretch）：点击回应 / 抛掷落地时角色垂直压扁再回弹 ----
/// 下压幅度：高度压到 55%
pub const SQ_SQUASH: f64 = 0.55;
/// 挤压时长（ms）
pub const SQ_DURATION_MS: f64 = 220.0;
/// 落地冲击速度基准：低于此 = 轻落
pub const SQ_SOFT_SPEED: f64 = 300.0;
/// 落地冲击速度上限：达到/超过此 = 重砸
pub const SQ_HARD_SPEED: f64 = 1500.0;
/// 落地最大下压幅度
pub const SQ_MAX_SQUASH: f64 = 0.55;

/// 落地冲击速度 → 下压幅度 scaleY 值（速度越大压得越狠）。
pub fn landing_squash(impact_speed: f64) -> f64 {
    let t = ((impact_speed.abs() - SQ_SOFT_SPEED) / (SQ_HARD_SPEED - SQ_SOFT_SPEED)).clamp(0.0, 1.0);
    (0.8f64).min(1.0 - t * (1.0 - SQ_MAX_SQUASH))
}

/// Q 弹挤压曲线：u∈[0,1] 进度 → scaleY 值。
/// 下压段（0~0.45）ease-in 压缩；回弹段（0.45~1）easeOutBack 带回弹过冲（~4%）。
pub fn squash_scale(u: f64, squash: f64) -> f64 {
    if u < 0.45 {
        let p = u / 0.45;
        return 1.0 - (1.0 - squash) * p * p;
    }
    let p = (u - 0.45) / 0.55;
    let c1 = 1.70158;
    let c3 = c1 + 1.0;
    let f = 1.0 + c3 * (p - 1.0).powi(3) + c1 * (p - 1.0).powi(2);
    (1.12f64).min(squash + (1.0 - squash) * f.max(0.0))
}

/// 一次轨迹采样（t = 时间戳 ms；x/y = 指针绝对坐标 px）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragSample {
    pub t: f64,
    pub x: f64,
    pub y: f64,
}

/// 抛掷边界：包围盒左上角的允许活动范围。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThrowBounds {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

/// 抛体当前状态（包围盒左上角 px + 速度 px/s）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThrowState {
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
}

/// 由 W/H/size 计算抛掷碰撞边界：身体（盒内缩 side_allow）贴屏幕边缘才反弹
pub fn throw_bounds(w: f64, h: f64, size: f64, side_allow: f64) -> ThrowBounds {
    let bh = size * 9.0 / 16.0;
    ThrowBounds {
        min_x: -side_allow,
        min_y: 0.0,
        max_x: w - size + side_allow,
        max_y: h - bh,
    }
}

/// 同 throw_bounds，但基于任意一块工作区矩形（原点不必是 0）。
pub fn throw_bounds_in(area: &Rect, size: f64, side_allow: f64) -> ThrowBounds {
    let bh = size * 9.0 / 16.0;
    ThrowBounds {
        min_x: area.x - side_allow,
        min_y: area.y,
        max_x: rect_right(area) - size + side_allow,
        max_y: rect_bottom(area) - bh,
    }
}

/// 抛掷空间：**每块屏一套 AABB**，而不是整个桌面一个大 AABB。
/// 不规则多屏布局下外接矩形含空洞，用它当边界会让宠物飞进不可见区域。
pub struct ThrowSpace {
    /// 逐屏的包围盒左上角允许范围（与 areas 同序）
    pub bounds: Vec<ThrowBounds>,
    /// 逐屏工作区
    pub areas: Vec<Rect>,
    /// 逐屏完整面板（含任务栏区，与 areas 同序）
    pub panels: Vec<Rect>,
    /// 宠物包围盒宽
    pub size: f64,
    /// 身体相对包围盒左右各内缩的量
    pub side_allow: f64,
}

/// 由工作区列表构造抛掷空间（单块屏时等价于 throw_bounds）
pub fn throw_space(areas: &[Rect], panels: Option<&[Rect]>, size: f64, side_allow: f64) -> ThrowSpace {
    let bounds = areas.iter().map(|a| throw_bounds_in(a, size, side_allow)).collect();
    let panels = match panels {
        Some(p) if p.len() == areas.len() => p.to_vec(),
        _ => areas.to_vec(),
    };
    ThrowSpace {
        bounds,
        areas: areas.to_vec(),
        panels,
        size,
        side_allow,
    }
}

/// 宠物当前该归属哪块屏：身体中心所在屏，落在空洞里时取最近的一块
pub fn screen_of_box(space: &ThrowSpace, x: f64, y: f64) -> usize {
    let cx = x + space.size / 2.0;
    let cy = y + space.size * 9.0 / 16.0 / 2.0;
    match index_at_point(&space.areas, cx, cy) {
        Some(i) => i,
        None => nearest_index(&space.areas, cx, cy).unwrap_or(0),
    }
}

/// 剔除超过保留窗口的旧采样
pub fn trim_trail(trail: &[DragSample], now: f64) -> &[DragSample] {
    let cutoff = now - TRAIL_KEEP_MS;
    let mut i = 0;
    while i < trail.len() && trail[i].t < cutoff {
        i += 1;
    }
    &trail[i..]
}

/// 过阻尼弹簧单轴速度步进：调用方随后 x += v*dt。
pub fn spring_step(v: f64, x: f64, target: f64, dt: f64, power: f64) -> f64 {
    let k = SPRING_K * power;
    let c = SPRING_C * power;
    let a = -k * (x - target) - c * v;
    v + a * dt
}

/// 速度软上限：任意输入都单调映射到 [0, cap)，渐近不超过 cap。
pub fn soft_clamp_speed(speed: f64) -> f64 {
    let cap = MAX_THROW_SPEED;
    cap * (1.0 - (-speed.abs() / cap).exp()) * speed.signum()
}

/// 抛掷初速锚点：用于测试与手感回归。
pub const THROW_SPEED_ANCHOR: f64 = 1200.0;

/// 弹弓换算：拉开的距离 → 初速。
/// 参考锚点：拉开 size*0.6（SLINGSHOT_REF_RATIO）时初速 = THROW_SPEED_ANCHOR。
pub const SLINGSHOT_REF_RATIO: f64 = 0.6;
pub fn slingshot_ref_dist(size: f64) -> f64 {
    if size > 0.0 {
        size * SLINGSHOT_REF_RATIO
    } else {
        0.0
    }
}

/// 弹弓力度（0~1 归一化后乘 throw_power）。
pub fn slingshot_power(dist: f64, size: f64) -> f64 {
    let rf = slingshot_ref_dist(size);
    if rf <= 0.0 {
        return 0.0;
    }
    (dist / rf).clamp(0.0, 1.0)
}

/// 拉拽方向 → 角度（度）。
pub fn pull_angle(pull_x: f64, pull_y: f64) -> f64 {
    pull_y.atan2(-pull_x) * 180.0 / std::f64::consts::PI
}

/// 弹弓方向 + 力度 → 初速向量。
pub fn slingshot_velocity(pull_x: f64, pull_y: f64, size: f64, power: f64) -> (f64, f64) {
    let dist = pull_x.hypot(pull_y);
    let speed = slingshot_power(dist, size) * THROW_SPEED_ANCHOR * power;
    let rad = pull_angle(pull_x, pull_y) * std::f64::consts::PI / 180.0;
    (rad.cos() * speed, rad.sin() * speed)
}

/// 估算松手时的初速。
///
/// 取最后 RELEASE_WINDOW_MS 内的轨迹样本：端点均值与窗口峰值按 PEAK_WEIGHT 混合。
/// 若松手前停顿超过 RELEASE_STALE_MS（"温柔放下"），返回零速度。
pub fn estimate_release_velocity(
    trail: &[DragSample],
    now: f64,
    release_stale_ms: Option<f64>,
    min_span_ms: Option<f64>,
) -> (f64, f64) {
    let stale = release_stale_ms.unwrap_or(RELEASE_STALE_MS);
    let min_span = min_span_ms.unwrap_or(MIN_SPAN_MS);
    if trail.len() < 2 {
        return (0.0, 0.0);
    }

    let last = &trail[trail.len() - 1];
    // 松手前停顿：最后一段样本距离 now 太久 = 手已经稳住了 = 原地放下
    if now - last.t > stale {
        return (0.0, 0.0);
    }

    let cutoff = now - RELEASE_WINDOW_MS;
    let win: Vec<&DragSample> = trail.iter().filter(|s| s.t >= cutoff).collect();
    if win.len() < 2 {
        return (0.0, 0.0);
    }

    let span = win[win.len() - 1].t - win[0].t;
    if span < min_span {
        return (0.0, 0.0);
    }

    // 逐段速度（分段求均值再平均，避免单个抖动的 dt 极小时把速度放大到天上）
    let (mut sum_vx, mut sum_vy) = (0.0, 0.0);
    let (mut peak_v, mut peak_vx, mut peak_vy) = (0.0, 0.0, 0.0);
    let mut segs = 0usize;

    for i in 1..win.len() {
        let dt = win[i].t - win[i - 1].t;
        if dt < SEG_MIN_DT_MS {
            continue;
        }
        let vx = (win[i].x - win[i - 1].x) / dt * 1000.0;
        let vy = (win[i].y - win[i - 1].y) / dt * 1000.0;
        sum_vx += vx;
        sum_vy += vy;
        segs += 1;
        let mag = vx.hypot(vy);
        if mag > peak_v {
            peak_v = mag;
            peak_vx = vx;
            peak_vy = vy;
        }
    }

    if segs == 0 {
        return (0.0, 0.0);
    }

    let (mean_vx, mean_vy) = (sum_vx / segs as f64, sum_vy / segs as f64);
    let mut vx = mean_vx * (1.0 - PEAK_WEIGHT) + peak_vx * PEAK_WEIGHT;
    let mut vy = mean_vy * (1.0 - PEAK_WEIGHT) + peak_vy * PEAK_WEIGHT;

    // 仍在加速的甩动：按参考加速度给一点额外增益（最多 60%）
    let last_seg = win[win.len() - 1];
    let prev_seg = win[win.len() - 2];
    let dt_seg = last_seg.t - prev_seg.t;
    if dt_seg >= SEG_MIN_DT_MS {
        let ax = (last_seg.x - prev_seg.x) / dt_seg * 1000.0;
        let ay = (last_seg.y - prev_seg.y) / dt_seg * 1000.0;
        let accel = ax.hypot(ay);
        let gain = 1.0 + (accel / ACCEL_REF).min(1.0) * ACCEL_GAIN_MAX;
        vx *= gain;
        vy *= gain;
    }

    let mag = vx.hypot(vy);
    if mag < DEAD_ZONE_SPEED {
        return (0.0, 0.0);
    }

    // 软上限
    let clamped = soft_clamp_speed(mag);
    let ratio = clamped / mag;
    (vx * ratio, vy * ratio)
}

/// 抛掷步进：重力 + 地面摩擦 + 边界反弹。
/// 落地（|vy| 小于 REST_VY）时 vy 归零并施加地面摩擦。
pub fn throw_step(state: &ThrowState, dt: f64, bounds: &ThrowBounds, params: &PhysicsParams) -> ThrowState {
    let step = dt.min(MAX_STEP_DT);
    let mut s = *state;

    s.vy += params.gravity * step;
    s.x += s.vx * step;
    s.y += s.vy * step;

    // 地面
    if s.y >= bounds.max_y {
        s.y = bounds.max_y;
        if s.vy.abs() < REST_VY {
            s.vy = 0.0;
        } else {
            s.vy = -s.vy * params.restitution;
        }
        s.vx *= (1.0 - params.ground_friction * step).max(0.0);
        if s.vx.abs() < REST_VX {
            s.vx = 0.0;
        }
    }

    // 天花板
    if params.ceiling_bounce && s.y <= bounds.min_y {
        s.y = bounds.min_y;
        if s.vy < 0.0 {
            s.vy = -s.vy * params.restitution;
        }
    }

    // 左右
    if s.x <= bounds.min_x {
        s.x = bounds.min_x;
        if s.vx < 0.0 {
            s.vx = -s.vx * params.restitution;
        }
    } else if s.x >= bounds.max_x {
        s.x = bounds.max_x;
        if s.vx > 0.0 {
            s.vx = -s.vx * params.restitution;
        }
    }

    s
}

/// 逐屏版抛掷步进：宠物在"当前所在屏"内弹，越界时探测邻屏。
/// 找不到邻屏则当墙反弹。
///
/// **已知瑕疵（原样移植，测试钉住）**：`cy` 误用 `next.x`（应为 `next.y`）——
/// dsh-pet 原实现 `src/shared/physics.ts:392` 就是这样，邻屏探测的高度分量
/// 带上了 x 的值。修手感是另开改动，移植阶段保持等价并用
/// [`throw_step_region_cy_bug`] 测试钉住。
pub fn throw_step_region(state: &ThrowState, dt: f64, space: &ThrowSpace, params: &PhysicsParams) -> ThrowState {
    let idx = screen_of_box(space, state.x, state.y);
    let bounds = match space.bounds.get(idx) {
        Some(b) => b,
        None => match space.bounds.first() {
            Some(b) => b,
            None => return *state,
        },
    };
    let next = throw_step(state, dt, bounds, params);

    // 身体中心跑出当前屏 → 探测邻屏（用完整面板并集，任务栏挖掉的条带不当墙）
    let cx = next.x + space.size / 2.0;
    // ⚠ 已知瑕疵：这里原实现用 next.x（应为 next.y），见函数头注释
    let cy = next.x + space.size / 2.0 + space.size * 9.0 / 16.0 / 2.0;
    if let Some(hit) = index_at_point(&space.panels, cx, cy)
        && hit != idx
            && let Some(nb) = space.bounds.get(hit) {
                // 落到邻屏：把坐标平移过去，再在邻屏的边界内收敛
                let clamped = throw_step(&next, 0.0, nb, params);
                return ThrowState {
                    x: clamped.x.clamp(nb.min_x, nb.max_x),
                    ..clamped
                };
            }
    next
}

/// 子步长（px）：高速抛掷时按位移分步，避免穿墙。
pub const SUBSTEP_PX: f64 = 8.0;
/// 单帧最大子步数
pub const SUBSTEP_MAX: usize = 64;

/// 按位移计算需要的子步数。
pub fn throw_substeps(vx: f64, vy: f64, dt: f64) -> usize {
    let dist = (vx * dt).hypot(vy * dt);
    (SUBSTEP_MAX as f64).min((dist / SUBSTEP_PX).ceil().max(1.0)) as usize
}

/// 命中区（HIT_BOX）按宠物尺寸换算成窗口坐标。
pub fn hit_box_in(size: f64, bottom_pad: f64) -> (f64, f64, f64, f64) {
    let height = size * 9.0 / 16.0;
    (
        HIT_BOX.x0 / 640.0 * size,
        bottom_pad + HIT_BOX.y0 / 360.0 * height,
        (HIT_BOX.x1 - HIT_BOX.x0) / 640.0 * size,
        (HIT_BOX.y1 - HIT_BOX.y0) / 360.0 * height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds() -> ThrowBounds {
        throw_bounds(1920.0, 1080.0, 462.0, 0.0)
    }

    #[test]
    fn soft_clamp_speed_单调且不超过上限() {
        assert!(soft_clamp_speed(1000.0).abs() < 1000.0);
        assert!(soft_clamp_speed(1e9).abs() <= MAX_THROW_SPEED);
        assert!(soft_clamp_speed(500.0).abs() < soft_clamp_speed(1500.0).abs());
        assert_eq!(soft_clamp_speed(0.0), 0.0);
    }

    #[test]
    fn soft_clamp_speed_保持符号() {
        assert!(soft_clamp_speed(-1000.0) < 0.0);
    }

    #[test]
    fn slingshot_power_参考距离处为_1_超出被夹住() {
        let size = 462.0;
        let rf = size * SLINGSHOT_REF_RATIO;
        assert_eq!(slingshot_power(rf, size), 1.0);
        assert_eq!(slingshot_power(rf * 2.0, size), 1.0);
        assert_eq!(slingshot_power(0.0, size), 0.0);
    }

    #[test]
    fn slingshot_velocity_参考距离处初速等于锚点() {
        let size = 462.0;
        let rf = size * SLINGSHOT_REF_RATIO;
        let (vx, vy) = slingshot_velocity(rf, 0.0, size, DEFAULT_THROW_POWER);
        assert!((vx.abs() - THROW_SPEED_ANCHOR).abs() < 1.0, "实际 {vx}");
        assert!(vy.abs() < 1e-6);
    }

    #[test]
    fn estimate_匀速右甩得到正_vx() {
        let now = 10_000.0;
        let trail = [
            DragSample { t: now - 100.0, x: 0.0, y: 0.0 },
            DragSample { t: now - 60.0, x: 100.0, y: 0.0 },
            DragSample { t: now - 20.0, x: 200.0, y: 0.0 },
        ];
        let (vx, vy) = estimate_release_velocity(&trail, now, None, None);
        assert!(vx > 0.0, "期望 vx>0，实际 {vx}");
        assert!(vy.abs() < 1.0, "期望 vy≈0，实际 {vy}");
    }

    #[test]
    fn estimate_松手前停顿_温柔放下() {
        let now = 10_000.0;
        let trail = [
            DragSample { t: now - 500.0, x: 0.0, y: 0.0 },
            DragSample { t: now - 400.0, x: 200.0, y: 0.0 },
        ];
        let (vx, vy) = estimate_release_velocity(&trail, now, None, None);
        assert_eq!(vx, 0.0);
        assert_eq!(vy, 0.0);
    }

    #[test]
    fn estimate_慢速拖拽落在死区内_不抛() {
        let now = 10_000.0;
        // 100ms 走 20px = 200px/s < DEAD_ZONE_SPEED(500)
        let trail = [
            DragSample { t: now - 100.0, x: 0.0, y: 0.0 },
            DragSample { t: now - 50.0, x: 10.0, y: 0.0 },
            DragSample { t: now - 10.0, x: 20.0, y: 0.0 },
        ];
        let (vx, _) = estimate_release_velocity(&trail, now, None, None);
        assert_eq!(vx, 0.0);
    }

    #[test]
    fn estimate_样本不足返回_0() {
        assert_eq!(estimate_release_velocity(&[], 1000.0, None, None), (0.0, 0.0));
        assert_eq!(
            estimate_release_velocity(&[DragSample { t: 900.0, x: 0.0, y: 0.0 }], 1000.0, None, None),
            (0.0, 0.0)
        );
    }

    #[test]
    fn throw_step_重力把物体往下拉() {
        let s = throw_step(
            &ThrowState { x: 100.0, y: 100.0, vx: 0.0, vy: 0.0 },
            0.016,
            &bounds(),
            &DEFAULT_PHYSICS,
        );
        assert!(s.y > 100.0, "应当下落");
        assert!(s.vy > 0.0, "速度应当朝下");
    }

    #[test]
    fn throw_step_落地反弹后_vy_反号且不穿出下边界() {
        let mut s = ThrowState { x: 100.0, y: bounds().max_y - 1.0, vx: 0.0, vy: 900.0 };
        s = throw_step(&s, 0.016, &bounds(), &DEFAULT_PHYSICS);
        assert!(s.y <= bounds().max_y + 1e-6, "不该穿出下边界，实际 {}", s.y);
        assert!(s.vy < 0.0, "落地后应当反弹向上");
    }

    #[test]
    fn throw_step_低速落地直接停住() {
        let s = throw_step(
            &ThrowState { x: 100.0, y: bounds().max_y, vx: 0.0, vy: 10.0 },
            0.016,
            &bounds(),
            &DEFAULT_PHYSICS,
        );
        assert_eq!(s.vy, 0.0);
    }

    #[test]
    fn throw_step_地面摩擦让_vx_衰减() {
        let s = throw_step(
            &ThrowState { x: 100.0, y: bounds().max_y, vx: 1000.0, vy: 0.0 },
            0.1,
            &bounds(),
            &DEFAULT_PHYSICS,
        );
        assert!(s.vx.abs() < 1000.0, "地面摩擦应当衰减水平速度");
    }

    #[test]
    fn throw_step_撞左墙反弹() {
        let s = throw_step(
            &ThrowState { x: bounds().min_x, y: 100.0, vx: -500.0, vy: 0.0 },
            0.016,
            &bounds(),
            &DEFAULT_PHYSICS,
        );
        assert!(s.vx > 0.0, "撞墙后水平速度应当反号");
    }

    #[test]
    fn throw_step_重力数值锚点() {
        let s = throw_step(
            &ThrowState { x: 100.0, y: 0.0, vx: 0.0, vy: 0.0 },
            1.0,
            &bounds(),
            &DEFAULT_PHYSICS,
        );
        // dt 被 MAX_STEP_DT 截到 0.05s，所以 vy = 1400 * 0.05 = 70
        assert!((s.vy - GRAVITY * 0.05).abs() < 1e-6, "实际 {}", s.vy);
    }

    #[test]
    fn 落地挤压_速度越大压得越狠但有下限() {
        let soft = landing_squash(100.0);
        let hard = landing_squash(2000.0);
        assert!(hard < soft, "重落地应当压得更扁（scaleY 更小）");
        assert!((soft - 0.8).abs() < 1e-9, "轻落地应为 0.8，实际 {soft}");
        assert!((hard - 0.55).abs() < 1e-9, "重落地应为 0.55，实际 {hard}");
    }

    #[test]
    fn squash_scale_起点为_1_凹点压到_squash_中段回弹过冲() {
        assert!((squash_scale(0.0, SQ_SQUASH) - 1.0).abs() < 1e-9);
        let mid = squash_scale(0.45, SQ_SQUASH);
        assert!((mid - 0.55).abs() < 1e-9, "凹点应为 0.55，实际 {mid}");
        let rebound = squash_scale(0.8, SQ_SQUASH);
        assert!(rebound > 0.55, "回弹段应高于凹点");
    }

    #[test]
    fn throw_substeps_高速时增加子步_慢速时为_1() {
        assert_eq!(throw_substeps(0.0, 0.0, 0.016), 1);
        assert!(throw_substeps(5000.0, 0.0, 0.016) > 1);
        assert!(throw_substeps(1e9, 0.0, 0.016) <= 64, "子步数有上限");
    }

    #[test]
    fn 恢复系数锚点() {
        assert_eq!(RESTITUTION, 0.78);
        assert_eq!(DEAD_ZONE_SPEED, 500.0);
    }

    #[test]
    fn throw_step_region_cy_瑕疵行为钉住() {
        // 已知瑕疵（§3.5）：cy 误用 next.x。这个测试**钉住现状**而不是正确行为——
        // 修手感时改公式必须同时改这里（并换成正确值的断言）。
        let area = Rect::new(0.0, 0.0, 1000.0, 1000.0);
        let space = throw_space(&[area], None, 462.0, 0.0);
        // 构造一个 x 很小、y 很大的状态：若 cy 用了 next.x（正确应为 next.y），
        // 邻屏判定点的 y 分量会等于 x 相关值——单屏下只是路径不同，行为钉住为「不炸、可走」
        let s = ThrowState { x: 10.0, y: 500.0, vx: 0.0, vy: 0.0 };
        let next = throw_step_region(&s, 0.016, &space, &DEFAULT_PHYSICS);
        // 单屏空间：仍应落在当前屏 bounds 内
        let b = &space.bounds[0];
        assert!(next.x >= b.min_x - 1e-9 && next.x <= b.max_x + 1e-9);
        assert!(next.y >= b.min_y - 1e-9 && next.y <= b.max_y + 1e-9);
    }
}
