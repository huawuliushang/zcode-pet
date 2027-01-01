//! 组装 zcode-pet 为**自包含**的 ZCode 插件目录（原 scripts/build-plugin.mjs）。
//!
//! 为什么需要这一步：ZCode 插件市场安装时会把插件目录复制进自己的版本缓存目录，
//! 插件必须自包含、不依赖源码目录里的 node_modules / lib。
//!
//! Rust 化后的插件布局（约 30MB，此前 Electron 版约 380MB）：
//!   .zcode-plugin/plugin.json     插件清单（commands/hooks 入口声明）
//!   commands/pet.md               /pet 斜命令说明
//!   hooks/hooks.json              七个事件 → `${ZCODE_PLUGIN_ROOT}\zcode-pet-hook.exe`
//!   zcode-pet.exe                 Rust 主程序（GUI 桌宠；带 `hook` 子命令备用；内嵌字体/图标）
//!   zcode-pet-hook.exe            低延迟 hook 入口（~4ms；主 exe 启动要 ~80ms，不能上关键路径）
//!   zcode-pet-launcher.exe        桌面快捷方式的稳定启动器（极小 GUI exe，解析最新版本并独立拉起）
//!   assets/config.default.jsonc   默认配置（唯一默认值来源）
//!   assets/webm/                  动画素材（原 webm，15.77MB）
//!   assets/ffmpeg/                随包最小 ffmpeg.exe（3.61MB，FFmpeg 9.1，含 LGPL 许可文本）
//!   assets/logo-glm.png           设置页品牌头像 + 托盘图标（运行期按 assets/ 路径读，必须随包）
//!   assets/icon.ico               桌面快捷方式图标（创建快捷方式时复制到 userData 稳定路径）
//!   LICENSE                       项目 MIT 许可（分发副本必须随包）
//!   THIRD_PARTY_NOTICES.md        第三方组件声明（libvpx BSD-3 / FFmpeg LGPL 等）
//!
//! 不再打包：Electron runtime（~350MB）、app/lib、notify 脚本、
//! 上首软糖体.ttf（已 `include_bytes!` 进 exe；仓库里仍保留原文件供构建/换字体）。
//!
//! 用法（自动先构建 release，再组装）：
//!   cargo xtask build-plugin                 # 输出到 ../plugins/zcode-pet
//!   cargo xtask build-plugin <输出父目录>     # 自定义

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::{build, util};

pub fn run(out_parent_arg: Option<&str>) -> i32 {
    // 原版 `npm run build:plugin` = build-rust && build-plugin，构建+组装是一体的；
    // 0.3.2 去 Node 化时曾拆成「只组装、缺产物直接拒」，结果 CI 首跑就栽在
    // 「runner 上没有 release 产物」（本地有缓存从来没暴露）——恢复自动先构建，
    // 下面的缺产物检查降级为保险丝。
    let code = build::build(&[]);
    if code != 0 {
        return code;
    }
    let root = util::root();
    let src_plugin = root.join("plugin");
    let out_parent = match out_parent_arg {
        Some(p) => PathBuf::from(p),
        None => match root.parent() {
            Some(p) => p.join("plugins"),
            None => {
                eprintln!("[build-plugin] 定位不到仓库上级目录，请显式给输出父目录参数");
                return 1;
            }
        },
    };
    let out = out_parent.join("zcode-pet");
    let exe_src = root
        .join("rust")
        .join("target")
        .join("release")
        .join(util::bin_name("zcode-pet"));
    let hook_exe_src = root
        .join("rust")
        .join("target")
        .join("release")
        .join(util::bin_name("zcode-pet-hook"));
    let launcher_exe_src = root
        .join("rust")
        .join("target")
        .join("release")
        .join(util::bin_name("zcode-pet-launcher"));

    // ---------- 前置检查：缺什么就直说，别产出一个半残插件 ----------

    if !exe_src.is_file() {
        eprintln!("[build-plugin] 自动构建后仍找不到 rust/target/release/zcode-pet.exe（构建步骤出错？）");
        return 1;
    }
    if !hook_exe_src.is_file() {
        eprintln!("[build-plugin] 自动构建后仍找不到 rust/target/release/zcode-pet-hook.exe（构建步骤出错？）");
        return 1;
    }
    if !launcher_exe_src.is_file() {
        eprintln!("[build-plugin] 自动构建后仍找不到 rust/target/release/zcode-pet-launcher.exe（构建步骤出错？）");
        return 1;
    }
    if !root.join("assets").join("icon.ico").is_file() {
        eprintln!("[build-plugin] 找不到 assets/icon.ico（桌面快捷方式图标）");
        return 1;
    }
    if !root.join("assets").join("config.default.jsonc").is_file() {
        eprintln!("[build-plugin] 找不到 assets/config.default.jsonc");
        return 1;
    }
    let webm_count = std::fs::read_dir(root.join("assets").join("webm"))
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".webm"))
                .count()
        })
        .unwrap_or(0);
    if webm_count == 0 {
        eprintln!("[build-plugin] 找不到 assets/webm 素材（先跑 cargo xtask port-glm，见 README）");
        return 1;
    }
    if !root.join("assets").join("ffmpeg").join("ffmpeg.exe").is_file() {
        eprintln!("[build-plugin] 找不到随包 assets/ffmpeg/ffmpeg.exe（见 assets/ffmpeg/README.md）");
        return 1;
    }
    if !root.join("assets").join("logo-glm.png").is_file() {
        eprintln!("[build-plugin] 找不到 assets/logo-glm.png（设置页头像与托盘图标；先跑 cargo xtask port-glm）");
        return 1;
    }
    let hooks_src = src_plugin.join("hooks").join("hooks.json");
    if !hooks_src.is_file() {
        eprintln!("[build-plugin] 找不到 plugin/hooks/hooks.json");
        return 1;
    }
    let hooks_text = std::fs::read_to_string(&hooks_src).unwrap_or_default();
    if !hooks_text.contains("zcode-pet-hook.exe") {
        eprintln!("[build-plugin] plugin/hooks/hooks.json 未指向 zcode-pet-hook.exe（低延迟 hook 入口）");
        return 1;
    }

    // ---------- 清理输出目录 ----------

    if let Err(e) = std::fs::create_dir_all(&out_parent) {
        eprintln!("[build-plugin] 建不了输出父目录 {}：{e}", out_parent.display());
        return 1;
    }
    if let Err(e) = std::fs::remove_dir_all(&out)
        && e.kind() != ErrorKind::NotFound
    {
        eprintln!("[build-plugin] 清理旧输出目录失败（可能有文件被占用）：{e}");
        return 1;
    }
    if let Err(e) = std::fs::create_dir_all(&out) {
        eprintln!("[build-plugin] 建不了输出目录 {}：{e}", out.display());
        return 1;
    }

    // ---------- 静态插件文件（清单 / 命令 / hooks） ----------

    if let Err(e) = copy_tree(&src_plugin.join(".zcode-plugin"), &out.join(".zcode-plugin")) {
        eprintln!("[build-plugin] 拷贝 .zcode-plugin 失败：{e}");
        return 1;
    }
    if let Err(e) = copy_tree(&src_plugin.join("commands"), &out.join("commands")) {
        eprintln!("[build-plugin] 拷贝 commands 失败：{e}");
        return 1;
    }
    if let Err(e) = std::fs::create_dir_all(out.join("hooks")) {
        eprintln!("[build-plugin] 建不了 hooks 目录：{e}");
        return 1;
    }
    if let Err(e) = std::fs::copy(&hooks_src, out.join("hooks").join("hooks.json")) {
        eprintln!("[build-plugin] 拷贝 hooks.json 失败：{e}");
        return 1;
    }

    // ---------- 许可文本（MIT + 第三方声明，分发副本必须随包保留） ----------

    for name in ["LICENSE", "THIRD_PARTY_NOTICES.md"] {
        let src = root.join(name);
        if !src.is_file() {
            eprintln!("[build-plugin] 找不到 {name}（许可文本必须随包分发）");
            return 1;
        }
        if let Err(e) = std::fs::copy(&src, out.join(name)) {
            eprintln!("[build-plugin] 拷贝 {name} 失败：{e}");
            return 1;
        }
    }

    // ---------- 主程序 + 低延迟 hook 入口 ----------

    for (src, dst_name) in [
        (exe_src, util::bin_name("zcode-pet")),
        (hook_exe_src, util::bin_name("zcode-pet-hook")),
        (launcher_exe_src, util::bin_name("zcode-pet-launcher")),
    ] {
        if let Err(e) = std::fs::copy(&src, out.join(&dst_name)) {
            eprintln!("[build-plugin] 拷贝 {} 失败：{e}", dst_name);
            return 1;
        }
    }

    // ---------- 随包素材（只拷运行期真正读的） ----------

    let assets = out.join("assets");
    // 原脚本是先 mkdir assets 再拷两个单文件；copy_tree 只兜目录项，单文件拷贝得自己建父目录
    if let Err(e) = std::fs::create_dir_all(&assets) {
        eprintln!("[build-plugin] 建不了 assets 目录：{e}");
        return 1;
    }
    for (src, dst) in [
        (root.join("assets").join("config.default.jsonc"), assets.join("config.default.jsonc")),
        (root.join("assets").join("logo-glm.png"), assets.join("logo-glm.png")),
        (root.join("assets").join("icon.ico"), assets.join("icon.ico")),
        (root.join("assets").join("webm"), assets.join("webm")),
        (root.join("assets").join("ffmpeg"), assets.join("ffmpeg")),
        // 台词语音包（预合成随仓库提交；缺包时硬失败——语音功能开着会整包静音，不能悄悄少发）
        (root.join("assets").join("voice"), assets.join("voice")),
    ] {
        let r = if src.is_dir() { copy_tree(&src, &dst) } else { std::fs::copy(&src, &dst).map(|_| ()) };
        if let Err(e) = r {
            eprintln!("[build-plugin] 拷贝素材 {} 失败：{e}", src.display());
            return 1;
        }
    }

    let total = util::dir_size(&out);
    println!("[build-plugin] 已组装：{}", out.display());
    println!(
        "[build-plugin] 总计 {}（zcode-pet.exe + zcode-pet-hook.exe + zcode-pet-launcher.exe + assets + 插件清单）",
        util::mb(total)
    );
    0
}

/// 递归拷目录（cpSync recursive 的替代）。fs::copy 保留文件内容与基本属性，够用。
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let dst = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &dst)?;
        } else {
            std::fs::copy(entry.path(), dst)?;
        }
    }
    Ok(())
}
