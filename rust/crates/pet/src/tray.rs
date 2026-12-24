//! 托盘（tray-icon + muda；RUST-REWRITE.md §4.6 托盘）。
//!
//! 菜单项：显示/隐藏（文案随可见态更新）· 回到初始位置 · 换个动作 ▸（随机来一个 +
//! 目录/用户动画）· 转个身 · 设置… · 重载配置 · 打开 ZCode（找不到则禁用）· 退出。
//! 左键点托盘 = 切换显隐。
//!
//! 事件靠全局 channel 轮询（[`poll_events`]，app 每帧调）——tray-icon/muda 在 Windows
//! 自带隐藏窗口处理消息，本模块只负责菜单构造与事件翻译。
//! 图标：优先用 `assets/logo-glm.png` 解码（256×256 RGBA），缺失/解码失败回落占位圆点。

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

pub struct Tray {
    _icon: TrayIcon,
    toggle_item: MenuItem,
    play_submenu: Submenu,
    open_zcode_item: MenuItem,
    /// 当前「换个动作」子菜单里动态条目的句柄（刷新时逐个 remove）
    play_items: Vec<MenuItem>,
    play_sep: Option<PredefinedMenuItem>,
    visible: bool,
}

impl Tray {
    /// 构建托盘。失败（极少）返回 None，app 照常无托盘运行。
    pub fn new(menu_actions: &[MergedAction], zcode_found: bool, icon: Icon) -> Option<Self> {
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

    /// 重建「换个动作」子菜单（用户素材增删/套件切换后）。
    pub fn refresh_play_menu(&mut self, actions: &[MergedAction]) {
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
    pub fn set_visible_state(&mut self, visible: bool) {
        self.visible = visible;
        self.toggle_item
            .set_text(if visible { "隐藏我" } else { "显示我" });
    }

    #[allow(dead_code)]
    pub fn visible_state(&self) -> bool {
        self.visible
    }

    #[allow(dead_code)]
    pub fn set_zcode_enabled(&mut self, enabled: bool) {
        self.open_zcode_item.set_enabled(enabled);
    }
}

/// 轮询托盘/菜单事件（每帧调；非阻塞）。
pub fn poll_events() -> Vec<TrayEvent> {
    let mut out = Vec::new();
    while let Ok(ev) = MenuEvent::receiver().try_recv() {
        let id = ev.id.0.as_str();
        let mapped = match id {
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
        };
        if let Some(e) = mapped {
            out.push(e);
        }
    }
    while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = ev
        {
            out.push(TrayEvent::ToggleVisible);
        }
    }
    out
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

fn decode_png_icon(path: &std::path::Path) -> Option<Icon> {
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
    Icon::from_rgba(rgba, info.width, info.height).ok()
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
