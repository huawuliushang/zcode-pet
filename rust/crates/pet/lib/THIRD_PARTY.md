# vpx.lib — 第三方静态库说明

`vpx.lib`（8.3MB）是 **libvpx 1.16.0** 的 MSVC x64 静态库，给 `zcode-pet.exe`
做**进程内 VP9(-alpha) 解码**（`src/video/vpx.rs`，替代随包 ffmpeg.exe 子进程：
省 ~23MB 常驻内存与换段 spawn 延迟）。

| 项 | 值 |
| --- | --- |
| 源码 | libvpx 1.16.0（crates.io `vp9-src` 0.1.2 的 vendored 源码；构建现场 `D:\tmp\ffbuild\libvpx`） |
| 许可 | **BSD-3-Clause**（本目录 `vpx-LICENSE`，与本项目 MIT 兼容，随包分发需保留声明） |
| 构建 | `assets/ffmpeg/README.md` §1 的完整配方（MSVC 14.52 + nasm 2.16.03 + GNU make；`--size-limit=7680x7680`） |
| 链接 | 全量编译（编码器+解码器），链接器按对象粒度只拉解码路径所需对象——exe 实际增重见 RUST-REWRITE.md 指标表 |
| 配套 | `src/video/webm.rs`（EBML/BlockAdditional 解析）与 `src/video/vpx.rs`（手写最小绑定，ABI 版本 12） |

## 为什么全量编译而不裁编码器

裁剪（`--disable-vp9-encoder`）需要重跑一遍 MSVC 的 vcxproj 生成链
（README §1 的 TrackFileAccess / gen_msvs_vcxproj 坑），而**链接器本来就会丢弃
未引用的编码器对象**——收益只差 `.lib` 文件本身的 8.3MB（不进插件包，只进仓库）。
不值得为仓库体积重踩一遍构建坑；转公开仓库时若在意，再裁。

## 重建方法

按 `assets/ffmpeg/README.md` §1 跑 configure + make（同一套），产出
`vpx-x64/lib/vpx.lib` 后拷贝到本目录。构建坑（长命令行截断 / FileTracker /
awk 依赖 / ASCII TEMP）在 README §1 逐一记录。
