//! GUI 主循环：把桥/配置存储/解码 worker/舞台接起来（原 renderer.ts + main/index.ts 编排）。
//!
//! 事件流（单进程 = 函数调用直连，原 IPC 层整体消失）：
//!   桥线程 --mpsc--> egui update：ZCode 事件 → reduce_event → 状态机 → stage.play/say
//!   stage --Command--> app：挪窗口(ViewportCommand::OuterPosition) / 请求解码(worker) /
//!                          存位置/朝向(ConfigStore 防抖)
//!   worker --FrameRing--> app：按 PTS 节拍取帧 → TextureHandle → 绘制
//!
//! 渲染：透明根窗（egui 0.38 `App::ui`），画面 = 视频盒（朝向镜像贴视频层、挤压只缩
//! 视频层）→ 气泡（水平居中、贴舞台顶）→ 速度角标（脚下）→ 自绘右键菜单浮层。
//! 命中/穿透：主通道是 WS_EX_LAYERED|WS_EX_TRANSPARENT 每帧按「光标在命中框内 or
//! inputBusy」切换（跨进程有效；WM_NCHITTEST 子类化留作同线程兜底，详见 platform.rs 头注）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Color32, ColorImage, Context, Pos2, Rect as ERect, Vec2, ViewportBuilder, ViewportCommand};
use serde_json::{json, Value};

use zcode_pet_core::config::{assert_complete_config, parse_jsonc_text, PetConfig};
use zcode_pet_core::rng::{Rng, SystemRng};
use zcode_pet_core::token_speed::{format_speed, format_tokens, TokenSpeedPhase, TokenSpeedSample};
use zcode_pet_core::types::{WORK_STATES, WorkState, ZCodeHookEvent};
use zcode_pet_core::user_assets::AssetSource;
use zcode_pet_core::zcode_state::{
    initial_status, is_voice_milestone, reduce_event, should_interrupt, status_line,
    status_line_picked, PetStatus, ZCodeHookPayload,
};

use crate::platform;
use crate::services::bridge::{BridgeHooks, BridgeServer};
use crate::services::config_store::ConfigStore;
use crate::services::usage::UsageWatcher;
use crate::services::user_assets::UserAssets;
use crate::services::voice::{self, SayOpts, VoiceDirs, VoiceHandle, VoiceInventory};
use crate::settings::{self, SettingsOp, SettingsPane, SettingsShot, SettingsWindow, StatusKind};
use crate::tray::{self, Tray, TrayEvent};
use crate::stage::{MenuPage, Stage};
use crate::video::{DecodeRequest, DecoderWorker};

/// 气泡 kind 配色映射（TS renderer.ts bubbleKind）。
fn bubble_kind(state: WorkState) -> &'static str {
    match state {
        WorkState::Waiting => "is-waiting",
        WorkState::Error => "is-error",
        WorkState::Done => "is-done",
        _ => "",
    }
}

fn is_sticky_state(s: WorkState) -> bool {
    matches!(s, WorkState::Thinking | WorkState::Working | WorkState::Result | WorkState::Waiting)
}

/// 挂起态心跳间隔（ms）：挂起期间每拍只跑 `consume_light`（不渲染、不解码、不排帧）。
/// 兜住两类卡死：① 唤醒被 egui 吞掉（`request_repaint` 在 `repaint_delay == 0` 时不触发
/// 回调）；② WTS/电源恢复消息漏收、或外部 ShowWindow 的 `WM_SHOWWINDOW` 唤醒没生效。
/// 同时让挂起态的 `repaint_delay` 保持非 0，外部 `wake_ui` 的请求才能正常回调。
const SUSPEND_HEARTBEAT_MS: u64 = 1000;
/// 可见/正常态的重绘兜底间隔（ms）：每个 `logic()` 拍都排一次，只在 `ui()` 被跳过
/// （eframe Windows 的 RedrawRequested 超 250ms 会降级成 LogicOnly，只调 logic 不调 ui）
/// 时兜底续上帧链；正常帧由 `ui()` 末尾更短的 when 覆盖（eframe 取 min），不影响
/// 30fps / idleFps 节奏。
const LOGIC_FALLBACK_REPAINT_MS: u64 = 500;

pub fn run() -> Result<(), String> {
    // 单实例：已有实例在跑 → 唤起它显示桌宠后退出（原 Electron second-instance 语义）
    if platform::acquire_single_instance().is_err() {
        platform::signal_existing_instance();
        return Ok(());
    }

    let root = find_root_dir()?;
    crate::video::set_app_root(&root);
    let user_data = user_data_dir();
    crate::trace::set_file(&user_data.join("trace.log"));
    crate::services::log::init(&user_data, crate::services::log::env_disabled());
    // 旧版本插件缓存清扫（ZCode 按版本各缓存一份且不删；只清比自己旧的同级目录）
    if let Ok(exe) = std::env::current_exe() {
        crate::services::plugin_cache::spawn_cleanup(exe);
    }
    crate::watchdog::spawn_if_bound();
    let store = ConfigStore::new(&root, &user_data, |m| {
        eprintln!("{m}");
        crate::services::log::warn(m);
    })?;
    // 启动时刷新桌面启动器指针（升级换版本目录后快捷方式仍启动最新版），并同步已有启动器副本
    if let Ok(exe) = std::env::current_exe() {
        crate::services::shortcut::sync_on_startup(&user_data, &exe);
    }
    let cfg = store.config().clone();
    let geo = platform::enumerate_displays();
    let st = store.state_snapshot().clone();
    let restore = st.last_position.map(|p| (p.x, p.y));
    let mut stage = Stage::new(cfg.clone(), geo, restore, st.facing);
    let mut assets = UserAssets::new(&user_data, &root.join("assets").join("webm"));
    assets.rescan(&cfg.asset_pack);
    stage.set_menu_actions(assets.user_anims());
    let now = Instant::now();
    stage.enter_idle(now);
    crate::trace::mark("配置+几何+素材清单 就绪");

    let worker = DecoderWorker::spawn();

    // 用量监听通道先建（便宜），线程延后到首帧之后拉起（Step 5 冷启动）
    let (usage_tx, usage_rx) = std::sync::mpsc::channel::<TokenSpeedSample>();

    // 桥：事件/点播进 mpsc；/state 读共享快照
    let (event_tx, event_rx) = std::sync::mpsc::channel::<(ZCodeHookEvent, Value)>();
    let (act_tx, act_rx) = std::sync::mpsc::channel::<String>();
    let status_snapshot: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let snap_for_hooks = status_snapshot.clone();
    let hooks = BridgeHooks {
        on_event: Box::new(move |ev, payload| {
            let _ = event_tx.send((ev, payload));
            // 挂起期间（隐藏/锁屏）主循环不排帧：桥事件要主动唤醒一帧消费，
            // /state 快照才保持新鲜
            crate::platform::wake_ui();
        }),
        // `/state` 始终带上 lifecycle（是否绑定 ZCode、当前绑到的 PID）——即使快照还没就绪，
        // 与原 Electron 版 status() 同口径（排查「为什么桌宠没跟着退出」）。
        status: Box::new(move || {
            let mut base = snap_for_hooks
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| json!({ "ok": false, "reason": "renderer-not-ready" }));
            if let Some(obj) = base.as_object_mut() {
                obj.insert(
                    "lifecycle".into(),
                    json!({
                        "bound": crate::watchdog::is_bound(),
                        "ownerPid": crate::watchdog::owner_pid(),
                    }),
                );
            }
            Some(base)
        }),
        act: Box::new(move |action| {
            let ok = act_tx.send(action.to_string()).is_ok();
            crate::platform::wake_ui();
            ok
        }),
    };
    let bridge = BridgeServer::start(hooks)?;
    let _ = bridge.addr();
    crate::trace::mark("解码 worker+用量+桥 就绪");

    let zcode_exe = tray::detect_zcode_exe(&cfg.zcode_exe);
    let pending = PendingInit {
        usage_tx,
        menu_actions: stage.menu_actions.clone(),
        zcode_found: zcode_exe.is_some(),
        icon: tray::load_tray_icon(&root),
    };
    crate::trace::mark("托盘/用量 延后到首帧后");
    let shot = ShotState::from_env();
    let settings_shot = SettingsShot::from_env();
    let shot_mode = settings_shot.is_some();
    let shot_pane = settings::shot_pane_from_env();
    let show_requested = Arc::new(AtomicBool::new(false));
    // 语音播报线程（懒开音频设备；挂起静音位由 consume_light 每拍对齐）
    let voice_mute = Arc::new(AtomicBool::new(false));
    let voice = VoiceHandle::start(voice_mute.clone());
    // 默认台词表：设置页靠它区分「默认句（只读文案+固定语音，只停用不删）」与「用户新增句（可编辑可删）」
    let mut settings_win = SettingsWindow::new(
        settings_shot,
        store.user_config_path().to_path_buf(),
        root.join("assets").join("logo-glm.png"),
    );
    settings_win.set_default_texts(default_texts_from(&root));
    let settings_state = Arc::new(Mutex::new(settings_win));
    let app = PetApp {
        store,
        root_dir: root.clone(),
        user_data: user_data.clone(),
        stage,
        assets,
        worker,
        texture: None,
        event_rx,
        act_rx,
        status_snapshot,
        status: initial_status(now.timestamp_ms()),
        texts: texts_for(&cfg, &root),
        rng: SystemRng::new(),
        live_sample: None,
        final_sample: None,
        last_frame_at: None,
        next_frame_at: None,
        last_tick: now,
        settings: settings_state,
        usage_rx,
        usage: None,
        voice,
        voice_mute,
        last_voice_clip: HashMap::new(),
        voice_pack_warned: None,
        tray: None,
        zcode_exe,
        visible: true,
        full_frame_done: false,
        show_requested: show_requested.clone(),
        shot,
        trace_ui_marked: 0,
        pending_init: Some(pending),
        fonts_dirty: false,
    };
    let mut app = app;
    // 启动问候（含语音；enabled 关时自然静音）。锁屏/熄屏时被后台会话拉起（SessionStart
    // hook）不出声：首拍 consume_light 对齐挂起静音位之前这里先判一次系统挂起
    app.say_status_bubble_opts(now, !platform::suspended_by_system());
    app.report_status();
    // 开发自检：ZCODE_PET_SETTINGS_SHOT 打开设置窗（可选 ZCODE_PET_SETTINGS_PANE 切分区），
    // 900ms 后抓设置窗自身截图再退出（与 Electron 版 settingsWindow.capturePage 同口径）。
    if shot_mode {
        app.open_settings_to(shot_pane);
    }

    let (wx, wy) = app.stage.window_pos();
    let (ww, wh) = app.stage.window_size();
    let mut options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("zcode-pet")
            // 设置窗（第二 viewport）没设 icon 时会继承主 viewport 的 icon；不给的话
            // eframe 会套自己的默认图标（标题栏看到的是通用小窗口，不是 GLM logo）。
            .with_icon(window_icon(&root))
            .with_transparent(true)
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_active(false)
            .with_has_shadow(false)
            .with_inner_size(Vec2::new(ww as f32, wh as f32))
            .with_position(egui::pos2(wx as f32, wy as f32)),
        ..Default::default()
    };
    // 30fps 节奏由 request_repaint_after 驱动，不再叠一层 GL 垂直同步限帧
    // （DWM 合成侧已有同步；避免帧截止时间与 vblank 对齐造成抖动/掉帧）。
    options.glow_options.vsync = false;
    // ---- 呈现后端 POC（Step 3）：ZCODE_PET_RENDERER=glow|wgpu 同一 exe 内 A/B ----
    // wgpu 路径同样关垂直同步（present mode 与 glow vsync=false 对齐，才可比）。
    #[cfg(feature = "wgpu")]
    {
        options.renderer = match std::env::var("ZCODE_PET_RENDERER").as_deref() {
            Ok("wgpu") => eframe::Renderer::Wgpu,
            _ => eframe::Renderer::Glow,
        };
        if options.renderer == eframe::Renderer::Wgpu {
            options.wgpu_options.surface.present_mode =
                eframe::egui_wgpu::wgpu::PresentMode::AutoNoVsync;
        }
    }
    let show_flag_for_listener = show_requested.clone();
    crate::trace::mark("run_native 前（窗口/GL 上下文创建未计）");
    let r = eframe::run_native(
        "zcode-pet",
        options,
        Box::new(move |cc| {
            // 字体表按配置构建：默认内置软糖体；宠物/设置页可分别选系统字体（mmap 加载）。
            crate::fonts::apply_fonts(&cc.egui_ctx, &app.store.config().fonts);
            {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                if let Ok(handle) = cc.window_handle()
                && let RawWindowHandle::Win32(w) = handle.as_raw() {
                    platform::apply_win32_patches(w.hwnd.get());
                }
            }
            // 单实例唤起监听：二实例置位命名事件 → 后台线程置 flag + 唤醒重绘
            platform::spawn_show_listener(cc.egui_ctx.clone(), show_flag_for_listener);
            // 挂起降载的唤醒通道：托盘泵/桥线程/wndproc 都靠这个上下文点重绘
            platform::set_egui_context(cc.egui_ctx.clone());
            // UI 心跳看门狗：主循环停摆超 2s 强制重绘并落 warn 日志（最后一道自愈）
            platform::spawn_ui_watchdog();
            crate::trace::mark("GL 上下文+字体+Win32 补丁 就绪");
            Ok(Box::new(app))
        }),
    );
    r.map_err(|e| e.to_string())
}

fn texts_map(cfg: &PetConfig) -> HashMap<WorkState, Vec<String>> {
    let t = &cfg.work_status_texts;
    [
        (WorkState::Idle, &t.idle),
        (WorkState::Thinking, &t.thinking),
        (WorkState::Working, &t.working),
        (WorkState::Result, &t.result),
        (WorkState::Waiting, &t.waiting),
        (WorkState::Error, &t.error),
        (WorkState::Done, &t.done),
    ]
    .into_iter()
    .map(|(k, v)| (k, v.clone()))
    .collect()
}

/// 当前生效的状态台词池：选中带专属台词的内置包（`voice.pack = "builtin:<id>"`）时
/// 用该包自带的台词表（7 档齐全，与包内语音一一对应）；默认内置 / 用户声音包仍用
/// 用户配置的 `workStatusTexts`（默认台词 + 用户改动）。
fn texts_for(cfg: &PetConfig, root: &std::path::Path) -> HashMap<WorkState, Vec<String>> {
    if let Some(id) = zcode_pet_core::voice_pack::parse_builtin_pack_value(&cfg.voice.pack)
        && let Some(def) = voice::load_builtin_packs(&VoiceDirs {
            user_data: root.to_path_buf(),
            builtin: root.join("assets").join("voice"),
            active_pack: format!("builtin:{id}"),
        })
        .into_iter()
        .find(|d| d.id == id)
    {
        return WORK_STATES
            .iter()
            .map(|w| (*w, def.texts_of(w.as_str()).to_vec()))
            .collect();
    }
    texts_map(cfg)
}

/// 仓库内置默认台词表（assets/config.default.jsonc）：设置页靠它区分「默认句（文案
/// 只读、语音固定，只停用不删）」与「用户新增句（可编辑可删）」——内容出现在这张表里
/// = 默认句。读不到 / 解析失败 → 全空表（退化成全部按用户句处理；宁可少锁也不把
/// 用户句锁死）。
fn default_texts_from(root: &std::path::Path) -> [Vec<String>; 7] {
    let path = root.join("assets").join("config.default.jsonc");
    let Ok(src) = std::fs::read_to_string(&path) else {
        eprintln!("[zcode-pet] 读默认配置失败，台词全部按用户内容处理：{}", path.display());
        return Default::default();
    };
    let parsed = std::panic::catch_unwind(|| {
        parse_jsonc_text(&src).ok().and_then(|raw| assert_complete_config(&raw).ok())
    })
    .unwrap_or(None);
    let Some(def) = parsed else {
        eprintln!("[zcode-pet] 默认配置解析失败，台词全部按用户内容处理");
        return Default::default();
    };
    // 下标 = WORK_STATES 顺序（设置页按同一下标取档），不在这里再手写一份顺序
    std::array::from_fn(|i| def.work_status_texts.of(WORK_STATES[i]).to_vec())
}

/// 窗口图标（设置窗标题栏/任务栏）：读 `assets/logo-glm.png`，整数倍缩到 64×64。
/// 为什么不直接用 256×256：egui/winit 在 Windows 上只建一个 HICON 并作为 ICON_SMALL，
/// 标题栏按 16/24/32px 画，64 是 2×/4× 整数倍（200% DPI 下 32px 仍清晰）；素材缺失时
/// 返回空 `IconData`（eframe 不另设默认图标，保留 exe 资源图标）。
fn window_icon(root: &std::path::Path) -> egui::IconData {
    let Some((w, h, rgba)) = crate::tray::decode_png_rgba(&root.join("assets").join("logo-glm.png"))
    else {
        return egui::IconData::default();
    };
    let (w, h, rgba) = if w == h && w > 64 && w % 64 == 0 {
        (64, 64, downscale_rgba(&rgba, w, 64))
    } else {
        (w, h, rgba)
    };
    egui::IconData {
        rgba,
        width: w,
        height: h,
    }
}

/// 整数倍盒式平均缩小 RGBA（先按 alpha 预乘再平均、最后反预乘，透明边缘不发黑）。
fn downscale_rgba(rgba: &[u8], src: u32, dst: u32) -> Vec<u8> {
    let f = src / dst;
    let mut out = vec![0u8; (dst * dst * 4) as usize];
    for y in 0..dst {
        for x in 0..dst {
            let mut sum = [0u32; 4];
            for dy in 0..f {
                for dx in 0..f {
                    let i = (((y * f + dy) * src + (x * f + dx)) * 4) as usize;
                    let a = rgba[i + 3] as u32;
                    sum[0] += rgba[i] as u32 * a / 255;
                    sum[1] += rgba[i + 1] as u32 * a / 255;
                    sum[2] += rgba[i + 2] as u32 * a / 255;
                    sum[3] += a;
                }
            }
            let o = ((y * dst + x) * 4) as usize;
            // sum[3]==0（全透明块）时分子也全 0，用 max(1) 兜住除零，输出仍是全 0。
            let denom = sum[3].max(1);
            out[o] = (sum[0] * 255 / denom).min(255) as u8;
            out[o + 1] = (sum[1] * 255 / denom).min(255) as u8;
            out[o + 2] = (sum[2] * 255 / denom).min(255) as u8;
            out[o + 3] = (sum[3] / (f * f)) as u8;
        }
    }
    out
}

fn find_root_dir() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("ZCODE_PET_ROOT") {
        let p = PathBuf::from(p);
        if p.join("assets").join("config.default.jsonc").exists() {
            return Ok(p);
        }
    }
    let mut dir = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .parent()
        .map(PathBuf::from)
        .ok_or_else(|| "取 exe 目录失败".to_string())?;
    for _ in 0..6 {
        if dir.join("assets").join("config.default.jsonc").exists() {
            return Ok(dir);
        }
        match dir.parent() {
            Some(p) => dir = p.to_path_buf(),
            None => break,
        }
    }
    Err("找不到 assets/config.default.jsonc（设 ZCODE_PET_ROOT 指向仓库根）".into())
}

fn user_data_dir() -> PathBuf {
    if let Ok(p) = std::env::var("ZCODE_PET_USER_DATA") {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("zcode-pet")
}

// 时间戳（ms epoch）小工具（core 的 PetStatus.at 用 i64 ms）
trait TimestampMs {
    fn timestamp_ms(&self) -> i64;
}
impl TimestampMs for Instant {
    fn timestamp_ms(&self) -> i64 {
        // Instant 无 epoch 基准；用系统时间
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }
}

struct PetApp {
    store: ConfigStore,
    /// 程序资源根目录（assets/config.default.jsonc 所在目录）
    root_dir: PathBuf,
    /// 用户数据目录（%APPDATA%/zcode-pet；config.jsonc/state.json/launcher 指针与启动器副本）
    user_data: PathBuf,
    stage: Stage,
    worker: DecoderWorker,
    texture: Option<egui::TextureHandle>,
    event_rx: Receiver<(ZCodeHookEvent, Value)>,
    act_rx: Receiver<String>,
    status_snapshot: Arc<Mutex<Option<Value>>>,
    status: PetStatus,
    texts: HashMap<WorkState, Vec<String>>,
    rng: SystemRng,
    live_sample: Option<TokenSpeedSample>,
    final_sample: Option<TokenSpeedSample>,
    last_frame_at: Option<Instant>,
    next_frame_at: Option<Instant>,
    last_tick: Instant,
    /// 设置窗共享状态（deferred viewport 回调与主循环共用，见 settings.rs）
    settings: Arc<Mutex<SettingsWindow>>,
    usage_rx: Receiver<TokenSpeedSample>,
    /// 用量监听延后到首帧之后启动（线程 + SQLite 打开不占冷启动路径）
    usage: Option<UsageWatcher>,
    /// 语音播报线程句柄（类型语音池；见 services/voice.rs）
    voice: VoiceHandle,
    /// 挂起静音位：consume_light 每拍对齐挂起判定（隐藏/锁屏/熄屏 = 不出声、截停尾音）
    voice_mute: Arc<AtomicBool>,
    /// 各类型最近一次播的片段名：随机抽取时排除，避免相邻两次说同一句
    last_voice_clip: HashMap<String, String>,
    /// 已告警过的悬空声音包名（配置指向不存在的包时只提醒一次，见 warn_dangling_voice_pack）
    voice_pack_warned: Option<String>,
    assets: UserAssets,
    tray: Option<Tray>,
    zcode_exe: Option<PathBuf>,
    /// 显隐意图位：与真实窗口态每拍在 `reconcile_visible_with_window` 里对齐；
    /// 挂起判定只看真实窗口态，不看它
    visible: bool,
    /// 跑过至少一次完整帧：首帧时 eframe 还没把窗口 show 出来（创建即隐藏防白闪），
    /// 不能把首帧判成挂起，否则托盘/用量初始化会被拖到第二帧。
    full_frame_done: bool,
    /// 单实例唤起请求（二实例 signal → 监听线程置位 → 主循环显示窗口）
    show_requested: Arc<AtomicBool>,
    shot: ShotState,
    /// ZCODE_PET_TRACE 首帧打点阶段：0=未进 ui，1=已进未渲染，2=完成
    trace_ui_marked: u8,
    /// 首帧后初始化的数据包（托盘 + 用量监听延后启动，Step 5 冷启动 −20ms）
    pending_init: Option<PendingInit>,
    /// 字体配置变更待应用（config 保存/恢复默认/重载时置位，logic 里 set_fonts）
    fonts_dirty: bool,
}

/// 首帧后才消费的初始化数据（Tray::new 同步建菜单 ~20ms；UsageWatcher 开 SQLite）。
struct PendingInit {
    usage_tx: std::sync::mpsc::Sender<TokenSpeedSample>,
    menu_actions: Vec<zcode_pet_core::actions::MergedAction>,
    zcode_found: bool,
    icon: tray_icon::Icon,
}

/// 开发自检截图（ZCODE_PET_SHOT / ZCODE_PET_SHOT_EVENT，原 main/index.ts 同款语义）：
/// 首帧渲染后可选注入一条假事件（payload 固定 tool_name=Bash），
/// 1200ms（带事件）/2500ms（不带）后向 egui 请求 Screenshot，拿到图写 PNG 再退出。
struct ShotState {
    path: Option<PathBuf>,
    event: Option<String>,
    first_frame_at: Option<Instant>,
    event_injected: bool,
    requested: bool,
}

impl ShotState {
    fn from_env() -> Self {
        let path = std::env::var("ZCODE_PET_SHOT").ok().filter(|p| !p.trim().is_empty()).map(PathBuf::from);
        let event = std::env::var("ZCODE_PET_SHOT_EVENT").ok().filter(|e| !e.trim().is_empty());
        Self { path, event, first_frame_at: None, event_injected: false, requested: false }
    }
}

pub(crate) fn save_png(path: &PathBuf, img: &egui::ColorImage) -> Result<(), String> {
    let [w, h] = img.resolution();
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    // egui 的 ColorImage 是预乘 alpha；PNG 要直 alpha → 反预乘回来
    let mut rgba: Vec<u8> = Vec::with_capacity(img.pixels().len() * 4);
    for p in img.pixels() {
        let a = p.a() as u32;
        if a == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            rgba.extend_from_slice(&[p.r(), p.g(), p.b(), 255]);
        } else {
            let un = |c: u8| (((c as u32) * 255) / a).min(255) as u8;
            rgba.extend_from_slice(&[un(p.r()), un(p.g()), un(p.b()), p.a()]);
        }
    }
    writer.write_image_data(&rgba).map_err(|e| e.to_string())
}

impl PetApp {
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    fn say_status_bubble(&mut self, now: Instant) {
        self.say_status_bubble_opts(now, false);
    }

    /// 气泡 +（可选）语音。`speak` 只在两处开：启动问候与**里程碑**状态切换（口径见
    /// [`is_voice_milestone`]）——同一状态里的常驻气泡刷新（任务详情变化）只改文本，
    /// 忙碌档内部的逐工具互切也只换气泡，否则状态风暴会变成语音轰炸。
    fn say_status_bubble_opts(&mut self, now: Instant, speak: bool) {
        let (line, said) = status_line_picked(&mut self.rng, &self.status, &self.texts);
        if is_sticky_state(self.status.state) {
            let kind = bubble_kind(self.status.state);
            self.stage.say(&line, Duration::ZERO, kind, true, now);
        } else {
            let dur = if matches!(self.status.state, WorkState::Done | WorkState::Error) {
                10_000
            } else {
                4_000
            };
            let kind = bubble_kind(self.status.state);
            self.stage.say(&line, Duration::from_millis(dur), kind, false, now);
        }
        if speak {
            self.voice_say_for_state(self.status.state, said.as_deref());
        }
    }

    /// 状态 → 播一条语音。带专属台词的内置包：台词与片段在包清单里显式成对，说到
    /// 哪句就播它自己的那段（不查关联表、不随机）。其余情况先查这句台词的显式关联
    /// （config `voiceLineBindings`，设置页里逐句指定）：关联命中且片段在合并池里就
    /// 精确播它；没关联 / 失配（改了台词、片段被删或停用）→ **合并池**（内置 ∪ 当前
    /// 声音包，停用的内置不算）随机抽一条（不与上一条重复）；池空 / 关闭 / 挂起 → 静音。
    fn voice_say_for_state(&mut self, state: WorkState, said: Option<&str>) {
        let v = &self.store.config().voice;
        if !v.enabled || self.voice_mute.load(Ordering::Relaxed) {
            return;
        }
        let dirs = self.voice_dirs(&v.pack);
        // 带专属台词的内置包：显式成对（said → clip_file_name(said)），停用片段不播
        if let Some(def) = voice::active_builtin_pack(&dirs) {
            let Some(said) = said else { return };
            let Some(path) = voice::builtin_clip_for(&dirs, state.as_str(), said, &def) else {
                return;
            };
            let file = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_string();
            let disabled = self.store.config().disabled_defaults.clips_of(state.as_str());
            if disabled.iter().any(|d| d == &file) {
                return;
            }
            self.last_voice_clip
                .insert(state.as_str().to_string(), file);
            self.voice.say_path(
                path,
                SayOpts {
                    volume: v.volume,
                    min_interval_ms: v.min_interval_ms,
                },
            );
            return;
        }
        let pool = voice::merged_pool(
            &dirs,
            state.as_str(),
            self.store.config().disabled_defaults.clips_of(state.as_str()),
        );
        let clip_names: Vec<String> = pool.iter().map(|c| c.file.clone()).collect();
        let binding = said.and_then(|line| {
            self.store
                .config()
                .voice_line_bindings
                .get(state.as_str())
                .and_then(|m| m.get(line))
        });
        let Some(picked) = voice::choose_clip(
            &clip_names,
            binding,
            self.last_voice_clip.get(state.as_str()).map(String::as_str),
            &mut self.rng,
        ) else {
            return;
        };
        self.last_voice_clip
            .insert(state.as_str().to_string(), picked.clone());
        let clip = pool.iter().find(|c| c.file == picked).expect("pick 出自池内");
        self.voice.say_path(
            dirs.clip_path_for(state.as_str(), clip),
            SayOpts {
                volume: v.volume,
                min_interval_ms: v.min_interval_ms,
            },
        );
    }

    /// 语音目录三元组（内置包 + 当前用户声音包名）。
    fn voice_dirs(&self, pack: &str) -> VoiceDirs {
        VoiceDirs {
            user_data: self.user_data.clone(),
            builtin: self.root_dir.join("assets").join("voice"),
            active_pack: pack.to_string(),
        }
    }

    /// 配置里的声音包指向不存在的东西（内置包没随包发出来 / 用户包目录被手动删了）时
    /// 告警一次：运行期已经回落（内置 → 默认内置，用户包 → 只用内置语音），但用户该知道
    /// 自己选的包为什么没声音。同一个包名只提醒一次，不然每次保存设置都刷一条。
    fn warn_dangling_voice_pack(&mut self, pack: &str) {
        let name = pack.trim().to_string();
        if self.voice_pack_warned.as_ref() == Some(&name) {
            return;
        }
        let dirs = self.voice_dirs(&name);
        if !voice::pack_available(&dirs, &name) {
            let fallback = if zcode_pet_core::voice_pack::parse_builtin_pack_value(&name).is_some() {
                "默认内置声音"
            } else {
                "内置语音"
            };
            crate::services::log::warn(&format!(
                "[zcode-pet] 配置里的声音包「{name}」不存在，已回落{fallback}（设置页「声音包」可重新选择）"
            ));
        }
        self.voice_pack_warned = Some(name);
    }

    /// 语音清单（设置页「语音播报」分区）：当前包 7 个类型池 + 已装声音包。
    fn voice_inventory_for(&self, cfg: &PetConfig) -> VoiceInventory {
        voice::inventory(&self.voice_dirs(&cfg.voice.pack))
    }

    fn refresh_voice_inventory(&mut self) {
        let cfg = self.store.config().clone();
        let inv = self.voice_inventory_for(&cfg);
        self.settings.lock().unwrap().refresh_voice_inventory(inv);
    }

    /// 整段替换语义：声音包切换/导入/删除要写**完整** voice 段（只写 pack 会因缺字段被拒）。
    fn voice_patch_with_pack(&self, pack: &str) -> serde_json::Map<String, Value> {
        let mut voice_value = match serde_json::to_value(&self.store.config().voice) {
            Ok(Value::Object(m)) => m,
            _ => serde_json::Map::new(),
        };
        voice_value.insert("pack".into(), Value::String(pack.to_string()));
        let mut patch = serde_json::Map::new();
        patch.insert("voice".into(), Value::Object(voice_value));
        patch
    }

    fn report_status(&self) {
        let line = status_line(&mut SystemRng::new(), &self.status, &self.texts);
        let token_speed = self.live_sample.as_ref().map(|s| {
            json!({
                "phase": match s.phase { TokenSpeedPhase::Live => "live", TokenSpeedPhase::Final => "final" },
                "turnKey": s.turn_key,
                "tokPerSec": s.tok_per_sec,
                "tokens": s.tokens,
                "at": s.at,
            })
        });
        let snap = json!({
            "ok": true,
            "state": self.status.state.as_str(),
            "tool": self.status.tool,
            "error": self.status.error,
            "event": self.status.event.map(|e| e.as_str()),
            "line": line,
            "at": self.status.at,
            "tokenSpeed": token_speed,
        });
        *self.status_snapshot.lock().unwrap() = Some(snap);
    }

    fn update_speed_badge(&mut self) {
        if !self.stage.cfg.token_speed.enabled {
            self.stage.set_speed_badge(None);
            return;
        }
        if is_sticky_state(self.status.state) {
            let text = self
                .live_sample
                .as_ref()
                .and_then(|s| s.tok_per_sec.map(|v| format!("⚡ {}", format_speed(Some(v)))));
            self.stage.set_speed_badge(text);
        } else if self.status.state == WorkState::Done {
            let text = self.final_sample.as_ref().map(|s| {
                format!("⚡ {} tok · {}", format_tokens(s.tokens as f64), format_speed(s.tok_per_sec))
            });
            self.stage.set_speed_badge(text);
        } else {
            self.stage.set_speed_badge(None);
        }
    }

    /// 动画名 → 实际文件（散装 → 套件 → 内置，每请求即时查盘：丢新文件立即生效）
    fn anim_path(&self, name: &str) -> Option<PathBuf> {
        self.assets
            .resolve_anim_path(name, &self.stage.cfg.asset_pack)
    }

    // ---------- ZCode 事件路由（renderer.ts onZcodeEvent 的移植） ----------

    fn handle_zcode_event(&mut self, event: ZCodeHookEvent, payload: Value, now: Instant) {
        if event == ZCodeHookEvent::Stop
            && let Some(usage) = &self.usage {
                // 收工定格少等最多一个轮询周期（用量线程未起时忽略——首帧前无 Stop）
                usage.poke();
            }
        let prev = self.status.state;
        let pl = ZCodeHookPayload::from_json(&payload);
        self.status = reduce_event(&self.status, event, &pl, self.now_ms());

        // **先上报再决定要不要打断动画**（工具名可能变了；/state 必须活）
        self.report_status();
        self.update_speed_badge();

        let line = status_line(&mut self.rng, &self.status, &self.texts);
        if !should_interrupt(prev, self.status.state) {
            // 同状态重复不打断动画；但任务详情变了要刷新常驻气泡
            if is_sticky_state(self.status.state) && line != self.stage.bubble.text {
                self.say_status_bubble(now);
            }
            return;
        }

        // **先改 workMode，再决定播什么**（顺序反了回 idle 会留死窗，见 TS 注释）
        let sticky = is_sticky_state(self.status.state);
        let state_anim = self.state_anim(self.status.state);
        if sticky {
            self.stage.set_work_mode(true, Some(&state_anim));
        } else {
            self.stage.set_work_mode(false, None);
        }
        if self.status.state == WorkState::Idle {
            self.stage.enter_idle(now);
        } else {
            let once = matches!(self.status.state, WorkState::Done | WorkState::Error);
            self.stage.play(&state_anim, once, now);
        }
        // 状态切换：气泡必换，语音只在里程碑出声——忙碌档内部（思考/干活/整理结果）的
        // 互切是逐工具发生的，每次都开口长任务能播几十条
        let speak = is_voice_milestone(prev, self.status.state);
        self.say_status_bubble_opts(now, speak);

        // 等待批准 / 出错：额外 Q 弹一下强调
        if self.status.state == WorkState::Waiting {
            self.stage.squash = Some(crate::stage::SquashState {
                amount: 0.8,
                start: now,
                duration_ms: 240.0,
            });
        }
        if self.status.state == WorkState::Error {
            self.stage.squash = Some(crate::stage::SquashState {
                amount: 0.7,
                start: now,
                duration_ms: 240.0,
            });
        }
    }

    fn state_anim(&self, state: WorkState) -> String {
        let e = &self.stage.cfg.animations.events;
        match state {
            WorkState::Idle => e.idle.clone(),
            WorkState::Thinking => e.thinking.clone(),
            WorkState::Working => e.working.clone(),
            WorkState::Result => e.result.clone(),
            WorkState::Waiting => e.waiting.clone(),
            WorkState::Error => e.error.clone(),
            WorkState::Done => e.done.clone(),
        }
    }

    // ---------- 动作点播（/pet 斜命令 + 设置页预览） ----------

    fn handle_act(&mut self, action: String, now: Instant) {
        if let Some(rest) = action.strip_prefix("preview ") {
            let anim = rest.trim().to_string();
            if !anim.is_empty() {
                let label = label_for(&anim, &self.stage.menu_actions);
                self.stage.play_action(&anim, &label, now);
            }
            return;
        }
        match action.as_str() {
            "hello" => {
                self.stage.play("wave", true, now);
                self.stage.say("你好呀", Duration::from_millis(2500), "", false, now);
            }
            "dance" => {
                self.stage.play("dance", true, now);
                self.stage.say("看我跳舞！", Duration::from_millis(2500), "", false, now);
            }
            "sleep" => {
                self.stage.play("sleep-loop", true, now);
                self.stage.say("那我先眯一会儿……", Duration::from_millis(2500), "", false, now);
            }
            "work" => {
                self.stage.play("reviewing", true, now);
                self.stage.say("开工！", Duration::from_millis(2500), "", false, now);
            }
            "wait" => {
                self.stage.play("waiting", true, now);
                self.stage.say("等你点头呢", Duration::from_millis(2500), "", false, now);
            }
            "celebrate" => {
                self.stage.play("celebrate", true, now);
                self.stage.say("搞定！", Duration::from_millis(2500), "", false, now);
            }
            "flip" => {
                self.stage.flip_facing();
                self.stage.say("咦，这边？", Duration::from_millis(2000), "", false, now);
            }
            "replay" => self.stage.replay(&mut self.rng, now),
            "reset" => {
                self.stage.reset_position(now);
                self.stage.say("回原位啦", Duration::from_millis(2000), "", false, now);
            }
            other => {
                if let Some(key) = other.strip_prefix("play ") {
                    let key = key.trim();
                    if let Some(a) = self
                        .stage
                        .menu_actions
                        .iter()
                        .find(|a| a.anim == key || a.label == key)
                        .cloned()
                    {
                        self.stage.play_action(&a.anim, &a.label, now);
                        return;
                    }
                }
                self.stage.play("wave", true, now);
                self.stage.say("？", Duration::from_millis(2000), "", false, now);
            }
        }
    }

    // ---------- 显隐 / 托盘事件 ----------

    /// 显隐统一入口：同步意图位与托盘文案，再走平台层直接 ShowWindow（并重贴窗口样式）。
    /// 不走 `ViewportCommand::Visible`——winit 的 `set_visible` 会把样式重写成带标题栏、
    /// 非 LAYERED（透明失效变黑底），且命令帧末才应用（挂起帧里重查仍判定窗口不可见）。
    fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if let Some(t) = &mut self.tray {
            t.set_visible_state(visible);
        }
        platform::set_window_visible(visible);
    }

    /// 让意图位与托盘文案跟上真实窗口态：外部把窗口显示出来（Win+D 恢复 / shell
    /// ShowWindow / 外部最小化还原）或外部隐藏/最小化时都同步。挂起判定本身只看真实窗口态，
    /// 这里只是让托盘菜单文案（隐藏我/显示我）与下一击的切换方向正确。
    fn reconcile_visible_with_window(&mut self) {
        if !self.full_frame_done {
            return; // 首帧前窗口按设计是隐藏的（eframe 防白闪），不是外部显隐
        }
        let real = platform::window_visible();
        if real != self.visible {
            self.visible = real;
            if let Some(t) = &mut self.tray {
                t.set_visible_state(real);
            }
        }
    }

    fn handle_tray_event(&mut self, ev: TrayEvent, now: Instant) {
        match ev {
            TrayEvent::ToggleVisible => {
                // 按真实窗口态切（不是翻意图位）：外部隐藏/最小化后点托盘总是「显示」，
                // 不会因意图位与窗口不同步而先翻成隐藏、得再点一次
                let want = !platform::window_visible();
                self.set_visible(want);
            }
            TrayEvent::ResetPosition => self.stage.reset_position(now),
            TrayEvent::Replay => self.stage.replay(&mut self.rng, now),
            TrayEvent::PlayAnim(anim) => {
                if let Some(a) = self.stage.menu_actions.iter().find(|a| a.anim == anim).cloned() {
                    self.stage.play_action(&a.anim, &a.label, now);
                }
            }
            TrayEvent::FlipFacing => self.stage.flip_facing(),
            TrayEvent::OpenSettings => self.open_settings_to(None),
            TrayEvent::ReloadConfig => self.reload_config(now),
            TrayEvent::OpenZCode => {
                if let Some(exe) = &self.zcode_exe {
                    tray::open_zcode(exe);
                }
            }
            TrayEvent::Quit => {
                self.store.flush_state();
                std::process::exit(0);
            }
        }
    }

    /// 配置生效统一出口（原 main/index.ts 的 pushConfig）：重扫素材 → 推给舞台热应用 →
    /// 刷新托盘。设置保存/恢复默认/素材操作/托盘重载都走这里。
    fn apply_config(&mut self, cfg: PetConfig, now: Instant) {
        self.texts = texts_for(&cfg, &self.root_dir);
        // 声音包换了：「上一条」按文件名记，新包里的同名片段不该被当成刚播过
        if cfg.voice.pack != self.stage.cfg.voice.pack {
            self.last_voice_clip.clear();
        }
        self.warn_dangling_voice_pack(&cfg.voice.pack);
        // 字体段变了才重建字体表（普通保存不重置字形图集）
        let fonts_changed = cfg.fonts != self.stage.cfg.fonts;
        self.stage.apply_config(cfg.clone());
        if fonts_changed {
            self.fonts_dirty = true;
        }
        self.assets.rescan(&self.stage.cfg.asset_pack);
        self.stage.set_menu_actions(self.assets.user_anims());
        if let Some(t) = &mut self.tray {
            t.refresh_play_menu(&self.stage.menu_actions);
        }
        self.zcode_exe = tray::detect_zcode_exe(&cfg.zcode_exe);
        if let Some(t) = &mut self.tray {
            t.set_zcode_enabled(self.zcode_exe.is_some());
        }
        if is_sticky_state(self.status.state) {
            self.say_status_bubble(now);
        }
        self.update_speed_badge();
    }

    /// 托盘「重载配置」：重读合并 + 推给舞台 + 重扫素材 + 刷新托盘。
    fn reload_config(&mut self, now: Instant) {
        let cfg = self
            .store
            .reload(|m| {
                eprintln!("{m}");
                crate::services::log::warn(m);
            })
            .clone();
        self.apply_config(cfg, now);
        if self.settings.lock().unwrap().open {
            self.refresh_settings_inventory();
        }
    }

    // ---------- 设置窗（Phase 4B） ----------

    fn settings_inventory_for(
        &self,
        cfg: &PetConfig,
    ) -> zcode_pet_core::user_assets::AssetsInventory {
        settings::build_inventory(&self.assets, cfg)
    }

    /// 打开设置窗（或托盘/菜单再次触发）：首次打开回填表单 + 刷新清单；
    /// 窗口已开则只聚焦（原 Electron 版 `settingsWindow.show(); focus();` 语义），不重填丢草稿。
    fn open_settings_to(&mut self, pane: Option<SettingsPane>) {
        {
            let mut st = self.settings.lock().unwrap();
            if st.open {
                if let Some(p) = pane {
                    st.pane = p;
                }
                st.focus_requested = true;
                return;
            }
        }
        let cfg = self.store.config().clone();
        let inventory = self.settings_inventory_for(&cfg);
        let voice_inv = self.voice_inventory_for(&cfg);
        let mut st = self.settings.lock().unwrap();
        st.open(&cfg, inventory);
        st.refresh_voice_inventory(voice_inv);
        if let Some(p) = pane {
            st.pane = p;
        }
    }

    fn refresh_settings_inventory(&mut self) {
        let cfg = self.store.config().clone();
        let inventory = self.settings_inventory_for(&cfg);
        let mut st = self.settings.lock().unwrap();
        st.refresh_inventory(inventory);
        st.has_user_file = self.store.user_config_path().exists();
    }

    /// 每帧把设置窗挂到第二 viewport（`open=false` 时不挂 → egui 移除窗口）。
    fn present_settings(&mut self, ctx: &Context) {
        let (open, focus) = {
            let mut st = self.settings.lock().unwrap();
            let focus = std::mem::take(&mut st.focus_requested);
            (st.open, focus)
        };
        if !open {
            return;
        }
        let shared = self.settings.clone();
        // 上次关闭位置（state.json）仍在屏内就原样恢复，离屏夹回，首次居中主屏。
        let saved_pos = self.store.state_snapshot().settings_window_position;
        let win_pos = settings::resolve_window_position(saved_pos, &self.stage.geo);
        ctx.show_viewport_deferred(
            settings::viewport_id(),
            settings::viewport_builder(Some(win_pos)),
            move |ui, _class| {
                if let Ok(mut st) = shared.lock() {
                    settings::draw(ui, &mut st);
                }
            },
        );
        if focus {
            ctx.send_viewport_cmd_to(settings::viewport_id(), ViewportCommand::Focus);
        }
    }

    /// 主循环排水设置窗操作队列（UI 回调只投递 ops，落盘与状态刷新都在这里）。
    fn process_settings_ops(&mut self, ctx: &Context, now: Instant) {
        let ops: Vec<SettingsOp> = {
            let mut st = self.settings.lock().unwrap();
            std::mem::take(&mut st.ops)
        };
        if ops.is_empty() {
            return;
        }
        for op in ops {
            self.exec_settings_op(op, now);
        }
        ctx.request_repaint_of(settings::viewport_id());
    }

    fn exec_settings_op(&mut self, op: SettingsOp, now: Instant) {
        match op {
            SettingsOp::Save(patch) => match self.store.save(&patch).cloned() {
                Some(cfg) => {
                    self.apply_config(cfg.clone(), now);
                    let inventory = self.settings_inventory_for(&cfg);
                    let voice_inv = self.voice_inventory_for(&cfg);
                    let mut st = self.settings.lock().unwrap();
                    st.fill_from_config(&cfg);
                    st.refresh_inventory(inventory);
                    st.refresh_voice_inventory(voice_inv);
                    st.set_status("已保存，桌宠即时生效", StatusKind::Ok);
                }
                None => self.settings.lock().unwrap().set_status(
                    "有字段不合法（检查数值范围与完整段落），已取消保存",
                    StatusKind::Err,
                ),
            },
            SettingsOp::Reset => {
                let cfg = self.store.reset().clone();
                self.apply_config(cfg.clone(), now);
                let inventory = self.settings_inventory_for(&cfg);
                let voice_inv = self.voice_inventory_for(&cfg);
                let mut st = self.settings.lock().unwrap();
                st.fill_from_config(&cfg);
                st.refresh_inventory(inventory);
                st.refresh_voice_inventory(voice_inv);
                st.set_status("已恢复默认", StatusKind::Ok);
            }
            SettingsOp::Reveal => {
                let file = self.store.user_config_path().to_path_buf();
                if file.exists() {
                    platform::reveal_in_explorer(&file);
                } else if let Some(dir) = file.parent() {
                    platform::open_folder(dir);
                }
            }
            SettingsOp::VoicePreview => {
                // 「随便听一句」：全部状态合并池（内置 ∪ 当前包）里随机抽一条（无视开关与最小间隔）
                let v = &self.store.config().voice;
                let dirs = self.voice_dirs(&v.pack);
                let disabled_all = &self.store.config().disabled_defaults.clips;
                let all: Vec<PathBuf> = WORK_STATES
                    .iter()
                    .flat_map(|w| {
                        let disabled = disabled_all
                            .get(w.as_str())
                            .map(Vec::as_slice)
                            .unwrap_or(&[]);
                        voice::merged_pool(&dirs, w.as_str(), disabled)
                            .into_iter()
                            .map(|c| dirs.clip_path_for(w.as_str(), &c))
                            .collect::<Vec<_>>()
                    })
                    .collect();
                if all.is_empty() {
                    self.settings.lock().unwrap().set_status("还没有任何语音", StatusKind::Err);
                    return;
                }
                let idx = (self.rng.next_f64() * all.len() as f64).floor() as usize;
                self.voice
                    .preview_path(all[idx.min(all.len() - 1)].clone(), v.volume);
                self.settings.lock().unwrap().set_status("试听播放中…", StatusKind::Ok);
            }
            SettingsOp::VoiceApplyPack(name) => {
                let dirs = self.voice_dirs(&name);
                if !voice::pack_available(&dirs, &name) {
                    self.settings.lock().unwrap().set_status(
                        &format!("声音包不存在：{name}（先「导入声音包」或「新建声音包」）"),
                        StatusKind::Err,
                    );
                    return;
                }
                if self.store.save(&self.voice_patch_with_pack(&name)).is_none() {
                    self.settings.lock().unwrap().set_status("写入配置失败", StatusKind::Err);
                    return;
                }
                let cfg = self.store.config().clone();
                self.apply_config(cfg, now);
                self.refresh_voice_inventory();
                let msg = if name.is_empty() || name.trim().starts_with("builtin:") {
                    format!(
                        "已切换到内置声音「{}」",
                        voice::pack_display_name(&dirs, &name)
                    )
                } else {
                    format!("已切换到声音包「{name}」")
                };
                self.settings.lock().unwrap().set_status(&msg, StatusKind::Ok);
            }
            SettingsOp::VoiceImportPack => {
                // 原生文件对话框是阻塞模态：暂停看门狗预期（与素材导入同口径）
                platform::set_ui_expect_frames(false);
                let picked = rfd::FileDialog::new()
                    .set_title("选择声音包文件夹（按类型子文件夹放 mp3，导入后自动启用）")
                    .pick_folder();
                let Some(dir) = picked else {
                    self.settings.lock().unwrap().set_status("已取消", StatusKind::None);
                    return;
                };
                let dirs = self.voice_dirs("");
                match voice::import_pack(&dirs, &dir) {
                    Ok(r) => {
                        if self.store.save(&self.voice_patch_with_pack(&r.name)).is_none() {
                            self.refresh_voice_inventory();
                            self.settings.lock().unwrap().set_status(
                                "声音包已拷入，但写入配置失败（可在「当前声音」手动选择）",
                                StatusKind::Err,
                            );
                            return;
                        }
                        let cfg = self.store.config().clone();
                        self.apply_config(cfg, now);
                        self.refresh_voice_inventory();
                        // 同名合并 / 有拷贝失败都要点名：不能让用户以为全是新包、全进来了
                        let mut msg = format!(
                            "已{}「{}」（{} 条语音）",
                            if r.merged { "合并到已有声音包" } else { "导入并启用声音包" },
                            r.name,
                            r.imported
                        );
                        if r.failed > 0 {
                            msg.push_str(&format!("，另有 {} 条拷贝失败（文件被占用？）", r.failed));
                        }
                        self.settings.lock().unwrap().set_status(&msg, StatusKind::Ok);
                    }
                    Err(e) => self.settings.lock().unwrap().set_status(&e, StatusKind::Err),
                }
            }
            SettingsOp::VoiceCreatePack { name } => {
                let trimmed = name.trim().to_string();
                if let Err(e) = voice::create_pack(&self.voice_dirs(""), &trimmed) {
                    self.settings.lock().unwrap().set_status(&e, StatusKind::Err);
                    return;
                }
                if self.store.save(&self.voice_patch_with_pack(&trimmed)).is_none() {
                    self.refresh_voice_inventory();
                    self.settings.lock().unwrap().set_status(
                        "声音包已创建，但写入配置失败（可在「当前声音」手动选择）",
                        StatusKind::Err,
                    );
                    return;
                }
                let cfg = self.store.config().clone();
                self.apply_config(cfg, now);
                self.refresh_voice_inventory();
                self.settings.lock().unwrap().set_status(
                    &format!("已创建并启用声音包「{trimmed}」，往下面各类型里「添加语音」吧"),
                    StatusKind::Ok,
                );
            }
            SettingsOp::VoiceDeletePack { name } => {
                let dirs = self.voice_dirs("");
                if !voice::delete_pack(&dirs, &name) {
                    self.settings.lock().unwrap().set_status(
                        "删除失败：声音包不存在，或包里有文件被占用",
                        StatusKind::Err,
                    );
                    return;
                }
                if self.store.config().voice.pack.trim() == name
                    && self.store.save(&self.voice_patch_with_pack("")).is_some()
                {
                    let cfg = self.store.config().clone();
                    self.apply_config(cfg, now);
                }
                self.refresh_voice_inventory();
                self.settings
                    .lock()
                    .unwrap()
                    .set_status(&format!("已删除声音包「{name}」"), StatusKind::Ok);
            }
            SettingsOp::VoiceAddClipForLine { ty, line } => {
                // 原生文件对话框是阻塞模态：暂停看门狗预期（与素材导入同口径）
                platform::set_ui_expect_frames(false);
                let picked = rfd::FileDialog::new()
                    .set_title("给这句台词选一条语音（mp3）")
                    .add_filter("语音片段", &["mp3"])
                    .pick_file();
                let Some(src) = picked else {
                    self.settings.lock().unwrap().set_status("已取消", StatusKind::None);
                    return;
                };
                // 拷进包里的名字就是关联要记的名字（扩展名归一小写 .mp3，同名覆盖）；
                // 不是 mp3 直接拒——以前会把 .wav 也记成一个并不存在的 .mp3 关联
                let Some(clip) = src.file_name().and_then(voice::mp3_dest_name) else {
                    self.settings
                        .lock()
                        .unwrap()
                        .set_status("只能添加 mp3 格式的语音", StatusKind::Err);
                    return;
                };
                let dirs = self.voice_dirs(&self.store.config().voice.pack);
                match voice::add_clips(&dirs, &ty, &[src]) {
                    Ok(r) if r.imported > 0 => {
                        self.refresh_voice_inventory();
                        let st = &mut *self.settings.lock().unwrap();
                        st.bind_voice_line(&ty, &line, &clip);
                        st.set_status("已拷入语音并记下关联；点底部「保存」后生效", StatusKind::Ok);
                    }
                    Ok(_) => self.settings.lock().unwrap().set_status(
                        "语音没拷进去（文件被占用？），换一个再试",
                        StatusKind::Err,
                    ),
                    Err(e) => self.settings.lock().unwrap().set_status(&e, StatusKind::Err),
                }
            }
            SettingsOp::VoicePreviewClip { ty, file, builtin } => {
                let v = &self.store.config().voice;
                let dirs = self.voice_dirs(&v.pack);
                let clip_of = |b: bool| voice::PoolClip { file: file.clone(), builtin: b };
                // 列表条目标了来源，这里按来源解析；反向路径兜底（同名片段两处都有时
                // 用户想听的可能是另一份）
                let path = dirs.clip_path_for(&ty, &clip_of(builtin));
                let path = if path.is_file() {
                    Some(path)
                } else {
                    let alt = dirs.clip_path_for(&ty, &clip_of(!builtin));
                    alt.is_file().then_some(alt)
                };
                match path {
                    Some(path) => {
                        self.voice.preview_path(path, v.volume);
                        self.settings
                            .lock()
                            .unwrap()
                            .set_status("试听播放中…（无声请检查系统音量）", StatusKind::Ok);
                    }
                    None => {
                        self.settings
                            .lock()
                            .unwrap()
                            .set_status("这条语音不存在了", StatusKind::Err);
                    }
                }
            }
            SettingsOp::VoiceDeleteClip { ty, file, .. } => {
                let dirs = self.voice_dirs(&self.store.config().voice.pack);
                match voice::delete_clip(&dirs, &ty, &file) {
                    Ok(true) => {
                        // 指向被删片段的关联要不要解除：合并池里用户同名片段优先，删掉用户那份
                        // 后内置的同名片段会「浮现」，关联照样命中——只有这个文件名彻底不在池
                        // 里了才解除（草稿镜像随下次保存落盘 + 已保存配置立即）
                        let disabled = self
                            .store
                            .config()
                            .disabled_defaults
                            .clips_of(&ty)
                            .to_vec();
                        let gone = !voice::merged_pool(&dirs, &ty, &disabled)
                            .iter()
                            .any(|c| c.file == file);
                        let pruned_draft = gone
                            && self
                                .settings
                                .lock()
                                .unwrap()
                                .unbind_clip_references(&ty, &file);
                        if gone {
                            let mut map = self.store.config().voice_line_bindings.clone();
                            if let Some(m) = map.get_mut(&ty) {
                                m.retain(|_, v| v != &file);
                                if m.is_empty() {
                                    map.remove(&ty);
                                }
                            }
                            let mut patch = serde_json::Map::new();
                            if let Ok(v) = serde_json::to_value(&map) {
                                patch.insert("voiceLineBindings".into(), v);
                                let _ = self.store.save(&patch);
                            }
                        }
                        self.refresh_voice_inventory();
                        self.settings.lock().unwrap().set_status(
                            if pruned_draft {
                                "已删除，指向它的台词关联也一并解除"
                            } else if gone {
                                "已删除"
                            } else {
                                "已删除；同名的内置语音还在，原来指向它的关联继续有效"
                            },
                            StatusKind::Ok,
                        );
                    }
                    _ => {
                        self.settings.lock().unwrap().set_status(
                            "删除失败：文件不存在或正被播放占用（稍后再试）",
                            StatusKind::Err,
                        );
                    }
                }
            }
            SettingsOp::ApplyPack(name) => {
                if !name.is_empty() && !self.assets.list_asset_packs().contains(&name) {
                    self.settings.lock().unwrap().set_status(
                        &format!("套件不存在：{name}（先「导入形象套件」）"),
                        StatusKind::Err,
                    );
                    return;
                }
                let mut patch = serde_json::Map::new();
                patch.insert("assetPack".into(), Value::String(name.clone()));
                if self.store.save(&patch).is_none() {
                    self.settings.lock().unwrap().set_status("写入配置失败", StatusKind::Err);
                    return;
                }
                let cfg = self.store.config().clone();
                self.apply_config(cfg, now);
                self.refresh_settings_inventory();
                let msg = if name.is_empty() {
                    "已切回内置形象".to_string()
                } else {
                    format!("已切换到「{name}」")
                };
                self.settings.lock().unwrap().set_status(&msg, StatusKind::Ok);
            }
            SettingsOp::ImportAnims => {
                // 原生文件对话框是阻塞模态：暂停看门狗预期，避免把对话框停留误报成卡死
                platform::set_ui_expect_frames(false);
                let picked = rfd::FileDialog::new()
                    .set_title("导入动画（可多选 webm）")
                    .add_filter("动画素材", &["webm"])
                    .pick_files();
                let Some(files) = picked.filter(|f| !f.is_empty()) else {
                    self.settings.lock().unwrap().set_status("已取消", StatusKind::None);
                    return;
                };
                let r = self.assets.import_loose(&files);
                let cfg = self.store.config().clone();
                self.apply_config(cfg, now);
                self.refresh_settings_inventory();
                let (msg, kind) = if r.imported + r.replaced == 0 {
                    if r.skipped > 0 {
                        (
                            format!("没有可导入的 webm（跳过 {} 个）", r.skipped),
                            StatusKind::None,
                        )
                    } else {
                        ("已取消".to_string(), StatusKind::None)
                    }
                } else {
                    let replaced = if r.replaced > 0 {
                        format!("（其中 {} 个覆盖同名）", r.replaced)
                    } else {
                        String::new()
                    };
                    let skipped = if r.skipped > 0 {
                        format!("，跳过 {} 个", r.skipped)
                    } else {
                        String::new()
                    };
                    (
                        format!("已导入 {} 个动画{replaced}{skipped}", r.imported),
                        StatusKind::Ok,
                    )
                };
                self.settings.lock().unwrap().set_status(&msg, kind);
            }
            SettingsOp::ImportPack => {
                // 原生文件对话框是阻塞模态：暂停看门狗预期，避免把对话框停留误报成卡死
                platform::set_ui_expect_frames(false);
                let picked = rfd::FileDialog::new()
                    .set_title("选择套件文件夹（其下的 webm 将整套导入并启用）")
                    .pick_folder();
                let Some(dir) = picked else {
                    self.settings.lock().unwrap().set_status("已取消", StatusKind::None);
                    return;
                };
                match self.assets.import_pack(&dir) {
                    Ok((pack, r)) => {
                        let mut patch = serde_json::Map::new();
                        patch.insert("assetPack".into(), Value::String(pack.clone()));
                        if self.store.save(&patch).is_none() {
                            // 套件已拷入但写配置失败：刷新清单让用户能在下拉里手动选
                            self.refresh_settings_inventory();
                            self.settings.lock().unwrap().set_status(
                                "套件已拷入，但写入配置失败（可在「当前形象」手动选择）",
                                StatusKind::Err,
                            );
                            return;
                        }
                        let cfg = self.store.config().clone();
                        self.apply_config(cfg, now);
                        self.refresh_settings_inventory();
                        self.settings.lock().unwrap().set_status(
                            &format!("已导入并启用套件「{pack}」（{} 个动作）", r.imported),
                            StatusKind::Ok,
                        );
                    }
                    Err(e) => self.settings.lock().unwrap().set_status(&e, StatusKind::Err),
                }
            }
            SettingsOp::DeleteAnim {
                source,
                anim,
                pack,
                shown,
            } => {
                let ok = match source {
                    AssetSource::Pack => self
                        .assets
                        .delete_pack_anim(pack.as_deref().unwrap_or(""), &anim),
                    _ => self.assets.delete_loose_anim(&anim),
                };
                if !ok {
                    self.settings.lock().unwrap().set_status(
                        "删除失败：文件不存在，或正被播放占用（换台后再试）",
                        StatusKind::Err,
                    );
                    return;
                }
                let cfg = self.store.config().clone();
                self.apply_config(cfg, now);
                self.refresh_settings_inventory();
                self.settings
                    .lock()
                    .unwrap()
                    .set_status(&format!("已删除「{shown}」"), StatusKind::Ok);
            }
            SettingsOp::DeletePack { name } => {
                let ok = self.assets.delete_pack(&name);
                if !ok {
                    self.settings.lock().unwrap().set_status(
                        "删除失败：套件不存在，或套件里有文件被占用",
                        StatusKind::Err,
                    );
                    return;
                }
                if self.store.config().asset_pack.trim() == name {
                    let mut patch = serde_json::Map::new();
                    patch.insert("assetPack".into(), Value::String(String::new()));
                    let _ = self.store.save(&patch); // 删的就是当前形象：回落内置
                }
                let cfg = self.store.config().clone();
                self.apply_config(cfg, now);
                self.refresh_settings_inventory();
                self.settings.lock().unwrap().set_status(
                    &format!("已删除套件「{name}」，回落内置形象"),
                    StatusKind::Ok,
                );
            }
            SettingsOp::Preview { anim } => {
                if self
                    .assets
                    .anim_source(&anim, &self.stage.cfg.asset_pack)
                    .is_none()
                {
                    self.settings
                        .lock()
                        .unwrap()
                        .set_status(&format!("素材不存在：{anim}"), StatusKind::Err);
                } else {
                    self.handle_act(format!("preview {anim}"), now);
                }
            }
            SettingsOp::SetStartupWithZcode(enabled) => {
                let mut patch = serde_json::Map::new();
                patch.insert(
                    "startup".into(),
                    json!({ "withZcode": enabled }),
                );
                match self.store.save(&patch).cloned() {
                    Some(cfg) => {
                        self.apply_config(cfg.clone(), now);
                        let mut st = self.settings.lock().unwrap();
                        st.startup_with_zcode = cfg.startup.with_zcode;
                        st.set_status(
                            if enabled {
                                "已开启随 ZCode 启动（下次 SessionStart 生效）"
                            } else {
                                "已关闭随 ZCode 启动（可改用桌面快捷方式启动）"
                            },
                            StatusKind::Ok,
                        );
                    }
                    None => {
                        let cur = self.store.config().startup.with_zcode;
                        let mut st = self.settings.lock().unwrap();
                        st.startup_with_zcode = cur;
                        st.set_status("写入启动设置失败", StatusKind::Err);
                    }
                }
            }
            SettingsOp::CreateDesktopShortcut => {
                let res = std::env::current_exe()
                    .map_err(|e| format!("取当前程序路径失败：{e}"))
                    .and_then(|exe| {
                        crate::services::shortcut::create_desktop_shortcut(
                            &self.user_data,
                            &self.root_dir,
                            &exe,
                        )
                    });
                match res {
                    Ok(lnk) => self.settings.lock().unwrap().set_status(
                        &format!(
                            "已创建桌面快捷方式：{}",
                            lnk.file_name().and_then(|s| s.to_str()).unwrap_or(crate::services::shortcut::SHORTCUT_NAME)
                        ),
                        StatusKind::Ok,
                    ),
                    Err(e) => self
                        .settings
                        .lock()
                        .unwrap()
                        .set_status(&format!("创建桌面快捷方式失败：{e}"), StatusKind::Err),
                }
            }
            SettingsOp::RemoveDesktopShortcut => {
                match crate::services::shortcut::remove_desktop_shortcut() {
                    Ok(true) => self
                        .settings
                        .lock()
                        .unwrap()
                        .set_status("已删除桌面快捷方式", StatusKind::Ok),
                    Ok(false) => self
                        .settings
                        .lock()
                        .unwrap()
                        .set_status("桌面本来就没有快捷方式", StatusKind::None),
                    Err(e) => self
                        .settings
                        .lock()
                        .unwrap()
                        .set_status(&format!("删除桌面快捷方式失败：{e}"), StatusKind::Err),
                }
            }
            SettingsOp::SaveWindowPos(pos) => {
                self.store.set_settings_window_position(pos.x, pos.y);
            }
        }
    }

    // ---------- 命令排水 ----------

    fn drain_commands(&mut self, ctx: &Context, now: Instant) {
        let cmds: Vec<crate::stage::Command> = std::mem::take(&mut self.stage.commands);
        for cmd in cmds {
            match cmd {
                crate::stage::Command::MoveWindow { x, y } => {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(x as f32, y as f32)));
                }
                crate::stage::Command::Decode { anim, once, generation } => {
                    if generation != self.stage.play_token {
                        // 过期世代直接丢：挂起期间（隐藏/锁屏）事件仍会走 stage.play 把
                        // Decode 压进 commands 而 drain_commands 不跑，恢复时这里会攒着
                        // 一串旧请求——全派发的话 worker 得逐个开解码器（回落路径还是
                        // spawn ffmpeg），最新一段的首帧被排在队尾（实测恢复可卡 0.5-2s）。
                        continue;
                    }
                    let Some(path) = self.anim_path(&anim) else {
                        eprintln!(
                            "[zcode-pet] 动画素材缺失：{anim}（散装/套件/内置都查过）"
                        );
                        // 缺素材：直接当播完处理，防止链卡死
                        self.stage.on_anim_ended(&mut self.rng, now);
                        continue;
                    };
                    self.worker.request(DecodeRequest { path, generation, once });
                    self.next_frame_at = None;
                }
                crate::stage::Command::SavePosition { x, y } => {
                    self.store.note_resting_position(x, y, now);
                }
                crate::stage::Command::SaveFacing(f) => self.store.set_facing(f, now),
                crate::stage::Command::OpenSettings => self.open_settings_to(None),
                crate::stage::Command::HideWindow => {
                    // 走统一显隐入口：ShowWindow 同步隐藏 + 同步托盘文案
                    self.set_visible(false);
                }
            }
        }
    }

    // ---------- 轻事件消费（挂起帧与完整帧共用） ----------

    /// 桥事件 / /act 点播 / 托盘 / 用量样本——挂起期间也要消费的部分：
    /// /state 快照保持新鲜、托盘「显示我」能穿过挂起、收工样本不丢。
    /// 显示热插拔 / 设置 ops / 输入 / 舞台 / 渲染不在内（只属于完整帧）。
    /// `App::logic`（含最小化时 eframe 只跑逻辑拍的路径）与 `ui()` 都会调它。
    fn consume_light(&mut self, now: Instant) {
        // 挂起静音位先对齐再消费事件：挂起（隐藏/锁屏/熄屏；设置窗开着不算）时不入队
        // 新台词，语音线程播中也会据这位置截停尾音——与挂起门「隐藏 ≈0%」同一口径。
        let window_visible = platform::window_visible() || !self.full_frame_done;
        let settings_open = self.settings.lock().map(|s| s.open).unwrap_or(false);
        let suspended = is_suspended(window_visible, platform::suspended_by_system(), settings_open);
        self.voice_mute.store(suspended, Ordering::Relaxed);
        // 1) 桥事件
        let events: Vec<(ZCodeHookEvent, Value)> = self.event_rx.try_iter().collect();
        for (ev, payload) in events {
            self.handle_zcode_event(ev, payload, now);
        }
        // 2) /act 点播
        let acts: Vec<String> = self.act_rx.try_iter().collect();
        for a in acts {
            self.handle_act(a, now);
        }
        // 2.2) 托盘事件
        let tray_events = tray::poll_events();
        for ev in tray_events {
            self.handle_tray_event(ev, now);
        }
        // 2.5) 用量样本（live/final 门控与渲染端 token-speed 逻辑同款）
        let samples: Vec<TokenSpeedSample> = self.usage_rx.try_iter().collect();
        for s in samples {
            match s.phase {
                TokenSpeedPhase::Final => self.final_sample = Some(s),
                TokenSpeedPhase::Live => {
                    if let Some(f) = &self.final_sample
                        && f.turn_key != s.turn_key {
                            self.final_sample = None;
                        }
                    self.live_sample = Some(s);
                }
            }
            self.update_speed_badge();
            self.report_status();
        }
    }

    // ---------- 帧消费（PTS 节拍） ----------

    /// 空闲降帧判定：纯静止循环才降（performance.idleFps）。转身/漫游/点播动画、
    /// 气泡、菜单、拖拽、抛掷、挤压一律排除——这些动作快或有交互，降帧肉眼可见。
    /// 状态用「非进行中/等待态」（Idle/Done/Error）而不是只认 Idle：reduce_event 没有
    /// Done→Idle 转换，一轮 Stop 后 state 一直停在 Done（出错停在 Error），而那段时间
    /// 播的正是空闲链——只认 Idle 会让真实使用里最长的空闲段（等用户下一句话）拿不到
    /// 降帧。Done 的 once 段与气泡由 `!once` / `!bubble.visible` 另行排除。
    fn is_idle_loop(&self) -> bool {
        idle_eligible_state(self.status.state)
            && !self.stage.work_mode
            && !self.stage.once
            && !self.stage.bubble.visible
            && self.stage.menu.is_none()
            && !self.stage.drag.dragging
            && self.stage.throw.is_none()
            && self.stage.squash.is_none()
            && self.stage.wander.is_none()
    }

    fn consume_frames(&mut self, ctx: &Context, now: Instant) -> bool {
        let due = self.next_frame_at.is_none_or(|t| now >= t);
        if !due {
            return false;
        }
        let idle = self.is_idle_loop();
        // 空闲降帧第一半：环没满就先不消费（8ms 后再看）。worker 在环满时阻塞等空位，
        // 这样解码速率**精确**贴住显示速率——不能「排空到最新帧」：那会让 worker 每
        // 42ms 全速补 4 帧（实测 ffmpeg 反而冲到 ~45% 单核，比不降帧还贵）。
        // 门本身在 ready_for_idle 里：ended/error 时必须放行（否则错误永远不 pop，
        // 循环素材出错会定格在最后一帧 + 8ms 重试空转）。
        if idle && !self.worker.ring.ready_for_idle() {
            self.next_frame_at = Some(now + Duration::from_millis(8));
            return false;
        }
        let (gen_id, frame, ended, err) = self.worker.ring.pop();
        if gen_id != self.stage.play_token {
            return false; // 旧世代残帧，丢
        }
        if let Some(e) = err {
            eprintln!("[zcode-pet] 解码失败：{e}");
            self.stage.last_frame_at = None;
            self.stage.on_anim_ended(&mut self.rng, now);
            return false;
        }
        if let Some(f) = frame {
            let img = ColorImage::from_rgba_premultiplied([f.width, f.height], &f.rgba);
            match &mut self.texture {
                // 首帧建全尺寸纹理；之后用 set_partial → glTexSubImage2D 原位替换像素，
                // 避免每帧 glTexImage2D 重新分配 0.92MB 纹理存储。
                Some(h) => h.set_partial([0, 0], img, egui::TextureOptions::LINEAR),
                None => {
                    crate::trace::mark("首张解码帧上屏");
                    self.texture = Some(ctx.load_texture("pet", img, egui::TextureOptions::LINEAR));
                }
            }
            self.last_frame_at = Some(now);
            // 空闲时按 idleFps 拉长展示间隔（不小于素材帧间隔）；其余按 PTS 原速
            let advance = if idle {
                idle_frame_interval(self.stage.cfg.performance.idle_fps, f.duration_ms)
            } else {
                Duration::from_millis(f.duration_ms)
            };
            self.next_frame_at = Some(now + advance);
            return true;
        }
        if ended && self.stage.once {
            // once 播放到 EOF → 统一续链路由
            self.stage.last_frame_at = None;
            self.stage.on_anim_ended(&mut self.rng, now);
            self.next_frame_at = None;
            return false;
        }
        if frame.is_none() {
            // 环空且未 EOF（解码跟不上 / 换段 spawn gap）：4ms 后再取。不设的话
            // next_frame_at 停在过去 → request_repaint_after(0) 整帧空转（换段
            // ffmpeg 冷启动 gap 实测 ~500ms，等于免费烧了半秒 CPU）。
            self.next_frame_at = Some(now + Duration::from_millis(4));
        }
        false
    }

    // ---------- 输入 ----------

    fn handle_pointer(&mut self, ctx: &Context, now: Instant) {
        let outer = ctx
            .input(|i| i.viewport().outer_rect.map(|r| r.min))
            .unwrap_or(Pos2::ZERO);
        let hit = self.stage.hit_rect();
        let input = ctx.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.pointer.any_released(),
                i.pointer.latest_pos(),
                i.pointer.interact_pos(),
                i.pointer.secondary_pressed(),
            )
        });
        let (pressed, down, released, latest, interact, secondary) = input;
        // outer_rect 与 egui 指针坐标同为 ui points（逻辑 DIP，egui ViewportInfo 文档
        // "in monitor space and ui points scale"），直接相加即屏幕 DIP——不要 /ppp。
        // 注意 outer_rect 每帧只更新一次：跟手期间窗口在动、重放事件是逐个到达的，
        // 逐事件相加会有 ±1 帧的滞后毛刺；速度估计靠均值+峰值混合 + TRAIL_SAMPLE_MS
        // 节流消化，别在这里做逐事件补偿。
        let to_screen = |p: Pos2| -> (f64, f64) {
            (outer.x as f64 + p.x as f64, outer.y as f64 + p.y as f64)
        };

        // 右键：命中区内弹主菜单
        if secondary
            && let Some(p) = latest.or(interact) {
                let in_hit = p.x >= hit.x as f32
                    && p.x < (hit.x + hit.width) as f32
                    && p.y >= hit.y as f32
                    && p.y < (hit.y + hit.height) as f32;
                if in_hit {
                    self.stage.open_menu((p.x as f64, p.y as f64), MenuPage::Main, now);
                }
            }

        if pressed
            && let Some(p) = latest.or(interact) {
                let in_hit = p.x >= hit.x as f32
                    && p.x < (hit.x + hit.width) as f32
                    && p.y >= hit.y as f32
                    && p.y < (hit.y + hit.height) as f32;
                if in_hit {
                    self.stage.pointer_down(to_screen(p), now);
                }
            }
        if down && self.stage.drag.dragging
            && let Some(p) = latest.or(interact) {
                self.stage.pointer_move(to_screen(p), now);
            }
        if released && self.stage.drag.dragging {
            self.stage.pointer_up(&mut self.rng, now);
        }
    }

    // ---------- 菜单动作 ----------

    fn run_menu_main(&mut self, which: usize, now: Instant) {
        self.stage.close_menu();
        match which {
            0 => {
                // 打个招呼
                self.stage.play("wave", true, now);
                self.stage.say("你好呀", Duration::from_millis(2000), "", false, now);
            }
            1 => {
                // 换个动作 → 选择页
                let anchor = self.stage.menu.as_ref().map(|m| m.anchor).unwrap_or((10.0, 10.0));
                self.stage.open_menu(anchor, MenuPage::Actions, now);
            }
            2 => {
                // 摸摸头
                self.stage.play("emotion-starry", true, now);
                self.stage.squash = Some(crate::stage::SquashState {
                    amount: 0.75,
                    start: now,
                    duration_ms: 240.0,
                });
            }
            3 => {
                self.stage.flip_facing();
                self.stage.say("咦，这边？", Duration::from_millis(1800), "", false, now);
            }
            4 => self.stage.reset_position(now),
            5 => self.open_settings_to(None),
            6 => {
                // 隐藏我
                self.stage.commands.push(crate::stage::Command::HideWindow);
            }
            _ => {}
        }
    }

    // ---------- 渲染 ----------

    fn draw(&mut self, ui: &mut egui::Ui, now: Instant) {
        let painter = ui.painter().clone();
        let margin = self.stage.margin as f32;
        let size = self.stage.size as f32;
        let height = self.stage.height as f32;

        // ---- 视频层：朝向镜像 + 挤压只作用在视频盒 ----
        let video_rect = ERect::from_min_size(egui::pos2(margin, margin), Vec2::new(size, height));
        if let Some(tex) = self.texture.clone() {
            let squash = self.stage.squash_scale(now) as f32;
            // 挤压以视频盒中心为轴（对齐 CSS transform-origin: center）
            let scaled_h = height * squash;
            let top = video_rect.center().y - scaled_h / 2.0;
            let dst = ERect::from_min_max(egui::pos2(video_rect.min.x, top), egui::pos2(video_rect.max.x, top + scaled_h));
            let uv = if self.stage.facing == zcode_pet_core::config::PetFacing::Right {
                ERect::from_min_max(egui::pos2(1.0, 0.0), egui::pos2(0.0, 1.0))
            } else {
                ERect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
            };
            let mut mesh = egui::Mesh::default();
            mesh.add_rect_with_uv(dst, uv, Color32::WHITE);
            mesh.texture_id = tex.id();
            painter.add(egui::Shape::mesh(mesh));
        }

        // ---- 气泡 ----
        if self.stage.bubble.visible && !self.stage.bubble.text.is_empty() {
            self.draw_bubble(&painter, margin, size);
        }

        // ---- 速度角标 ----
        if let Some(badge) = self.stage.speed_badge.clone() {
            let f = (self.stage.size * 0.04).round() as f32;
            let color = Color32::from_rgb(255, 200, 60);
            let galley = painter.layout_no_wrap(badge, crate::fonts::pet_font_id(f.max(10.0)), color);
            let work_area = self.stage.geo.areas.get(self.stage.current_screen()).map(|a| {
                let (wx, wy) = self.stage.window_pos();
                ERect::from_min_max(
                    egui::pos2((a.x - wx) as f32, (a.y - wy) as f32),
                    egui::pos2((a.x + a.width - wx) as f32, (a.y + a.height - wy) as f32),
                )
            });
            let rect = speed_badge_rect(margin, size, height, galley.size(), work_area);
            painter.galley(rect.min, galley, color);
        }

        // ---- 右键菜单浮层 ----
        if self.stage.menu.as_ref().is_some_and(|m| m.open) {
            self.draw_menu(ui, now);
        }
    }

    fn draw_bubble(&self, painter: &egui::Painter, margin: f32, size: f32) {
        let f = (self.stage.size * 0.0455).round() as f32;
        let font = crate::fonts::pet_font_id(f.max(11.0));
        let text = &self.stage.bubble.text;
        // 用 galley 量文本尺寸（包含换行）
        let max_w = (size * 16.0).min(size + 2.0 * margin - 8.0);
        let galley = painter.layout(text.clone(), font.clone(), Color32::from_black_alpha(235), max_w);
        let pad_x = f * 0.6;
        let pad_y = f * 0.45;
        let min_w = f * 5.7143;
        let w = (galley.size().x + 2.0 * pad_x).max(min_w).min(max_w);
        let h = galley.size().y + 2.0 * pad_y;
        // bottom: calc(100% - size*0.108) 相对舞台（舞台顶 = margin）
        let bottom_y = margin + (self.stage.size as f32 * 0.108);
        let center_x = margin + size / 2.0;
        let rect = ERect::from_min_size(egui::pos2(center_x - w / 2.0, bottom_y - h), Vec2::new(w, h));
        let bg = match self.stage.bubble.kind {
            "is-waiting" => Color32::from_rgba_unmultiplied(255, 243, 224, 245),
            "is-error" => Color32::from_rgba_unmultiplied(255, 228, 228, 245),
            "is-done" => Color32::from_rgba_unmultiplied(228, 255, 236, 245),
            _ => Color32::from_rgba_unmultiplied(255, 255, 255, 240),
        };
        painter.rect_filled(rect, f * 0.5, bg);
        painter.rect_stroke(
            rect,
            f * 0.5,
            egui::Stroke::new(1.0, Color32::from_black_alpha(24)),
            egui::StrokeKind::Inside,
        );
        let text_pos = egui::pos2(center_x - galley.size().x / 2.0, rect.center().y - galley.size().y / 2.0);
        painter.galley(text_pos, galley, Color32::from_black_alpha(235));
    }

    fn draw_menu(&mut self, ui: &mut egui::Ui, now: Instant) {
        let Some(menu) = self.stage.menu.clone() else { return };
        let (vx, vy, vw, vh) = self.stage.menu_viewport();
        let (inset, max_w, max_h) = menu_limits(vw as f32, vh as f32);
        let vp = ERect::from_min_size(
            egui::pos2(vx as f32, vy as f32),
            egui::vec2(vw as f32, vh as f32),
        );
        let page = menu.page;
        let mut action: Option<usize> = None;
        let mut action_anim: Option<(String, String)> = None;
        let mut back = false;
        let mut random = false;

        // 贴光标弹出，但整块菜单夹进「窗口 ∩ 当前屏工作区」的内缩视口：
        // 宠物贴屏幕底边站立时窗口本身伸到任务栏后面，不夹取的话菜单下半截（隐藏我）
        // 会掉出屏外/被任务栏盖住；菜单高于视口时在内部滚动（见 menu_limits 的高度上限）。
        let area = egui::Area::new(egui::Id::unique("pet-menu"))
            .fixed_pos(egui::pos2(menu.anchor.0 as f32, menu.anchor.1 as f32))
            .constrain_to(vp.shrink(inset))
            .order(egui::Order::Foreground);

        let resp = area.show(ui.ctx(), |ui2| {
            // 右键菜单属于宠物窗一侧：文字样式切到「宠物字体」家族
            crate::fonts::apply_pet_family_to_ui(ui2);
            egui::Frame::popup(ui2.style())
                .fill(Color32::from_rgb(250, 250, 250))
                .show(ui2, |ui3| {
                    ui3.set_max_width(max_w);
                    egui::ScrollArea::vertical()
                        .max_height(max_h)
                        .auto_shrink([true, true])
                        .show(ui3, |ui3| {
                            match page {
                                MenuPage::Main => {
                                    for (i, label) in ["打个招呼", "换个动作", "摸摸头", "转个身"].iter().enumerate() {
                                        if ui3.button(*label).clicked() {
                                            action = Some(i);
                                        }
                                    }
                                    if ui3.button("回到初始位置").clicked() {
                                        action = Some(4);
                                    }
                                    if ui3.button("设置").clicked() {
                                        action = Some(5);
                                    }
                                    if ui3.button("隐藏我").clicked() {
                                        action = Some(6);
                                    }
                                }
                                MenuPage::Actions => {
                                    if ui3.button("随机来一个").clicked() {
                                        random = true;
                                    }
                                    ui3.separator();
                                    egui::Grid::new("pet-menu-grid").num_columns(2).show(ui3, |ui4| {
                                        let mut col = 0;
                                        for a in &self.stage.menu_actions {
                                            if ui4.button(a.label.clone()).clicked() {
                                                action_anim = Some((a.anim.clone(), a.label.clone()));
                                            }
                                            col += 1;
                                            if col % 2 == 0 {
                                                ui4.end_row();
                                            }
                                        }
                                    });
                                    ui3.separator();
                                    if ui3.button("返回").clicked() {
                                        back = true;
                                    }
                                }
                            }
                        });
                });
        });

        // 菜单外点击关闭
        if let Some(m) = &self.stage.menu
            && menu.open && !m.open {
                return;
            }
        if ui.ctx().input(|i| i.pointer.any_click()) {
            let click = ui.ctx().input(|i| i.pointer.interact_pos());
            let inside = click.is_some_and(|p| resp.response.rect.contains(p));
            if !inside && action.is_none() && action_anim.is_none() && !random && !back {
                // 点在菜单外（且没有点到菜单项）→ 关
                // 注意：菜单项点击的帧同帧 any_click 也为真，所以上面用 action_* 排除了
                self.stage.close_menu();
                return;
            }
        }

        if let Some(i) = action {
            self.run_menu_main(i, now);
        }
        if let Some((anim, label)) = action_anim {
            self.stage.close_menu();
            self.stage.play_action(&anim, &label, now);
        }
        if random {
            self.stage.close_menu();
            self.stage.replay(&mut self.rng, now);
        }
        if back
            && let Some(m) = self.stage.menu.as_ref() {
                let anchor = m.anchor;
                self.stage.open_menu(anchor, MenuPage::Main, now);
            }
    }
}

impl eframe::App for PetApp {
    /// 逻辑拍：eframe 在 `ui()` 之前都会先调这里；窗口最小化时 eframe 只跑逻辑拍不跑
    /// `ui()`（`ViewportInfo::visible()` 看 minimized/occluded）——托盘/桥事件与单实例
    /// 唤起必须在这里也消费，否则最小化后连托盘「显示我」都收不到、窗口永远捞不回来。
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        // 单实例唤起：二实例请求显示桌宠（原 second-instance → show()）
        if self.show_requested.swap(false, Ordering::SeqCst) {
            self.set_visible(true);
        }
        self.reconcile_visible_with_window();
        // 设置窗 ops 在 logic 也排一次：关窗位置落盘这类操作在桌宠隐藏（ui 提前 return）时
        // 仍必须执行；放 consume_light 前，避免同帧 Quit 直接 exit 漏掉未处理的写盘。
        self.process_settings_ops(ctx, now);
        self.consume_light(now);
        if self.fonts_dirty {
            self.fonts_dirty = false;
            crate::fonts::apply_fonts(ctx, &self.store.config().fonts);
            ctx.request_repaint();
        }
        // 重绘兜底（2026-12-28 托盘右键卡死修复）：eframe 0.38 Windows 的
        // check_redraw_requests 把 250ms 内等不到 RedrawRequested 的窗口降级成
        // PassMode::LogicOnly——只调本函数、不调 ui()，并从两个重绘调度表里删掉窗口。
        // 若下一帧排程只写在 ui() 末尾（以前就是这样），这次降级后没有任何定时唤醒，
        // eframe 直接 ControlFlow::Wait 永久休眠（主线程被托盘模态菜单挡住 >250ms
        // 就能触发）。这里每个 logic 拍都排一个长延时兜底：run_logic 开头的
        // begin_pass_repaint_logic 已把 repaint_delay 重置，所以本请求必能发出
        // RequestRepaint；正常完整帧随后由 ui() 末尾更短的 when 覆盖（eframe 取 min，
        // 不吃掉 idleFps 降帧）；挂起态用 1s 对齐心跳，避免把隐藏功耗抬起来。
        let window_visible = platform::window_visible() || !self.full_frame_done;
        let settings_open = self.settings.lock().map(|s| s.open).unwrap_or(false);
        let suspended = is_suspended(window_visible, platform::suspended_by_system(), settings_open);
        platform::set_ui_expect_frames(!suspended);
        ctx.request_repaint_after(Duration::from_millis(if suspended {
            SUSPEND_HEARTBEAT_MS
        } else {
            LOGIC_FALLBACK_REPAINT_MS
        }));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        if self.trace_ui_marked == 0 {
            self.trace_ui_marked = 1;
            crate::trace::mark("首帧 ui 进入");
        }
        // ---- 自检截图推进（ZCODE_PET_SHOT）----
        if let Some(path) = self.shot.path.clone() {
            let first = *self.shot.first_frame_at.get_or_insert(now);
            if !self.shot.event_injected {
                self.shot.event_injected = true;
                if let Some(ev_name) = self.shot.event.clone()
                    && let Some(ev) = ZCodeHookEvent::parse(&ev_name) {
                        self.handle_zcode_event(
                            ev,
                            json!({ "hook_event_name": ev_name, "tool_name": "Bash" }),
                            now,
                        );
                    }
            }
            let wait = if self.shot.event.is_some() { 1200 } else { 2500 };
            if !self.shot.requested && now.duration_since(first) >= Duration::from_millis(wait) {
                self.shot.requested = true;
                self.store.flush_state();
                // egui 0.38：request_screenshot(callback) —— 像素就绪回调里写 PNG 即退出
                // （与原 app.quit() 语义：flush 已在请求前做完）
                let path2 = path.clone();
                ctx.request_screenshot(move |img| {
                    if let Err(e) = save_png(&path2, &img) {
                        eprintln!("[zcode-pet] 截图写盘失败：{e}");
                    }
                    println!("[zcode-pet] 截图已保存：{}", path2.display());
                    std::process::exit(0);
                });
            }
        }
        // ---- 挂起降载：窗口不可见（托盘/右键「隐藏我」、外部隐藏、最小化）或系统挂起
        // （锁屏/会话断开/熄屏）时，跳过舞台推进/解码消费/绘制且**不排正常帧**；轻事件仍在
        // `logic`/本帧消费（/state 新鲜、托盘可唤醒）；设置窗开着时不挂起（独立 viewport 的
        // ops 队列靠主循环排水）。
        // 判定只认真实窗口态（`window_visible`）+ 系统挂起，不叠「意图位」：外部把窗口显示
        // 出来（Win+D 恢复 / shell ShowWindow）也能立刻恢复，不会被陈旧意图卡死。
        // 首帧例外：eframe 建窗先隐藏（防白闪）、首帧画完才 show，不能把首帧判成挂起。
        // 实测基线：隐藏后旧实现仍 ~13% 单核（pet 7.8% + ffmpeg 5.2%），挂起门后归零；
        // 心跳（1s）只跑 consume_light，不渲染不解码。
        let window_visible = platform::window_visible() || !self.full_frame_done;
        let settings_open = self.settings.lock().map(|s| s.open).unwrap_or(false);
        if is_suspended(window_visible, platform::suspended_by_system(), settings_open) {
            self.consume_light(now);
            let window_visible = platform::window_visible() || !self.full_frame_done;
            let settings_open = self.settings.lock().map(|s| s.open).unwrap_or(false);
            if is_suspended(window_visible, platform::suspended_by_system(), settings_open) {
                // 保持挂起：不渲染不解码，但每拍兜底——
                //   · 1s 心跳：唤醒被 egui 吞掉（repaint_delay==0）/ WTS·电源恢复消息漏收 /
                //     外部 ShowWindow 没触发有效唤醒时，最多 1s 后重新检查窗口态自愈；
                //   · 心跳也让 repaint_delay 保持非 0，外部 wake_ui 的请求能正常回调；
                //   · 顺手重贴样式（外部/系统改动兜底；幂等，无变化不写回）。
                platform::apply_window_styles();
                ctx.request_repaint_after(Duration::from_millis(SUSPEND_HEARTBEAT_MS));
                // 挂起心跳拍也算一次 UI 帧：看门狗据此区分「主循环活着在挂起」与
                // 「主循环睡死」（挂起态 expect=false，看门狗不干预，只是留痕）。
                platform::set_ui_expect_frames(false);
                platform::mark_ui_frame();
                return;
            }
            // 同帧被唤醒（典型：托盘「显示我」/ 外部 ShowWindow 已同步生效）→ 落进完整帧
        }

        let dt = now.duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;

        // 命中框/交互态同步给 Win32 子类化与样式（穿透切换 + 样式兜底）
        let hit = self.stage.hit_rect();
        platform::set_hit_box_phys(hit.x, hit.y, hit.width, hit.height, ctx.pixels_per_point());
        let cursor_inside = platform::cursor_in_rect(&ctx, hit);
        platform::sync_pointer_state(cursor_inside, self.stage.input_busy());

        // 1-2.5) 轻事件消费（桥 / 点播 / 托盘 / 用量；logic() 已消费过则此处为空操作）
        self.consume_light(now);
        // 2.7) 显示热插拔（WM_DISPLAYCHANGE）：重算几何并夹回
        if platform::take_display_changed() {
            self.stage.update_geometry(platform::enumerate_displays());
        }
        // 2.8) 设置窗操作队列（UI 回调只投递 ops，这里落盘/刷状态）
        self.process_settings_ops(&ctx, now);
        // 3) 输入
        self.handle_pointer(&ctx, now);

        // 4) 舞台推进 + 抛掷物理
        self.stage.tick(now, self.last_frame_at.is_some_and(|t| t == now));
        self.stage.step_throw(dt, now);

        // 5) 帧消费（返回是否收到了新帧——喂看门狗）
        let arrived = self.consume_frames(&ctx, now);
        if arrived {
            self.stage.last_frame_at = Some(now);
        }

        // 6) 命令排水（可能触发新的解码）
        self.drain_commands(&ctx, now);

        // 7) 状态写盘防抖
        self.store.tick(now);

        // 8) 渲染
        self.draw(ui, now);
        // 完整帧跑过：之后挂起判定直接采信真实窗口态（首帧时窗口尚未 show）
        self.full_frame_done = true;
        if self.trace_ui_marked == 1 {
            // 首帧渲染完成：现在才做托盘 + 用量监听（数据在 pending_init，
            // 冷启动路径因此少 ~20ms 同步初始化，窗口更早出现）
            crate::trace::mark("首帧渲染完成");
            self.trace_ui_marked = 2;
            if let Some(init) = self.pending_init.take() {
                self.usage = Some(UsageWatcher::start(move |s| {
                    let _ = init.usage_tx.send(s);
                }));
                self.tray = Tray::new(&init.menu_actions, init.zcode_found, init.icon);
            }
        }

        // 9) 设置窗（第二 viewport）：open=false 时不挂，egui 自动回收窗口
        self.present_settings(&ctx);

        // 下次重绘：帧节拍 / 气泡收起 / 菜单收起 / 状态写盘 / 拖拽中
        let mut wake: Option<Instant> = self.next_frame_at;
        let earlier = |t: Option<Instant>, cur: &mut Option<Instant>| {
            *cur = match (*cur, t) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (None, b) => b,
                (a, None) => a,
            };
        };
        if self.stage.bubble.visible {
            earlier(self.stage.bubble.hide_at, &mut wake);
        }
        if self.stage.menu.as_ref().is_some_and(|m| m.open) {
            earlier(self.stage.menu.as_ref().map(|m| m.close_at), &mut wake);
        }
        earlier(
            self.store.pending_write_in(now).map(|d| now + d),
            &mut wake,
        );
        if self.stage.drag.dragging || self.stage.throw.is_some() {
            earlier(Some(now + Duration::from_millis(16)), &mut wake);
        }
        let when = wake
            .map(|t| t.saturating_duration_since(now))
            .unwrap_or(Duration::from_millis(33))
            .min(Duration::from_millis(500));
        ctx.request_repaint_after(when);
        platform::set_ui_expect_frames(true);
        platform::mark_ui_frame();
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }
}

/// 空闲降帧允许的状态：非进行中/等待态（`is_sticky_state` 的反面 = Idle / Done / Error；
/// 后两者是持久终态，动画播完 once 段后回空闲链）。
fn idle_eligible_state(state: WorkState) -> bool {
    !is_sticky_state(state)
}

/// 空闲降帧的一帧展示间隔：idleFps → ms，下限是素材帧间隔（30fps → 33ms）。
/// 取整用 round 不用 ceil：ceil(1000/30)=34ms 会让「idleFps=30 不降帧」变成 29.4fps；
/// round 下 30→33ms 与素材帧时长一致，31..60 被 max 拉回 33ms（不加速、不降帧）。
fn idle_frame_interval(idle_fps: u32, frame_ms: u64) -> Duration {
    let ms = (1000.0 / idle_fps.max(1) as f64).round() as u64;
    Duration::from_millis(ms).max(Duration::from_millis(frame_ms))
}

fn label_for(anim: &str, actions: &[zcode_pet_core::actions::MergedAction]) -> String {
    if let Some(a) = actions.iter().find(|a| a.anim == anim) {
        return a.label.clone();
    }
    if let Some(l) = zcode_pet_core::actions::functional_anim_label(anim) {
        return l.to_string();
    }
    anim.to_string()
}

/// 挂起判定（纯函数，可测）：只看真实窗口可见性（`window_visible` 读
/// `IsWindowVisible && !IsIconic`）与系统挂起（锁屏/会话断开/熄屏）——不再叠「显隐意图位」，
/// 外部显示/恢复都能直接解除挂起。设置窗开着时例外——它是独立 viewport，ops 队列靠主循环
/// 排水，挂起会让设置页按钮「点了没反应」。
fn is_suspended(window_visible: bool, sys_suspended: bool, settings_open: bool) -> bool {
    (sys_suspended || !window_visible) && !settings_open
}

/// 速度角标矩形（窗口局部 DIP）：水平居中于视频盒，文本框底边贴视频盒底边——
/// 整段落在视频盒底部留白（`FEET_Y=330` 到画面底 360 那段）里。宠物贴工作区底边
/// 站立时视频盒底边 = 任务栏顶，角标只有留在视频盒内才不会被任务栏切掉下半截
/// （旧公式把 `+f` 当半行高、实际半行高是 `f/2`，角标整体下沉半行；而像素底边又
/// 越出视频盒，grounded 时正好压在任务栏下面）。最后再把矩形夹进当前屏工作区，
/// 防宠物被拖/甩到屏幕左右边缘时角标被屏幕边裁掉。
fn speed_badge_rect(margin: f32, size: f32, height: f32, text: Vec2, work_area: Option<ERect>) -> ERect {
    let centered = ERect::from_min_size(
        egui::pos2(margin + size / 2.0 - text.x / 2.0, margin + height - text.y),
        text,
    );
    let Some(area) = work_area else {
        return centered;
    };
    let max_x = (area.max.x - text.x).max(area.min.x);
    let max_y = (area.max.y - text.y).max(area.min.y);
    ERect::from_min_size(
        egui::pos2(centered.min.x.clamp(area.min.x, max_x), centered.min.y.clamp(area.min.y, max_y)),
        text,
    )
}

/// 右键菜单的视口尺寸口径（窗口局部 DIP）：`(inset, max_w, max_h)`。
/// 贴光标弹出时四边留 `inset=4px`；高度上限 `max(120, vh-8)`
/// 内部滚动，宽度上限 `min(220, max(120, vw-8))`——宠物贴屏幕底/边时窗口本身伸到
/// 任务栏/屏外，菜单必须按「窗口 ∩ 当前屏工作区」夹取，否则下半截掉出屏外。
fn menu_limits(vw: f32, vh: f32) -> (f32, f32, f32) {
    let inset = if vw > 8.0 && vh > 8.0 { 4.0 } else { 0.0 };
    let max_w = (vw - 2.0 * inset).clamp(120.0, 220.0);
    let max_h = (vh - 2.0 * inset).max(120.0);
    (inset, max_w, max_h)
}

#[cfg(test)]
mod tests {
    use super::{
        downscale_rgba, idle_eligible_state, idle_frame_interval, is_suspended, menu_limits, speed_badge_rect,
        window_icon,
    };
    use egui::Rect as ERect;
    use std::time::Duration;

    #[test]
    fn 窗口图标_从logo缩到64且透明边缘不发黑() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..");
        let icon = window_icon(&root);
        assert_eq!((icon.width, icon.height), (64, 64));
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);

        // 2×2 盒式缩小：左上不透明红 + 其余透明 → 平均 alpha=63，rgb 仍须为纯红（不混黑）
        let src = [255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let out = downscale_rgba(&src, 2, 1);
        assert_eq!(out[0], 255, "预乘平均后反预乘：红通道保持 255");
        assert_eq!(out[3], 63, "alpha 为 255/4=63");
    }

    #[test]
    fn 空闲降帧的状态门槛_idle_done_error_允许_进行中不降() {
        use zcode_pet_core::types::WorkState;
        // 契约：只有「进行中/等待」的 sticky 状态不降帧；Done/Error 是持久终态（reduce_event
        // 没有 Done→Idle 转换），动画已回空闲链 → 必须允许降帧，否则真实空闲段拿不到 24fps。
        for s in [WorkState::Idle, WorkState::Done, WorkState::Error] {
            assert!(idle_eligible_state(s), "{s:?} 应允许空闲降帧");
        }
        for s in [WorkState::Thinking, WorkState::Working, WorkState::Result, WorkState::Waiting] {
            assert!(!idle_eligible_state(s), "{s:?} 进行中/等待态不降帧");
        }
    }

    #[test]
    fn 空闲帧间隔_idle_fps_到展示间隔() {
        assert_eq!(idle_frame_interval(24, 33), Duration::from_millis(42), "24fps → 42ms");
        assert_eq!(
            idle_frame_interval(30, 33),
            Duration::from_millis(33),
            "idleFps=30 即不降帧：必须正好 33ms（ceil 会给出 34ms ≈ 29.4fps）"
        );
        assert_eq!(idle_frame_interval(60, 33), Duration::from_millis(33), "超素材帧率不快于 30fps");
        assert_eq!(idle_frame_interval(10, 33), Duration::from_millis(100), "下限 10fps → 100ms");
        assert_eq!(idle_frame_interval(0, 33), Duration::from_secs(1), "非法 0 被 max(1) 兜住");
    }

    #[test]
    fn 速度角标_贴底站立时完整落在视频盒与工作区内() {
        // 真机配置：scale=70% → size=323.4 DIP；工作区底边 = 视频盒底边（宠物 grounded）。
        // 文本尺寸取实测（"⚡ 1.1k tok · 285 tok/s"，f=13 → 177.3×13）。
        let size = 462.0f32 * 0.7;
        let margin = size * 0.5;
        let height = size * 9.0 / 16.0;
        let text = egui::vec2(177.3, 13.0);
        let area = ERect::from_min_max(
            egui::pos2(-margin, -margin),
            egui::pos2(size + margin, height + margin),
        );
        let rect = speed_badge_rect(margin, size, height, text, Some(area));
        // 旧口径下 rect.max.y 会超过工作区底边半行 → 被任务栏切掉下半截；现在必须整段在区内
        assert!(rect.max.y <= area.max.y + 1e-3, "越出工作区底边：{rect:?}");
        assert!(rect.max.y <= margin + height + 1e-3, "越出视频盒底边：{rect:?}");
        // 不压脚底（330/360 那条线）
        let feet_y = margin + height * 330.0 / 360.0;
        assert!(rect.min.y > feet_y - 1e-3, "压到脚底：rect={rect:?} feet={feet_y}");
        // 水平仍居中于视频盒
        assert!((rect.center().x - (margin + size / 2.0)).abs() < 1e-3);
    }

    #[test]
    fn 速度角标_越界时夹回工作区() {
        // 简化几何：size=200 → height=112.5、margin=100、视频盒底 = 212.5；文本 150×20
        let (margin, size, height) = (100.0f32, 200.0f32, 200.0f32 * 9.0 / 16.0);
        let text = egui::vec2(150.0, 20.0);
        let centered = speed_badge_rect(margin, size, height, text, None);
        assert_eq!(centered.min.x, 125.0);
        assert_eq!(centered.max.y, margin + height);

        // 左缘越界 → 夹到工作区左缘
        let area = ERect::from_min_max(egui::pos2(140.0, 0.0), egui::pos2(600.0, 400.0));
        let r = speed_badge_rect(margin, size, height, text, Some(area));
        assert_eq!(r.min.x, 140.0);
        assert_eq!(r.max.y, margin + height, "仅水平越界时纵向不动");
        // 右缘越界 → 夹到工作区右缘
        let area = ERect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(250.0, 400.0));
        let r = speed_badge_rect(margin, size, height, text, Some(area));
        assert_eq!(r.max.x, 250.0);
        // 工作区底边比视频盒底边高（分辨率/工作区变化后的旧位置）→ 夹到工作区底边
        let area = ERect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(600.0, 180.0));
        let r = speed_badge_rect(margin, size, height, text, Some(area));
        assert_eq!(r.max.y, 180.0);
        assert_eq!(r.min.x, 125.0, "仅纵向越界时水平不动");
    }

    #[test]
    fn 右键菜单_按视口夹取并限高滚动() {
        // 常规视口（宠物站在工作区中间时整窗可见）：四边 4px 内缩、高度 vh-8
        let (inset, max_w, max_h) = menu_limits(646.8, 505.3);
        assert_eq!((inset, max_w), (4.0, 220.0));
        assert!((max_h - (505.3 - 8.0)).abs() < 1e-3, "max_h={max_h}");
        // 宠物贴工作区底边（真机 70% 缩放假定 vh=343.7）：高度上限必须收在视口内，
        // 菜单 7 项约 210 DIP 仍能完整放下；若旧实现不夹取则底部掉出屏/被任务栏盖住
        let (inset, max_w, max_h) = menu_limits(646.8, 343.7);
        assert_eq!((inset, max_w), (4.0, 220.0));
        assert!(max_h <= 343.7 - 8.0 + 1e-3, "max_h={max_h} 必须 ≤ vh-8");
        // 视口很矮（小尺寸宠物）：限高下限 120，菜单内部滚动而不是被屏幕裁掉
        assert_eq!(menu_limits(200.0, 100.0).2, 120.0);
        // 视口很窄：宽度随视口收窄但不低于 120
        assert_eq!(menu_limits(130.0, 500.0).1, 122.0);
        assert_eq!(menu_limits(40.0, 500.0).1, 120.0);
        // 退化视口（<8px）：不内缩，避免 shrink 出负尺寸
        assert_eq!(menu_limits(4.0, 4.0), (0.0, 120.0, 120.0));
    }

    #[test]
    fn 挂起判定_隐藏与系统挂起_设置窗开着不挂() {
        assert!(is_suspended(false, false, false), "窗口不可见（托盘隐藏/外部隐藏/最小化）→ 挂起");
        assert!(is_suspended(true, true, false), "锁屏/熄屏 → 挂起");
        assert!(is_suspended(false, true, false), "隐藏+锁屏 → 挂起");
        assert!(!is_suspended(true, false, false), "可见且系统正常 → 不挂");
        assert!(!is_suspended(false, true, true), "设置窗开着 → 不挂（ops 要排水）");
        assert!(!is_suspended(false, false, true), "隐藏但设置窗开着 → 不挂");
    }
}
