//! Phase 1 门禁 POC（RUST-REWRITE.md §5）——一条 exe 验证七件事：
//!
//!   1. wgpu 下透明 alpha 正确合成（无黑/白底）；
//!   2. always_on_top 正确 + 不抢焦点（WS_EX_NOACTIVATE）+ 不占任务栏 + 无阴影；
//!   3. 动画 WebP 逐帧解出 → 预乘 alpha → TextureHandle 播放（帧间 PTS 节拍）；
//!   4. WM_NCHITTEST 子类化 + 光标轮询：命中矩形外整窗穿透、命中框内可交互，
//!      拖拽期间（inputBusy）绝不翻回穿透；
//!   5. 中文气泡（上首软糖体 + Noto 兜底）+ emoji + TextEdit 中文 IME + 第二 viewport；
//!   6. 拖出窗外仍收 pointer 事件（winit SetCapture），多屏定位命令；
//!   7. 实测指标：空闲 RSS / 冷启动 / exe 体积（stderr 打点 + 任务管理器/PowerShell）。
//!
//! eframe 0.38 的 App 主方法叫 `ui`（不再叫 `update`，ctx 从 ui.ctx() 拿）。
//! 运行：`cargo run -p zcode-pet-poc -- [webp路径]`（默认 D:/tmp/idle.webp，
//! Phase 2 试转产物）。窗口操作：左键在命中框（金框）内拖拽、右侧「设置…」开第二窗、
//! 「转身」演示镜像通道。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Color32, ColorImage, Context, Image, Vec2, ViewportBuilder, ViewportCommand};

/// 与 src/shared/constants.ts 对齐的画布常量（POC 只需要这一组）。
const CANVAS_W: f32 = 640.0;
const CANVAS_H: f32 = 360.0;
/// 命中矩形（640×360 画布坐标）
const HIT_BOX: (f32, f32, f32, f32) = (200.0, 50.0, 440.0, 335.0);
const PET_SIZE: f32 = 462.0;
const MARGIN_RATIO: f32 = 0.5;

/// inputBusy：拖拽/菜单期间整窗保持可交互（绝不翻回穿透）——子类化过程读取。
pub static INPUT_BUSY: AtomicBool = AtomicBool::new(false);

fn main() -> eframe::Result<()> {
    let _ = start_time();
    let webp_path = std::env::args().nth(1).unwrap_or_else(find_default_webp);

    let anim = Anim::load(&webp_path).unwrap_or_else(|e| {
        eprintln!("[poc] 动画加载失败：{e}");
        std::process::exit(1);
    });
    eprintln!(
        "[poc] 动画 {} 帧；进程启动到此刻 {:?}",
        anim.total_frames,
        start_time().elapsed()
    );

    let size = PET_SIZE * 0.6; // POC 用 60% 尺寸，别盖住半个屏幕
    let margin = size * MARGIN_RATIO;
    let win_w = size + 2.0 * margin;
    let win_h = size * (CANVAS_H / CANVAS_W) + 2.0 * margin;

    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("zcode-pet POC")
            .with_transparent(true)
            .with_decorations(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_active(false) // 初始不抢焦点
            .with_has_shadow(false)
            .with_inner_size(Vec2::new(win_w, win_h))
            // 放屏幕右下角附近，方便观察穿透与气泡
            .with_position(egui::pos2(1300.0, 400.0)),
        ..Default::default()
    };

    let app = PetApp::new(anim, size, margin);
    let r = eframe::run_native(
        "zcode-pet-poc",
        options,
        Box::new(move |cc| {
            if std::env::var("POC_NO_FONTS").is_err() { install_fonts(cc); }
            // HWND 在创建期就有了（CreationContext: HasWindowHandle），补丁直接做
            use raw_window_handle::HasWindowHandle;
            if let Ok(handle) = cc.window_handle() {
                use raw_window_handle::RawWindowHandle;
                if let RawWindowHandle::Win32(w) = handle.as_raw() {
                    platform::apply_win32_patches(w.hwnd.get());
                }
            }
            Ok(Box::new(app))
        }),
    );
    eprintln!("[poc] 退出，总存活 {:?}", start_time().elapsed());
    r
}

fn start_time() -> Instant {
    static T: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *T.get_or_init(Instant::now)
}

// ---------- 动画：动画 WebP → 预乘 RGBA 帧序列 ----------

struct Anim {
    /// 流式解码器（环形缓冲语义：RAM 常驻只有当前帧，正式版移到 worker 线程）
    dec: image_webp::WebPDecoder<std::io::BufReader<std::fs::File>>,
    buf: Vec<u8>,
    width: usize,
    height: usize,
    total_frames: u32,
    /// 首帧解码耗时（动画切换「等首帧就绪再切前台」的延迟锚点）
    first_frame_ms: f64,
}

impl Anim {
    fn load(path: &str) -> Result<Self, String> {
        let _t0 = Instant::now();
        let file = std::fs::File::open(path).map_err(|e| format!("open {path}: {e}"))?;
        let dec =
            image_webp::WebPDecoder::new(std::io::BufReader::new(file)).map_err(|e| format!("webp decode: {e}"))?;
        if !dec.is_animated() {
            return Err("不是动画 WebP".into());
        }
        let (w, h) = dec.dimensions();
        let total = dec.num_frames();
        let buf = vec![0u8; dec.output_buffer_size().unwrap_or_default()];
        let mut anim = Self {
            dec,
            buf,
            width: w as usize,
            height: h as usize,
            total_frames: total,
            first_frame_ms: 0.0,
        };
        // 首帧立即解一帧（POC 的首帧延迟锚点）
        let t1 = Instant::now();
        anim.decode_next()?;
        anim.first_frame_ms = t1.elapsed().as_secs_f64() * 1000.0;
        eprintln!(
            "[poc] 解码器就绪（{} 帧，{}x{}），首帧解码 {:.1}ms",
            total, w, h, anim.first_frame_ms
        );
        Ok(anim)
    }

    /// 解下一帧（直 alpha → 原地预乘），EOF 自动回卷。返回 (帧, 时长 ms)。
    fn decode_next(&mut self) -> Result<(ColorImage, u64), String> {
        match self.dec.read_frame(&mut self.buf) {
            Ok(ms) => {
                for chunk in self.buf.as_chunks_mut::<4>().0 {
                    let a = chunk[3] as u32;
                    chunk[0] = ((chunk[0] as u32 * a) / 255) as u8;
                    chunk[1] = ((chunk[1] as u32 * a) / 255) as u8;
                    chunk[2] = ((chunk[2] as u32 * a) / 255) as u8;
                }
                let img = ColorImage::from_rgba_premultiplied([self.width, self.height], &self.buf);
                Ok((img, (ms as u64).max(16)))
            }
            Err(image_webp::DecodingError::NoMoreFrames) => {
                self.dec.reset_animation();
                self.decode_next()
            }
            Err(e) => Err(format!("frame decode: {e}")),
        }
    }
}

// ---------- 应用 ----------

struct PetApp {
    anim: Anim,
    texture: Option<egui::TextureHandle>,
    frame_idx: usize,
    /// 当前帧展示时长（流式解码后更新）
    cur_duration: Duration,
    last_advance: Instant,
    size: f32,
    margin: f32,
    /// 命中区（窗口局部 DIP）
    hit_box: egui::Rect,
    /// 光标是否在命中框内（interactive 通道的状态显示）
    interactive: bool,
    dragging: bool,
    /// 拖拽锚：上一帧的窗口位置 + 指针位置，用于求 delta
    drag_last: Option<(egui::Pos2, egui::Pos2)>,
    mirror: bool,
    settings_open: bool,
    settings_text: Arc<Mutex<String>>,
    log: Vec<String>,
}

impl PetApp {
    fn new(anim: Anim, size: f32, margin: f32) -> Self {
        let height = size * (CANVAS_H / CANVAS_W);
        let (x0, y0, x1, y1) = HIT_BOX;
        let hit_box = egui::Rect::from_min_max(
            egui::pos2(margin + x0 / CANVAS_W * size, margin + y0 / CANVAS_H * height),
            egui::pos2(margin + x1 / CANVAS_W * size, margin + y1 / CANVAS_H * height),
        );
        Self {
            anim,
            texture: None,
            frame_idx: 0,
            cur_duration: Duration::from_millis(33),
            last_advance: Instant::now(),
            size,
            margin,
            hit_box,
            interactive: false,
            dragging: false,
            drag_last: None,
            mirror: false,
            settings_open: false,
            settings_text: Arc::new(Mutex::new("在这里试试中文输入法…".into())),
            log: Vec::new(),

        }
    }

    fn push_log(&mut self, s: String) {
        self.log.push(s);
        if self.log.len() > 5 {
            self.log.remove(0);
        }
    }
}

impl eframe::App for PetApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // ---- 命中框物理坐标同步（子类化过程直判用；补丁已在创建期做完）----
        platform::set_hit_box_phys(self.hit_box, ctx.pixels_per_point());

        // ---- 帧节拍：到点解下一帧（流式），按 WebP 自带时长请求下一次 repaint ----
        let d = self.cur_duration;
        if self.last_advance.elapsed() >= d {
            match self.anim.decode_next() {
                Ok((img, ms)) => {
                    let handle = self.texture.get_or_insert_with(|| {
                        ctx.load_texture("pet", img.clone(), egui::TextureOptions::LINEAR)
                    });
                    handle.set(img, egui::TextureOptions::LINEAR);
                    self.cur_duration = Duration::from_millis(ms);
                    self.frame_idx = (self.frame_idx + 1) % self.anim.total_frames as usize;
                    self.last_advance = Instant::now();
                }
                Err(e) => self.push_log(format!("解码失败：{e}")),
            }
        }
        ctx.request_repaint_after(self.cur_duration);

        // ---- interactive 状态（光标轮询通道）----
        self.interactive = platform::cursor_in_hit_box(&ctx, self.hit_box);

        // ---- 拖拽：按下记录锚点，逐帧把窗口挪 delta（内部全程 DIP）----
        let (primary_down, released, interact_pos, outer) = ctx.input(|i| {
            (
                i.pointer.primary_down(),
                i.pointer.any_released(),
                i.pointer.interact_pos(),
                i.viewport().outer_rect.map(|r| r.min),
            )
        });
        let outer = outer.unwrap_or_default();
        if primary_down && !self.dragging
            && let Some(pos) = interact_pos
                && self.hit_box.contains(pos) {
                    self.dragging = true;
                    self.drag_last = Some((outer, pos));
                    self.push_log("pointer-down（SetCapture，出窗继续收）".into());
                }
        if self.dragging {
            if let (Some((last_outer, last_pos)), Some(pos)) = (self.drag_last, interact_pos) {
                let delta = pos - last_pos;
                let target = last_outer + delta;
                if delta.x.abs() > 0.5 || delta.y.abs() > 0.5 {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(target));
                    self.drag_last = Some((target, pos));
                }
            }
            if released {
                self.dragging = false;
                self.drag_last = None;
                self.push_log("pointer-up（窗口外释放也收到了）".into());
            }
        }

        // inputBusy 开关供子类化过程读取
        INPUT_BUSY.store(self.dragging, Ordering::Relaxed);

        // ---- 绘制（根 ui 覆盖整窗，坐标系 = 窗口局部 DIP）----
        let painter = ui.painter().clone();

        let height = self.size * (CANVAS_H / CANVAS_W);
        let rect = egui::Rect::from_min_size(
            egui::pos2(self.margin, self.margin),
            Vec2::new(self.size, height),
        );
        if let Some(tex) = self.texture.clone() {
            let img = Image::new(&tex).fit_to_exact_size(rect.size());
            if self.mirror {
                // 镜像通道演示：左右翻转 UV（正式版素材自带两份，不叠镜像）
                let uv = egui::Rect::from_min_max(egui::pos2(1.0, 0.0), egui::pos2(0.0, 1.0));
                let mut mesh = egui::Mesh::default();
                mesh.add_rect_with_uv(rect, uv, Color32::WHITE);
                painter.add(egui::Shape::mesh(mesh));
            } else {
                ui.put(rect, img);
            }
        }

        // 命中框可视化
        painter.rect_stroke(
            self.hit_box,
            4.0,
            egui::Stroke::new(1.5, Color32::GOLD),
            egui::StrokeKind::Outside,
        );

        // 气泡（中文 + emoji）
        let bubble_rect = egui::Rect::from_min_size(
            egui::pos2(self.margin + self.size * 0.2, self.margin - 4.0),
            Vec2::new(self.size * 0.6, 30.0),
        );
        painter.rect_filled(
            bubble_rect,
            8.0,
            Color32::from_rgba_unmultiplied(245, 245, 245, 235),
        );
        painter.text(
            bubble_rect.center(),
            egui::Align2::CENTER_CENTER,
            "你好呀 ✨ 拖我试试",
            egui::FontId::proportional(16.0),
            Color32::from_black_alpha(230),
        );

        // 状态行（调试可读）
        let mut y = 6.0;
        for line in [
            format!(
                "interactive={} dragging={} frame={}/{}  ppp={}  firstFrame={:.1}ms",
                self.interactive,
                self.dragging,
                self.frame_idx + 1,
                self.anim.total_frames as usize,
                ctx.pixels_per_point(),
                self.anim.first_frame_ms
            ),
            self.log.join(" | "),
        ] {
            if line.is_empty() {
                continue;
            }
            painter.text(
                egui::pos2(self.margin, self.margin + y),
                egui::Align2::LEFT_TOP,
                line,
                egui::FontId::monospace(11.0),
                Color32::from_rgb(80, 220, 130),
            );
            y += 17.0;
        }

        // 按钮行
        let btn_y = self.margin + 2.0;
        if ui
            .put(
                egui::Rect::from_min_size(
                    egui::pos2(self.margin + self.size - 64.0, btn_y),
                    Vec2::new(58.0, 22.0),
                ),
                egui::Button::new("设置…"),
            )
            .clicked()
        {
            self.settings_open = !self.settings_open;
        }
        if ui
            .put(
                egui::Rect::from_min_size(
                    egui::pos2(self.margin + self.size - 128.0, btn_y),
                    Vec2::new(58.0, 22.0),
                ),
                egui::Button::new("转身"),
            )
            .clicked()
        {
            self.mirror = !self.mirror;
        }

        // ---- 第二 viewport（设置窗）：普通可聚焦窗 + TextEdit 中文 IME ----
        if self.settings_open {
            let text = self.settings_text.clone();
            ctx.show_viewport_deferred(
                egui::ViewportId::from_hash_of("settings"),
                ViewportBuilder::default()
                    .with_title("POC 设置")
                    .with_inner_size(Vec2::new(360.0, 220.0))
                    .with_active(true),
                move |ui, _class: egui::ViewportClass| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let mut t = text.lock().unwrap();
                        ui.heading("设置（第二 viewport）");
                        ui.separator();
                        ui.label("中文 IME 测试：");
                        ui.add(egui::TextEdit::singleline(&mut *t));
                        ui.add(egui::TextEdit::multiline(&mut *t).desired_rows(3));
                        ui.label(format!("字符数：{}", t.chars().count()));
                    });
                    ui.ctx().request_repaint_after(Duration::from_millis(300));
                },
            );
        }
    }

    /// 透明窗：wgpu 清屏色必须全透明（0.38 的签名返回 [f32;4]，带当前 Visuals）。
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }
}

// ---------- 平台层：Win32 补丁 / 命中检测 ----------

#[cfg(windows)]
mod platform {
    use super::*;

    /// 命中框的物理像素版（子类化过程里不能碰 egui 状态，用物理坐标直判）
    static HIT_BOX_PHYS: Mutex<Option<[f64; 4]>> = Mutex::new(None);

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, DefWindowProcW, GetCursorPos, GetWindowLongPtrW, SetWindowLongPtrW,
        SetWindowPos, GWL_EXSTYLE, GWLP_WNDPROC, HTCLIENT, HTTRANSPARENT, HWND_TOPMOST,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WM_NCHITTEST,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    static ORIG_WNDPROC: AtomicUsize = AtomicUsize::new(0);
    static PATCHED: AtomicBool = AtomicBool::new(false);
    static HWND_ISIZE: std::sync::OnceLock<isize> = std::sync::OnceLock::new();

    /// 由 main 用 CreationContext 拿到的句柄调用（见 run_native 闭包）。
    /// egui 0.38 的 ViewportInfo 已没有 native_window 字段，只能走创建期这条路。
    pub fn apply_win32_patches(hwnd_isize: isize) {
        if PATCHED.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = HWND_ISIZE.set(hwnd_isize);
        let hwnd = HWND(hwnd_isize as *mut _);

        unsafe {
            // ① 不抢焦点 + 工具窗（扩展样式补丁）
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(
                hwnd,
                GWL_EXSTYLE,
                ex | (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize,
            );

            // ② 置顶兜底（winit with_always_on_top 应已做；再钉一次并刷新样式）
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
        eprintln!(
            "[poc] win32 补丁完成，exe 自启动 {:?}",
            start_time().elapsed()
        );
    }

    /// 每帧同步命中框的物理像素版（子类化过程里不能碰 egui 状态，直判物理坐标）。
    pub fn set_hit_box_phys(hit_box: egui::Rect, ppp: f32) {
        let ppp = ppp as f64;
        *HIT_BOX_PHYS.lock().unwrap() = Some([
            hit_box.min.x as f64 * ppp,
            hit_box.min.y as f64 * ppp,
            hit_box.max.x as f64 * ppp,
            hit_box.max.y as f64 * ppp,
        ]);
    }

    unsafe extern "system" fn hook_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT { unsafe {
        if msg == WM_NCHITTEST {
            if INPUT_BUSY.load(Ordering::Relaxed) {
                // inputBusy：拖拽/菜单中绝不穿透
                return LRESULT(HTCLIENT as isize);
            }
            // lParam = 多屏虚拟屏幕坐标 packed 16+16（有符号 16 位）
            let mut p = POINT {
                x: (lp.0 & 0xFFFF) as u16 as i16 as i32,
                y: ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut p);
            if let Ok(guard) = HIT_BOX_PHYS.lock()
                && let Some([x0, y0, x1, y1]) = *guard {
                    let (px, py) = (p.x as f64, p.y as f64);
                    let inside = px >= x0 && px < x1 && py >= y0 && py < y1;
                    return if inside {
                        LRESULT(HTCLIENT as isize)
                    } else {
                        LRESULT(HTTRANSPARENT as isize)
                    };
                }
        }
        let orig = ORIG_WNDPROC.load(Ordering::SeqCst) as isize;
        if orig != 0 {
            CallWindowProcW(Some(std::mem::transmute::<isize, unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>(orig)), hwnd, msg, wp, lp)
        } else {
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }}

    pub fn cursor_in_hit_box(ctx: &Context, hit_box: egui::Rect) -> bool {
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
            hit_box.contains(egui::pos2(
                (p.x as f64 / ppp) as f32,
                (p.y as f64 / ppp) as f32,
            ))
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    pub fn apply_win32_patches(_hwnd_isize: isize) {}
    pub fn set_hit_box_phys(_hit_box: egui::Rect, _ppp: f32) {}
    pub fn cursor_in_hit_box(_ctx: &Context, _hit: egui::Rect) -> bool {
        false
    }
}

fn find_default_webp() -> String {
    let candidates = [
        PathBuf::from("D:/tmp/idle.webp"),
        PathBuf::from("../assets/webm/idle.webp"),
    ];
    for c in candidates {
        if c.exists() {
            return c.to_string_lossy().into_owned();
        }
    }
    "idle.webp".into()
}

fn install_fonts(cc: &eframe::CreationContext<'_>) {
    let mut fonts = egui::FontDefinitions::default();
    // 上首软糖体（仓库内单一 face TTF）
    if let Ok(bytes) = std::fs::read("D:/git/pet/zcode-pet/assets/上首软糖体.ttf") {
        fonts
            .font_data
            .insert("ruantang".into(), egui::FontData::from_owned(bytes).into());
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "ruantang".into());
    } else {
        eprintln!("[poc] 找不到上首软糖体.ttf，中文回落系统字体");
    }
    // Noto Sans SC 兜底（可变字体默认实例；POC 观察渲染是否正常）
    if let Ok(bytes) = std::fs::read("C:/Windows/Fonts/NotoSansSC-VF.ttf") {
        fonts
            .font_data
            .insert("noto-sc".into(), egui::FontData::from_owned(bytes).into());
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .push("noto-sc".into());
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push("noto-sc".into());
    }
    cc.egui_ctx.set_fonts(fonts);
}
