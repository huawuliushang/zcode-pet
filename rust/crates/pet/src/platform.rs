//! Win32 平台层：窗口补丁（不抢焦点/工具窗/置顶/去边框/穿透切换/子类化）、光标命中、
//! 显示器枚举（物理像素 → DIP）、单实例互斥体。全部收在这一处——内部坐标模型统一 DIP。
//!
//! 点击穿透（2026-12-24 真机回归踩坑，见 RUST-REWRITE.md §5 回归）：
//!   - `WM_NCHITTEST` 返回 `HTTRANSPARENT` **只对同线程窗口生效**——ZCode 是另一个进程，
//!     透明区点击还是被桌宠吞掉，不能作为主通道；
//!   - 主通道改成 `WS_EX_LAYERED | WS_EX_TRANSPARENT`：Win32 在跨进程命中测试里直接跳过
//!     带 `WS_EX_TRANSPARENT` 的层级窗口（与 Electron `setIgnoreMouseEvents` 同款）。
//!     层级窗透明样式常驻，`WS_EX_TRANSPARENT` 按光标是否在命中框内逐帧切换；
//!     光标轮询用 `GetCursorPos`（窗口穿透时收不到鼠标消息，只能主动查）；
//!   - `winit` 在自身窗口标志变化（隐藏/显示/置顶）时会用 `SetWindowLongW` 重写整个
//!     GWL_STYLE/GWL_EXSTYLE（把 `WS_EX_NOACTIVATE|TOOLWINDOW` 也冲掉），所以每帧
//!     `sync_pointer_state` 都兜底校验一次样式，缺了立即补回。
//!
//! 显隐（2026-12-25 挂起门卡死复盘）：不要用 `ViewportCommand::Visible`。winit 的
//! `Window::set_visible` 除了 ShowWindow 还会用 `to_window_styles()` 重写整份
//! GWL_STYLE/GWL_EXSTYLE（写成 `WS_CAPTION|WS_BORDER|...`、丢掉 LAYERED/NOACTIVATE/
//! TOOLWINDOW/POPUP）——透明失效变「黑底+标题栏」；而且命令要等帧末
//! `handle_viewport_output` 才应用：挂起帧里处理「显示我」时 `window_visible()` 仍是
//! false，第二次判定又判成挂起直接 return，恢复全靠后续唤醒（egui 在
//! `repaint_delay==0` 时还会吞掉新的 wake）。改走 [`set_window_visible`]：直接
//! ShowWindow 同步生效 + 立即 `apply_window_styles()` 钉回样式，同一帧重查即可落进完整帧。
//!
//! 去边框（同一轮回归）：
//!   - winit 的 `decorations(false)` 不删 `WS_CAPTION`，Win11 DWM 于是按普通窗口画圆角+边框
//!     （截图里那圈亮线）；同时 egui-winit 对 `decorations(false)` 强制打开 undecorated shadow，
//!     winit 在 `WM_NCCALCSIZE` 里给客户区上下各挪 1px 留阴影边，顶边多出一条 1px 线。
//!     修法：样式改纯 `WS_POPUP`（去掉 CAPTION/BORDER/SYSMENU/THICKFRAME）、DWM 关闭边框与圆角、
//!     子类化里拦截 `WM_NCCALCSIZE` 让客户区 = 整窗（不调 winit 的 1px 偏移分支）。
//!
//! 坐标口径（踩坑记录见 RUST-REWRITE.md §3.4 坑 #3）：
//!   - 内部（stage / core / egui）全程 **DIP**；
//!   - Win32 边界（GetCursorPos/GetWindowRect/EnumDisplayMonitors）是**物理像素**，
//!     换算只在 `pixels_per_point` / 主屏 DPI 两个点上做；
//!   - 显示器几何用主屏缩放统一换算（本机单一 4K@200%：3840×2160 物理 → 1920×1080 DIP
//!     与 Electron screen API 对齐）；混合 DPI 的逐屏精确换算留真机回归再细化。

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use zcode_pet_core::types::{DesktopGeometry, Rect};

/// 命中框的物理像素版（子类化过程里不能碰 egui 状态，用物理坐标直判）
static HIT_BOX_PHYS: Mutex<Option<[f64; 4]>> = Mutex::new(None);
static INPUT_BUSY: AtomicBool = AtomicBool::new(false);
/// 光标是否在身体命中框内（每帧 GetCursorPos 轮询结果；穿透时收不到鼠标消息）
static CURSOR_INSIDE: AtomicBool = AtomicBool::new(false);
/// 显示配置变化（WM_DISPLAYCHANGE）置位；app 每帧取走（take_display_changed）
static DISPLAY_CHANGED_FLAG: AtomicBool = AtomicBool::new(false);
/// 系统挂起：锁屏 / 会话断开（WM_WTSSESSION_CHANGE）
static SYSTEM_SUSPENDED: AtomicBool = AtomicBool::new(false);
/// 熄屏（WM_POWERBROADCAST + GUID_CONSOLE_DISPLAY_STATE data=0）
static DISPLAY_OFF: AtomicBool = AtomicBool::new(false);
/// 主循环唤醒通道：挂起期间 ui() 不再 request_repaint_after（不排帧），恢复只能靠
/// 各事件源（解锁/亮屏的 wndproc、托盘泵线程、桥线程）调 wake_ui 点一次重绘。
static UI_CTX: OnceLock<eframe::egui::Context> = OnceLock::new();
/// 呈现后端 POC（Step 3）：ZCODE_PET_NO_LAYERED=1 时不叠 WS_EX_LAYERED|WS_EX_TRANSPARENT，
/// 用来定位「每帧固定开销」里分层窗合成的占比。**仅实验**：开了它跨进程点击穿透会失效。
static NO_LAYERED: AtomicBool = AtomicBool::new(false);
/// 最近一次 UI 帧（完整帧或挂起心跳拍）完成时间（`monotonic_ms`，0=尚未出帧）。
/// 看门狗线程用它判断主循环是否停摆（eframe overdue LogicOnly / 模态循环吞唤醒）。
static LAST_UI_FRAME_MS: AtomicU64 = AtomicU64::new(0);
/// 主循环当前是否应当持续出帧：可见或设置窗开着 = true，挂起态 = false（看门狗不干预）。
static UI_EXPECT_FRAMES: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
mod win {
    use super::*;
    use std::mem::size_of;
    use std::sync::OnceLock;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
        DWM_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, InvalidateRect, ScreenToClient, MONITORINFO, HDC,
    };
    use windows::Win32::System::Power::{POWERBROADCAST_SETTING, RegisterPowerSettingNotification};
    use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
    use windows::Win32::System::RemoteDesktop::{
        NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
    };
    use windows::Win32::UI::HiDpi::GetDpiForSystem;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, DefWindowProcW, GetCursorPos, GetWindowLongPtrW, GetWindowLongW,
        SetWindowLongPtrW, SetWindowLongW, SetWindowPos, ShowWindow, DEVICE_NOTIFY_WINDOW_HANDLE,
        GWL_EXSTYLE, GWL_STYLE, GWLP_WNDPROC, HTCLIENT, HTTRANSPARENT, HWND_TOPMOST,
        PBT_POWERSETTINGCHANGE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, IsIconic, IsWindowVisible, WM_NCCALCSIZE,
        WM_NCHITTEST, WM_POWERBROADCAST, WM_SHOWWINDOW, WM_WTSSESSION_CHANGE, WTS_CONSOLE_CONNECT,
        WTS_CONSOLE_DISCONNECT, WTS_REMOTE_CONNECT, WTS_REMOTE_DISCONNECT, WTS_SESSION_LOCK,
        WTS_SESSION_UNLOCK, WS_BORDER, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_EX_WINDOWEDGE, WS_MAXIMIZEBOX,
        WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
    };

    static ORIG_WNDPROC: AtomicUsize = AtomicUsize::new(0);
    static PATCHED: AtomicBool = AtomicBool::new(false);
    static HWND_ISIZE: OnceLock<isize> = OnceLock::new();
    /// 单实例唤起事件句柄（首次实例创建，进程期持有）
    static SHOW_EVENT: OnceLock<isize> = OnceLock::new();

    /// 创建期调用（CreationContext 的 HasWindowHandle）。
    /// egui 0.38 的 ViewportInfo 已没有 native_window 字段，只能走这条路。
    pub fn apply_win32_patches(hwnd_isize: isize) {
        if PATCHED.swap(true, Ordering::SeqCst) {
            return;
        }
        // POC 开关先行读 env（每帧样式比对要用）
        NO_LAYERED.store(
            std::env::var("ZCODE_PET_NO_LAYERED").is_ok_and(|v| v == "1"),
            Ordering::Relaxed,
        );
        let _ = HWND_ISIZE.set(hwnd_isize);
        let hwnd = HWND(hwnd_isize as *mut _);

        unsafe {
            // ① 置顶兜底（跨 screen-saver 层级语义以 HWND_TOPMOST 钉住）
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            // ② 去 Win11 DWM 边框/圆角（winit decorations(false) 仍保留 WS_CAPTION，DWM 会画一圈亮边）
            let corner = DWMWCP_DONOTROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const core::ffi::c_void,
                size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
            let none: u32 = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &none as *const _ as *const core::ffi::c_void,
                size_of::<u32>() as u32,
            );
            // ③ WM_NCHITTEST / WM_NCCALCSIZE 子类化
            let orig = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
            ORIG_WNDPROC.store(orig as usize, Ordering::SeqCst);
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, hook_wndproc as *const () as isize);
            // ④ 锁屏 / 会话断开 / 熄屏感知：挂起标志由 wndproc 置位，主循环见挂起即整停
            //    （渲染 + 解码 + 排帧），恢复靠 resume 事件 wake_ui。句柄进程期持有不反注册。
            if WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION).is_err() {
                eprintln!("[zcode-pet] WTS 会话通知注册失败（锁屏降载不可用）");
            }
            if let Err(e) = RegisterPowerSettingNotification(
                hwnd.into(),
                &GUID_CONSOLE_DISPLAY_STATE,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            ) {
                eprintln!("[zcode-pet] 电源显示状态通知注册失败（{e}）");
            }
        }
        // ⑤ 立即套用窗口样式（NOACTIVATE|TOOLWINDOW|LAYERED + 纯 WS_POPUP；穿透位初始置位）
        apply_window_styles();
    }

    /// 套用窗口样式：纯 WS_POPUP（无 CAPTION/BORDER）+ NOACTIVATE|TOOLWINDOW + LAYERED 常驻，
    /// 按当前交互态切换 WS_EX_TRANSPARENT。只读当前样式对比、有变化才写回（每帧调用开销极小）。
    ///
    /// 为什么每帧兜底：winit 在自身窗口标志变化（隐藏/显示/置顶等）时用 SetWindowLongW 重写
    /// 整份 GWL_STYLE/GWL_EXSTYLE，会把这里加上的位全部冲掉（真机已验证 TOOLWINDOW/NOACTIVATE
    /// 启动后被清）；下一次 sync_pointer_state 立即补回。
    pub fn apply_window_styles() {
        let Some(hwnd_isize) = HWND_ISIZE.get().copied() else {
            return;
        };
        let hwnd = HWND(hwnd_isize as *mut _);
        let interactive = super::INPUT_BUSY.load(Ordering::Relaxed)
            || super::CURSOR_INSIDE.load(Ordering::Relaxed);
        unsafe {
            let mut changed = false;
            // ① 样式：纯 WS_POPUP 无装饰。去掉 CAPTION/BORDER/SYSMENU/THICKFRAME/MAX/MIN
            //    （Win11 DWM 看到 WS_CAPTION 就画圆角+边框；winit 的 WM_NCCALCSIZE 1px 偏移见 hook）
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let want_style = (style | WS_POPUP.0 | 0x0400_0000 | 0x0200_0000) // CLIPSIBLINGS|CLIPCHILDREN
                & !(WS_CAPTION.0
                    | WS_BORDER.0
                    | WS_SYSMENU.0
                    | WS_THICKFRAME.0
                    | WS_MINIMIZEBOX.0
                    | WS_MAXIMIZEBOX.0);
            if style != want_style {
                SetWindowLongW(hwnd, GWL_STYLE, want_style as i32);
                changed = true;
            }
            // ② 扩展样式：不抢焦点/工具窗/层级窗常驻；不可交互时叠 WS_EX_TRANSPARENT 整窗穿透。
            //    层级窗才是跨进程命中测试会跳过的窗口（Electron setIgnoreMouseEvents 同款）。
            //    ZCODE_PET_NO_LAYERED=1（呈现后端 POC）时跳过 LAYERED|TRANSPARENT——
            //    用来量化分层窗合成的每帧占比；开了它跨进程穿透会失效，仅实验用。
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let mut want_ex = (ex & !(WS_EX_WINDOWEDGE.0 | WS_EX_APPWINDOW.0))
                | WS_EX_NOACTIVATE.0
                | WS_EX_TOOLWINDOW.0;
            if super::NO_LAYERED.load(Ordering::Relaxed) {
                want_ex &= !(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0);
            } else {
                want_ex |= WS_EX_LAYERED.0;
                if interactive {
                    want_ex &= !WS_EX_TRANSPARENT.0;
                } else {
                    want_ex |= WS_EX_TRANSPARENT.0;
                }
            }
            if ex != want_ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want_ex as isize);
                changed = true;
            }
            if changed {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }

    /// 显示/隐藏主窗口：直接 Win32 `ShowWindow`，不走 `ViewportCommand::Visible`（原因见模块头注）。
    /// 同步生效——挂起帧里处理「显示我」后，同一帧的第二次挂起判定就能看到窗口可见并落进完整帧；
    /// ShowWindow 之后立即 `apply_window_styles()` 把样式位钉回去（不改 LAYERED/NOACTIVATE 等）。
    /// 隐藏时不 wake（保持挂起，心跳兜底）；显示时补一次 `wake_ui()`（egui 在
    /// `repaint_delay==0` 时可能吞掉这次请求，心跳会兜住）。
    pub fn set_window_visible(show: bool) {
        let Some(hwnd_isize) = HWND_ISIZE.get().copied() else {
            return;
        };
        let hwnd = HWND(hwnd_isize as *mut _);
        unsafe {
            let _ = ShowWindow(hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
        apply_window_styles();
        if show {
            wake_ui();
        }
    }

    unsafe extern "system" fn hook_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT { unsafe {
        if msg == 0x007E /* WM_DISPLAYCHANGE */ {
            super::DISPLAY_CHANGED_FLAG.store(true, Ordering::Relaxed);
        }
        if msg == WM_SHOWWINDOW && wp.0 != 0 {
            // 外部显示（ShowWindow / 任务栏唤起等）不经过任何我们的事件源——挂起中的
            // 主循环不会自己醒，必须在这里补一记唤醒
            super::wake_ui();
        }
        if msg == WM_WTSSESSION_CHANGE {
            // 锁屏 / 会话断开 → 挂起；解锁 / 重连 → 恢复并唤醒主循环
            // （wp = WTS 事件码；枚举在 windows crate 里是 u32 常量）
            let ev = wp.0 as u32;
            match ev {
                WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT => {
                    super::SYSTEM_SUSPENDED.store(true, Ordering::Relaxed);
                }
                WTS_SESSION_UNLOCK | WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT => {
                    super::SYSTEM_SUSPENDED.store(false, Ordering::Relaxed);
                    super::wake_ui();
                }
                _ => {}
            }
        }
        if msg == WM_POWERBROADCAST && wp.0 as u32 == PBT_POWERSETTINGCHANGE {
            // 显示状态变化：Data[0] 0=灭屏 / 1=亮屏 / 2=变暗。只认灭屏为挂起（变暗时
            // 用户可能还在场）；亮屏唤醒主循环。
            let p = lp.0 as *const POWERBROADCAST_SETTING;
            if !p.is_null() && (*p).PowerSetting == GUID_CONSOLE_DISPLAY_STATE {
                let state = (*p).Data.first().copied().unwrap_or(1);
                super::DISPLAY_OFF.store(state == 0, Ordering::Relaxed);
                super::wake_ui();
            }
        }
        if msg == WM_NCCALCSIZE && wp.0 != 0 {
            // 客户区 = 整窗：不调 winit（decorations(false) 时它会给 undecorated shadow
            // 把 rgrc[0] 上/下各挪 1px，顶边多出一条 1px 亮线）；直接返回 0 沿用系统给的
            // 新窗口矩形作客户区。
            return LRESULT(0);
        }
        if msg == WM_NCHITTEST {
            if super::INPUT_BUSY.load(Ordering::Relaxed) {
                // inputBusy（拖拽/菜单中）：整窗可交互，绝不穿透
                return LRESULT(HTCLIENT as isize);
            }
            let mut p = POINT {
                x: (lp.0 & 0xFFFF) as u16 as i16 as i32,
                y: ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut p);
            if let Ok(guard) = super::HIT_BOX_PHYS.lock()
                && let Some([x0, y0, x1, y1]) = *guard {
                    let (px, py) = (p.x as f64, p.y as f64);
                    let inside = px >= x0 && px < x1 && py >= y0 && py < y1;
                    return LRESULT(if inside {
                        HTCLIENT as isize
                    } else {
                        HTTRANSPARENT as isize
                    });
                }
        }
        let orig = ORIG_WNDPROC.load(Ordering::SeqCst) as isize;
        if orig != 0 {
            type WndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;
            CallWindowProcW(Some(std::mem::transmute::<isize, WndProc>(orig)), hwnd, msg, wp, lp)
        } else {
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }}

    /// 枚举显示器 → DIP 桌面几何（areas=工作区 / panels=完整面板 / hull=外接矩形）。
    pub fn enumerate_displays() -> DesktopGeometry {
        let dpi = unsafe { GetDpiForSystem() };
        let scale = if dpi == 0 { 1.0 } else { dpi as f64 / 96.0 };
        let to_dip = |r: &RECT| -> Rect {
            Rect::new(
                r.left as f64 / scale,
                r.top as f64 / scale,
                (r.right - r.left) as f64 / scale,
                (r.bottom - r.top) as f64 / scale,
            )
        };

        let mut raw: Vec<(RECT, RECT, bool)> = Vec::new();
        unsafe extern "system" fn proc2(
            hmon: windows::Win32::Graphics::Gdi::HMONITOR,
            _hdc: HDC,
            _rc: *mut RECT,
            data: windows::Win32::Foundation::LPARAM,
        ) -> windows::core::BOOL { unsafe {
            let vec = &mut *(data.0 as *mut Vec<(RECT, RECT, bool)>);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                vec.push((mi.rcMonitor, mi.rcWork, (mi.dwFlags & 1) != 0));
            }
            windows::core::BOOL(1)
        }}
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(proc2),
                windows::Win32::Foundation::LPARAM(&mut raw as *mut Vec<(RECT, RECT, bool)> as isize),
            );
        }

        let mut areas = Vec::new();
        let mut panels = Vec::new();
        let mut primary_index = 0usize;
        for (i, (mon, work, primary)) in raw.iter().enumerate() {
            if *primary {
                primary_index = i;
            }
            panels.push(to_dip(mon));
            areas.push(to_dip(work));
        }
        if areas.is_empty() {
            // 枚举失败兜底：按主屏 DPI 的 1920×1080
            areas.push(Rect::new(0.0, 0.0, 1920.0, 1040.0));
            panels.push(Rect::new(0.0, 0.0, 1920.0, 1080.0));
        }
        let hull = zcode_pet_core::displays::bounding_rect(&areas);
        let primary_area = areas.get(primary_index).copied().unwrap_or_default();
        let top_inset_ratio = if hull.height > 0.0 {
            (primary_area.y - hull.y) / hull.height
        } else {
            0.0
        };
        DesktopGeometry {
            hull,
            areas: areas.clone(),
            panels,
            work_areas: areas,
            primary_index,
            top_inset_ratio,
        }
    }

    /// 顶层窗口的**实际**可见性（可见且非最小化）。托盘「隐藏我」之外还有外部隐藏
    /// 路径（ShowWindow / Win+D / 外部最小化），`self.visible` 意图标志覆盖不到——
    /// 挂起判定用真实值兜底。每帧一次系统调用，与 GetCursorPos 同级开销。
    pub fn window_visible() -> bool {
        let Some(hwnd_isize) = HWND_ISIZE.get() else {
            return true;
        };
        unsafe {
            let hwnd = HWND(*hwnd_isize as *mut _);
            IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool()
        }
    }

    /// 光标是否在窗口局部 DIP 矩形内：GetCursorPos（屏幕物理）→ ScreenToClient（物理）→ /ppp（DIP）。
    /// 穿透态窗口收不到鼠标消息，交互判定只能每帧主动轮询。
    pub fn cursor_in_rect(ctx: &eframe::egui::Context, rect: zcode_pet_core::types::Rect) -> bool {
        let Some(hwnd_isize) = HWND_ISIZE.get() else {
            return false;
        };
        let hwnd = HWND(*hwnd_isize as *mut _);
        unsafe {
            let mut p = POINT::default();
            if GetCursorPos(&mut p).is_err() {
                return false;
            }
            let _ = ScreenToClient(hwnd, &mut p);
            let ppp = ctx.pixels_per_point() as f64;
            let x = p.x as f64 / ppp;
            let y = p.y as f64 / ppp;
            x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
        }
    }

    /// 进程是否存活（OpenProcess + GetExitCodeProcess）。打不开（EPERM 类）按存活处理
    /// （与 TS 的 process.kill(pid, 0) 语义一致）。
    pub fn process_alive(pid: i64) -> bool {
        use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        unsafe {
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid as u32) {
                Ok(h) => {
                    let mut code = 0u32;
                    let ok = GetExitCodeProcess(h, &mut code).is_ok();
                    let _ = CloseHandle(h);
                    ok && code == STILL_ACTIVE.0 as u32
                }
                Err(_) => true,
            }
        }
    }

    /// 单实例互斥体：已存在同名 mutex → 已有实例在跑（返回 Err）。句柄进程期持有不释放。
    /// 同时创建「唤起显示」命名事件（auto-reset），供二实例 `signal_existing_instance` 置位；
    /// 本实例在主循环创建后由 `spawn_show_listener` 起线程等它。
    pub fn acquire_single_instance() -> Result<(), ()> {
        use windows::Win32::Foundation::GetLastError;
        use windows::Win32::System::Threading::{CreateEventW, CreateMutexW};
        let name: Vec<u16> = "Local\\zcode-pet-single-instance\0".encode_utf16().collect();
        unsafe {
            let h = CreateMutexW(None, false, windows::core::PCWSTR(name.as_ptr()));
            match h {
                Ok(_) => {
                    // 新建或已存在：用 GetLastError 区分
                    if GetLastError() == windows::Win32::Foundation::ERROR_ALREADY_EXISTS {
                        Err(())
                    } else {
                        let ev_name: Vec<u16> = "Local\\zcode-pet-show\0".encode_utf16().collect();
                        if let Ok(ev) = CreateEventW(None, false, false, windows::core::PCWSTR(ev_name.as_ptr())) {
                            let _ = SHOW_EVENT.set(ev.0 as isize);
                        }
                        Ok(()) // 句柄故意泄漏到进程结束（互斥体/事件持有者）
                    }
                }
                Err(_) => Ok(()), // 创建失败不拦启动
            }
        }
    }

    /// 二实例唤起已有实例显示桌宠（原 Electron `second-instance` → `petWindow.show()`）。
    /// 命名事件置位后二实例即退出；已有实例在监听线程里置 flag 并唤醒重绘。
    pub fn signal_existing_instance() {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};
        let name: Vec<u16> = "Local\\zcode-pet-show\0".encode_utf16().collect();
        unsafe {
            if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, windows::core::PCWSTR(name.as_ptr())) {
                let _ = SetEvent(ev);
                let _ = CloseHandle(ev);
            }
        }
    }

    /// 首次实例在 eframe CreationContext 里调用：后台线程阻塞等唤起事件，收到就置位并唤醒 UI。
    pub fn spawn_show_listener(ctx: eframe::egui::Context, flag: std::sync::Arc<AtomicBool>) {
        use windows::Win32::Foundation::{WAIT_OBJECT_0, HANDLE};
        use windows::Win32::System::Threading::WaitForSingleObject;
        let Some(ev) = SHOW_EVENT.get().copied() else {
            return;
        };
        std::thread::spawn(move || unsafe {
            let h = HANDLE(ev as *mut _);
            loop {
                // auto-reset 事件：每次 signal 唤醒一次；u32::MAX = INFINITE
                if WaitForSingleObject(h, u32::MAX) != WAIT_OBJECT_0 {
                    break;
                }
                flag.store(true, Ordering::SeqCst);
                ctx.request_repaint();
            }
        });
    }

    /// 强制让主窗口收一条 WM_PAINT：看门狗兜底直接拉起一帧（winit WM_PAINT →
    /// RedrawRequested → eframe 完整帧），绕开 egui repaint 门控/eframe 排程表。
    pub fn force_repaint() {
        let Some(hwnd_isize) = HWND_ISIZE.get().copied() else {
            return;
        };
        let hwnd = HWND(hwnd_isize as *mut _);
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }

    /// UI 心跳看门狗：`UI_EXPECT_FRAMES` 且超过 2s 未出帧时写 warn 日志并强制重绘。
    /// 同一次停摆（心跳未前进）只报/强拉一次，避免模态文件对话框等长时间阻塞刷屏；
    /// 兜住排程链断裂的最后一道自愈。
    pub fn spawn_ui_watchdog() {
        static WATCHDOG_STARTED: OnceLock<()> = OnceLock::new();
        if WATCHDOG_STARTED.set(()).is_err() {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("ui-watchdog".into())
            .spawn(|| {
                const STALL_MS: u64 = 2000;
                // 已经报过/强拉过的那一次心跳值：同一停摆期间不再重复
                let mut handled_beat = u64::MAX;
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                    if !super::UI_EXPECT_FRAMES.load(Ordering::Relaxed) {
                        continue;
                    }
                    let now = super::monotonic_ms();
                    let last = super::LAST_UI_FRAME_MS.load(Ordering::Relaxed);
                    if last == 0 || now.saturating_sub(last) < STALL_MS || last == handled_beat {
                        continue;
                    }
                    handled_beat = last;
                    let stalled = now.saturating_sub(last);
                    let msg = format!("UI 心跳超时（{stalled}ms 未出帧），强制触发重绘");
                    eprintln!("[zcode-pet] {msg}");
                    crate::services::log::warn(&msg);
                    super::wake_ui();
                    force_repaint();
                }
            });
    }
}

#[cfg(windows)]
pub use win::*;

#[cfg(not(windows))]
mod stub {
    use super::*;
    pub fn apply_win32_patches(_hwnd_isize: isize) {}
    pub fn apply_window_styles() {}
    pub fn set_window_visible(_show: bool) {}
    pub fn enumerate_displays() -> DesktopGeometry {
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
    pub fn cursor_in_rect(_ctx: &eframe::egui::Context, _r: Rect) -> bool {
        false
    }
    pub fn acquire_single_instance() -> Result<(), ()> {
        Ok(())
    }
    pub fn signal_existing_instance() {}
    pub fn spawn_show_listener(_ctx: eframe::egui::Context, _flag: std::sync::Arc<AtomicBool>) {}
    pub fn process_alive(_pid: i64) -> bool {
        true
    }
    pub fn set_egui_context(_ctx: eframe::egui::Context) {}
    pub fn wake_ui() {}
    pub fn force_repaint() {}
    pub fn spawn_ui_watchdog() {}
    pub fn suspended_by_system() -> bool {
        false
    }
    pub fn window_visible() -> bool {
        true
    }
}
#[cfg(not(windows))]
pub use stub::*;

/// 取走「显示配置变化」标志（true = 自上次以来发生过 WM_DISPLAYCHANGE）。
pub fn take_display_changed() -> bool {
    DISPLAY_CHANGED_FLAG.swap(false, Ordering::Relaxed)
}

/// 进程内单调毫秒时钟（心跳/看门狗共用；不用系统时间，防时钟回拨）。
fn monotonic_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// 标记一次 UI 帧（完整帧或挂起心跳拍）完成，供 UI 心跳看门狗检测停摆。
pub fn mark_ui_frame() {
    LAST_UI_FRAME_MS.store(monotonic_ms(), Ordering::Relaxed);
}

/// 告知看门狗主循环当前是否应当持续出帧（挂起态 false → 看门狗不介入）。
pub fn set_ui_expect_frames(expect: bool) {
    UI_EXPECT_FRAMES.store(expect, Ordering::Relaxed);
}

/// 主循环建立后登记 egui 上下文（creator 闭包里调一次），此后任何线程可 wake_ui。
pub fn set_egui_context(ctx: eframe::egui::Context) {
    let _ = UI_CTX.set(ctx);
}

/// 唤醒主循环重绘一帧（挂起期间排帧已停，恢复只能靠各事件源点这一下）。
/// 上下文未登记前是 no-op（事件先入队，首帧 ui 进入后排空）。
pub fn wake_ui() {
    if let Some(ctx) = UI_CTX.get() {
        ctx.request_repaint();
    }
}

/// 系统是否处于挂起态（锁屏 / 会话断开 / 熄屏）。
pub fn suspended_by_system() -> bool {
    SYSTEM_SUSPENDED.load(Ordering::Relaxed) || DISPLAY_OFF.load(Ordering::Relaxed)
}

/// 资源管理器定位文件（`explorer /select,<path>`，对齐 Electron `shell.showItemInFolder`）。
#[cfg(windows)]
pub fn reveal_in_explorer(path: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new("explorer");
    // raw_arg：explorer 的 /select, 语法要求路径紧跟逗号并按需加引号，std 的自动加引号规则不适用
    cmd.raw_arg(format!("/select,\"{}\"", path.display()));
    let _ = cmd.spawn();
}

#[cfg(not(windows))]
pub fn reveal_in_explorer(_path: &std::path::Path) {}

/// 用资源管理器打开目录（对齐 `shell.openPath(dirname)`）。
#[cfg(windows)]
pub fn open_folder(dir: &std::path::Path) {
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
}

#[cfg(not(windows))]
pub fn open_folder(_dir: &std::path::Path) {}

/// 每帧同步命中框的物理像素版（窗口局部 DIP → 物理）。
pub fn set_hit_box_phys(x: f64, y: f64, w: f64, h: f64, ppp: f32) {
    let ppp = ppp as f64;
    *HIT_BOX_PHYS.lock().unwrap() = Some([x * ppp, y * ppp, (x + w) * ppp, (y + h) * ppp]);
}

/// 每帧同步交互/穿透态（光标在命中框内或 inputBusy 时可交互，否则整窗穿透），
/// 并兜底重贴被 winit 重置的窗口样式（每帧只读一次样式，无变化不写回）。
pub fn sync_pointer_state(cursor_inside: bool, input_busy: bool) {
    CURSOR_INSIDE.store(cursor_inside, Ordering::Relaxed);
    INPUT_BUSY.store(input_busy, Ordering::Relaxed);
    apply_window_styles();
}
