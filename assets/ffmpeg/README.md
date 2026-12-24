# 随包 ffmpeg（最小自建静态版）

`ffmpeg.exe`（2.86MB）是给 `zcode-pet` 动画解码随包分发的**最小静态构建**：官方全功能静态
构建约 110MB，放不进插件体积预算；这里只启用「webm(VP9-alpha) → RGBA rawvideo 管道」这一条链。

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

实测：640×360 帧 921600 字节；角落 alpha=0、人物不透明；90 帧耗时 0.10s（≈1.2ms/帧）。
`find_ffmpeg()` 查找顺序：`ZCODE_PET_FFMPEG` → 随包（本目录）→ 常见安装位置 → PATH。

## 构建配方（2026-12-24，Windows x64）

依赖：VS 2026（MSVC 14.52 / `v145`）、nasm 2.16.03、GNU make 4.4.1（win32）、Git 自带的
sh/cygpath、ffmpeg 7.1.1 源码、libvpx 1.16.0 源码（从 crates.io `vp9-src` 0.1.2 的 vendored 源码取）。

1. **libvpx（VP9）**：`sh libvpx/configure --disable-vp8 --enable-vp9 --disable-vp9-highbitdepth
   --disable-postproc --disable-vp9-postproc --disable-examples --disable-tools --disable-docs
   --disable-install-docs --disable-unit-tests --disable-libyuv --disable-webm-io
   --size-limit=7680x7680 --target=x86_64-win64-vs17`，然后 `make` 生成 `vpx.sln`。
   - MSBuild 用 `-p:PlatformToolset=v145` 覆盖 v143；nasm 需在 PATH；
   - 生成项目的 `libs.mk` 命令在长路径下会被 Windows 命令行长度截断 → 改为用完整文件参数
     列表**直接调用** `build/make/gen_msvs_vcxproj.sh` 生成 `vpx.vcxproj`；
   - 构建加 `-p:TrackFileAccess=false`（FileTracker 对正斜杠路径会 IndexOutOfRange）；
   - 产出 `x64/Release/vpxmd.lib`（全量 VP9 + 公共对象）。
2. **ffmpeg 7.1.1 最小配置**（构建目录 `ffbuild/config.mak` 用 `SRC_PATH=D:/...` 并把
   `CCDEP/CXXDEP/ASDEP/HOSTCCDEP` 置为 `:` 跳过 `cl -showIncludes` 的 awk 依赖解析——原生
   make 下反斜杠会被吞）：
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
   - `check_lib` 的测试链接是直接调 `link.exe`（不走 cl 的默认库），需把 `ucrt.lib vcruntime.lib
     msvcrt.lib` 放进 `--extra-ldflags`；
   - 构建机器的用户名含中文时，把 `TEMP/TMP` 压到纯 ASCII 的临时目录，否则 MSVC 链接器写临时
     响应文件失败；
   - `--enable-protocol=pipe` 必须有：输出 `-` 走 pipe 协议。
3. 拷出 `ffmpeg.exe` 到本目录即可。

重新生成时替换本目录 `ffmpeg.exe`；`assets` 变化后不需要改 Rust 代码（`find_ffmpeg` 按路径发现）。
