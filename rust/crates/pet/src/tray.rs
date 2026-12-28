//! 托盘（tray-icon + muda；RUST-REWRITE.md §4.6 托盘）。
//!
//! 菜单项：显示/隐藏（文案随可见态更新）· 回到初始位置 · 换个动作 ▸（随机来一个 +
//! 目录/用户动画）· 转个身 · 设置… · 重载配置 · 打开 ZCode（找不到则禁用）· 退出。
//! 左键点托盘 = 打开设置页（2026-12-25 改）；`with_menu_on_left_click(false)`——tray-icon
//! 默认左键也会弹菜单，结果一次点击既发 Click 又弹菜单；菜单只留给右键，显隐走菜单里的
//! 「隐藏我/显示我」。右键 = 菜单。
//!
//! 事件模型（2026-12-25 改）：两条**阻塞泵线程**收 muda 全局 channel（菜单 + 托盘点击），
//! 翻译成 [`TrayEvent`] 进本模块队列并 [`crate::platform::wake_ui`]；[`poll_events`]
//! （app 每帧调）只排空本地队列。旧实现是每帧 try_recv 全局 channel——挂起降载后
//! 主循环不再按 33ms 醒，托盘点击必须由泵线程主动唤醒，否则「隐藏我」之后托盘就死了。
//!
//! 线程模型（2026-12-28 改）：tray-icon / muda 的对象（`TrayIcon`/`Menu`/`MenuItem`/
//! `Submenu`）都是 `Rc<RefCell>` 非 Send，而且 Windows 右键菜单在托盘隐藏窗的窗口过程里
//! 同步调 `TrackPopupMenu`（模态消息循环）——放在 winit/eframe 的 UI 线程上时，菜单
//! 打开期间主循环整个被占住（tray-icon#358 / winit#1484），且超过 eframe 的 250ms
//! overdue 阈值会降级成 LogicOnly 把主循环睡死。现在整套托盘对象活在独立
//! `tray-owner` 线程 + 自己的 Win32 消息泵里：右键菜单只在托盘线程阻塞，主线程照常
//! 30fps 渲染；主线程的 [`Tray`] 只是发 [`TrayCommand`] 的代理（可见态文案/动作子菜单/
//! 打开 ZCode 禁用态都经 mpsc + `PostThreadMessageW` 回到托盘线程执行）。
//!
//! 图标：优先用 `assets/logo-glm.png` 解码（256×256 RGBA），缺失/解码失败回落占位圆点。

use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use zcode_pet_core::actions::MergedAction;

pub const ID_TOGGLE: &str = "toggle-visible";
pub const ID_RESET_POSITION: &str = "reset-position";
pub const ID_REPLAY: &str = "replay";
pub const PLAY_ANIM_PREFIX: &str = "play-anim:";
pub const ID_FLIP_FACING: &str = "flip-facing";
pub const ID_OPEN_SETTINGS: &str = "open-settings";
pub const ID_RELOAD_CONFIG: &str = "reload-config";
pub const ID_OPEN_ZCODE: &str = "open-zcode";
pub const ID_QUIT: &str = "quit";

/// 托盘事件（app 消费）。
#[derive(Debug, Clone, PartialEq)]
pub enum TrayEvent {
    ToggleVisible,
    ResetPosition,
    Replay,
    PlayAnim(String),
    FlipFacing,
    OpenSettings,
    ReloadConfig,
    OpenZCode,
    Quit,
}

/// 托盘线程私有的菜单对象集合（tray-icon/muda 是 `Rc<RefCell>`，只能在创建线程访问）。
struct TrayInner {
    _icon: TrayIcon,
    toggle_item: MenuItem,
    play_submenu: Submenu,
    open_zcode_item: MenuItem,
    /// 当前「换个动作」子菜单里动态条目的句柄（刷新时逐个 remove）
    play_items: Vec<MenuItem>,
    play_sep: Option<PredefinedMenuItem>,
    visible: bool,
}

impl TrayInner {
    /// 在托盘线程上构建托盘。失败（极少）返回 None，app 照常无托盘运行。
    fn new(menu_actions: &[MergedAction], zcode_found: bool, icon: Icon) -> Option<Self> {
        let toggle_item = MenuItem::with_id(ID_TOGGLE, "隐藏我", true, None);
        let reset_item = MenuItem::with_id(ID_RESET_POSITION, "回到初始位置", true, None);
        let play_submenu = Submenu::new("换个动作", true);
        let flip_item = MenuItem::with_id(ID_FLIP_FACING, "转个身", true, None);
        let settings_item = MenuItem::with_id(ID_OPEN_SETTINGS, "设置…", true, None);
        let reload_item = MenuItem::with_id(ID_RELOAD_CONFIG, "重载配置", true, None);
        let open_zcode_item = MenuItem::with_id(ID_OPEN_ZCODE, "打开 ZCode", zcode_found, None);
        let quit_item = MenuItem::with_id(ID_QUIT, "退出", true, None);

        let sep1 = PredefinedMenuItem::separator();
        let sep2 = PredefinedMenuItem::separator();

        let menu = Menu::with_items(&[
            &toggle_item,
            &reset_item,
            &play_submenu,
            &flip_item,
            &sep1,
            &settings_item,
            &reload_item,
            &open_zcode_item,
            &sep2,
            &quit_item,
        ])
        .ok()?;

        let mut tray = Self {
            _icon: TrayIconBuilder::new()
                .with_tooltip("ZCode 桌宠")
                .with_icon(icon)
                .with_menu(Box::new(menu))
                // 左键只做 Click→OpenSettings，不同时弹菜单（默认 true 会一次点击双事件）。
                // 显隐在右键菜单的「隐藏我/显示我」里。
                .with_menu_on_left_click(false)
                .build()
                .ok()?,
            toggle_item,
            play_submenu,
            open_zcode_item,
            play_items: Vec::new(),
            play_sep: None,
            visible: true,
        };
        tray.refresh_play_menu(menu_actions);
        Some(tray)
    }

    fn apply(&mut self, cmd: TrayCommand) {
        match cmd {
            TrayCommand::SetVisibleState(visible) => self.set_visible_state(visible),
            TrayCommand::RefreshPlayMenu(actions) => self.refresh_play_menu(&actions),
            TrayCommand::SetZcodeEnabled(enabled) => self.open_zcode_item.set_enabled(enabled),
        }
    }

    /// 重建「换个动作」子菜单（用户素材增删/套件切换后）。
    fn refresh_play_menu(&mut self, actions: &[MergedAction]) {
        for item in self.play_items.drain(..) {
            let _ = self.play_submenu.remove(&item);
        }
        if let Some(sep) = self.play_sep.take() {
            let _ = self.play_submenu.remove(&sep);
        }
        let replay = MenuItem::with_id(ID_REPLAY, "随机来一个", true, None);
        let _ = self.play_submenu.append(&replay);
        self.play_items.push(replay);
        let sep = PredefinedMenuItem::separator();
        let _ = self.play_submenu.append(&sep);
        self.play_sep = Some(sep);
        for a in actions {
            let id = format!("{PLAY_ANIM_PREFIX}{}", a.anim);
            let item = MenuItem::with_id(id, &a.label, true, None);
            let _ = self.play_submenu.append(&item);
            self.play_items.push(item);
        }
    }

    /// 更新可见态文案（「隐藏我」↔「显示我」）。
    fn set_visible_state(&mut self, visible: bool) {
        self.visible = visible;
        self.toggle_item
            .set_text(if visible { "隐藏我" } else { "显示我" });
    }
}

/// 主线程发给托盘线程的变更命令（托盘对象非 Send，只能在托盘线程上执行）。
enum TrayCommand {
    SetVisibleState(bool),
    RefreshPlayMenu(Vec<MergedAction>),
    SetZcodeEnabled(bool),
}

/// 托盘线程自定义唤醒消息（PostThreadMessageW，wm 可为任意 WM_APP 区值）。
const WM_TRAY_COMMAND: u32 = 0x8000 + 42;

/// 主线程持有的托盘代理句柄：不触碰任何 tray-icon/muda 对象，只发命令。
pub struct Tray {
    cmd_tx: Sender<TrayCommand>,
    thread_id: u32,
    /// 主线程侧缓存的可见态（供 visible_state() 查询，不参与托盘线程决策）
    visible: bool,
}

impl Tray {
    /// 构建托盘（同步等托盘线程建好，失败返 None）。所有 tray-icon/muda 对象都在
    /// `tray-owner` 线程创建并常驻，右键菜单的 TrackPopupMenu 只阻塞那个线程。
    pub fn new(menu_actions: &[MergedAction], zcode_found: bool, icon: Icon) -> Option<Self> {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<TrayCommand>();
        let (init_tx, init_rx) = std::sync::mpsc::channel::<Option<u32>>();
        let actions = menu_actions.to_vec();
        let spawned = std::thread::Builder::new()
            .name("tray-owner".into())
            .spawn(move || tray_owner_main(actions, zcode_found, icon, cmd_rx, init_tx))
            .is_ok();
        if !spawned {
            return None;
        }
        let thread_id = init_rx.recv().ok()??;
        ensure_pumps();
        Some(Self {
            cmd_tx,
            thread_id,
            visible: true,
        })
    }

    fn send(&self, cmd: TrayCommand) {
        if self.cmd_tx.send(cmd).is_ok() {
            // 唤醒托盘线程的 GetMessage 泵（建托盘隐藏窗时该线程消息队列已存在）
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                    self.thread_id,
                    WM_TRAY_COMMAND,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
    }

    /// 重建「换个动作」子菜单（用户素材增删/套件切换后）。
    pub fn refresh_play_menu(&mut self, actions: &[MergedAction]) {
        self.send(TrayCommand::RefreshPlayMenu(actions.to_vec()));
    }

    /// 更新可见态文案（「隐藏我」↔「显示我」）。
    pub fn set_visible_state(&mut self, visible: bool) {
        self.visible = visible;
        self.send(TrayCommand::SetVisibleState(visible));
    }

    #[allow(dead_code)]
    pub fn visible_state(&self) -> bool {
        self.visible
    }

    #[allow(dead_code)]
    pub fn set_zcode_enabled(&mut self, enabled: bool) {
        self.send(TrayCommand::SetZcodeEnabled(enabled));
    }
}

/// 托盘线程主循环：建托盘（隐藏窗自带本线程消息队列）→ 自跑 Win32 消息泵。
/// 菜单/托盘消息都在这里被 DispatchMessage 分发给 tray-icon/muda；右键的
/// TrackPopupMenu 阻塞也只阻塞本线程，不影响 eframe 主循环。
fn tray_owner_main(
    menu_actions: Vec<MergedAction>,
    zcode_found: bool,
    icon: Icon,
    cmd_rx: std::sync::mpsc::Receiver<TrayCommand>,
    init_tx: std::sync::mpsc::Sender<Option<u32>>,
) {
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, MSG, TranslateMessage,
    };
    let Some(mut inner) = TrayInner::new(&menu_actions, zcode_found, icon) else {
        let _ = init_tx.send(None);
        return;
    };
    let thread_id = unsafe { GetCurrentThreadId() };
    let _ = init_tx.send(Some(thread_id));
    let mut msg = MSG::default();
    loop {
        while let Ok(cmd) = cmd_rx.try_recv() {
            inner.apply(cmd);
        }
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if r.0 <= 0 {
            break; // 0 = WM_QUIT；-1 = GetMessage 错误
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        while let Ok(cmd) = cmd_rx.try_recv() {
            inner.apply(cmd);
        }
    }
}

/// 本地事件队列（两条泵线程写、主循环排空）。muda 的全局 Receiver 只能有一个消费者，
/// 泵线程独占它，主循环不再碰全局 channel。
static TRAY_QUEUE: OnceLock<Mutex<Vec<TrayEvent>>> = OnceLock::new();
static PUMPS_STARTED: OnceLock<()> = OnceLock::new();

fn queue() -> &'static Mutex<Vec<TrayEvent>> {
    TRAY_QUEUE.get_or_init(|| Mutex::new(Vec::new()))
}

/// 菜单事件 id → TrayEvent（泵线程与旧 poll 共用的映射）。
fn map_menu_id(id: &str) -> Option<TrayEvent> {
    match id {
        ID_TOGGLE => Some(TrayEvent::ToggleVisible),
        ID_RESET_POSITION => Some(TrayEvent::ResetPosition),
        ID_REPLAY => Some(TrayEvent::Replay),
        ID_FLIP_FACING => Some(TrayEvent::FlipFacing),
        ID_OPEN_SETTINGS => Some(TrayEvent::OpenSettings),
        ID_RELOAD_CONFIG => Some(TrayEvent::ReloadConfig),
        ID_OPEN_ZCODE => Some(TrayEvent::OpenZCode),
        ID_QUIT => Some(TrayEvent::Quit),
        other => other
            .strip_prefix(PLAY_ANIM_PREFIX)
            .map(|anim| TrayEvent::PlayAnim(anim.to_string())),
    }
}

/// 启动两条阻塞泵线程（Tray::new 时调一次）。挂起降载后主循环不再按 33ms 醒，
/// 托盘/菜单点击必须在这里接收并主动 [`crate::platform::wake_ui`]。
fn ensure_pumps() {
    if PUMPS_STARTED.set(()).is_err() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("tray-menu-pump".into())
        .spawn(|| {
            let rx = MenuEvent::receiver();
            while let Ok(ev) = rx.recv() {
                if let Some(e) = map_menu_id(ev.id.0.as_str()) {
                    queue().lock().unwrap().push(e);
                    crate::platform::wake_ui();
                }
            }
        });
    let _ = std::thread::Builder::new()
        .name("tray-icon-pump".into())
        .spawn(|| {
            let rx = TrayIconEvent::receiver();
            while let Ok(ev) = rx.recv() {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = ev
                {
                    // 左键托盘直接打开设置页（显隐留在右键菜单）
                    queue().lock().unwrap().push(TrayEvent::OpenSettings);
                    crate::platform::wake_ui();
                }
            }
        });
}

/// 轮询托盘/菜单事件（每帧调；非阻塞，只排空泵线程的本地队列）。
pub fn poll_events() -> Vec<TrayEvent> {
    let mut q = queue().lock().unwrap();
    std::mem::take(&mut *q)
}

/// ZCode 路径探测（§4.6 托盘的探测顺序）：
/// 配置 zcodeExe.trim() → env ZCODE_EXE → D:\Program Files\ZCode\ZCode.exe →
/// C:\Program Files\ZCode\ZCode.exe → %LOCALAPPDATA%\Programs\ZCode\ZCode.exe。
pub fn detect_zcode_exe(configured: &str) -> Option<std::path::PathBuf> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        candidates.push(std::path::PathBuf::from(trimmed));
    }
    if let Ok(p) = std::env::var("ZCODE_EXE")
        && !p.trim().is_empty() {
            candidates.push(std::path::PathBuf::from(p.trim()));
        }
    candidates.push(std::path::PathBuf::from(r"D:\Program Files\ZCode\ZCode.exe"));
    candidates.push(std::path::PathBuf::from(r"C:\Program Files\ZCode\ZCode.exe"));
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(
            std::path::PathBuf::from(local)
                .join("Programs")
                .join("ZCode")
                .join("ZCode.exe"),
        );
    }
    candidates.into_iter().find(|p| p.exists())
}

/// 打开 ZCode（detached）。
pub fn open_zcode(exe: &std::path::Path) -> bool {
    let mut cmd = std::process::Command::new(exe);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008 | 0x0000_0200); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    }
    cmd.spawn().is_ok()
}

/// 托盘图标：优先读 `assets/logo-glm.png` 解码，失败回落占位圆点（方案要求
/// 「HICON 缺失回落占位圆点」）。
pub fn load_tray_icon(root: &std::path::Path) -> Icon {
    decode_png_icon(&root.join("assets").join("logo-glm.png")).unwrap_or_else(placeholder_icon)
}

/// 解码 PNG 为 (宽, 高, RGBA8 直通道字节)：托盘 HICON 与设置页品牌头像共用一份解码。
pub(crate) fn decode_png_rgba(path: &std::path::Path) -> Option<(u32, u32, Vec<u8>)> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = png::Decoder::new(std::io::BufReader::new(file)).read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => bytes
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        _ => return None,
    };
    Some((info.width, info.height, rgba))
}

fn decode_png_icon(path: &std::path::Path) -> Option<Icon> {
    let (width, height, rgba) = decode_png_rgba(path)?;
    Icon::from_rgba(rgba, width, height).ok()
}

/// 占位圆点图标（32×32，蓝底白点；logo 缺失时的回落）。
fn placeholder_icon() -> Icon {
    let size = 32usize;
    let mut rgba = vec![0u8; size * size * 4];
    let c = (size as f64 - 1.0) / 2.0;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f64 - c;
            let dy = y as f64 - c;
            let d = (dx * dx + dy * dy).sqrt();
            let i = (y * size + x) * 4;
            if d <= 15.0 {
                // 蓝底（大致匹配角色配色）
                rgba[i] = 0x5b;
                rgba[i + 1] = 0x8c;
                rgba[i + 2] = 0xf5;
                rgba[i + 3] = 255;
                if d <= 5.0 {
                    // 中心白点
                    rgba[i] = 245;
                    rgba[i + 1] = 245;
                    rgba[i + 2] = 245;
                }
            }
        }
    }
    Icon::from_rgba(rgba, size as u32, size as u32).unwrap_or_else(|_| {
        Icon::from_rgba(vec![255; 4], 1, 1).expect("1x1 合法")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 契约：仓库里的 `assets/logo-glm.png` 必须可解码为 256×256 RGBA 且能建 HICON
    /// （托盘与设置页头像共用这份解码；打包脚本负责把它拷进插件）。
    #[test]
    fn logo_png_可解码并创建托盘图标() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("assets")
            .join("logo-glm.png");
        let (w, h, rgba) = decode_png_rgba(&path).expect("logo-glm.png 必须可解码");
        assert_eq!((w, h), (256, 256));
        assert_eq!(rgba.len(), 256 * 256 * 4);
        assert!(Icon::from_rgba(rgba, w, h).is_ok(), "256×256 RGBA 必须能建 HICON");
    }
}
