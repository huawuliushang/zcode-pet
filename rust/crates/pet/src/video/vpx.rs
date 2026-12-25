//! libvpx 手写绑定 + VP9 解码（进程内，替代 ffmpeg 子进程的 R1 路线）。
//!
//! 为什么手写绑定而不是 bindgen/vpx crate：我们只需要 6 个函数 + 2 个结构体，
//! 结构体布局直接照抄 `vpx/vpx_codec.h`、`vpx/vpx_image.h`（布局见各字段注释），
//! 省掉 bindgen 工具链与一个第三方 crate。ABI 版本常量来自头文件：
//!   VPX_IMAGE_ABI_VERSION=5 → VPX_CODEC_ABI_VERSION=9 → VPX_DECODER_ABI_VERSION=12
//!
//! 静态库来源与许可（BSD-3）：`lib/vpx.lib`（libvpx 1.16.0，MSVC x64 全量 VP9，
//! 构建配方见 `assets/ffmpeg/README.md` §1）。链接时解码器只拉解码相关对象，
//! 编码器对象被丢弃；详情见 `lib/THIRD_PARTY.md`。
//!
//! alpha 语义：VP9-alpha 素材的 alpha 通道是**第二个 VP9 流**（BlockAdditional），
//! 用第二个解码上下文解出后作为 A 平面；色彩流 YUV420 + alpha → 预乘 RGBA。
//! 颜色矩阵：BT.601 limited range（与 ffmpeg swscale 对 yuv420p→rgba 的默认一致，
//! 门禁测试按此逐字节对拍）。

use std::ffi::c_char;
use std::os::raw::c_int;
use std::path::Path;
use std::sync::OnceLock;

use super::webm::WebmClip;
use super::{Frame, FRAME_MS};

// ---------- 绑定（布局 = vpx/vpx_codec.h:200-214） ----------

/// vpx_codec_ctx_t（x64：8 指针位对齐，共 56 字节）。
#[repr(C)]
pub struct VpxCodecCtx {
    name: *const c_char,
    iface: *mut std::ffi::c_void,
    err: c_int,
    err_detail: *const c_char,
    init_flags: std::os::raw::c_long,
    config: *const std::ffi::c_void,
    priv_: *mut std::ffi::c_void,
}

impl VpxCodecCtx {
    pub const fn zeroed() -> Self {
        Self {
            name: std::ptr::null(),
            iface: std::ptr::null_mut(),
            err: 0,
            err_detail: std::ptr::null(),
            init_flags: 0,
            config: std::ptr::null(),
            priv_: std::ptr::null_mut(),
        }
    }
}

/// vpx_codec_dec_cfg_t（vpx/vpx_decoder.h:106-110）。
#[repr(C)]
struct VpxDecCfg {
    threads: u32,
    w: u32,
    h: u32,
}

/// vpx_image_t（vpx/vpx_image.h:76-121，去掉尾部私有字段不影响 ABI——必须完整）。
#[repr(C)]
pub struct VpxImage {
    fmt: c_int,
    cs: c_int,
    range: c_int,
    w: u32,
    h: u32,
    bit_depth: u32,
    d_w: u32,
    d_h: u32,
    r_w: u32,
    r_h: u32,
    x_chroma_shift: u32,
    y_chroma_shift: u32,
    /// VPX_PLANE_{PACKED=0, Y=0, U=1, V=2, ALPHA=3}
    planes: [*mut u8; 4],
    stride: [c_int; 4],
    bps: c_int,
    user_priv: *mut std::ffi::c_void,
    img_data: *mut u8,
    img_data_owner: c_int,
    self_allocd: c_int,
    fb_priv: *mut std::ffi::c_void,
}

unsafe extern "C" {
    /// `extern vpx_codec_iface_t vpx_codec_vp9_dx_algo;`（vpx/vp8dx.h:57）
    static vpx_codec_vp9_dx_algo: std::ffi::c_void;

    fn vpx_codec_dec_init_ver(
        ctx: *mut VpxCodecCtx,
        iface: *const std::ffi::c_void,
        cfg: *const VpxDecCfg,
        flags: std::os::raw::c_long,
        ver: c_int,
    ) -> c_int;
    fn vpx_codec_decode(
        ctx: *mut VpxCodecCtx,
        data: *const u8,
        len: u32,
        user_priv: *mut std::ffi::c_void,
        deadline: std::os::raw::c_long,
    ) -> c_int;
    fn vpx_codec_get_frame(
        ctx: *mut VpxCodecCtx,
        iter: *mut *mut std::ffi::c_void,
    ) -> *mut VpxImage;
    fn vpx_codec_destroy(ctx: *mut VpxCodecCtx) -> c_int;
    fn vpx_codec_error_detail(ctx: *const VpxCodecCtx) -> *const c_char;
}

/// vpx/vpx_decoder.h:44：3 + (4 + 5) = 12（`vpx_codec_dec_init` 宏传的 ver）。
const VPX_DECODER_ABI_VERSION: c_int = 12;

/// vpx_codec_err_t 名称表——对照 libvpx 1.16 `vpx/vpx_codec.h` 的实际枚举顺序
/// （0..=9：OK, ERROR, MEM_ERROR, ABI_MISMATCH, INCAPABLE, UNSUP_BITSTREAM,
/// UNSUP_FEATURE, CORRUPT_FRAME, INVALID_PARAM, LIST_END）。别照抄别家绑定里
/// 那套「1=out-of-memory … 13=bug」的旧表：它会把每个非 0 错误码都报成别的意思
/// （ABI 不匹配显示 invalid-params、坏帧显示 list-end），误导排查。
fn err_name(code: c_int) -> &'static str {
    match code {
        0 => "ok",
        1 => "error",
        2 => "mem-error",
        3 => "abi-mismatch",
        4 => "incapable",
        5 => "unsup-bitstream",
        6 => "unsup-feature",
        7 => "corrupt-frame",
        8 => "invalid-param",
        9 => "list-end",
        _ => "unknown",
    }
}

/// 解码上下文（Drop 时 vpx_codec_destroy，panic-safe：libvpx C 侧不会 unwind）。
struct DecCtx(VpxCodecCtx);

impl DecCtx {
    fn open() -> Result<Self, String> {
        let mut ctx = VpxCodecCtx::zeroed();
        let cfg = VpxDecCfg {
            threads: 1, // 与单线程解码 worker 对齐；多线程的内存/同步开销不值
            w: 0,
            h: 0,
        };
        // VP9 解码器对 deadline 不敏感（那是 VP8 的语义），传 0 = 尽快
        let rc = unsafe {
            vpx_codec_dec_init_ver(&mut ctx, &vpx_codec_vp9_dx_algo, &cfg, 0, VPX_DECODER_ABI_VERSION)
        };
        if rc != 0 {
            return Err(format!("vpx 初始化失败：{}", err_name(rc)));
        }
        Ok(Self(ctx))
    }

    /// 解一块载荷，返回本块解出的全部帧（VP9 一块最多出一帧，但按协议遍历迭代器）。
    fn decode<'a>(&'a mut self, data: &[u8]) -> Result<Vec<ImgRef<'a>>, String> {
        let rc = unsafe {
            vpx_codec_decode(&mut self.0, data.as_ptr(), data.len() as u32, std::ptr::null_mut(), 0)
        };
        if rc != 0 {
            let detail = unsafe { vpx_codec_error_detail(&self.0) };
            let extra = if detail.is_null() {
                String::new()
            } else {
                format!(
                    "（{}）",
                    unsafe { std::ffi::CStr::from_ptr(detail) }.to_string_lossy()
                )
            };
            return Err(format!("vpx 解码失败：{}{}", err_name(rc), extra));
        }
        let mut iter: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut out = Vec::new();
        loop {
            let img = unsafe { vpx_codec_get_frame(&mut self.0, &mut iter) };
            if img.is_null() {
                break;
            }
            out.push(ImgRef { img: unsafe { &*img }, _marker: std::marker::PhantomData });
        }
        Ok(out)
    }
}

impl Drop for DecCtx {
    fn drop(&mut self) {
        unsafe { vpx_codec_destroy(&mut self.0) };
    }
}

// SAFETY：DecCtx 里的裸指针只在解码 worker 线程上使用——open_decoder 在 worker
// 线程内创建解码器并持有到 Drop（FrameRing 世代约定保证不跨线程共享），libvpx
// 上下文从不同线程触碰。这是对 ClipDecoder: Send 约束的实现侧承诺。
unsafe impl Send for DecCtx {}

struct ImgRef<'a> {
    img: &'a VpxImage,
    _marker: std::marker::PhantomData<&'a ()>,
}

// ---------- ClipDecoder 实现 ----------

/// 进程内 VP9-alpha 解码器：WebM 块解析 + 双 vpx 上下文（色彩 + alpha）。
pub struct VpxWebmDecoder {
    clip: WebmClip,
    color: Option<DecCtx>,
    alpha: Option<DecCtx>,
    /// superframe 攒队列：一个块载荷可能含多个 VP9 帧单元（alt-ref 等），
    /// ffmpeg 按 155 帧吐、容器只有 128 个块——多余帧在这里排队，逐个返回
    /// （实测 wave.webm：155 帧 / 128 块，门禁测试钉住这个差值）。
    pending: std::collections::VecDeque<Frame>,
    /// 诊断累计（ZCODE_PET_TRACE=1 时每 300 帧打点拆分 vpx 解码 / YUV 转换耗时）
    decode_us: u64,
    convert_us: u64,
    frames: u64,
}

impl VpxWebmDecoder {
    pub fn open(path: &Path) -> Result<Self, String> {
        let clip = WebmClip::open(path)?;
        let color = DecCtx::open()?;
        let alpha = DecCtx::open().ok(); // alpha 上下文失败 → 按无 alpha 播（旧素材兜底）
        Ok(Self {
            clip,
            color: Some(color),
            alpha,
            pending: Default::default(),
            decode_us: 0,
            convert_us: 0,
            frames: 0,
        })
    }
}

impl super::ClipDecoder for VpxWebmDecoder {
    fn next_frame(&mut self) -> Result<Option<Frame>, String> {
        if let Some(f) = self.pending.pop_front() {
            return Ok(Some(f));
        }
        // 个别 VP9 块（alt-ref 延迟）可能不立即出帧：内部跳块重读，但有界——
        // 连续 32 块无出帧视为坏流（不能递归/不能 Ok(None)，worker 会把它当 EOF 死循环）
        for _ in 0..32 {
            let Some(chunk) = self.clip.read_chunk()? else {
                return Ok(None);
            };
            let Some(color_ctx) = self.color.as_mut() else {
                return Err("色彩解码器已关闭".into());
            };
            let t0 = std::time::Instant::now();
            let imgs = color_ctx.decode(chunk.color)?;
            // alpha 流逐块同步；透明度存在 **Y 平面**（alpha 流是普通 VP9 帧，
            // 编码器把 alpha 当亮度喂进去；planes[3] 恒空）
            let alpha_frames = match (self.alpha.as_mut(), chunk.alpha) {
                (Some(a_ctx), Some(a_data)) => a_ctx.decode(a_data)?,
                _ => Vec::new(),
            };
            self.decode_us += (t0.elapsed().as_secs_f64() * 1e6) as u64;
            if imgs.is_empty() {
                continue;
            }
            let mut out = Vec::with_capacity(imgs.len());
            for (idx, img) in imgs.iter().enumerate() {
                let (w, h) = (img.img.d_w as usize, img.img.d_h as usize);
                // alpha 帧必须与色彩帧同尺寸（Y 平面行长按色彩帧 w 取——尺寸不符宁可不
                // 透明，也不能越界读 alpha 平面）
                let alpha_plane = alpha_frames.get(idx).and_then(|a| {
                    let ok = !a.img.planes[0].is_null()
                        && a.img.d_w as usize >= w
                        && a.img.d_h as usize >= h;
                    ok.then_some((a.img.planes[0], a.img.stride[0]))
                });
                let t1 = std::time::Instant::now();
                let (w, h) = (img.img.d_w as usize, img.img.d_h as usize);
                let rgba = yuv_to_premul_rgba(img.img, w, h, alpha_plane);
                self.convert_us += (t1.elapsed().as_secs_f64() * 1e6) as u64;
                out.push(Frame {
                    rgba,
                    width: w,
                    height: h,
                    duration_ms: FRAME_MS,
                });
            }
            self.frames += out.len() as u64;
            if crate::trace::enabled() && self.frames.is_multiple_of(300) {
                crate::trace::mark(&format!(
                    "vpx 拆分：解码 {:.2}ms/帧 + 转换 {:.2}ms/帧（{} 帧）",
                    self.decode_us as f64 / self.frames as f64 / 1000.0,
                    self.convert_us as f64 / self.frames as f64 / 1000.0,
                    self.frames
                ));
            }
            let first = out.remove(0);
            self.pending.extend(out);
            return Ok(Some(first));
        }
        Err("连续 32 块无出帧（坏流？）".into())
    }

    fn rewind(&mut self) {
        self.clip.rewind();
        self.pending.clear();
    }
}

// ---------- YUV420(+alpha) → 预乘 RGBA ----------

/// swscale yuv2rgb 查表复刻（ffmpeg-9.1 libswscale/yuv2rgb.c，bpp=32 路径）。
///
/// 为什么查表而不是直接算：swscale 的输出经过**两级截断**（chroma 项先 `(V*crv)>>16`
/// 变成 y_table 索引偏移，再跟 Y 一起 `j*cy` 查表做第二次 `(x+0x8000)>>16`），
/// 直接套"一级浮点/定点公式"最大差 3（实测）。逐条复刻构造与查找顺序，输出与
/// ffmpeg `-pix_fmt rgba` **逐字节一致**（门禁测试钉住）。系数语义：
///   cy  = (1<<16)*255/219 = 76309（limited range；整数除法，浮点近似会差 3）
///   crv = inv_table[0]=104597、cbu=inv_table[1]=132201、cgu=-inv_table[2]、cgv=-inv_table[3]
/// 所有移位沿用 C 的算术右移语义（i64 floor）。
struct SwsTables {
    /// y 平面亮度表（j*cy 的一级查表，0..2048）
    yval: Vec<u8>,
    /// r/g/b 三通道的 y_table 索引表（按 chroma 字节直引，512 是 HEADROOM 偏置）
    rv: Vec<i64>,
    gu: Vec<i64>,
    gv: Vec<i64>,
    bu: Vec<i64>,
}

unsafe impl Send for SwsTables {}

/// C 的算术右移（负数 floor），与 i64 >> 一致；显式包装只为可读。
fn shr16(v: i64) -> i64 {
    v >> 16
}

fn shr9(v: i64) -> i64 {
    v >> 9
}

fn build_sws_tables() -> SwsTables {
    // yuv2rgb.c:851-866 + case 32 构造，limited range（fullRange=false）
    let cy: i64 = ((1 << 16) * 255) / 219; // 76309，整数除法
    let mut crv: i64 = 104_597;
    let mut cbu: i64 = 132_201;
    let mut cgu: i64 = -25_675; // -inv_table[2]
    let mut cgv: i64 = -53_279; // -inv_table[3]
    let oy: i64 = 16 << 16;
    let headroom: i64 = 512; // YUVRGB_TABLE_LUMA_HEADROOM
    let table_plane_size: i64 = 1024 + 2 * headroom; // 2048
    let yoffs: i64 = 326 + headroom; // limited range（fullRange 才是 384）

    // yuv2rgb.c 末尾的「scale coefficients by cy」：查表步长本身就是 cy，
    // 色度系数必须先除以 cy 才能当表索引用（漏了这步 chroma 会偏 ±12）
    crv = ((crv << 16) + 0x8000) / cy.max(1);
    cbu = ((cbu << 16) + 0x8000) / cy.max(1);
    cgu = ((cgu << 16) + 0x8000) / cy.max(1);
    cgv = ((cgv << 16) + 0x8000) / cy.max(1);

    // y_table32 构造的标量版（只存 clip 后的 yval，不做 <<rbase 位包装）。
    // C 里三段（r/g/b）各自从同一个 yb0 重填、值只依赖段内局部索引——这里存一份
    // 2048 表，查找时把物理索引换算回段内（g −2048 / b −4096）。
    let mut yb = -(384 << 16) - headroom * cy - oy;
    let mut yval = Vec::with_capacity(table_plane_size as usize);
    for _ in 0..table_plane_size {
        yval.push(((yb + 0x8000) >> 16).clamp(0, 255) as u8);
        yb += cy;
    }

    // fill_table / fill_gv_table 的索引版：table[i] 索引 = yoffs + (clip(i-512)*inc>>16) - (inc>>9)
    let mut rv = Vec::with_capacity(256 + 1024);
    let mut gu = Vec::with_capacity(256 + 1024);
    let mut gv = Vec::with_capacity(256 + 1024);
    let mut bu = Vec::with_capacity(256 + 1024);
    for i in 0..(256 + 2 * headroom) {
        let c = (i - headroom).clamp(0, 255);
        rv.push(yoffs + shr16(c * crv) - shr9(crv));
        gu.push(yoffs + table_plane_size + shr16(c * cgu) - shr9(cgu));
        gv.push(shr16(c * cgv) - shr9(cgv));
        bu.push(yoffs + 2 * table_plane_size + shr16(c * cbu) - shr9(cbu));
    }
    SwsTables { yval, rv, gu, gv, bu }
}

static SWS_TABLES: OnceLock<SwsTables> = OnceLock::new();

#[inline]
fn clamp_u8(v: i64) -> u8 {
    v.clamp(0, 255) as u8
}

/// 单帧 YUV420(+alpha) → 预乘 RGBA 的入口：x86_64 且有 SSE4.1 时走 SIMD，
/// 否则走标量查表。两条路径输出逐字节一致（门禁对拍对两条路都生效）。
fn yuv_to_premul_rgba(
    img: &VpxImage,
    w: usize,
    h: usize,
    alpha: Option<(*mut u8, c_int)>,
) -> Vec<u8> {
    #[cfg(target_arch = "x86_64")]
    {
        // SSE4.1（2008 年后的 x86_64 普遍具备）：查表折叠成同构整数公式后可向量化
        if std::arch::is_x86_feature_detected!("sse4.1") {
            // SAFETY：上面已检测 sse4.1 指令集
            return unsafe { yuv_to_premul_rgba_sse41(img, w, h, alpha) };
        }
    }
    yuv_to_premul_rgba_scalar(img, w, h, alpha)
}

/// 单帧 YUV420(+alpha) → 预乘 RGBA（查表版，与 ffmpeg `-pix_fmt rgba` 逐字节一致）。
///
/// 内层循环的三个等价变换（门禁测试逐帧对拍钉住）：
///   1. chroma 每行只变 2 次（420）→ 行级预计算 r/g/b 的 yval 索引，避免热循环里
///      反复查 rv/gu/gv/bu 四张 i64 表；
///   2. 索引由构造保证在界内（chroma∈[0,255] → 表项余量 ≥±512，见 build_sws_tables
///      的 HEADROOM 论证），热循环用 `get_unchecked` 消 bounds check；
///   3. 预乘统一成 `c*a/255` 单公式：a=255 时无余数恰等于原值，a=0 恰为 0——
///      与三分支版本逐字节等价，热循环零分支。
///
/// SSE4.1 路径：查表 = 同一整数公式的预计算，直接算即逐字节等价（门禁对拍钉住）。
/// 预乘的 `/255` 用精确位技巧 `(x + (x>>8) + 1) >> 8`（x ≤ 255×255 = 65025 全域成立，
/// u16 语义下 t + (t>>8) + 1 ≤ 65280 不回绕）。8 像素/批，尾数走标量。
///
/// # Safety
/// 调用方必须已确认 CPU 支持 sse4.1（`is_x86_feature_detected!`）。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2,sse4.1")]
fn yuv_to_premul_rgba_sse41(
    img: &VpxImage,
    w: usize,
    h: usize,
    alpha: Option<(*mut u8, c_int)>,
) -> Vec<u8> {
    use std::arch::x86_64::*;

    // 与 build_sws_tables 同源的公式常量：cy 整数除法、系数按 cy 重标定。
    // 中间量上界：(|idx|+255)·|cy| ≤ 1550×76309 ≈ 1.18e8，再 + yb0(−6.4e7) 仍在 i32 内。
    let cy: i64 = ((1 << 16) * 255) / 219;
    let yb0 = (-(384i64 << 16) - 512 * cy - (16i64 << 16)) as i32;
    let crv_i = (((104_597i64 << 16) + 0x8000) / cy) as i32;
    let cbu_i = (((132_201i64 << 16) + 0x8000) / cy) as i32;
    let cgu_i = (((-25_675i64 << 16) + 0x8000) / cy) as i32;
    let cgv_i = (((-53_279i64 << 16) + 0x8000) / cy) as i32;

    let y_plane = img.planes[0];
    let u_plane = img.planes[1];
    let v_plane = img.planes[2];
    let (ys, us, vs) =
        (img.stride[0] as usize, img.stride[1] as usize, img.stride[2] as usize);
    let (a_plane, as_stride) = alpha
        .map(|(p, s)| (p, s as usize))
        .unwrap_or((std::ptr::null_mut(), 0));
    let cw = w / 2;
    let mut out = vec![0u8; w * h * 4];
    let out_ptr = out.as_mut_ptr();

    // 行级 chroma 索引（按像素展开；+4 pad 让 4×i32 SIMD 连读不越界）
    let mut ridx = vec![0i32; w + 4];
    let mut gidx = vec![0i32; w + 4];
    let mut bidx = vec![0i32; w + 4];
    let mut y_mir = [0u8; 16]; // Y 的 8 字节镜像（行尾补零，不碰源平面外内存）
    let mut a_mir = [255u8; 16]; // alpha 同款镜像（无 alpha 平面时恒 255）
    let ones16 = _mm_set1_epi16(1);
    let cy4 = _mm_set1_epi32(cy as i32);
    let yb04 = _mm_set1_epi32(yb0);
    let r08 = _mm_set1_epi32(0x8000);
    let a_opaque = _mm_set1_epi8(-1); // 0xFF = 255（u8 语义）

    for row in 0..h {
        let y_row = unsafe { std::slice::from_raw_parts(y_plane.add(row * ys), w) };
        let a_row: &[u8] = if a_plane.is_null() {
            <&[u8]>::default()
        } else {
            unsafe { std::slice::from_raw_parts(a_plane.add(row * as_stride), w) }
        };
        let u_row = unsafe { std::slice::from_raw_parts(u_plane.add((row / 2) * us), cw) };
        let v_row = unsafe { std::slice::from_raw_parts(v_plane.add((row / 2) * vs), cw) };
        // 行级索引：与标量表同构（chroma × 重标定系数 >>16，减 (系数>>9)，
        // 段基点/段偏移已折进常数 838 与 g/b 的 −2048/−4096）
        for c in 0..cw {
            let u = u_row[c] as i64;
            let v = v_row[c] as i64;
            let r = 838 + shr16(v * crv_i as i64) - shr9(crv_i as i64);
            let g = 838 + 2048 + shr16(u * cgu_i as i64) - shr9(cgu_i as i64)
                + shr16(v * cgv_i as i64)
                - shr9(cgv_i as i64)
                - 2048;
            let b = 838 + 4096 + shr16(u * cbu_i as i64) - shr9(cbu_i as i64) - 4096;
            ridx[2 * c] = r as i32;
            ridx[2 * c + 1] = r as i32;
            gidx[2 * c] = g as i32;
            gidx[2 * c + 1] = g as i32;
            bidx[2 * c] = b as i32;
            bidx[2 * c + 1] = b as i32;
        }
        let out_row = unsafe { out_ptr.add(row * w * 4) };
        let full = w - (w % 8);
        for col in (0..full).step_by(8) {
            // SAFETY：sse4.1 已运行时检测；镜像/pad 缓冲与索引数组的界内性见上注释
            unsafe {
            // Y 镜像加载（8 字节，行内必在界内；补零填满 16B 缓冲防越界读）
            y_mir[..8].copy_from_slice(&y_row[col..col + 8]);
            let y8 = _mm_loadu_si128(y_mir.as_ptr().cast());
            let a8 = if a_row.is_empty() {
                a_opaque
            } else {
                // alpha 只拷 8 字节进镜像再加载——直接 loadu 会读 16B，行尾越界
                a_mir[..8].copy_from_slice(&a_row[col..col + 8]);
                _mm_loadu_si128(a_mir.as_ptr().cast())
            };
            // 两个 4 像素组：Y 展开 u8→i32，加行级索引，过 swscale 同构公式
            let y4a = _mm_cvtepu8_epi32(y8);
            let y4b = _mm_cvtepu8_epi32(_mm_bsrli_si128(y8, 4));
            let ia = _mm_loadu_si128(ridx.as_ptr().add(col).cast());
            let ib = _mm_loadu_si128(ridx.as_ptr().add(col + 4).cast());
            let ra = _mm_srai_epi32(
                _mm_add_epi32(_mm_add_epi32(_mm_mullo_epi32(_mm_add_epi32(ia, y4a), cy4), yb04), r08),
                16,
            );
            let rb = _mm_srai_epi32(
                _mm_add_epi32(_mm_add_epi32(_mm_mullo_epi32(_mm_add_epi32(ib, y4b), cy4), yb04), r08),
                16,
            );
            let ga = _mm_srai_epi32(
                _mm_add_epi32(
                    _mm_add_epi32(_mm_mullo_epi32(_mm_add_epi32(_mm_loadu_si128(gidx.as_ptr().add(col).cast()), y4a), cy4), yb04),
                    r08,
                ),
                16,
            );
            let gb = _mm_srai_epi32(
                _mm_add_epi32(
                    _mm_add_epi32(_mm_mullo_epi32(_mm_add_epi32(_mm_loadu_si128(gidx.as_ptr().add(col + 4).cast()), y4b), cy4), yb04),
                    r08,
                ),
                16,
            );
            let ba_ = _mm_srai_epi32(
                _mm_add_epi32(
                    _mm_add_epi32(_mm_mullo_epi32(_mm_add_epi32(_mm_loadu_si128(bidx.as_ptr().add(col).cast()), y4a), cy4), yb04),
                    r08,
                ),
                16,
            );
            let bb = _mm_srai_epi32(
                _mm_add_epi32(
                    _mm_add_epi32(_mm_mullo_epi32(_mm_add_epi32(_mm_loadu_si128(bidx.as_ptr().add(col + 4).cast()), y4b), cy4), yb04),
                    r08,
                ),
                16,
            );
            // i32 → u16（packus 只饱和到 65535！）→ **再 min 255**（标量路径查表天然
            // [0,255]，SIMD 公式可能算出 260 这类值，预乘前必须裁剪——实测踩过）；
            // 预乘 16 位精确 /255；→ u8
            let cap = _mm_set1_epi16(255);
            let r16 = _mm_min_epi16(_mm_packus_epi32(ra, rb), cap);
            let g16 = _mm_min_epi16(_mm_packus_epi32(ga, gb), cap);
            let b16 = _mm_min_epi16(_mm_packus_epi32(ba_, bb), cap);
            let a16 = _mm_unpacklo_epi8(a8, _mm_setzero_si128());
            let rp = premul16(r16, a16, ones16);
            let gp = premul16(g16, a16, ones16);
            let bp = premul16(b16, a16, ones16);
            let r8b = _mm_packus_epi16(rp, rp);
            let g8b = _mm_packus_epi16(gp, gp);
            let b8b = _mm_packus_epi16(bp, bp);
            let a8b = _mm_packus_epi16(a16, a16);
            // 交错成 RGBA：u16 语义 (g<<8|r) 与 (a<<8|b) 交错 → 字节序 r,g,b,a
            let rg = _mm_unpacklo_epi8(r8b, g8b);
            let ba = _mm_unpacklo_epi8(b8b, a8b);
            _mm_storeu_si128(out_row.add(col * 4).cast(), _mm_unpacklo_epi16(rg, ba));
            _mm_storeu_si128(out_row.add(col * 4 + 16).cast(), _mm_unpackhi_epi16(rg, ba));
            }
        }
        // 尾数（w % 8 个像素）标量：公式与 SIMD 完全同构
        for col in full..w {
            let y = y_row[col] as i64;
            let r = clamp_u8((yb0 as i64 + (ridx[col] as i64 + y) * cy + 0x8000) >> 16);
            let g = clamp_u8((yb0 as i64 + (gidx[col] as i64 + y) * cy + 0x8000) >> 16);
            let b = clamp_u8((yb0 as i64 + (bidx[col] as i64 + y) * cy + 0x8000) >> 16);
            let a = a_row.get(col).copied().unwrap_or(255);
            let a32 = a as u32;
            let base = col * 4;
            // SAFETY：col < w，out_row 指向本行首、行长 w*4 字节
            unsafe {
                *out_row.add(base) = ((r as u32 * a32) / 255) as u8;
                *out_row.add(base + 1) = ((g as u32 * a32) / 255) as u8;
                *out_row.add(base + 2) = ((b as u32 * a32) / 255) as u8;
                *out_row.add(base + 3) = a;
            }
        }
    }
    out
}

/// 预乘 16 位通道：`c·a/255` 的精确整数 SIMD 版（u16 语义）。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2,sse4.1")]
fn premul16(c: std::arch::x86_64::__m128i, a: std::arch::x86_64::__m128i, ones: std::arch::x86_64::__m128i) -> std::arch::x86_64::__m128i {
    use std::arch::x86_64::*;
    let t = _mm_mullo_epi16(c, a);
    let x8 = _mm_srli_epi16(t, 8);
    _mm_srli_epi16(_mm_add_epi16(_mm_add_epi16(t, x8), ones), 8)
}

/// 标量版（非 x86_64 / 老机器回落；实现见下方同名注释的等价性论证）。
fn yuv_to_premul_rgba_scalar(
    img: &VpxImage,
    w: usize,
    h: usize,
    alpha: Option<(*mut u8, c_int)>,
) -> Vec<u8> {
    let t = SWS_TABLES.get_or_init(build_sws_tables);
    let y_plane = img.planes[0];
    let u_plane = img.planes[1];
    let v_plane = img.planes[2];
    let (ys, us, vs) =
        (img.stride[0] as usize, img.stride[1] as usize, img.stride[2] as usize);
    let (a_plane, as_stride) = alpha
        .map(|(p, s)| (p, s as usize))
        .unwrap_or((std::ptr::null_mut(), 0));
    let cw = w / 2;
    let mut out = vec![0u8; w * h * 4];
    // 行级 chroma 索引缓冲（复用避免每帧分配）
    let mut r_idx = vec![0i64; cw.max(1)];
    let mut g_idx = vec![0i64; cw.max(1)];
    let mut b_idx = vec![0i64; cw.max(1)];
    for row in 0..h {
        let y_row = unsafe { std::slice::from_raw_parts(y_plane.add(row * ys), w) };
        let a_row: &[u8] = if a_plane.is_null() {
            <&[u8]>::default()
        } else {
            unsafe { std::slice::from_raw_parts(a_plane.add(row * as_stride), w) }
        };
        let uv_row = row / 2;
        let u_row = unsafe { std::slice::from_raw_parts(u_plane.add(uv_row * us), cw) };
        let v_row = unsafe { std::slice::from_raw_parts(v_plane.add(uv_row * vs), cw) };
        for c in 0..cw {
            // rv/gu/gv/bu 按「chroma + 512（HEADROOM）」索引，见 build_sws_tables
            let u = u_row[c] as i64 + 512;
            let v = v_row[c] as i64 + 512;
            r_idx[c] = t.rv[v as usize];
            g_idx[c] = t.gu[u as usize] + t.gv[v as usize] - 2048;
            b_idx[c] = t.bu[u as usize] - 4096;
        }
        let out_row = &mut out[row * w * 4..(row + 1) * w * 4];
        for col in 0..w {
            let c = col / 2;
            let y = y_row[col] as i64;
            // SAFETY：Y/U/V ∈ [0,255]（libvpx 出帧保证），build_sws_tables 的
            // HEADROOM 论证保证这些合成索引落在 yval 的 2048 项内
            let r = unsafe { *t.yval.get_unchecked((r_idx[c] + y) as usize) };
            let g = unsafe { *t.yval.get_unchecked((g_idx[c] + y) as usize) };
            let b = unsafe { *t.yval.get_unchecked((b_idx[c] + y) as usize) };
            let a = if a_row.is_empty() { 255 } else { a_row[col] };
            let base = col * 4;
            let a32 = a as u32;
            out_row[base] = ((r as u32 * a32) / 255) as u8;
            out_row[base + 1] = ((g as u32 * a32) / 255) as u8;
            out_row[base + 2] = ((b as u32 * a32) / 255) as u8;
            out_row[base + 3] = a;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::ClipDecoder as _;

    fn asset_webm(name: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../assets/webm")
            .join(name)
    }

    #[test]
    fn vpx_能解出带_alpha_的帧_尺寸与透明度正确() {
        let path = asset_webm("wave.webm");
        if !path.exists() {
            eprintln!("[skip] assets/webm/wave.webm 不存在");
            return;
        }
        let mut d = VpxWebmDecoder::open(&path).expect("vpx 解码器应能打开");
        let f = d.next_frame().unwrap().expect("应有首帧");
        assert_eq!((f.width, f.height), (640, 360));
        assert_eq!(f.rgba.len(), 640 * 360 * 4);
        // 画布角落全透明、人物区域有不透明像素
        assert_eq!(f.rgba[3], 0, "角落应全透明");
        let has_opaque = f.rgba.as_chunks::<4>().0.iter().any(|c| c[3] > 200);
        assert!(has_opaque, "画面里应有不透明人物像素");
    }

    #[test]
    #[ignore = "速度基准：与其它测试并行抢核时抖动大（隔离 4-5ms、并发可到 30ms+），\
               verify 里跑必挂——正确性由门禁对拍钉住，性能用 ZCODE_PET_TRACE 的\
               「vpx 拆分」打点实机测。手动：cargo test -p zcode-pet --release --bins -- --ignored"]
    fn vpx_解码速度_单帧在预算内() {
        let path = asset_webm("wave.webm");
        if !path.exists() {
            eprintln!("[skip]");
            return;
        }
        let mut d = VpxWebmDecoder::open(&path).unwrap();
        let t0 = std::time::Instant::now();
        let mut n = 0;
        while let Ok(Some(_)) = d.next_frame() {
            n += 1;
            if n >= 30 {
                break;
            }
        }
        let per_frame = t0.elapsed().as_millis() as f64 / n.max(1) as f64;
        eprintln!("[perf] vpx 解码 {per_frame:.2}ms/帧（{n} 帧）");
        // 隔离态基线 ~4ms/帧（libvpx 1.4 + 查表转换 ~2.6，拆分见 trace 打点）；
        // 素材帧预算 33ms@30fps，余量 8 倍
        assert!(per_frame < 30.0, "vpx 解码 {per_frame:.2}ms/帧 超预算");
    }
}

#[cfg(test)]
mod simd_equivalence {
    use super::*;

    fn make_img(w: usize, h: usize) -> (VpxImage, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
        let cw = w / 2;
        let mut y = Vec::with_capacity(w * h);
        let mut u = Vec::with_capacity(cw * h);
        let mut v = Vec::with_capacity(cw * h);
        let mut a = Vec::with_capacity(w * h);
        for row in 0..h {
            for col in 0..w {
                y.push(((row * 13 + col * 7) % 256) as u8);
                a.push(((row * 29 + col * 11) % 256) as u8);
            }
        }
        for row in 0..h / 2 {
            for col in 0..cw {
                u.push(((row * 5 + col * 3) % 256) as u8);
                v.push(((row * 17 + col * 23) % 256) as u8);
            }
        }
        let img = VpxImage {
            fmt: 0x102,
            cs: 2,
            range: 0,
            w: w as u32,
            h: h as u32,
            bit_depth: 8,
            d_w: w as u32,
            d_h: h as u32,
            r_w: w as u32,
            r_h: h as u32,
            x_chroma_shift: 1,
            y_chroma_shift: 1,
            planes: [y.as_ptr() as *mut u8, u.as_ptr() as *mut u8, v.as_ptr() as *mut u8, a.as_ptr() as *mut u8],
            stride: [w as i32, cw as i32, cw as i32, w as i32],
            bps: 8,
            user_priv: std::ptr::null_mut(),
            img_data: std::ptr::null_mut(),
            img_data_owner: 0,
            self_allocd: 0,
            fb_priv: std::ptr::null_mut(),
        };
        (img, y, u, v, a)
    }

    #[test]
    fn simd与标量_640x360_合成全域逐字节一致() {
        let (img, _y, _u, _v, _a) = make_img(640, 360);
        let alpha = Some((img.planes[3], img.stride[3]));
        let s = yuv_to_premul_rgba_scalar(&img, 640, 360, alpha);
        let d = unsafe { yuv_to_premul_rgba_sse41(&img, 640, 360, alpha) };
        // SIMD 与标量必须逐字节一致：合成 640×360 全域 YUV 采样，覆盖全部批位置
        // 与饱和边界（真实素材的 RGB 差 255 回归就是这条测试的位置信息抓出来的）
        let diffs = s.iter().zip(d.iter()).filter(|(a,b)| a!=b).count();
        eprintln!("[debug] 总差异字节 {diffs}/{}", s.len());
        assert_eq!(diffs, 0);
    }
}
