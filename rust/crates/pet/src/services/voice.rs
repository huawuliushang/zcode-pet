//! 语音播报服务：**按状态类型组织**的语音池 + 后台播放线程。运行期零 TTS。
//!
//! 目录模型（类型名 = core `WORK_STATES` 的 as_str）：
//!   assets/voice/<id>/<类型>/*.mp3       内置声音包（`default` = 默认内置；其他 id 见
//!                                        同目录 packs.json，自带一套专属台词；只读）
//!   <userData>/voices/<包名>/<类型>/*.mp3 用户声音包（设置页里建/导入/编辑）
//! `voice.pack` 取值：空串 = 默认内置包；`builtin:<id>` = 其他内置包；否则用户包名。
//! 状态切换 → 先查台词的显式关联（config `voiceLineBindings`，设置页里逐句指定）：
//! 有关联且片段在当前池里就播它；没关联 / 关联失配（改了台词、切了包）→ 从池子里
//! **随机抽一条**（不与上一条重复）；池空则静音。程序运行期只查表、不做文件名推导——
//! 关联关系完全由用户在设置页里维护。
//! 选中带专属台词的内置包时，台词与片段由 packs.json 显式成对（播放走
//! `active_builtin_clip_for`，不查 voiceLineBindings）——整套文案 + 语音一起换。
//!
//! 编辑语义（对齐 services/user_assets.rs 的「内置只读、用户包可编辑」）：
//! 内置包不可改；新建/导入声音包后在类型分区里「添加语音」「删除」，导出可整包拷出。
//!
//! 线程模型照 usage.rs：单后台线程 + mpsc，频道容量 2（满了直接丢）；最小间隔在
//! 消费侧判定；挂起静音走共享 `mute` 位（UI 置位不入队、播中 50ms 轮询截停尾音）。
//! 播放中来新的试听会打断当前这条（试听要即时反馈），状态播报则排队等当前播完。
//! 音频输出 rodio（cpal→WASAPI），输出流懒初始化——语音默认关，冷启动零影响。

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use zcode_pet_core::rng::Rng;
use zcode_pet_core::types::WORK_STATES;
use zcode_pet_core::user_assets::is_asset_anim_name;
use zcode_pet_core::voice_pack::{
    BuiltinPackDef, DEFAULT_PACK_ID, DEFAULT_PACK_NAME, builtin_pack_value, clip_file_name,
    parse_builtin_pack_value, parse_builtin_packs,
};

use crate::services::user_assets::ImportResult;

/// 播放队列容量：同时最多攒 2 条，满了直接丢（try_send 不阻塞 UI 线程）。
const QUEUE_CAP: usize = 2;
/// 播中轮询周期（ms）：检查挂起静音位与片段是否播完。
const PLAY_POLL_MS: u64 = 50;
/// 单条播放的硬超时（ms）：`Sink::empty` 要靠输出流消费样本才会成立——设备中途失效
/// （拔耳机 / 蓝牙休眠 / 切默认设备）后流不再拉数据，不设上限语音线程会卡死在这一条上。
/// 语音片段都是几秒的短句，30s 足够宽。
const PLAY_HARD_LIMIT_MS: u64 = 30_000;
/// 输出流打开失败后的重试退避（ms）：没有音频设备的机器（远程桌面 / 没接扬声器）
/// 不能每次播报都重试并刷一条告警。
const OPEN_RETRY_BACKOFF_MS: u64 = 60_000;

/// 语音目录三元组：每次解析/管理操作时由调用方组装（含当前选中的声音包名）。
#[derive(Debug, Clone)]
pub struct VoiceDirs {
    pub user_data: PathBuf,
    /// `assets/voice` 根目录：默认内置包在 `<root>/default/<类型>/`，其他内置包在
    /// `<root>/<id>/<类型>/`，清单在 `<root>/packs.json`。
    pub builtin: PathBuf,
    pub active_pack: String,
}

impl VoiceDirs {
    /// 当前生效的内置包 id：`""` → 默认内置 `default`；`builtin:<id>` → `<id>`；
    /// 用户包 / 未知值 → None。`builtin:<id>` 的包目录不存在（手改配置 / 回退到没有这个
    /// 包的旧版本）→ 回落 `default`：否则池子是空的，语音整包静音。
    fn builtin_id(&self) -> Option<String> {
        let p = self.active_pack.trim();
        if p.is_empty() {
            return Some(DEFAULT_PACK_ID.to_string());
        }
        let id = parse_builtin_pack_value(p)?;
        Some(if self.builtin.join(id).is_dir() {
            id.to_string()
        } else {
            DEFAULT_PACK_ID.to_string()
        })
    }

    fn is_builtin(&self) -> bool {
        self.builtin_id().is_some()
    }

    /// 默认内置包根目录（`assets/voice/default`）：用户包并集池里的「内置」就是它。
    fn default_dir(&self) -> PathBuf {
        self.builtin.join(DEFAULT_PACK_ID)
    }

    fn packs_root(&self) -> PathBuf {
        self.user_data.join("voices")
    }

    /// 包名 → 包根目录（名字非法 = None；目录是否存在由调用方判断）。
    fn pack_root(&self, name: &str) -> Option<PathBuf> {
        if name.trim().is_empty() || !is_asset_anim_name(name.trim()) {
            return None;
        }
        Some(self.packs_root().join(name.trim()))
    }

    /// 当前生效用户包的根目录（内置 = None）。
    fn active_pack_root(&self) -> Option<PathBuf> {
        if self.is_builtin() {
            return None;
        }
        let dir = self.pack_root(&self.active_pack)?;
        dir.exists().then_some(dir)
    }

    /// 内置/用户声音包是否可编辑（内置只读）。
    pub fn editable(&self) -> bool {
        self.active_pack_root().is_some()
    }

    /// 合并池片段 → 实际文件路径（内置包 / 用户包各归各的目录；不做存在性检查，
    /// 由调用方按需判断——试听要报「不存在了」，播放静默跳过）。
    pub fn clip_path_for(&self, ty: &str, clip: &PoolClip) -> PathBuf {
        if let Some(id) = self.builtin_id() {
            return self.builtin.join(id).join(ty).join(&clip.file);
        }
        if clip.builtin {
            self.default_dir().join(ty).join(&clip.file)
        } else {
            self.packs_root()
                .join(self.active_pack.trim())
                .join(ty)
                .join(&clip.file)
        }
    }
}

/// 读 `<assets/voice>/packs.json` 里的非默认内置包定义（文件缺失 / 非法 → 空列表，
/// 只剩默认内置包可用；告警只在文件存在但解析失败时打，避免无语音素材的开发树刷屏）。
pub fn load_builtin_packs(dirs: &VoiceDirs) -> Vec<BuiltinPackDef> {
    let path = dirs.builtin.join("packs.json");
    let Ok(src) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let parsed = parse_builtin_packs(&src);
    if parsed.is_none() {
        crate::services::log::warn(&format!(
            "内置语音包清单解析失败，只有默认内置包可用：{}",
            path.display()
        ));
    }
    parsed.unwrap_or_default()
}

/// 当前选中的非默认内置包（含自带台词）；默认内置 / 用户包 / 未知 id → None。
pub fn active_builtin_pack(dirs: &VoiceDirs) -> Option<BuiltinPackDef> {
    let id = dirs.builtin_id()?;
    if id == DEFAULT_PACK_ID {
        return None;
    }
    load_builtin_packs(dirs).into_iter().find(|d| d.id == id)
}

/// 声音包值 → 展示名：`""` → 默认内置包名；`builtin:<id>` → 清单里的名字；用户包 → 包名。
pub fn pack_display_name(dirs: &VoiceDirs, value: &str) -> String {
    let v = value.trim();
    if v.is_empty() {
        return DEFAULT_PACK_NAME.into();
    }
    if let Some(id) = parse_builtin_pack_value(v) {
        if let Some(d) = load_builtin_packs(dirs).into_iter().find(|d| d.id == id) {
            return d.name;
        }
        return id.to_string();
    }
    v.to_string()
}

/// 切换声音包的目标是否可用：`""`（默认内置）、`builtin:<已装内置包 id>`、或存在的
/// 用户包目录。
pub fn pack_available(dirs: &VoiceDirs, value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() {
        return true;
    }
    if let Some(id) = parse_builtin_pack_value(v) {
        return load_builtin_packs(dirs).iter().any(|p| p.id == id);
    }
    dirs.pack_root(v).is_some_and(|p| p.is_dir())
}

/// 带专属台词的内置包：某句台词 → 它在当前包里的语音文件路径（片段文件名与台词
/// 显式成对，文件名 = [`clip_file_name`]；只做存在性判断，不存在 → None）。
/// 这是包定义里的固定配对，不是运行期推导用户关联。
pub fn builtin_clip_for(dirs: &VoiceDirs, ty: &str, said: &str, def: &BuiltinPackDef) -> Option<PathBuf> {
    if !def.texts_of(ty).iter().any(|t| t == said) {
        return None;
    }
    let id = dirs.builtin_id()?;
    let path = dirs.builtin.join(id).join(ty).join(clip_file_name(said));
    path.is_file().then_some(path)
}

/// 一次播报的参数（来自入队时刻的 config，线程内不持有配置）。
pub(crate) struct SayOpts {
    pub volume: u32,
    pub min_interval_ms: u32,
}

enum Msg {
    Speak {
        path: PathBuf,
        volume: u32,
        min_interval_ms: u32,
    },
    /// 设置页试听：无视限流（但会占住间隔计时，避免试听与状态播报叠着响）。
    Preview { path: PathBuf, volume: u32 },
}

pub struct VoiceHandle {
    tx: SyncSender<Msg>,
}

impl VoiceHandle {
    /// 拉起播放线程。`mute` 由 UI 线程维护（挂起判定，见 app::consume_light）。
    pub fn start(mute: Arc<AtomicBool>) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel(QUEUE_CAP);
        std::thread::Builder::new()
            .name("voice".into())
            .spawn(move || {
                player_loop(rx, mute);
            })
            .expect("spawn voice thread");
        Self { tx }
    }

    /// 播一条指定片段（调用方已按类型随机抽好）。
    pub fn say_path(&self, path: PathBuf, opts: SayOpts) {
        let _ = self.tx.try_send(Msg::Speak {
            path,
            volume: opts.volume,
            min_interval_ms: opts.min_interval_ms,
        });
    }

    /// 设置页试听：无视开关与限流。
    pub fn preview_path(&self, path: PathBuf, volume: u32) {
        let _ = self.tx.try_send(Msg::Preview { path, volume });
    }
}

fn player_loop(rx: Receiver<Msg>, mute: Arc<AtomicBool>) {
    let mut out: Option<rodio::OutputStream> = None;
    // 当前输出流的出错标志（cpal 错误回调置位）：流中途失效时播放循环据此提前退出
    let mut broken: Option<Arc<AtomicBool>> = None;
    let mut last_started: Option<Instant> = None;
    // 输出流打开失败后的退避截止
    let mut reopen_at: Option<Instant> = None;
    // 播放期间到队的消息：状态播报排队等当前播完；试听打断当前那条后也从这里接上
    let mut backlog: VecDeque<Msg> = VecDeque::new();
    loop {
        // 阻塞等下一条：发送端全部释放（主进程退出）即返回。不用 recv_timeout 定时唤醒——
        // 语音线程空闲时应当完全睡着，与挂起门「隐藏 ≈0%」同一纪律。
        let Some(msg) = backlog.pop_front().or_else(|| rx.recv().ok()) else {
            return;
        };
        let (path, volume, throttle_ms) = match msg {
            Msg::Speak {
                path,
                volume,
                min_interval_ms,
            } => (path, volume, min_interval_ms),
            Msg::Preview { path, volume } => (path, volume, 0),
        };
        if mute.load(Ordering::Relaxed) {
            continue; // 挂起期间到队的台词直接丢弃（不补播）
        }
        if let Some(t) = last_started
            && throttle_ms > 0
            && t.elapsed() < Duration::from_millis(u64::from(throttle_ms))
        {
            continue; // 间隔内的播报丢弃：状态风暴不连播
        }
        if out.is_none() {
            if let Some(t) = reopen_at
                && Instant::now() < t
            {
                continue; // 退避期内：这台机器现在没有可用输出设备，不重试也不刷日志
            }
            match open_output_stream() {
                Ok((mut stream, flag)) => {
                    stream.log_on_drop(false); // 进程正常退出时别往 stderr 喊"audio will stop"
                    out = Some(stream);
                    broken = Some(flag);
                    reopen_at = None;
                }
                Err(e) => {
                    crate::services::log::warn(&format!(
                        "语音输出流打开失败，已静音（{} 秒后再试）：{e}",
                        OPEN_RETRY_BACKOFF_MS / 1000
                    ));
                    reopen_at = Some(Instant::now() + Duration::from_millis(OPEN_RETRY_BACKOFF_MS));
                    continue;
                }
            }
        }
        let stream = out.as_ref().expect("输出流已打开");
        let Some(sink) = start_play(stream, &path, volume) else {
            continue;
        };
        last_started = Some(Instant::now());
        let deadline = Instant::now() + Duration::from_millis(PLAY_HARD_LIMIT_MS);
        let flag = broken.clone().expect("输出流已打开");
        let mut stream_died = false;
        while !sink.empty() {
            if mute.load(Ordering::Relaxed) {
                sink.stop();
                break;
            }
            // 设备中途失效（出错回调已置位）/ 怎么都播不完：截停这条，下面把流丢掉重开
            if flag.load(Ordering::Relaxed) || Instant::now() >= deadline {
                sink.stop();
                stream_died = true;
                break;
            }
            // 播放期间到队的消息转入本地队列；其中有试听就打断当前这条（试听要即时反馈）
            while let Ok(m) = rx.try_recv() {
                backlog.push_back(m);
            }
            if let Some(pos) = backlog.iter().position(|m| matches!(m, Msg::Preview { .. }))
                && let Some(m) = backlog.remove(pos)
            {
                sink.stop();
                backlog.push_front(m);
                break;
            }
            std::thread::sleep(Duration::from_millis(PLAY_POLL_MS));
        }
        if stream_died {
            out = None;
            broken = None;
        }
    }
}

/// 打开输出流：优先默认设备，失败再逐个试其它设备（与 rodio `open_default_stream`
/// 同口径），并挂上出错回调——流中途失效时置位返回的标志，播放循环据此提前退出、
/// 丢掉这条流下次重开（否则 `Sink::empty` 永远不成立，线程卡死在这一条上）。
fn open_output_stream() -> Result<(rodio::OutputStream, Arc<AtomicBool>), String> {
    let broken = Arc::new(AtomicBool::new(false));
    let make_callback = || {
        let broken = Arc::clone(&broken);
        move |e| {
            broken.store(true, Ordering::Relaxed);
            crate::services::log::warn(&format!(
                "语音输出流出错（设备被移除或切换？），将重开输出流：{e}"
            ));
        }
    };
    let first = match rodio::OutputStreamBuilder::from_default_device() {
        Ok(b) => b
            .with_error_callback(make_callback())
            .open_stream_or_fallback()
            .map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    let stream = first.ok().or_else(|| {
        use rodio::cpal::traits::HostTrait;
        rodio::cpal::default_host()
            .output_devices()
            .ok()?
            .find_map(|device| {
                rodio::OutputStreamBuilder::from_device(device)
                    .ok()?
                    .with_error_callback(make_callback())
                    .open_stream_or_fallback()
                    .ok()
            })
    });
    stream
        .map(|s| (s, broken))
        .ok_or_else(|| "没有可用的音频输出设备".to_string())
}

/// 在已打开的输出流上播放一个片段；失败（文件没了 / 解码不了）静默跳过。
/// rodio 0.21：输出流自带 mixer，Sink 直接连上去（构造即接线，不长期借引用）。
fn start_play(stream: &rodio::OutputStream, path: &Path, volume: u32) -> Option<rodio::Sink> {
    let sink = rodio::Sink::connect_new(stream.mixer());
    let file = fs::File::open(path).ok()?;
    let src = rodio::Decoder::new(BufReader::new(file)).ok()?;
    sink.append(src);
    sink.set_volume(volume as f32 / 100.0);
    Some(sink)
}

// ---------- 类型语音池：清单与管理（设置页「语音播报」分区消费） ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePackInfo {
    pub name: String,
    /// 包内 mp3 总数（所有类型子目录求和）。
    pub count: usize,
}

/// 非默认内置包（`assets/voice/<id>/`，定义在同目录 packs.json）：设置页下拉展示用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinPackInfo {
    pub id: String,
    pub name: String,
    /// 下拉里的小字风格标签（如「夹子音」「东北大姑娘」；可空）。
    pub tag: String,
    pub desc: String,
    /// 包内 mp3 总数（所有类型子目录求和，应等于 7 档台词总数）。
    pub count: usize,
}

impl BuiltinPackInfo {
    /// 声音包下拉 / 配置 `voice.pack` 里使用的值：`builtin:<id>`。
    pub fn value(&self) -> String {
        builtin_pack_value(&self.id)
    }
}

/// 当前选中的非默认内置包（自带专属台词）：设置页只读套件视图与运行期播报用。
#[derive(Debug, Clone)]
pub struct ActiveBuiltinPack {
    pub name: String,
    pub desc: String,
    /// 7 档台词（下标 = WORK_STATES 顺序），与包内片段一一对应（clip_file_name）。
    pub texts: [Vec<String>; 7],
}

#[derive(Debug, Clone)]
pub struct VoiceTypePool {
    /// 类型名（WorkState::as_str，目录名同此）。
    pub ty: String,
    /// 该类型的合并池片段（用户包在前、内置在后，同名用户优先；内置包激活时池 =
    /// 该内置包自己的片段；**未过滤停用**——停用是草稿态，设置页用草稿镜像过滤显示，
    /// 运行期播报由 app 按 config 过滤）。
    pub clips: Vec<PoolClip>,
}

#[derive(Debug, Clone, Default)]
pub struct VoiceInventory {
    pub active_pack: String,
    /// 默认内置包（微甜）的片段总数（下拉列表展示用）。
    pub default_count: usize,
    /// 非默认内置包列表（声音包下拉里排在默认内置之后、用户包之前）。
    pub builtin_packs: Vec<BuiltinPackInfo>,
    /// 当前选中的非默认内置包（默认内置 / 用户包 → None）。
    pub active_builtin: Option<ActiveBuiltinPack>,
    pub packs: Vec<VoicePackInfo>,
    /// 每个状态类型一个池（顺序 = WORK_STATES）。
    pub pools: Vec<VoiceTypePool>,
    /// 当前生效包是否可编辑（内置只读）。
    pub editable: bool,
}

/// 清单：7 个状态的合并语音池（内置 ∪ 当前包）+ 已装内置/用户声音包列表。
pub fn inventory(dirs: &VoiceDirs) -> VoiceInventory {
    let defs = load_builtin_packs(dirs);
    let builtin_packs: Vec<BuiltinPackInfo> = defs
        .iter()
        .map(|d| BuiltinPackInfo {
            id: d.id.clone(),
            name: d.name.clone(),
            tag: d.tag.clone(),
            desc: d.desc.clone(),
            count: count_mp3_recursive(&dirs.builtin.join(&d.id)),
        })
        .collect();
    let active_builtin = dirs
        .builtin_id()
        .filter(|id| id != DEFAULT_PACK_ID)
        .and_then(|id| defs.iter().find(|d| d.id == id))
        .map(|d| ActiveBuiltinPack {
            name: d.name.clone(),
            desc: d.desc.clone(),
            texts: std::array::from_fn(|i| d.texts_of(WORK_STATES[i].as_str()).to_vec()),
        });
    let pools = WORK_STATES
        .iter()
        .map(|w| {
            let ty = w.as_str().to_string();
            let clips = merged_pool(dirs, &ty, &[]);
            VoiceTypePool { ty, clips }
        })
        .collect();
    VoiceInventory {
        active_pack: dirs.active_pack.trim().to_string(),
        default_count: count_mp3_recursive(&dirs.default_dir()),
        builtin_packs,
        active_builtin,
        packs: list_packs(dirs),
        pools,
        editable: dirs.editable(),
    }
}

/// 某目录下的 mp3 片段名（排序后返回）。
pub fn list_clips(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.to_lowercase().ends_with(".mp3"))
                .collect()
        })
        .unwrap_or_default();
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
    names
}

/// 合并池里的一条语音：文件名 + 来源（内置包 / 用户自己传的）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolClip {
    pub file: String,
    pub builtin: bool,
}

/// 某状态类型的**合并语音池**（2026-12-31 用户定则：未关联台词从该分类下所有语音里
/// 随机——内置启用的 + 用户自己上传的，不是只有当前包那几条）。
/// 选中内置包（默认或带专属台词的内置包）时，池 = 该内置包自己的片段（不叠加别的包）；
/// 选中用户包时，用户包在前、默认内置在后，同名文件用户优先（dedup）。
/// `disabled` = 停用的内置片段名（config disabledDefaults.clips，不进池；用户自己的用
/// 删除管理，无停用概念）。
pub fn merged_pool(dirs: &VoiceDirs, ty: &str, disabled: &[String]) -> Vec<PoolClip> {
    let is_disabled = |f: &str| disabled.iter().any(|d| d == f);
    let mut out: Vec<PoolClip> = Vec::new();
    if let Some(id) = dirs.builtin_id() {
        for f in list_clips(&dirs.builtin.join(&id).join(ty)) {
            if !is_disabled(&f) {
                out.push(PoolClip { file: f, builtin: true });
            }
        }
        return out;
    }
    if let Some(pack_dir) = dirs.active_pack_root() {
        for f in list_clips(&pack_dir.join(ty)) {
            if !out.iter().any(|c| c.file == f) {
                out.push(PoolClip { file: f, builtin: false });
            }
        }
    }
    let builtin_dir = dirs.default_dir().join(ty);
    if builtin_dir.is_dir() {
        for f in list_clips(&builtin_dir) {
            if !is_disabled(&f) && !out.iter().any(|c| c.file == f) {
                out.push(PoolClip { file: f, builtin: true });
            }
        }
    }
    out
}

/// 一次播报选片段（纯函数，方便单测）。`binding` = 这次抽中的台词在关联表里的片段名。
/// 有关联且片段在当前池里 → 精确播它；关联失配 / 没关联（`None`）→ 随机抽一条且
/// 不与 `last`（上一条）重复，池里只剩一条时退化允许重复。池空 → `None`（静音）。
pub(crate) fn choose_clip(
    clips: &[String],
    binding: Option<&String>,
    last: Option<&str>,
    rng: &mut dyn Rng,
) -> Option<String> {
    if clips.is_empty() {
        return None;
    }
    if let Some(bound) = binding
        && clips.contains(bound)
    {
        return Some(bound.clone());
    }
    let candidates: Vec<&String> = clips.iter().filter(|c| Some(c.as_str()) != last).collect();
    let pool: Vec<&String> = if candidates.is_empty() {
        clips.iter().collect()
    } else {
        candidates
    };
    let idx = (rng.next_f64() * pool.len() as f64).floor() as usize;
    Some(pool[idx.min(pool.len() - 1)].clone())
}

/// 已装声音包列表（<userData>/voices/ 下的合法包目录 + mp3 总数）。
pub fn list_packs(dirs: &VoiceDirs) -> Vec<VoicePackInfo> {
    let Ok(rd) = fs::read_dir(dirs.packs_root()) else {
        return Vec::new();
    };
    let mut packs: Vec<VoicePackInfo> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            is_asset_anim_name(&name).then(|| VoicePackInfo {
                name,
                count: count_mp3_recursive(&e.path()),
            })
        })
        .collect();
    packs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)));
    packs.dedup_by(|a, b| a.name == b.name);
    packs
}

/// 新建空声音包（只建目录；类型子目录在第一次加语音时按需创建）。已存在同名包 → Err
/// （`create_dir_all` 对已存在目录不报错，不拦的话会被当成「已创建并启用」悄悄切过去）。
pub fn create_pack(dirs: &VoiceDirs, name: &str) -> Result<(), String> {
    let dir = dirs
        .pack_root(name)
        .ok_or_else(|| format!("包名「{name}」不可用：不能为空、不能以点开头、不能包含 / \\ : 等字符"))?;
    if dir.is_dir() {
        return Err(format!("已经有叫「{}」的声音包了，换个名字，或直接在「当前声音」里选它", name.trim()));
    }
    fs::create_dir_all(&dir).map_err(|e| format!("创建声音包目录失败：{e}"))
}

/// 删除整个声音包（后序删除 + 重试 + exists 复核）。
pub fn delete_pack(dirs: &VoiceDirs, name: &str) -> bool {
    let Some(dir) = dirs.pack_root(name) else {
        return false;
    };
    if !dir.exists() {
        return false;
    }
    remove_tree(&dir);
    if dir.exists() {
        eprintln!("[zcode-pet] 声音包删除未生效（有文件被占用，包目录原样保留）：{}", dir.display());
        return false;
    }
    true
}

/// mp3 落进声音包时用的文件名：扩展名（大小写不敏感）是 mp3 才收，归一成小写 `.mp3`；
/// 主名原样保留（同名覆盖）。手动添加 / 整包导入 / 设置页记关联三处共用这一份规则。
/// 不是 mp3（或没有扩展名）→ None。
pub fn mp3_dest_name(file_name: &OsStr) -> Option<String> {
    let name = file_name.to_string_lossy();
    let (stem, ext) = name.rsplit_once('.')?;
    ext.eq_ignore_ascii_case("mp3").then(|| format!("{stem}.mp3"))
}

/// 往当前声音包的某类型池里添加语音（mp3，同名覆盖）。内置包只读 → Err。
pub fn add_clips(dirs: &VoiceDirs, ty: &str, files: &[PathBuf]) -> Result<ImportResult, String> {
    if !dirs.editable() {
        return Err("内置包是只读的：先「新建声音包」或导入一个自己的包，再添加语音".into());
    }
    let root = dirs
        .active_pack_root()
        .ok_or_else(|| "当前声音包目录不存在".to_string())?;
    let dir = root.join(ty);
    fs::create_dir_all(&dir).map_err(|e| format!("创建类型目录失败：{e}"))?;
    let mut result = ImportResult::default();
    for src in files {
        let Some(dest_name) = src.file_name().and_then(mp3_dest_name) else {
            result.skipped += 1;
            continue;
        };
        let dest = dir.join(dest_name);
        if dest.exists() {
            result.replaced += 1;
        }
        match fs::copy(src, &dest) {
            Ok(_) => result.imported += 1,
            Err(e) => {
                result.skipped += 1;
                eprintln!("[zcode-pet] 添加语音失败：{}（{e}）", src.display());
            }
        }
    }
    Ok(result)
}

/// 删除当前声音包某类型里的一段语音。内置包只读 → Err；false = 文件没了或被占用。
pub fn delete_clip(dirs: &VoiceDirs, ty: &str, file: &str) -> Result<bool, String> {
    if !dirs.editable() {
        return Err("内置包是只读的：只有你自己声音包里的语音可以删除".into());
    }
    let root = dirs
        .active_pack_root()
        .ok_or_else(|| "当前声音包目录不存在".to_string())?;
    let file = root.join(ty).join(file);
    if !file.exists() {
        return Ok(false);
    }
    if fs::remove_file(&file).is_err() {
        return Ok(false);
    }
    Ok(!file.exists())
}

/// 一次整包导入的结果（给设置页拼提示用）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackImport {
    pub name: String,
    pub imported: usize,
    /// 拷贝失败的条数（源文件读不了 / 目标被占用）：>0 时提示里要点名，
    /// 不能让用户以为全进来了
    pub failed: usize,
    /// 目标包原本就存在：同名合并，包里同名语音被覆盖
    pub merged: bool,
}

/// 导入声音包：目录名即包名，**按类型子文件夹**拷入（<src>/<idle|done|…>/*.mp3）。
/// 根目录散落的 mp3 与未知子文件夹跳过；一个都没拷到 → Err（文案直接给设置页展示）。
/// 目标包已存在时是合并覆盖（同名语音被替换）；失败时**只回收本次新建的空目录**——
/// 已存在的同名包是用户的东西，一个字节都不能碰。
pub fn import_pack(dirs: &VoiceDirs, src_dir: &Path) -> Result<PackImport, String> {
    let name = src_dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let target = dirs
        .pack_root(&name)
        .ok_or_else(|| format!("包名「{name}」不可用：不能为空、不能以点开头、不能包含 / \\ : 等字符"))?;
    let merged = target.is_dir();
    fs::create_dir_all(&target).map_err(|e| format!("创建声音包目录失败：{e}"))?;
    let mut result = PackImport {
        name: name.clone(),
        imported: 0,
        failed: 0,
        merged,
    };
    for w in WORK_STATES {
        let ty = w.as_str();
        let src_ty = src_dir.join(ty);
        if !src_ty.is_dir() {
            continue;
        }
        let dst_ty = target.join(ty);
        fs::create_dir_all(&dst_ty).map_err(|e| format!("创建类型目录失败：{e}"))?;
        if let Ok(rd) = fs::read_dir(&src_ty) {
            for entry in rd.filter_map(|e| e.ok()) {
                let p = entry.path();
                if p.is_dir() {
                    continue;
                }
                let Some(dest_name) = mp3_dest_name(&entry.file_name()) else {
                    continue;
                };
                match fs::copy(&p, dst_ty.join(dest_name)) {
                    Ok(_) => result.imported += 1,
                    Err(_) => result.failed += 1,
                }
            }
        }
    }
    if result.imported == 0 {
        if !merged {
            let _ = remove_tree_best_effort(&target);
        }
        return Err(format!(
            "目录「{name}」里没有可导入的语音：请在包目录下按类型建子文件夹（idle / thinking / working / result / waiting / error / done），把 mp3 放进对应文件夹"
        ));
    }
    Ok(result)
}

fn count_mp3_recursive(dir: &Path) -> usize {
    let mut n = 0;
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.is_dir() {
                n += count_mp3_recursive(&p);
            } else if p
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("mp3"))
            {
                n += 1;
            }
        }
    }
    n
}

/// 导入失败时把刚建的空包目录收掉（尽力而为，失败不报错）。
fn remove_tree_best_effort(dir: &Path) -> std::io::Result<()> {
    fs::remove_dir_all(dir)
}

/// 后序整树删除（子项删完删目录；重试 + exists 复核；与 user_assets 同语义）。
fn remove_tree(dir: &Path) {
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.is_dir() {
                remove_tree(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
    }
    for _ in 0..20 {
        if fs::remove_dir(dir).is_ok() || !dir.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zcode_pet_core::rng::SeqRng;

    fn pool(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn choose_clip_关联命中精确播_失配与未关联随机() {
        let clips = pool(&["a.mp3", "b.mp3", "c.mp3"]);
        // 关联命中：无视 last 与随机，精确播关联的那条
        let bound = "b.mp3".to_string();
        assert_eq!(
            choose_clip(&clips, Some(&bound), Some("b.mp3"), &mut SeqRng::new([0.0])).as_deref(),
            Some("b.mp3")
        );
        // 关联失配（切包后片段不存在）→ 回落随机；SeqRng(1.0) 打满 → 取最后一条候选
        let dangling = "别的包.mp3".to_string();
        assert_eq!(
            choose_clip(&clips, Some(&dangling), None, &mut SeqRng::new([1.0])).as_deref(),
            Some("c.mp3")
        );
        // 未关联 → 随机抽
        assert_eq!(
            choose_clip(&clips, None, None, &mut SeqRng::new([0.0])).as_deref(),
            Some("a.mp3")
        );
    }

    #[test]
    fn choose_clip_随机不与上一条重复_单条退化_池空静音() {
        let clips = pool(&["a.mp3", "b.mp3"]);
        // last=b 被过滤 → 只剩 a；SeqRng 随便什么值都只能选 a
        assert_eq!(
            choose_clip(&clips, None, Some("b.mp3"), &mut SeqRng::new([1.0])).as_deref(),
            Some("a.mp3")
        );
        // 池里只剩一条且就是上一条 → 退化允许重复
        let single = pool(&["a.mp3"]);
        assert_eq!(
            choose_clip(&single, None, Some("a.mp3"), &mut SeqRng::new([0.0])).as_deref(),
            Some("a.mp3")
        );
        // 池空 → None（静音）
        assert_eq!(choose_clip(&[], None, None, &mut SeqRng::new([0.0])), None);
    }

    fn dirs(tag: &str) -> (VoiceDirs, PathBuf) {
        let base = std::env::temp_dir().join(format!("zpet-voice-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let user = base.join("user");
        let builtin = base.join("builtin");
        fs::create_dir_all(&user).unwrap();
        fs::create_dir_all(&builtin).unwrap();
        (
            VoiceDirs {
                user_data: user,
                builtin,
                active_pack: String::new(),
            },
            base,
        )
    }

    fn touch(p: &Path) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"x").unwrap();
    }

    #[test]
    fn 类型池清单_并集池_用户同名优先_只读标记() {
        let (mut d, base) = dirs("inv");
        touch(&d.builtin.join("default/done/1.mp3"));
        touch(&d.builtin.join("default/done/2.mp3"));
        touch(&d.builtin.join("default/idle/1.mp3"));
        // 内置（无用户包）：done 池 2 条、idle 1 条，只读，全部标内置
        let inv = inventory(&d);
        assert!(!inv.editable);
        let done = inv.pools.iter().find(|p| p.ty == "done").unwrap();
        assert_eq!(
            done.clips,
            vec![
                PoolClip { file: "1.mp3".into(), builtin: true },
                PoolClip { file: "2.mp3".into(), builtin: true },
            ]
        );
        // 切到用户包后：并集池 = 包里的在前 + 内置在后；同名 1.mp3 用户优先（内置 1.mp3 不重复出现）
        touch(&d.user_data.join("voices/小狐/done/1.mp3"));
        touch(&d.user_data.join("voices/小狐/done/我的录音.mp3"));
        d.active_pack = "小狐".into();
        let inv2 = inventory(&d);
        assert!(inv2.editable);
        let done2 = inv2.pools.iter().find(|p| p.ty == "done").unwrap();
        assert_eq!(
            done2.clips,
            vec![
                PoolClip { file: "1.mp3".into(), builtin: false },
                PoolClip { file: "我的录音.mp3".into(), builtin: false },
                PoolClip { file: "2.mp3".into(), builtin: true },
            ]
        );
        assert_eq!(
            inv2.packs,
            vec![VoicePackInfo { name: "小狐".into(), count: 2 }]
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn merged_pool_停用内置不进池_用户不受停用影响() {
        let (mut d, base) = dirs("merged");
        touch(&d.builtin.join("default/done/1.mp3"));
        touch(&d.builtin.join("default/done/2.mp3"));
        touch(&d.user_data.join("voices/包/done/1.mp3"));
        d.active_pack = "包".into();
        // 停用内置 1.mp3：用户包同名 1.mp3 照常在池（停用只管内置），内置 2.mp3 也保留
        let pool = merged_pool(&d, "done", &["1.mp3".to_string()]);
        assert_eq!(
            pool,
            vec![
                PoolClip { file: "1.mp3".into(), builtin: false },
                PoolClip { file: "2.mp3".into(), builtin: true },
            ]
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn 内置包清单_池只含当前内置包_台词与片段显式成对() {
        let (mut d, base) = dirs("builtin");
        touch(&d.builtin.join("default/done/默认.mp3"));
        // 仅用于本测试：先 touch 默认包片段，再写清单和一个自带台词的内置包
        let mut texts = serde_json::Map::new();
        for w in WORK_STATES {
            texts.insert(
                w.as_str().into(),
                serde_json::json!([format!("夹子包 {} 台词", w.as_str())]),
            );
        }
        let packs = serde_json::json!({
            "packs": [{ "id": "clip", "name": "高糖", "tag": "夹子音", "desc": "测试包", "texts": texts }]
        });
        fs::write(d.builtin.join("packs.json"), packs.to_string()).unwrap();
        touch(&d.builtin.join("clip/done/夹子包 done 台词.mp3"));

        // 默认内置：池 = default 目录；内置包列表可见但当前不是它
        let inv = inventory(&d);
        assert!(inv.active_builtin.is_none());
        assert_eq!(inv.builtin_packs.len(), 1);
        assert_eq!(inv.builtin_packs[0].id, "clip");
        assert_eq!(inv.builtin_packs[0].name, "高糖");
        assert_eq!(inv.builtin_packs[0].tag, "夹子音");
        assert_eq!(inv.builtin_packs[0].count, 1);
        assert_eq!(inv.builtin_packs[0].value(), "builtin:clip");
        let done = inv.pools.iter().find(|p| p.ty == "done").unwrap();
        assert_eq!(done.clips, vec![PoolClip { file: "默认.mp3".into(), builtin: true }]);

        // 切到内置包：只读；池 = 该包片段（不叠加默认包）；台词表来自清单
        assert!(pack_available(&d, ""));
        assert!(pack_available(&d, "builtin:clip"));
        assert!(!pack_available(&d, "builtin:不存在"));
        assert!(!pack_available(&d, "没有这个用户包"));
        assert!(!pack_available(&d, "../evil"));
        d.active_pack = "builtin:clip".into();
        let inv2 = inventory(&d);
        assert!(!inv2.editable);
        let ab = inv2.active_builtin.expect("应识别为内置包");
        assert_eq!(ab.name, "高糖");
        assert_eq!(ab.texts[6], vec!["夹子包 done 台词".to_string()]);
        let done2 = inv2.pools.iter().find(|p| p.ty == "done").unwrap();
        assert_eq!(done2.clips, vec![PoolClip { file: "夹子包 done 台词.mp3".into(), builtin: true }]);
        assert_eq!(
            d.clip_path_for("done", &done2.clips[0]),
            d.builtin.join("clip/done/夹子包 done 台词.mp3")
        );
        // 台词 → 片段显式成对；不在包台词里的句子不配语音
        let defs = load_builtin_packs(&d);
        assert!(builtin_clip_for(&d, "done", "夹子包 done 台词", &defs[0]).is_some());
        assert!(builtin_clip_for(&d, "done", "不在包里的句子", &defs[0]).is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn 建包_加语音_删语音_内置只读拒绝() {
        let (mut d, base) = dirs("edit");
        // 内置下加/删都被拒
        let src = base.join("a.mp3");
        touch(&src);
        assert!(add_clips(&d, "done", std::slice::from_ref(&src)).is_err());
        assert!(delete_clip(&d, "done", "1.mp3").is_err());
        // 建包 + 选中
        create_pack(&d, "我的包").unwrap();
        assert!(d.user_data.join("voices/我的包").is_dir());
        d.active_pack = "我的包".into();
        // 加语音：mp3 扩展名大小写不敏感（.MP3 也收、归一成小写 .mp3）；非 mp3 拒收
        let b = base.join("b.MP3");
        touch(&b);
        let w = base.join("c.webm");
        touch(&w);
        let r = add_clips(&d, "done", &[src.clone(), b, w]).unwrap();
        assert_eq!(r.imported, 2, "{r:?}");
        assert_eq!(r.skipped, 1, "{r:?}");
        assert!(d.user_data.join("voices/我的包/done/a.mp3").is_file());
        assert!(d.user_data.join("voices/我的包/done/b.mp3").is_file());
        // 同名再加 = 覆盖
        let r2 = add_clips(&d, "done", &[src]).unwrap();
        assert_eq!(r2.replaced, 1);
        // 删除
        assert!(delete_clip(&d, "done", "a.mp3").unwrap());
        assert!(!delete_clip(&d, "done", "a.mp3").unwrap());
        // 非法包名 / 已存在的同名包（不能被当成「已创建」悄悄切过去）
        assert!(create_pack(&d, "../evil").is_err());
        assert!(create_pack(&d, "我的包").unwrap_err().contains("已经有"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn 导入声音包_按类型子目录_扩展名归一_空目录拒绝并回收() {
        let (d, base) = dirs("import");
        let src = base.join("别人的包");
        touch(&src.join("done/1.mp3"));
        touch(&src.join("done/2.MP3"));
        touch(&src.join("done/说明.txt")); // 非 mp3 → 跳过
        touch(&src.join("idle/1.mp3"));
        touch(&src.join("散装.mp3")); // 根目录散落 → 跳过
        touch(&src.join("未知文件夹/1.mp3")); // 未知类型 → 跳过
        let r = import_pack(&d, &src).unwrap();
        assert_eq!(
            r,
            PackImport {
                name: "别人的包".into(),
                imported: 3,
                failed: 0,
                merged: false
            }
        );
        assert!(d.user_data.join("voices/别人的包/done/1.mp3").is_file());
        // 扩展名归一小写（与手动添加同口径）——看目录里的真实文件名：Windows 文件名
        // 不区分大小写，拿 `2.MP3` 路径去 exists 会解析到同一个文件，断言不住
        let names = list_clips(&d.user_data.join("voices/别人的包/done"));
        assert!(names.iter().any(|n| n == "2.mp3"), "{names:?}");
        assert!(!names.iter().any(|n| n == "2.MP3"), "{names:?}");
        assert!(d.user_data.join("voices/别人的包/idle/1.mp3").is_file());
        // 全空的包 → Err 且**本次新建**的空目录被回收
        let empty = base.join("空包");
        fs::create_dir_all(&empty).unwrap();
        assert!(import_pack(&d, &empty).is_err());
        assert!(!d.user_data.join("voices/空包").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn 导入声音包_目标已存在时同名合并_失败绝不删用户原有的包() {
        let (d, base) = dirs("import-merge");
        // 用户已有同名包（里面有自己的录音）
        touch(&d.user_data.join("voices/我的包/done/我的录音.mp3"));
        // 导入另一个同名目录、但没放对 mp3 → Err；原有内容一个字节都不能少
        let bad = base.join("来源甲").join("我的包");
        fs::create_dir_all(&bad).unwrap();
        assert!(import_pack(&d, &bad).is_err());
        assert!(d.user_data.join("voices/我的包/done/我的录音.mp3").is_file());
        // 同名合并：同名覆盖、新名并入
        let good = base.join("来源乙").join("我的包");
        touch(&good.join("done/我的录音.mp3"));
        fs::write(good.join("done/我的录音.mp3"), b"y").unwrap();
        touch(&good.join("idle/新来的一条.mp3"));
        let r = import_pack(&d, &good).unwrap();
        assert_eq!(
            r,
            PackImport {
                name: "我的包".into(),
                imported: 2,
                failed: 0,
                merged: true
            }
        );
        assert_eq!(
            fs::read(d.user_data.join("voices/我的包/done/我的录音.mp3")).unwrap(),
            b"y"
        );
        assert!(d.user_data.join("voices/我的包/idle/新来的一条.mp3").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn mp3_落盘名_扩展名归一小写_非_mp3_不收() {
        let n = |s: &str| mp3_dest_name(OsStr::new(s));
        assert_eq!(n("录音.MP3").as_deref(), Some("录音.mp3"));
        assert_eq!(n("a.b.mp3").as_deref(), Some("a.b.mp3"));
        assert_eq!(n("录音.wav"), None);
        assert_eq!(n("没有扩展名"), None);
    }

    #[test]
    fn 内置包目录不存在时回落默认内置_不静音() {
        let (mut d, base) = dirs("dangling");
        touch(&d.builtin.join("default/done/默认.mp3"));
        // 配置指向一个不存在目录的内置包（手改 / 回退版本）：按默认内置播，而不是池空静音
        d.active_pack = "builtin:没有这个包".into();
        assert!(!d.editable());
        let pool = merged_pool(&d, "done", &[]);
        assert_eq!(pool, vec![PoolClip { file: "默认.mp3".into(), builtin: true }]);
        let _ = fs::remove_dir_all(&base);
    }

    /// 手动验证（需要音频设备，会真的出声）：
    /// `cargo test -p zcode-pet-pet 手动播放 -- --ignored`
    #[test]
    #[ignore = "需要音频设备，会真的出声"]
    fn 手动播放_打开输出流_片段在硬超时前播完() {
        let (stream, broken) = open_output_stream().expect("应能打开输出流");
        let clip = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("assets")
            .join("voice")
            .join("default")
            .join("done")
            .join(clip_file_name("搞定啦，主人快来看看成果"));
        let sink = start_play(&stream, &clip, 20).expect("片段应能解码");
        let deadline = Instant::now() + Duration::from_millis(PLAY_HARD_LIMIT_MS);
        while !sink.empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(PLAY_POLL_MS));
        }
        assert!(sink.empty(), "应在硬超时前播完");
        assert!(!broken.load(Ordering::Relaxed), "正常播放不应触发出错回调");
    }
}
