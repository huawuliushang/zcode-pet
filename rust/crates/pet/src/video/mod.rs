//! 动画解码层：解码 worker 线程 + 帧环（RUST-REWRITE.md §4.4 / §4.6 动画链）。
//!
//! 分工：
//!   - **worker 线程**（[`DecoderWorker`]）：按请求解一段动画，把预乘 RGBA 帧推进
//!     有界队列（[`RING_CAPACITY`] 帧 → RAM 常驻只有几帧，不是全片 140MB）；
//!     UI 线程消费不过来时 worker 阻塞等空位（反压），消费方随时可换代丢弃旧帧。
//!   - **UI 线程**：按 [PTS 节拍](Frame::duration_ms) 取帧、上传纹理、请求下一帧重绘。
//!
//! ## 后端选型（R1 定案，含踩坑记录）
//!
//! 方案门禁本来让 WebP（image-webp 解派生 WebP）+ R1（FFmpeg/libvpx 解原 webm）二选一，
//! 实测后 **WebP 路线出局**（两重原因）：
//!   1. 体积/速度：全量 66MB > 60MB 门禁、16.7ms/帧 > 8ms 门禁；
//!   2. **正确性**：image-webp 0.2.5 对带 alpha 混合的动画帧（ffmpeg 编码的 WebP
//!      普遍含混合帧）在 `alpha_blending.rs` 里 `blend_unscaled * scale` u32 溢出——
//!      debug 直接 panic，release 静默回绕出错误颜色。原素材从不走 WebP，这是隐性雷。
//!
//! 当前后端 [`FfmpegPipeDecoder`]：spawn `ffmpeg.exe`（`-c:v libvpx-vp9`——webm 的
//! VP9-alpha 在 BlockAdditional 附加流，只有 libvpx 解码器能拿到；`-f rawvideo
//! -pix_fmt rgba -` 出原帧；循环用 `-stream_loop -1` 由 ffmpeg 无缝续播）。
//! 素材保持原 webm 零改动（15.77MB）。
//!
//! **ffmpeg 已随包化**（`assets/ffmpeg/ffmpeg.exe`，3.61MB，FFmpeg 9.1）：官方全功能构建 110MB 太大，
//! 这是用 MSVC + nasm 自建的**最小静态构建**（仅 matroska 解复用 + libvpx-vp9 解码 +
//! swscale 转 rgba + rawvideo/pipe + `-stream_loop`），实测 1.2ms/帧、alpha 正确；
//! 体积/构建步骤/许可（LGPL 2.1+，随包 COPYING.LGPLv2.1）见 `assets/ffmpeg/README.md`。
//! 查找顺序：`ZCODE_PET_FFMPEG` 显式指定 → 随包（app root 的 `assets/ffmpeg/`）→
//! 本机常见安装位置 → PATH（开发机即便没装 ffmpeg 也能跑，因为随包优先兜底）。
//!
//! 素材基准帧率 30fps：`Frame::duration_ms = 33`（方案「按 clip 30fps」口径）。

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

mod webm;
mod vpx;

/// 一帧解码结果：预乘 alpha 的 RGBA8（egui 纹理约定）。
#[derive(Clone)]
pub struct Frame {
    pub rgba: Vec<u8>,
    pub width: usize,
    pub height: usize,
    /// 本帧展示时长（ms；素材统一 30fps → 33）
    pub duration_ms: u64,
}

/// 帧环容量：方案口径 4-8 帧。取 4（每帧 0.92MB，4 帧 ≈ 3.7MB）——解码 ~16ms/帧
/// 对 33ms 帧预算，4 帧仍有 ~130ms 缓冲；比 6 帧省 1.8MB 常驻（RSS 门禁口径紧张）。
pub const RING_CAPACITY: usize = 4;

/// 素材画布尺寸（640×360，与 core::constants 一致；解码管道按它切帧）。
pub const CLIP_W: usize = 640;
pub const CLIP_H: usize = 360;
/// 30fps 的帧时长（ms）
pub const FRAME_MS: u64 = 33;

/// 一段动画的解码器后端。
pub trait ClipDecoder: Send {
    /// 解下一帧；`Ok(None)` = 本段已到 EOF（上层决定循环还是结束）。
    fn next_frame(&mut self) -> Result<Option<Frame>, String>;
    /// 回卷到开头（循环播放用）——只有 next_frame 返回 None 后才会被调。
    fn rewind(&mut self);
}

/// 应用根目录（含 assets/ 的那一层；app::run 启动时登记）。随包 ffmpeg 从这里定位。
static APP_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// 登记应用根目录（重复调用忽略；用于定位随包 `assets/ffmpeg/ffmpeg.exe`）。
pub fn set_app_root(root: &Path) {
    let _ = APP_ROOT.set(root.to_path_buf());
}

/// 随包 ffmpeg 的候选位置（测试可注入 root / exe_dir）。
fn bundled_ffmpeg(root: Option<&Path>, exe_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(root) = root {
        let p = root.join("assets").join("ffmpeg").join("ffmpeg.exe");
        if p.exists() {
            return Some(p);
        }
    }
    if let Some(dir) = exe_dir {
        // 发行形态兜底：exe 同目录 / 相邻 assets/ffmpeg（不管 root 探测成不成）
        for p in [
            dir.join("ffmpeg.exe"),
            dir.join("assets").join("ffmpeg").join("ffmpeg.exe"),
            dir.join("..").join("assets").join("ffmpeg").join("ffmpeg.exe"),
        ] {
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

/// 找 ffmpeg 可执行体：ZCODE_PET_FFMPEG env → 随包（app root / exe 邻侧）→ 本机常见安装位置 → PATH。
pub fn find_ffmpeg() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("ZCODE_PET_FFMPEG") {
        let p = PathBuf::from(path);
        if p.exists() {
            return Some(p);
        }
    }
    let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from));
    if let Some(p) = bundled_ffmpeg(APP_ROOT.get().map(PathBuf::as_path), exe_dir.as_deref()) {
        return Some(p);
    }
    let candidates = [
        PathBuf::from(r"D:\Program Files\ffmpeg\bin\ffmpeg.exe"),
        PathBuf::from(r"C:\Program Files\ffmpeg\bin\ffmpeg.exe"),
        PathBuf::from(r"C:\ffmpeg\bin\ffmpeg.exe"),
    ];
    for c in candidates {
        if c.exists() {
            return Some(c);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let p = dir.join("ffmpeg.exe");
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

/// ffmpeg 子进程管道解码器。
pub struct FfmpegPipeDecoder {
    child: Child,
    stdout: std::process::ChildStdout,
    /// 循环模式：ffmpeg 已 `-stream_loop -1`，管道永不 EOF
    looping: bool,
    /// 诊断计数（ZCODE_PET_TRACE=1 时每 300 帧打印均值）：read() 总次数 / 已解帧数
    reads: u64,
    frames: u64,
}

impl FfmpegPipeDecoder {
    /// 打开一段 webm。`looping=true` 由 ffmpeg 无缝续播（不重开进程）。
    pub fn open(path: &PathBuf, looping: bool) -> Result<Self, String> {
        let ffmpeg = find_ffmpeg()
            .ok_or_else(|| "找不到 ffmpeg.exe（装 ffmpeg 或用 ZCODE_PET_FFMPEG 指定）".to_string())?;
        let mut cmd = Command::new(&ffmpeg);
        cmd.args(["-v", "error"]);
        if looping {
            cmd.args(["-stream_loop", "-1"]);
        }
        cmd.args([
            // webm 的 VP9 alpha 藏在 BlockAdditional：必须 libvpx-vp9 解码器
            "-c:v", "libvpx-vp9", "-i",
        ])
        .arg(path)
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| format!("spawn ffmpeg: {e}"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "ffmpeg stdout 不可用".to_string())?;
        Ok(Self {
            child,
            stdout,
            looping,
            reads: 0,
            frames: 0,
        })
    }
}

impl ClipDecoder for FfmpegPipeDecoder {
    fn next_frame(&mut self) -> Result<Option<Frame>, String> {
        let size = CLIP_W * CLIP_H * 4;
        let mut buf = vec![0u8; size];
        let mut filled = 0usize;
        while filled < size {
            self.reads += 1;
            match self.stdout.read(&mut buf[filled..]) {
                Ok(0) => {
                    if filled == 0 {
                        return Ok(None);
                    }
                    return Err(format!("ffmpeg 输出截断（{filled}/{size} 字节）"));
                }
                Ok(n) => filled += n,
                Err(e) => return Err(format!("读 ffmpeg 管道：{e}")),
            }
        }
        premultiply_in_place(&mut buf);
        self.frames += 1;
        // 每帧 read 次数反映管道块大小：Rust 匿名管道默认缓冲小，若均值数百次/帧，
        // 说明每帧被切成大量小块搬运（跨进程切换开销），换大缓冲就有收益。
        if crate::trace::enabled() && self.frames.is_multiple_of(300) {
            crate::trace::mark(&format!(
                "解码 read 均值 {:.1} 次/帧（累计 {} 帧）",
                self.reads as f64 / self.frames as f64,
                self.frames
            ));
        }
        Ok(Some(Frame {
            rgba: buf,
            width: CLIP_W,
            height: CLIP_H,
            duration_ms: FRAME_MS,
        }))
    }

    fn rewind(&mut self) {
        // 循环模式由 `-stream_loop -1` 承担，永远到不了 EOF；once 模式不会走 rewind。
        if !self.looping {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Drop for FfmpegPipeDecoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 直 alpha → 预乘 alpha（原地）。
fn premultiply_in_place(px: &mut [u8]) {
    for chunk in px.as_chunks_mut::<4>().0 {
        let a = chunk[3] as u32;
        if a == 255 {
            continue;
        }
        // 透明像素占画面大半：a=0 直接清零，省掉 3 次乘除（结果本就是 0）
        if a == 0 {
            chunk[0] = 0;
            chunk[1] = 0;
            chunk[2] = 0;
            continue;
        }
        chunk[0] = ((chunk[0] as u32 * a) / 255) as u8;
        chunk[1] = ((chunk[1] as u32 * a) / 255) as u8;
        chunk[2] = ((chunk[2] as u32 * a) / 255) as u8;
    }
}

/// 按路径打开解码后端：**默认进程内 libvpx**（2026-12-25 起，省掉 ffmpeg 子进程的
/// ~23MB 常驻内存与换段 spawn 延迟）；解析/初始化失败（非 VP9-WebM、坏块、多轨等）
/// 或 `ZCODE_PET_DECODER=ffmpeg` 时回落 ffmpeg 管道。回落路径行为与旧版完全一致。
pub fn open_decoder(path: &PathBuf, looping: bool) -> Result<Box<dyn ClipDecoder>, String> {
    if std::env::var("ZCODE_PET_DECODER").as_deref() != Ok("ffmpeg") {
        match vpx::VpxWebmDecoder::open(path) {
            Ok(d) => return Ok(Box::new(d)),
            Err(e) => {
                // 回落要安静：只在 trace 模式下说原因，避免每次动画切换刷日志
                if crate::trace::enabled() {
                    crate::trace::mark(&format!("libvpx 打不开 {path:?}：{e}，回落 ffmpeg"));
                }
            }
        }
    }
    Ok(Box::new(FfmpegPipeDecoder::open(path, looping)?))
}

/// 帧环状态（worker 写、UI 读，同一把锁）。
struct RingState {
    frames: VecDeque<Frame>,
    /// 本次播放请求的世代：新请求到来就换代，旧世代的帧一律作废
    generation: u64,
    /// 当前世代是否已到 EOF（once=true 时）
    ended: bool,
    /// 当前世代的解码错误（若有）
    error: Option<String>,
}

/// 帧环：有界队列 + 换代 + EOF 信号。
/// 满环时 worker 在 `space` 条件变量上阻塞等空位（pop/bump 唤醒）——旧实现用
/// `sleep(2ms)` 轮询，常驻 500 次/秒唤醒白烧 ~2% 单核。
pub struct FrameRing {
    state: Mutex<RingState>,
    space: Condvar,
}

impl FrameRing {
    fn new() -> Self {
        Self {
            state: Mutex::new(RingState {
                frames: VecDeque::with_capacity(RING_CAPACITY),
                generation: 0,
                ended: false,
                error: None,
            }),
            space: Condvar::new(),
        }
    }

    /// 换代（UI 线程请求新动画）：清空旧帧、置新 generation。唤醒满环阻塞的 worker
    /// 让它醒来发现换代并退出。
    pub fn bump(&self, gen_override: u64) {
        let mut st = self.state.lock().unwrap();
        st.frames.clear();
        st.ended = false;
        st.error = None;
        st.generation = gen_override;
        drop(st);
        self.space.notify_all();
    }

    /// UI 取下一帧（不阻塞）。返回 (世代, 帧, 当前世代已到 EOF, 错误)。
    pub fn pop(&self) -> (u64, Option<Frame>, bool, Option<String>) {
        let mut st = self.state.lock().unwrap();
        let gen_id = st.generation;
        let frame = st.frames.pop_front();
        let ended = st.ended;
        let error = st.error.clone();
        let freed = frame.is_some();
        drop(st);
        if freed {
            self.space.notify_one();
        }
        (gen_id, frame, ended, error)
    }

    /// 环里有没有帧（等首帧就绪用）。
    #[allow(dead_code)]
    pub fn has_frame(&self) -> bool {
        !self.state.lock().unwrap().frames.is_empty()
    }

    /// 空闲降帧的消费门：环满才消费（worker 阻塞在环满，解码速率贴住显示速率）；
    /// **ended / error 时必须放行**——不 pop 就读不到它们：循环素材解码出错时环里可能
    /// 只剩 0..3 帧，门若只认「环满」，错误就永远出不来（循环素材没有 once 看门狗兜底），
    /// 动画定格在最后一帧，且每 8ms 重试一次整帧绘制（~70% 单核空转）。
    pub fn ready_for_idle(&self) -> bool {
        let st = self.state.lock().unwrap();
        st.frames.len() >= RING_CAPACITY || st.ended || st.error.is_some()
    }

    #[allow(dead_code)]
    pub fn generation(&self) -> u64 {
        self.state.lock().unwrap().generation
    }
}

pub struct DecodeRequest {
    pub path: PathBuf,
    /// 新请求的世代号（stage 递增；旧世代回执直接丢）
    pub generation: u64,
    /// true = 单次（到 EOF 后置 ended 不回卷）；false = 循环
    pub once: bool,
}

enum WorkerMsg {
    Decode(DecodeRequest),
    Shutdown,
}

/// 解码 worker：单线程顺序解码（30fps 素材单线程足够；多动画并发不现实也不需要）。
pub struct DecoderWorker {
    tx: std::sync::mpsc::Sender<WorkerMsg>,
    pub ring: Arc<FrameRing>,
    stopped: Arc<AtomicBool>,
}

impl DecoderWorker {
    pub fn spawn() -> Self {
        let ring = Arc::new(FrameRing::new());
        let (tx, rx) = std::sync::mpsc::channel::<WorkerMsg>();
        let stopped = Arc::new(AtomicBool::new(false));
        let ring_bg = ring.clone();
        let stopped_bg = stopped.clone();
        std::thread::Builder::new()
            .name("decode".into())
            .spawn(move || worker_loop(rx, ring_bg, stopped_bg))
            .expect("spawn decode worker");
        Self { tx, ring, stopped }
    }

    /// 请求解码一段动画（新一代）。立即返回；帧经 frame_ring 逐帧到来。
    pub fn request(&self, req: DecodeRequest) {
        self.ring.bump(req.generation);
        let _ = self.tx.send(WorkerMsg::Decode(req));
    }

    #[allow(dead_code)]
    pub fn shutdown(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        let _ = self.tx.send(WorkerMsg::Shutdown);
        self.ring.space.notify_all(); // 满环阻塞中的 worker 也要能醒来退出
    }
}

impl Drop for DecoderWorker {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        let _ = self.tx.send(WorkerMsg::Shutdown);
        self.ring.space.notify_all();
    }
}

fn worker_loop(rx: std::sync::mpsc::Receiver<WorkerMsg>, ring: Arc<FrameRing>, stopped: Arc<AtomicBool>) {
    while let Ok(msg) = rx.recv() {
        match msg {
            WorkerMsg::Shutdown => break,
            WorkerMsg::Decode(req) => decode_one(&req, &ring, &stopped),
        }
    }
}

/// 解一段动画直到 EOF（或换代/被叫停/出错）。占满环时阻塞等 UI 消费（反压）。
/// 换代中断：UI 调 `ring.bump(新世代)` 后，worker 在下一次写帧时发现世代不符即退出，
/// 外层循环随后消费队列里的新 Decode 消息（延迟 ≤ 一帧解码时间）。
fn decode_one(req: &DecodeRequest, ring: &Arc<FrameRing>, stopped: &AtomicBool) {
    // 解码器内部 panic（三方库 bug）不能带走 worker 线程：整段兜在 catch_unwind 里
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        decode_one_inner(req, ring, stopped)
    }));
    if result.is_err() {
        let mut st = ring.state.lock().unwrap();
        if st.generation == req.generation {
            st.ended = true;
            st.error = Some(format!("解码器 panic：{}", req.path.display()));
        }
    }
}

fn decode_one_inner(req: &DecodeRequest, ring: &Arc<FrameRing>, stopped: &AtomicBool) {
    // 换代/叫停已发生就不必开解码器：open_decoder 要整读文件（回落路径还要 spawn ffmpeg），
    // 过期请求排队尾会拖慢最新一段的首帧（挂起期间事件攒出的旧请求靠这里就地丢弃）。
    if stopped.load(Ordering::Relaxed) || ring.generation() != req.generation {
        return;
    }
    let mut decoder = match open_decoder(&req.path, !req.once) {
        Ok(d) => d,
        Err(e) => {
            let mut st = ring.state.lock().unwrap();
            if st.generation == req.generation {
                st.ended = true;
                st.error = Some(e);
            }
            return;
        }
    };

    loop {
        if stopped.load(Ordering::Relaxed) {
            return;
        }
        // 换代已发生就不必再解了（在解帧之前先查，省一次解码）
        if ring.generation() != req.generation {
            return;
        }
        let next = match decoder.next_frame() {
            Ok(Some(f)) => f,
            Ok(None) => {
                let mut st = ring.state.lock().unwrap();
                if st.generation != req.generation {
                    return;
                }
                if req.once {
                    st.ended = true;
                    return;
                }
                drop(st);
                decoder.rewind();
                continue;
            }
            Err(e) => {
                let mut st = ring.state.lock().unwrap();
                if st.generation == req.generation {
                    st.ended = true;
                    st.error = Some(e);
                }
                return;
            }
        };

        // 写进环（满则在 condvar 上等空位，pop/bump 唤醒）；这期间换代/叫停 → 丢弃并退出本段解码
        {
            let mut st = ring.state.lock().unwrap();
            while st.generation == req.generation && st.frames.len() >= RING_CAPACITY {
                if stopped.load(Ordering::Relaxed) {
                    return;
                }
                st = ring.space.wait(st).unwrap();
            }
            if st.generation != req.generation || stopped.load(Ordering::Relaxed) {
                return;
            }
            st.frames.push_back(next);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset_webm(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("assets")
            .join("webm")
            .join(name)
    }

    fn have_ffmpeg() -> bool {
        find_ffmpeg().is_some()
    }

    #[test]
    fn 随包_ffmpeg_定位与回落() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..");
        let bundled = bundled_ffmpeg(Some(&root), None).expect("仓库应带 assets/ffmpeg/ffmpeg.exe");
        assert!(bundled.ends_with("ffmpeg.exe"));
        assert_eq!(
            bundled.file_name().and_then(|s| s.to_str()),
            Some("ffmpeg.exe")
        );
        // exe 邻侧回落（root 探测不到时仍能找到）
        let tmp = std::env::temp_dir().join(format!("zp-ff-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("assets").join("ffmpeg")).unwrap();
        std::fs::write(tmp.join("assets").join("ffmpeg").join("ffmpeg.exe"), b"x").unwrap();
        assert!(bundled_ffmpeg(None, Some(&tmp)).is_some());
        let _ = std::fs::remove_dir_all(&tmp);
        // 都没有就 None
        let missing = std::env::temp_dir().join(format!("zp-ff-missing-{}", std::process::id()));
        assert!(bundled_ffmpeg(None, Some(&missing)).is_none());
    }

    #[test]
    fn 预乘_直_alpha_到_预乘_alpha() {
        let mut px = vec![200u8, 100, 50, 128, 10, 20, 30, 255, 9, 9, 9, 0];
        premultiply_in_place(&mut px);
        assert_eq!(&px[0..4], &[100, 50, 25, 128]); // 200*128/255=100
        assert_eq!(&px[4..8], &[10, 20, 30, 255]); // a=255 原样
        assert_eq!(&px[8..12], &[0, 0, 0, 0]); // a=0 → 全 0
    }

    #[test]
    fn ffmpeg_管道_能解出带_alpha_的帧() {
        if !have_ffmpeg() {
            eprintln!("[skip] 找不到 ffmpeg");
            return;
        }
        let path = asset_webm("wave.webm");
        if !path.exists() {
            eprintln!("[skip] assets/webm/wave.webm 不存在");
            return;
        }
        let mut d = FfmpegPipeDecoder::open(&path, false).unwrap();
        let f = d.next_frame().unwrap().expect("应有首帧");
        assert_eq!(f.width, 640);
        assert_eq!(f.height, 360);
        assert_eq!(f.rgba.len(), 640 * 360 * 4);
        // 画布角落（透明背景）应 alpha=0；画面中心区域应有不透明像素（人物）
        assert_eq!(f.rgba[3], 0, "角落应全透明（带 alpha 解码成功）");
        let has_opaque = f.rgba.as_chunks::<4>().0.iter().any(|c| c[3] > 200);
        assert!(has_opaque, "画面中心应有不透明人物像素");
    }

    #[test]
    fn ffmpeg_循环模式不断帧() {
        if !have_ffmpeg() {
            eprintln!("[skip] 找不到 ffmpeg");
            return;
        }
        let path = asset_webm("wave.webm");
        if !path.exists() {
            eprintln!("[skip] assets/webm/wave.webm 不存在");
            return;
        }
        // wave 约 2-3 秒；循环模式连续取 400 帧（超过单遍帧数）不应 EOF/出错
        let mut d = FfmpegPipeDecoder::open(&path, true).unwrap();
        for i in 0..400 {
            let f = d.next_frame().unwrap_or_else(|e| panic!("第 {i} 帧出错：{e}"));
            assert!(f.is_some(), "循环模式第 {i} 帧不应 EOF");
        }
    }

    #[test]
    fn worker_解码_循环_能取到帧() {
        if !have_ffmpeg() {
            eprintln!("[skip] 找不到 ffmpeg");
            return;
        }
        let path = asset_webm("wave.webm");
        if !path.exists() {
            eprintln!("[skip] assets/webm/wave.webm 不存在");
            return;
        }
        let worker = DecoderWorker::spawn();
        worker.request(DecodeRequest {
            path,
            generation: 1,
            once: false,
        });
        let mut first: Option<Frame> = None;
        for _ in 0..200 {
            let (gen_id, frame, _, err) = worker.ring.pop();
            assert_eq!(gen_id, 1);
            assert!(err.is_none(), "解码出错：{err:?}");
            if let Some(f) = frame {
                first = Some(f);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let f = first.expect("1 秒内应解出首帧");
        assert_eq!(f.width, 640);
        assert_eq!(f.height, 360);
        assert!(f.duration_ms >= 16);
        worker.shutdown();
    }

    #[test]
    fn once_模式到_eof_置_ended() {
        if !have_ffmpeg() {
            eprintln!("[skip] 找不到 ffmpeg");
            return;
        }
        let path = asset_webm("wave.webm");
        if !path.exists() {
            eprintln!("[skip] assets/webm/wave.webm 不存在");
            return;
        }
        let worker = DecoderWorker::spawn();
        worker.request(DecodeRequest {
            path,
            generation: 1,
            once: true,
        });
        let mut count = 0;
        let mut ended = false;
        for _ in 0..4000 {
            let (_, frame, is_ended, err) = worker.ring.pop();
            assert!(err.is_none(), "err={err:?}");
            if frame.is_some() {
                count += 1;
            }
            if is_ended {
                ended = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(ended, "once 模式应最终置 ended");
        assert!(count > 0, "至少解出过帧");
        worker.shutdown();
    }

    #[test]
    fn 换代后旧世代帧被丢弃() {
        if !have_ffmpeg() {
            eprintln!("[skip] 找不到 ffmpeg");
            return;
        }
        let path = asset_webm("idle.webm");
        if !path.exists() {
            eprintln!("[skip] assets/webm/idle.webm 不存在");
            return;
        }
        let worker = DecoderWorker::spawn();
        worker.request(DecodeRequest {
            path: path.clone(),
            generation: 1,
            once: false,
        });
        std::thread::sleep(std::time::Duration::from_millis(80));
        worker.request(DecodeRequest {
            path,
            generation: 2,
            once: false,
        });
        let mut got = false;
        for _ in 0..200 {
            let (gen_id, frame, _, _) = worker.ring.pop();
            assert_eq!(gen_id, 2);
            if frame.is_some() {
                got = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(got, "换代后应拿到 gen2 帧");
        worker.shutdown();
    }

    /// 空闲消费门：半环（解码没填满）本来要等 worker 补货；但一旦 ended/error 置位就必须
    /// 放行，否则 consume_frames 的 idle 分支永远不 pop，错误读不出来（循环素材定格 + 空转）。
    #[test]
    fn 空闲消费门_半环出错或结束时必须放行() {
        let ring = FrameRing::new();
        ring.bump(1);
        assert!(!ring.ready_for_idle(), "空环：不放行（等 worker 填满）");
        let mk = || Frame {
            rgba: Vec::new(),
            width: 0,
            height: 0,
            duration_ms: FRAME_MS,
        };
        {
            let mut st = ring.state.lock().unwrap();
            st.frames.push_back(mk());
        }
        assert!(!ring.ready_for_idle(), "半环且无错：不放行");
        ring.state.lock().unwrap().error = Some("坏流".into());
        assert!(ring.ready_for_idle(), "半环但有错：必须放行（否则错误永远不 pop）");
        {
            let mut st = ring.state.lock().unwrap();
            st.error = None;
            st.ended = true;
        }
        assert!(ring.ready_for_idle(), "半环但已 EOF：必须放行");
        {
            let mut st = ring.state.lock().unwrap();
            st.ended = false;
            while st.frames.len() < RING_CAPACITY {
                st.frames.push_back(mk());
            }
        }
        assert!(ring.ready_for_idle(), "环满：放行（正常空闲节流路径）");
    }

    /// R1→进程内解码的门禁：vpx 与 ffmpeg 两条路径对同一素材逐帧对拍。
    /// alpha **逐字节相等**（premultiply 不动 alpha 通道）；RGB 容差 ±2
    /// （YUV 转换固定点 vs swscale 的尾数差，premultiply 只会缩小不会放大）。
    #[test]
    fn 门禁_全量素材_vpx与ffmpeg_逐帧对拍() {
        if !have_ffmpeg() {
            eprintln!("[skip] 找不到 ffmpeg");
            return;
        }
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../assets/webm");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            eprintln!("[skip] assets/webm 不存在");
            return;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "webm"))
            .collect();
        paths.sort();
        assert!(!paths.is_empty(), "assets/webm 里应有素材");
        let mut compared = 0usize;
        for path in &paths {
            let mut ff = match FfmpegPipeDecoder::open(path, false) {
                Ok(d) => d,
                Err(e) => panic!("ffmpeg 打不开 {path:?}：{e}"),
            };
            let Ok(mut vp) = crate::video::vpx::VpxWebmDecoder::open(path) else {
                // vpx 打不开的素材必须能被 ffmpeg 兜住——这里记录并继续对拍不了就报错
                panic!("vpx 打不开 {path:?}（门禁要求全量素材可解）");
            };
            for i in 0..12 {
                let a = ff
                    .next_frame()
                    .unwrap_or_else(|e| panic!("{path:?} ffmpeg 第 {i} 帧：{e}"));
                let b = vp
                    .next_frame()
                    .unwrap_or_else(|e| panic!("{path:?} vpx 第 {i} 帧：{e}"));
                match (a, b) {
                    (Some(a), Some(b)) => compare_frames(path, &a, &b, i),
                    (None, None) => break,
                    (a, b) => {
                        let a_some = a.is_some();
                        let b_some = b.is_some();
                        panic!("{path:?} 第 {i} 帧 EOF 不对齐：ffmpeg={a_some} vpx={b_some}");
                    }
                }
                compared += 1;
            }
        }
        assert!(compared > 100, "对拍帧数过少（{compared}）");
        eprintln!("[gate] 对拍 {compared} 帧（{} 个素材 × 12）", paths.len());
    }

    /// 单素材全片帧数对齐（looping 语义依赖 EOF 位置一致）。
    #[test]
    fn 门禁_wave全片_vpx与ffmpeg_eof对齐() {
        if !have_ffmpeg() {
            eprintln!("[skip] 找不到 ffmpeg");
            return;
        }
        let path = asset_webm("wave.webm");
        if !path.exists() {
            eprintln!("[skip]");
            return;
        }
        let mut ff = FfmpegPipeDecoder::open(&path, false).unwrap();
        let mut vp = crate::video::vpx::VpxWebmDecoder::open(&path).unwrap();
        let mut ff_n = 0;
        let mut vp_n = 0;
        while ff.next_frame().unwrap().is_some() {
            ff_n += 1;
        }
        while vp.next_frame().unwrap().is_some() {
            vp_n += 1;
        }
        assert_eq!(ff_n, vp_n, "全片帧数必须一致（ffmpeg={ff_n} vpx={vp_n}）");
        assert!(ff_n > 10);
    }

    fn compare_frames(path: &PathBuf, a: &Frame, b: &Frame, i: usize) {
        assert_eq!(a.width, b.width, "{path:?} 第 {i} 帧宽不一致");
        assert_eq!(a.height, b.height, "{path:?} 第 {i} 帧高不一致");
        assert_eq!(a.rgba.len(), b.rgba.len(), "{path:?} 第 {i} 帧数据长度不一致");
        let mut max_rgb_diff = 0i32;
        for (pa, pb) in a.rgba.as_chunks::<4>().0.iter().zip(b.rgba.as_chunks::<4>().0) {
            assert_eq!(pa[3], pb[3], "{path:?} 第 {i} 帧 alpha 不一致（必须逐字节相等）");
            for c in 0..3 {
                max_rgb_diff = max_rgb_diff.max((pa[c] as i32 - pb[c] as i32).abs());
            }
        }
        assert!(
            max_rgb_diff <= 2,
            "{path:?} 第 {i} 帧 RGB 差 {max_rgb_diff} 超容差（±2）"
        );
    }
}
