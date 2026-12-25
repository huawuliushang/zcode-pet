# zcode-pet

一只住在 Windows 桌面上的 Q 版小女仆（GLM 女仆），盯着你的 ZCode 干活：你提问她托腮想，调工具她埋头点按，**要权限批准她举手、气泡变橙色**（ZCode 在后台也看得见），失败垂头、收工蹦跳。ZCode 没开时她自己溜达、打盹、被拖来甩去。

> **私有仓库（自用）**：角色素材（素材上游 衍生，非商用）已入库供本人跨机使用；**转公开前必须移除素材并重写 git 历史**，见[参考与来源](#参考与来源)。

## 架构：单进程 Rust + ZCode 插件

ZCode 插件体系只有 skills / commands / hooks / MCP / agents，**没有 UI 注入槽**，所以桌宠是**独立进程**（v0.3.0 起为纯 Rust + egui 透明置顶窗，不再是 Electron），靠 hooks 联动：

```
┌─────────────────────┐  SessionStart / 7 事件 hook（stdin JSON）
│  ZCode 客户端       │ ─────────────────────┐
└─────────────────────┘                      ▼
                                  ${ZCODE_PLUGIN_ROOT}\zcode-pet-hook.exe
                                  （极小子集入口，~4ms/次，stdout 恒空）
                                              │ 一次 POST 127.0.0.1:7411/event
┌─────────────────────────────────────────────▼─────────────────────────────┐
│  zcode-pet.exe（单进程 Rust，egui 透明置顶窗）                              │
│   services/bridge.rs      收事件，白名单校验（7 事件 / 1MiB / 未知 200 忽略）│
│   core/zcode_state.rs     事件 → 工作状态（纯函数，测试钉契约）             │
│   stage.rs + core/physics 状态 → 动画 + 气泡 + 拖拽抛掷物理                 │
│   app.rs + settings.rs    egui 舞台 / 托盘 / 多屏几何 / 点击穿透 / 设置窗   │
│   video/                  解码 worker + 4 帧环形缓冲（进程内 libvpx，       │
│                           ffmpeg.exe 仅作回落）                            │
└────────────────────────────────────────────────────────────────────────────┘
```

- **hook 是独立极小 exe**（`zcode-pet-hook.exe`，由同一 workspace `crates/hook` 构建、无 UI 依赖）：主程序链接 egui/托盘/SQLite 后仅进程初始化就约 80ms，不能放在每次工具调用前的热路径上；hook exe 自身 ~4ms（含 Node spawn 开销实测 p50 ≈17-19ms），直接 process hook 调用，不经过 `cmd.exe`/Node。`zcode-pet.exe hook` 子命令仍保留作备用入口。
- **零运行时依赖**：动画解码默认**进程内 libvpx**（`rust/crates/pet/lib/vpx.lib`，libvpx 1.16.0 静态链接，BSD-3，许可与重建见 `rust/crates/pet/lib/THIRD_PARTY.md`；WebM 块解析与 VP9-alpha 处理在 `video/webm.rs`/`video/vpx.rs`）；解析失败回落随包的最小静态 `assets/ffmpeg/ffmpeg.exe`（3.61MB，FFmpeg 9.1，自建，仅 VP9-alpha 解码+rawvideo 管道，见 `assets/ffmpeg/README.md`）；中文字体（上首软糖体，GB2312 全集）编译期内嵌在主 exe 里；不依赖系统 Node / Electron / 系统字体。
- 插件体积 ≈ **30MB**（此前 Electron 版约 380MB）；内存（任务管理器「内存」= 专用工作集，单进程）≈ **77MB**（此前 Electron 200-300MB）；**性能**：搬砖态总占用 ≈30% 单核（0.3.0 的 ffmpeg 子进程方案为 36%），空闲降到 24fps（可配 `performance.idleFps`），**托盘隐藏 / 锁屏 / 熄屏时渲染与解码整体暂停（≈0%）**。冷启动（进程→窗口→首帧动画）≈300-430ms，其中 ~190ms 是 winit/OpenGL 上下文硬成本——README 旧版写的「<150ms」是重写方案的目标值，从未实测达成，以此为准。
- 手动 `npm start` 不依赖 ZCode、独立常驻；插件拉起的实例绑定宿主生命周期（`ZCODE_PET_BOUND_TO_ZCODE=1`）；hook 连不上时静默退出，不拖慢 ZCode。

## 目录结构

```
rust/
  crates/core/   纯逻辑：物理、状态机、配置校验、运动/漫游、token 速度、用户素材（无平台依赖）
  crates/hook/   hook 逻辑 lib + 极小 bin zcode-pet-hook（stdin JSON → POST /event，SessionStart 拉起桌宠）
  crates/pet/    主程序 bin zcode-pet：egui 舞台/设置/托盘/桥/素材/用量/日志/缓存清扫
  crates/poc/    Phase 1 门禁 POC（历史留档，不随包发布）
plugin/          ZCode 插件源码（.zcode-plugin/ + hooks/hooks.json + commands/pet.md）
scripts/         build-rust / build-plugin / check-assets / clean-plugin-cache / install-plugin / start / verify / port-glm-assets
assets/          config.default.jsonc + webm 动画 + 上首软糖体.ttf + ffmpeg/ 随包 + logo
RUST-REWRITE.md  Rust 重构方案与逐阶段进度记录（实现口径以它为准）
```

构建产物 `rust/target/` 不入 git；插件市场用的发行目录由 `npm run build:plugin` 生成到 `../plugins/zcode-pet`。

## 安装

构建需要 Node ≥ 22.12（跑脚本）+ Rust 工具链（`cargo`，MSVC 目标；Windows SDK 提供 rc.exe 用于嵌图标/版本资源）。**装好后运行不依赖 Node / Rust / ffmpeg**。

### 方式一：ZCode 插件（推荐）

```bash
npm install          # 只需 prettier（格式化脚本用）；旧 Electron 依赖已全部移除
npm run build:plugin # 构建 Rust release + 组装自包含插件 → ../plugins/zcode-pet（≈30MB）
```

```
plugins/
  marketplace.json
  zcode-pet/
    .zcode-plugin/plugin.json
    commands/pet.md
    hooks/hooks.json        # 7 事件 → ${ZCODE_PLUGIN_ROOT}\zcode-pet-hook.exe
    zcode-pet.exe           # Rust 主程序（GUI 桌宠；内嵌字体/图标/版本信息；可 `hook` 备用）
    zcode-pet-hook.exe      # 低延迟 hook 入口（~4ms/次，同一 workspace 的同源二进制）
    assets/                 # config.default.jsonc + logo-glm.png + webm/ + ffmpeg/ffmpeg.exe
```

ZCode 里「插件市场 → 添加 → 添加插件市场」粘贴 `D:\git\pet\plugins`，安装后**新建任务**即自动拉起。关键点：

- hook 用 `${ZCODE_PLUGIN_ROOT}\zcode-pet-hook.exe` 直调（process 型 hook，argv 直起无 shell）；SessionStart 连不上桌宠时由 hook 拉起同目录 `zcode-pet.exe`。
- 自动拉起只在 `SessionStart`；托盘主动「退出」后要等下一次新会话（或 `/pet` 手动拉起）。
- **生命周期绑定**：插件拉起时设 `ZCODE_PET_BOUND_TO_ZCODE=1`，每 2 秒探活 ZCode，退出后最多 6 秒自动退出，ZCode 重启自动改绑。手动 `npm start` 不绑定。`/state` 可查。
- 单实例：再启动一个桌宠（或二实例 `zcode-pet.exe`）只会让已有实例显示窗口并退出，不会出现两只。

> 插件 hooks 是唯一注册方式；`npm run install:zcode` 只用于临时开发。两者不要同装——`install:zcode` 检测到市场里已装 zcode-pet 会直接拒绝（`--force` 可强制）。

#### 清理插件版本缓存

ZCode 按版本各缓存一份插件副本，装新版不删旧版。新版桌宠启动时自动清**同级更旧**副本（源码开发版不动作）；手动：

```bash
npm run clean:cache              # 各市场只留最新版
npm run clean:cache -- --all     # 连最新一起删
npm run clean:cache -- --dry-run # 只打印
```

### 方式二：源码运行（开发）

```bash
npm start            # = npm run build:rust + 直接运行 rust/target/release/zcode-pet.exe
```

可选手动挂 hook（不装插件，临时开发用）：

```bash
npm run install:zcode      # 七个事件写入 ~/.zcode/cli/config.json，指向构建出的 zcode-pet-hook.exe
npm run uninstall:zcode    # 只删自己的条目的 hook
```

### 更新角色素材（可选）

装 [ffmpeg](https://ffmpeg.org)（仅转码素材时需要，运行期已用随包 ffmpeg），从 [素材上游 releases](https://github.com/素材上游作者/素材上游/releases) 下载发行包解压：

```bash
npm run port:glm -- <解压路径>   # 仓库根 / builds/<版本> / assets 任意一层都认
```

重新生成 `assets/webm/` 的 24 个动画 + `assets/logo-glm.png`。

## 用法

| 操作          | 效果                                                                  |
| ------------- | --------------------------------------------------------------------- |
| 左键点她      | 随机点击回应 + Q 弹                                                   |
| 按住拖动      | 跟鼠标走，松手按甩出速度抛出（重力 + 反弹）                           |
| 右键          | 打招呼 / 换个动作 / 摸摸头 / 转个身 / 回初始位置 / **设置** / 隐藏我  |
| 托盘          | 左键打开设置；右键：显示我/隐藏我、换个动作、转身、设置…、重载配置、打开 ZCode、退出 |
| `/pet` 斜命令 | 查看状态；`/pet dance`、`/pet play <动作名>`（中英文都行）、`reset`   |

「换个动作」打开选择目录：内置 17 个动作带中文名，用户素材按文件名追加。

## 配置与设置

- **内置默认**：`assets/config.default.jsonc`（带中文注释，唯一默认值来源）。
- **用户层**：`%APPDATA%/zcode-pet/config.jsonc`，写了的字段**整段替换**默认，支持 `//` 注释；托盘「重载配置」生效。
- **位置状态**：`<userData>/state.json` 停稳约 1.5 秒防抖写入，重启回原地；设置里可关「记住位置」；设置窗位置也在同一文件里，按上次关闭位置恢复（首次打开居中主屏，离屏自动夹回）。

尺寸 `pet.scale` 是相对原尺寸的百分比（默认 100 = 462 DIP 宽，合法 25%–400%）。托盘右键「设置…」打开 egui 设置窗（7 分区：尺寸与位置 / 动画与形象 / 抛掷手感 / 空闲动作权重 / 状态文案 / ZCode / 字体），保存即生效；动画池（`animations` 段）设置页不管理，保存时原样透传。「恢复默认」删用户层文件。

**字体**（`fonts.pet` / `fonts.settings` 两个槽位互不影响）：宠物字体用于气泡 / 速度角标 / 右键菜单，设置页字体用于设置窗；取值 `builtin`（内置上首软糖体，默认，随 exe 内嵌零额外内存）、`system-default`（Windows 系统界面字体 + 微软雅黑兜底）、`system:<显示名>`（系统已装字体，设置页「字体」分区下拉选择；字体文件走 mmap，不占私有内存）。缺字或找不到字体自动回落内置软糖体。

## 自定义动画与形象

设置 → **动画与形象**：动作清单（内置 ∪ 用户素材，带来源徽标 内置/散装/套件·替换、可预览、可删）、导入动画（散装 webm，可多选）、导入形象套件（文件夹名即套件名，整套换形象），全部即时生效。

手动放文件到 `%APPDATA%/zcode-pet/`（设置页左下角「打开配置文件夹」可直达）：

```
animations/               散装动作：单个 webm
pets/<套件名>-animation/   人物套件：整套素材，「当前形象」下拉可选
```

- 动画名 = 文件名（不含 .webm），中文可直接点名；**同名用户优先**，解析顺序：散装 → 当前套件 → 内置（套件里放同名 webm 即整套换形象）。
- 同名替换立即生效（每次播放现查盘）；新名字要「重载配置」才进点播目录。
- 素材要求 640×360 VP9-alpha webm（alpha 在 BlockAdditional 附加流）；目录约定沿用 dsh-pet 的 pet pack。

## 事件 → 状态映射

规则集中在 `rust/crates/core/src/zcode_state.rs`（纯函数；对应原 TS 测试逐条转译）。动画与文案列来自默认配置，改配置即换：

| ZCode 事件           | 工作状态 | 动画      | 气泡                 |
| -------------------- | -------- | --------- | -------------------- |
| `SessionStart`       | idle     | idle      | 我在这儿蹲着         |
| `UserPromptSubmit`   | thinking | working   | 让我想想……           |
| `PreToolUse`         | working  | reviewing | 干活ing（改文件）    |
| `PostToolUse`        | result   | look      | 这步成了，收个尾     |
| `PostToolUseFailure` | error    | fail      | 手滑了：<错误摘要>   |
| `PermissionRequest`  | waiting  | waiting   | 等你点头呢（跑命令） |
| `Stop`               | done     | jump      | 收工～               |

设计要点：`PostToolUse` 归 result（整理档）而非切回 thinking，working↔result 由 5 秒滞回（`WORK_STATE_GAP_MS`）压住，防工具秒回时换片轰炸；同状态不重播动画（`should_interrupt`）但任务详情变了会刷新气泡；干活期间气泡常驻点名任务（「改文件：pet.rs」），done/error 10 秒收起。

## tokens 速度角标

干活时宠物脚下常驻一枚 ⚡ 角标（设置页可关）：每次模型调用完成即刷新为该次的生成速度「⚡ 42 tok/s」（口径 = 生成 token 数 ÷ 生成窗口，已剔除首字延迟）；收工后随 done 档定格为「⚡ 51.7k tok · 146.7 tok/s」（本轮总量 + 纯生成速度，Σtokens ÷ Σ各次调用窗口，与实时同口径、可直接比；不含跑工具的等待时间）。

数据不来自 hook，而是后台线程**只读轮询** ZCode 自己落库的用量 SQLite（`~/.zcode/cli/db/db.sqlite`，`ZCODE_HOME` 可覆盖）——桌宠对该库零写入，库不可用时角标静默不显示，其余功能不受影响。算式在 `rust/crates/core/src/token_speed.rs`，读库薄壳在 `rust/crates/pet/src/services/usage.rs`。

## 开发

```bash
npm run verify        # check:assets + cargo test --workspace + cargo clippy -D warnings
npm run build         # cargo build --release -p zcode-pet -p zcode-pet-hook → target/release/{zcode-pet,zcode-pet-hook}.exe
npm run build:plugin  # 构建 + 组装插件发行目录
npm run format:check  # prettier（脚本/JSON/Markdown）
```

Rust 单测与源码同目录（`*_test` 内置在源文件 `#[cfg(test)]`），契约数字（物理锚点、状态机、token 速度格式化、配置校验、缓存版本比较等）都钉在测试里。截图自检（无 GUI 观察/CI 验收）：

```bash
rust/target/release/zcode-pet.exe                  # 正常启动
ZCODE_PET_SHOT=./shot.png rust/target/release/zcode-pet.exe                              # 待机画面
ZCODE_PET_SHOT=./shot.png ZCODE_PET_SHOT_EVENT=PermissionRequest rust/target/release/zcode-pet.exe  # 注入事件验证联动
ZCODE_PET_SETTINGS_SHOT=./settings.png [ZCODE_PET_SETTINGS_PANE=texts] rust/target/release/zcode-pet.exe # 设置窗
```

`ZCODE_PET_ROOT` 可显式指向仓库根（默认从 exe 向上找 `assets/config.default.jsonc`）；`ZCODE_PET_USER_DATA` 可隔离用户数据目录；`ZCODE_PET_FFMPEG` 可覆盖 ffmpeg 路径；`ZCODE_PET_DECODER=ffmpeg` 强制走 ffmpeg 管道（默认进程内 libvpx，仅解析失败才回落）；`ZCODE_PET_LOG=0` 关日志；`ZCODE_PET_DISABLE_AUTOSTART=1` 禁 hook 自启；`ZCODE_PET_TRACE=1` 输出启动/解码分段到 `<userData>/trace.log`（配 `node scripts/perf-sample.mjs` 做 CPU/内存采样，性能调优见 RUST-REWRITE.md「性能优化轮」）；`ZCODE_PET_RENDERER=wgpu`（需 `npm run build -- --features wgpu`）实验性 wgpu 后端——CPU 约减半但内存 +270MB，默认构建不可用。

功能差距清单见 [ROADMAP.md](ROADMAP.md)（Electron 时代文档，Rust 重构见 [RUST-REWRITE.md](RUST-REWRITE.md)）。

## 排查

- **桌宠不出现**：插件方式要**新建任务**（自动拉起只在 `SessionStart`）或跑 `/pet`；源码方式看 `npm start` 是否在跑、右键托盘选「显示我」（左键托盘打开设置页）。查看 `~/.zcode/zcode-pet/hook.log`（最近 100 行）确认 hook 投递/拉起记录。
- **点托盘「显示我/隐藏我」没反应、或窗口变黑底带标题栏/宠物定格**：0.3.1 挂起门 bug，升 0.3.2（旧进程卡住时先任务管理器结束 `zcode-pet.exe` 再开）。
- **ZCode 里没反应**：`curl http://127.0.0.1:7411/state` 确认活着 → 插件已启用（或全局 `hooks.enabled` 为 true 且有七条）→ 两种安装方式别同装（先 `npm run uninstall:zcode`）→ 端口被占会有日志「事件桥启动失败」。
- **插件装了起不来**：安装目录缺 `zcode-pet.exe` / `zcode-pet-hook.exe`、`assets/config.default.jsonc`、`assets/logo-glm.png`、`assets/webm/` 或 `assets/ffmpeg/ffmpeg.exe` 即打包不完整，重新 `npm run build:plugin`。
- **不随 ZCode 退出**：`/state` 看生命周期——手动启动的常驻实例属正常；插件拉起的实例 ZCode 退出后最多 6 秒会退。
- **动画黑框/不播放**：默认进程内 libvpx 解码（无需 ffmpeg）；若日志出现「回落 ffmpeg」则确认 `assets/ffmpeg/ffmpeg.exe` 在（随包）或设 `ZCODE_PET_FFMPEG`；日志会打 `[zcode-pet] 动画素材缺失`/`解码失败`。
- **CPU 占用高**：搬砖态 ≈30% 单核（含解码与渲染，16 线程整机 ≈2%）为正常；空闲自动降 24fps（`performance.idleFps` 可调，30 = 不降）；隐藏/锁屏后应 ≈0%——若隐藏后仍高，确认用的是 0.3.2+。`ZCODE_PET_TRACE=1` + `scripts/perf-sample.mjs` 可分段定位。
- **配置没生效**：托盘「重载配置」；解析失败看 `<userData>/zcode-pet.log`（常见原因：尾逗号）。
- **中文变方块/emoji 空白**：字体与 emoji 字体都已内嵌编译进 exe；若自行替换字体需重新 `npm run build`。

## 参考与来源

| 来源                                                                                            | 是什么                                            | 本项目取用了                                                                                                                | 许可                                                 |
| ----------------------------------------------------------------------------------------------- | ------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------- |
| [素材上游](https://github.com/素材上游作者/素材上游)（素材上游项目，作者 素材上游作者）                      | 本地 AI 用量监控 + 多角色桌宠                     | **GLM 女仆素材**：24 个 webm + 头像（`port-glm-assets.mjs` 本地转码）；习惯/行为映射灵感                                    | 代码 Apache-2.0 + Commons Clause；素材非商用         |
| [dsh-pet](https://github.com/PC2005-cloud/dsh-pet)（作者 PC2005-cloud）                         | DSH 侧桌宠插件                                    | **抛掷物理**（整体移植）、气泡字体（上首软糖体）、640×360 VP9-alpha 几何、套件目录约定                                      | MIT                                                  |
| [zcode-fox-widget](https://github.com/pigeon189/zcode-fox-widget)（狐娘小挂件，作者 pigeon189） | 同型 ZCode 插件挂件                               | **架构型**（hooks + 本地服务 + 独立透明浮层）、取证日志、hook 防御、窗口 owner/防冻结经验                                   | MIT                                                  |
| [FFmpeg](https://ffmpeg.org) 9.1                                                                | 随包最小静态解码器（libvpx 进程内解码的回落路径） | `assets/ffmpeg/ffmpeg.exe`（自建最小配置，仅 VP9 解码/rawvideo；构建记录见 `assets/ffmpeg/README.md`）                      | LGPL 2.1+；随附 `COPYING.LGPLv2.1`                   |
| [libvpx](https://chromium.googlesource.com/webm/libvpx) 1.16                                    | 进程内 VP9(-alpha) 解码（静态链接）               | `rust/crates/pet/lib/vpx.lib`（构建配方见 `assets/ffmpeg/README.md` §1；绑定与 WebM 解析见 `video/vpx.rs`/`video/webm.rs`） | BSD-3-Clause；随附 `rust/crates/pet/lib/vpx-LICENSE` |

Rust 依赖清单（`rust/crates/*/Cargo.toml`）：`eframe/egui 0.38`、`windows 0.101`、`rusqlite(bundled)`、`tiny_http`、`tray-icon` + `muda`、`rfd`、`png`、`serde_json`、`winresource`（构建期）。均与代码许可 MIT 兼容；动图素材许可独立。

### 素材与许可红线

角色素材来自 素材上游 发行包的 glm 角色（本地转码到 640×360 / FEET_Y=330 几何），字体来自 dsh-pet 的 `assets/fonts/`。素材上游 素材**不允许再分发**：代码 Apache-2.0 + Commons Clause，旧图 CC BY-NC-SA 4.0，GLM 立绘上游 THIRD_PARTY_NOTICES 注明「未验证通用再分发许可」——与本项目 MIT 均不兼容。私有自用不构成分发所以入库；**转公开前必须**移除素材并重写历史：

```bash
git filter-repo --invert-paths --path assets/webm --path assets/logo-glm.png --path assets/上首软糖体.ttf
```

并在 `.git/info/exclude` 恢复这几条防回灌。`port-glm-assets.mjs` 是原创代码可随仓库分发。原 DSH 鲸鱼娘素材已于 2026-10-27 连 git 历史移除，本项目唯一形象是 GLM 女仆。`assets/ffmpeg/ffmpeg.exe` 为 LGPL 2.1+ 独立可执行体，随包保留 `COPYING.LGPLv2.1` 与构建方法说明。

### 代码借鉴明细

- `rust/crates/core/src/physics.rs` 对应原 dsh-pet / `src/shared/physics.ts`，手感参数逐条一致（测试钉住抛掷初速锚点与回退边界）。
- hook 永远退出 0 / stdout 为空、黑匣子日志（5MiB 轮转）、旧插件缓存清扫、失败落盘取证——沿用 zcode-fox-widget 及前代 zcode-pet 的真机结论。
- hook 事件取舍：fox-widget 3 个，本项目 7 个（补 PreToolUse / PostToolUse / PostToolUseFailure / Stop，覆盖全部工作档位）。

### 谱系

```
素材一脉：JAdpp/dsh-whale-galgame → 素材上游作者/素材上游（GLM 为 11 角色之一）→ 本项目形象
          同谱系 dsh-pet（PC2005-cloud）→ 本项目物理 / 字体 / 素材约定
挂件一脉：MeteorNOX 的 DSH 版 → zcode-whale-widget → pigeon189/zcode-fox-widget → 本项目架构型
```

## 许可

代码 MIT；GLM 角色素材遵循 素材上游 的非商用许可，不随本仓库分发（见[参考与来源](#参考与来源)）；随包 ffmpeg 为 LGPL 2.1+（`assets/ffmpeg/COPYING.LGPLv2.1`）。
