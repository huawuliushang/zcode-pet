//! GLM 女仆角色的素材转码工具（2026-10-22 建，10-23 随角色转正入库）：把素材源
//! 发行包里的 glm 角色动画转码成 zcode-pet 的素材规格。**克隆后必须先跑一次本命令**，
//! 否则代码引用的 24 个英文名动画全部缺失（check-assets 会拦住）。
//!
//! 背景（为什么这么做）：
//! - zcode-pet 的播放几何硬编码在 rust/crates/core/src/constants.rs（640×360 画布、
//!   脚底 FEET_Y=330），所以换角色的最省事路径是把外部素材「转码对齐」到同一几何，
//!   而不是改窗口/命中区代码。
//! - 素材源包的 GLM 素材是 576×624、30fps 的 VP9-alpha webm（alpha 在 WebM
//!   BlockAdditional 附加流里），其校准脚底线在 y=595。缩放系数取 346/624≈0.5545 后，
//!   595×0.5545≈329.9≈FEET_Y=330，与鱼素材脚底对齐。
//! - VP9 的 alpha 必须用 libvpx-vp9 解码才能拿到（ffmpeg 原生 vp9 解码器不带 alpha），
//!   编码侧同样必须 libvpx-vp9 + format=yuva420p，否则透明通道丢失/变黑底。
//!
//! 素材为作者基于上游原型多轮深度修改的衍生内容，由作者自行维护。
//!
//! 用法（在 rust/ 目录下跑）：cargo xtask port-glm <素材源发行包路径>
//!       路径给到发行包解压后的任意一层（仓库根 / builds/<版本> / assets）都能认。
//! 依赖：ffmpeg 在 PATH（或本机常见安装位置）。下载：https://ffmpeg.org

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::util;

/// 源动作 → zcode-pet/assets/webm/ 下的输出文件名（不含扩展名）。
/// 第一个元素是素材源包 pet-characters/glm/（或 interaction-samples/glm/）下的目录名，
/// 第二个是输出名；二者相同就重复写一遍（原 JS 的 string|pair 混合数组拍平成统一元组）。
const SOURCES: [(&str, &str); 24] = [
    // —— pet-characters：18 个基础/情绪动作 ——
    ("idle", "idle"),
    ("working", "working"),
    ("reviewing", "reviewing"),
    ("waiting", "waiting"),
    ("fail", "fail"),
    ("jump", "jump"),
    ("wave", "wave"),
    ("look", "look"),
    ("move-left", "move-left"),
    ("move-right", "move-right"),
    ("emotion-angry", "emotion-angry"),
    ("emotion-cheerful", "emotion-cheerful"),
    ("emotion-confused", "emotion-confused"),
    ("emotion-exasperated", "emotion-exasperated"),
    ("emotion-frightened", "emotion-frightened"),
    ("emotion-serious", "emotion-serious"),
    ("emotion-shy", "emotion-shy"),
    ("emotion-starry", "emotion-starry"),
    // —— interaction-samples：目录带日期后缀，单独映射 ——
    ("sleep-enter-approved-e1-20261020", "sleep-enter"),
    ("sleep-loop-approved-e1-20261020", "sleep-loop"),
    ("wake-approved-e1-20261020", "wake"),
    ("land-recover-approved-e1-20261020", "land-recover"),
    ("throw-start-approved-e1-20261020", "throw-start"),
    ("throw-loop-approved-e1-20261020", "throw-loop"),
];

/// 576×624 → 640×360：先把画布等比缩到高 346（宽 320，双数满足 yuva420p），
/// 让脚底线 595 落到 ≈329.9，再居中 pad 到 640×360。
/// pad 必须显式给 black@0：默认的 black 是不透明的，会把边框区域 alpha 填成 255（黑框）。
const VF: &str = "scale=320:346:flags=bicubic,pad=640:360:160:0:black@0,format=yuva420p";

/// 把调用方给的路径归一到发行包的 assets 层：候选 root 本身、root/assets，
/// 以及 root 是 builds 目录时挑版本号最新的一层（上游升级不再钉死版本号）。
fn resolve_source_assets(input: Option<&str>) -> Result<PathBuf, String> {
    let Some(input) = input else {
        return Err(
            "请把素材源发行包解压后的路径作为参数传入（仓库根 / builds/<版本> / assets 均可）".to_string(),
        );
    };
    let roots: Vec<PathBuf> = vec![PathBuf::from(input)];
    for r in roots {
        for dir in [r.clone(), r.join("assets")] {
            if dir.join("pet-characters").join("glm").is_dir() {
                return Ok(dir);
            }
        }
        let mut versions: Vec<String> = if r.is_dir() {
            std::fs::read_dir(&r)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .filter(|n| n.starts_with('v') && n.as_bytes().get(1).is_some_and(|b| b.is_ascii_digit()))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        versions.sort();
        if let Some(last) = versions.last() {
            let assets = r.join(last).join("assets");
            if assets.join("pet-characters").join("glm").is_dir() {
                return Ok(assets);
            }
        }
    }
    Err(format!(
        "在「{input}」下找不到 pet-characters/glm——请传入发行包解压后的路径（仓库根 / builds/<版本> / assets 均可）"
    ))
}

/// 找 ffmpeg：先 PATH，再本机常见安装位置。原 JS 对含空格路径要走 shell 加引号，
/// Rust Command 原生处理参数，不再需要 shell:true。
fn find_ffmpeg() -> Result<String, String> {
    let ff = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    if Command::new(ff).arg("-version").output().is_ok_and(|o| o.status.success()) {
        return Ok(ff.to_string());
    }
    for dir in ["D:\\Program Files\\ffmpeg\\bin", "C:\\ffmpeg\\bin"] {
        let candidate = Path::new(dir).join(ff);
        if Command::new(&candidate).arg("-version").output().is_ok_and(|o| o.status.success()) {
            return Ok(candidate.display().to_string());
        }
    }
    Err("找不到 ffmpeg——请安装并加入 PATH（https://ffmpeg.org）".to_string())
}

/// 跑一次 ffmpeg 转码；返回裁剪过尾随空白的 stderr（失败信息用）。
fn run_ffmpeg(ffmpeg: &str, args: &[&str]) -> Result<(), String> {
    match Command::new(ffmpeg).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).output() {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => {
            let code = o.status.code().map(|c| c.to_string()).unwrap_or_else(|| "signal".into());
            Err(format!("ffmpeg 退出 {code} {}", String::from_utf8_lossy(&o.stderr).trim()))
        }
        Err(e) => Err(e.to_string()),
    }
}

pub fn run(input: Option<&str>) -> i32 {
    let ffmpeg = match find_ffmpeg() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("[port-glm] {e}");
            return 1;
        }
    };
    let root = util::root();
    let source_assets = match resolve_source_assets(input) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[port-glm] {e}");
            return 1;
        }
    };
    let out_dir = root.join("assets").join("webm");
    let _ = std::fs::create_dir_all(&out_dir);

    let mut ok = 0usize;
    let mut failed: Vec<String> = Vec::new();
    for (dir, name) in SOURCES {
        let src = source_assets.join("pet-characters").join("glm").join(dir).join("motion.webm");
        let alt = source_assets.join("interaction-samples").join("glm").join(dir).join("motion.webm");
        let input_path = if src.is_file() { src } else { alt };
        if !input_path.is_file() {
            failed.push(format!("{dir}: 源文件缺失"));
            continue;
        }
        let dst = out_dir.join(format!("{name}.webm"));
        let input_str = input_path.to_string_lossy().into_owned();
        let dst_str = dst.to_string_lossy().into_owned();
        let args = [
            "-v",
            "error",
            "-y",
            // 解码强制 libvpx-vp9：VP9 alpha 走 BlockAdditional 附加流，原生解码器拿不到。
            "-c:v",
            "libvpx-vp9",
            "-i",
            &input_str,
            "-vf",
            VF,
            "-c:v",
            "libvpx-vp9",
            "-b:v",
            "0",
            "-crf",
            "40",
            "-row-mt",
            "1",
            "-an",
            &dst_str,
        ];
        match run_ffmpeg(&ffmpeg, &args) {
            Ok(()) => {
                ok += 1;
                println!("✓ {dir} → assets/webm/{name}.webm");
            }
            Err(detail) => failed.push(format!("{dir}: {detail}")),
        }
    }

    // 托盘/exe 图标：Q 版大头像——从刚转码好的 assets/webm/idle.webm 抽首帧，
    // 裁头部方框缩到 256px（托盘与设置页共用，Windows 彩色小图标的尺寸上限）。
    // 弃用「group-thumbnails 裁方」旧方案的原因：立绘是长条全身图，裁方后只剩躯干中段，
    // 缩到 16px 认不出是人；Q 版帧脸大居中，小尺寸下依然可辨。解码必须显式 -c:v libvpx-vp9
    // （原生 vp9 解码器不带 alpha，背景会被烤成实色）。idle.webm 缺失（上游动画失败）时
    // 回落旧缩略图方案；两者皆缺只警告不 fail——动画才是硬依赖，图标有内置占位。
    let thumb = source_assets.join("group-thumbnails").join("glm.png");
    let idle_webm = out_dir.join("idle.webm");
    let logo_dst = root.join("assets").join("logo-glm.png");
    // 取景按 idle.webm 的 640×360 画布钉死（先 scale 归一化再 crop，上游改分辨率也不跑偏）：
    // 方框 224px、左上角 (213,46)——双耳完整入框、下巴到腰腹收底，即设置页/托盘看到的构图。
    let logo_dst_str = logo_dst.to_string_lossy().into_owned();
    if idle_webm.is_file() {
        let idle_str = idle_webm.to_string_lossy().into_owned();
        let args = [
            "-v",
            "error",
            "-y",
            "-c:v",
            "libvpx-vp9",
            "-i",
            &idle_str,
            "-frames:v",
            "1",
            "-vf",
            "scale=640:360,crop=224:224:213:46,scale=256:256:flags=lanczos",
            &logo_dst_str,
        ];
        match run_ffmpeg(&ffmpeg, &args) {
            Ok(()) => println!("✓ assets/webm/idle.webm 首帧（Q 版大头像） → assets/logo-glm.png"),
            Err(detail) => println!("✗ 图标生成失败（跳过，托盘用占位图标）：{detail}"),
        }
    } else if thumb.is_file() {
        let thumb_str = thumb.to_string_lossy().into_owned();
        let args = [
            "-v",
            "error",
            "-y",
            "-i",
            &thumb_str,
            "-vf",
            "scale=256:256:force_original_aspect_ratio=increase,crop=256:256",
            &logo_dst_str,
        ];
        match run_ffmpeg(&ffmpeg, &args) {
            Ok(()) => println!("✓ group-thumbnails/glm.png（回落：全身立绘裁方） → assets/logo-glm.png"),
            Err(detail) => println!("✗ 图标生成失败（跳过，托盘用占位图标）：{detail}"),
        }
    } else {
        println!("⚠ 缺 assets/webm/idle.webm 与 group-thumbnails/glm.png，跳过图标生成（托盘用占位图标）");
    }

    println!("\n完成 {ok}/{}", SOURCES.len());
    if !failed.is_empty() {
        for f in &failed {
            eprintln!("✗ {f}");
        }
        return 1;
    }
    0
}
