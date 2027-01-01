//! 配置层纯逻辑：类型定义、JSONC 解析、字段校验、默认 ← 用户层合并。
//!
//! 与 dsh-pet 的 config 层同一套语义：
//!   - 内置默认（assets/config.default.jsonc）是唯一默认值来源，代码里**不**再放一份默认
//!     ——两份必然漂移，「绝对正确的默认」只能有一个出处；
//!   - 用户层写了 → 整段用自己的；没写 → 静默取默认；**显式写了但非法 → 告警 + 取默认**
//!     （保证返回值永远填满且合法，消费端不做任何兜底）；
//!   - 对象字段**整段替换**，不做子键回填（结构性约定，见 assets/config.default.jsonc）。
//!
//! 为什么放 core：主逻辑（读盘/合并/写盘/设置页）与渲染层（消费动画池/物理/文案）
//! 都要认同一份类型与校验规则；本文件是纯函数。读盘/写盘的壳在主程序侧。

use std::collections::BTreeMap;

use crate::motion::Corner;
use crate::constants::DEFAULT_PET_SIZE;
use crate::physics::PhysicsParams;
use crate::pickers::RollWeights;
use crate::types::{WorkState, WORK_STATES};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// 宠物朝向。`left` = 素材原样（GLM 素材原生朝左），`right` = 镜像。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PetFacing {
    #[serde(rename = "left")]
    Left,
    #[serde(rename = "right")]
    Right,
}

/// 尺寸缩放合法区间（百分比，含端点）：25% 小到点不中，400% 盖满大半屏——用户拍板的上下限。
pub const PET_SCALE_MIN: f64 = 25.0;
pub const PET_SCALE_MAX: f64 = 400.0;

/// 百分比 → 实际宠物宽度（DIP）。100% = DEFAULT_PET_SIZE（原尺寸锚点）。
pub fn pet_dip_size(scale: f64) -> f64 {
    DEFAULT_PET_SIZE * scale / 100.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PetPosition {
    pub corner: Corner,
    #[serde(rename = "marginX")]
    pub margin_x: f64,
    #[serde(rename = "marginY")]
    pub margin_y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PetSection {
    /// 尺寸缩放（百分比）：100 = 原尺寸（DEFAULT_PET_SIZE DIP），区间 [25, 400]。
    pub scale: f64,
    pub position: PetPosition,
    #[serde(rename = "persistPosition")]
    pub persist_position: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimationsEvents {
    pub idle: String,
    pub thinking: String,
    pub working: String,
    pub result: String,
    pub waiting: String,
    pub error: String,
    pub done: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimationsConfig {
    pub idle: String,
    pub turn: String,
    pub drag: String,
    #[serde(rename = "moveLeft")]
    pub move_left: String,
    #[serde(rename = "moveRight")]
    pub move_right: String,
    #[serde(rename = "clickResponses")]
    pub click_responses: Vec<String>,
    #[serde(rename = "randomActions")]
    pub random_actions: Vec<String>,
    #[serde(rename = "noMirror")]
    pub no_mirror: Vec<String>,
    pub events: AnimationsEvents,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkStatusTexts {
    pub idle: Vec<String>,
    pub thinking: Vec<String>,
    pub working: Vec<String>,
    pub result: Vec<String>,
    pub waiting: Vec<String>,
    pub error: Vec<String>,
    pub done: Vec<String>,
}

impl WorkStatusTexts {
    /// 某一档的台词。各处「按 WORK_STATES 顺序取 7 档」都走这里，不再各写一份硬编码顺序。
    pub fn of(&self, w: WorkState) -> &[String] {
        match w {
            WorkState::Idle => &self.idle,
            WorkState::Thinking => &self.thinking,
            WorkState::Working => &self.working,
            WorkState::Result => &self.result,
            WorkState::Waiting => &self.waiting,
            WorkState::Error => &self.error,
            WorkState::Done => &self.done,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenSpeedConfig {
    pub enabled: bool,
}

/// 渲染性能段：动画素材本身 30fps，但纯空闲循环（没搬砖/没气泡/没交互）没必要满速画——
/// eframe/glow 每帧固定开销随帧率线性，空闲降到
/// 24fps 省约 20% 渲染开销，肉眼基本无感。搬砖/交互/气泡/菜单时始终回满 30fps。
/// 启动方式段：目前只有「随 ZCode 启动」一个持久化开关。
/// 桌面快捷方式不在这里——桌面上 .lnk 是否存在才是唯一真相，不落配置避免两处状态打架。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartupConfig {
    #[serde(rename = "withZcode")]
    pub with_zcode: bool,
}

impl Default for StartupConfig {
    fn default() -> Self {
        Self { with_zcode: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerformanceConfig {
    /// 空闲状态目标帧率（10-60；30 = 不降帧；上限 60 防手滑写出 6000）
    #[serde(rename = "idleFps")]
    pub idle_fps: u32,
}

impl Default for PerformanceConfig {
    fn default() -> Self {
        Self { idle_fps: 24 }
    }
}

/// 字体段：宠物窗（气泡/速度角标/右键菜单）与设置页分开选字体。
///
/// 取值语法（校验在 [`config_field_valid`]，不校验字体是否真的装在本机——系统字体
/// 是否存在由主进程运行时解析，找不到自动回落内置软糖体）：
///   - `builtin`：内置上首软糖体（默认，exe 内嵌只读段，零额外内存）
///   - `system-default`：Windows 系统默认 UI 字体（主进程取系统消息字体 + 微软雅黑兜底）
///   - `system:<系统字体显示名>`：系统已装字体（主进程枚举，mmap 映射加载）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FontsConfig {
    pub pet: String,
    pub settings: String,
}

impl Default for FontsConfig {
    fn default() -> Self {
        Self {
            pet: "builtin".into(),
            settings: "builtin".into(),
        }
    }
}

/// 语音段：按状态类型组织的语音池播报（预合成 assets/voice/ 随包分发，运行期零 TTS）。
/// 目录模型：assets/voice/<内置包 id>/<状态类型>/*.mp3（内置包，id 见 packs.json）、
/// <userData>/voices/<包名>/<状态类型>/*.mp3（用户包）；类型 = WORK_STATES 的 as_str。
/// 选中带专属台词的内置包（packs.json，如高糖 夹子音 / 加辣 东北大姑娘）时整套换台词 + 语音；
/// 默认内置包 / 用户包仍是语音与台词文案**完全解耦**（靠 voiceLineBindings 显式关联）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceConfig {
    /// 总开关。默认**关**：突然出声的桌宠很挑场景，用户显式开启。
    pub enabled: bool,
    /// 播放音量（0-100）。
    pub volume: u32,
    /// 两次播报最小间隔（毫秒，0 = 不限流）：状态风暴（出错重试连发）时不连播。
    #[serde(rename = "minIntervalMs")]
    pub min_interval_ms: u32,
    /// 声音包：空串 = 默认内置包（assets/voice/default/）；`builtin:<id>` = packs.json 里
    /// 带专属台词的内置包（如 builtin:clip / builtin:dongbei，自带台词语音成对）；
    /// 其他 = 用户声音包目录名（<userData>/voices/<名>/）。
    /// 内置包只读；编辑（加语音/删语音/建包）只发生在自己的声音包里。
    /// 这里不校验存在性；指向不存在的包时主进程回落（内置 → 默认内置，用户包 → 只用
    /// 内置语音）并告警一次。
    pub pack: String,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            volume: 80,
            min_interval_ms: 3000,
            pack: String::new(),
        }
    }
}

/// 完整配置成品（所有字段已填满、已校验）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PetConfig {
    pub pet: PetSection,
    pub physics: PhysicsParams,
    #[serde(rename = "animationWeights")]
    pub animation_weights: RollWeights,
    pub animations: AnimationsConfig,
    #[serde(rename = "workStatusTexts")]
    pub work_status_texts: WorkStatusTexts,
    /// ZCode 主程序路径；空串 = 自动探测。
    #[serde(rename = "zcodeExe")]
    pub zcode_exe: String,
    /// 素材套件名（<userData>/pets/<名>-animation/）；空串 = 不启用套件。
    /// 只影响素材的解析顺序（散装 → 套件 → 内置，同名用户优先）；目录不存在由
    /// 主进程扫描时兜底（告警 + 按空串处理），这里不校验存在性。
    #[serde(rename = "assetPack")]
    pub asset_pack: String,
    /// tokens 速度角标（⚡ 42 tok/s）：数据来自对 ZCode 用量库的只读轮询。
    /// 关掉只隐藏角标——轮询照跑，对用量库永远零写入。
    #[serde(rename = "tokenSpeed")]
    pub token_speed: TokenSpeedConfig,
    /// 渲染性能（空闲降帧）
    pub performance: PerformanceConfig,
    /// 启动方式（随 ZCode 启动开关）
    pub startup: StartupConfig,
    /// 字体：宠物窗与设置页分开设置
    pub fonts: FontsConfig,
    /// 语音播报（台词语音包）
    pub voice: VoiceConfig,
    /// 台词 → 语音显式关联表（设置页里用户逐句指定；程序不做任何文件名推导）。
    /// 外层键 = 状态名（WORK_STATES 的 as_str），内层键 = 台词原文、值 = 片段文件名
    /// （在「内置 ∪ 当前声音包」合并池里找）。台词改了键失配、片段名不存在（含停用），
    /// 都按「未关联」处理（运行期回落随机抽）；无此键 = 全部随机。
    #[serde(rename = "voiceLineBindings", default)]
    pub voice_line_bindings: VoiceLineBindings,
    /// 默认内容停用清单（默认台词 / 内置语音只停用不删除，见 struct 注释）。
    #[serde(rename = "disabledDefaults", default)]
    pub disabled_defaults: DisabledDefaults,
}

/// 台词 → 语音关联表：状态名 → (台词原文 → 片段文件名)。BTreeMap 保证遍历序稳定
/// （设置页草稿镜像与 collect_patch 都按同一序写出，diff 干净）。
pub type VoiceLineBindings = BTreeMap<String, BTreeMap<String, String>>;

/// 默认内容的停用清单（2026-12-31 用户定则：默认台词/内置语音**不可删除**，只能停用；
/// 只有用户新增的才可删）。停用的台词不参与随机抽取、停用的内置语音不进随机池，
/// 都可以再启用——内容原样保留，删除只发生在用户自己加的东西上。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DisabledDefaults {
    /// 停用的默认台词：状态名 → 台词原文列表。
    #[serde(default)]
    pub texts: BTreeMap<String, Vec<String>>,
    /// 停用的内置语音：状态名 → 片段文件名列表。
    #[serde(default)]
    pub clips: BTreeMap<String, Vec<String>>,
}

impl DisabledDefaults {
    /// 某状态下的停用台词清单（无记录 → 空切片）。
    pub fn texts_of(&self, state: &str) -> &[String] {
        self.texts.get(state).map(Vec::as_slice).unwrap_or(&[])
    }
    /// 某状态下的停用语音清单（无记录 → 空切片）。
    pub fn clips_of(&self, state: &str) -> &[String] {
        self.clips.get(state).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// 静止位置（宠物包围盒左上角，屏幕 DIP）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

/// 运行时状态（userData/state.json）——**不是**用户偏好，不进 config.jsonc：
/// 朝向和上次位置由主进程在拖拽/抛掷停稳后防抖写盘，频率远高于设置变更，
/// 混进 config.jsonc 会把用户手写的注释反复重写掉。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PetState {
    /// 上次停留位置（宠物包围盒左上角，屏幕 DIP）；None = 没有记录，启动按 position 角落锚定。
    #[serde(rename = "lastPosition")]
    pub last_position: Option<Position>,
    pub facing: PetFacing,
    /// 设置窗上次关闭时的外框左上角（屏幕 DIP）；None = 从未记录（首次打开居中主屏）。
    #[serde(rename = "settingsWindowPosition", default, skip_serializing_if = "Option::is_none")]
    pub settings_window_position: Option<Position>,
}

// ---------- JSONC 解析 ----------

/// 仅删除字符串之外的 JSONC 注释，保留字符串转义与相邻 JSON token 的分隔
/// （照搬 dsh-pet 的实现：块注释只抹字符保换行，行注释整行换空格）。
/// 语法错误返回 Err（调用方决定告警还是回落）。
pub fn strip_jsonc(src: &str) -> Result<String, String> {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut in_string = false;
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if ch == '\\' {
                if let Some(&next) = chars.peek() {
                    out.push(next);
                    chars.next();
                }
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
            out.push(ch);
        } else if ch == '/' && chars.peek() == Some(&'/') {
            out.push(' ');
            // 行注释整行换空格：吃到换行前（换行符本身保留在原位）
            while let Some(&next) = chars.peek() {
                if next == '\r' || next == '\n' {
                    break;
                }
                chars.next();
            }
        } else if ch == '/' && chars.peek() == Some(&'*') {
            chars.next(); // 消费 '*'
            // 块注释：找 */；找不到 = 语法错误
            let mut body = String::new();
            let mut end = false;
            while let Some(c) = chars.next() {
                if c == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    end = true;
                    break;
                }
                body.push(c);
            }
            if !end {
                return Err("Unterminated JSONC block comment".into());
            }
            // 只抹字符保换行（`/ *` 与正文全部替换成空格）
            for c in body.chars() {
                out.push(if c == '\r' || c == '\n' { c } else { ' ' });
            }
            out.push_str("  "); // '/*' 与 '*/' 各占两字符的占位（对齐 TS 的 slice+replace 宽度语义）
        } else {
            out.push(ch);
        }
    }
    Ok(out.trim().to_string())
}

/// 解析 JSONC 文本为普通对象；语法错误 / 顶层非对象返回 Err。
pub fn parse_jsonc_text(src: &str) -> Result<Map<String, Value>, String> {
    let stripped = strip_jsonc(src)?;
    let raw: Value = serde_json::from_str(&stripped).map_err(|e| e.to_string())?;
    match raw {
        Value::Object(map) => Ok(map),
        _ => Err("JSONC 顶层必须是对象".into()),
    }
}

// ---------- 校验（读取侧与设置页保存侧共用同一份规则） ----------

fn is_finite_num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|f| f.is_finite())
}
fn is_non_empty_str(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}
/// 非空字符串数组；empty_ok=false 时空数组也非法（点击池/文案池空了没有意义）。
fn is_str_array(v: &Value, empty_ok: bool) -> bool {
    match v.as_array() {
        Some(arr) if empty_ok || !arr.is_empty() => arr.iter().all(|s| s.is_string() && !s.as_str().unwrap().is_empty()),
        _ => false,
    }
}

const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-left", "bottom-right"];

fn is_pet_field(v: &Value) -> bool {
    let Some(obj) = v.as_object() else { return false };
    let Some(scale) = is_finite_num(obj.get("scale").unwrap_or(&Value::Null)) else {
        return false;
    };
    if !(PET_SCALE_MIN..=PET_SCALE_MAX).contains(&scale) {
        return false;
    }
    let Some(pos) = obj.get("position").and_then(|p| p.as_object()) else {
        return false;
    };
    let Some(corner) = pos.get("corner").and_then(|c| c.as_str()) else {
        return false;
    };
    if !CORNERS.contains(&corner) {
        return false;
    }
    if !is_finite_num(pos.get("marginX").unwrap_or(&Value::Null)).is_some() {
        return false;
    }
    if !is_finite_num(pos.get("marginY").unwrap_or(&Value::Null)).is_some() {
        return false;
    }
    obj.get("persistPosition").is_some_and(|p| p.is_boolean())
}

/// 物理段校验与 dsh 同口径（gravity ≥ 0、restitution ∈ [0,1]、throwPower > 0）。
fn is_physics_field(v: &Value) -> bool {
    let Some(obj) = v.as_object() else { return false };
    let g = is_finite_num(obj.get("gravity").unwrap_or(&Value::Null));
    let r = is_finite_num(obj.get("restitution").unwrap_or(&Value::Null));
    let f = is_finite_num(obj.get("groundFriction").unwrap_or(&Value::Null));
    let p = is_finite_num(obj.get("throwPower").unwrap_or(&Value::Null));
    match (g, r, f, p) {
        (Some(g), Some(r), Some(f), Some(p)) => {
            g >= 0.0 && (0.0..=1.0).contains(&r) && f >= 0.0 && p > 0.0
                && obj.get("ceilingBounce").is_some_and(|c| c.is_boolean())
        }
        _ => false,
    }
}

fn is_weights_field(v: &Value) -> bool {
    let Some(obj) = v.as_object() else { return false };
    ["idle", "turn", "move"].iter().all(|key| {
        is_finite_num(obj.get(*key).unwrap_or(&Value::Null)).is_some_and(|w| w >= 0.0)
    })
}

fn is_animations_field(v: &Value) -> bool {
    let Some(obj) = v.as_object() else { return false };
    for key in ["idle", "turn", "drag", "moveLeft", "moveRight"] {
        if is_non_empty_str(obj.get(key).unwrap_or(&Value::Null)).is_none() {
            return false;
        }
    }
    if !is_str_array(obj.get("clickResponses").unwrap_or(&Value::Null), false) {
        return false;
    }
    if !is_str_array(obj.get("randomActions").unwrap_or(&Value::Null), false) {
        return false;
    }
    if !is_str_array(obj.get("noMirror").unwrap_or(&Value::Null), true) {
        return false;
    }
    // 七档必须写全：少一档渲染端播 undefined 动画，等于静默坏一个工作状态
    let Some(events) = obj.get("events").and_then(|e| e.as_object()) else {
        return false;
    };
    WORK_STATES.iter().all(|s| {
        is_non_empty_str(events.get(s.as_str()).unwrap_or(&Value::Null)).is_some()
    })
}

fn is_texts_field(v: &Value) -> bool {
    let Some(obj) = v.as_object() else { return false };
    WORK_STATES.iter().all(|s| is_str_array(obj.get(s.as_str()).unwrap_or(&Value::Null), false))
}

fn is_token_speed_field(v: &Value) -> bool {
    v.as_object().is_some_and(|o| o.get("enabled").is_some_and(|e| e.is_boolean()))
}

fn is_startup_field(v: &Value) -> bool {
    v.as_object()
        .and_then(|o| o.get("withZcode"))
        .is_some_and(|b| b.is_boolean())
}

fn is_performance_field(v: &Value) -> bool {
    v.as_object()
        .and_then(|o| o.get("idleFps"))
        .and_then(|f| f.as_u64())
        .is_some_and(|fps| (10..=60).contains(&fps))
}

/// 单个字体槽位取值：builtin / system-default / system:<非空名称>。
pub fn font_choice_valid(choice: &str) -> bool {
    choice == "builtin"
        || choice == "system-default"
        || choice.strip_prefix("system:").is_some_and(|name| !name.trim().is_empty())
}

fn is_fonts_field(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    ["pet", "settings"].iter().all(|key| {
        o.get(*key)
            .and_then(|c| c.as_str())
            .is_some_and(font_choice_valid)
    })
}

fn is_voice_field(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    if !o.get("enabled").is_some_and(|b| b.is_boolean()) {
        return false;
    }
    let Some(volume) = o.get("volume").and_then(|f| f.as_u64()) else {
        return false;
    };
    if volume > 100 {
        return false;
    }
    let Some(ms) = o.get("minIntervalMs").and_then(|f| f.as_u64()) else {
        return false;
    };
    if ms > 600_000 {
        return false; // 上限 10 分钟，防手滑写出天文数字把限流变成永久静音
    }
    o.get("pack").is_some_and(|p| p.is_string())
}

/// 台词→语音关联表：外层键必须是合法状态名（拼错的状态永远匹配不上，直接拒），
/// 内层键值都是非空字符串（台词原文 / 片段文件名）；空表合法（= 全部随机）。
fn is_bindings_field(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    o.iter().all(|(state, inner)| {
        WORK_STATES.iter().any(|w| w.as_str() == state)
            && inner.as_object().is_some_and(|m| {
                m.iter().all(|(line, clip)| {
                    !line.is_empty() && clip.is_string() && !clip.as_str().unwrap().is_empty()
                })
            })
    })
}

/// 默认内容停用清单：texts / clips 两个子表各自是「合法状态名 → 非空字符串数组」；
/// 未知子键不认（这份只由设置页写出）；空对象合法（= 什么都不停用）。
fn is_disabled_field(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    o.iter().all(|(key, inner)| {
        matches!(key.as_str(), "texts" | "clips")
            && inner.as_object().is_some_and(|m| {
                m.iter().all(|(state, arr)| {
                    WORK_STATES.iter().any(|w| w.as_str() == state)
                        && is_str_array(arr, true)
                })
            })
    })
}

/// 顶层字段校验入口：合法返回 true。设置页保存与读取合并共用，不各写一套。
pub fn config_field_valid(key: &str, value: &Value) -> bool {
    match key {
        "pet" => is_pet_field(value),
        "physics" => is_physics_field(value),
        "animationWeights" => is_weights_field(value),
        "animations" => is_animations_field(value),
        "workStatusTexts" => is_texts_field(value),
        "zcodeExe" => value.is_string(),
        "assetPack" => value.is_string(),
        "tokenSpeed" => is_token_speed_field(value),
        "performance" => is_performance_field(value),
        "startup" => is_startup_field(value),
        "fonts" => is_fonts_field(value),
        "voice" => is_voice_field(value),
        "voiceLineBindings" => is_bindings_field(value),
        "disabledDefaults" => is_disabled_field(value),
        _ => false, // 未知顶层字段一律不认（也不透传进成品）
    }
}

/// 已知的顶层字段清单（合并与保存透传都按这份走）。
pub const CONFIG_KEYS: [&str; 14] = [
    "pet",
    "physics",
    "animationWeights",
    "animations",
    "workStatusTexts",
    "zcodeExe",
    "assetPack",
    "tokenSpeed",
    "performance",
    "startup",
    "fonts",
    "voice",
    "voiceLineBindings",
    "disabledDefaults",
];

/// 断言一份原始对象是**完整合法**的配置（内置默认文件用；非法即安装损坏，直接抛）。
/// 与 config_field_valid 的区别：前者认「单段」，这里要求所有段齐全——内置默认必须填满
/// 所有字段，否则用户层永远补不回缺省值。
pub fn assert_complete_config(raw: &Map<String, Value>) -> Result<PetConfig, String> {
    for key in CONFIG_KEYS {
        let Some(v) = raw.get(key) else {
            return Err(format!("内置默认配置缺 {key} 段"));
        };
        if !config_field_valid(key, v) {
            return Err(format!("内置默认配置的 {key} 段非法"));
        }
    }
    // 校验过的原始 JSON → 类型化配置（serde 直取；语义已由上面的校验保证）
    serde_json::from_value(Value::Object(raw.clone())).map_err(|e| format!("配置映射失败：{e}"))
}

/// 合并一层的内部动作：合法则 serde 映射进对应类型。
fn section_value<T: serde::de::DeserializeOwned>(v: &Value) -> Option<T> {
    serde_json::from_value(v.clone()).ok()
}

/// 默认 ← 用户层合并：顶层逐字段（没写 → 默认；写了非法 → 告警 + 默认）。
/// 用户层整体不是对象（解析失败）→ 原样返回默认（告警由调用方在读文件时发，这里不重复）。
/// 未知顶层字段被忽略（成品只含已知字段）。
pub fn merge_config(base: &PetConfig, overlay: Option<&Map<String, Value>>, mut warn: impl FnMut(&str)) -> PetConfig {
    let Some(overlay) = overlay else {
        return base.clone();
    };
    let mut out = base.clone();
    for (key, raw) in overlay {
        if raw == &Value::Null {
            continue; // 没写：静默取默认（结构性常态，不告警）
        }
        // 每段用自己的校验窄化；显式写了但非法 → 告警 + 保留默认
        match key.as_str() {
            "pet" => {
                if config_field_valid("pet", raw)
                    && let Some(v) = section_value::<PetSection>(raw) {
                        out.pet = v;
                        continue;
                    }
                warn("配置 pet 段非法，已取默认值");
            }
            "physics" => {
                if config_field_valid("physics", raw)
                    && let Some(v) = section_value::<PhysicsParams>(raw) {
                        out.physics = v;
                        continue;
                    }
                warn("配置 physics 段非法，已取默认值");
            }
            "animationWeights" => {
                if config_field_valid("animationWeights", raw)
                    && let Some(v) = section_value::<RollWeights>(raw) {
                        out.animation_weights = v;
                        continue;
                    }
                warn("配置 animationWeights 段非法，已取默认值");
            }
            "animations" => {
                if config_field_valid("animations", raw)
                    && let Some(v) = section_value::<AnimationsConfig>(raw) {
                        out.animations = v;
                        continue;
                    }
                warn("配置 animations 段非法，已取默认值");
            }
            "workStatusTexts" => {
                if config_field_valid("workStatusTexts", raw)
                    && let Some(v) = section_value::<WorkStatusTexts>(raw) {
                        out.work_status_texts = v;
                        continue;
                    }
                warn("配置 workStatusTexts 段非法，已取默认值");
            }
            "zcodeExe" => {
                if let Some(s) = raw.as_str() {
                    out.zcode_exe = s.to_string();
                } else {
                    warn("配置 zcodeExe 非法，已取默认值");
                }
            }
            "assetPack" => {
                if let Some(s) = raw.as_str() {
                    out.asset_pack = s.to_string();
                } else {
                    warn("配置 assetPack 非法，已取默认值");
                }
            }
            "tokenSpeed" => {
                if config_field_valid("tokenSpeed", raw)
                    && let Some(v) = section_value::<TokenSpeedConfig>(raw) {
                        out.token_speed = v;
                        continue;
                    }
                warn("配置 tokenSpeed 段非法，已取默认值");
            }
            "performance" => {
                if config_field_valid("performance", raw)
                    && let Some(v) = section_value::<PerformanceConfig>(raw) {
                        out.performance = v;
                        continue;
                    }
                warn("配置 performance 段非法，已取默认值");
            }
            "startup" => {
                if config_field_valid("startup", raw)
                    && let Some(v) = section_value::<StartupConfig>(raw) {
                        out.startup = v;
                        continue;
                    }
                warn("配置 startup 段非法，已取默认值");
            }
            "fonts" => {
                if config_field_valid("fonts", raw)
                    && let Some(v) = section_value::<FontsConfig>(raw) {
                        out.fonts = v;
                        continue;
                    }
                warn("配置 fonts 段非法，已取默认值");
            }
            "voice" => {
                if config_field_valid("voice", raw)
                    && let Some(v) = section_value::<VoiceConfig>(raw) {
                        out.voice = v;
                        continue;
                    }
                warn("配置 voice 段非法，已取默认值");
            }
            "voiceLineBindings" => {
                if config_field_valid("voiceLineBindings", raw)
                    && let Some(v) = section_value::<VoiceLineBindings>(raw) {
                        out.voice_line_bindings = v;
                        continue;
                    }
                warn("配置 voiceLineBindings 段非法，已取默认值");
            }
            "disabledDefaults" => {
                if config_field_valid("disabledDefaults", raw)
                    && let Some(v) = section_value::<DisabledDefaults>(raw) {
                        out.disabled_defaults = v;
                        continue;
                    }
                warn("配置 disabledDefaults 段非法，已取默认值");
            }
            _ => {} // 未知顶层字段：忽略（成品只含已知字段）
        }
    }
    out
}

/// 设置页保存的白名单重建（dsh 语义：**传了才算白名单**）：
///   - 提交里**真的带了**的管理字段（pet/physics/animationWeights/workStatusTexts/zcodeExe）
///     → 校验后写入；带了但非法 → 返回 None（调用方回错误给设置页，绝不落半份配置）；
///   - 提交里没带的字段（含设置页不管理的 animations 等手改高级配置）→ 从磁盘现有
///     用户层原样透传——否则设置页每保存一次，用户手改的动画池/漏传的字段就被抹回默认一次。
pub fn build_user_config(patch: Option<&Map<String, Value>>, existing: Option<&Map<String, Value>>) -> Option<Map<String, Value>> {
    let patch = patch?;
    let mut out = Map::new();
    for key in CONFIG_KEYS {
        if let Some(own) = patch.get(key) {
            if own == &Value::Null {
                continue;
            }
            if !config_field_valid(key, own) {
                return None;
            }
            out.insert(key.to_string(), own.clone());
            continue;
        }
        // 没提交的已知字段：磁盘上写了什么就保留什么（没写则该键不出现在用户层）
        if let Some(v) = existing.and_then(|e| e.get(key)) {
            out.insert(key.to_string(), v.clone());
        }
    }
    // 已知字段之外的顶层键（未来新增的手改字段）也原样带过，不丢弃用户内容
    if let Some(existing) = existing {
        for (key, v) in existing {
            if !CONFIG_KEYS.contains(&key.as_str()) {
                out.insert(key.clone(), v.clone());
            }
        }
    }
    Some(out)
}

// ---------- ≤0.3.7 用户层台词表升级 ----------

/// ≤0.3.7 的出厂台词（短句版，3 句/档；下标 = `WORK_STATES` 顺序）。
///
/// 0.3.8 起出厂台词整表换成口播长句、语音按新台词合成；而旧版设置页**每次保存**都把整份
/// `workStatusTexts` 写进用户层，升级后整段替换会让气泡永远停在旧句、语音全部对不上。
/// 这份常量只给 [`migrate_legacy_work_texts`] 认「哪句是没改过的旧默认句」，以后不要跟着改。
const LEGACY_DEFAULT_TEXTS_0_3_7: [&[&str]; 7] = [
    &["我在这儿蹲着，有事喊我", "今天也要加油鸭", "闲着也是闲着……打个滚"],
    &["让我想想……", "正在把你的需求翻译成人话", "捋一捋思路"],
    &["干活ing，别催", "我在忙，马上好", "搬砖中🧱"],
    &["整理一下结果……", "让我看看成果", "这步成了，收个尾"],
    &["等你点头呢", "这事儿要你拍板", "喂——需要你批准一下"],
    &["手滑了，再来一次", "出了点小岔子", "没搞砸没搞砸，再试试"],
    &["搞定！", "收工～", "这波不亏"],
];

/// ≤0.3.7 用户层台词表的一次性升级（纯函数）：返回迁移后的用户层；不需要迁移 → None。
///
/// 先把每档台词拆成「旧出厂句」和「用户自己写的句子」：
///   - 整个台词表里没有一句旧出厂句 → 不动（None）；
///   - 有旧出厂句、但没有任何用户句 → 丢掉用户层的 `workStatusTexts`，回落新出厂台词
///     （语音按新台词合成，开口就能对上）；
///   - 有用户句 → 写齐 7 档：每档 = 新出厂台词 + 该档的用户句。旧出厂句没有任何语音，
///     留着只会气泡和嘴上说的对不上。（台词段整段替换且校验要求 7 档齐全，所以不能
///     只留有用户句的那几档。）
///
/// 只认旧版写出的用户层：新版设置页保存一定带 `voice` / `voiceLineBindings` /
/// `disabledDefaults` 三个键，旧版从来不写——有其中任何一个就不动（已是新口径）。
/// 幂等：迁移后的用户层不再含旧出厂句，下次启动原样返回 None。
pub fn migrate_legacy_work_texts(overlay: &Map<String, Value>, defaults: &PetConfig) -> Option<Map<String, Value>> {
    if ["voice", "voiceLineBindings", "disabledDefaults"]
        .iter()
        .any(|k| overlay.contains_key(*k))
    {
        return None;
    }
    let texts = overlay.get("workStatusTexts")?.as_object()?;
    // 每档的用户句（下标 = WORK_STATES 顺序）；缺档按「没写」处理
    let mut custom_of: Vec<Vec<String>> = Vec::with_capacity(WORK_STATES.len());
    let mut saw_legacy = false;
    for (i, w) in WORK_STATES.iter().enumerate() {
        let Some(lines) = texts.get(w.as_str()).and_then(Value::as_array) else {
            custom_of.push(Vec::new());
            continue;
        };
        // 元素不全是字符串 = 结构不对：这层不迁移，交给正常合并去告警/回落
        // （重写会把它修成合法，等于替用户吞掉一条本该看到的告警）
        let lines = lines.iter().map(Value::as_str).collect::<Option<Vec<_>>>()?;
        // 触发条件只认**已退役**的旧出厂句（不在当前出厂台词表里的）。两版共有的句子
        // 算不上「旧」：否则迁移后的用户层里留着它，下次启动又会被认成还没迁，反复重写。
        let legacy = LEGACY_DEFAULT_TEXTS_0_3_7[i];
        let current = defaults.work_status_texts.of(*w);
        let retired: Vec<&str> = legacy
            .iter()
            .copied()
            .filter(|l| !current.iter().any(|s| s.as_str() == *l))
            .collect();
        saw_legacy |= lines.iter().any(|l| retired.contains(l));
        custom_of.push(
            lines
                .iter()
                .filter(|l| !legacy.contains(l))
                .map(|l| (*l).to_string())
                .collect(),
        );
    }
    if !saw_legacy {
        return None;
    }
    let mut out = overlay.clone();
    if !custom_of.iter().flatten().any(|c| !c.is_empty()) {
        out.remove("workStatusTexts");
        return Some(out);
    }
    let mut next_texts = Map::new();
    for (i, w) in WORK_STATES.iter().enumerate() {
        let mut merged: Vec<Value> = defaults
            .work_status_texts
            .of(*w)
            .iter()
            .map(|s| Value::String(s.clone()))
            .collect();
        for c in &custom_of[i] {
            let v = Value::String(c.clone());
            if !merged.contains(&v) {
                merged.push(v);
            }
        }
        next_texts.insert(w.as_str().to_string(), Value::Array(merged));
    }
    out.insert("workStatusTexts".to_string(), Value::Object(next_texts));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// 仓库里的内置默认文件（crates/core → rust → zcode-pet 仓库根，共上溯三级）。
    fn default_file() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("assets")
            .join("config.default.jsonc")
    }

    /// 读内置默认并断言完整合法——多数用例以它为合并基座。
    fn load_defaults() -> PetConfig {
        let src = std::fs::read_to_string(default_file()).expect("读 config.default.jsonc 失败");
        let raw = parse_jsonc_text(&src).expect("默认文件必须是合法 JSONC");
        assert_complete_config(&raw).expect("默认文件必须完整合法")
    }

    fn obj(v: &Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap_or_default()
    }

    // ---------- JSONC 解析 ----------

    #[test]
    fn strip_jsonc_剥行注释与块注释_保留字符串里的斜杠() {
        let src = r#"{
  // 行注释
  "a": "http://x", /* 块
  注释 */
  "b": "// 不是注释"
}"#;
        let parsed = parse_jsonc_text(src).unwrap();
        assert_eq!(parsed.get("a").and_then(|v| v.as_str()), Some("http://x"));
        assert_eq!(parsed.get("b").and_then(|v| v.as_str()), Some("// 不是注释"));
    }

    #[test]
    fn strip_jsonc_字符串里的转义引号不提前闭合() {
        let src = r#"{"a": "he said \"hi // there\"", "b": 1}"#;
        let parsed = parse_jsonc_text(src).unwrap();
        assert_eq!(parsed.get("a").and_then(|v| v.as_str()), Some("he said \"hi // there\""));
        assert_eq!(parsed.get("b").and_then(|v| v.as_i64()), Some(1));
    }

    #[test]
    fn parse_jsonc_text_顶层非对象抛错() {
        assert!(parse_jsonc_text("[1, 2]").is_err());
        assert!(parse_jsonc_text("42").is_err());
    }

    // ---------- 内置默认（唯一默认值来源，必须永远合法） ----------

    #[test]
    fn 内置默认配置完整且合法() {
        let cfg = load_defaults();
        // 抽查几个与旧硬编码对齐的锚点：这些值来自 M1 手感调优，被无意改掉应亮红灯
        assert_eq!(cfg.pet.scale, 100.0);
        assert_eq!(cfg.physics.gravity, 1400.0);
        assert_eq!(cfg.animation_weights.idle, 62.0);
        assert_eq!(cfg.animations.events.result, "look");
        // 口播口径（≥9 字、尾音语气词）改版后的锚点，改文案时这里要跟着换
        assert_eq!(cfg.work_status_texts.done[0], "搞定啦，主人快来看看成果");
        assert_eq!(cfg.asset_pack, ""); // 5.4：默认不启用套件（散装目录仍生效）
        assert!(cfg.startup.with_zcode); // 默认随 ZCode 启动（保持原有行为）
    }

    // ---------- 合并语义 ----------

    #[test]
    fn 用户层没写的字段静默取默认() {
        let base = load_defaults();
        let overlay = obj(&serde_json::json!({"zcodeExe": "D:/ZCode.exe"}));
        let out = merge_config(&base, Some(&overlay), |_| {});
        assert_eq!(out.zcode_exe, "D:/ZCode.exe");
        assert_eq!(out.pet.scale, base.pet.scale);
        assert_eq!(out.animations.idle, base.animations.idle);
    }

    #[test]
    fn 对象字段整段替换_缺的子键不从默认补回() {
        let base = load_defaults();
        // 只写 scale 不写 position/persistPosition → 整段用自己的，但该段本身必须完整才合法
        let overlay = obj(&serde_json::json!({
            "pet": {"scale": 80, "position": {"corner": "top-left", "marginX": 10, "marginY": 10}, "persistPosition": false},
        }));
        let out = merge_config(&base, Some(&overlay), |_| {});
        assert_eq!(out.pet.scale, 80.0);
        assert_eq!(out.pet.position.corner, Corner::TopLeft);
        assert!(!out.pet.persist_position);
        // 残缺段（缺 persistPosition）→ 非法 → 整段回落默认 + 告警
        let mut warned = 0;
        let overlay2 = obj(&serde_json::json!({
            "pet": {"scale": 80, "position": {"corner": "top-left", "marginX": 10, "marginY": 10}},
        }));
        let out2 = merge_config(&base, Some(&overlay2), |_| warned += 1);
        assert_eq!(out2.pet.scale, base.pet.scale);
        // scale 超出 [25, 400] 同样整段非法
        let overlay3 = obj(&serde_json::json!({
            "pet": {"scale": 9999, "position": {"corner": "top-left", "marginX": 10, "marginY": 10}, "persistPosition": true},
        }));
        let out3 = merge_config(&base, Some(&overlay3), |_| {});
        assert_eq!(out3.pet.scale, base.pet.scale);
        assert_eq!(warned, 1);
    }

    #[test]
    fn 显式写了但非法_告警加回落默认() {
        let base = load_defaults();
        let overlay = obj(&serde_json::json!({
            "physics": {"gravity": -1, "restitution": 0.78, "groundFriction": 2.5, "ceilingBounce": true, "throwPower": 1},
            "animationWeights": {"idle": 62, "turn": -5, "move": 8},
            "zcodeExe": 123,
        }));
        let mut warned = 0;
        let out = merge_config(&base, Some(&overlay), |_| warned += 1);
        assert_eq!(out.physics.gravity, base.physics.gravity);
        assert_eq!(out.animation_weights.turn, base.animation_weights.turn);
        assert_eq!(out.zcode_exe, "");
        assert_eq!(warned, 3);
    }

    #[test]
    fn 用户层整体不是对象_原样返回默认() {
        let base = load_defaults();
        assert_eq!(merge_config(&base, None, |_| {}), base);
    }

    #[test]
    fn events_缺一档即整段非法() {
        let base = load_defaults();
        let mut broken = serde_json::to_value(&base.animations).unwrap();
        let events = broken.get_mut("events").unwrap().as_object_mut().unwrap();
        events.remove("waiting");
        let overlay = obj(&serde_json::json!({ "animations": broken }));
        assert!(!config_field_valid("animations", &overlay["animations"]));
        let out = merge_config(&base, Some(&overlay), |_| {});
        assert_eq!(out.animations.events.waiting, "waiting");
    }

    #[test]
    fn asset_pack_没写取默认空串_非字符串告警回落() {
        let base = load_defaults();
        let overlay = obj(&serde_json::json!({"assetPack": "demo"}));
        let out = merge_config(&base, Some(&overlay), |_| {});
        assert_eq!(out.asset_pack, "demo");
        let mut warned = 0;
        let overlay2 = obj(&serde_json::json!({"assetPack": 3}));
        let out2 = merge_config(&base, Some(&overlay2), |_| warned += 1);
        assert_eq!(out2.asset_pack, "");
        assert_eq!(warned, 1);
    }

    #[test]
    fn token_speed_默认开_整段替换_非法回落() {
        let base = load_defaults();
        assert!(base.token_speed.enabled); // 默认开：这是功能主开关
        let overlay = obj(&serde_json::json!({"tokenSpeed": {"enabled": false}}));
        let out = merge_config(&base, Some(&overlay), |_| {});
        assert!(!out.token_speed.enabled);
        let mut warned = 0;
        let overlay2 = obj(&serde_json::json!({"tokenSpeed": {"enabled": "yes"}}));
        let out2 = merge_config(&base, Some(&overlay2), |_| warned += 1);
        assert!(out2.token_speed.enabled);
        assert_eq!(warned, 1);
        assert!(config_field_valid("tokenSpeed", &serde_json::json!({"enabled": false})));
        assert!(!config_field_valid("tokenSpeed", &serde_json::json!({"enabled": 1})));
        assert!(!config_field_valid("tokenSpeed", &Value::Null));
    }

    #[test]
    fn performance_默认空闲24_范围10到60_非法回落() {
        let base = load_defaults();
        assert_eq!(base.performance.idle_fps, 24); // 默认 24：肉眼基本无感，省 ~20% 渲染开销
        let overlay = obj(&serde_json::json!({"performance": {"idleFps": 30}}));
        let out = merge_config(&base, Some(&overlay), |_| {});
        assert_eq!(out.performance.idle_fps, 30); // 30 = 不降帧（回满素材帧率）
        // 边界：10 与 60 合法，9 / 61 / 浮点 / 缺字段非法
        assert!(config_field_valid("performance", &serde_json::json!({"idleFps": 10})));
        assert!(config_field_valid("performance", &serde_json::json!({"idleFps": 60})));
        assert!(!config_field_valid("performance", &serde_json::json!({"idleFps": 9})));
        assert!(!config_field_valid("performance", &serde_json::json!({"idleFps": 61})));
        assert!(!config_field_valid("performance", &serde_json::json!({"idleFps": 24.5})));
        assert!(!config_field_valid("performance", &serde_json::json!({})));
        let mut warned = 0;
        let overlay2 = obj(&serde_json::json!({"performance": {"idleFps": 120}}));
        let out2 = merge_config(&base, Some(&overlay2), |_| warned += 1);
        assert_eq!(out2.performance.idle_fps, 24);
        assert_eq!(warned, 1);
    }

    #[test]
    fn fonts_双槽位默认内置_取值校验与非法回落() {
        let base = load_defaults();
        assert_eq!(base.fonts.pet, "builtin");
        assert_eq!(base.fonts.settings, "builtin");
        // 两个槽位互不影响
        let overlay = obj(&serde_json::json!({
            "fonts": {"pet": "system-default", "settings": "system:Microsoft YaHei & Microsoft YaHei UI"}
        }));
        let out = merge_config(&base, Some(&overlay), |_| {});
        assert_eq!(out.fonts.pet, "system-default");
        assert_eq!(out.fonts.settings, "system:Microsoft YaHei & Microsoft YaHei UI");
        // 合法取值
        assert!(config_field_valid(
            "fonts",
            &serde_json::json!({"pet": "builtin", "settings": "system-default"})
        ));
        assert!(config_field_valid(
            "fonts",
            &serde_json::json!({"pet": "system:Arial", "settings": "builtin"})
        ));
        // 非法：缺槽位 / 空 system 名 / 未知取值 / 非字符串
        assert!(!config_field_valid("fonts", &serde_json::json!({"pet": "builtin"})));
        assert!(!config_field_valid(
            "fonts",
            &serde_json::json!({"pet": "system:", "settings": "builtin"})
        ));
        assert!(!config_field_valid(
            "fonts",
            &serde_json::json!({"pet": "system:  ", "settings": "builtin"})
        ));
        assert!(!config_field_valid(
            "fonts",
            &serde_json::json!({"pet": "comic-sans", "settings": "builtin"})
        ));
        assert!(!config_field_valid(
            "fonts",
            &serde_json::json!({"pet": 1, "settings": "builtin"})
        ));
        let mut warned = 0;
        let bad = obj(&serde_json::json!({"fonts": {"pet": "nope", "settings": "builtin"}}));
        let out2 = merge_config(&base, Some(&bad), |_| warned += 1);
        assert_eq!(out2.fonts, FontsConfig::default());
        assert_eq!(warned, 1);
    }

    #[test]
    fn startup_默认随zcode启动_整段替换_非法回落() {
        let base = load_defaults();
        assert!(base.startup.with_zcode);
        let overlay = obj(&serde_json::json!({"startup": {"withZcode": false}}));
        let out = merge_config(&base, Some(&overlay), |_| {});
        assert!(!out.startup.with_zcode);
        assert!(config_field_valid("startup", &serde_json::json!({"withZcode": true})));
        assert!(!config_field_valid("startup", &serde_json::json!({"withZcode": "false"})));
        assert!(!config_field_valid("startup", &serde_json::json!({})));
        let mut warned = 0;
        let overlay2 = obj(&serde_json::json!({"startup": {"withZcode": 0}}));
        let out2 = merge_config(&base, Some(&overlay2), |_| warned += 1);
        assert!(out2.startup.with_zcode);
        assert_eq!(warned, 1);
    }

    #[test]
    fn voice_默认关_范围校验_非法回落() {
        let base = load_defaults();
        assert!(!base.voice.enabled); // 默认关：出声的桌宠默认不打扰
        assert_eq!(base.voice.volume, 80);
        assert_eq!(base.voice.min_interval_ms, 3000);
        assert_eq!(base.voice.pack, ""); // 默认内置包
        let overlay = obj(&serde_json::json!({
            "voice": {"enabled": true, "volume": 50, "minIntervalMs": 0, "pack": "小狐包"}
        }));
        let out = merge_config(&base, Some(&overlay), |_| {});
        assert!(out.voice.enabled);
        assert_eq!(out.voice.volume, 50);
        assert_eq!(out.voice.min_interval_ms, 0);
        assert_eq!(out.voice.pack, "小狐包");
        // 边界：volume 0/100 合法；minIntervalMs 0 与上限合法；pack 空串合法
        assert!(config_field_valid(
            "voice",
            &serde_json::json!({"enabled": false, "volume": 0, "minIntervalMs": 600000, "pack": ""})
        ));
        assert!(config_field_valid(
            "voice",
            &serde_json::json!({"enabled": true, "volume": 100, "minIntervalMs": 0, "pack": "x"})
        ));
        // 非法：volume 超域 / 负数 / 浮点；间隔超上限；缺字段；enabled 非布尔；pack 缺失/非字符串
        assert!(!config_field_valid(
            "voice",
            &serde_json::json!({"enabled": false, "volume": 101, "minIntervalMs": 0, "pack": ""})
        ));
        assert!(!config_field_valid(
            "voice",
            &serde_json::json!({"enabled": false, "volume": -1, "minIntervalMs": 0, "pack": ""})
        ));
        assert!(!config_field_valid(
            "voice",
            &serde_json::json!({"enabled": false, "volume": 50.5, "minIntervalMs": 0, "pack": ""})
        ));
        assert!(!config_field_valid(
            "voice",
            &serde_json::json!({"enabled": false, "volume": 50, "minIntervalMs": 600001, "pack": ""})
        ));
        assert!(!config_field_valid(
            "voice",
            &serde_json::json!({"enabled": false, "volume": 50, "pack": ""})
        ));
        assert!(!config_field_valid(
            "voice",
            &serde_json::json!({"enabled": "yes", "volume": 50, "minIntervalMs": 0, "pack": ""})
        ));
        assert!(!config_field_valid(
            "voice",
            &serde_json::json!({"enabled": false, "volume": 50, "minIntervalMs": 0})
        ));
        assert!(!config_field_valid(
            "voice",
            &serde_json::json!({"enabled": false, "volume": 50, "minIntervalMs": 0, "pack": 1})
        ));
        assert!(!config_field_valid("voice", &serde_json::json!({})));
        let mut warned = 0;
        let bad = obj(&serde_json::json!({
            "voice": {"enabled": true, "volume": 999, "minIntervalMs": 0, "pack": ""}
        }));
        let out2 = merge_config(&base, Some(&bad), |_| warned += 1);
        assert_eq!(out2.voice, VoiceConfig::default());
        assert_eq!(warned, 1);
    }

    #[test]
    fn voice_line_bindings_默认预关联_合并整段替换_非法回落() {
        // 默认文件出厂预关联：思考中的每句都指到同名 mp3（整段校验见 load_defaults 的 assert_complete_config）
        let base = load_defaults();
        let thinking = base.voice_line_bindings.get("thinking").expect("默认应有 thinking 关联");
        assert_eq!(thinking.len(), base.work_status_texts.thinking.len());
        assert_eq!(
            thinking.get("正在把你的需求翻译成人话").map(String::as_str),
            Some("正在把你的需求翻译成人话.mp3")
        );
        // 用户层写了 → 整段替换（没写的状态不再继承默认关联）
        let overlay = obj(&serde_json::json!({
            "voiceLineBindings": { "done": { "搞定啦，主人快来看看成果": "我的录音.mp3" } }
        }));
        let out = merge_config(&base, Some(&overlay), |_| {});
        assert_eq!(out.voice_line_bindings.get("thinking"), None);
        assert_eq!(
            out.voice_line_bindings.get("done").and_then(|m| m.get("搞定啦，主人快来看看成果")).map(String::as_str),
            Some("我的录音.mp3")
        );
        // 合法：空表（= 全部随机）；非法：状态名拼错 / 内层键空台词 / 值空片段名 / 非字符串值 / 顶层非对象
        assert!(config_field_valid("voiceLineBindings", &serde_json::json!({})));
        assert!(config_field_valid(
            "voiceLineBindings",
            &serde_json::json!({ "idle": { "句子": "1.mp3" } })
        ));
        assert!(!config_field_valid(
            "voiceLineBindings",
            &serde_json::json!({ "thinkingg": { "句子": "1.mp3" } })
        ));
        assert!(!config_field_valid(
            "voiceLineBindings",
            &serde_json::json!({ "idle": { "": "1.mp3" } })
        ));
        assert!(!config_field_valid(
            "voiceLineBindings",
            &serde_json::json!({ "idle": { "句子": "" } })
        ));
        assert!(!config_field_valid(
            "voiceLineBindings",
            &serde_json::json!({ "idle": { "句子": 1 } })
        ));
        assert!(!config_field_valid("voiceLineBindings", &serde_json::json!("关联表")));
        let mut warned = 0;
        let bad = obj(&serde_json::json!({ "voiceLineBindings": { "bad-state": {} } }));
        let out2 = merge_config(&base, Some(&bad), |_| warned += 1);
        assert_eq!(out2.voice_line_bindings, base.voice_line_bindings);
        assert_eq!(warned, 1);
    }

    #[test]
    fn disabled_defaults_默认空_合并整段替换_非法回落() {
        // 默认文件出厂为空（什么都不停用）
        let base = load_defaults();
        assert_eq!(base.disabled_defaults.texts.len(), 0);
        assert_eq!(base.disabled_defaults.clips.len(), 0);
        // 用户层写了 → 整段替换；texts_of/clips_of 取切片
        let overlay = obj(&serde_json::json!({
            "disabledDefaults": {
                "texts": { "idle": ["我在这儿蹲着呢，有事随时喊我"] },
                "clips": { "done": ["搞定啦，主人快来看看成果.mp3"] }
            }
        }));
        let out = merge_config(&base, Some(&overlay), |_| {});
        assert_eq!(out.disabled_defaults.texts_of("idle"), ["我在这儿蹲着呢，有事随时喊我"]);
        assert_eq!(out.disabled_defaults.clips_of("done"), ["搞定啦，主人快来看看成果.mp3"]);
        assert_eq!(out.disabled_defaults.texts_of("done"), &[] as &[String]);
        // 合法：空对象 / 空数组；非法：未知子键 / 状态名拼错 / 非字符串数组元素
        assert!(config_field_valid("disabledDefaults", &serde_json::json!({})));
        assert!(config_field_valid(
            "disabledDefaults",
            &serde_json::json!({ "clips": { "idle": [] } })
        ));
        assert!(!config_field_valid(
            "disabledDefaults",
            &serde_json::json!({ "nope": { "idle": ["x"] } })
        ));
        assert!(!config_field_valid(
            "disabledDefaults",
            &serde_json::json!({ "texts": { "idlee": ["x"] } })
        ));
        assert!(!config_field_valid(
            "disabledDefaults",
            &serde_json::json!({ "texts": { "idle": [""] } })
        ));
        assert!(!config_field_valid("disabledDefaults", &serde_json::json!("停用")));
        let mut warned = 0;
        let bad = obj(&serde_json::json!({ "disabledDefaults": { "texts": "停用表" } }));
        let out2 = merge_config(&base, Some(&bad), |_| warned += 1);
        assert_eq!(out2.disabled_defaults, DisabledDefaults::default());
        assert_eq!(warned, 1);
    }

    #[test]
    fn 旧版用户层台词表_按档升级_没自己写的回落新默认_有自己写的并入新默认() {
        let base = load_defaults();
        let legacy = |i: usize| LEGACY_DEFAULT_TEXTS_0_3_7[i];
        // 旧版设置页保存出来的用户层：旧出厂台词，done 档删了一句、error 档加了自己的一句
        let old = obj(&serde_json::json!({
            "zcodeExe": "D:/ZCode.exe",
            "workStatusTexts": {
                "idle": legacy(0), "thinking": legacy(1), "working": legacy(2),
                "result": legacy(3), "waiting": legacy(4),
                "error": ["手滑了，再来一次", "我自己写的出错台词"],
                "done": ["搞定！", "收工～"]
            }
        }));
        let out = migrate_legacy_work_texts(&old, &base).expect("旧版用户层应被迁移");
        // 只要有一档留了用户句，整段就得 7 档齐全（校验口径）：每档 = 新出厂 + 用户句
        let texts = out["workStatusTexts"].as_object().expect("迁移后写齐 7 档");
        assert_eq!(texts.len(), 7);
        for w in WORK_STATES {
            let got = texts[w.as_str()].as_array().expect("档内是数组");
            let expect: Vec<Value> = base
                .work_status_texts
                .of(w)
                .iter()
                .map(|s| Value::String(s.clone()))
                .collect();
            if w == WorkState::Error {
                let mut with_custom = expect.clone();
                with_custom.push(Value::String("我自己写的出错台词".into()));
                assert_eq!(got, &with_custom);
            } else {
                assert_eq!(got, &expect, "{} 档应等于新出厂台词", w.as_str());
            }
        }
        // 旧出厂句一句不留（它们没有任何语音）；其它键原样保留
        assert!(!out["workStatusTexts"].to_string().contains("搞定！"));
        assert_eq!(out["zcodeExe"], "D:/ZCode.exe");
        // 迁移结果走正常合并：台词是新出厂口径 + 用户句，且不触发任何告警
        let mut warned = 0;
        let cfg = merge_config(&base, Some(&out), |_| warned += 1);
        assert_eq!(warned, 0);
        assert_eq!(cfg.work_status_texts.done, base.work_status_texts.done);
        assert_eq!(cfg.work_status_texts.error.last().unwrap(), "我自己写的出错台词");
        // 幂等：迁移后的用户层再迁一次不动
        assert!(migrate_legacy_work_texts(&out, &base).is_none());
    }

    #[test]
    fn 台词表升级_全没改时整键移除_新版配置_无旧句_结构不对的都不动() {
        let base = load_defaults();
        // 7 档全是旧出厂句（删过几句也算没自定义）→ 整个 workStatusTexts 键丢掉，回落新出厂台词
        let all_legacy = obj(&serde_json::json!({
            "workStatusTexts": {
                "idle": LEGACY_DEFAULT_TEXTS_0_3_7[0], "thinking": LEGACY_DEFAULT_TEXTS_0_3_7[1],
                "working": LEGACY_DEFAULT_TEXTS_0_3_7[2], "result": LEGACY_DEFAULT_TEXTS_0_3_7[3],
                "waiting": LEGACY_DEFAULT_TEXTS_0_3_7[4], "error": LEGACY_DEFAULT_TEXTS_0_3_7[5],
                "done": ["搞定！"]
            }
        }));
        let out = migrate_legacy_work_texts(&all_legacy, &base).expect("应迁移");
        assert!(!out.contains_key("workStatusTexts"));
        let cfg = merge_config(&base, Some(&out), |_| {});
        assert_eq!(cfg.work_status_texts.done[0], "搞定啦，主人快来看看成果");
        // 不动的情况：
        //  ① 新版设置页保存的用户层（带语音三个键），哪怕台词里混着旧句
        let new_style = obj(&serde_json::json!({
            "workStatusTexts": { "done": ["搞定！"] },
            "disabledDefaults": {}
        }));
        assert!(migrate_legacy_work_texts(&new_style, &base).is_none());
        //  ② 没有 workStatusTexts / 不是对象
        assert!(migrate_legacy_work_texts(&obj(&serde_json::json!({ "zcodeExe": "" })), &base).is_none());
        assert!(migrate_legacy_work_texts(&obj(&serde_json::json!({ "workStatusTexts": "坏结构" })), &base).is_none());
        //  ③ 台词全是用户自己写的（没有一句旧出厂句）
        let own = obj(&serde_json::json!({ "workStatusTexts": { "done": ["我的收工"] } }));
        assert!(migrate_legacy_work_texts(&own, &base).is_none());
        //  ④ 元素不全是字符串：结构不对，留给正常合并去告警
        let malformed = obj(&serde_json::json!({ "workStatusTexts": { "done": ["搞定！", 1] } }));
        assert!(migrate_legacy_work_texts(&malformed, &base).is_none());
        // 这份迁移要有意义：每档的旧出厂表里都得有已退役的句子（两版共有的不算）
        for (i, w) in WORK_STATES.iter().enumerate() {
            let current = base.work_status_texts.of(*w);
            assert!(
                LEGACY_DEFAULT_TEXTS_0_3_7[i]
                    .iter()
                    .any(|l| !current.iter().any(|s| s.as_str() == *l)),
                "{} 档的旧出厂句全都还在出厂表里，迁移常量该退役了",
                w.as_str()
            );
        }
    }

    #[test]
    fn build_user_config_保留未提交的_startup_段() {
        let existing = obj(&serde_json::json!({"startup": {"withZcode": false}}));
        let patch = obj(&serde_json::json!({"zcodeExe": ""}));
        let out = build_user_config(Some(&patch), Some(&existing)).expect("应成功");
        assert_eq!(out.get("startup").unwrap()["withZcode"], false);
        let bad = obj(&serde_json::json!({"startup": {"withZcode": 1}}));
        assert!(build_user_config(Some(&bad), None).is_none());
    }

    // ---------- 设置页保存（白名单重建 + 透传保留） ----------

    #[test]
    fn build_user_config_管理字段来自提交_animations_从磁盘透传() {
        let base = load_defaults();
        let mut existing_anim = serde_json::to_value(&base.animations).unwrap();
        existing_anim["idle"] = Value::String("sleep-loop".into());
        let existing = obj(&serde_json::json!({ "animations": existing_anim }));
        let patch = obj(&serde_json::json!({
            "pet": {"scale": 80, "position": {"corner": "top-left", "marginX": 10, "marginY": 10}, "persistPosition": true},
            "zcodeExe": "",
        }));
        let out = build_user_config(Some(&patch), Some(&existing)).expect("应成功");
        assert_eq!(out.get("pet").unwrap()["scale"], 80.0);
        // 设置页不编辑的动画池：磁盘写了什么就带什么（用户手改不被保存抹掉）
        assert_eq!(out.get("animations").unwrap()["idle"], "sleep-loop");
    }

    #[test]
    fn build_user_config_任一管理字段非法_整包拒绝() {
        let bad_pet = obj(&serde_json::json!({
            "pet": {"scale": 9999, "position": {"corner": "top-left", "marginX": 10, "marginY": 10}, "persistPosition": true},
        }));
        assert!(build_user_config(Some(&bad_pet), None).is_none());
        let bad_physics = obj(&serde_json::json!({"physics": {"gravity": "很大"}}));
        assert!(build_user_config(Some(&bad_physics), None).is_none());
        assert!(build_user_config(None, None).is_none());
    }
}
