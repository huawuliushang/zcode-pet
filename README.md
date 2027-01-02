# zcode-pet

<p align="center">
  <img src="assets/logo-glm.png" alt="ZCode 桌宠" width="160">
</p>

一只住在 Windows 桌面上的 GLM 女仆，盯着你的 ZCode 干活：你提问她托腮想，调工具她埋头点按，
要权限批准她举手（气泡变橙），失败垂头、收工蹦跳；ZCode 没开时她自己溜达、打盹、被拖来甩去。

🎥 **[详细介绍视频：4 分钟认识 zcode-pet（B 站）](https://www.bilibili.com/video/BV1bQmuzLEvm/)**

> **AI 开发项目**：本项目的代码、文档与发布流程由 AI 编程助手辅助开发完成。

> **分支说明**：`legacy-electron` 是 v0.2.x Electron 时代的**历史存档分支，已封版、不再维护**；
> 当前开发全部在 `main`。

## 目录

- [直接安装](#直接安装)
- [用法](#用法)
- [架构](#架构)
- [配置](#配置)
- [自定义动画与形象](#自定义动画与形象)
- [事件与状态](#事件与状态)
- [Token 速度角标](#token-速度角标)
- [本地构建与运行](#本地构建与运行)
- [开发与测试](#开发与测试)
- [排查](#排查)
- [来源与许可](#来源与许可)

## 直接安装

> 装好后运行不依赖 Rust / ffmpeg，本机无需安装任何构建工具。

### 一句话安装

在 ZCode 里新建任务，直接发这句话：

> 帮我添加 GitHub 插件市场 `https://github.com/huawuliushang/zcode-pet`，并安装其中的 `zcode-pet` 插件。

ZCode 会添加插件市场 `zcode-pet-market` 并安装 `zcode-pet`，按提示确认即可。装好后**新建任务**
生效（自动拉起只在 SessionStart；托盘退出后等下次新会话或跑 `/pet`）。

### 手动安装（GitHub 仓库）

1. 打开 ZCode 的插件市场（插件管理 → 发现）；
2. 点右上角 **+** → **GitHub 仓库**，填 `huawuliushang/zcode-pet`，确认添加市场 `zcode-pet-market`；
3. 在市场里找到 **ZCode 桌宠**（`zcode-pet`），点安装并启用；
4. 安装完成后**新建任务**即自动拉起（或托盘退出后等下次新会话 / 跑 `/pet`）。

**安装载荷说明**：ZCode 添加 GitHub 仓库市场时会克隆整个仓库，因此仓库根目录的
`marketplace.json` 与 `dist/zcode-pet/` 就是安装载荷（`dist/` 平时在 `.gitignore` 中，
仅在打 `v*` tag 时由 CI 组装并提交回 main；发版流程见下文[「CI 与发布」](#ci-与发布)）。

## 用法

| 操作          | 效果                                                                          |
| ------------- | ----------------------------------------------------------------------------- |
| 左键点她      | 随机点击回应 + Q 弹                                                           |
| 按住拖动      | 跟鼠标走，松手按甩出速度抛出（重力 + 反弹）                                   |
| 右键          | 打招呼 / 换个动作 / 摸摸头 / 转个身 / 回初始位置 / **设置** / 隐藏我         |
| 托盘          | 左键打开设置；右键：显示我/隐藏我、换个动作、设置…、重载配置、打开 ZCode、退出 |
| `/pet` 斜命令 | 查看状态；`/pet dance`、`/pet play <动作名>`（中英文都行）、`reset`            |

## 架构

纯 Rust 单进程（v0.3.0 起，egui + Win32 透明置顶窗，不再是 Electron），经 ZCode 插件 hooks 联动：

```
ZCode ──7 事件 hook──▶ zcode-pet-hook.exe（~4ms/次，stdout 恒空）
                          │ POST 127.0.0.1:7411/event
                          ▼
       zcode-pet.exe（egui 舞台 / 托盘 / 设置窗 / 进程内 libvpx 解码 / 只读用量 SQLite）
```

- **零运行时依赖**：中文与 emoji 字体编译期内嵌；动画解码是进程内静态 libvpx，随包
  `ffmpeg.exe`（3.61MB）仅作解析失败回落；不依赖系统 Node / Electron / 系统字体。
- **性能**（4K@200%）：插件 ≈30MB、内存 ≈77MB、搬砖 ≈30% 单核、空闲自动降 24fps，
  **托盘隐藏 / 锁屏 / 熄屏整体暂停 ≈0%**。
- **生命周期**：插件拉起的实例绑定 ZCode（退出后最多 6 秒跟随退出、重启自动改绑）；
  手动启动（含桌面快捷方式）是独立常驻。单实例，二启只会唤起已有窗口。
- **启动方式**（设置页「启动方式」分区，立即生效）：`startup.withZcode` 控制是否随 ZCode
  自动启动（默认开）；桌面快捷方式可独立勾选生成/删除，删除后可再勾选重新生成。快捷方式
  指向 `<userData>/bin/zcode-pet-launcher.exe`（稳定副本），升级换版本缓存目录后仍启动最新版。

仓库结构：

```
rust/crates/core/   纯逻辑：物理 / 状态机 / 配置 / 缓存比较（测试与源码同目录）
rust/crates/hook/   极小 hook bin：stdin JSON → POST /event；SessionStart 失败时拉起桌宠
                    + zcode-pet-launcher.exe（桌面快捷方式的稳定启动器）
rust/crates/pet/    主程序 zcode-pet
rust/crates/xtask/  开发/打包编排：cargo xtask <子命令>（必须在 rust/ 目录下跑）
plugin/             ZCode 插件源码        assets/  默认配置 + webm + 随包 ffmpeg + logo
```

## 配置

- **默认**：`assets/config.default.jsonc`（唯一默认值来源）；**用户层**：
  `%APPDATA%/zcode-pet/config.jsonc`——写了的字段**整段替换**默认，支持 `//` 注释，
  托盘「重载配置」生效。
- 宠物位置与设置窗位置存 `<userData>/state.json`，重启回原地；设置里可关「记住位置」。
- 托盘右键「设置…」打开设置窗（尺寸与位置 / 动画与形象 / 抛掷手感 / 空闲动作权重 / 状态文案 /
  启动方式 / 字体），保存即生效（启动方式、动画与形象为立即生效）；「恢复默认」删用户层文件。
- 启动方式：`startup.withZcode`（默认 `true`）控制 ZCode 新会话是否自动拉起桌宠；桌面上
  `ZCode 桌宠.lnk` 是否存在就是「桌面快捷方式」开关的真相（不落配置），手动删掉后再勾选会
  重新生成。桌面图标启动的桌宠独立常驻，不随 ZCode 退出。
- 字体两个槽位（`fonts.pet` / `fonts.settings`）：`builtin`（内嵌软糖体，默认）/
  `system-default` / `system:<显示名>`，缺字自动回落内置。

## 自定义动画与形象

设置 →「动画与形象」可预览 / 导入 / 删除；手动放文件到 `%APPDATA%/zcode-pet/`
（设置页左下角「打开配置文件夹」可直达）：

```
animations/               散装动作：单个 webm
pets/<套件名>-animation/   人物套件：整套素材，「当前形象」下拉可选
```

动画名 = 文件名（不含 .webm），中文可点名；**同名用户优先**（解析顺序：散装 → 当前套件 → 内置）。
素材规格 640×360 VP9-alpha webm。

## 事件与状态

规则在 `rust/crates/core/src/zcode_state.rs`（纯函数，测试钉契约）；动画与文案来自默认配置，改配置即换：

| ZCode 事件           | 工作状态 | 动画      | 气泡                 |
| -------------------- | -------- | --------- | -------------------- |
| `SessionStart`       | idle     | idle      | 我在这儿蹲着         |
| `UserPromptSubmit`   | thinking | working   | 让我想想……           |
| `PreToolUse`         | working  | reviewing | 干活ing（改文件）    |
| `PostToolUse`        | result   | look      | 这步成了，收个尾     |
| `PostToolUseFailure` | error    | fail      | 手滑了：<错误摘要>   |
| `PermissionRequest`  | waiting  | waiting   | 等你点头呢（跑命令） |
| `Stop`               | done     | jump      | 收工～               |

## Token 速度角标

干活时脚下 ⚡ 角标显示当次生成速度，收工定格为本轮总量 + 纯生成速度（设置页可关）。数据是后台
线程**只读轮询** ZCode 的用量 SQLite（零写入），库不可用时静默隐藏，其余功能不受影响。

## 本地构建与运行

从源码构建只需要 Rust 工具链（cargo，MSVC 目标）；产物运行时不依赖 Rust / ffmpeg。

### 构建插件并本地安装

```bash
cd rust && cargo xtask build-plugin   # 构建 + 组装自包含插件 → ../plugins/zcode-pet（≈30MB）
```

ZCode「插件市场 → 添加插件市场」粘贴本机生成的 `plugins` 目录（默认是仓库上级目录下的 `plugins`），
安装后**新建任务**即自动拉起。

插件 hooks 是唯一注册方式；`cargo xtask install`（写全局 hooks，临时开发用）不要与它同装——
检测到市场已装会直接拒绝（`--force` 可强制）。插件版本缓存按版本各留一份，新版启动时自动清
更旧副本；手动 `cargo xtask clean-cache [--all|--dry-run]`。

> 本地构建的市场（dev 市场）与 GitHub 市场是两个不同的插件 id，**不要同时安装**（hooks 会双份上报）。

### 源码运行

```bash
cd rust
cargo xtask start       # 构建 release + 直接运行（独立常驻，不绑 ZCode）
cargo xtask install     # 可选：7 个事件写入 ~/.zcode/cli/config.json（临时开发）
cargo xtask uninstall   # 只删自己的条目
```

### 更新角色素材（可选）

装 [ffmpeg](https://ffmpeg.org)（仅转码素材需要），准备好素材源发行包解压后：

```bash
cargo xtask port-glm <解压路径>   # 仓库根 / builds/<版本> / assets 任意一层都认
```

## 开发与测试

### 常用命令

```bash
cargo xtask verify        # 素材校验 + cargo test --workspace + cargo clippy -D warnings
cargo xtask build         # release 构建 → target/release/{zcode-pet,zcode-pet-hook,zcode-pet-launcher}.exe
cargo xtask build-plugin  # 构建 + 组装插件发行目录
cargo xtask perf          # CPU/内存采样（配 ZCODE_PET_TRACE=1 输出分段 trace.log）
```

单测与源码同目录（`#[cfg(test)]`），契约数字钉在测试里。

### 截图自检（无 GUI 观察 / CI 验收）

```bash
ZCODE_PET_SHOT=./shot.png rust/target/release/zcode-pet.exe                                # 待机画面
ZCODE_PET_SHOT=./shot.png ZCODE_PET_SHOT_EVENT=PermissionRequest rust/target/release/zcode-pet.exe  # 注入事件
ZCODE_PET_SETTINGS_SHOT=./settings.png rust/target/release/zcode-pet.exe                   # 设置窗
```

### 环境变量

- `ZCODE_PET_ROOT`：仓库根目录
- `ZCODE_PET_USER_DATA`：隔离用户目录（hook 读 `startup.withZcode` 与写启动器指针时也认）
- `ZCODE_PET_FFMPEG`：指定回落 ffmpeg 路径
- `ZCODE_PET_DECODER=ffmpeg`：强制使用 ffmpeg 管道解码
- `ZCODE_PET_LOG=0`：关闭日志
- `ZCODE_PET_DISABLE_AUTOSTART=1`：禁用自启
- `ZCODE_PET_TRACE=1`：输出分段 `trace.log`
- `ZCODE_PET_RENDERER=wgpu`：实验性 wgpu 渲染（CPU 减半但内存 +270MB，需
  `cargo xtask build --features wgpu`）

### CI 与发布

`push` 后 CI（GitHub Actions，windows runner）自动跑 verify 并上传编译好的插件包——
run 页面 Artifacts 直接下载（保留 14 天），本机不装 Rust 也能拿到成品；打 `v*` tag 额外发
Release（附 zip）。

发版流程：在同一个提交里同步更新 `rust/Cargo.toml`、`plugin/.zcode-plugin/plugin.json`、
`marketplace.json` 的版本号 → 打 `v*` tag；CI 会校验两处插件版本一致、自动组装
`dist/zcode-pet` 并提交回 main，同时生成 Release 与 zip。

## 排查

- **桌宠不出现**：插件方式要**新建任务**或跑 `/pet`；看 `~/.zcode/zcode-pet/hook.log` 确认 hook 记录。
- **ZCode 里没反应**：`curl http://127.0.0.1:7411/state` 确认活着 → 插件已启用 → 两种安装方式别同装（先 `cargo xtask uninstall`）。
- **插件起不来**：安装目录缺 exe / 资产 = 打包不完整，重新 `cargo xtask build-plugin`。
- **不随 ZCode 退出**：`/state` 看生命周期——手动启动的常驻实例属正常。
- **动画黑框 / 不播放**：日志出现「回落 ffmpeg」时确认 `assets/ffmpeg/ffmpeg.exe` 在（或设 `ZCODE_PET_FFMPEG`）。
- **CPU 占用高**：搬砖 ≈30% 单核正常，隐藏 / 锁屏应 ≈0%（否则升 0.3.2+）；`ZCODE_PET_TRACE=1` + `cargo xtask perf` 定位。
- **配置没生效**：托盘「重载配置」；解析失败看 `<userData>/zcode-pet.log`（常见原因：尾逗号）。
- **中文变方块 / emoji 空白**：字体已内嵌；自行换字体后需重新 `cargo xtask build`。

## 来源与许可

| 来源                                                                                          | 取用                                                       | 许可                             |
| --------------------------------------------------------------------------------------------- | ---------------------------------------------------------- | -------------------------------- |
| [dsh-pet](https://github.com/PC2005-cloud/dsh-pet)                                            | 抛掷物理、气泡字体、640×360 素材几何与套件目录约定         | MIT                              |
| [zcode-fox-widget](https://github.com/pigeon189/zcode-fox-widget)                             | hooks + 本地服务 + 独立透明浮层的架构与防坑经验            | MIT                              |
| [FFmpeg](https://ffmpeg.org) 9.1 / [libvpx](https://chromium.googlesource.com/webm/libvpx) 1.16 | 随包回落解码器 / 进程内解码（静态链接）                    | LGPL 2.1+ / BSD-3（随附许可文本） |

转码脚本 `rust/crates/xtask/src/port_glm.rs` 为原创代码；Rust 依赖清单见各 `Cargo.toml`
（egui / windows / rusqlite / tiny_http 等，均 MIT 兼容）。

本仓库整体以 [MIT](LICENSE) 协议发布；第三方组件与完整许可文本见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
