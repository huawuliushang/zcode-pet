//! 舞台：原 `src/renderer/pet.ts` 的 Rust 移植——动画链、拖拽抛掷、漫游、挤压、
//! 朝向、气泡、速度角标、右键菜单状态。
//!
//! 与 egui 解耦：这里只做状态机（帧节拍由 app 驱动，时间用 [`Instant`] 注入），
//! 通过 [`Command`] 队列告诉 app「挪窗口 / 请求解码 / 存位置 / 存朝向 / 开关设置」
//! ——单进程后原 IPC（setBounds / setInteractive / pet:facing）就是这些函数级命令。
//!
//! 动画语义与 TS 版逐条对齐（踩坑记录保留在注释里）：
//!   - play：`play_token` 代际递增让旧回调失效；方向性素材 moveLeft/moveRight 自动置
//!     朝向（绝不叠镜像）；once 走 `ended`（帧环 EOF）驱动 `on_anim_ended`；
//!     **10s 看门狗**强制续链防僵死（ONCE_WATCHDOG_MS）。
//!   - on_anim_ended：pendingFlip 翻转 → workMode 重播工作动画 → pick_next_chain。
//!   - 工作期间 pick_next_chain / enter_idle 早退（不许自主动作顶掉工作视觉）。
//!   - 拖拽：弹簧跟手（固定 dt=1/60），**4px 硬编码阈值**（TS 同款，见 §3.5）、
//!     按下 <400ms 且未移动 = 点击回应；松手估速 → 抛掷；逐屏 AABB + 跨屏。
//!   - 挤压：阶段曲线与 physics::squashScale 不同（TS pet.ts 的简化版），照搬。
//!   - 气泡：sticky/定时、kind 配色映射由 app 渲染。

use std::time::{Duration, Instant};

use zcode_pet_core::actions::merge_menu_actions;
use zcode_pet_core::config::{pet_dip_size, PetConfig, PetFacing};
use zcode_pet_core::constants::{CANVAS_H, FEET_Y, HIT_BOX, WINDOW_MARGIN_RATIO};
use zcode_pet_core::displays::{clamp_point_to_region, window_viewport};
use zcode_pet_core::motion::{anchor_pixel, plan_move};
use zcode_pet_core::physics::{
    estimate_release_velocity, hit_box_in, spring_step, throw_bounds_in, throw_step_region, throw_substeps,
    trim_trail, DragSample, ThrowState,
};
use zcode_pet_core::pickers::{pick, roll_kind};
use zcode_pet_core::rng::Rng;
use zcode_pet_core::types::{DesktopGeometry, Rect};

/// 一次性动画 ended 看门狗（ms）：空闲链完全依赖「播完→续链」，ended 没来就 10s 强续。
pub const ONCE_WATCHDOG_MS: u64 = 10_000;

/// 拖拽判定的硬编码阈值（px）——TS pet.ts 实际行为 4px（§3.5：DRAG_THRESHOLD=5 未使用）。
pub const DRAG_MOVE_PX: f64 = 4.0;

/// 轨迹采样节流（ms）：egui 会把指针移动事件按 ~1ms 粒度重放给 ui，逐个入轨迹会让
/// 速度估计的分段全部小于 `SEG_MIN_DT_MS`（8ms）而被跳过，初速恒 0（抛掷永远判成
/// 「放下」，2026-12-30 trace.log 实锤）。节流到 ≥10ms 后段距落在过滤线之上，
/// 估计器按原设计工作。
pub const TRAIL_SAMPLE_MS: f64 = 10.0;

/// 舞台发出的命令（app 消费）。
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)] // 部分命令（OpenSettings/HideWindow/几何热插拔）等 Phase 4B/托盘/热插拔接入
pub enum Command {
    /// 挪窗口（窗口左上角 = 宠物包围盒左上角 − 外扩余量，DIP）
    MoveWindow { x: f64, y: f64 },
    /// 请求解码指定动画（worker 新世代）
    Decode {
        anim: String,
        once: bool,
        generation: u64,
    },
    /// 停稳位置持久化（state.json 防抖）
    SavePosition { x: f64, y: f64 },
    /// 朝向持久化
    SaveFacing(PetFacing),
    /// 打开设置窗
    OpenSettings,
    /// 隐藏窗口
    HideWindow,
}

/// 气泡状态。
#[derive(Debug, Clone, PartialEq)]
pub struct Bubble {
    pub text: String,
    /// 配色类别："" / "is-waiting" / "is-error" / "is-done"
    pub kind: &'static str,
    /// 自动收起时刻（None = sticky 常驻）
    pub hide_at: Option<Instant>,
    /// 当前是否显示（淡入淡出由 app 做）
    pub visible: bool,
}

/// 右键菜单状态（app 渲染；点外关闭由 app 报 pointer 事件）。
#[derive(Debug, Clone, PartialEq)]
pub struct MenuState {
    pub open: bool,
    pub page: MenuPage,
    /// 弹出位置（窗口局部 DIP）
    pub anchor: (f64, f64),
    pub close_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MenuPage {
    Main,
    Actions,
}

/// 挤压动画状态（TS pet.ts 的简化曲线，见 `squash_factor`）。
#[derive(Debug, Clone, Copy)]
pub struct SquashState {
    pub amount: f64,
    pub start: Instant,
    pub duration_ms: f64,
}

impl SquashState {
    /// u∈[0,1] → scaleY；None = 已结束。TS pet.ts 简化曲线：
    /// 前 45% ease-in 压到 amount；后 55% 线性回弹（上限 1.12）。
    pub fn factor(&self, now: Instant) -> Option<f64> {
        let u = now.duration_since(self.start).as_secs_f64() * 1000.0 / self.duration_ms;
        if u >= 1.0 {
            return None;
        }
        let s = if u < 0.45 {
            1.0 - (1.0 - self.amount) * (u / 0.45).powi(2)
        } else {
            self.amount + (1.0 - self.amount) * (1.0 + 1.7 * (u - 0.45)).min(1.12)
        };
        Some(s)
    }
}

/// 漫游动画状态。
#[derive(Debug, Clone, Copy)]
pub struct WanderState {
    pub from_x: f64,
    pub to_x: f64,
    pub start: Instant,
    pub duration_ms: f64,
    pub token: u64,
}

/// 拖拽状态。
#[derive(Debug, Default)]
pub struct DragState {
    pub dragging: bool,
    pub moved: bool,
    pub press_at: Option<Instant>,
    /// 指针相对宠物包围盒左上角的抓取偏移（不瞬移）
    pub grab_offset: (f64, f64),
    /// 指针目标（屏幕 DIP）
    pub target: (f64, f64),
    pub vel: (f64, f64),
    pub trail: Vec<DragSample>,
    pub token: u64,
}

pub struct Stage {
    // ---- 配置派生 ----
    pub cfg: PetConfig,
    /// 「换个动作」目录（内置 ∪ 用户素材合并结果）
    pub menu_actions: Vec<zcode_pet_core::actions::MergedAction>,
    pub size: f64,
    pub height: f64,
    pub bottom_pad: f64,
    pub margin: f64,
    /// 命中区（窗口局部 DIP）
    pub hit_box_w: (f64, f64, f64, f64), // x,y,w,h

    // ---- 位置/几何 ----
    /// 宠物包围盒左上角（屏幕 DIP）
    pub pos: (f64, f64),
    pub geo: DesktopGeometry,
    pub space_bounds: Vec<zcode_pet_core::physics::ThrowBounds>,
    pub space_side_allow: f64,

    // ---- 动画状态 ----
    pub current: String,
    pub once: bool,
    pub play_token: u64,
    pub last_anim: String,
    /// 当前播放是否已收到任何帧（看门狗判定用）
    pub last_frame_at: Option<Instant>,
    pub facing: PetFacing,
    pub pending_flip: bool,
    pub work_mode: bool,
    pub work_anim: Option<String>,

    // ---- 运动状态 ----
    pub drag: DragState,
    pub throw: Option<ThrowState>,
    pub throw_token: u64,
    pub squash: Option<SquashState>,
    pub wander: Option<WanderState>,

    // ---- 气泡/角标 ----
    pub bubble: Bubble,
    pub speed_badge: Option<String>,

    // ---- 菜单 ----
    pub menu: Option<MenuState>,
    /// 菜单打开时的 inputBusy 标记（app 读）
    pub commands: Vec<Command>,
}

impl Stage {
    pub fn new(cfg: PetConfig, geo: DesktopGeometry, restore_position: Option<(f64, f64)>, facing: PetFacing) -> Self {
        let size = pet_dip_size(cfg.pet.scale);
        let mut s = Self {
            cfg,
            menu_actions: Vec::new(),
            size,
            height: size * 9.0 / 16.0,
            bottom_pad: size * (CANVAS_H - FEET_Y) / CANVAS_H,
            margin: size * WINDOW_MARGIN_RATIO,
            hit_box_w: (0.0, 0.0, 0.0, 0.0),
            pos: (0.0, 0.0),
            geo,
            space_bounds: Vec::new(),
            space_side_allow: HIT_BOX.x0 / 640.0 * size,
            current: String::new(),
            once: false,
            play_token: 0,
            last_anim: String::new(),
            last_frame_at: None,
            facing,
            pending_flip: false,
            work_mode: false,
            work_anim: None,
            drag: DragState::default(),
            throw: None,
            throw_token: 0,
            squash: None,
            wander: None,
            bubble: Bubble {
                text: String::new(),
                kind: "",
                hide_at: None,
                visible: false,
            },
            speed_badge: None,
            menu: None,
            commands: Vec::new(),
        };
        s.rebuild_metrics();
        s.menu_actions = merge_menu_actions(zcode_pet_core::actions::MENU_ACTIONS, &[]);
        // 初始位置：上次停留位置夹回现存显示器；否则按角落锚定主屏（anchorPixel 返回绝对坐标）
        if let Some((x, y)) = restore_position {
            let (fx, fy) = clamp_point_to_region(&s.geo.areas, x, y);
            s.pos = (fx, fy);
        } else {
            s.reset_position_inner();
        }
        s
    }

    fn rebuild_metrics(&mut self) {
        let size = pet_dip_size(self.cfg.pet.scale);
        self.size = size;
        self.height = size * 9.0 / 16.0;
        self.bottom_pad = size * (CANVAS_H - FEET_Y) / CANVAS_H;
        self.margin = size * WINDOW_MARGIN_RATIO;
        let hb = hit_box_in(size, 0.0);
        self.hit_box_w = hb;
        self.space_side_allow = HIT_BOX.x0 / 640.0 * size;
        self.rebuild_space();
    }

    fn rebuild_space(&mut self) {
        let side_allow = self.space_side_allow;
        self.space_bounds = self
            .geo
            .areas
            .iter()
            .map(|a| throw_bounds_in(a, self.size, side_allow))
            .collect();
    }

    /// 窗口总尺寸（DIP）：size+2m × height+2m
    pub fn window_size(&self) -> (f64, f64) {
        (self.size + 2.0 * self.margin, self.height + 2.0 * self.margin)
    }

    /// 窗口左上角（屏幕 DIP）= 宠物包围盒左上角 − margin
    pub fn window_pos(&self) -> (f64, f64) {
        (self.pos.0 - self.margin, self.pos.1 - self.margin)
    }

    /// 命中区（窗口局部 DIP）
    pub fn hit_rect(&self) -> Rect {
        let (x, y, w, h) = self.hit_box_w;
        Rect::new(self.margin + x, self.margin + y, w, h)
    }

    /// 输入忙碌（拖拽/菜单开着）——穿透信道里优先于 interactive
    pub fn input_busy(&self) -> bool {
        self.drag.dragging || self.menu.as_ref().is_some_and(|m| m.open)
    }

    fn emit_move(&mut self) {
        let (x, y) = self.window_pos();
        self.commands.push(Command::MoveWindow { x, y });
    }

    fn report_rest(&mut self) {
        // 只有静止帧才持久化位置（TS: vx===0 && vy===0）
        if self.throw.is_none() && !self.drag.dragging {
            self.commands.push(Command::SavePosition {
                x: self.pos.0,
                y: self.pos.1,
            });
        }
    }

    // ---------- 动画 ----------

    /// 播放指定动画（名称 = assets/webm 下文件名去扩展名）。
    /// once=true 走 ended 统一路由 on_anim_ended；循环素材永不 ended。
    pub fn play(&mut self, name: &str, once: bool, now: Instant) {
        if name.is_empty() {
            return;
        }
        self.play_token += 1;
        self.last_anim = name.to_string();
        self.current = name.to_string();
        self.once = once;
        self.last_frame_at = Some(now); // 看门狗从这次播放起算

        // 方向性素材自带镜像两份，播放即隐含朝向（绝不叠镜像）
        if name == self.cfg.animations.move_right {
            self.set_facing(PetFacing::Right);
        } else if name == self.cfg.animations.move_left {
            self.set_facing(PetFacing::Left);
        }
        self.commands.push(Command::Decode {
            anim: name.to_string(),
            once,
            generation: self.play_token,
        });
    }

    /// 一次性动画播完的统一路由（EOF / 看门狗都走这里）。
    pub fn on_anim_ended(&mut self, rng: &mut dyn Rng, now: Instant) {
        if self.pending_flip {
            self.pending_flip = false;
            let next = if self.facing == PetFacing::Left {
                PetFacing::Right
            } else {
                PetFacing::Left
            };
            self.set_facing(next);
        }
        if self.work_mode
            && let Some(anim) = self.work_anim.clone() {
                self.play(&anim, true, now);
                return;
            }
        self.pick_next_chain(rng, now);
    }

    /// 空闲链入口：待机按有限段（once）播放，播完按权重抽下一段。
    pub fn enter_idle(&mut self, now: Instant) {
        // 工作/拖拽/抛掷期间不打扰：运动结束后各自的收尾路径会自己调 enter_idle
        if self.work_mode || self.drag.dragging || self.throw.is_some() {
            return;
        }
        let idle = self.cfg.animations.idle.clone();
        self.play(&idle, true, now);
        self.report_rest();
    }

    fn pick_next_chain(&mut self, rng: &mut dyn Rng, now: Instant) {
        if self.work_mode || self.drag.dragging || self.throw.is_some() {
            return;
        }
        let kind = roll_kind(rng.next_f64(), &self.cfg.animation_weights, false);
        use zcode_pet_core::pickers::RollKind;
        match kind {
            RollKind::Action => {
                // noMirror（含文字）的动画镜像朝向会反字，换一个镜像安全的
                let no_mirror = &self.cfg.animations.no_mirror;
                let pool: Vec<String> = self
                    .cfg
                    .animations
                    .random_actions
                    .iter()
                    .filter(|n| !(self.facing == PetFacing::Right && no_mirror.contains(n)))
                    .cloned()
                    .collect();
                let chosen = if pool.is_empty() {
                    pick(rng, &self.cfg.animations.random_actions, None).clone()
                } else {
                    pick(rng, &pool, None).clone()
                };
                self.play(&chosen, true, now);
            }
            RollKind::Turn => {
                self.pending_flip = true;
                let turn = self.cfg.animations.turn.clone();
                self.play(&turn, true, now);
            }
            RollKind::Move => self.wander(rng, now),
            RollKind::Idle => self.enter_idle(now),
        }
    }

    fn set_facing(&mut self, f: PetFacing) {
        if self.facing == f {
            return;
        }
        self.facing = f;
        self.commands.push(Command::SaveFacing(f));
    }

    /// 手动转身：立刻翻面并清 pendingFlip（手动操作为准）。
    pub fn flip_facing(&mut self) {
        self.pending_flip = false;
        let next = if self.facing == PetFacing::Left {
            PetFacing::Right
        } else {
            PetFacing::Left
        };
        self.set_facing(next);
    }

    /// 工作模式（ZCode 正在跑）。anim = 工作档动画名（播完重播）。
    pub fn set_work_mode(&mut self, on: bool, anim: Option<&str>) {
        self.work_mode = on;
        if let Some(a) = anim {
            self.work_anim = Some(a.to_string());
        }
    }

    // ---------- 帧驱动 ----------

    /// 每帧推进：看门狗、抛掷物理、拖拽弹簧、漫游、挤压收尾、气泡定时。
    /// `frame_arrived` 表示本帧从解码环收到了当前世代的帧（喂看门狗）。
    pub fn tick(&mut self, now: Instant, frame_arrived: bool) {
        if frame_arrived {
            self.last_frame_at = Some(now);
        }
        // 看门狗：once 播放长时间没进展 → 强制续链
        if self.once && !self.current.is_empty()
            && let Some(at) = self.last_frame_at
                && now.duration_since(at).as_millis() as u64 >= ONCE_WATCHDOG_MS {
                    // 强制续链（rng 不可得，用 tick 的外部 rng——这里用系统随机）
                    let mut rng = zcode_pet_core::rng::SystemRng::new();
                    self.last_frame_at = None;
                    self.on_anim_ended(&mut rng, now);
                }

        // 挤压结束清理
        if let Some(sq) = self.squash
            && sq.factor(now).is_none() {
                self.squash = None;
            }

        // 气泡定时收起
        if self.bubble.visible
            && let Some(t) = self.bubble.hide_at
                && now >= t {
                    self.bubble.visible = false;
                    self.bubble.hide_at = None;
                }

        // 菜单自动收起
        if let Some(m) = &self.menu
            && m.open && now >= m.close_at {
                self.close_menu();
            }

        // 漫游推进
        self.step_wander(now);

        // 拖拽弹簧（固定 dt=1/60 每帧调用）
        if self.drag.dragging {
            let dt = 1.0 / 60.0;
            let power = self.cfg.physics.throw_power;
            self.drag.vel.0 = spring_step(self.drag.vel.0, self.pos.0, self.drag.target.0, dt, power);
            self.drag.vel.1 = spring_step(self.drag.vel.1, self.pos.1, self.drag.target.1, dt, power);
            self.pos.0 += self.drag.vel.0 * dt;
            self.pos.1 += self.drag.vel.1 * dt;
            // 夹在当前屏边界内（拖出屏外会丢宠物）
            if let Some(b) = self.space_bounds.get(self.current_screen()) {
                self.pos.0 = self.pos.0.clamp(b.min_x, b.max_x);
                self.pos.1 = self.pos.1.clamp(b.min_y, b.max_y);
            }
            self.emit_move();
        }

    }

    /// 抛掷一步（app 每帧用真实 dt 调）。返回是否结束抛掷。
    pub fn step_throw(&mut self, dt: f64, now: Instant) {
        let Some(mut state) = self.throw else {
            return;
        };
        let dt = dt.min(0.05);
        let subs = throw_substeps(state.vx, state.vy, dt);
        let sub = dt / subs as f64;
        // 构造一次性的 ThrowSpace（借用 core）
        let space = self.throw_space();
        for _ in 0..subs {
            state = throw_step_region(&state, sub, &space, &self.cfg.physics);
        }
        self.throw = Some(state);
        self.pos = (state.x, state.y);
        self.emit_move();

        // 落地挤压
        if let Some(b) = self.space_bounds.get(self.current_screen())
            && state.y >= b.max_y - 1.0 && state.vy.abs() > 60.0 {
                self.squash = Some(SquashState {
                    amount: 0.6,
                    start: now,
                    duration_ms: 220.0,
                });
            }
        let still = state.vx.abs() < 12.0 && state.vy.abs() < 12.0;
        let grounded = self
            .space_bounds
            .get(self.current_screen())
            .is_some_and(|b| state.y >= b.max_y - 1.0);
        if still || (grounded && state.vx.abs() < 30.0) {
            self.throw = None;
            self.enter_idle(now);
        }
    }

    fn throw_space(&self) -> zcode_pet_core::physics::ThrowSpace {
        zcode_pet_core::physics::throw_space(&self.geo.areas, Some(&self.geo.panels), self.size, self.space_side_allow)
    }

    /// 当前所在屏下标（身体中心所在屏；找不到回落主屏）。
    pub fn current_screen(&self) -> usize {
        let cx = self.pos.0 + self.size / 2.0;
        let cy = self.pos.1 + self.height / 2.0;
        for (i, a) in self.geo.areas.iter().enumerate() {
            if cx >= a.x && cx < a.x + a.width && cy >= a.y && cy < a.y + a.height {
                return i;
            }
        }
        self.geo.primary_index.min(self.geo.areas.len().saturating_sub(1))
    }

    // ---------- 漫游 ----------

    pub fn wander(&mut self, rng: &mut dyn Rng, now: Instant) {
        let Some(area) = self.geo.areas.get(self.current_screen()).copied() else {
            return;
        };
        let dir: f64 = if rng.next_f64() < 0.5 { 1.0 } else { -1.0 };
        let local_areas = [Rect::new(0.0, 0.0, area.width, area.height)];
        let Some(plan) = plan_move(
            rng,
            self.pos.0 - area.x + self.size / 2.0,
            self.pos.1 - area.y + self.height / 2.0,
            area.width,
            area.height,
            dir,
            60,
            220,
            20.0,
            self.size / 2.0,
            Some(HIT_BOX.x0 / 640.0 * self.size),
            Some(&local_areas),
        ) else {
            return;
        };
        let from_x = self.pos.0;
        let to_x = area.x + plan.target_ratio * area.width - self.size / 2.0;
        let duration_ms = 1400.0 + plan.total_ratio * 2000.0;
        let token = self.play_token; // 复用播放代际语义：新的 play 会让漫游失效
        self.wander = Some(WanderState {
            from_x,
            to_x,
            start: now,
            duration_ms,
            token,
        });
        let anim = if dir == 1.0 {
            self.cfg.animations.move_right.clone()
        } else {
            self.cfg.animations.move_left.clone()
        };
        self.play(&anim, false, now);
    }

    fn step_wander(&mut self, now: Instant) {
        let Some(w) = self.wander else {
            return;
        };
        if w.token != self.play_token {
            // 被新的 play 顶掉
            self.wander = None;
            return;
        }
        let u = (now.duration_since(w.start).as_secs_f64() * 1000.0 / w.duration_ms).min(1.0);
        // easeInOutQuad
        let e = if u < 0.5 {
            2.0 * u * u
        } else {
            1.0 - (-2.0 * u + 2.0).powi(2) / 2.0
        };
        self.pos.0 = w.from_x + (w.to_x - w.from_x) * e;
        self.emit_move();
        if u >= 1.0 {
            self.wander = None;
            self.enter_idle(now);
        }
    }

    // ---------- 点击/拖拽/抛掷（app 调） ----------

    /// 左键在命中区按下。
    pub fn pointer_down(&mut self, pointer_screen: (f64, f64), now: Instant) {
        // 抓住 = 打断一切自动运动
        self.cancel_throw();
        self.cancel_move();
        self.drag.dragging = true;
        self.drag.moved = false;
        self.drag.press_at = Some(now);
        self.drag.trail.clear();
        self.drag.grab_offset = (pointer_screen.0 - self.pos.0, pointer_screen.1 - self.pos.1);
        self.drag.target = self.pos;
        self.drag.vel = (0.0, 0.0);
        self.drag.token += 1;
        // 拖拽期间播「被拖起来」反馈动画（配置的 drag 段）
        let anim = self.cfg.animations.drag.clone();
        self.play(&anim, false, now);
    }

    /// 轨迹记屏幕坐标——估计的是光标速度；不能用窗口局部坐标（窗口弹簧追赶期间
    /// 光标相对窗口在动，松手会算出反向速度把宠物弹回去）。
    pub fn pointer_move(&mut self, pointer_screen: (f64, f64), now: Instant) {
        if !self.drag.dragging {
            return;
        }
        let target = (
            pointer_screen.0 - self.drag.grab_offset.0,
            pointer_screen.1 - self.drag.grab_offset.1,
        );
        if (target.0 - self.drag.target.0).abs() > DRAG_MOVE_PX
            || (target.1 - self.drag.target.1).abs() > DRAG_MOVE_PX
        {
            self.drag.moved = true;
        }
        self.drag.target = target;
        let t_ms = now.duration_since(self.drag.press_at.unwrap_or(now)).as_secs_f64() * 1000.0;
        // 节流入轨迹（见 TRAIL_SAMPLE_MS）
        let need = match self.drag.trail.last() {
            Some(s) => t_ms - s.t >= TRAIL_SAMPLE_MS,
            None => true,
        };
        if need {
            self.drag.trail.push(DragSample {
                t: t_ms,
                x: pointer_screen.0,
                y: pointer_screen.1,
            });
        }
        let trimmed: Vec<DragSample> = trim_trail(&self.drag.trail, t_ms).to_vec();
        self.drag.trail = trimmed;
    }

    /// 指针松开。返回是否触发了点击（由 app 决定附加气泡）。
    pub fn pointer_up(&mut self, rng: &mut dyn Rng, now: Instant) -> bool {
        if !self.drag.dragging {
            return false;
        }
        self.drag.dragging = false;
        let t_ms = now.duration_since(self.drag.press_at.unwrap_or(now)).as_secs_f64() * 1000.0;
        let was_click = !self.drag.moved && t_ms < 400.0;

        if was_click {
            self.on_click(rng, now);
            return true;
        }

        // 松手 → 估算初速并抛掷
        let (vx, vy) = estimate_release_velocity(&self.drag.trail, t_ms, None, None);
        crate::trace::mark(&format!(
            "pointer_up t={t_ms:.0}ms len={} vx={vx:.0} vy={vy:.0}",
            self.drag.trail.len(),
        ));
        if vx == 0.0 && vy == 0.0 {
            self.enter_idle(now);
            return false;
        }
        self.start_throw(vx, vy, now);
        false
    }

    fn on_click(&mut self, rng: &mut dyn Rng, now: Instant) {
        let chosen = pick(rng, &self.cfg.animations.click_responses, None).clone();
        self.play(&chosen, true, now);
        self.squash = Some(SquashState {
            amount: 0.72,
            start: now,
            duration_ms: 220.0,
        });
        self.say("嘿嘿", Duration::from_millis(1800), "", false, now);
    }

    fn start_throw(&mut self, vx: f64, vy: f64, now: Instant) {
        self.cancel_move();
        let state = ThrowState {
            x: self.pos.0,
            y: self.pos.1,
            vx,
            vy,
        };
        self.throw = Some(state);
        self.throw_token += 1;
        let _ = now;
    }

    pub fn cancel_throw(&mut self) {
        self.throw_token += 1;
        self.throw = None;
    }

    pub fn cancel_move(&mut self) {
        self.wander = None;
    }

    // ---------- 气泡 ----------

    /// 弹一段气泡；sticky=true 常驻（工作气泡）。每次必须先清旧的收起时刻。
    pub fn say(&mut self, text: &str, duration: Duration, kind: &'static str, sticky: bool, now: Instant) {
        self.bubble.text = text.to_string();
        self.bubble.kind = kind;
        self.bubble.visible = true;
        self.bubble.hide_at = if !sticky && !duration.is_zero() {
            Some(now + duration)
        } else {
            None
        };
    }

    #[allow(dead_code)]
    pub fn hide_bubble(&mut self) {
        self.bubble.visible = false;
        self.bubble.hide_at = None;
    }

    pub fn set_speed_badge(&mut self, text: Option<String>) {
        self.speed_badge = text;
    }

    // ---------- 右键菜单 ----------

    pub fn open_menu(&mut self, anchor_window_local: (f64, f64), page: MenuPage, now: Instant) {
        let auto_close_ms = match page {
            MenuPage::Main => 6000,
            MenuPage::Actions => 12000,
        };
        self.menu = Some(MenuState {
            open: true,
            page,
            anchor: anchor_window_local,
            close_at: now + Duration::from_millis(auto_close_ms),
        });
    }

    pub fn close_menu(&mut self) {
        self.menu = None;
    }

    /// 菜单夹取视口（窗口 ∩ 当前屏工作区，窗口局部坐标）；无交集退回整窗。
    pub fn menu_viewport(&self) -> (f64, f64, f64, f64) {
        let w = self.window_size();
        let (wp_x, wp_y) = self.window_pos();
        let win = Rect::new(wp_x, wp_y, w.0, w.1);
        let area = self
            .geo
            .areas
            .get(self.current_screen())
            .or_else(|| self.geo.areas.get(self.geo.primary_index));
        if let Some(a) = area
            && let Some(vp) = window_viewport(&win, a) {
                return (vp.x, vp.y, vp.width, vp.height);
            }
        (0.0, 0.0, w.0, w.1)
    }

    // ---------- 位置/几何/配置 ----------

    fn reset_position_inner(&mut self) {
        let area = self
            .geo
            .areas
            .get(self.geo.primary_index)
            .or_else(|| self.geo.areas.first())
            .copied();
        let Some(area) = area else { return };
        let cfg_pos = &self.cfg.pet.position;
        let (x, y) = anchor_pixel(
            cfg_pos.corner,
            cfg_pos.margin_x,
            cfg_pos.margin_y,
            self.size,
            area.width,
            area.height,
            Some(&area),
        );
        self.pos = (x, y);
    }

    /// 回到初始位置（配置角落锚定主屏）。
    pub fn reset_position(&mut self, now: Instant) {
        let _ = now;
        self.cancel_throw();
        self.cancel_move();
        self.reset_position_inner();
        self.emit_move();
        self.report_rest();
    }

    /// 几何更新（插拔屏 / 分辨率变化）：重建空间 + 夹回并集。
    #[allow(dead_code)] // 显示热插拔（WM_DISPLAYCHANGE）接入点
    pub fn update_geometry(&mut self, geo: DesktopGeometry) {
        self.geo = geo;
        self.rebuild_space();
        let (fx, fy) = clamp_point_to_region(&self.geo.areas, self.pos.0, self.pos.1);
        self.pos = (fx, fy);
        self.emit_move();
    }

    /// 热应用新配置；尺寸变化时重算全部派生几何并夹回边界。
    #[allow(dead_code)] // 设置窗保存后热应用接入点
    pub fn apply_config(&mut self, next: PetConfig) {
        let size_changed = next.pet.scale != self.cfg.pet.scale;
        self.cfg = next;
        if !size_changed {
            return;
        }
        self.rebuild_metrics();
        let (fx, fy) = clamp_point_to_region(&self.geo.areas, self.pos.0, self.pos.1);
        self.pos = (fx, fy);
        self.emit_move();
    }

    /// 更新「换个动作」目录（用户素材增删/套件切换后）。
    #[allow(dead_code)] // 素材扫描层接入点
    pub fn set_menu_actions(&mut self, user_anims: &[String]) {
        let merged = merge_menu_actions(zcode_pet_core::actions::MENU_ACTIONS, user_anims);
        if !merged.is_empty() {
            self.menu_actions = merged;
        }
    }

    /// 播放用户点名的动作 + 气泡报名字。
    pub fn play_action(&mut self, anim: &str, label: &str, now: Instant) {
        self.play(anim, true, now);
        self.say(label, Duration::from_millis(1800), "", false, now);
    }

    /// 「随机来一个」：从目录池（含用户素材）排除当前动画抽一个。
    pub fn replay(&mut self, rng: &mut dyn Rng, now: Instant) {
        let pool: Vec<String> = self.menu_actions.iter().map(|a| a.anim.clone()).collect();
        let cur = self.last_anim.clone();
        let chosen = pick(rng, &pool, if cur.is_empty() { None } else { Some(&cur) }).clone();
        self.play(&chosen, true, now);
    }

    /// 当前挤压的 scaleY（None = 无挤压 → 1.0）
    pub fn squash_scale(&self, now: Instant) -> f64 {
        self.squash.and_then(|s| s.factor(now)).unwrap_or(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zcode_pet_core::config::{assert_complete_config, parse_jsonc_text};
    use zcode_pet_core::rng::SeqRng;

    fn cfg() -> PetConfig {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("assets")
            .join("config.default.jsonc");
        let src = std::fs::read_to_string(path).unwrap();
        assert_complete_config(&parse_jsonc_text(&src).unwrap()).unwrap()
    }

    fn geo() -> DesktopGeometry {
        let area = Rect::new(0.0, 0.0, 1920.0, 1040.0);
        DesktopGeometry {
            hull: area,
            areas: vec![area],
            panels: vec![Rect::new(0.0, 0.0, 1920.0, 1080.0)],
            work_areas: vec![area],
            primary_index: 0,
            top_inset_ratio: 0.0,
        }
    }

    fn stage() -> Stage {
        Stage::new(cfg(), geo(), None, PetFacing::Left)
    }

    fn drain_decode(cmds: &[Command]) -> Vec<(String, bool, u64)> {
        cmds.iter()
            .filter_map(|c| match c {
                Command::Decode { anim, once, generation } => Some((anim.clone(), *once, *generation)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn 初始锚定与窗口几何() {
        let s = stage();
        // 默认 bottom-right：x = 1920 - 462 - marginX(20?)… 读配置实际值推导
        let area = geo().areas[0];
        let (ax, ay) = anchor_pixel(
            s.cfg.pet.position.corner,
            s.cfg.pet.position.margin_x,
            s.cfg.pet.position.margin_y,
            462.0,
            area.width,
            area.height,
            Some(&area),
        );
        assert_eq!(s.pos, (ax, ay));
        let (w, h) = s.window_size();
        assert!((w - (462.0 + 462.0)).abs() < 1e-9); // size + 2*(size*0.5)
        assert!((h - (462.0 * 9.0 / 16.0 + 462.0)).abs() < 1e-9);
        // 命中区在窗口内
        let hr = s.hit_rect();
        assert!(hr.x > 0.0 && hr.y > 0.0 && hr.x + hr.width < w && hr.y + hr.height < h);
    }

    #[test]
    fn play_推进代际并发出解码命令() {
        let mut s = stage();
        let now = Instant::now();
        s.play("wave", true, now);
        s.play("jump", true, now);
        let d = drain_decode(&s.commands);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0], ("wave".to_string(), true, 1));
        assert_eq!(d[1], ("jump".to_string(), true, 2));
        assert_eq!(s.play_token, 2);
        assert_eq!(s.last_anim, "jump");
    }

    #[test]
    fn 方向素材自动设朝向() {
        let mut s = stage();
        let now = Instant::now();
        let mr = s.cfg.animations.move_right.clone();
        let ml = s.cfg.animations.move_left.clone();
        s.play(&mr, false, now);
        assert_eq!(s.facing, PetFacing::Right);
        assert!(s.commands.iter().any(|c| matches!(c, Command::SaveFacing(PetFacing::Right))));
        s.play(&ml, false, now);
        assert_eq!(s.facing, PetFacing::Left);
    }

    #[test]
    fn 工作模式重播工作动画_解锁后播完回空闲链() {
        let mut s = stage();
        let mut rng = SeqRng::new([0.0]); // idle 权重内 → idle
        let now = Instant::now();
        s.set_work_mode(true, Some("reviewing"));
        s.commands.clear();
        s.on_anim_ended(&mut rng, now);
        let d = drain_decode(&s.commands);
        assert_eq!(d[0].0, "reviewing");
        assert!(d[0].1, "工作动画重播应为 once");
        // 解锁：结束回调进空闲链（roll 0 → idle）
        s.set_work_mode(false, None);
        s.commands.clear();
        s.on_anim_ended(&mut rng, now);
        let d = drain_decode(&s.commands);
        assert_eq!(d[0].0, s.cfg.animations.idle);
    }

    #[test]
    fn 空闲链_turn_置_pendingflip_播完翻转() {
        let mut s = stage();
        // roll 0.65：idle(62)+turn(10)=72% → turn 区间
        let mut rng = SeqRng::new([0.65]);
        let now = Instant::now();
        s.play("wave", true, now);
        s.commands.clear();
        s.on_anim_ended(&mut rng, now);
        assert!(s.pending_flip);
        let d = drain_decode(&s.commands);
        assert_eq!(d[0].0, s.cfg.animations.turn);
        // turn 播完 → 翻面
        s.commands.clear();
        s.play_token += 0; // no-op
        s.on_anim_ended(&mut SeqRng::new([0.0]), now);
        assert_eq!(s.facing, PetFacing::Right);
        assert!(!s.pending_flip);
    }

    #[test]
    fn 空闲链_action_避开镜像反字素材() {
        let mut s = stage();
        s.facing = PetFacing::Right;
        // roll 0.95 → action
        let mut rng = SeqRng::new([0.95, 0.0]);
        let now = Instant::now();
        s.on_anim_ended(&mut rng, now);
        let d = drain_decode(&s.commands);
        let chosen = &d[0].0;
        let no_mirror = &s.cfg.animations.no_mirror;
        assert!(!no_mirror.contains(chosen), "朝向 right 时不应抽到 noMirror 素材：{chosen}");
        assert!(s.cfg.animations.random_actions.contains(chosen));
    }

    #[test]
    fn 工作期间_enter_idle_与链早退() {
        let mut s = stage();
        let now = Instant::now();
        s.set_work_mode(true, Some("working"));
        s.commands.clear();
        s.enter_idle(now);
        assert!(drain_decode(&s.commands).is_empty());
        let mut rng = SeqRng::new([0.0]);
        s.on_anim_ended(&mut rng, now); // 回工作动画而不是空闲链
        let d = drain_decode(&s.commands);
        assert_eq!(d[0].0, "working");
    }

    #[test]
    fn 拖动弹簧跟手_松手_click_语义() {
        let mut s = stage();
        let mut rng = SeqRng::new([0.0]);
        let now = Instant::now();
        s.enter_idle(now);
        let start = s.pos;
        // 在命中区按下
        s.pointer_down((start.0 + 100.0, start.1 + 100.0), now);
        assert!(s.drag.dragging);
        assert!(s.input_busy());
        // 小位移（<4px）不算 moved
        s.pointer_move((start.0 + 101.0, start.1 + 101.0), now + Duration::from_millis(16));
        assert!(!s.drag.moved);
        // 大位移算 moved
        s.pointer_move((start.0 + 300.0, start.1 + 300.0), now + Duration::from_millis(32));
        assert!(s.drag.moved);
        // 移动后松手：有速度样本 → 抛掷（不是点击）
        let clicked = s.pointer_up(&mut rng, now + Duration::from_millis(80));
        assert!(!clicked);
        assert!(s.throw.is_some() || s.current == s.cfg.animations.idle);
    }

    #[test]
    fn 未移动且短按_触发点击回应() {
        let mut s = stage();
        let mut rng = SeqRng::new([0.0]);
        let now = Instant::now();
        let start = s.pos;
        s.pointer_down((start.0 + 50.0, start.1 + 50.0), now);
        let clicked = s.pointer_up(&mut rng, now + Duration::from_millis(100));
        assert!(clicked);
        assert!(s.squash.is_some(), "点击应触发挤压");
        assert!(s.bubble.visible);
        assert_eq!(s.bubble.text, "嘿嘿");
        let d = drain_decode(&s.commands);
        assert_eq!(d[d.len() - 1].0, s.cfg.animations.click_responses[0]);
    }

    #[test]
    fn say_sticky_与定时收起() {
        let mut s = stage();
        let now = Instant::now();
        s.say("正在忙", Duration::from_millis(0), "is-waiting", true, now);
        assert!(s.bubble.visible && s.bubble.hide_at.is_none());
        s.say("你好呀", Duration::from_millis(1800), "", false, now);
        assert_eq!(s.bubble.hide_at, Some(now + Duration::from_millis(1800)));
        s.tick(now + Duration::from_millis(1900), false);
        assert!(!s.bubble.visible);
    }

    #[test]
    fn 菜单自动收起与输入忙碌() {
        let mut s = stage();
        let now = Instant::now();
        s.open_menu((10.0, 10.0), MenuPage::Main, now);
        assert!(s.input_busy());
        assert_eq!(s.menu.as_ref().unwrap().close_at, now + Duration::from_millis(6000));
        s.tick(now + Duration::from_millis(6001), false);
        assert!(!s.input_busy());
        // 选择页 12s
        s.open_menu((10.0, 10.0), MenuPage::Actions, now);
        assert_eq!(s.menu.as_ref().unwrap().close_at, now + Duration::from_millis(12000));
    }

    #[test]
    fn 重置位置回角落锚点() {
        let mut s = stage();
        let now = Instant::now();
        s.pos = (500.0, 500.0);
        s.reset_position(now);
        let (x, y) = anchor_pixel(
            s.cfg.pet.position.corner,
            s.cfg.pet.position.margin_x,
            s.cfg.pet.position.margin_y,
            s.size,
            1920.0,
            1040.0,
            Some(&geo().areas[0]),
        );
        assert_eq!(s.pos, (x, y));
    }

    #[test]
    fn 配置热更新_尺寸重算并夹回() {
        let mut s = stage();
        let mut next = s.cfg.clone();
        next.pet.scale = 200.0;
        s.pos = (1500.0, 800.0);
        s.apply_config(next);
        assert_eq!(s.size, 924.0);
        // TS 同款语义：夹回的是工作区并集（clampPointToRegion），不是抛掷边界
        let (fx, fy) = clamp_point_to_region(&s.geo.areas, 1500.0, 800.0);
        assert_eq!(s.pos, (fx, fy));
        // 派生几何跟着新尺寸走
        assert_eq!(s.margin, 462.0);
        let (w, h) = s.window_size();
        assert!((w - (924.0 + 924.0)).abs() < 1e-9);
        assert!((h - (924.0 * 9.0 / 16.0 + 924.0)).abs() < 1e-9);
    }

    #[test]
    fn 目录合并含用户动画() {
        let mut s = stage();
        s.set_menu_actions(&["my-anim".to_string(), "wave".to_string()]);
        let names: Vec<&str> = s.menu_actions.iter().map(|a| a.anim.as_str()).collect();
        assert!(names.contains(&"my-anim"));
        // 与内置同名的 wave 不重复
        assert_eq!(names.iter().filter(|n| **n == "wave").count(), 1);
    }
}
