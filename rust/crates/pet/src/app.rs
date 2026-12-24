//! GUI 主循环：把桥/配置存储/解码 worker/舞台接起来（原 renderer.ts + main/index.ts 编排）。
//!
//! 事件流（单进程 = 函数调用直连，原 IPC 层整体消失，见 RUST-REWRITE.md §4.2）：
//!   桥线程 --mpsc--> egui update：ZCode 事件 → reduce_event → 状态机 → stage.play/say
//!   stage --Command--> app：挪窗口(ViewportCommand::OuterPosition) / 请求解码(worker) /
//!                          存位置/朝向(ConfigStore 防抖)
//!   worker --FrameRing--> app：按 PTS 节拍取帧 → TextureHandle → 绘制
//!
//! 渲染：透明根窗（egui 0.38 `App::ui`），画面 = 视频盒（朝向镜像贴视频层、挤压只缩
//! 视频层）→ 气泡（水平居中、贴舞台顶）→ 速度角标（脚下）→ 自绘右键菜单浮层。
//! 命中/穿透：WM_NCHITTEST 子类化 + 物理像素命中框（platform.rs）；`inputBusy`
//! （拖拽/菜单）期间整窗可交互。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Color32, ColorImage, Context, Pos2, Rect as ERect, Vec2, ViewportBuilder, ViewportCommand};
use serde_json::{json, Value};

use zcode_pet_core::config::PetConfig;
use zcode_pet_core::rng::SystemRng;
use zcode_pet_core::token_speed::{format_speed, format_tokens, TokenSpeedPhase, TokenSpeedSample};
use zcode_pet_core::types::{WorkState, ZCodeHookEvent};
use zcode_pet_core::user_assets::AssetSource;
use zcode_pet_core::zcode_state::{
    initial_status, reduce_event, should_interrupt, status_line, PetStatus, ZCodeHookPayload,
};

use crate::platform;
use crate::services::bridge::{BridgeHooks, BridgeServer};
use crate::services::config_store::ConfigStore;
use crate::services::usage::UsageWatcher;
use crate::services::user_assets::UserAssets;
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

pub fn run() -> Result<(), String> {
    // 单实例：已有实例在跑 → 唤起它显示桌宠后退出（原 Electron second-instance 语义）
    if platform::acquire_single_instance().is_err() {
        platform::signal_existing_instance();
        return Ok(());
    }

    let root = find_root_dir()?;
    crate::video::set_app_root(&root);
    let user_data = user_data_dir();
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

    let worker = DecoderWorker::spawn();

    // 用量监听（后台线程只读轮询 ZCode 用量库；样本经 mpsc 进 UI）
    let (usage_tx, usage_rx) = std::sync::mpsc::channel::<TokenSpeedSample>();
    let usage = UsageWatcher::start(move |s| {
        let _ = usage_tx.send(s);
    });

    // 桥：事件/点播进 mpsc；/state 读共享快照
    let (event_tx, event_rx) = std::sync::mpsc::channel::<(ZCodeHookEvent, Value)>();
    let (act_tx, act_rx) = std::sync::mpsc::channel::<String>();
    let status_snapshot: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let snap_for_hooks = status_snapshot.clone();
    let hooks = BridgeHooks {
        on_event: Box::new(move |ev, payload| {
            let _ = event_tx.send((ev, payload));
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
        act: Box::new(move |action| act_tx.send(action.to_string()).is_ok()),
    };
    let bridge = BridgeServer::start(hooks)?;
    let _ = bridge.addr();

    let zcode_exe = tray::detect_zcode_exe(&cfg.zcode_exe);
    let tray = Tray::new(
        &stage.menu_actions,
        zcode_exe.is_some(),
        tray::load_tray_icon(&root),
    );
    let shot = ShotState::from_env();
    let settings_shot = SettingsShot::from_env();
    let shot_mode = settings_shot.is_some();
    let shot_pane = settings::shot_pane_from_env();
    let settings_state = Arc::new(Mutex::new(SettingsWindow::new(
        settings_shot,
        store.user_config_path().to_path_buf(),
    )));
    let show_requested = Arc::new(AtomicBool::new(false));
    let app = PetApp {
        store,
        stage,
        assets,
        worker,
        texture: None,
        event_rx,
        act_rx,
        status_snapshot,
        status: initial_status(now.timestamp_ms()),
        texts: texts_map(&cfg),
        rng: SystemRng::new(),
        live_sample: None,
        final_sample: None,
        last_frame_at: None,
        next_frame_at: None,
        last_tick: now,
        settings: settings_state,
        usage_rx,
        usage,
        tray,
        zcode_exe,
        visible: true,
        show_requested: show_requested.clone(),
        shot,
    };
    let mut app = app;
    app.say_status_bubble(now);
    app.report_status();
    // 开发自检：ZCODE_PET_SETTINGS_SHOT 打开设置窗（可选 ZCODE_PET_SETTINGS_PANE 切分区），
    // 900ms 后抓设置窗自身截图再退出（与 Electron 版 settingsWindow.capturePage 同口径）。
    if shot_mode {
        app.open_settings_to(shot_pane);
    }

    let (wx, wy) = app.stage.window_pos();
    let (ww, wh) = app.stage.window_size();
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("zcode-pet")
            .with_transparent(true)
            .with_decorations(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_active(false)
            .with_has_shadow(false)
            .with_inner_size(Vec2::new(ww as f32, wh as f32))
            .with_position(egui::pos2(wx as f32, wy as f32)),
        ..Default::default()
    };
    let show_flag_for_listener = show_requested.clone();
    let r = eframe::run_native(
        "zcode-pet",
        options,
        Box::new(move |cc| {
            install_fonts(cc);
            {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                if let Ok(handle) = cc.window_handle()
                && let RawWindowHandle::Win32(w) = handle.as_raw() {
                    platform::apply_win32_patches(w.hwnd.get());
                }
            }
            // 单实例唤起监听：二实例置位命名事件 → 后台线程置 flag + 唤醒重绘
            platform::spawn_show_listener(cc.egui_ctx.clone(), show_flag_for_listener);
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
    usage: UsageWatcher,
    assets: UserAssets,
    tray: Option<Tray>,
    zcode_exe: Option<PathBuf>,
    visible: bool,
    /// 单实例唤起请求（二实例 signal → 监听线程置位 → 主循环显示窗口）
    show_requested: Arc<AtomicBool>,
    shot: ShotState,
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
        let line = status_line(&mut self.rng, &self.status, &self.texts);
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
        if event == ZCodeHookEvent::Stop {
            // 收工定格少等最多一个轮询周期
            self.usage.poke();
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
        self.say_status_bubble(now);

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
                self.stage.play("jump", true, now);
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
                self.stage.play("jump", true, now);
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

    // ---------- 托盘事件 ----------

    fn handle_tray_event(&mut self, ctx: &Context, ev: TrayEvent, now: Instant) {
        match ev {
            TrayEvent::ToggleVisible => {
                self.visible = !self.visible;
                ctx.send_viewport_cmd(ViewportCommand::Visible(self.visible));
                if let Some(t) = &mut self.tray {
                    t.set_visible_state(self.visible);
                }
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
        self.texts = texts_map(&cfg);
        self.stage.apply_config(cfg.clone());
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
        let mut st = self.settings.lock().unwrap();
        st.open(&cfg, inventory);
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
        ctx.show_viewport_deferred(
            settings::viewport_id(),
            settings::viewport_builder(),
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
                    let mut st = self.settings.lock().unwrap();
                    st.fill_from_config(&cfg);
                    st.refresh_inventory(inventory);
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
                let mut st = self.settings.lock().unwrap();
                st.fill_from_config(&cfg);
                st.refresh_inventory(inventory);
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
                    ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                }
            }
        }
    }

    // ---------- 帧消费（PTS 节拍） ----------

    fn consume_frames(&mut self, ctx: &Context, now: Instant) -> bool {
        let due = self.next_frame_at.is_none_or(|t| now >= t);
        if !due {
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
                Some(h) => h.set(img, egui::TextureOptions::LINEAR),
                None => self.texture = Some(ctx.load_texture("pet", img, egui::TextureOptions::LINEAR)),
            }
            self.last_frame_at = Some(now);
            self.next_frame_at = Some(now + Duration::from_millis(f.duration_ms));
            return true;
        }
        if ended && self.stage.once {
            // once 播放到 EOF → 统一续链路由
            self.stage.last_frame_at = None;
            self.stage.on_anim_ended(&mut self.rng, now);
            self.next_frame_at = None;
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
            let y = margin + height - (self.stage.size * 0.045) as f32 + f;
            painter.text(
                egui::pos2(margin + size / 2.0, y),
                egui::Align2::CENTER_CENTER,
                badge,
                egui::FontId::proportional(f.max(10.0)),
                Color32::from_rgb(255, 200, 60),
            );
        }

        // ---- 右键菜单浮层 ----
        if self.stage.menu.as_ref().is_some_and(|m| m.open) {
            self.draw_menu(ui, now);
        }
    }

    fn draw_bubble(&self, painter: &egui::Painter, margin: f32, size: f32) {
        let f = (self.stage.size * 0.0455).round() as f32;
        let font = egui::FontId::proportional(f.max(11.0));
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
        let page = menu.page;
        let mut action: Option<usize> = None;
        let mut action_anim: Option<(String, String)> = None;
        let mut back = false;
        let mut random = false;

        let area = egui::Area::new(egui::Id::unique("pet-menu"))
            .fixed_pos(egui::pos2(menu.anchor.0 as f32, menu.anchor.1 as f32))
            .order(egui::Order::Foreground);

        let resp = area.show(ui.ctx(), |ui2| {
            egui::Frame::popup(ui2.style())
                .fill(Color32::from_rgb(250, 250, 250))
                .show(ui2, |ui3| {
                    ui3.set_max_width(220.0);
                    ui3.set_max_height((vh as f32 - 8.0).max(120.0));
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
        // 夹取到视口（简单修正：egui 浮层在窗口内即可，窗口本身被 WM_NCHITTEST 限制在屏内）
        let _ = (vx, vy, vw);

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
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        // ---- 单实例唤起：二实例请求显示桌宠（原 second-instance → show()）----
        if self.show_requested.swap(false, Ordering::SeqCst) {
            self.visible = true;
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            if let Some(t) = &mut self.tray {
                t.set_visible_state(true);
            }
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
        let dt = now.duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;

        // 命中框/输入忙碌同步给 Win32 子类化
        let hit = self.stage.hit_rect();
        platform::set_hit_box_phys(hit.x, hit.y, hit.width, hit.height, ctx.pixels_per_point());
        platform::set_input_busy(self.stage.input_busy());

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
            self.handle_tray_event(&ctx, ev, now);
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
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }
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

/// 内嵌中文字体：上首软糖体（GB2312 全集 6763 汉字 + ASCII + 标点，4.1MB）。
///
/// 为什么内嵌而不是运行时读 + 不再加载 Noto Sans SC：
///   - 字体是 RSS 大头：Phase 1 实测两张中文字体全量驻留 ~25MB（Noto VF 17.8MB +
///     软糖体 4.1MB + 字形图集），是 RSS 门禁 ≤100MB 的最后一根稻草；
///   - 软糖体自身已覆盖 GB2312 全部 6763 汉字与 ASCII/中文标点，默认文案、全部 UI
///     标签与日常中文输入都在覆盖内；原先的 Noto 回落只是为了极罕用字，代价 17.8MB
///     不值得，也不该依赖 C:/Windows/Fonts 下某个可能存在也可能不存在的系统字体；
///   - `from_static` 直接引用 exe 里的只读段（file-backed pages），不再 `fs::read`
///     复制一份 4MB 到私有堆，私有内存 ≈ 0；emoji 仍由 egui 自带等宽 emoji 字体兜底。
fn install_fonts(cc: &eframe::CreationContext<'_>) {
    const RUANTANG: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../assets/上首软糖体.ttf"
    ));
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("ruantang".into(), egui::FontData::from_static(RUANTANG).into());
    // 比例字体首选软糖体；等宽（设置页文案编辑框）也用软糖体——软糖体含 ASCII 与
    // 中文，比默认 Hack 没有中文再回落更一致，也省掉一份字体数据。
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        let list = fonts.families.entry(family).or_default();
        list.insert(0, "ruantang".into());
    }
    cc.egui_ctx.set_fonts(fonts);
}
