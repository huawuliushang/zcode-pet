//! 设置窗口（Phase 4B，原 `settings.html` + `settings.ts` 的 egui 重写）。
//!
//! 载体：**第二 viewport**（`show_viewport_deferred`，普通可聚焦窗，先建后由 egui 显示）——
//! 与原 Electron 版独立 BrowserWindow 同型：桌宠窗口是不规则透明窗，设置界面只能是独立窗。
//!
//! 状态共享：deferred viewport 的回调要求 `Fn + Send + Sync + 'static`，不能借用主循环的
//! `PetApp`，所以窗口状态装进 `Arc<Mutex<SettingsWindow>>`。回调里只做「画 UI + 把操作
//! 塞进 `ops` 队列」；真正的落盘（配置读写/素材拷贝/删除/主题刷新）由主循环每帧
//! [`crate::app`] 里的 `process_settings_ops` 排水执行——单进程下不需要 IPC，但保留
//! 「UI → 操作队列 → 主逻辑」这条单向流，避免在 deferred 回调里碰不可 Send 的 App 状态。
//!
//! 6 分区（与原设置页一一对应）：尺寸与位置 / 动画与形象 / 拖拽抛掷手感 / 空闲动作权重 /
//! 状态文案（7 档草稿 + 句数徽标 + 空档预警）/ ZCode。校验统一走 `core::config`
//! （`build_user_config`），本文件只负责把表单值组装成与配置结构一致的 patch——非法值
//! （NaN/null）原样送进去让主逻辑整体拒绝，绝不落半份配置。
//!
//! 素材区（动画与形象）全是立即生效操作，不走底部「保存」；`assetPack` 由该区独占管理
//! （配置里的 `animations` 等手改字段保存时由主逻辑透传，不会被表单抹掉）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Context, FontId, Margin, RichText, Stroke, Vec2, ViewportBuilder, ViewportId};
use serde_json::{Map, Value, json};

use zcode_pet_core::actions::{MENU_ACTIONS, functional_anim_label};
use zcode_pet_core::config::PetConfig;
use zcode_pet_core::motion::Corner;
use zcode_pet_core::types::{WORK_STATES, WorkState};
use zcode_pet_core::user_assets::{AnimRefs, AssetSource, AssetsInventory, referenced_anim_names};

use crate::services::user_assets::UserAssets;

/// 设置窗标题（与 Electron 版 `new BrowserWindow({ title })` 一致）。
pub const SETTINGS_TITLE: &str = "ZCode 桌宠 · 设置";
/// 自检截图等待时长：打开设置窗后等这么久再抓图（原 `setTimeout(..., 900)`）。
pub const SHOT_DELAY_MS: u64 = 900;

/// 设置窗的 viewport id（deferred 回调里查状态与 `request_repaint_of` 共用一处）。
pub fn viewport_id() -> ViewportId {
    ViewportId::from_hash_of("settings")
}

/// 设置窗的窗口规格：约 700×540、最小 620×500、普通可聚焦窗。
pub fn viewport_builder() -> ViewportBuilder {
    ViewportBuilder::default()
        .with_title(SETTINGS_TITLE)
        .with_inner_size([700.0, 540.0])
        .with_min_inner_size([620.0, 500.0])
        .with_active(true)
}

// ---------- 调色板（与原 settings.html 的 CSS 变量同值） ----------

const COLOR_BG: Color32 = Color32::from_rgb(0xf5, 0xf6, 0xfb);
const COLOR_CARD: Color32 = Color32::WHITE;
const COLOR_LINE: Color32 = Color32::from_rgb(0xec, 0xec, 0xf4);
const COLOR_TEXT: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x4a);
const COLOR_DIM: Color32 = Color32::from_rgb(0x8a, 0x8a, 0x9a);
const COLOR_ACCENT: Color32 = Color32::from_rgb(0x7c, 0x6c, 0xf0);
const COLOR_ACCENT_DEEP: Color32 = Color32::from_rgb(0x6a, 0x55, 0xe8);
const COLOR_OK: Color32 = Color32::from_rgb(0x2e, 0x9e, 0x5b);
const COLOR_ERR: Color32 = Color32::from_rgb(0xd1, 0x56, 0x56);
const COLOR_DIRTY: Color32 = Color32::from_rgb(0xb8, 0x7a, 0x1a);
const COLOR_NAV_BG: Color32 = Color32::from_rgb(0x8e, 0x7b, 0xf5);

// ---------- 分区 ----------

/// 左侧导航的 6 个分区。`id()` 即 `ZCODE_PET_SETTINGS_PANE` 的取值（原 HTML 的 data-pane）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPane {
    Appearance,
    Assets,
    Physics,
    Weights,
    Texts,
    ZCode,
}

impl SettingsPane {
    pub const ALL: [SettingsPane; 6] = [
        Self::Appearance,
        Self::Assets,
        Self::Physics,
        Self::Weights,
        Self::Texts,
        Self::ZCode,
    ];

    #[allow(dead_code)] // 与 from_id 互逆；ZCODE_PET_SETTINGS_PANE 的取值即此 id（单测钉契约）
    pub fn id(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Assets => "assets",
            Self::Physics => "physics",
            Self::Weights => "weights",
            Self::Texts => "texts",
            Self::ZCode => "zcode",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Appearance => "尺寸与位置",
            Self::Assets => "动画与形象",
            Self::Physics => "抛掷手感",
            Self::Weights => "空闲动作权重",
            Self::Texts => "状态文案",
            Self::ZCode => "ZCode",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Appearance => "📐",
            Self::Assets => "🎭",
            Self::Physics => "🎯",
            Self::Weights => "🎲",
            Self::Texts => "💬",
            Self::ZCode => "🧩",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim() {
            "appearance" => Some(Self::Appearance),
            "assets" => Some(Self::Assets),
            "physics" => Some(Self::Physics),
            "weights" => Some(Self::Weights),
            "texts" => Some(Self::Texts),
            "zcode" => Some(Self::ZCode),
            _ => None,
        }
    }
}

// ---------- 状态文案 / 确认框 / 操作队列 ----------

/// 状态行配色（对应 `#status.ok/.err/.dirty`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    None,
    Ok,
    Err,
    Dirty,
}

/// 待确认操作（原 `window.confirm` 的模态框）。
#[derive(Debug, Clone, PartialEq)]
pub enum Confirm {
    Reset,
    DeleteAnim {
        source: AssetSource,
        anim: String,
        pack: Option<String>,
        shown: String,
        override_builtin: bool,
    },
    DeletePack {
        name: String,
    },
}

/// 设置窗 UI → 主循环的操作队列。回调里不碰 App 状态，只投递这里。
#[derive(Debug, Clone, PartialEq)]
pub enum SettingsOp {
    /// 表单组装出的白名单 patch（`build_user_config` 的入参）。
    Save(Map<String, Value>),
    Reset,
    Reveal,
    ApplyPack(String),
    ImportAnims,
    ImportPack,
    DeleteAnim {
        source: AssetSource,
        anim: String,
        pack: Option<String>,
        shown: String,
    },
    DeletePack {
        name: String,
    },
    Preview {
        anim: String,
    },
}

/// 开发自检截图状态（`ZCODE_PET_SETTINGS_SHOT` / `ZCODE_PET_SETTINGS_PANE`）。
#[derive(Debug, Clone)]
pub struct SettingsShot {
    pub path: PathBuf,
    pub opened_at: Option<Instant>,
    pub requested: bool,
}

impl SettingsShot {
    pub fn from_env() -> Option<Self> {
        let path = std::env::var("ZCODE_PET_SETTINGS_SHOT")
            .ok()
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from)?;
        Some(Self {
            path,
            opened_at: None,
            requested: false,
        })
    }
}

/// `ZCODE_PET_SETTINGS_PANE=<appearance|assets|physics|weights|texts|zcode>`：打开即切到该分区。
pub fn shot_pane_from_env() -> Option<SettingsPane> {
    std::env::var("ZCODE_PET_SETTINGS_PANE")
        .ok()
        .and_then(|s| SettingsPane::from_id(&s))
}

// ---------- 表单草稿 ----------

/// 设置表单的草稿模型。数值存字符串（对齐原 DOM `<input>` 的 value）：用户能敲出非法内容，
/// 保存时由主逻辑统一校验拒绝——不在渲染层做逐字段校验。
#[derive(Debug, Clone)]
pub struct SettingsDraft {
    pub scale: String,
    pub corner: String,
    pub margin_x: String,
    pub margin_y: String,
    pub persist_position: bool,
    pub token_speed_enabled: bool,
    /// 空闲状态目标帧率（performance.idleFps，10-60；30 = 不降帧）
    pub idle_fps: String,
    pub gravity: String,
    pub restitution: String,
    pub ground_friction: String,
    pub throw_power: String,
    pub ceiling_bounce: bool,
    pub w_idle: String,
    pub w_turn: String,
    pub w_move: String,
    /// 7 档文案草稿，下标 = `WORK_STATES` 顺序（idle/thinking/working/result/waiting/error/done）。
    pub work_texts: [String; 7],
    /// 当前编辑的文案档（保存/恢复默认后的重新回填不跳档，与原实现一致）。
    pub active_state: usize,
    pub zcode_exe: String,
}

impl Default for SettingsDraft {
    fn default() -> Self {
        Self {
            scale: String::new(),
            corner: "bottom-right".into(),
            margin_x: String::new(),
            margin_y: String::new(),
            persist_position: true,
            token_speed_enabled: true,
            idle_fps: String::new(),
            gravity: String::new(),
            restitution: String::new(),
            ground_friction: String::new(),
            throw_power: String::new(),
            ceiling_bounce: true,
            w_idle: String::new(),
            w_turn: String::new(),
            w_move: String::new(),
            work_texts: Default::default(),
            active_state: 0,
            zcode_exe: String::new(),
        }
    }
}

/// 设置窗的全部共享状态。
pub struct SettingsWindow {
    pub open: bool,
    pub pane: SettingsPane,
    pub draft: SettingsDraft,
    pub status: String,
    pub status_kind: StatusKind,
    pub dirty: bool,
    pub inventory: AssetsInventory,
    pub user_file: String,
    pub has_user_file: bool,
    pub confirm: Option<Confirm>,
    pub ops: Vec<SettingsOp>,
    pub shot: Option<SettingsShot>,
    /// 再次触发「打开设置」时置位：主循环下一帧给设置窗发 Focus（窗口已开则只聚焦，不重填）。
    pub focus_requested: bool,
    /// 程序化回填的帧里挡住 widget.changed() 误标 dirty（egui 的 TextEdit 在外部队缓冲
    /// 改写后的同一帧可能报 changed；回填只发生在一帧内，标志用完即清）。
    just_refilled: bool,
}

impl SettingsWindow {
    pub fn new(shot: Option<SettingsShot>, user_file: PathBuf) -> Self {
        Self {
            open: false,
            pane: SettingsPane::Appearance,
            draft: SettingsDraft::default(),
            status: String::new(),
            status_kind: StatusKind::None,
            dirty: false,
            inventory: AssetsInventory::default(),
            user_file: user_file.display().to_string(),
            has_user_file: user_file.exists(),
            confirm: None,
            ops: Vec::new(),
            shot,
            focus_requested: false,
            just_refilled: false,
        }
    }

    /// 打开设置窗：回到首分区、清空状态、回填表单并刷新素材清单（原 openSettings + getSettings）。
    pub fn open(&mut self, cfg: &PetConfig, inventory: AssetsInventory) {
        self.open = true;
        self.pane = SettingsPane::Appearance;
        self.status.clear();
        self.status_kind = StatusKind::None;
        self.confirm = None;
        self.ops.clear();
        self.focus_requested = false;
        self.draft.active_state = 0;
        self.fill_from_config(cfg);
        self.refresh_inventory(inventory);
        if let Some(s) = &mut self.shot {
            s.opened_at = Some(Instant::now());
            s.requested = false;
        }
    }

    /// 配置 → 表单草稿。只换内容，**不动** `pane` 与 `active_state`（保存/恢复默认后不跳档）。
    pub fn fill_from_config(&mut self, cfg: &PetConfig) {
        let d = &mut self.draft;
        d.scale = fmt_num(cfg.pet.scale);
        d.corner = corner_id(cfg.pet.position.corner).to_string();
        d.margin_x = fmt_num(cfg.pet.position.margin_x);
        d.margin_y = fmt_num(cfg.pet.position.margin_y);
        d.persist_position = cfg.pet.persist_position;
        d.token_speed_enabled = cfg.token_speed.enabled;
        d.idle_fps = fmt_num(cfg.performance.idle_fps as f64);
        d.gravity = fmt_num(cfg.physics.gravity);
        d.restitution = fmt_num(cfg.physics.restitution);
        d.ground_friction = fmt_num(cfg.physics.ground_friction);
        d.throw_power = fmt_num(cfg.physics.throw_power);
        d.ceiling_bounce = cfg.physics.ceiling_bounce;
        d.w_idle = fmt_num(cfg.animation_weights.idle);
        d.w_turn = fmt_num(cfg.animation_weights.turn);
        d.w_move = fmt_num(cfg.animation_weights.move_);
        for (i, w) in WORK_STATES.iter().enumerate() {
            d.work_texts[i] = texts_of(cfg, *w).join("\n");
        }
        d.zcode_exe = cfg.zcode_exe.clone();
        self.dirty = false;
        self.just_refilled = true;
        self.has_user_file = Path::new(&self.user_file).exists();
    }

    pub fn refresh_inventory(&mut self, inventory: AssetsInventory) {
        self.inventory = inventory;
    }

    pub fn set_status(&mut self, text: &str, kind: StatusKind) {
        self.status = text.to_string();
        self.status_kind = kind;
    }

    fn mark_dirty(&mut self) {
        if self.dirty {
            return;
        }
        self.dirty = true;
        self.set_status("有未保存的修改", StatusKind::Dirty);
    }

    /// 表单 → 配置 patch（结构与其对应配置段一致；空文案行剔除，空档视为非法让主逻辑拒绝）。
    /// 与原 `collectPatch` 同形：`assetPack` 不在表单里（素材区独占），`animations` 不透传
    /// （由 `build_user_config` 从磁盘现有用户层抄回）。
    pub fn collect_patch(&self) -> Map<String, Value> {
        let d = &self.draft;

        let mut work_texts = Map::new();
        for (i, w) in WORK_STATES.iter().enumerate() {
            let lines: Vec<Value> = non_empty_lines(&d.work_texts[i])
                .into_iter()
                .map(Value::String)
                .collect();
            work_texts.insert(w.as_str().to_string(), Value::Array(lines));
        }

        let mut position = Map::new();
        position.insert("corner".into(), Value::String(d.corner.clone()));
        position.insert("marginX".into(), num_value(&d.margin_x));
        position.insert("marginY".into(), num_value(&d.margin_y));

        let mut pet = Map::new();
        pet.insert("scale".into(), num_value(&d.scale));
        pet.insert("position".into(), Value::Object(position));
        pet.insert("persistPosition".into(), Value::Bool(d.persist_position));

        let mut physics = Map::new();
        physics.insert("gravity".into(), num_value(&d.gravity));
        physics.insert("restitution".into(), num_value(&d.restitution));
        physics.insert("groundFriction".into(), num_value(&d.ground_friction));
        physics.insert("ceilingBounce".into(), Value::Bool(d.ceiling_bounce));
        physics.insert("throwPower".into(), num_value(&d.throw_power));

        let mut weights = Map::new();
        weights.insert("idle".into(), num_value(&d.w_idle));
        weights.insert("turn".into(), num_value(&d.w_turn));
        weights.insert("move".into(), num_value(&d.w_move));

        let mut token_speed = Map::new();
        token_speed.insert("enabled".into(), Value::Bool(d.token_speed_enabled));

        // idleFps 必须是 JSON 整数（core 校验用 as_u64）；num_value 对整数值天然产整数，
        // 小数/非法串会被 config_field_valid 拒绝（整包取消保存）
        let mut performance = Map::new();
        performance.insert("idleFps".into(), num_value(&d.idle_fps));

        let mut out = Map::new();
        out.insert("pet".into(), Value::Object(pet));
        out.insert("tokenSpeed".into(), Value::Object(token_speed));
        out.insert("performance".into(), Value::Object(performance));
        out.insert("physics".into(), Value::Object(physics));
        out.insert("animationWeights".into(), Value::Object(weights));
        out.insert("workStatusTexts".into(), Value::Object(work_texts));
        out.insert(
            "zcodeExe".into(),
            Value::String(d.zcode_exe.trim().to_string()),
        );
        out
    }
}

// ---------- 清单构造（原 main/index.ts 的 MENU_LABELS + builtinNames） ----------

/// 清单的 label 列：点播目录的中文名 ∪ 功能位动画的中文名。
fn menu_labels() -> HashMap<String, String> {
    let mut m = HashMap::new();
    for a in MENU_ACTIONS {
        m.insert(a.anim.to_string(), a.label.to_string());
    }
    for anim in [
        "idle",
        "working",
        "waiting",
        "fail",
        "throw-loop",
        "move-left",
        "move-right",
    ] {
        if let Some(l) = functional_anim_label(anim) {
            m.insert(anim.to_string(), l.to_string());
        }
    }
    m
}

/// 当前配置实际引用到的全部动画名（∪ 点播目录）——「内置」清单的定义来源，
/// 不扫 assets/webm 全目录（原实现口径，见 core::user_assets::referenced_anim_names）。
pub fn build_inventory(assets: &UserAssets, cfg: &PetConfig) -> AssetsInventory {
    let e = &cfg.animations.events;
    let events = vec![
        e.idle.clone(),
        e.thinking.clone(),
        e.working.clone(),
        e.result.clone(),
        e.waiting.clone(),
        e.error.clone(),
        e.done.clone(),
    ];
    let refs = AnimRefs {
        idle: &cfg.animations.idle,
        turn: &cfg.animations.turn,
        drag: &cfg.animations.drag,
        move_left: &cfg.animations.move_left,
        move_right: &cfg.animations.move_right,
        click_responses: &cfg.animations.click_responses,
        random_actions: &cfg.animations.random_actions,
        no_mirror: &cfg.animations.no_mirror,
        events: &events,
    };
    let extras: Vec<String> = MENU_ACTIONS.iter().map(|a| a.anim.to_string()).collect();
    let builtin_names = referenced_anim_names(&refs, &extras);
    assets.inventory(&cfg.asset_pack, &menu_labels(), &builtin_names)
}

// ---------- 数值 / 文案工具 ----------

/// 数字 → 表单字符串（100 → "100"，0.78 → "0.78"；对齐 JS `String(number)` 的常见形态）。
pub fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// 表单字符串 → JSON 数值。对齐 JS `Number(input.value)` 的关键语义：
/// 空串按 0（`Number('') === 0`），解析失败按 NaN → JSON 里会是 null（让校验拒绝），
/// 非有限值同样 null。
fn num_value(s: &str) -> Value {
    let t = s.trim();
    if t.is_empty() {
        return json!(0);
    }
    match t.parse::<f64>() {
        Ok(v) if v.is_finite() => {
            if v.fract() == 0.0 && v.abs() < 9e15 {
                json!(v as i64)
            } else {
                serde_json::Number::from_f64(v)
                    .map(Value::Number)
                    .unwrap_or(Value::Null)
            }
        }
        _ => Value::Null,
    }
}

/// 文案拆行：去首尾空白、剔空行（收集与句数徽标同一口径）。
fn non_empty_lines(v: &str) -> Vec<String> {
    v.split('\n')
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(|l| l.to_string())
        .collect()
}

fn texts_of(cfg: &PetConfig, s: WorkState) -> &[String] {
    match s {
        WorkState::Idle => &cfg.work_status_texts.idle,
        WorkState::Thinking => &cfg.work_status_texts.thinking,
        WorkState::Working => &cfg.work_status_texts.working,
        WorkState::Result => &cfg.work_status_texts.result,
        WorkState::Waiting => &cfg.work_status_texts.waiting,
        WorkState::Error => &cfg.work_status_texts.error,
        WorkState::Done => &cfg.work_status_texts.done,
    }
}

fn state_label(s: WorkState) -> &'static str {
    match s {
        WorkState::Idle => "空闲",
        WorkState::Thinking => "思考中",
        WorkState::Working => "干活中",
        WorkState::Result => "整理结果",
        WorkState::Waiting => "等待批准",
        WorkState::Error => "出错",
        WorkState::Done => "完成",
    }
}

const CORNER_OPTIONS: [(&str, &str); 4] = [
    ("bottom-right", "右下"),
    ("bottom-left", "左下"),
    ("top-right", "右上"),
    ("top-left", "左上"),
];

fn corner_id(c: Corner) -> &'static str {
    match c {
        Corner::TopLeft => "top-left",
        Corner::TopRight => "top-right",
        Corner::BottomLeft => "bottom-left",
        Corner::BottomRight => "bottom-right",
    }
}

fn corner_label(id: &str) -> &'static str {
    CORNER_OPTIONS
        .iter()
        .find(|(k, _)| *k == id)
        .map(|(_, l)| *l)
        .unwrap_or("右下")
}

/// 权重三档（用于占比条）：任一非法或负数 → 整体回落 62/10/8（原 `updateWeightBar` 口径）。
fn parse_weights(idle: &str, turn: &str, mv: &str) -> (f64, f64, f64) {
    let parse = |s: &str| -> Option<f64> {
        let v: f64 = s.trim().parse().ok()?;
        (v.is_finite() && v >= 0.0).then_some(v)
    };
    match (parse(idle), parse(turn), parse(mv)) {
        (Some(i), Some(t), Some(m)) => (i, t, m),
        _ => (62.0, 10.0, 8.0),
    }
}

fn source_label(s: AssetSource) -> &'static str {
    match s {
        AssetSource::Builtin => "内置",
        AssetSource::Loose => "散装",
        AssetSource::Pack => "套件",
    }
}

fn badge_color(s: AssetSource) -> Color32 {
    match s {
        AssetSource::Builtin => COLOR_DIM,
        AssetSource::Loose => Color32::from_rgb(0x2e, 0x7a, 0x9e),
        AssetSource::Pack => COLOR_ACCENT_DEEP,
    }
}

// ---------- egui 渲染 ----------

/// 一帧里只要有任何输入改动且本帧不是回填帧，就标 dirty。
fn note_changed(state: &mut SettingsWindow, allow_dirty: bool, changed: bool) {
    if changed && allow_dirty {
        state.mark_dirty();
    }
}

fn section<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::NONE
        .fill(COLOR_CARD)
        .stroke(Stroke::new(1.0, COLOR_LINE))
        .corner_radius(14.0)
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, add)
        .inner
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(14.0).strong().color(COLOR_TEXT));
    ui.add_space(8.0);
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(COLOR_DIM));
}

/// 数值行：中文标签 + TextEdit + 可选单位/提示。返回是否有改动。
fn num_row(ui: &mut egui::Ui, label: &str, value: &mut String, width: f32, tail: Option<&str>) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(13.0).strong());
        changed = ui
            .add(egui::TextEdit::singleline(value).desired_width(width))
            .changed();
        if let Some(t) = tail {
            ui.label(RichText::new(t).size(11.5).color(COLOR_DIM));
        }
    });
    changed
}

/// 渲染整个设置窗（deferred viewport 回调里调用）。
pub fn draw(ui: &mut egui::Ui, state: &mut SettingsWindow) {
    let ctx = ui.ctx().clone();

    // 用户关窗（X）：停掉本 viewport（下一帧主循环不再 show → egui 移除窗口）。
    if ui.input(|i| i.viewport().close_requested()) {
        state.open = false;
        ctx.request_repaint_of(ViewportId::ROOT);
        return;
    }

    let allow_dirty = !state.just_refilled;
    state.just_refilled = false;

    // 浅色主题只作用于设置 viewport 的 Ui 树（桌宠根窗不使用标准控件，互不干扰）。
    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = COLOR_BG;
    visuals.window_fill = COLOR_CARD;
    visuals.override_text_color = Some(COLOR_TEXT);
    // 输入框给一点底色与描边：纯白卡片上白底无边框的 TextEdit 看起来像纯文本
    visuals.extreme_bg_color = Color32::from_rgb(0xf4, 0xf4, 0xfa);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0xdc, 0xdd, 0xe8));
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, COLOR_ACCENT);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, COLOR_ACCENT_DEEP);
    *ui.visuals_mut() = visuals;

    // 左侧品牌导航
    egui::Panel::left("settings-nav")
        .exact_size(188.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            egui::Frame::NONE
                .fill(COLOR_NAV_BG)
                .inner_margin(Margin::symmetric(12, 14)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(40.0, 40.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(rect, 13.0, Color32::from_rgba_unmultiplied(255, 255, 255, 235));
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "🧹",
                    FontId::proportional(20.0),
                    COLOR_ACCENT_DEEP,
                );
                ui.vertical(|ui| {
                    ui.add_space(1.0);
                    ui.label(RichText::new("ZCode 桌宠").size(17.0).color(Color32::WHITE));
                    ui.label(
                        RichText::new("设置")
                            .size(11.0)
                            .color(Color32::from_white_alpha(200)),
                    );
                });
            });
            ui.add_space(10.0);
            for pane in SettingsPane::ALL {
                let active = state.pane == pane;
                let text = RichText::new(format!("{}  {}", pane.icon(), pane.label()))
                    .size(13.0)
                    .color(if active {
                        COLOR_ACCENT_DEEP
                    } else {
                        Color32::from_white_alpha(220)
                    });
                let btn = egui::Button::new(text)
                    .fill(if active {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 240)
                    } else {
                        Color32::TRANSPARENT
                    })
                    .stroke(Stroke::NONE)
                    .corner_radius(10.0)
                    .min_size(Vec2::new(ui.available_width(), 32.0));
                if ui.add(btn).clicked() {
                    state.pane = pane;
                }
                ui.add_space(2.0);
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                let btn = egui::Button::new(
                    RichText::new("📂 打开配置文件夹")
                        .size(12.0)
                        .color(Color32::WHITE),
                )
                .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 40))
                .stroke(Stroke::NONE)
                .corner_radius(8.0)
                .min_size(Vec2::new(ui.available_width(), 28.0));
                if ui.add(btn).clicked() {
                    state.ops.push(SettingsOp::Reveal);
                }
            });
        });

    // 主区：底部操作栏 + 分区内容
    egui::CentralPanel::default()
        .frame(
            egui::Frame::NONE
                .fill(COLOR_BG)
                .inner_margin(Margin::symmetric(14, 12)),
        )
        .show(ui, |ui| {
            egui::Panel::bottom("settings-footer")
                .exact_size(42.0)
                .show_separator_line(false)
                .frame(egui::Frame::NONE.fill(COLOR_BG))
                .show(ui, |ui| {
                    draw_footer(ui, state);
                });
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| match state.pane {
                    SettingsPane::Appearance => draw_appearance(ui, state, allow_dirty),
                    SettingsPane::Assets => draw_assets(ui, state),
                    SettingsPane::Physics => draw_physics(ui, state, allow_dirty),
                    SettingsPane::Weights => draw_weights(ui, state, allow_dirty),
                    SettingsPane::Texts => draw_texts(ui, state, allow_dirty),
                    SettingsPane::ZCode => draw_zcode(ui, state, allow_dirty),
                });
        });

    draw_confirm(&ctx, state);
    // 操作队列里有东西 → 叫醒主循环排水（点击发生在设置窗，根窗口不一定会自己重绘）
    if !state.ops.is_empty() {
        ctx.request_repaint_of(ViewportId::ROOT);
    }
    maybe_shoot(&ctx, state);
}

fn draw_footer(ui: &mut egui::Ui, state: &mut SettingsWindow) {
    ui.horizontal(|ui| {
        let save = egui::Button::new(RichText::new("保存").color(Color32::WHITE))
            .fill(COLOR_ACCENT)
            .stroke(Stroke::NONE)
            .corner_radius(8.0)
            .min_size(Vec2::new(76.0, 30.0));
        if ui.add(save).clicked() {
            let patch = state.collect_patch();
            state.ops.push(SettingsOp::Save(patch));
        }
        let reset = egui::Button::new(RichText::new("恢复默认…").color(COLOR_ERR))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0, Color32::from_rgb(0xd0, 0xd0, 0xdc)))
            .corner_radius(8.0)
            .min_size(Vec2::new(96.0, 30.0));
        if ui.add(reset).clicked() {
            state.confirm = Some(Confirm::Reset);
        }
        ui.add_space(8.0);
        if !state.status.is_empty() {
            let color = match state.status_kind {
                StatusKind::Ok => COLOR_OK,
                StatusKind::Err => COLOR_ERR,
                StatusKind::Dirty => COLOR_DIRTY,
                StatusKind::None => COLOR_DIM,
            };
            ui.label(RichText::new(&state.status).size(12.0).color(color));
        }
    });
}

// ---- 分区 1：尺寸与位置 ----

fn draw_appearance(ui: &mut egui::Ui, state: &mut SettingsWindow, allow_dirty: bool) {
    section(ui, |ui| {
        heading(ui, "📐 尺寸与位置");
        ui.horizontal(|ui| {
            ui.label(RichText::new("缩放").size(13.0).strong());
            let mut v: f64 = state.draft.scale.trim().parse().unwrap_or(100.0);
            if ui
                .add(egui::Slider::new(&mut v, 25.0..=400.0).step_by(5.0))
                .changed()
            {
                state.draft.scale = fmt_num(v);
                note_changed(state, allow_dirty, true);
            }
            let r = ui.add(egui::TextEdit::singleline(&mut state.draft.scale).desired_width(64.0));
            note_changed(state, allow_dirty, r.changed());
            ui.label("%");
        });
        hint(ui, "25% ~ 400%，100% = 原尺寸，保存即生效");
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("初始角落").size(13.0).strong());
            let mut changed_corner = false;
            egui::ComboBox::from_id_salt("corner")
                .selected_text(corner_label(&state.draft.corner))
                .show_ui(ui, |ui| {
                    for (id, label) in CORNER_OPTIONS {
                        if ui
                            .selectable_value(&mut state.draft.corner, id.to_string(), label)
                            .changed()
                        {
                            changed_corner = true;
                        }
                    }
                });
            note_changed(state, allow_dirty, changed_corner);
            ui.label(RichText::new("边距 X / Y").size(13.0).strong());
            let r1 = ui.add(egui::TextEdit::singleline(&mut state.draft.margin_x).desired_width(56.0));
            note_changed(state, allow_dirty, r1.changed());
            let r2 = ui.add(egui::TextEdit::singleline(&mut state.draft.margin_y).desired_width(56.0));
            note_changed(state, allow_dirty, r2.changed());
        });
        ui.add_space(4.0);
        let r = ui.checkbox(
            &mut state.draft.persist_position,
            "记住位置（停稳后保存，重启回原地）",
        );
        note_changed(state, allow_dirty, r.changed());
        let r = ui.checkbox(
            &mut state.draft.token_speed_enabled,
            "显示 tokens 速度（工作时脚下 ⚡ 角标）",
        );
        note_changed(state, allow_dirty, r.changed());
        hint(ui, "速度取自 ZCode 自己记录的模型用量（只读，桌宠不写入任何数据）；收工时定格为本轮总量与均值。");
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("空闲帧率").size(13.0).strong());
            let mut v: f64 = state.draft.idle_fps.trim().parse().unwrap_or(24.0);
            if ui
                .add(egui::Slider::new(&mut v, 10.0..=60.0).step_by(1.0))
                .changed()
            {
                state.draft.idle_fps = fmt_num(v);
                note_changed(state, allow_dirty, true);
            }
            let r = ui.add(egui::TextEdit::singleline(&mut state.draft.idle_fps).desired_width(64.0));
            note_changed(state, allow_dirty, r.changed());
            ui.label("fps");
        });
        hint(ui, "纯空闲循环降到此帧率省电省 CPU（默认 24，肉眼基本无感）；写 30 = 不降帧。搬砖/气泡/菜单/拖拽时始终 30fps，隐藏或锁屏时整体暂停。");
    });
}

// ---- 分区 2：动画与形象（素材管理，全部立即生效） ----

fn draw_assets(ui: &mut egui::Ui, state: &mut SettingsWindow) {
    section(ui, |ui| {
        heading(ui, "🎭 动画与形象");
        let current = state.inventory.active_pack.clone();
        let packs = state.inventory.packs.clone();
        let dangling = !current.is_empty() && !packs.iter().any(|p| p.name == current);

        ui.horizontal(|ui| {
            ui.label(RichText::new("当前形象").size(13.0).strong());
            let selected = if current.is_empty() {
                "内置（GLM 女仆）".to_string()
            } else if dangling {
                format!("{current}（目录不存在）")
            } else {
                current.clone()
            };
            let mut next: Option<String> = None;
            egui::ComboBox::from_id_salt("asset-pack")
                .selected_text(selected)
                .width(190.0)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(current.is_empty(), "内置（GLM 女仆）").clicked() {
                        next = Some(String::new());
                    }
                    for p in &packs {
                        if ui
                            .selectable_label(current == p.name, format!("{}（{} 个动作）", p.name, p.count))
                            .clicked()
                        {
                            next = Some(p.name.clone());
                        }
                    }
                    if dangling
                        && ui
                            .selectable_label(true, format!("{current}（目录不存在）"))
                            .clicked()
                    {
                        next = Some(current.clone());
                    }
                });
            if let Some(n) = next
                && n != current
            {
                state.ops.push(SettingsOp::ApplyPack(n));
            }
            if ui.button("导入形象套件…").clicked() {
                state.ops.push(SettingsOp::ImportPack);
            }
            let del = egui::Button::new(RichText::new("删除套件").color(COLOR_ERR));
            if ui.add(del).clicked() {
                if current.is_empty() {
                    state.set_status("当前是内置形象；选择一个套件后再删除", StatusKind::Err);
                } else {
                    state.confirm = Some(Confirm::DeletePack { name: current.clone() });
                }
            }
        });
        hint(ui, "套件 = 整套 webm，同名覆盖内置，导入即启用；切回「内置」即还原。本区操作立即生效，不经底部「保存」。");
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            hint(ui, "动作清单（内置 ∪ 用户素材，同名条目显示实际生效来源）");
            if ui.button("导入动画…").clicked() {
                state.ops.push(SettingsOp::ImportAnims);
            }
        });
        ui.add_space(6.0);
        draw_asset_grid(ui, state);
    });
}

fn draw_asset_grid(ui: &mut egui::Ui, state: &mut SettingsWindow) {
    let items = state.inventory.items.clone();
    let current_pack = state.inventory.active_pack.clone();
    let mut pending: Option<SettingsOp> = None;
    let mut confirm: Option<Confirm> = None;

    // 固定双列：每列宽度按可用宽度均分并夹死。不能用 `Grid`——它会按内容自然宽度撑开，
    // 长中文名 + 按钮更容易把右列挤出窗口（实测 700px 窗口就溢出裁切）。
    let spacing = 10.0;
    let col_w = ((ui.available_width() - spacing) / 2.0).floor().max(180.0);
    for row in items.chunks(2) {
        ui.horizontal_top(|ui| {
            for item in row {
                ui.allocate_ui_with_layout(
                    Vec2::new(col_w, 0.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(col_w);
                        draw_asset_card(ui, item, &current_pack, &mut pending, &mut confirm);
                    },
                );
                ui.add_space(spacing);
            }
        });
        ui.add_space(spacing);
    }

    if let Some(op) = pending {
        state.ops.push(op);
    }
    if let Some(c) = confirm {
        state.confirm = Some(c);
    }
}

fn draw_asset_card(
    ui: &mut egui::Ui,
    item: &zcode_pet_core::user_assets::AssetItem,
    current_pack: &str,
    pending: &mut Option<SettingsOp>,
    confirm: &mut Option<Confirm>,
) {
    let shown = item.label.clone().unwrap_or_else(|| item.anim.clone());
    let card_w = ui.available_width().max(160.0);
    egui::Frame::NONE
        .fill(COLOR_CARD)
        .stroke(Stroke::new(1.0, COLOR_LINE))
        .corner_radius(10.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_max_width(card_w - 22.0);
            ui.add(
                egui::Label::new(RichText::new(&shown).size(12.5).strong()).truncate(),
            );
            if let Some(lbl) = &item.label
                && lbl != &item.anim
            {
                ui.add(
                    egui::Label::new(RichText::new(&item.anim).size(10.5).color(COLOR_DIM))
                        .truncate(),
                );
            }
            ui.horizontal(|ui| {
                let badge = format!(
                    "{}{}",
                    source_label(item.source),
                    if item.r#override { "·替换" } else { "" }
                );
                ui.label(RichText::new(badge).size(10.5).color(badge_color(item.source)));
                if ui.small_button("▶ 预览").clicked() {
                    *pending = Some(SettingsOp::Preview {
                        anim: item.anim.clone(),
                    });
                }
                if item.source != AssetSource::Builtin {
                    let del = egui::Button::new(
                        RichText::new("删除").size(11.0).color(COLOR_ERR),
                    )
                    .small();
                    if ui.add(del).clicked() {
                        *confirm = Some(Confirm::DeleteAnim {
                            source: item.source,
                            anim: item.anim.clone(),
                            pack: if item.source == AssetSource::Pack {
                                Some(current_pack.to_string())
                            } else {
                                None
                            },
                            shown: shown.clone(),
                            override_builtin: item.r#override,
                        });
                    }
                }
            });
        });
}

// ---- 分区 3：拖拽抛掷手感 ----

fn draw_physics(ui: &mut egui::Ui, state: &mut SettingsWindow, allow_dirty: bool) {
    section(ui, |ui| {
        heading(ui, "🎯 拖拽抛掷手感");
        let mut changed = false;
        changed |= num_row(ui, "重力", &mut state.draft.gravity, 96.0, Some("px/s²，越大落地越快"));
        changed |= num_row(ui, "反弹系数", &mut state.draft.restitution, 96.0, Some("0 ~ 1"));
        changed |= num_row(ui, "地面摩擦", &mut state.draft.ground_friction, 96.0, None);
        changed |= num_row(ui, "甩出力度", &mut state.draft.throw_power, 96.0, None);
        changed |= ui
            .checkbox(&mut state.draft.ceiling_bounce, "顶边反弹（关掉 = 顶到屏幕上沿贴住）")
            .changed();
        note_changed(state, allow_dirty, changed);
    });
}

// ---- 分区 4：空闲动作权重 ----

fn draw_weights(ui: &mut egui::Ui, state: &mut SettingsWindow, allow_dirty: bool) {
    section(ui, |ui| {
        heading(ui, "🎲 空闲动作权重");
        let mut changed = false;
        {
            let d = &mut state.draft;
            for (label, value) in [
                ("待机", &mut d.w_idle),
                ("转身", &mut d.w_turn),
                ("走两步", &mut d.w_move),
            ] {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(label).size(13.0).strong());
                    if ui
                        .add(egui::TextEdit::singleline(value).desired_width(72.0))
                        .changed()
                    {
                        changed = true;
                    }
                });
            }
        }
        note_changed(state, allow_dirty, changed);

        let (idle, turn, mv) = parse_weights(
            &state.draft.w_idle,
            &state.draft.w_turn,
            &state.draft.w_move,
        );
        let action = (100.0 - idle - turn - mv).max(0.0);
        let total = (idle + turn + mv + action).max(1.0);

        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 14.0), egui::Sense::hover());
        let mut x = rect.min.x;
        let segs: [(f64, Color32); 4] = [
            (idle, Color32::from_rgb(0x8e, 0x7b, 0xf5)),
            (turn, Color32::from_rgb(0x6f, 0xbf, 0xd4)),
            (mv, Color32::from_rgb(0xf0, 0xa6, 0xc8)),
            (action, Color32::from_rgb(0xd6, 0xd6, 0xe6)),
        ];
        for (v, color) in segs {
            let w = rect.width() * (v / total) as f32;
            if w > 0.0 {
                let r = egui::Rect::from_min_size(egui::pos2(x, rect.min.y), Vec2::new(w, rect.height()));
                ui.painter().rect_filled(r, 4.0, color);
                x += w;
            }
        }
        ui.label(
            RichText::new(format!(
                "待机 {}% · 转身 {}% · 走两步 {}% · 小动作 {}%",
                fmt_num(idle),
                fmt_num(turn),
                fmt_num(mv),
                fmt_num(action)
            ))
            .size(11.5)
            .color(COLOR_DIM),
        );
        hint(ui, "三项之和不足 100 的部分归「随机小动作」。");
    });
}

// ---- 分区 5：状态文案（主从布局：档位列表 + 共享编辑框） ----

fn draw_texts(ui: &mut egui::Ui, state: &mut SettingsWindow, allow_dirty: bool) {
    section(ui, |ui| {
        heading(ui, "💬 状态文案");
        hint(ui, "每行一句随机抽；{tool} / {error} 为占位符");
        ui.add_space(6.0);
        let mut changed = false;
        // 主从两栏都用固定宽度分配：横向布局里直接调用 `available_width()` 会把
        // 左栏按钮撑到整行宽，把右栏编辑框顶出窗口（实测会裁在窗口右缘外）。
        let total_w = ui.available_width();
        let left_w = 185.0;
        let right_w = (total_w - left_w - 12.0).max(180.0);
        ui.horizontal_top(|ui| {
            // 左列：7 档列表（句数徽标；空档标「空」，保存会被主逻辑拒）。
            ui.allocate_ui_with_layout(
                Vec2::new(left_w, 0.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_width(left_w);
                    let mut clicked: Option<usize> = None;
                    for (i, w) in WORK_STATES.iter().enumerate() {
                        let active = state.draft.active_state == i;
                        let count = non_empty_lines(&state.draft.work_texts[i]).len();
                        let count_text = if count > 0 {
                            format!("{count} 句")
                        } else {
                            "空".to_string()
                        };
                        let text = if active {
                            RichText::new(format!("{}   {}", state_label(*w), count_text))
                                .color(COLOR_ACCENT_DEEP)
                        } else {
                            RichText::new(format!("{}   {}", state_label(*w), count_text))
                        };
                        let btn = egui::Button::new(text)
                            .fill(if active {
                                Color32::from_rgb(0xee, 0xea, 0xff)
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(Stroke::NONE)
                            .corner_radius(8.0)
                            .min_size(Vec2::new(left_w, 30.0));
                        if ui.add(btn).clicked() {
                            clicked = Some(i);
                        }
                    }
                    if let Some(i) = clicked {
                        state.draft.active_state = i;
                    }
                },
            );
            ui.add_space(12.0);
            // 右：当前档共享编辑框（草稿全量保存，切档只换显示）。
            ui.allocate_ui_with_layout(
                Vec2::new(right_w, 0.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_width(right_w);
                    let idx = state.draft.active_state.min(WORK_STATES.len() - 1);
                    ui.label(RichText::new(state_label(WORK_STATES[idx])).size(13.0).strong());
                    let r = ui.add(
                        egui::TextEdit::multiline(&mut state.draft.work_texts[idx])
                            .desired_rows(14)
                            .desired_width(right_w)
                            .font(egui::TextStyle::Monospace),
                    );
                    changed = r.changed();
                },
            );
        });
        note_changed(state, allow_dirty, changed);
    });
}

// ---- 分区 6：ZCode ----

fn draw_zcode(ui: &mut egui::Ui, state: &mut SettingsWindow, allow_dirty: bool) {
    section(ui, |ui| {
        heading(ui, "🧩 ZCode");
        ui.horizontal(|ui| {
            ui.label(RichText::new("主程序路径").size(13.0).strong());
            let r = ui.add(
                egui::TextEdit::singleline(&mut state.draft.zcode_exe)
                    .hint_text("留空 = 自动探测")
                    .desired_width(320.0),
            );
            note_changed(state, allow_dirty, r.changed());
        });
        hint(ui, "托盘「打开 ZCode」用它；路径无效时该项自动禁用。");
        ui.add_space(8.0);
        let meta = format!(
            "配置文件：{}{}\n动画池（animations 段）在配置文件里手改，保存设置不会动它；\n用户素材在「动画与形象」分区管理（导入/删除/换形象），保存设置不会动它。",
            state.user_file,
            if state.has_user_file {
                ""
            } else {
                "（尚未创建，保存后生成）"
            }
        );
        ui.label(RichText::new(meta).size(11.5).color(COLOR_DIM));
    });
}

// ---- 模态：确认框 ----

fn draw_confirm(ctx: &Context, state: &mut SettingsWindow) {
    let Some(confirm) = state.confirm.clone() else {
        return;
    };
    let (msg, confirm_label) = match &confirm {
        Confirm::Reset => (
            "恢复默认将删除用户层配置文件（config.jsonc，含手改的动画池等高级字段）。确定？".to_string(),
            "确定",
        ),
        Confirm::DeleteAnim {
            shown,
            override_builtin,
            ..
        } => {
            let extra = if *override_builtin {
                "同名内置动作会恢复生效。"
            } else {
                ""
            };
            (format!("删除动画「{shown}」的用户素材？{extra}"), "删除")
        }
        Confirm::DeletePack { name } => (
            format!("删除套件「{name}」的全部素材？删除后回落内置形象。"),
            "删除套件",
        ),
    };
    let mut accept = false;
    let mut cancel = false;
    egui::Window::new("确认")
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width(380.0);
            ui.label(msg);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button(confirm_label).clicked() {
                    accept = true;
                }
                if ui.button("取消").clicked() {
                    cancel = true;
                }
            });
        });
    if accept {
        state.confirm = None;
        match confirm {
            Confirm::Reset => state.ops.push(SettingsOp::Reset),
            Confirm::DeleteAnim {
                source,
                anim,
                pack,
                shown,
                ..
            } => state.ops.push(SettingsOp::DeleteAnim {
                source,
                anim,
                pack,
                shown,
            }),
            Confirm::DeletePack { name } => state.ops.push(SettingsOp::DeletePack { name }),
        }
    } else if cancel {
        state.confirm = None;
    }
}

// ---- 自检截图（ZCODE_PET_SETTINGS_SHOT） ----

fn maybe_shoot(ctx: &Context, state: &mut SettingsWindow) {
    let Some(shot) = &mut state.shot else {
        return;
    };
    let Some(opened) = shot.opened_at else {
        return;
    };
    if shot.requested {
        return;
    }
    let elapsed = opened.elapsed();
    if elapsed < Duration::from_millis(SHOT_DELAY_MS) {
        // deferred viewport 不一定会自己再刷帧：主动预约一次重绘到点再抓。
        let left = Duration::from_millis(SHOT_DELAY_MS).saturating_sub(elapsed);
        ctx.request_repaint_after(left.min(Duration::from_millis(100)));
        return;
    }
    shot.requested = true;
    let path = shot.path.clone();
    // 当前 viewport id = 设置窗（deferred 回调内 ctx.viewport_id()）：截图抓的是设置窗自身。
    ctx.request_screenshot(move |img| {
        if let Err(e) = crate::app::save_png(&path, &img) {
            eprintln!("[zcode-pet] 设置页截图写盘失败：{e}");
        }
        println!("[zcode-pet] 设置页截图已保存：{}", path.display());
        std::process::exit(0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use zcode_pet_core::config::{assert_complete_config, build_user_config, parse_jsonc_text};

    fn default_file() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("assets")
            .join("config.default.jsonc")
    }

    fn load_default_cfg() -> PetConfig {
        let src = std::fs::read_to_string(default_file()).expect("读 config.default.jsonc 失败");
        let raw = parse_jsonc_text(&src).expect("默认文件必须是合法 JSONC");
        assert_complete_config(&raw).expect("默认文件必须完整合法")
    }

    #[test]
    fn 默认配置回填再收集能通过白名单校验() {
        let cfg = load_default_cfg();
        let mut w = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"));
        w.fill_from_config(&cfg);
        let patch = w.collect_patch();
        let next = build_user_config(Some(&patch), None).expect("默认配置的 patch 必须合法");
        assert_eq!(next.len(), 7, "表单管理字段：pet/tokenSpeed/performance/physics/animationWeights/workStatusTexts/zcodeExe");
        assert!(next.contains_key("pet"));
        assert!(next.contains_key("performance"));
        assert!(next.contains_key("workStatusTexts"));
        assert!(!next.contains_key("animations"), "animations 由主逻辑从磁盘透传，不在 patch 里");
        assert!(!next.contains_key("assetPack"), "assetPack 由素材区独占管理");
    }

    #[test]
    fn 空文案段落被拒_剔除空行后计句数() {
        let cfg = load_default_cfg();
        let mut w = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"));
        w.fill_from_config(&cfg);
        w.draft.work_texts[0] = "  \n \n".into();
        let patch = w.collect_patch();
        assert!(build_user_config(Some(&patch), None).is_none(), "空档必须整体拒绝");

        w.draft.work_texts[0] = " 第一句 \n\n 第二句\n".into();
        let patch = w.collect_patch();
        let next = build_user_config(Some(&patch), None).expect("非空文案合法");
        let arr = next["workStatusTexts"]["idle"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0], "第一句");
        assert_eq!(arr[1], "第二句");
    }

    #[test]
    fn 数值语义对齐_js_number_空串按零_非法按空() {
        assert_eq!(num_value(""), json!(0));
        assert_eq!(num_value("  "), json!(0));
        assert_eq!(num_value(" 24 "), json!(24));
        assert_eq!(num_value("0.78"), json!(0.78));
        assert_eq!(num_value("1e3"), json!(1000));
        assert_eq!(num_value("abc"), Value::Null);
        assert_eq!(num_value("NaN"), Value::Null);
    }

    #[test]
    fn 空闲帧率_回填默认24_整数十进制_超范围被拒() {
        let cfg = load_default_cfg();
        assert_eq!(cfg.performance.idle_fps, 24);
        let mut w = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"));
        w.fill_from_config(&cfg);
        // 默认回填 → patch 合法且带 performance 段
        let patch = w.collect_patch();
        let next = build_user_config(Some(&patch), None).expect("默认 idleFps=24 必须合法");
        assert_eq!(next["performance"]["idleFps"], json!(24));
        // 30 = 不降帧，合法
        w.draft.idle_fps = "30".into();
        assert!(build_user_config(Some(&w.collect_patch()), None).is_some());
        // 超范围 / 小数 / 非法：整包拒绝
        w.draft.idle_fps = "9".into();
        assert!(build_user_config(Some(&w.collect_patch()), None).is_none());
        w.draft.idle_fps = "24.5".into();
        assert!(build_user_config(Some(&w.collect_patch()), None).is_none());
        w.draft.idle_fps = "abc".into();
        assert!(build_user_config(Some(&w.collect_patch()), None).is_none());
    }

    #[test]
    fn 非法数值保存被整包拒绝() {
        let cfg = load_default_cfg();
        let mut w = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"));
        w.fill_from_config(&cfg);

        w.draft.scale = "999".into(); // 超出 25..400
        assert!(build_user_config(Some(&w.collect_patch()), None).is_none());

        w.fill_from_config(&cfg);
        w.draft.scale = "abc".into(); // NaN → null
        assert!(build_user_config(Some(&w.collect_patch()), None).is_none());

        w.fill_from_config(&cfg);
        w.draft.restitution = "1.5".into(); // 超出 0..1
        assert!(build_user_config(Some(&w.collect_patch()), None).is_none());
    }

    #[test]
    fn 权重非法输入回落_62_10_8_且_action_截零() {
        assert_eq!(parse_weights("62", "10", "8"), (62.0, 10.0, 8.0));
        assert_eq!(parse_weights("abc", "10", "8"), (62.0, 10.0, 8.0));
        assert_eq!(parse_weights("50", "-1", "8"), (62.0, 10.0, 8.0));
        // 三项和超 100：action 归零（由 draw_weights 的 max(0.0) 保证）
        let (i, t, m) = parse_weights("80", "30", "0");
        assert_eq!((100.0 - i - t - m).max(0.0), 0.0);
    }

    #[test]
    fn 回填保留停留档位与分区() {
        let cfg = load_default_cfg();
        let mut w = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"));
        w.fill_from_config(&cfg);
        w.draft.active_state = 3;
        w.pane = SettingsPane::Texts;
        w.fill_from_config(&cfg);
        assert_eq!(w.draft.active_state, 3, "重新回填不跳档");
        assert_eq!(w.pane, SettingsPane::Texts);
    }

    #[test]
    fn 分区_id_与_shot_环境值互逆() {
        for p in SettingsPane::ALL {
            assert_eq!(SettingsPane::from_id(p.id()), Some(p));
        }
        assert_eq!(SettingsPane::from_id("nope"), None);
        assert_eq!(corner_id(Corner::BottomRight), "bottom-right");
        for (id, _) in CORNER_OPTIONS {
            // corner_label 的 id 集合与 config 校验的合法值同源
            assert!(["top-left", "top-right", "bottom-left", "bottom-right"].contains(&id));
        }
    }
}
