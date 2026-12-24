//! Win32 平台层：窗口补丁（不抢焦点/工具窗/置顶/WM_NCHITTEST 子类化）、光标命中、
//! 显示器枚举（物理像素 → DIP）、单实例互斥体。全部收在这一处——内部坐标模型统一 DIP。
//!
//! 坐标口径（踩坑记录见 RUST-REWRITE.md §3.4 坑 #3）：
//!   - 内部（stage / core / egui）全程 **DIP**；
//!   - Win32 边界（GetCursorPos/GetWindowRect/EnumDisplayMonitors）是**物理像素**，
//!     换算只在 `pixels_per_point` / 主屏 DPI 两个点上做；
//!   - 显示器几何用主屏缩放统一换算（本机单一 4K@200%：3840×2160 物理 → 1920×1080 DIP
//!     与 Electron screen API 对齐）；混合 DPI 的逐屏精确换算留真机回归再细化。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use zcode_pet_core::types::{DesktopGeometry, Rect};

/// 命中框的物理像素版（子类化过程里不能碰 egui 状态，用物理坐标直判）
static HIT_BOX_PHYS: Mutex<Option<[f64; 4]>> = Mutex::new(None);
static INPUT_BUSY: AtomicBool = AtomicBool::new(false);
/// 显示配置变化（WM_DISPLAYCHANGE）置位；app 每帧取走（take_display_changed）
static DISPLAY_CHANGED_FLAG: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
mod win {
    use super::*;
    use std::sync::OnceLock;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, ScreenToClient, MONITORINFO, HDC,
    };
    use windows::Win32::UI::HiDpi::GetDpiForSystem;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, DefWindowProcW, GetCursorPos, GetWindowLongPtrW, SetWindowLongPtrW,
        SetWindowPos, GWL_EXSTYLE, GWLP_WNDPROC, HTCLIENT, HTTRANSPARENT, HWND_TOPMOST,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WM_NCHITTEST,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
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
        let _ = HWND_ISIZE.set(hwnd_isize);
        let hwnd = HWND(hwnd_isize as *mut _);

        unsafe {
            // ① 不抢焦点 + 工具窗（扩展样式）
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(
                hwnd,
                GWL_EXSTYLE,
                ex | (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize,
            );
            // ② 置顶兜底（跨 screen-saver 层级语义以 HWND_TOPMOST 钉住）
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            // ③ WM_NCHITTEST 子类化：命中框外整窗穿透
            let orig = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
            ORIG_WNDPROC.store(orig as usize, Ordering::SeqCst);
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, hook_wndproc as *const () as isize);
        }
    }

    unsafe extern "system" fn hook_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT { unsafe {
        if msg == 0x007E /* WM_DISPLAYCHANGE */ {
            super::DISPLAY_CHANGED_FLAG.store(true, Ordering::Relaxed);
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

    #[allow(dead_code)] // 光标状态通道（interactive 状态展示用，Phase 6 交互验收接）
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
}

#[cfg(windows)]
pub use win::*;

#[cfg(not(windows))]
mod stub {
    use super::*;
    pub fn apply_win32_patches(_hwnd_isize: isize) {}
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
}
#[cfg(not(windows))]
pub use stub::*;

/// 取走「显示配置变化」标志（true = 自上次以来发生过 WM_DISPLAYCHANGE）。
pub fn take_display_changed() -> bool {
    DISPLAY_CHANGED_FLAG.swap(false, Ordering::Relaxed)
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

/// 每帧同步 inputBusy（拖拽/菜单开着 → 整窗可交互）。
pub fn set_input_busy(busy: bool) {
    INPUT_BUSY.store(busy, Ordering::Relaxed);
}
