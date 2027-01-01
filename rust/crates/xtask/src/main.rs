//! zcode-pet 开发/打包编排的总入口（`cargo xtask <子命令>`，在 rust/ 目录下跑）。
//!
//! 为什么是 xtask：0.3.x 运行时早已是零依赖纯 Rust，但编排（构建/打包/装 hook/清缓存/
//! 素材转码/性能采样）一直是 9 个 Node 脚本——结果编译桌宠还得先装 Node ≥ 22.12。
//! 2026-12 去 Node 化时整体搬进这个 crate：开发环境收敛到只剩 Rust 工具链本身
//! （本来就是构建的硬前提）。风格对齐 hook crate：不引 clap/anyhow，手写参数解析，
//! 错误走 eprintln + 退出码。
//!
//! 子命令 ↔ 原 npm scripts（逐脚本迁移口径见各模块头注释，领域坑原样保留）：
//!   build        ← build:rust    构建 release 主程序 + hook exe
//!   start        ← start         构建 + 直接运行桌宠
//!   verify       ← verify        素材校验 + cargo test + clippy
//!   check-assets ← check:assets  素材名静态核对
//!   build-plugin ← build:plugin  组装自包含插件目录
//!   install      ← install:zcode 写/卸全局 hooks（--uninstall；uninstall 是别名）
//!   clean-cache  ← clean:cache   清插件版本缓存（--all / --dry-run）
//!   port-glm     ← port:glm      GLM 素材转码
//!   perf         ← perf-sample.mjs  CPU/内存采样

mod build;
mod build_plugin;
mod check_assets;
mod clean_cache;
mod install;
mod perf;
mod port_glm;
mod release_notes;
mod util;
mod verify;
mod voice_pack;

fn print_help() {
    println!(
        "用法：cargo xtask <子命令> [参数…]（在 rust/ 目录下执行）\n\
         \n\
         子命令：\n\
           build                       构建 release（zcode-pet + zcode-pet-hook），可透传 --features …\n\
           start [参数…]               构建并直接运行桌宠（独立常驻，不绑 ZCode）\n\
           verify                      素材校验 + cargo test --workspace + clippy -D warnings\n\
           check-assets                素材名静态核对（verify 的第一步，可单跑）\n\
           build-plugin [输出父目录]   组装自包含插件 → 默认 ../plugins/zcode-pet\n\
           install [--uninstall] [--dry-run] [--force]\n\
                                       全局 hooks 装进 ~/.zcode/cli/config.json\n\
           uninstall                   install --uninstall 的别名\n\
           clean-cache [--all] [--dry-run]\n\
                                       清 ZCode 插件缓存里的 zcode-pet 旧版本副本\n\
           port-glm <素材源发行包路径>\n\
                                       GLM 素材转码（克隆后必须先跑一次，否则动画全缺）\n\
           perf [--seconds N] [--delay S] [--label L] [--names a,b]\n\
                                       按秒采样桌宠/ffmpeg 的 CPU/内存并汇总\n\
           voice-pack [--force]        内置语音包批量生成（edge-tts → assets/voice/<包>/；\n\
                                       配方锁在 voice_pack.rs，改后需 --force 重生成；\n\
                                               包随仓库提交，CI 不需要 Python）\n\
           release-notes <tag> [--out <文件>]
                                       截出 CHANGELOG.md 里该版本的更新日志（CI 发 Release 用；
                                       本地跑可预览 Release 页面）"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("build") => build::build(&args[1..]),
        Some("start") => build::start(&args[1..]),
        Some("verify") => verify::run(),
        Some("check-assets") => check_assets::run(util::root()),
        Some("build-plugin") => build_plugin::run(args.get(1).map(String::as_str)),
        Some("install") => install::run(&args[1..], false),
        // 与旧 `npm run uninstall:zcode` 对齐的别名，避免记 --uninstall
        Some("uninstall") => install::run(&args[1..], true),
        Some("clean-cache") => clean_cache::run(&args[1..]),
        Some("port-glm") => port_glm::run(args.get(1).map(String::as_str)),
        Some("perf") => perf::run(&args[1..]),
        Some("voice-pack") => voice_pack::run(&args[1..]),
        Some("release-notes") => release_notes::run(&args[1..]),
        Some("--help" | "-h" | "help") | None => {
            print_help();
            0
        }
        Some(other) => {
            eprintln!("未知子命令：{other}\n");
            print_help();
            2
        }
    };
    std::process::exit(code);
}
