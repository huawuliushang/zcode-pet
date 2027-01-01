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
//! 7 分区（原「ZCode」分区已按用户要求隐藏，仅 `ZCODE_PET_SETTINGS_PANE=zcode` 自检可达）：
//! 尺寸与位置 / 动画与形象 / 拖拽抛掷手感 / 空闲动作权重 / 文案与语音（7 档台词逐行编辑 +
//! 台词→语音关联 + 声音包）/ 启动方式（随 ZCode 启动开关 + 桌面快捷方式）/ 字体（宠物与
//! 设置页分开选）。校验统一走 `core::config`
//! （`build_user_config`），本文件只负责把表单值组装成与配置结构一致的 patch——非法值
//! （NaN/null）原样送进去让主逻辑整体拒绝，绝不落半份配置。
//!
//! 素材区（动画与形象）全是立即生效操作，不走底部「保存」；`assetPack` 由该区独占管理
//! （配置里的 `animations` 等手改字段保存时由主逻辑透传，不会被表单抹掉）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Context, FontId, Margin, RichText, Stroke, Vec2, ViewportBuilder, ViewportId};
use serde_json::{Map, Value, json};

use zcode_pet_core::actions::{MENU_ACTIONS, functional_anim_label};
use zcode_pet_core::config::{PetConfig, Position, VoiceLineBindings};
use zcode_pet_core::displays::{nearest_index, rect_at_point, rect_bottom, rect_right};
use zcode_pet_core::motion::Corner;
use zcode_pet_core::types::{DesktopGeometry, WORK_STATES, WorkState};
use zcode_pet_core::user_assets::{AnimRefs, AssetSource, AssetsInventory, referenced_anim_names};
use zcode_pet_core::voice_pack::DEFAULT_PACK_NAME;

use crate::services::user_assets::UserAssets;
use crate::services::voice::{ActiveBuiltinPack, PoolClip, VoiceInventory};

/// 设置窗标题（与 Electron 版 `new BrowserWindow({ title })` 一致）。
pub const SETTINGS_TITLE: &str = "ZCode 桌宠 · 设置";
/// 自检截图等待时长：打开设置窗后等这么久再抓图（原 `setTimeout(..., 900)`）。
pub const SHOT_DELAY_MS: u64 = 900;

/// 设置窗的 viewport id（deferred 回调里查状态与 `request_repaint_of` 共用一处）。
pub fn viewport_id() -> ViewportId {
    ViewportId::from_hash_of("settings")
}

/// 设置窗内尺寸（DIP）与外框估算尺寸（含标题栏/边框，居中与夹回时用）。
/// 文案与语音合并后一页三块（播报设置 + 声音包 + 台词逐行区），加大到 860×720 DIP
/// 让主区域首屏可见、台词行放得下整句（位置另存 state.json，尺寸一直是这份常量，
/// 加大不影响老用户；4K@200% 的逻辑工作区 ~1920×1056 装得下）。
const SETTINGS_INNER_SIZE: [f32; 2] = [860.0, 720.0];
const SETTINGS_OUTER_SIZE: (f64, f64) = (740.0, 600.0);

/// 设置窗本次打开时的外框左上角（屏幕 DIP，egui points）：
/// - 从未记录（None）→ 主屏工作区居中（不再每次都从左上角冒出来）；
/// - 上次位置仍在某块工作区内 → 原样恢复；
/// - 上次位置已不在任何工作区（拔显示器/换分辨率）→ 夹回最近工作区并尽量整窗可见。
pub fn resolve_window_position(saved: Option<Position>, geo: &DesktopGeometry) -> Position {
    let primary = geo.areas.get(geo.primary_index).or_else(|| geo.areas.first());
    match saved {
        Some(p) if rect_at_point(&geo.areas, p.x, p.y).is_some() => p,
        Some(p) => match nearest_index(&geo.areas, p.x, p.y) {
            Some(i) => {
                let a = geo.areas[i];
                let max_x = (rect_right(&a) - SETTINGS_OUTER_SIZE.0).max(a.x);
                let max_y = (rect_bottom(&a) - SETTINGS_OUTER_SIZE.1).max(a.y);
                Position {
                    x: p.x.clamp(a.x, max_x),
                    y: p.y.clamp(a.y, max_y),
                }
            }
            None => p,
        },
        None => match primary {
            Some(a) => Position {
                x: a.x + ((a.width - SETTINGS_OUTER_SIZE.0) / 2.0).max(0.0),
                y: a.y + ((a.height - SETTINGS_OUTER_SIZE.1) / 2.0).max(0.0),
            },
            None => Position { x: 40.0, y: 40.0 },
        },
    }
}

/// 设置窗的窗口规格：约 700×540、最小 620×500、普通可聚焦窗；`pos` 为外框左上角（DIP）。
pub fn viewport_builder(pos: Option<Position>) -> ViewportBuilder {
    let mut builder = ViewportBuilder::default()
        .with_title(SETTINGS_TITLE)
        .with_inner_size(SETTINGS_INNER_SIZE)
        .with_min_inner_size([620.0, 500.0])
        .with_active(true);
    if let Some(p) = pos {
        builder = builder.with_position(egui::pos2(p.x as f32, p.y as f32));
    }
    builder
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

/// 设置页分区。`id()` 即 `ZCODE_PET_SETTINGS_PANE` 的取值（原 HTML 的 data-pane）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPane {
    Appearance,
    Assets,
    Physics,
    Weights,
    /// 文案与语音（原「状态文案」+「语音播报」两页合并）：7 档台词逐行编辑、台词→语音
    /// 关联、播报设置与声音包，选中哪个状态，台词和它的语音池就一起显示。
    TextsVoice,
    /// 启动方式：随 ZCode 启动（持久化配置）+ 桌面快捷方式（磁盘 .lnk 为真相）两个独立开关。
    Startup,
    /// 已隐藏（不进 `ALL` / 左侧导航）：原「主程序路径」配置页，程序瘦身后不再需要 UI 入口。
    /// 保留枚举与绘制代码，仅 `ZCODE_PET_SETTINGS_PANE=zcode` 截图自检可达；`zcodeExe` 仍可手改 config.jsonc。
    ZCode,
    Fonts,
}

impl SettingsPane {
    /// 左侧导航实际展示的分区（ZCode 已隐藏）。
    pub const ALL: [SettingsPane; 7] = [
        Self::Appearance,
        Self::Assets,
        Self::Physics,
        Self::Weights,
        Self::TextsVoice,
        Self::Startup,
        Self::Fonts,
    ];

    #[allow(dead_code)] // 与 from_id 互逆；ZCODE_PET_SETTINGS_PANE 的取值即此 id（单测钉契约）
    pub fn id(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Assets => "assets",
            Self::Physics => "physics",
            Self::Weights => "weights",
            Self::TextsVoice => "texts-voice",
            Self::Startup => "startup",
            Self::ZCode => "zcode",
            Self::Fonts => "fonts",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Appearance => "尺寸与位置",
            Self::Assets => "动画与形象",
            Self::Physics => "抛掷手感",
            Self::Weights => "空闲动作权重",
            Self::TextsVoice => "文案与语音",
            Self::Startup => "启动方式",
            Self::ZCode => "ZCode",
            Self::Fonts => "字体",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Appearance => "📐",
            Self::Assets => "🎭",
            Self::Physics => "🎯",
            Self::Weights => "🎲",
            // 💬（U+1F4AC，Unicode 6.0）在 egui 自带 NotoEmoji 子集内有字形
            Self::TextsVoice => "💬",
            // 🚀（U+1F680，Emoji 1.0）在 egui 自带 NotoEmoji 子集内有字形
            Self::Startup => "🚀",
            // 🧩（U+1F9E9，Emoji 11）不在 egui 自带 emoji 字体子集里，用 🔌 替代（字形有覆盖）
            Self::ZCode => "🔌",
            // 🔤（U+1F524）在 NotoEmoji 子集内有字形
            Self::Fonts => "🔤",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim() {
            "appearance" => Some(Self::Appearance),
            "assets" => Some(Self::Assets),
            "physics" => Some(Self::Physics),
            "weights" => Some(Self::Weights),
            // 合并前的旧分区名：截图自检等旧入口仍指到合并后的页
            "texts-voice" | "texts" | "voice" => Some(Self::TextsVoice),
            "startup" => Some(Self::Startup),
            "zcode" => Some(Self::ZCode),
            "fonts" => Some(Self::Fonts),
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
    DeleteVoicePack {
        name: String,
    },
    DeleteVoiceClip {
        ty: String,
        file: String,
        label: String,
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
    /// 启动方式：立即写 startup.withZcode 到用户配置（不经底部保存）。
    SetStartupWithZcode(bool),
    /// 启动方式：在桌面创建/重建「ZCode 桌宠」快捷方式。
    CreateDesktopShortcut,
    /// 启动方式：删除桌面快捷方式。
    RemoveDesktopShortcut,
    /// 语音分区「随便听一句」：随机播当前包里一条（无视 enabled 与最小间隔，按已保存音量）。
    VoicePreview,
    /// 语音分区：切换声音包（立即写完整 voice 段；空名 = 内置）。
    VoiceApplyPack(String),
    /// 语音分区：导入声音包（选文件夹，按类型子文件夹组织，导入即启用）。
    VoiceImportPack,
    /// 语音分区：新建空声音包（立即创建并启用）。
    VoiceCreatePack {
        name: String,
    },
    /// 语音分区：删除声音包（若删的是启用包则自动切回内置）。
    VoiceDeletePack {
        name: String,
    },
    /// 「文案与语音」分区：给某句台词从文件添加一条语音（选 mp3 → 拷入当前包该类型
    /// 目录 → 草稿里记下关联，随底部「保存」落盘）。语音只从这个入口加——必须挂在
    /// 台词行上，不存在「光加语音不设台词」。
    VoiceAddClipForLine {
        ty: String,
        line: String,
    },
    /// 语音分区：试听某类型里的一段语音（builtin = 内置包；合并池里两处同名时以
    /// 列表条目的来源为准，处理器对反向路径兜底）。
    VoicePreviewClip {
        ty: String,
        file: String,
        builtin: bool,
    },
    /// 语音分区：删除某类型里的一段语音。
    VoiceDeleteClip {
        ty: String,
        file: String,
        label: String,
    },
    /// 关闭设置窗时记录外框左上角（屏幕 DIP），由主循环写进 state.json。
    SaveWindowPos(Position),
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

/// `ZCODE_PET_SETTINGS_PANE=<appearance|assets|physics|weights|texts-voice|startup|zcode>`：
/// 打开即切到该分区（合并前的旧值 `texts` / `voice` 也认，指到合并后的页）。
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
    /// 台词→语音关联草稿（config `voiceLineBindings` 的镜像）：外层键 = 状态名，
    /// 内层键 = 台词原文、值 = 片段文件名。与台词一起走底部「保存」落盘；collect_patch
    /// 时按当前非空台词行剪枝（改了台词的关联自动失效，避免配置里攒死键）。
    pub voice_bindings: VoiceLineBindings,
    /// 停用的默认台词草稿（config `disabledDefaults.texts` 的镜像）：状态名 → 台词列表。
    /// 默认句只停用不删（可再启用）；与台词一起走底部「保存」。
    pub disabled_texts: BTreeMap<String, Vec<String>>,
    /// 停用的内置语音草稿（config `disabledDefaults.clips` 的镜像）：状态名 → 片段名列表。
    pub disabled_clips: BTreeMap<String, Vec<String>>,
    /// 当前编辑的文案档（保存/恢复默认后的重新回填不跳档，与原实现一致）。
    pub active_state: usize,
    pub zcode_exe: String,
    /// 宠物字体（fonts.pet：builtin / system-default / system:<显示名>）
    pub font_pet: String,
    /// 设置页字体（fonts.settings）
    pub font_settings: String,
    /// 语音播报（voice.enabled / volume / minIntervalMs / pack）
    pub voice_enabled: bool,
    pub voice_volume: String,
    pub voice_interval: String,
    /// 当前声音包（下拉立即生效，不经保存；这里只作镜像，让保存时 pack 不被抹掉）
    pub voice_pack: String,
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
            voice_bindings: Default::default(),
            disabled_texts: Default::default(),
            disabled_clips: Default::default(),
            active_state: 0,
            zcode_exe: String::new(),
            font_pet: crate::fonts::BUILTIN.into(),
            font_settings: crate::fonts::BUILTIN.into(),
            voice_enabled: false,
            voice_volume: String::new(),
            voice_interval: String::new(),
            voice_pack: String::new(),
        }
    }
}

/// 设置窗的全部共享状态。
pub struct SettingsWindow {
    pub open: bool,
    pub pane: SettingsPane,
    pub draft: SettingsDraft,
    /// 启动方式：随 ZCode 启动开关（立即生效，不在表单草稿里，避免与底部保存互相覆盖）
    pub startup_with_zcode: bool,
    pub status: String,
    pub status_kind: StatusKind,
    pub dirty: bool,
    pub inventory: AssetsInventory,
    /// 语音清单（打开/语音操作/保存后由主循环刷新）。
    pub voice_inventory: VoiceInventory,
    /// 「新建声音包」输入框草稿（立即生效操作，不走底部保存）
    pub voice_new_pack: String,
    pub user_file: String,
    pub has_user_file: bool,
    pub confirm: Option<Confirm>,
    pub ops: Vec<SettingsOp>,
    pub shot: Option<SettingsShot>,
    /// 再次触发「打开设置」时置位：主循环下一帧给设置窗发 Focus（窗口已开则只聚焦，不重填）。
    pub focus_requested: bool,
    /// 品牌头像素材（`assets/logo-glm.png`，与托盘图标同源）。
    logo_path: PathBuf,
    /// 头像纹理：首次绘制时懒加载并缓存；`None` 且 `logo_tried` 为真 → 回落 emoji。
    logo_tex: Option<egui::TextureHandle>,
    /// 只尝试读盘一次，避免素材缺失时每帧重试。
    logo_tried: bool,
    /// 系统已装字体列表（打开设置窗/点「刷新系统字体」时枚举一次，供字体下拉用）。
    pub system_fonts: Vec<crate::fonts::SystemFont>,
    /// 内置默认台词表（主进程启动时从 assets/config.default.jsonc 注入，与配置无关）：
    /// 台词行靠它区分「默认句（文案只读、语音固定，只停用不删）」与「用户新增句（可编辑
    /// 文案/语音、可删）」。全空 = 区分不可用，退化成全部按用户句处理。
    pub default_texts: [Vec<String>; 7],
    /// 程序化回填的帧里挡住 widget.changed() 误标 dirty（egui 的 TextEdit 在外部队缓冲
    /// 改写后的同一帧可能报 changed；回填只发生在一帧内，标志用完即清）。
    just_refilled: bool,
}

impl SettingsWindow {
    pub fn new(shot: Option<SettingsShot>, user_file: PathBuf, logo_path: PathBuf) -> Self {
        Self {
            open: false,
            pane: SettingsPane::Appearance,
            draft: SettingsDraft::default(),
            startup_with_zcode: true,
            status: String::new(),
            status_kind: StatusKind::None,
            dirty: false,
            inventory: AssetsInventory::default(),
            voice_inventory: VoiceInventory::default(),
            voice_new_pack: String::new(),
            user_file: user_file.display().to_string(),
            has_user_file: user_file.exists(),
            confirm: None,
            ops: Vec::new(),
            shot,
            focus_requested: false,
            logo_path,
            logo_tex: None,
            logo_tried: false,
            system_fonts: Vec::new(),
            default_texts: Default::default(),
            just_refilled: false,
        }
    }

    /// 主进程启动时注入内置默认台词表（只调用一次；见字段注释）。
    pub fn set_default_texts(&mut self, texts: [Vec<String>; 7]) {
        self.default_texts = texts;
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
        self.system_fonts = crate::fonts::list_system_fonts();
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
        d.voice_bindings = cfg.voice_line_bindings.clone();
        d.disabled_texts = cfg.disabled_defaults.texts.clone();
        d.disabled_clips = cfg.disabled_defaults.clips.clone();
        d.zcode_exe = cfg.zcode_exe.clone();
        d.font_pet = cfg.fonts.pet.clone();
        d.font_settings = cfg.fonts.settings.clone();
        d.voice_enabled = cfg.voice.enabled;
        d.voice_volume = fmt_num(cfg.voice.volume as f64);
        d.voice_interval = fmt_num(cfg.voice.min_interval_ms as f64);
        d.voice_pack = cfg.voice.pack.clone();
        self.startup_with_zcode = cfg.startup.with_zcode;
        self.dirty = false;
        self.just_refilled = true;
        self.has_user_file = Path::new(&self.user_file).exists();
    }

    pub fn refresh_inventory(&mut self, inventory: AssetsInventory) {
        self.inventory = inventory;
    }

    /// 刷新语音清单。声音包下拉是**立即生效**项（不经底部「保存」），当前包的唯一真相
    /// 在清单里：这里顺带同步草稿 `voice_pack`，否则切包后点一次「保存」会把旧包名写回去。
    pub fn refresh_voice_inventory(&mut self, inv: VoiceInventory) {
        self.draft.voice_pack = inv.active_pack.clone();
        self.voice_inventory = inv;
    }

    /// 「从文件添加语音」成功后的草稿回填：记下台词→片段关联并标脏（随底部「保存」落盘）。
    pub fn bind_voice_line(&mut self, ty: &str, line: &str, clip: &str) {
        self.draft
            .voice_bindings
            .entry(ty.to_string())
            .or_default()
            .insert(line.to_string(), clip.to_string());
        self.mark_dirty();
    }

    /// 删语音时清掉草稿里指向该片段的关联（返回是否有改动，供状态栏提示）。
    pub fn unbind_clip_references(&mut self, ty: &str, file: &str) -> bool {
        let Some(m) = self.draft.voice_bindings.get_mut(ty) else {
            return false;
        };
        let before = m.len();
        m.retain(|_, v| v != file);
        let changed = m.len() != before;
        let now_empty = m.is_empty();
        if now_empty {
            // m 的借用已用完（NLL 到此结束），可以重新借来整表摘掉空状态
            self.draft.voice_bindings.remove(ty);
        }
        changed
    }

    /// 启用一句停用的默认句：出停用表（返回是否有改动；回行列表由调用方拼，
    /// 避免与界面上的行数组抢引用）。
    pub fn enable_disabled_line(&mut self, ty: &str, line: &str) -> bool {
        let Some(m) = self.draft.disabled_texts.get_mut(ty) else {
            return false;
        };
        let before = m.len();
        m.retain(|l| l != line);
        let changed = m.len() != before;
        let now_empty = m.is_empty();
        if now_empty {
            self.draft.disabled_texts.remove(ty);
        }
        changed
    }

    /// 某状态的停用默认句有效清单（去重、剔除已在启用行的）：显式停用表 +
    /// 启用行里缺失的内置默认句。缺失项按「已停用」兜底——旧配置里被改掉/删掉的
    /// 默认句仍在停用区列着、点「启用」就能找回来（默认句和它的预关联语音不会无声消失）。
    fn effective_disabled_texts(&self, idx: usize, ty: &str, enabled: &HashSet<&str>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if let Some(dis) = self.draft.disabled_texts.get(ty) {
            for l in dis {
                if !l.is_empty() && !enabled.contains(l.as_str()) && !out.contains(l) {
                    out.push(l.clone());
                }
            }
        }
        for def in &self.default_texts[idx] {
            if !def.is_empty() && !enabled.contains(def.as_str()) && !out.contains(def) {
                out.push(def.clone());
            }
        }
        out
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

        // 台词→语音关联：只保留仍指向**当前台词行**（启用 ∪ 停用——停用只是不随机显示，
        // 启用回来关联要还在）的条目；改台词/删行 = 关联失效，不往配置里攒死键；
        // 片段名空串同样剔除——失配运行期本来就是回落随机。
        // 停用集合取有效口径（含启用行里缺失的默认句）：默认句的预关联语音不能因为
        // 旧配置里默认句缺失就被剪掉，启用回来时还要能对上。
        let mut voice_bindings = Map::new();
        let mut disabled_texts_out = Map::new();
        for (i, w) in WORK_STATES.iter().enumerate() {
            let saved_lines = non_empty_lines(&d.work_texts[i]);
            let enabled: HashSet<&str> = saved_lines.iter().map(String::as_str).collect();
            let stopped_list = self.effective_disabled_texts(i, w.as_str(), &enabled);
            let stopped: HashSet<&str> = stopped_list.iter().map(String::as_str).collect();
            if let Some(m) = d.voice_bindings.get(w.as_str()) {
                let mut inner = Map::new();
                for (line, clip) in m {
                    let known = enabled.contains(line.as_str()) || stopped.contains(line.as_str());
                    if known && !clip.is_empty() {
                        inner.insert(line.clone(), Value::String(clip.clone()));
                    }
                }
                if !inner.is_empty() {
                    voice_bindings.insert(w.as_str().to_string(), Value::Object(inner));
                }
            }
            // 停用台词清单：空状态不落键（已在启用行的由 effective_disabled_texts 剪掉）
            if !stopped_list.is_empty() {
                let kept: Vec<Value> = stopped_list.into_iter().map(Value::String).collect();
                disabled_texts_out.insert(w.as_str().to_string(), Value::Array(kept));
            }
        }
        let mut disabled_clips_out = Map::new();
        for w in WORK_STATES.iter() {
            let Some(dis) = d.disabled_clips.get(w.as_str()) else {
                continue;
            };
            let kept: Vec<Value> = dis
                .iter()
                .filter(|c| !c.is_empty())
                .map(|c| Value::String(c.clone()))
                .collect();
            if !kept.is_empty() {
                disabled_clips_out.insert(w.as_str().to_string(), Value::Array(kept));
            }
        }
        let mut disabled_defaults = Map::new();
        disabled_defaults.insert("texts".into(), Value::Object(disabled_texts_out));
        disabled_defaults.insert("clips".into(), Value::Object(disabled_clips_out));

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
        out.insert("voiceLineBindings".into(), Value::Object(voice_bindings));
        out.insert("disabledDefaults".into(), Value::Object(disabled_defaults));
        out.insert(
            "zcodeExe".into(),
            Value::String(d.zcode_exe.trim().to_string()),
        );
        let mut fonts = Map::new();
        fonts.insert("pet".into(), Value::String(d.font_pet.clone()));
        fonts.insert("settings".into(), Value::String(d.font_settings.clone()));
        out.insert("fonts".into(), Value::Object(fonts));
        let mut voice = Map::new();
        voice.insert("enabled".into(), Value::Bool(d.voice_enabled));
        voice.insert("volume".into(), num_value(&d.voice_volume));
        voice.insert("minIntervalMs".into(), num_value(&d.voice_interval));
        // pack 由声音包下拉独占管理（立即生效）；整段替换语义下保存必须原样带过
        voice.insert("pack".into(), Value::String(d.voice_pack.clone()));
        out.insert("voice".into(), Value::Object(voice));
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

/// 分区内细分隔线（浅色 1px）：用来分开形象套件管理与动作清单两块。
fn divider(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, COLOR_LINE);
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

/// 左侧品牌头像纹理：首次绘制设置窗时从 `assets/logo-glm.png` 解码并缓存到 egui 纹理表。
/// 素材缺失/解码失败返回 `None`（调用方回落 🐠）；`logo_tried` 确保只读盘一次。
fn logo_texture(ctx: &Context, state: &mut SettingsWindow) -> Option<egui::TextureId> {
    if state.logo_tex.is_none() && !state.logo_tried {
        state.logo_tried = true;
        if let Some((w, h, rgba)) = crate::tray::decode_png_rgba(&state.logo_path) {
            let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            state.logo_tex = Some(ctx.load_texture("settings-logo", img, egui::TextureOptions::LINEAR));
        }
    }
    state.logo_tex.as_ref().map(|t| t.id())
}

/// 渲染整个设置窗（deferred viewport 回调里调用）。
pub fn draw(ui: &mut egui::Ui, state: &mut SettingsWindow) {
    let ctx = ui.ctx().clone();

    // 用户关窗（X）：停掉本 viewport（下一帧主循环不再 show → egui 移除窗口）。
    if ui.input(|i| i.viewport().close_requested()) {
        // 记录关闭时的外框左上角（屏幕 DIP，与 with_position 同口径）；最小化时
        // outer_rect 不可信（Windows 会报 -32000 之类的坐标），跳过并保留上次记录。
        let pos = ui.input(|i| {
            let vp = i.viewport();
            if vp.minimized.unwrap_or(false) {
                return None;
            }
            vp.outer_rect.map(|r| Position {
                x: r.min.x as f64,
                y: r.min.y as f64,
            })
        });
        if let Some(p) = pos {
            state.ops.push(SettingsOp::SaveWindowPos(p));
        }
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
                // 白底圆角（与旧 settings.html `.avatar` 同值）；logo 带透明 alpha，白底透出来。
                ui.painter()
                    .rect_filled(rect, 13.0, Color32::from_rgba_unmultiplied(255, 255, 255, 235));
                if let Some(tex) = logo_texture(&ctx, state) {
                    // 原版是 `<img src="logo-glm.png">` + object-fit: cover；256×256 方形图
                    // 铺满 40×40，圆角裁切对齐 CSS 的 border-radius: 13px + overflow: hidden。
                    egui::Image::new((tex, rect.size()))
                        .corner_radius(13.0)
                        .paint_at(ui, rect);
                } else {
                    // 素材缺失/解码失败回落 emoji（🐠 在 egui 自带 NotoEmoji 子集内有字形；
                    // 原版回落就是 🐠）。
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "🐠",
                        FontId::proportional(20.0),
                        COLOR_ACCENT_DEEP,
                    );
                }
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
                    SettingsPane::TextsVoice => draw_texts_voice(ui, state, allow_dirty),
                    SettingsPane::Startup => draw_startup(ui, state),
                    SettingsPane::ZCode => draw_zcode(ui, state, allow_dirty),
                    SettingsPane::Fonts => draw_fonts(ui, state, allow_dirty),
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
        ui.add_space(8.0);
        divider(ui);
        ui.add_space(6.0);
        // 动作清单工具栏：左标题+说明（过长截断），右对齐导入按钮；避免按钮贴着说明尾巴跑
        egui::containers::Sides::new()
            .height(24.0)
            .shrink_left()
            .truncate()
            .show(
                ui,
                |ui| {
                    ui.label(RichText::new("动作清单").size(13.0).strong());
                    ui.add(
                        egui::Label::new(
                            RichText::new("内置 ∪ 用户素材，同名条目显示实际生效来源")
                                .size(11.0)
                                .color(COLOR_DIM),
                        )
                        .truncate(),
                    );
                },
                |ui| {
                    if ui.button("导入动画…").clicked() {
                        state.ops.push(SettingsOp::ImportAnims);
                    }
                },
            );
        ui.add_space(6.0);
        draw_asset_grid(ui, state);
    });
}

fn draw_asset_grid(ui: &mut egui::Ui, state: &mut SettingsWindow) {
    let items = state.inventory.items.clone();
    let current_pack = state.inventory.active_pack.clone();
    let mut pending: Option<SettingsOp> = None;
    let mut confirm: Option<Confirm> = None;

    // 固定双列等宽：列宽按可用宽度均分并夹死，卡片自身撑满列宽（旧实现卡片按内容收缩，
    // 两列之间留出大片空白、同排卡片高度也不齐）。用 Grid 让每排等高、列线对齐。
    let spacing = 10.0;
    let col_w = ((ui.available_width() - spacing) / 2.0).floor().max(170.0);
    egui::Grid::new("pet-asset-grid")
        .num_columns(2)
        .spacing(Vec2::new(spacing, spacing))
        .show(ui, |ui| {
            for (i, item) in items.iter().enumerate() {
                ui.allocate_ui_with_layout(
                    Vec2::new(col_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(col_w);
                        draw_asset_card(ui, item, &current_pack, &mut pending, &mut confirm);
                    },
                );
                if i % 2 == 1 || i + 1 == items.len() {
                    ui.end_row();
                }
            }
        });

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
    let inner_w = card_w - 22.0; // 左右内边距 10×2 + 描边 2
    egui::Frame::NONE
        .fill(COLOR_CARD)
        .stroke(Stroke::new(1.0, COLOR_LINE))
        .corner_radius(10.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            // 第一行：中文名（超长截断） + 右侧预览按钮
            egui::containers::Sides::new()
                .height(22.0)
                .shrink_left()
                .truncate()
                .show(
                    ui,
                    |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(&shown).size(12.5).strong()).truncate(),
                        );
                    },
                    |ui| {
                        if ui.small_button("▶ 预览").clicked() {
                            *pending = Some(SettingsOp::Preview {
                                anim: item.anim.clone(),
                            });
                        }
                    },
                );
            // 第二行：动画 id + 来源徽标（左） / 删除（右，仅用户素材）
            egui::containers::Sides::new()
                .height(22.0)
                .shrink_left()
                .truncate()
                .show(
                    ui,
                    |ui| {
                        if let Some(lbl) = &item.label
                            && lbl != &item.anim
                        {
                            ui.label(RichText::new(&item.anim).size(10.5).color(COLOR_DIM));
                        }
                        let badge = format!(
                            "{}{}",
                            source_label(item.source),
                            if item.r#override { "·替换" } else { "" }
                        );
                        ui.label(RichText::new(badge).size(10.5).color(badge_color(item.source)));
                    },
                    |ui| {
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
                    },
                );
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

// ---- 分区 5：文案与语音（台词逐行编辑 + 台词→语音关联；播报设置/声音包立即生效） ----

/// 片段文件名 → 列表显示名（去掉 .mp3 后缀；内置包文件名 = 台词原文，用户加的 = 他起的名字）。
fn clip_shown(file: &str) -> &str {
    file.strip_suffix(".mp3").unwrap_or(file)
}

/// 默认句的固定语音标签：外观对齐「关联语音」下拉的选中态，但不可点、不可改绑
/// （默认台词和它的语音固定，只能停用）。`dim` = 已停用 / 未关联的弱化样式。
fn voice_fixed_label(ui: &mut egui::Ui, text: &str, dim: bool) {
    egui::Frame::NONE
        .fill(Color32::from_rgb(0xf1, 0xf1, 0xf7))
        .stroke(Stroke::new(1.0, COLOR_LINE))
        .corner_radius(6.0)
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width(224.0);
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .size(12.0)
                        .color(if dim { COLOR_DIM } else { COLOR_TEXT }),
                )
                .truncate(),
            );
        });
}

fn draw_texts_voice(ui: &mut egui::Ui, state: &mut SettingsWindow, allow_dirty: bool) {
    // 区块一：播报设置（开关 + 音量等参数，走底部「保存」）
    section(ui, |ui| {
        heading(ui, "💬 文案与语音");
        hint(
            ui,
            "每个状态写几句台词，触发时随机抽一句显示；台词可以关联一条语音——说到这句就播它，没关联的从语音池里随机挑一条播。",
        );
        ui.add_space(8.0);
        let mut changed = false;
        changed |= ui
            .checkbox(
                &mut state.draft.voice_enabled,
                RichText::new("开启语音").size(13.0).strong(),
            )
            .changed();
        changed |= num_row(ui, "音量", &mut state.draft.voice_volume, 96.0, Some("0 ~ 100"));
        changed |= num_row(
            ui,
            "最短间隔（毫秒）",
            &mut state.draft.voice_interval,
            96.0,
            Some("两次说话隔多久，0 = 不限制"),
        );
        note_changed(state, allow_dirty, changed);
        hint(ui, "默认关闭。两次说话之间有最短间隔防连播；改了这里的设置要点底部「保存」再生效（「随便听一句」不受开关和间隔影响）。");
        ui.add_space(4.0);
        if ui.button(RichText::new("随便听一句").size(12.5)).clicked() {
            state.ops.push(SettingsOp::VoicePreview);
        }
    });
    ui.add_space(10.0);

    // 区块二：声音包（立即生效，不经底部「保存」）
    section(ui, |ui| {
        heading(ui, "声音包");
        let current = state.voice_inventory.active_pack.clone();
        let packs = state.voice_inventory.packs.clone();
        let builtin_packs = state.voice_inventory.builtin_packs.clone();
        let current_builtin = current
            .strip_prefix("builtin:")
            .and_then(|id| builtin_packs.iter().find(|p| p.id == id))
            .cloned();
        let is_builtin_current = current.is_empty() || current.starts_with("builtin:");
        let dangling = !current.is_empty()
            && !is_builtin_current
            && !packs.iter().any(|p| p.name == current);
        let dangling_builtin = current.starts_with("builtin:") && current_builtin.is_none();

        ui.horizontal(|ui| {
            ui.label(RichText::new("当前声音").size(13.0).strong());
            let selected = if current.is_empty() {
                format!("内置 · {DEFAULT_PACK_NAME}")
            } else if let Some(b) = &current_builtin {
                format!("内置 · {}", b.name)
            } else if is_builtin_current {
                format!("{current}（不存在）")
            } else if dangling {
                format!("{current}（目录不存在）")
            } else {
                current.clone()
            };
            let mut next: Option<String> = None;
            egui::ComboBox::from_id_salt("voice-pack")
                .selected_text(selected)
                .width(220.0)
                .show_ui(ui, |ui| {
                    let default_label = format!(
                        "内置 · {DEFAULT_PACK_NAME}（默认 · {} 条）",
                        state.voice_inventory.default_count
                    );
                    if ui.selectable_label(current.is_empty(), default_label).clicked() {
                        next = Some(String::new());
                    }
                    for b in &builtin_packs {
                        let val = b.value();
                        let tag = b.tag.trim();
                        let label = if tag.is_empty() {
                            format!("内置 · {}（{} 条）", b.name, b.count)
                        } else {
                            format!("内置 · {}（{} · {} 条）", b.name, tag, b.count)
                        };
                        if ui.selectable_label(current == val, label).clicked() {
                            next = Some(val);
                        }
                    }
                    for p in &packs {
                        if ui
                            .selectable_label(current == p.name, format!("{}（{} 条）", p.name, p.count))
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
                    if dangling_builtin
                        && ui
                            .selectable_label(true, format!("{current}（不存在）"))
                            .clicked()
                    {
                        next = Some(current.clone());
                    }
                });
            if let Some(n) = next
                && n != current
            {
                state.ops.push(SettingsOp::VoiceApplyPack(n));
            }
            if ui.button("导入声音包…").clicked() {
                state.ops.push(SettingsOp::VoiceImportPack);
            }
            let del = egui::Button::new(RichText::new("删除声音包").color(COLOR_ERR));
            if ui.add(del).clicked() {
                if is_builtin_current {
                    state.set_status("当前用的是内置声音，不能删除；先选一个自己的声音包再删", StatusKind::Err);
                } else {
                    state.confirm = Some(Confirm::DeleteVoicePack { name: current.clone() });
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("新建声音包").size(13.0).strong());
            ui.add(
                egui::TextEdit::singleline(&mut state.voice_new_pack)
                    .desired_width(150.0)
                    .hint_text("起个名字，比如：小狐酱"),
            );
            let name = state.voice_new_pack.trim().to_string();
            if ui.button("创建并启用").clicked() {
                if name.is_empty() {
                    state.set_status("先给声音包起个名字", StatusKind::Err);
                } else {
                    state.voice_new_pack.clear();
                    state.ops.push(SettingsOp::VoiceCreatePack { name });
                }
            }
        });
        hint(ui, "内置 · 微甜 是默认女声；内置 · 高糖（夹子音）、内置 · 加辣（东北大姑娘）各自带一套专属台词，选中就整套换台词和语音；自己的声音包按状态分文件夹放语音，包里的语音会加到默认内置语音后面一起参与随机，删掉包就移除这些语音。内置语音不可删，只能停用（见下面语音池）。");
    });
    ui.add_space(10.0);

    // 区块三：当前选中的是带专属台词的内置包 → 只读套件视图（整套台词 + 语音固定成对）
    if let Some(pack) = state.voice_inventory.active_builtin.clone() {
        draw_builtin_pack_texts(ui, state, &pack);
        return;
    }

    // 区块三：台词逐行编辑 + 该档语音池（主从两栏；台词与关联走底部「保存」）
    section(ui, |ui| {
        hint(
            ui,
            "左边选状态，右边改台词：每行一句，触发时随机抽一句显示；「关联语音」里选中的那条，说到这句就播，没关联的台词从所有没停用的语音里随机挑一条。默认台词和它的语音是固定的、不能改，只能停用——想改就点「+ 添加一句」自己写一句。",
        );
        ui.add_space(6.0);
        // 主从两栏都用固定宽度分配：横向布局里直接调用 `available_width()` 会把
        // 左栏按钮撑到整行宽，把右栏控件顶出窗口（实测会裁在窗口右缘外）。
        // 注意：横向布局里可用宽是无限的，`set_width` 只抬下限不约束换行——
        // 长提示必须放在 horizontal 块外（见上），列内只放单行放得下的短句。
        let total_w = ui.available_width();
        let left_w = 185.0;
        let right_w = (total_w - left_w - 12.0).max(320.0);
        ui.horizontal_top(|ui| {
            // 左列：7 档列表（「N 句」徽标；空档标「0 句」，保存会被主逻辑拒）
            let line_counts = std::array::from_fn(|i| non_empty_lines(&state.draft.work_texts[i]).len());
            draw_state_list(ui, state, left_w, line_counts);
            ui.add_space(12.0);
            // 右栏：当前档的台词行（文本 + 语音关联）与语音池。
            ui.allocate_ui_with_layout(
                Vec2::new(right_w, 0.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_width(right_w);
                    let idx = state.draft.active_state.min(WORK_STATES.len() - 1);
                    let w = WORK_STATES[idx];
                    let ty = w.as_str();
                    ui.label(
                        RichText::new(format!("{}的台词", state_label(w)))
                            .size(13.0)
                            .strong(),
                    );
                    ui.add_space(4.0);

                    // 合并语音池（内置 ∪ 当前声音包，用户同名单名优先）与可编辑性；
                    // 池按类型名查（清单里 pools 与 WORK_STATES 同序，但名字才是契约）。
                    // enabled_clips = 没停用的部分（内置停用不进随机池，用户语音没有停用概念）
                    let pool_clips: Vec<PoolClip> = state
                        .voice_inventory
                        .pools
                        .iter()
                        .find(|p| p.ty == ty)
                        .map(|p| p.clips.clone())
                        .unwrap_or_default();
                    let clip_stopped = |c: &PoolClip| {
                        c.builtin
                            && state
                                .draft
                                .disabled_clips
                                .get(ty)
                                .map(|m| m.contains(&c.file))
                                .unwrap_or(false)
                    };
                    let enabled_clips: Vec<PoolClip> =
                        pool_clips.iter().filter(|c| !clip_stopped(c)).cloned().collect();
                    let editable = state.voice_inventory.editable;
                    // 停用清单取 owned（闭包只捕获数据不捕获 state，借用才不会跨过后面的
                    // 可变操作）
                    let disabled_here: Vec<String> =
                        state.draft.disabled_clips.get(ty).cloned().unwrap_or_default();
                    let clip_stopped = |c: &PoolClip| c.builtin && disabled_here.contains(&c.file);

                    // 台词行（草稿存多行串，这里按行拆开逐行画；空行 = 没写完的行，不配语音）
                    let mut lines: Vec<String> =
                        state.draft.work_texts[idx].split('\n').map(str::to_string).collect();
                    if lines.is_empty() {
                        lines.push(String::new());
                    }
                    let mut changed = false;
                    let mut bind_pick: Option<(usize, String)> = None;
                    let mut bind_clear: Option<usize> = None;
                    let mut add_clip_row: Option<usize> = None;
                    let mut disable_row: Option<usize> = None;
                    let mut delete_row: Option<usize> = None;
                    let mut enable_line: Option<String> = None;
                    // 两行式行布局：台词独占一行（整句可见、好编辑），下一行缩进排关联控件
                    // （单行塞不下台词 + 四个控件，实测会把「删行」顶出窗口右缘）。
                    // 默认句（文案出现在内置默认台词表里，同文本取本轮首个）只读：文案和
                    // 语音都固定不可改，只能停用；用户新增句才可编辑、可改语音、可删。
                    let mut default_claimed: Vec<String> = Vec::new();
                    for (i, line) in lines.iter_mut().enumerate() {
                        let pre_text = line.trim().to_string();
                        let is_default_line = !pre_text.is_empty()
                            && !default_claimed.contains(&pre_text)
                            && state.default_texts[idx].contains(&pre_text);
                        if is_default_line {
                            default_claimed.push(pre_text);
                            // 只读文案框：外观与可编辑行一致，但不能输入/选中
                            ui.add(
                                egui::TextEdit::singleline(line)
                                    .desired_width(right_w - 8.0)
                                    .interactive(false)
                                    .text_color(COLOR_TEXT),
                            );
                        } else {
                            let resp = ui.add(
                                egui::TextEdit::singleline(line)
                                    .desired_width(right_w - 8.0)
                                    .hint_text("一句台词"),
                            );
                            changed |= resp.changed();
                        }
                        let line_text = line.trim().to_string();
                        if line_text.is_empty() {
                            ui.add_space(6.0);
                            continue;
                        }
                        if is_default_line {
                            // 默认句：语音同样固定不可改绑（只展示 + 试听），只能停用
                            let fixed_clip: Option<String> = state
                                .draft
                                .voice_bindings
                                .get(ty)
                                .and_then(|m| m.get(&line_text))
                                .cloned();
                            let fixed_enabled: Option<String> = fixed_clip
                                .as_ref()
                                .filter(|c| enabled_clips.iter().any(|p| p.file == **c))
                                .cloned();
                            let fixed_builtin = fixed_enabled
                                .as_deref()
                                .and_then(|f| pool_clips.iter().find(|c| c.file == *f))
                                .map(|c| c.builtin)
                                .unwrap_or(false);
                            ui.horizontal(|ui| {
                                ui.add_space(16.0);
                                ui.label(RichText::new("默认").size(11.0).color(COLOR_DIM));
                                if let Some(clip) = &fixed_enabled {
                                    if ui.small_button("试听").clicked() {
                                        state.ops.push(SettingsOp::VoicePreviewClip {
                                            ty: ty.to_string(),
                                            file: clip.clone(),
                                            builtin: fixed_builtin,
                                        });
                                    }
                                    voice_fixed_label(ui, clip_shown(clip), false);
                                } else if let Some(clip) = &fixed_clip {
                                    voice_fixed_label(
                                        ui,
                                        &format!("{}（已停用）", clip_shown(clip)),
                                        true,
                                    );
                                } else {
                                    voice_fixed_label(ui, "未关联语音", true);
                                }
                                if ui.small_button("停用").clicked() {
                                    disable_row = Some(i);
                                }
                            });
                        } else {
                            ui.horizontal(|ui| {
                                ui.add_space(16.0);
                                if state.default_texts[idx].contains(&line_text) {
                                    // 用户复制的重复行：文本与某条默认句逐字相同，语音绑定键
                                    // 与默认句共用——这里不能改绑（否则等于绕开改默认句语音），
                                    // 只展示固定语音 + 可删；把文字改成自己的就能正常选语音。
                                    let fixed_clip: Option<String> = state
                                        .draft
                                        .voice_bindings
                                        .get(ty)
                                        .and_then(|m| m.get(&line_text))
                                        .cloned();
                                    let fixed_enabled: Option<String> = fixed_clip
                                        .as_ref()
                                        .filter(|c| enabled_clips.iter().any(|p| p.file == **c))
                                        .cloned();
                                    let fixed_builtin = fixed_enabled
                                        .as_deref()
                                        .and_then(|f| pool_clips.iter().find(|c| c.file == *f))
                                        .map(|c| c.builtin)
                                        .unwrap_or(false);
                                    if let Some(clip) = &fixed_enabled {
                                        if ui.small_button("试听").clicked() {
                                            state.ops.push(SettingsOp::VoicePreviewClip {
                                                ty: ty.to_string(),
                                                file: clip.clone(),
                                                builtin: fixed_builtin,
                                            });
                                        }
                                        voice_fixed_label(ui, clip_shown(clip), false);
                                    } else if let Some(clip) = &fixed_clip {
                                        voice_fixed_label(
                                            ui,
                                            &format!("{}（已停用）", clip_shown(clip)),
                                            true,
                                        );
                                    } else {
                                        voice_fixed_label(ui, "未关联语音", true);
                                    }
                                } else {
                                    // 克隆再画：borrow 到 state 的引用不能活着跨过 ops.push（&mut）。
                                    // 关联只认**没停用**的合并池片段——停用的不进随机池，也不可关联
                                    let bound: Option<String> = state
                                        .draft
                                        .voice_bindings
                                        .get(ty)
                                        .and_then(|m| m.get(&line_text))
                                        .filter(|c| enabled_clips.iter().any(|p| p.file.as_str() == **c))
                                        .cloned();
                                    let bound_builtin = bound
                                        .as_deref()
                                        .and_then(|f| pool_clips.iter().find(|c| c.file == *f))
                                        .map(|c| c.builtin)
                                        .unwrap_or(false);
                                    if bound.is_some()
                                        && ui.small_button("试听").clicked()
                                    {
                                        state.ops.push(SettingsOp::VoicePreviewClip {
                                            ty: ty.to_string(),
                                            file: bound.clone().unwrap(),
                                            builtin: bound_builtin,
                                        });
                                    }
                                    egui::ComboBox::from_id_salt(format!("voice-bind-{idx}-{i}"))
                                        .selected_text(
                                            bound.as_deref().map(clip_shown).unwrap_or("关联语音…"),
                                        )
                                        .width(240.0)
                                        .show_ui(ui, |ui| {
                                            if bound.is_some()
                                                && ui
                                                    .selectable_label(false, "（不关联，随机播）")
                                                    .clicked()
                                            {
                                                bind_clear = Some(i);
                                            }
                                            for clip in &enabled_clips {
                                                let label = if clip.builtin {
                                                    format!("内置 · {}", clip_shown(&clip.file))
                                                } else {
                                                    clip_shown(&clip.file).to_string()
                                                };
                                                if ui
                                                    .selectable_label(
                                                        bound.as_deref() == Some(clip.file.as_str()),
                                                        label,
                                                    )
                                                    .clicked()
                                                {
                                                    bind_pick = Some((i, clip.file.clone()));
                                                }
                                            }
                                            if editable && ui.selectable_label(false, "从文件添加…").clicked() {
                                                add_clip_row = Some(i);
                                            }
                                            if enabled_clips.is_empty() {
                                                ui.label(
                                                    RichText::new(if editable {
                                                        "（这个状态还没有语音，选「从文件添加…」）"
                                                    } else {
                                                        "（当前声音包这个状态没有语音）"
                                                    })
                                                    .size(11.5)
                                                    .color(COLOR_DIM),
                                                );
                                            }
                                        });
                                }
                                if ui
                                    .small_button(RichText::new("删行").color(COLOR_ERR))
                                    .clicked()
                                {
                                    delete_row = Some(i);
                                }
                            });
                        }
                        ui.add_space(4.0);
                    }
                    // 行级操作落回草稿（绑定按**当前行文本**记键：改了字再关联，跟着新句子走）
                    let row_line = |row: usize, lines: &[String]| -> Option<String> {
                        lines.get(row).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                    };
                    if let Some((row, clip)) = bind_pick
                        && let Some(line_text) = row_line(row, &lines)
                    {
                        state
                            .draft
                            .voice_bindings
                            .entry(ty.to_string())
                            .or_default()
                            .insert(line_text, clip);
                        changed = true;
                    }
                    if let Some(row) = bind_clear
                        && let Some(line_text) = row_line(row, &lines)
                        && let Some(m) = state.draft.voice_bindings.get_mut(ty)
                    {
                        m.remove(&line_text);
                        if m.is_empty() {
                            state.draft.voice_bindings.remove(ty);
                        }
                        changed = true;
                    }
                    if let Some(row) = add_clip_row
                        && let Some(line_text) = row_line(row, &lines)
                    {
                        state.ops.push(SettingsOp::VoiceAddClipForLine {
                            ty: ty.to_string(),
                            line: line_text,
                        });
                    }
                    if let Some(row) = disable_row
                        && let Some(line_text) = row_line(row, &lines)
                    {
                        let list = state.draft.disabled_texts.entry(ty.to_string()).or_default();
                        if !list.contains(&line_text) {
                            list.push(line_text);
                        }
                        lines.remove(row);
                        changed = true;
                    }
                    if let Some(row) = delete_row {
                        lines.remove(row);
                        changed = true;
                    }
                    if ui.button("+ 添加一句").clicked() {
                        lines.push(String::new());
                        changed = true;
                    }
                    // 已停用的默认句（含启用行里缺失的默认句——旧配置被改掉的原句也在这里
                    // 兜底列出）：不参与随机显示，点「启用」回行列表（内容一直都在）
                    let enabled_set: HashSet<&str> =
                        lines.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
                    let stopped_lines = state.effective_disabled_texts(idx, ty, &enabled_set);
                    drop(enabled_set);
                    if !stopped_lines.is_empty() {
                        ui.add_space(2.0);
                        for text in &stopped_lines {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("{text}（已停用，不再随机显示）"))
                                            .size(12.0)
                                            .color(COLOR_DIM),
                                    )
                                    .truncate(),
                                );
                                if ui.small_button("启用").clicked() {
                                    enable_line = Some(text.clone());
                                }
                            });
                        }
                    }
                    if let Some(text) = enable_line {
                        state.enable_disabled_line(ty, &text);
                        if !lines.iter().any(|l| l.trim() == text) {
                            lines.push(text);
                        }
                        changed = true;
                    }
                    state.draft.work_texts[idx] = lines.join("\n");
                    note_changed(state, allow_dirty, changed);

                    // 未关联语音：只列**没被任何台词关联**的片段（关联了的在台词行里管，
                    // 不再重复列一遍——出厂全关联时这块整个不出现）。未关联的也是随机池
                    // 的一部分：未关联台词从「全部没停用的语音」里随机，这里只管看和管
                    // 理散片（内置的停用、自己传的删）。
                    let bound_files: std::collections::HashSet<&str> = state
                        .draft
                        .voice_bindings
                        .get(ty)
                        .map(|m| m.values().map(String::as_str).collect())
                        .unwrap_or_default();
                    let unbound: Vec<&PoolClip> = enabled_clips
                        .iter()
                        .filter(|c| !bound_files.contains(c.file.as_str()))
                        .collect();
                    if !unbound.is_empty() {
                        ui.add_space(8.0);
                        divider(ui);
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("未关联语音（{} 条）", unbound.len()))
                                .size(13.0)
                                .strong(),
                        );
                        hint(ui, "没被台词关联的语音；未关联的台词会从所有没停用的语音里随机挑一条播。内置的只能停用，你自己传的能删。");
                        let mut disable_clip: Option<String> = None;
                        for clip in &unbound {
                            ui.horizontal(|ui| {
                                if clip.builtin {
                                    ui.label(RichText::new("内置").size(11.0).color(COLOR_DIM));
                                }
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(clip_shown(&clip.file)).size(12.0),
                                    )
                                    .truncate(),
                                );
                                if ui.small_button("试听").clicked() {
                                    state.ops.push(SettingsOp::VoicePreviewClip {
                                        ty: ty.to_string(),
                                        file: clip.file.clone(),
                                        builtin: clip.builtin,
                                    });
                                }
                                if clip.builtin {
                                    if ui.small_button("停用").clicked() {
                                        disable_clip = Some(clip.file.clone());
                                    }
                                } else if editable
                                    && ui
                                        .small_button(RichText::new("删除").color(COLOR_ERR))
                                        .clicked()
                                {
                                    state.confirm = Some(Confirm::DeleteVoiceClip {
                                        ty: ty.to_string(),
                                        file: clip.file.clone(),
                                        label: state_label(w).to_string(),
                                    });
                                }
                            });
                        }
                        if let Some(f) = disable_clip {
                            let list =
                                state.draft.disabled_clips.entry(ty.to_string()).or_default();
                            if !list.contains(&f) {
                                list.push(f);
                            }
                            note_changed(state, allow_dirty, true);
                        }
                        if !editable {
                            ui.add_space(2.0);
                            hint(ui, "内置语音只能停用不能删；想删自己上传的，先在上方选中你的声音包。");
                        }
                    }
                    // 已停用的内置语音：点「启用」回到随机池（内容一直在内置包里，删不掉）
                    let mut enable_clip: Option<String> = None;
                    let stopped_clips: Vec<&PoolClip> =
                        pool_clips.iter().filter(|c| clip_stopped(c)).collect();
                    if !stopped_clips.is_empty() {
                        ui.add_space(2.0);
                        for clip in &stopped_clips {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("内置").size(11.0).color(COLOR_DIM));
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("{}（已停用）", clip_shown(&clip.file)))
                                            .size(12.0)
                                            .color(COLOR_DIM),
                                    )
                                    .truncate(),
                                );
                                if ui.small_button("试听").clicked() {
                                    state.ops.push(SettingsOp::VoicePreviewClip {
                                        ty: ty.to_string(),
                                        file: clip.file.clone(),
                                        builtin: true,
                                    });
                                }
                                if ui.small_button("启用").clicked() {
                                    enable_clip = Some(clip.file.clone());
                                }
                            });
                        }
                    }
                    if let Some(f) = enable_clip {
                        if let Some(m) = state.draft.disabled_clips.get_mut(ty) {
                            m.retain(|c| c != &f);
                            if m.is_empty() {
                                state.draft.disabled_clips.remove(ty);
                            }
                        }
                        note_changed(state, allow_dirty, true);
                    }
                    if enabled_clips.is_empty() && stopped_clips.is_empty() {
                        ui.add_space(4.0);
                        hint(
                            ui,
                            if editable {
                                "这个状态还没有语音：在某句台词的「关联语音」里选「从文件添加…」。"
                            } else {
                                "这个状态还没有语音：选一个自己的声音包（或新建一个）再添加。"
                            },
                        );
                    }
                },
            );
        });
    });
}

/// 带专属台词的内置包（高糖 / 加辣）：只读套件视图——台词与语音固定成对
/// （片段文件名 = 台词原文 + .mp3），只提供试听；想改台词/语音请切回默认内置或自己的
/// 声音包。不碰草稿、不标脏（这套内容只读）。
/// 「文案与语音」左栏：7 档状态列表（状态名 + 句数），点一行切到该档。
/// 编辑视图与只读套件视图共用这一份——两处曾各复制一份，显示口径分叉过（一边带段数）。
fn draw_state_list(ui: &mut egui::Ui, state: &mut SettingsWindow, left_w: f32, line_counts: [usize; 7]) {
    ui.allocate_ui_with_layout(
        Vec2::new(left_w, 0.0),
        egui::Layout::top_down(egui::Align::LEFT),
        |ui| {
            ui.set_width(left_w);
            for (i, w) in WORK_STATES.iter().enumerate() {
                let active = state.draft.active_state == i;
                let text = RichText::new(format!("{}   {} 句", state_label(*w), line_counts[i]));
                let text = if active {
                    text.color(COLOR_ACCENT_DEEP)
                } else {
                    text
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
                    state.draft.active_state = i;
                }
            }
        },
    );
}

fn draw_builtin_pack_texts(ui: &mut egui::Ui, state: &mut SettingsWindow, pack: &ActiveBuiltinPack) {
    section(ui, |ui| {
        heading(ui, &format!("💬 内置 · {}的自带台词", pack.name));
        let intro = if pack.desc.trim().is_empty() {
            format!("「{}」这套内置声音自带专属台词和语音", pack.name)
        } else {
            pack.desc.trim().to_string()
        };
        hint(
            ui,
            &format!(
                "{intro}。台词与语音固定成对（只读）。想自己写台词、换语音或停用某句，请先在上方切回「内置 · {DEFAULT_PACK_NAME}」或选一个自己的声音包。"
            ),
        );
        ui.add_space(6.0);
        let total_w = ui.available_width();
        let left_w = 185.0;
        let right_w = (total_w - left_w - 12.0).max(320.0);
        ui.horizontal_top(|ui| {
            draw_state_list(ui, state, left_w, std::array::from_fn(|i| pack.texts[i].len()));
            ui.add_space(12.0);
            ui.allocate_ui_with_layout(
                Vec2::new(right_w, 0.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_width(right_w);
                    let idx = state.draft.active_state.min(WORK_STATES.len() - 1);
                    let w = WORK_STATES[idx];
                    let ty = w.as_str();
                    ui.label(
                        RichText::new(format!("{}的台词", state_label(w)))
                            .size(13.0)
                            .strong(),
                    );
                    ui.add_space(4.0);
                    for text in &pack.texts[idx] {
                        let mut shown = text.clone();
                        ui.add(
                            egui::TextEdit::singleline(&mut shown)
                                .desired_width(right_w - 8.0)
                                .interactive(false)
                                .text_color(COLOR_TEXT),
                        );
                        let file = zcode_pet_core::voice_pack::clip_file_name(text);
                        let has_clip = state
                            .voice_inventory
                            .pools
                            .iter()
                            .find(|p| p.ty == ty)
                            .map(|p| p.clips.iter().any(|c| c.file == file))
                            .unwrap_or(false);
                        ui.horizontal(|ui| {
                            ui.add_space(16.0);
                            ui.label(RichText::new("自带").size(11.0).color(COLOR_DIM));
                            if has_clip {
                                if ui.small_button("试听").clicked() {
                                    state.ops.push(SettingsOp::VoicePreviewClip {
                                        ty: ty.to_string(),
                                        file: file.clone(),
                                        builtin: true,
                                    });
                                }
                                voice_fixed_label(ui, clip_shown(&file), false);
                            } else {
                                voice_fixed_label(ui, "语音缺失", true);
                            }
                        });
                        ui.add_space(4.0);
                    }
                    ui.add_space(2.0);
                    hint(ui, "试听按已保存的音量播放；开关与音量在上面的播报设置里改。");
                },
            );
        });
    });
}

// ---- 分区 6：启动方式（立即生效，不经底部保存） ----

fn draw_startup(ui: &mut egui::Ui, state: &mut SettingsWindow) {
    section(ui, |ui| {
        heading(ui, "🚀 启动方式");
        hint(ui, "两种启动方式互不冲突，可以同时开启；本区操作立即生效，不经底部「保存」。");
        ui.add_space(8.0);

        let mut with_zcode = state.startup_with_zcode;
        if ui
            .checkbox(&mut with_zcode, RichText::new("随 ZCode 启动").size(13.0).strong())
            .changed()
        {
            state.startup_with_zcode = with_zcode;
            state.ops.push(SettingsOp::SetStartupWithZcode(with_zcode));
        }
        hint(
            ui,
            "ZCode 打开新会话时自动拉起桌宠（由 ZCode 拉起时跟随 ZCode 退出）。关闭后请用桌面图标或手动启动；ZCode 的事件仍会发给已经运行的桌宠。",
        );

        ui.add_space(10.0);
        divider(ui);
        ui.add_space(8.0);

        // 快捷方式状态以磁盘上 .lnk 是否存在为准：用户手动删掉后这里自动变回未勾选，再勾选即重建
        let exists = crate::services::shortcut::shortcut_exists();
        let mut want_shortcut = exists;
        if ui
            .checkbox(&mut want_shortcut, RichText::new("桌面快捷方式").size(13.0).strong())
            .changed()
        {
            if want_shortcut {
                state.ops.push(SettingsOp::CreateDesktopShortcut);
            } else {
                state.ops.push(SettingsOp::RemoveDesktopShortcut);
            }
        }
        hint(
            ui,
            "在桌面生成「ZCode 桌宠」图标，双击直接启动桌宠（不需要先打开 ZCode，独立常驻）。取消勾选即删除；若图标被手动删除，重新勾选即可再次生成。",
        );
        ui.add_space(6.0);
        let status = if exists {
            "当前：桌面已有「ZCode 桌宠」快捷方式"
        } else {
            "当前：桌面未创建快捷方式"
        };
        ui.label(RichText::new(status).size(11.5).color(COLOR_DIM));
    });
    ui.add_space(10.0);
    section(ui, |ui| {
        heading(ui, "说明");
        ui.label(
            RichText::new(
                "两者同时开启：ZCode 拉起的桌宠跟随 ZCode 退出，桌面图标启动的桌宠独立常驻。\
                 重复启动不会出现两只桌宠，只会唤起已经在运行的那只。",
            )
            .size(12.0)
            .color(COLOR_DIM),
        );
    });
}

// ---- 分区 7：ZCode ----

fn draw_zcode(ui: &mut egui::Ui, state: &mut SettingsWindow, allow_dirty: bool) {
    section(ui, |ui| {
        heading(ui, "🔌 ZCode");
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

// ---- 分区 7：字体（宠物窗与设置页分开选） ----

/// 一个字体槽位的下拉选择框；返回是否改动。
fn font_combo(
    ui: &mut egui::Ui,
    id: &str,
    choice: &mut String,
    system_fonts: &[crate::fonts::SystemFont],
) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .width(300.0)
        .selected_text(crate::fonts::choice_label(choice))
        .height(420.0)
        .show_ui(ui, |ui| {
            changed |= ui
                .selectable_value(
                    choice,
                    crate::fonts::BUILTIN.to_string(),
                    "内置上首软糖体",
                )
                .changed();
            changed |= ui
                .selectable_value(
                    choice,
                    crate::fonts::SYSTEM_DEFAULT.to_string(),
                    "系统默认（Windows 界面字体）",
                )
                .changed();
            for f in system_fonts {
                let value = format!("{}{}", crate::fonts::SYSTEM_PREFIX, f.name);
                changed |= ui.selectable_value(choice, value, &f.name).changed();
            }
        });
    changed
}

fn draw_fonts(ui: &mut egui::Ui, state: &mut SettingsWindow, allow_dirty: bool) {
    section(ui, |ui| {
        heading(ui, "🔤 字体");
        hint(
            ui,
            "宠物字体：气泡、速度角标、右键菜单；设置页字体：本设置界面。两者互不影响，保存后立即生效。",
        );
        ui.add_space(6.0);

        let changed_pet = {
            let (draft, list) = (&mut state.draft, &state.system_fonts);
            ui.horizontal(|ui| {
                ui.label(RichText::new("宠物字体").size(13.0).strong());
                font_combo(ui, "font-pet", &mut draft.font_pet, list)
            })
            .inner
        };
        note_changed(state, allow_dirty, changed_pet);
        if let Some(name) = crate::fonts::missing_font_name(&state.draft.font_pet, &state.system_fonts) {
            ui.label(
                RichText::new(format!("未找到「{name}」，保存后将自动回落内置上首软糖体"))
                    .size(11.5)
                    .color(COLOR_ERR),
            );
        }

        ui.add_space(4.0);
        let changed_settings = {
            let (draft, list) = (&mut state.draft, &state.system_fonts);
            ui.horizontal(|ui| {
                ui.label(RichText::new("设置页字体").size(13.0).strong());
                font_combo(ui, "font-settings", &mut draft.font_settings, list)
            })
            .inner
        };
        note_changed(state, allow_dirty, changed_settings);
        if let Some(name) =
            crate::fonts::missing_font_name(&state.draft.font_settings, &state.system_fonts)
        {
            ui.label(
                RichText::new(format!("未找到「{name}」，保存后将自动回落内置上首软糖体"))
                    .size(11.5)
                    .color(COLOR_ERR),
            );
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("刷新系统字体").clicked() {
                state.system_fonts = crate::fonts::list_system_fonts();
            }
            ui.label(
                RichText::new(format!("已装字体 {} 个", state.system_fonts.len()))
                    .size(11.5)
                    .color(COLOR_DIM),
            );
        });
        ui.add_space(4.0);
        hint(
            ui,
            "系统字体文件走内存映射加载，不占额外私有内存；找不到字体或缺字时自动回落内置软糖体。",
        );
    });
    ui.add_space(10.0);
    section(ui, |ui| {
        heading(ui, "预览");
        ui.label(RichText::new("宠物气泡示例：我在忙，马上好 ⚡").size(16.0));
        ui.label(RichText::new("设置页示例：ZCode 桌宠 · 字体设置 ABC abc 0123").size(13.5));
        ui.add_space(4.0);
        hint(
            ui,
            "预览使用当前已生效字体；改完点底部「保存」立即切换（设置页会立刻换成新字体）。",
        );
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
        Confirm::DeleteVoicePack { name } => (
            format!("删除声音包「{name}」的全部语音？删除后回落内置语音包。"),
            "删除声音包",
        ),
        Confirm::DeleteVoiceClip { file, label, .. } => (
            format!("删除「{label}」里的「{file}」？删掉后这个类型就少一条语音。"),
            "删除",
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
            Confirm::DeleteVoicePack { name } => {
                state.ops.push(SettingsOp::VoiceDeletePack { name });
            }
            Confirm::DeleteVoiceClip { ty, file, label } => {
                state.ops.push(SettingsOp::VoiceDeleteClip {
                    ty: ty.clone(),
                    file: file.clone(),
                    label: label.clone(),
                });
            }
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
        let mut w = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"), PathBuf::from("C:/tmp/logo-glm.png"));
        w.fill_from_config(&cfg);
        let patch = w.collect_patch();
        let next = build_user_config(Some(&patch), None).expect("默认配置的 patch 必须合法");
        assert_eq!(next.len(), 11, "表单管理字段：pet/tokenSpeed/performance/physics/animationWeights/workStatusTexts/voiceLineBindings/disabledDefaults/zcodeExe/fonts/voice");
        assert!(next.contains_key("pet"));
        assert!(next.contains_key("performance"));
        assert!(next.contains_key("workStatusTexts"));
        assert!(next.contains_key("voiceLineBindings"));
        assert!(next.contains_key("disabledDefaults"));
        assert!(next.contains_key("fonts"));
        assert!(next.contains_key("voice"));
        assert_eq!(next["voice"]["enabled"], false);
        // 出厂预关联随默认回填进 patch：thinking 三句都指到同名 mp3
        let thinking = &next["voiceLineBindings"]["thinking"];
        assert_eq!(
            thinking["正在把你的需求翻译成人话"],
            "正在把你的需求翻译成人话.mp3"
        );
        assert_eq!(thinking.as_object().unwrap().len(), cfg.work_status_texts.thinking.len());
        assert_eq!(next["fonts"]["pet"], "builtin");
        assert_eq!(next["fonts"]["settings"], "builtin");
        assert!(!next.contains_key("animations"), "animations 由主逻辑从磁盘透传，不在 patch 里");
        assert!(!next.contains_key("assetPack"), "assetPack 由素材区独占管理");
    }

    #[test]
    fn 字体配置双槽位回填收集_非法值整包拒绝() {
        let cfg = load_default_cfg();
        let mut w = SettingsWindow::new(
            None,
            PathBuf::from("C:/tmp/config.jsonc"),
            PathBuf::from("C:/tmp/logo-glm.png"),
        );
        w.fill_from_config(&cfg);
        w.draft.font_pet = "system-default".into();
        w.draft.font_settings = "system:Microsoft YaHei & Microsoft YaHei UI".into();
        let patch = w.collect_patch();
        let next = build_user_config(Some(&patch), None).expect("合法字体选择应通过");
        assert_eq!(next["fonts"]["pet"], "system-default");
        assert_eq!(next["fonts"]["settings"], "system:Microsoft YaHei & Microsoft YaHei UI");
        // 非法取值整个保存被拒（不落半份配置）
        w.draft.font_pet = "nope".into();
        assert!(build_user_config(Some(&w.collect_patch()), None).is_none());
    }

    #[test]
    fn 空文案段落被拒_剔除空行后计句数() {
        let cfg = load_default_cfg();
        let mut w = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"), PathBuf::from("C:/tmp/logo-glm.png"));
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
        let mut w = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"), PathBuf::from("C:/tmp/logo-glm.png"));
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
        let mut w = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"), PathBuf::from("C:/tmp/logo-glm.png"));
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
        let mut w = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"), PathBuf::from("C:/tmp/logo-glm.png"));
        w.fill_from_config(&cfg);
        w.draft.active_state = 3;
        w.pane = SettingsPane::TextsVoice;
        w.fill_from_config(&cfg);
        assert_eq!(w.draft.active_state, 3, "重新回填不跳档");
        assert_eq!(w.pane, SettingsPane::TextsVoice);
    }

    #[test]
    fn 分区_id_与_shot_环境值互逆() {
        assert_eq!(SettingsPane::ALL.len(), 7, "左侧导航 7 个分区（文案与语音合并为一页；ZCode 页已隐藏）");
        assert!(!SettingsPane::ALL.contains(&SettingsPane::ZCode), "ZCode 页不进导航");
        assert_eq!(
            SettingsPane::from_id("zcode"),
            Some(SettingsPane::ZCode),
            "隐藏页保留 ZCODE_PET_SETTINGS_PANE 自检入口"
        );
        // 合并前的旧分区名仍指向合并后的页（旧截图自检入口不断）
        assert_eq!(SettingsPane::from_id("texts"), Some(SettingsPane::TextsVoice));
        assert_eq!(SettingsPane::from_id("voice"), Some(SettingsPane::TextsVoice));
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

    #[test]
    fn 切换声音包后保存不回退_清单刷新同步草稿() {
        let cfg = load_default_cfg();
        let mut w = SettingsWindow::new(
            None,
            PathBuf::from("C:/tmp/config.jsonc"),
            PathBuf::from("C:/tmp/logo-glm.png"),
        );
        w.fill_from_config(&cfg);
        assert_eq!(w.collect_patch()["voice"]["pack"], "");
        // 声音包下拉是立即生效项：切包只刷新语音清单、不走 fill_from_config——草稿必须跟着，
        // 否则之后点一次「保存」就把旧包名写回去
        let inv = VoiceInventory {
            active_pack: "builtin:clip".into(),
            ..Default::default()
        };
        w.refresh_voice_inventory(inv);
        assert_eq!(w.draft.voice_pack, "builtin:clip");
        let next = w.collect_patch();
        assert_eq!(next["voice"]["pack"], "builtin:clip");
        assert!(build_user_config(Some(&next), None).is_some(), "切包后的 patch 仍须合法");
        // 保存/恢复默认后按配置回填 + 刷新，两者一致
        w.fill_from_config(&cfg);
        w.refresh_voice_inventory(VoiceInventory::default());
        assert_eq!(w.collect_patch()["voice"]["pack"], "");
    }

    #[test]
    fn 关联表随台词剪枝_改台词删行后死键不落盘() {
        let cfg = load_default_cfg();
        let mut w = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"), PathBuf::from("C:/tmp/logo-glm.png"));
        w.fill_from_config(&cfg);
        // 改掉 thinking 的第一句 → 它的预关联失效（剪掉），其余保留
        let mut lines: Vec<String> = w.draft.work_texts[1].split('\n').map(str::to_string).collect();
        lines[0] = "换成新台词了".into();
        w.draft.work_texts[1] = lines.join("\n");
        let patch = w.collect_patch();
        let next = build_user_config(Some(&patch), None).expect("合法");
        let thinking = next["voiceLineBindings"]["thinking"].as_object().unwrap();
        assert!(!thinking.contains_key("让我想想办法……马上就来了"), "改掉的台词关联要剪掉");
        assert!(thinking.contains_key("正在把你的需求翻译成人话"), "没改的台词关联保留");
        // 给新台词补一条关联 → 随保存落盘
        let mut w2 = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"), PathBuf::from("C:/tmp/logo-glm.png"));
        w2.fill_from_config(&cfg);
        w2.bind_voice_line("thinking", "让我想想办法……马上就来了", "我的录音.mp3");
        let patch2 = w2.collect_patch();
        let next2 = build_user_config(Some(&patch2), None).expect("合法");
        assert_eq!(
            next2["voiceLineBindings"]["thinking"]["让我想想办法……马上就来了"],
            "我的录音.mp3"
        );
        // 删语音时清引用：草稿里的关联被 unbind_clip_references 摘除
        assert!(w2.unbind_clip_references("thinking", "我的录音.mp3"));
        assert!(!w2.unbind_clip_references("thinking", "我的录音.mp3"), "重复清返回 false");
        let patch3 = w2.collect_patch();
        let next3 = build_user_config(Some(&patch3), None).expect("合法");
        assert!(
            !next3["voiceLineBindings"]["thinking"]
                .as_object()
                .unwrap()
                .contains_key("让我想想办法……马上就来了")
        );
    }

    #[test]
    fn 停用默认句_移出文案池进停用表_关联保住_启用回行() {
        let cfg = load_default_cfg();
        let mut w = SettingsWindow::new(None, PathBuf::from("C:/tmp/config.jsonc"), PathBuf::from("C:/tmp/logo-glm.png"));
        w.fill_from_config(&cfg);
        // 停用 idle 第 2 句（默认句）：移出行列表进停用表
        let line = "今天也要加油鸭，我一直都在哦".to_string();
        let mut lines: Vec<String> = w.draft.work_texts[0].split('\n').map(str::to_string).collect();
        lines.retain(|l| l.trim() != line);
        w.draft.work_texts[0] = lines.join("\n");
        w.draft
            .disabled_texts
            .entry("idle".to_string())
            .or_default()
            .push(line.clone());
        let patch = w.collect_patch();
        let next = build_user_config(Some(&patch), None).expect("合法");
        let idle = next["workStatusTexts"]["idle"].as_array().unwrap();
        assert_eq!(
            idle.len(),
            cfg.work_status_texts.idle.len() - 1,
            "停用的句子从文案池移除"
        );
        assert!(!idle.contains(&json!(line)));
        assert_eq!(
            next["disabledDefaults"]["texts"]["idle"],
            json!([line]),
            "停用清单落盘"
        );
        assert!(
            !next["disabledDefaults"]["clips"].as_object().unwrap().contains_key("idle"),
            "没停用语音就不落 clips 键"
        );
        // 启用：出停用表、回行列表（回行由界面拼，这里同步补上）
        assert!(w.enable_disabled_line("idle", &line));
        let mut lines2: Vec<String> = w.draft.work_texts[0].split('\n').map(str::to_string).collect();
        lines2.push(line.clone());
        w.draft.work_texts[0] = lines2.join("\n");
        let patch2 = w.collect_patch();
        let next2 = build_user_config(Some(&patch2), None).expect("合法");
        assert!(next2["disabledDefaults"]["texts"].as_object().unwrap().get("idle").is_none());
        assert!(next2["workStatusTexts"]["idle"].as_array().unwrap().contains(&json!(line)));
    }

    #[test]
    fn 缺失默认句按已停用兜底_语音绑定保留_停用清单落盘() {
        let cfg = load_default_cfg();
        let mut w = SettingsWindow::new(
            None,
            PathBuf::from("C:/tmp/config.jsonc"),
            PathBuf::from("C:/tmp/logo-glm.png"),
        );
        let dt = &cfg.work_status_texts;
        w.set_default_texts([
            dt.idle.clone(),
            dt.thinking.clone(),
            dt.working.clone(),
            dt.result.clone(),
            dt.waiting.clone(),
            dt.error.clone(),
            dt.done.clone(),
        ]);
        w.fill_from_config(&cfg);
        let original = "我在这儿蹲着呢，有事随时喊我".to_string();
        // 模拟旧配置：idle 第一句默认被改成了用户自己的句子（原句在启用行里缺失）
        let mut lines: Vec<String> =
            w.draft.work_texts[0].split('\n').map(str::to_string).collect();
        lines[0] = "改成自己的句子了".into();
        w.draft.work_texts[0] = lines.join("\n");
        let saved = non_empty_lines(&w.draft.work_texts[0]);
        let enabled: HashSet<&str> = saved.iter().map(String::as_str).collect();
        let stopped = w.effective_disabled_texts(0, "idle", &enabled);
        assert!(stopped.contains(&original), "缺失的默认句要按已停用兜底列出");
        assert!(
            !stopped.contains(&"今天也要加油鸭，我一直都在哦".to_string()),
            "仍在启用行的默认句不算停用"
        );
        let patch = w.collect_patch();
        let next = build_user_config(Some(&patch), None).expect("合法");
        assert!(
            next["disabledDefaults"]["texts"]["idle"]
                .as_array()
                .unwrap()
                .contains(&json!(original)),
            "缺失默认句写进停用清单落盘"
        );
        assert_eq!(
            next["voiceLineBindings"]["idle"][&original],
            "我在这儿蹲着呢，有事随时喊我.mp3",
            "默认句的预关联语音不能因旧配置里默认句缺失被剪掉"
        );
        // 默认句全启用（未改动）时停用清单为空、不落键
        let cfg2 = load_default_cfg();
        let mut w2 = SettingsWindow::new(
            None,
            PathBuf::from("C:/tmp/config.jsonc"),
            PathBuf::from("C:/tmp/logo-glm.png"),
        );
        let dt2 = &cfg2.work_status_texts;
        w2.set_default_texts([
            dt2.idle.clone(),
            dt2.thinking.clone(),
            dt2.working.clone(),
            dt2.result.clone(),
            dt2.waiting.clone(),
            dt2.error.clone(),
            dt2.done.clone(),
        ]);
        w2.fill_from_config(&cfg2);
        let patch2 = w2.collect_patch();
        assert!(
            patch2["disabledDefaults"]["texts"].as_object().unwrap().is_empty(),
            "默认句全启用时停用清单应为空"
        );
    }

    #[test]
    fn 设置窗位置_首次居中_屏内原样_离屏夹回() {
        use zcode_pet_core::types::Rect;
        let area = Rect::new(0.0, 0.0, 1920.0, 1040.0);
        let geo = DesktopGeometry {
            hull: area,
            areas: vec![area],
            panels: vec![Rect::new(0.0, 0.0, 1920.0, 1080.0)],
            work_areas: vec![area],
            primary_index: 0,
            top_inset_ratio: 0.0,
        };
        // 首次打开：主屏工作区居中
        assert_eq!(
            resolve_window_position(None, &geo),
            Position { x: (1920.0 - 740.0) / 2.0, y: (1040.0 - 600.0) / 2.0 }
        );
        // 上次关闭位置仍在屏内：原样恢复
        let saved = Position { x: 500.0, y: 220.0 };
        assert_eq!(resolve_window_position(Some(saved), &geo), saved);
        // 拔掉副屏后记录点落在屏幕外：夹回最近工作区且整窗可见
        let off = resolve_window_position(Some(Position { x: 9999.0, y: 9999.0 }), &geo);
        assert_eq!(off, Position { x: 1920.0 - 740.0, y: 1040.0 - 600.0 });
    }
}
