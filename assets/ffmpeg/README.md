# 随包 ffmpeg（最小自建静态版）

`ffmpeg.exe`（3.61MB，FFmpeg 9.1）是给 `zcode-pet` 动画解码随包分发的**最小静态构建**：
官方全功能静态构建约 110MB，放不进插件体积预算；这里只启用「webm(VP9-alpha) → RGBA
rawvideo 管道」这一条链。

## 能力清单（只启用了这些）

- 解复用：`matroska`（webm），协议 `file` + `pipe`
- 解码：`libvpx_vp9`（VP9-alpha 存在 BlockAdditional 附加流，**只有 libvpx 解码器能拿到**；
  ffmpeg 原生 `vp9` 解不出 alpha，实测角落 alpha 恒 255）
- 缩放/像素格式：`swscale` + 滤镜 `scale/format/null`
- 输出：`rawvideo` 编码器 + `rawvideo` muxer；`-stream_loop -1` 由 CLI 支持
- 无网络、无 GPL 组件（LGPL 2.1+；见同目录 `COPYING.LGPLv2.1`）

## 用法（`rust/crates/pet/src/video/mod.rs`）

```
ffmpeg.exe -v error [-stream_loop -1] -c:v libvpx-vp9 -i <clip.webm> -f rawvideo -pix_fmt rgba -
```

实测：640×360 帧 921600 字节；角落 alpha=0、人物不透明；90 帧耗时 ≈0.16s（≈1.7ms/帧，
含子进程启动的整链基准）；解码输出与 7.1.1 逐字节一致（7.1.1 与 9.1 同一 libvpx 1.16，
速度持平；升级理由是新版本维护与安全修复，不是性能）。
`find_ffmpeg()` 查找顺序：`ZCODE_PET_FFMPEG` → 随包（本目录）→ 常见安装位置 → PATH。

## 构建配方（2026-12-24，Windows x64；升级到 FFmpeg 9.1）

依赖：VS 2026（MSVC 14.52 / `v145`）、nasm 2.16.03、GNU make 4.4.1（win32）、Git 自带的
sh/cygpath、ffmpeg 9.1 源码（`ffmpeg-9.1.tar.xz`，sha256 `1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433`）、
libvpx 1.16.0 源码（从 crates.io `vp9-src` 0.1.2 的 vendored 源码取；**未换**，仍是这套）。

1. **libvpx（VP9）**：`sh libvpx/configure --disable-vp8 --enable-vp9 --disable-vp9-highbitdepth
   --disable-postproc --disable-vp9-postproc --disable-examples --disable-tools --disable-docs
   --disable-install-docs --disable-unit-tests --disable-libyuv --disable-webm-io
   --size-limit=7680x7680 --target=x86_64-win64-vs17`，然后 `make` 生成 `vpx.sln`。
   - MSBuild 用 `-p:PlatformToolset=v145` 覆盖 v143；nasm 需在 PATH；
   - 生成项目的 `libs.mk` 命令在长路径下会被 Windows 命令行长度截断 → 改为用完整文件参数
     列表**直接调用** `build/make/gen_msvs_vcxproj.sh` 生成 `vpx.vcxproj`；
   - 构建加 `-p:TrackFileAccess=false`（FileTracker 对正斜杠路径会 IndexOutOfRange）；
   - 产出 `x64/Release/vpx.lib`（全量 VP9 + 公共对象；0.3.1 起该库也静态链进主 exe
   做进程内解码，见 `rust/crates/pet/lib/THIRD_PARTY.md`）。
2. **ffmpeg 9.1 最小配置**（构建目录 `ffbuild/config.mak`：把 configure 写的
   `SRC_PATH`/`SRC_LINK` 从 MSYS 的 `/d/...` 改成 `D:/...`，生成的 `Makefile` 改成
   `include D:/tmp/ffbuild/ffmpeg-9.1/Makefile`。9.1 的 MSVC configure 已自行把
   `CCDEP/CXXDEP/ASDEP/HOSTCCDEP` 置空（7.1.1 还要手动置 `:` 跳过 `cl -showIncludes`
   的 awk 依赖解析——原生 make 下反斜杠会被吞）；`--disable-everything` 参数与 7.1.1 相同）：
   ```
   ./configure --toolchain=msvc --arch=x86_64 \
     --disable-everything --disable-programs --enable-ffmpeg --disable-doc --disable-debug \
     --disable-network --disable-autodetect --disable-iconv --disable-zlib \
     --disable-avdevice --disable-swresample \
     --enable-avcodec --enable-avformat --enable-avutil --enable-swscale --enable-avfilter \
     --enable-decoder=libvpx_vp9 --enable-encoder=rawvideo \
     --enable-demuxer=matroska --enable-muxer=rawvideo --enable-protocol=file,pipe \
     --enable-parser=vp9 --enable-filter=scale,format,null,buffer,buffersink \
     --enable-libvpx \
     --extra-cflags="-ID:/tmp/ffbuild/libvpx -ID:/tmp/ffbuild/build-vpx" \
     --extra-ldflags="-libpath:D:/tmp/ffbuild/vpx-x64/lib ucrt.lib vcruntime.lib msvcrt.lib" \
     --extra-libs="ucrt.lib vcruntime.lib msvcrt.lib"
   make -j8 ffmpeg.exe
   ```
   - 在 Git Bash 里用 `python msvc_run.py D:/tmp/ffbuild/tools/make/bin/make.exe -j8 ffmpeg.exe`
     调起（Windows 下 subprocess 不会用子进程 env 的 PATH 找裸 `make`，要给 make 全路径）；
   - `check_lib` 的测试链接是直接调 `link.exe`（不走 cl 的默认库），需把 `ucrt.lib vcruntime.lib
     msvcrt.lib` 放进 `--extra-ldflags`；
   - 构建机器的用户名含中文时，把 `TEMP/TMP` 压到纯 ASCII 的临时目录，否则 MSVC 链接器写临时
     响应文件失败；
   - `--enable-protocol=pipe` 必须有：输出 `-` 走 pipe 协议。
3. 拷出 `ffmpeg.exe` 到本目录即可。

重新生成时替换本目录 `ffmpeg.exe`；`assets` 变化后不需要改 Rust 代码（`find_ffmpeg` 按路径发现）。
