# zcode-pet 纯 Rust 重构方案

> 状态：**评审稿 · 已整合详细实施方案**（2026-12-24）。选型已定：**egui 纯 Rust 路线，不用 WebView2/Tauri**——
> WebView2 仍带浏览器引擎（80-150MB），纯 Rust 预计 40-80MB 且零运行时依赖。
> 本文档是路线骨架（§1–§3、§5–§8 的框架）与逐模块实施细节（§4.1–§4.6、§5–§7）的合并版，
> 全文数字口径已统一（体积/内存/工期/fallback 顺序/命中策略）。

## 结论先行

- **做什么**：把独立 Electron 进程（TypeScript ≈9775 行）重写为单文件 Rust 桌宠
  （egui 渲染 + Win32 透明置顶窗），hook 从 Electron-as-Node 换成同一 exe 的 `hook` 子命令。
- **为什么值**：内存 200-300MB → 预计 40-80MB（门禁 ≤100MB）；插件从 ≈380MB（内嵌 Electron dist）
  → **验收线 ≤120MB（实测 ≤60MB 为佳，取决于 WebP 体积，见 §4.4）**；启动 400-800ms → <150ms；
  hook 从挡在每次工具调用前的 Electron 冷启动降为 ~3ms（≤5ms）；Chromium 特有的 Windows 坑
  （遮挡停帧、后台节流、asar、ICU 哨兵等）整体消失。
- **代价**：总投入约 **6-8 周**（Tauri 路线 3-4 周，但留下引擎占用）。`src/shared` 纯逻辑
  1932 行 + 渲染端 1919 行 + 设置页 1250 行要移植/重写为 Rust——好在 **1075 行纯逻辑
  单测就是现成的移植规格**（9 个 `*.test.ts` 逐条转译为 Rust 单测，契约数字一个不改）。
- **止损点**：**Phase 0（Rust hook 先行）**先拿独立收益；**Phase 1（egui 透明窗 POC，3-5 天）**
  是门禁。egui 在 Windows 有透明/置顶的已知上游 bug（emilk/egui#4451 glow 透明黑窗、
  #4458 always_on_top 显示异常），踩死且无 workaround 则切备胎路线（winit + Win32
  `UpdateLayeredWindow` 分层窗自绘）；若实测内存改善有限（>100MB），可降级回 Tauri 方案，
  Phase 0 的 Rust hook 不受影响、仍然保留。
- **环境前置（2026-12-24 本机核查）**：ffmpeg 已装（`D:/Program Files/ffmpeg`）、系统已有
  `上首软糖体.ttf` / 微软雅黑 / Noto Sans SC 等中文字体；**没有 Rust 工具链（rustup/cargo），
  VS 18 已装但缺 MSVC C++ 工作负载**——动工前必须先装 rustup + VS「使用 C++ 的桌面开发」；
  网络不稳时走本机代理 `127.0.0.1:10808`。

---

## 1. 背景与动机

现状（v0.2.7 插件 / 0.1.1 包）：独立 Electron 进程 + ZCode 插件（7 个 hook 事件联动），
渲染端是原生 DOM（无框架），主进程 921 行 TypeScript。痛点：

| 痛点          | 现状数据                                                                                                                   |
| ------------- | -------------------------------------------------------------------------------------------------------------------------- |
| 内存占用      | Electron 主+渲染 ≈200-300MB RSS                                                                                            |
| 插件体积      | `build:plugin` 拷贝整个 Electron dist ≈350MB，每份市场缓存 ≈380MB 且按版本从不清理                                         |
| **hook 延迟** | hook 挡在每个 ZCode 工具调用前（timeoutMs=2500），现以 `ELECTRON_RUN_AS_NODE` 冷启动 Electron 当 Node 用，每次几十上百毫秒 |
| 启动速度      | Electron 冷启动 400-800ms                                                                                                  |
| 易碎面        | 注释里记录的 16 条 Windows 特有坑，约半数源自 Chromium/Electron 行为                                                       |

动机排序：**内存/体积 > 性能（尤其 hook 链路）**。dsh-pet 不在范围内；Windows 优先。

## 2. 路线对比与选型

|                      | Electron 现状                                   | Tauri v2 / WebView2                         | **纯 Rust (egui)** ✅                                                                  |
| -------------------- | ----------------------------------------------- | ------------------------------------------- | -------------------------------------------------------------------------------------- |
| 内存 RSS             | 200-300MB                                       | 80-150MB                                    | **40-80MB**（经验估算，Phase 1 实测校准，门禁 ≤100MB）                                 |
| 分发                 | ≈350MB runtime                                  | exe ~10MB + 依赖系统 WebView2               | **单 exe ≈15-25MB，零运行时依赖**                                                      |
| 插件包               | ≈380MB                                          | ≈30MB + WebView2                            | **50-140MB（WebP 素材占大头，Phase 2 实测定；验收 ≤120MB，争取 ≤60MB）**               |
| 启动                 | 400-800ms                                       | 200-400ms                                   | **<150ms**                                                                             |
| hook 开销/次         | Electron-as-Node 冷启动                         | 可换 Rust exe ~5ms                          | 同左，**~3ms（≤5ms）**                                                                 |
| Chromium 坑          | 16 条全有                                       | 约半数仍在                                  | **遮挡停帧/节流/asar/ICU/http-cache 等全部消失**                                       |
| 命中精度             | DOM hover（要 `forward:true`，矩形 `.pet-hit`） | 矩形近似（WebView2 无 forward 等价物）      | **先保矩形 `HIT_BOX` parity**；RGBA 在手的像素级 alpha 命中列为 parity 后可选增强      |
| 动画解码             | Chromium 白送 VP9-alpha                         | WebView2 alpha 合成待 POC（社区有失败反馈） | **自己解码**：构建期转动画 WebP，运行时纯 Rust 解帧；不达标切 FFmpeg/libvpx 动态库备胎 |
| shared/renderer 复用 | —                                               | TS 原样保留（工作量为零）                   | **必须移植成 Rust**（有单测当规格）                                                    |
| 设置页               | HTML 1250 行                                    | 原样保留                                    | 重写为 egui 控件（6 分区全量 + 超期保底）                                              |
| 工作量               | —                                               | 3-4 周                                      | **6-8 周**                                                                             |

**为什么选纯 Rust**：动机是内存/体积，Tauri 路线保留 WebView2 引擎后内存只剩一半收益；
且桌宠形态（透明窗 + 逐帧 RGBA 合成 + 少量文本）没有一样东西真正需要浏览器引擎。
纯 Rust 还把 Electron 的 IPC 层（preload 25 个桥方法）整个消掉了——单进程架构下
主逻辑与 UI 同进程，函数调用直连（见 §4.2）。

**曾考虑并否决**：Tauri v2（内存收益不够彻底）；winit+分层窗口全手绘作为 egui 路被堵死时的
备胎（见 §7，UI 自绘 +1-2 周）；继续 Electron 只换 Rust hook（hook 收益拿到了，体积/内存痛点原样）。

**选型细则（已定）**：

| 需求          | 选型                                                                                                 | 说明                                                                                                                                                                                                                                                                                                                |
| ------------- | ---------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| GUI 框架      | `egui`/`eframe`，**优先 wgpu 后端**                                                                  | glow 有 #4451 透明黑窗风险；`transparent(true)` + `decorations(false)` + `always_on_top` + `taskbar(false)` + `shadow(false)` + `focusable(false)`（置顶不抢焦点；设置窗为普通可聚焦窗）。Win32 补丁用 `windows` crate：`WS_EX_NOACTIVATE \| WS_EX_TOOLWINDOW`、`SetWindowPos(HWND_TOPMOST)`、`WM_NCHITTEST` 子类化 |
| 动画解码      | **构建期 ffmpeg → 动画 WebP；运行时 `image-webp 0.2` `into_frames()`**（纯 Rust，备选 `zenwebp`）    | **不走 libvpx/matroska**（容器解析不成熟）；fallback 顺序见 §4.4：① FFmpeg/libvpx 动态库解原 webm（+15-25MB，素材零改动）→ ② 帧包格式（原始帧+zstd，估 150-340MB）                                                                                                                                                  |
| 帧缓冲        | 解码 worker 线程 + **4-8 帧环形缓冲** + PTS 节拍（按 clip 30fps，`ControlFlow::WaitUntil` 到下一帧） | **不用无字节上限的 LRU**：单段 156 帧 × 0.9MB 解码帧就 ~140MB；如需缓存只给字节预算                                                                                                                                                                                                                                 |
| HTTP bridge   | `tiny_http` 或 `std::net` 同步线程 + `mpsc` 给事件循环                                               | 3 个端点不值得引 axum/hyper/tokio；端点/白名单/1MiB 上限/静默 200 照搬                                                                                                                                                                                                                                              |
| 托盘/菜单     | `tray-icon` + `muda`                                                                                 | 与 Tauri 同源的独立 crate，不引 Tauri                                                                                                                                                                                                                                                                               |
| SQLite        | `rusqlite`（bundled，只读）                                                                          | 唯一接受的 C 依赖（~1MB，无 DLL）；语义照 `usage-watcher.ts`                                                                                                                                                                                                                                                        |
| 文件对话框    | `rfd`                                                                                                | 对齐多选 `.webm` / 选套件目录                                                                                                                                                                                                                                                                                       |
| 单实例        | 命名互斥体（`CreateMutexW` + `ERROR_ALREADY_EXISTS`）                                                | 对齐 `requestSingleInstanceLock` + 二实例唤起显示                                                                                                                                                                                                                                                                   |
| 探活          | `CreateToolhelp32Snapshot`（TOOLHELP32）查找 ZCode.exe，保留 `tasklist` 语义兜底                     | `ZCODE_PET_OWNER_PID` 语义不变                                                                                                                                                                                                                                                                                      |
| 打开文件/目录 | `ShellExecuteW`/`open` crate/`explorer` 直调                                                         | 对齐 `shell.openPath` / `showItemInFolder`                                                                                                                                                                                                                                                                          |
| hook          | **同一 exe 的 `hook` 子命令**（argv 判断，不必引 clap）                                              | 单文件分发、~3ms；若 GUI 子系统读写管道有坑则退回同 workspace 的 `zcode-pet-hook.exe`                                                                                                                                                                                                                               |
| 字体/文本     | `assets/上首软糖体.ttf`（已有）+ 回退微软雅黑 / Noto Sans SC                                         | egui 默认字体不含中文；emoji 先试 egui 自带字体，不行就把设置页图标/角标 emoji 换矢量图标                                                                                                                                                                                                                           |
| 配置解析      | 移植 `stripJsonc` + `serde_json`                                                                     | 不引 jsonc crate，去注释/校验/合并/白名单透传逐条移植                                                                                                                                                                                                                                                               |
| 自检截图      | egui screenshot / 离屏读回                                                                           | 保住 `ZCODE_PET_SHOT` / `ZCODE_PET_SHOT_EVENT` / `ZCODE_PET_SETTINGS_SHOT` / `ZCODE_PET_SETTINGS_PANE` 原 env 名与退出语义                                                                                                                                                                                          |
| 单测          | `cargo test`                                                                                         | 9 个 `*.test.ts`（1075 行）逐条转译，契约数字一个不改；`Date.now()`/`Math.random()` 改注入时钟/RNG                                                                                                                                                                                                                  |

## 3. 现状盘点（重构输入）

### 3.1 模块与行数（总 ≈9775 行）

| 模块            | 行数                    | 内容                                                                                                                                                                     | 去向                                     |
| --------------- | ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ---------------------------------------- |
| `src/main/`     | 2202                    | index.ts 921、user-assets 289、usage-watcher 268、bridge 176、config-store 186、preload.cjs 153、geometry 82、remove-tree 69、blackbox 58                                | **重写为 Rust**（唯一硬重写面）          |
| `src/shared/`   | 1932 非测试 + 1075 测试 | physics 425、config 336、zcode-state 256、token-speed 160、user-assets 155、displays 101、motion 96、plugin-cache 88、actions 75、lifecycle 51、pickers 40、constants 37 | **移植为 Rust**，单测同步转              |
| `src/renderer/` | 1919 TS + 990 HTML      | pet.ts 1051、settings.ts 489、renderer.ts 313、index.html/settings.html                                                                                                  | **改写为 egui 模式**（逻辑照搬，载体换） |
| `scripts/`      | 1183                    | brand-electron 256、port-glm-assets 225、build-plugin 189、clean-plugin-cache 176、install-plugin 169、check-assets 89、build 79                                         | **大半消失**，保留素材链/安装链改写      |
| `plugin/`       | 474                     | notify.mjs 269、hooks.json 88、launch.cmd、pet.md                                                                                                                        | **重写为 exe 子命令**                    |

### 3.2 运行链路（必须逐条对齐的契约）

```
ZCode hook (7 事件) → notify.cmd → Electron-as-Node notify.mjs
  → POST http://127.0.0.1:7411/event（800ms 超时；stdout 必须为空、永远 exit 0）
  → main/bridge.ts 白名单校验（7 事件、body ≤1MiB、未知事件静默 200）
  → webContents.send('pet:zcode-event')
  → renderer/renderer.ts onZcodeEvent → shared/zcode-state.ts reduceEvent（状态机）
  → pet.setWorkMode/play/say（换动画 + 气泡）
```

其余链路：`GET /state`（`/pet` 斜命令用，含 `lifecycle:{bound,ownerPid}`）、`POST /act`
（动作点播）；SessionStart 投递失败时 hook detached 拉起桌宠（清理 `ELECTRON_RUN_AS_NODE`/
`NODE_OPTIONS`，设置 `ZCODE_PET_BOUND_TO_ZCODE=1`）；`ZCODE_PET_BOUND_TO_ZCODE=1` 时 PID 看门狗
每 2s `tasklist` 探活，连续 3 次找不到 ZCode.exe → 退出，EPERM 按存活处理
（`shared/lifecycle.ts:31-51` 是纯函数）；`ZCODE_PET_OWNER_PID` 显式绑定时不重扫、死了即退。

### 3.3 关键机制

- **动画**：640×360 VP9-alpha webm，两个 `<video>` A/B 双缓冲防切帧黑闪
  （`pet.ts:217-228`）；CSS `opacity` 0.18s 交叉淡入；`loop=false` + `ended` 事件驱动续播链，
  10s 看门狗强制续链防僵死（`pet.ts:47-57, 311-315`）；playToken 代际失效旧回调（272-292）；
  切前台等 `playing` 事件确认真正起播（289-298）。**方向性素材自带左右两份，播放即隐含朝向，
  绝不叠 scaleX**。`pendingFlip` 在 turn 动画播完后翻转；工作模式期间空闲链早退。
- **物理**：`shared/physics.ts` 纯计算（拖拽弹簧 `SPRING_K=200/SPRING_C=30`、抛掷积分、
  初速估计、漫游、squash），渲染端 rAF 逐帧调用，每帧 `setBounds` 上报主进程挪窗口（DIP，
  **禁止再乘 scaleFactor**）。拖拽用固定 `dt=1/60`，抛掷用真实 dt 且上限 0.05s，
  位移 8px 子步最多 64 步，逐屏 AABB + 邻屏探测（`throwStepRegion`）。
- **点击穿透双通道**（`index.ts:688-717`）：默认整窗穿透（`forward:true` 让 DOM 能收到
  hover 以翻回可交互）；`interactive`（命中区悬停）+ `inputBusy`（拖拽/菜单中绝不翻回）。
  命中区是矩形 `HIT_BOX={x0:200,y0:50,x1:440,y1:335}`（640×360 画布坐标，按尺寸换算）。
- **窗口**（`index.ts:461-499`）：无边框、透明、不可 resize/minimize、skipTaskbar、
  `alwaysOnTop('screen-saver')`、无阴影、背景全透明、不抢焦点；`setVisibleOnAllWorkspaces`。
  初始位置：上次位置夹回现存工作区，否则按 `anchorPixel` 角落锚定主屏。
- **托盘**（`index.ts:536-644`）：显隐 / 回到初始位置 / 换个动作（随机 + `mergeMenuActions`
  子菜单）/ 转个身 / 设置… / 重载配置 / 打开 ZCode（找不到则禁用）/ 退出。
  ZCode 路径探测顺序：配置 `zcodeExe.trim()` → `ZCODE_EXE` → `D:\Program Files\ZCode\ZCode.exe`
  → `C:\Program Files\ZCode\ZCode.exe` → `%LOCALAPPDATA%\Programs\ZCode\ZCode.exe`。
- **用量监听**（`usage-watcher.ts`）：`node:sqlite` 只读轮询 ZCode 落库
  `~/.zcode/cli/db/db.sqlite`（`ZCODE_HOME` 可覆盖），readOnly + timeout 2000 + 5s 重开退避，
  2.5s 周期，Stop 事件 `poke()`；对库零写入。`model_usage` 盯最新完成行（实时速度），
  `turn_usage` 盯最新完成行（轮汇总）；启动对齐期不发样本。
- **素材**：`pet://assets/` 自定义协议回源文件，回落链 散装 → 套件 → 内置
  （`index.ts:306-322`），每请求即时查盘（无缓存），`resolveUnder` 防穿越（根补尾分隔符再比前缀）；
  导入/删除走 user-assets（含中文路径安全删除 `removeTree`）。
- **自检**：`ZCODE_PET_SHOT` / `ZCODE_PET_SHOT_EVENT` 渲染完成后注入假事件、等 1200/2500ms
  抓窗内截图再退出；`ZCODE_PET_SETTINGS_SHOT` / `ZCODE_PET_SETTINGS_PANE` 打开设置窗切分区、
  等 900ms 截图退出（`index.ts:378-405, 501-528`）。
- **单实例 / 缓存清理 / 黑匣子**：`requestSingleInstanceLock` 二实例唤起；启动时清扫同级严格
  更旧的版本目录（目录名即版本，不用 app 版本；`removeTree` 后序重试 + 复核）；日志写
  `<userData>/zcode-pet.log`，`ZCODE_PET_LOG=0` 关闭，启动超 5MiB 轮转为 `.1`。

### 3.4 十六条 Windows 坑的去向

| #   | 坑                                          | 纯 Rust 下                                                                                     |
| --- | ------------------------------------------- | ---------------------------------------------------------------------------------------------- |
| 1   | 全屏遮挡停帧（CalculateNativeWinOcclusion） | **消失**（无合成器）                                                                           |
| 2   | 置顶透明窗被节流 1-4fps                     | **消失**                                                                                       |
| 3   | DIP vs 物理像素                             | **保留**，收口点唯一化（内部只用 DIP；Win32 边界按每屏 DPI 换算，收口 `platform/monitors.rs`） |
| 4   | `pet://` 空 host 折叠                       | 消失（无协议层，直接读文件）                                                                   |
| 5   | 路径穿越 `<root>2` 绕过                     | **保留**，Rust 侧同样补尾分隔符再比对                                                          |
| 6   | Node rmSync 中文路径静默假成功              | 消失（std::fs 无此 bug；删除后仍 `exists` 复核并保留重试语义）                                 |
| 7   | asar 虚拟文件系统                           | 消失                                                                                           |
| 8   | ELECTRON_RUN_AS_NODE 继承污染               | 消失                                                                                           |
| 9   | ICU 哨兵文件                                | 消失                                                                                           |
| 10  | exe 文件锁（改名/rcedit EPERM）             | 消失（不再改姓）                                                                               |
| 11  | `.cmd` 必须 CRLF                            | 消失（hook 直接指 exe；`launch.cmd`/`notify.cmd` 保留最小壳或整体删除）                        |
| 12  | 设置窗黑窗期                                | **变体**：egui 首帧行为需 POC 观测（先建后显）                                                 |
| 13  | 右键菜单出屏被 OS 裁剪                      | **保留**，沿用 `shared/displays.ts` 的 `windowViewport` 夹取逻辑                               |
| 14  | 多屏空洞/角落锚定                           | **保留**，`displays.ts`/`motion.ts`/`physics.ts` 逻辑原样移植                                  |
| 15  | file:// HTTP 缓存陈旧                       | 消失（无 HTTP 缓存层）                                                                         |
| 16  | 插件缓存死重                                | 大幅减轻（每份从 ≈380MB 降到 ≤120MB，争取 ≤60MB），清理逻辑保留                                |

### 3.5 已知现状瑕疵（等价移植、用测试钉住，不在重构里改手感）

| 位置                        | 现状                                                                                                 | 重构处理                                                                             |
| --------------------------- | ---------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------ |
| `src/shared/physics.ts:392` | `throwStepRegion` 里 `cy` 误用 `next.x`（应为 `next.y`）                                             | 原样移植并加注释/测试钉住；修手感另开改动                                            |
| `pet.ts:436`                | 实际拖拽阈值硬编码 4px，`DRAG_THRESHOLD=5` 未使用                                                    | 保持 4px 行为（测试钉住）                                                            |
| `main/geometry.ts` 头注释   | 注释称返回物理像素/提到 `setZoomFactor`，实现直接返回 Electron 的 DIP bounds，全仓无 `setZoomFactor` | Rust 侧统一为「内部 DIP，Win32 边界换算」                                            |
| `main/index.ts` 自检        | `ZCODE_PET_SETTINGS_SHOT` 未设 `PANE` 时 `switchPane` 为 `undefined`，不进入截图/退出链              | 移植时保持等价行为并记录（或明确改成默认首分区，需单独拍板）                         |
| `notify.mjs` 与 `bridge.ts` | hook 读 `ZCODE_PET_PORT`，但主进程桥固定 7411                                                        | 保持 7411 契约；hook 环境变量兼容保留                                                |
| `main/index.ts:491` 注释    | 注释说"不抢焦点"，但未显式设置 `focusable:false`                                                     | Rust 侧显式不抢焦点（`focusable(false)`/`WS_EX_NOACTIVATE`），POC 验证鼠标事件仍正常 |

## 4. 目标架构

### 4.1 技术栈选型

见 §2「选型细则」表（egui/wgpu、WebP、tiny_http、tray-icon/muda、rusqlite、rfd、命名互斥体、
TOOLHELP32、hook 子命令、字体、配置解析、截图自检、cargo test）。

### 4.2 进程模型：单进程，IPC 层整体消失

Electron 的 main/renderer 是两个进程 + preload contextBridge（25 个桥方法）。纯 Rust
**只有一个进程**：HTTP 桥线程、托盘、看门狗、解码线程、egui UI 同进程，事件走内存通道：

```
HTTP 桥线程 /event → mpsc → egui update loop → reduceEvent（Rust 版）→ 动画/气泡状态
托盘/菜单        → 同一条命令通道（mpsc 或直接调用）
解码 worker 线程 → 帧环（4-8 帧）→ update loop 上传纹理
每帧物理         → update loop 内直接算 → ViewportCommand::OuterPosition 挪窗（不再有 IPC setBounds）
用量轮询线程     → mpsc → TokenSpeedSample → 角标
```

`preload.cjs` 的桥方法、`additionalArguments` 首屏注入、`pet://` 协议全部不需要了——
首屏几何/配置/状态就是启动时的普通函数参数。`/state` 的状态快照由 stage 直接写共享状态
（`last_status`）供桥线程读取。

**Crate 布局**（同一仓库分支 `rust-native`，Electron 代码留到 Phase 5 切换前）：

```
rust/
  Cargo.toml                # workspace
  crates/
    core/                   # 原 src/shared 纯逻辑 + 9 个测试文件移植（无平台依赖）
      src/*.rs
    pet/                    # zcode-pet.exe
      src/main.rs           # 入口 + `hook` 子命令分发
      src/app.rs            # 事件循环、事件路由、命令处理（原 renderer.ts + index.ts 编排）
      src/platform/         # Win32：窗口样式/DPI/多屏/命中穿透/托盘/单实例/进程/对话框
      src/video/            # 解码线程 + 帧环 + 后端（webp / ffmpeg）
      src/stage/            # 原 pet.ts：动画链/气泡/菜单/拖拽抛掷/挤压/朝向/速度角标
      src/settings/         # 原 settings.html/ts：6 分区（egui）
      src/services/         # config_store / user_assets / bridge / usage / log / plugin_cache / screenshot
```

`assets/`、`plugin/`、`scripts/` 保持在原位置；Node 脚本仅作开发/打包期工具（不随包发行）。

### 4.3 API 映射表（重构时逐条核对）

| Electron（现位置）                                                                                     | Rust 等价                                                                                                                                                                                                                                              |
| ------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `BrowserWindow{transparent,frame:false,skipTaskbar,alwaysOnTop,hasShadow:false}`（`index.ts:461-489`） | `ViewportBuilder::with_transparent().with_always_on_top().with_decorations(false)` + winit skip taskbar + `with_focusable(false)`；原生补丁 `WS_EX_NOACTIVATE\|WS_EX_TOOLWINDOW`、`SetWindowPos(HWND_TOPMOST)`                                         |
| `setAlwaysOnTop(true,'screen-saver')`（`index.ts:494`）                                                | winit 置顶；跨「screen-saver 层级」语义 POC 观测，不足则 `SetWindowPos(HWND_TOPMOST)` 兜底                                                                                                                                                             |
| `setIgnoreMouseEvents(true,{forward:true})`（`index.ts:497,713-717`）                                  | **`WM_NCHITTEST` 子类化**返回 `HTCLIENT`/`HTTRANSPARENT` + 光标轮询 `GetCursorPos`（60-120Hz，仅窗口可见时）对 `hitBoxIn` 判定；`interactive`/`inputBusy` 语义照搬（busy 期间强制 `HTCLIENT`）。不做全屏低级鼠标钩子；`WS_EX_TRANSPARENT` 切换作为备选 |
| `screen.getAllDisplays/getPrimaryDisplay` + 热插拔（`geometry.ts:36-37`、`index.ts:412-414`）          | `EnumDisplayMonitors`/`GetMonitorInfoW` + `WM_DISPLAYCHANGE`/`WM_DPICHANGED`；保留 `areas/workAreas/panels/hull/primaryIndex/topInsetRatio`                                                                                                            |
| `setBounds` 逐帧（`index.ts:658-669`）                                                                 | `ViewportCommand::OuterPosition` 或 `SetWindowPos(SWP_NOSIZE\|SWP_NOZORDER\|SWP_NOACTIVATE)`，坐标四舍五入；**DIP→物理换算收口 `platform/monitors.rs` 一处**                                                                                           |
| `protocol.handle('pet')`（`index.ts:295-334`）                                                         | 直接 `std::fs` 读文件 + 路径穿越防护（坑 #5 规则保留）+ 每请求查盘三层回落                                                                                                                                                                             |
| `app.requestSingleInstanceLock`（`index.ts:249-259`）                                                  | 命名互斥体 + 二实例转发唤起显示                                                                                                                                                                                                                        |
| `Tray`/`Menu`/`nativeImage`（`index.ts:536-644`）                                                      | tray-icon + muda；动态子菜单/禁用态/左键显隐/tooltip；Windows 图标 HICON（缺失回落占位圆点）                                                                                                                                                           |
| `dialog.showOpenDialog`（`index.ts:828-874`）                                                          | rfd（多选 `.webm` / 选目录，owner HWND）                                                                                                                                                                                                               |
| `node:http` bridge（`bridge.ts`）                                                                      | `tiny_http`/同步线程：`POST /event`（7 事件白名单、1MiB 上限 413、未知事件静默 200）、`GET /state`（含 lifecycle）、`POST /act`                                                                                                                        |
| `node:sqlite` DatabaseSync 只读（`usage-watcher.ts:23,142`）                                           | rusqlite `open_with_flags(SQLITE_OPEN_READ_ONLY)` + `busy_timeout(2000)` + 5s 重开退避；SQL 照搬；Stop poke                                                                                                                                            |
| `execFile tasklist` 探活（`index.ts:136-148`）                                                         | `CreateToolhelp32Snapshot` 找 `ZCode.exe` 最小 PID（或保留 tasklist 执行）；EPERM 按存活；保留 `parsePid`/`pickZCodePid` 测试向量                                                                                                                      |
| `process.kill(pid,0)`（`index.ts:125-133`）                                                            | `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `GetExitCodeProcess`（注意 PID 复用/权限）                                                                                                                                                          |
| `capturePage` / `executeJavaScript` 自检（`index.ts:378-405,501-528`）                                 | egui screenshot / 帧缓冲离屏读回；设置页分区通过内部状态直切，不靠 JS；保住 4 个 env 名                                                                                                                                                                |
| `webContents.send` 事件下发（`index.ts:344,351,...`）                                                  | mpsc 通道 → update loop 消费（事件/托盘动作/配置/用户动画/速度样本/显示几何）                                                                                                                                                                          |
| `app.getPath('userData')`                                                                              | `%APPDATA%\zcode-pet`（`dirs`/已知文件夹 API）                                                                                                                                                                                                         |
| `shell.openPath`/`showItemInFolder`                                                                    | `ShellExecuteW` / `explorer /select,` / `open` crate                                                                                                                                                                                                   |

### 4.4 素材管线改造

- `scripts/port-glm-assets.mjs` 末端加一步：VP9-alpha webm → **动画 WebP**
  （`ffmpeg -c:v libwebp`，alpha 保留；ffmpeg 已是管线依赖，构建期做，运行时零负担）。
  WebP 保持为派生格式，webm 仍是源；`scripts/check-assets.mjs` 的引用名核对、回落链
  （散装→套件→内置）、`animations.*` 配置名全部不变——换的只是文件格式，不是命名契约。
- **体积账（2026-12-24 核算）**：24 段 × 约 5.2s × 30fps ≈ **3744 帧**；按 640×360 动画
  WebP **10-30KB/帧** → 素材 **37-112MB**，加 exe 15-25MB → **插件约 50-140MB**。
  原稿「15-40MB」不成立，**验收线改为 ≤120MB（实测 ≤60MB 为佳）**。
- **Phase 2 门禁**：测体积对比表 + 逐帧 alpha/premultiply 正确性 + 色彩偏移 + 单帧解码 ms；
  **总素材 >60MB 或解码 >8ms/帧 → 切 R1**。
  - **R1（首选 fallback）**：FFmpeg 动态库（或仅 libvpx）解原 VP9-alpha webm → RGBA，
    动态库 +15-25MB、素材零改动、解码最快（LGPL 动态链接 + 声明）。
  - **R2（次选）**：帧包格式（构建期解码为原始帧 + zstd + 索引）；原始 RGBA ≈3.4GB，
    zstd 后估 150-340MB，只在 R1 不可行时考虑。
### 4.5 源码 → Rust 模块映射

| 现有                                                                                                                  | 去向                                    | 移植要点 / 钉住的契约                                                                                                                                                                                                                                                              |
| --------------------------------------------------------------------------------------------------------------------- | --------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `shared/types.ts`、`constants.ts`                                                                                     | `core/{types,constants}.rs`             | serde 结构体；`CANVAS_H=360`、`FEET_Y=330`、`HIT_BOX{200,50,440,335}`、`DEFAULT_PET_SIZE=462`、`WINDOW_MARGIN_RATIO=0.5`、`BRIDGE_PORT=7411`                                                                                                                                       |
| `shared/zcode-state.ts`                                                                                               | `core/zcode_state.rs`                   | 七事件→七状态；`WORK_STATE_GAP_MS=5000` 滞回（`busyAt` 只停在真正落地时）；`shouldInterrupt`；`describeTool`/`extractTask`/`statusLine`/`truncate`（任务 24、错误 40）；时钟注入                                                                                                   |
| `shared/physics.ts`                                                                                                   | `core/physics.rs`                       | `SPRING_K=200/SPRING_C=30`；`THROW_SPEED_ANCHOR=1200`、`SLINGSHOT_REF_RATIO=0.6`；死区 500/软上限 3600/峰值权重 0.5/加速度增益 0.6；`GRAVITY=1400/RESTITUTION=0.78/GROUND_FRICTION=2.5`；`MAX_STEP_DT=0.05`；`throwSubsteps` 8px/64；`landingSquash`/`squashScale`；`hitBoxIn`     |
| `shared/displays.ts`、`motion.ts`、`pickers.ts`                                                                       | `core/{displays,motion,pickers}.rs`     | `windowViewport` 夹取（测试锚点 924×722/1920×1040）；`boundingRect`/`indexAtPoint`/`nearestIndex`/`clampPointToRegion`；`planMove`/`anchorPixel`；`rollKind`（fixed 时 turn/move 归零）                                                                                            |
| `shared/actions.ts`、`user-assets.ts`                                                                                 | `core/{actions,user_assets}.rs`         | `MENU_ACTIONS` 17 项中文名 + `FUNCTIONAL_ANIM_LABELS`；`mergeMenuActions`；`packDirName`/`packNameFromDir`/`webmStems`/`isAssetAnimName`/`referencedAnimNames`/`buildAssetItems`（builtin→loose→pack，来源 loose>pack>builtin，标 override）                                       |
| `shared/plugin-cache.ts`、`lifecycle.ts`                                                                              | `core/{plugin_cache,lifecycle}.rs`      | 版本解析/比较/`pickStaleVersionDirs`（只删严格更旧）；`parsePid`（`12abc→12` 语义）、`pickZCodePid`（CSV 取最小 PID、大小写不敏感）                                                                                                                                                |
| `shared/token-speed.ts`                                                                                               | `core/token_speed.rs`                   | `MIN_WINDOW_MS=500`；窗口优先 `completed-firstToken`→`duration-ttft`→`completed-started`；`turnPureSpeedPerSec`/`turnAveragePerSec`；`formatTokens`（842/12.3k/20k/1.2m）、`formatSpeed`（null=`…`、9.4/89 tok/s）——注意 JS `toFixed` 与 Rust 格式化舍入边界，用原测试向量钉死输出 |
| `shared/config.ts`                                                                                                    | `core/config.rs`                        | `stripJsonc`/`parseJsoncText`；`configFieldValid`/`CONFIG_KEYS`/`assertCompleteConfig`/`mergeConfig`（整段替换、非法告警回默认）/`buildUserConfig`（白名单 + 透传，任一非法整包拒绝）                                                                                              |
| `main/config-store.ts`                                                                                                | `services/config_store.rs`              | `config.jsonc`（注释保护白名单写回）+ `state.json`（1.5s 防抖、退出 flush）；用户层读取合并/重载/恢复默认                                                                                                                                                                          |
| `main/geometry.ts`                                                                                                    | `platform/monitors.rs`                  | 逐屏 `workArea`/`bounds`/`hull`/`primaryIndex`/`topInsetRatio`；内部 DIP 单一坐标模型                                                                                                                                                                                              |
| `main/user-assets.ts`、`remove-tree.ts`                                                                               | `services/user_assets.rs`               | 每请求查盘 `webmRoots`；`rescan`；`importLoose`/`importPack`（平铺拷贝、同名覆盖、imported/replaced/skipped 计数）；`deleteLooseAnim`/`deletePackAnim`/`deletePack`；删除后 `exists` 复核                                                                                          |
| `main/usage-watcher.ts`                                                                                               | `services/usage.rs`                     | SQL 照搬（`CALL_SQL`/`TURN_SQL`）；只读打开、busy timeout 2000、2.5s 轮询、首拍对齐不发、5s 重开退避、查询失败弃句柄、Stop poke、`ZCODE_HOME` 覆盖；始终启动（不受 `tokenSpeed.enabled` 控制）                                                                                     |
| `main/bridge.ts`                                                                                                      | `services/bridge.rs`                    | 仅 127.0.0.1:7411；`/state` 无快照返回 `{ok:false,reason:'renderer-not-ready'}` + lifecycle；`/act` 点播；`/event` 接受 `{event,payload}` 或顶层 `hook_event_name`，白名单 7、未知 200 ignored、1MiB 上限 413                                                                      |
| `main/blackbox.ts`                                                                                                    | `services/log.rs`                       | `<userData>/zcode-pet.log`；`ZCODE_PET_LOG=0` 关闭；启动超 5MiB 轮转 `.1`；只记 warn/error；不接管 panic 语义（可选 hook 仅写日志）                                                                                                                                                |
| `main/index.ts`、`preload.cjs`                                                                                        | `app.rs` + `platform/win.rs` + `stage/` | 窗口/托盘/设置窗/单实例/探活/缓存清扫/显示热插拔/黑匣子/截图 env（见 §4.6）；IPC 与 `pet://` 删除                                                                                                                                                                                  |
| `renderer/renderer.ts`                                                                                                | `app.rs` 路由 + `core`                  | 状态→动画/气泡/角标路由；`/act` 点播映射（hello/dance/sleep/work/wait/celebrate/flip/replay/reset/play/preview）；托盘动作；气泡时长与 sticky；速度角标门控                                                                                                                        |
| `renderer/pet.ts` + `index.html`                                                                                      | `stage/`（egui 自绘）                   | A/B 动画、动画链、气泡、菜单/动作页、拖拽抛掷/漫游/挤压、命中区、朝向、位置上报、配置热应用（见 §4.6）                                                                                                                                                                             |
| `renderer/settings.html` + `settings.ts`                                                                              | `settings/`（egui）                     | 6 分区：尺寸与位置 / 动画与形象 / 拖拽抛掷手感 / 空闲动作权重（占比条）/ 状态文案（7 档草稿+句数徽标+空档预警）/ ZCode；保存/恢复默认/打开配置文件夹/dirty/错误文案；素材管理；confirm 模态                                                                                        |
| `plugin/hooks/notify.mjs`、`*.cmd`、`hooks.json`                                                                      | `pet` 的 `hook` 子命令 + 新 `.cmd`      | 见 §4.6 hook 契约；hooks.json 7 事件与 `timeoutMs:2500` 不变                                                                                                                                                                                                                       |
| `scripts/build.mjs`、`brand-electron.mjs`、asar 逻辑                                                                  | 删除                                    | Electron 专属；exe 图标改 cargo 资源编译期嵌入                                                                                                                                                                                                                                     |
| `scripts/build-plugin.mjs`、`install-plugin.mjs`、`clean-plugin-cache.mjs`、`check-assets.mjs`、`port-glm-assets.mjs` | 更新（Node）                            | 插件布局改为 exe + assets（无 runtime/asar）；脚本路径与格式适配；素材链加 WebP 步（或单独脚本）                                                                                                                                                                                   |

### 4.6 关键行为契约（实现清单）

#### 窗口与多屏

- 尺寸：`size = petDipSize(scale) = 462*scale/100`，`margin=round(size*0.5)`，窗宽
  `size+2*margin`、窗高 `round(size*9/16)+2*margin`；命中框 `hitBoxIn(size,bottomPad)`。
- 无边框透明置顶、不占任务栏、不抢焦点、无阴影、背景全透明；默认整窗穿透，仅命中框可交互；
  `inputBusy`（拖拽中/菜单开）优先于 `interactive`。
- 初始位置：`state.lastPosition` 存在则 `clampPointToRegion` 夹回现存工作区并减 margin；
  否则 `anchorPixel` 按配置角落锚定主屏；`persistPosition=false` 时不持久化。
- 显示器增删/指标变化 → 重算几何并更新 stage 的 space，位置夹回并上报；菜单夹取用
  `windowViewport(win, area)`。
- 设置窗：约 700×540（最小 620×500），标题「ZCode 桌宠 · 设置」，单例（已有则 show+focus）；
  普通可聚焦窗，先建后显。

#### 动画链（stage/anim）

- `play(name, once)`：`playToken` 代数递增并取消旧回调/看门狗；`lastAnim=name`；方向性素材
  `moveLeft/moveRight` 自动置 facing（不叠镜像）；先在隐藏缓冲解码并**等首帧就绪**再切前台，
  0.18s alpha 交叉淡入（避免黑帧）；`once=false` 循环（EOF 重开解码器），`once=true` 在
  `Ended` 时走 `onAnimEnded`；`ONCE_WATCHDOG_MS=10000` 无进展强制续链；素材缺失保留旧画面并
  `log::error` 点名查过的根。
- `onAnimEnded`：`pendingFlip` → 翻转朝向；`workMode && workAnim` → 重播工作动画（once）；
  否则 `pickNextChain()`：`rollKind(roll, animationWeights)` 抽 idle/turn/move/action；
  action 从 `randomActions` 过滤 `facing==='right' && noMirror.includes` 后随机；turn 置
  `pendingFlip` 并播 `animations.turn`；move 走 `wander()`；idle 走 `enterIdle()`。
- 工作模式：`setWorkMode(on, anim?)` 只改标志/动画名；工作期间 `pickNextChain/enterIdle` 早退；
  解锁后当前动画播完经 `onAnimEnded` 回空闲链。
- 朝向：默认 `left`；`videoBox` 镜像作用于视频纹理区域，不作用于命中区/气泡；`flipFacing()`
  立即翻转并清 `pendingFlip`，上报持久化。

#### 气泡与速度角标

- `say(text, duration=4000, kind='', sticky=false)`：清除旧定时器；更新文本/类型；
  `!sticky && duration>0` 定时收起。时长规则：thinking/working/result/waiting 为 sticky
  （duration=0）；done/error 10000ms；idle 4000ms；启动弹一次 `statusLine(initialStatus())`
  4000ms。
- 样式：stage 内水平居中，`bottom: calc(100% - size*0.108)`；`width:max-content`、
  `min-width: f*5.7143`、`max-width: min(f*16, 100%)`，`--f=round(size*0.0455)`；白底 94%
  透明、`line-height:1.6`、圆角、阴影、底部倒三角、0.25s 淡入淡出、`pointer-events:none`、
  `white-space:normal`、`overflow-wrap:break-word`；kind：`is-waiting` 橙
  `rgba(255,243,224,.96)`、`is-error` 红、`is-done` 绿（由 `bubbleKind()` 映射）。
- 角标：`--f=round(size*0.04)`；Rust 版文本框底边贴视频盒底边（落在 `FEET_Y`→画面底的
  留白内；原 `top: calc(100% - size*0.045)` 口径在 Rust 里要按半行高算，不能把整行 `f`
  当偏移，否则贴工作区底边站立时被任务栏切掉下半截），并夹进当前屏工作区防屏幕边裁切；
  sticky 档显示实时 `⚡ formatSpeed(tokPerSec)`，done 档显示
  `⚡ formatTokens(tokens) tok · formatSpeed(tokPerSec)`，其余隐藏；`turnKey` 换轮/作废旧
  final；`tokenSpeed.enabled=false` 隐藏；`phase` 与样本处理照 `renderer.ts:110-142`。
- 状态快照（`/state`）：`{ok:true, state, tool, error, event, line, at, tokenSpeed}`。

#### 菜单、动作选择页与点击回应

- 右键菜单（命中区上触发）：打个招呼（wave+「你好呀」2s）/ 换个动作 / 摸摸头
  （emotion-starry+挤压）/ 转个身（flipFacing+「咦，这边？」）/ 分隔线 / 回到初始位置 /
  设置… / 隐藏我。
- 动作选择页：随机来一个 / 分隔线 / 两列网格（`menuActions`，内置 17 项带中文名 + 用户动画
  以文件名当 label 追加）/ 分隔线 / 返回。`playAction(anim,label)` 播 once + 气泡 label 1.8s。
- 自绘 egui 浮层（不用系统 popup 菜单）：贴光标（四边留 4px）、按窗口∩屏工作区夹取、
  `maxHeight=max(120, vp.height-8)` 内部滚动、主菜单 6s / 选择页 12s 自动收起、点菜单外
  关闭、打开期间 `inputBusy=true` 且整窗可交互；窗口外点击用 `GetAsyncKeyState` 轮询补关。
- 左键点击（未移动且按下 <400ms）：从 `clickResponses` 随机播一次 + `squash(0.72,220)` +
  `say('嘿嘿',1800)`。

#### 拖拽、抛掷、漫游、挤压

- `pointerdown`：取消抛掷/漫游、`SetCapture`、记抓取偏移、`inputBusy=true`、播
  `animations.drag`、启动拖拽循环（固定 `dt=1/60`，`springStep` 过阻尼弹簧，逐帧上报窗口位置）；
  移动 >4px 判为拖拽；轨迹样本 `{t,x,y}`（屏幕 DIP 指针坐标）按 200ms 窗口裁剪。
- 松手：停顿 >150ms 或速度 <500px/s 视为原地放下；否则 `estimateReleaseVelocity`（150ms 窗口、
  端点均值 0.5 + 峰值 0.5、加速度增益最多 +60%、软上限 3600）→ `startThrow`。
- 抛掷：真实 dt 上限 0.05s，`throwSubsteps`（位移/8px，最多 64）；`throwStepRegion` 逐屏
  AABB（含地面摩擦/反弹/天花板可配置/低速停住）；落地 `|vy|>60` 触发 `squash(0.6,220)`；
  `|vx|<12 && |vy|<12` 或（落地且 `|vx|<30`）→ 清状态回 idle。
- 挤压：`squashScale(u)` 前 45% 缓入下压、后 55% easeOutBack 过冲（上限 1.12）；模型上把「视频
  镜像」与「整舞台 scaleY」分两层（不合并，避免命中区/气泡错位）；新挤压取消旧挤压。
- 漫游：`planMove`（60-220px、边界按身体+margin/工作区并集）→ 1400-3400ms `easeInOutQuad`
  移动 x，方向素材自动设朝向，结束回 idle。
- 持久化：仅 `vx===0 && vy===0` 的帧记录 `boxX/boxY`；`state.json` 1.5s 防抖；退出 flush；
  `resetPosition()` 按配置角落回到主屏工作区并上报。

#### 设置窗口（6 分区）

1. **尺寸与位置**：scale（25-400，滑杆+数字双向同步）、corner 四角、marginX/marginY、
   persistPosition、tokenSpeed.enabled。
2. **动画与形象**：套件下拉（`''=内置`；套件带数量；悬空套件标注「目录不存在」并选中）、
   导入套件、删除套件、导入动画（多选 `.webm`）、素材卡片网格（中文名/文件名、来源徽标
   builtin/loose/pack、override 标「·替换」、预览、删除仅非 builtin）。
3. **拖拽抛掷手感**：gravity（≥0，步进 50）、restitution（0-1，步进 0.01）、
   groundFriction（≥0，步进 0.1）、throwPower（≥0.05，步进 0.05）、ceilingBounce。
4. **空闲动作权重**：wIdle/wTurn/wMove + 占比条（action=max(0,100-三者和)；非法输入回退
   62/10/8）+ 图例。
5. **状态文案**：7 档列表（句数徽标）+ 当前档 textarea（草稿全量保存，空档预警，切档不丢）。
6. **字体**：`fonts.pet` / `fonts.settings` 双槽位下拉（内置 / 系统默认 / 系统字体库）。
- ~~**ZCode**：zcodeExe 输入（留空=自动探测）+ 配置文件路径/状态说明~~——2026-12-25 用户
  要求隐藏（程序已瘦身，不再需要主程序路径 UI）；从 `SettingsPane::ALL` 移除，代码与
  `ZCODE_PET_SETTINGS_PANE=zcode` 自检入口保留，`zcodeExe` 仍可手改 config.jsonc。

- 校验统一在 `core::config`（渲染层不做校验）：`collectPatch` 全量组装；非法返回通用错误
  「有字段不合法（检查数值范围与完整段落），已取消保存」；`animations` 等非表单字段透传；
  `assetPack` 由素材区独占管理（改动即生效，不走保存按钮）。
- 保存成功 → 重新 `getSettings()` 回填 + 提示「已保存，桌宠即时生效」；恢复默认（confirm）
  → 删用户层文件 + 回填 + 刷新素材；打开配置文件夹：文件存在则定位，否则打开目录；
  有未保存修改时显示 dirty 提示；程序化回填不触发 dirty。
- 素材操作：`assets:list`/`import-anims`/`import-pack`（导入即启用）/`set-pack`（校验存在）/
  `delete-anim`（pack 或 loose）/`delete-pack`（删除当前套件时回落内置）/`preview`
  （走 `preview <name>` 通道，带中文 label；不经过点播目录查找）。
- 超期保底：核心设置项 + 暴露配置文件手改；功能不回退的验收按保底口径。

#### 系统服务

- **配置存储**：默认文件是唯一默认源；用户层整段替换；写回走白名单 + 既有手改字段透传；
  `state.json` 与配置分离；托盘「重载配置」= 重读合并 + 推送 + 重扫素材 + 刷新托盘。
- **素材解析**：`webmRoots = [<userData>/animations, <userData>/pets/<pack>-animation]`（按
  assetPack），服务时追加内置目录；每请求查盘（散装→套件→内置）；`rescan` 只在启动/保存/
  重载/恢复默认时跑，供菜单与设置页；删除/导入后推配置刷新；文件被占用时报错文案不变。
- **生命周期**：`ZCODE_PET_BOUND_TO_ZCODE=1` 启用；`ZCODE_PET_OWNER_PID` 显式绑定死则立即退；
  自动绑定每 2s 探活、2s 内不并发扫描、连续 3 次找不到退出、ZCode 重启找到新 PID 自动改绑；
  `ZCODE_PET_OWNER_PID` 非法值忽略。
- **单实例**：第二实例唤起已有实例显示桌宠并退出（不重复启动）。
- **托盘**：左键打开设置页（2026-12-25 改，原为切换显隐）；显隐在右键菜单「隐藏我/显示我」，
  文案随可见状态更新；「打开 ZCode」不可用时禁用并带提示；`退出` 清理后退出。
- **旧版本插件缓存清扫**：自身目录名 `parseVersion` 失败则跳过（源码/发行目录布局）；
  只删严格更旧同级目录；删除用带重试的后序删除并 `exists` 复核；失败记日志下次重试。
- **日志**：`<userData>/zcode-pet.log`，`ZCODE_PET_LOG=0` 关闭；5MiB 启动轮转 `.1`；
  warn/error 落盘（前缀 `[zcode-pet]`），写盘异常全吞。
- **截图自检**：保留 4 个 env；`ZCODE_PET_SHOT` 等 did-finish-equivalent（首帧渲染后）可选注入
  `ZCODE_PET_SHOT_EVENT` 假事件 `{hook_event_name, tool_name:'Bash'}`，1200/2500ms 后写
  PNG 退出；`ZCODE_PET_SETTINGS_SHOT`（配合 `PANE`）切分区 900ms 后写 PNG 退出。
- **hook 子命令**：读 stdin（300ms 兜底）→ JSON 解析，无 `hook_event_name` 静默返回；
  `POST /event {event, payload}`，800ms 超时、不检查响应状态码/响应体、不等响应体；
  仅 `SessionStart` 且投递失败（且未设 `ZCODE_PET_DISABLE_AUTOSTART`）时 detached 启动 GUI
  （`CREATE_NO_WINDOW`、`stdio=ignore`、设置 `ZCODE_PET_BOUND_TO_ZCODE=1`、清理 `NODE_OPTIONS`）；
  日志 `~/.zcode/zcode-pet/hook.log` 保留最后 100 行（仅 SessionStart/失败写）；
  **stdout 严格为空、任何异常吞掉、退出码永远 0**。

## 5. 分阶段实施

### Phase 4 进度记录（2026-12-24，4A + 4B 完成）

`rust/crates/pet`（zcode-pet.exe，182 测试全绿 + clippy 0 告警）已完成的 4A 切片：

- **入口**：main + `hook` 子命令分发（复用 zcode-pet-hook lib；stdout 空、永远 exit 0）。
- **services/bridge.rs**：tiny_http 7411 全契约（/event 双形状+7 白名单+1MiB 413+未知 200
  ignored+坏 JSON 400；/state 快照+not-ready；/act 200/400；其余 404；精确 URL 匹配），9 测试。
- **services/config_store.rs**：默认+用户层合并（整段替换/非法告警回落）、保存白名单重建、
  恢复默认、state.json（1.5s 防抖 tick + flush、persist_position 开关、JS Math.round 语义、
  宽容读回），8 测试。
- **video/**：解码 worker 线程 + 6 帧环形缓冲 + 世代换代（反压/换代丢弃/EOF/once-循环），
  **R1 实测落地：WebP 路线因 image-webp 0.2.5 alpha 混合 u32 溢出 bug（debug panic/release
  色损）彻底出局**，改用 ffmpeg 管道（`-c:v libvpx-vp9` 拿 BlockAdditional alpha、
  `-stream_loop -1` 无缝循环、rawvideo rgba 预乘），6 测试（含真实 webm 解帧 alpha 验证）。
  **运行时依赖 ffmpeg.exe**（本机/素材链已有；Phase 5 换随包 DLL+FFI 或随包 ffmpeg）。
- **stage.rs**：原 pet.ts 状态机移植（play 代际/once 看门狗 10s/on_anim_ended 路由/
  workMode 锁/空闲链权重（noMirror 过滤）/wander 1400+2000r easeInOutQuad/拖拽弹簧
  dt=1/60+4px 阈值/点击回应/say sticky+定时/菜单 6s-12s 自动收起/挤压曲线/朝向+方向素材
  自动设朝向/resetPosition/updateGeometry/applyConfig/命令队列），15 测试。
- **platform.rs**：Win32 补丁（创建期 hwnd：WS_EX_NOACTIVATE|TOOLWINDOW、HWND_TOPMOST、
  WM_NCHITTEST 子类化按物理命中框 HTCLIENT/HTTRANSPARENT、inputBusy 保活）、
  EnumDisplayMonitors 枚举→主屏 DPI 换算 DIP 几何、单实例命名互斥体。
- **app.rs**：egui 0.38 App::ui 主循环 —— 桥事件→reduce_event→statusLine/气泡/速度角标
  门控→stage 路由（renderer.ts 逐条移植）、/act 点播、左键拖拽/点击、右键自绘菜单
  （主菜单+动作选择页 2 列网格）、帧节拍 PTS、命令排水（OuterPosition 挪窗/解码请求/
  位置朝向持久化）、透明清屏、上首软糖体+Noto 兜底字体。
- **真机端到端验证（2026-12-24）**：真实 ZCode 事件流经 0.2.8 hook exe → Rust 桥 →
  状态机 → 气泡在桌面显示（截图确认：透明合成/中文文案/女仆动画/命中区）；`/state`
  返回实时快照。`ZCODE_PET_SHOT`+`ZCODE_PET_SHOT_EVENT=PreToolUse` 自检链验证通过
  （注入假事件→working 埋头动画+「搬砖中🧱（跑命令）」气泡→1200ms 截图退出 0）。
- **随后补齐（同日）**：services/usage.rs（rusqlite 只读轮询 2.5s/5s 退避/对齐期不发/
  live+final/turnKey 换轮/Stop poke；ZCODE_HOME 覆盖——踩坑：默认路径别漏 `.zcode` 层）
  并接入 app（⚡ 速度角标门控）；services/user_assets.rs（回落链解析/导入散装与套件/
  删除/清单/用户动画并进菜单目录）接入动画解析；services/log.rs（5MiB 启动轮转、
  ZCODE_PET_LOG=0）；watchdog.rs（bound 模式 2s 探活/连续 3 次找不到退出/显式
  ZCODE_PET_OWNER_PID 即死即退/重启改绑，platform::process_alive OpenProcess 口径）；
  tray.rs（tray-icon+muda：显隐/回初始位/换个动作子菜单动态刷新/转身/设置/重载配置/
  打开 ZCode 探测禁用/退出；左键打开设置页（原切显隐）；占位圆点图标）；WM_DISPLAYCHANGE 热插拔
  （platform 置位→app 重算几何）；ZCODE_PET_SHOT 截图自检（egui 0.38
  `request_screenshot` 回调 + png 编码，预乘反解直 alpha）。**测试 175 全绿
  （pet 43 + core 113 + hook 19），clippy 0 告警**。

**4B 设置窗 + 单实例唤起（同日补齐）**：

- **settings.rs**：第二 viewport（`show_viewport_deferred`，700×540/最小 620×500、可聚焦、
  单例）：`Arc<Mutex<SettingsWindow>>` 跨回调共享；回调只画 UI 并把操作塞 `ops` 队列，
  主循环 `process_settings_ops` 排水落盘（`build_user_config` 校验、素材导入/删除/切换、
  预览走 `preview <name>` 通道）——deferred 回调不碰不可 Send 的 App 状态。
  6 分区全量：尺寸与位置（滑杆↔数字/角落/边距/两开关）/ 动画与形象（当前形象下拉 + 悬空
  套件标注 + 导入套件即启用 + 删除套件 + 导入动画多选 + 双列素材卡：中文名/来源徽标
  ·替换/预览/删除）/ 抛掷手感 / 空闲动作权重（占比条 + 非法回落 62/10/8）/ 状态文案（7 档
  草稿 + 句数徽标 + 空档预警，回填不跳档）/ ZCode（路径 + 配置元信息）。底部 保存 / 恢复默认…
  （confirm 模态）/ dirty 提示 / 错误文案（通用拒绝文案）；打开配置文件夹走 explorer
  `/select,`；素材文件对话框用 `rfd`（Windows 原生，default-features=false）；`animations`
  透传、`assetPack` 素材区独占。**踩坑**：`Grid` 按内容撑宽会把右列挤出 700px 窗口 → 固定
  列宽分配 + `Label::truncate`；主从两栏同理；egui 默认字体不含 emoji（eframe 未转出
  `monochrome_emoji_fonts`）→ 直接依赖 egui 打开该特性，⚡/🧱/设置图标才不空白；
  TextEdit 需给 `extreme_bg_color` + `bg_stroke`，否则白卡上像纯文本。
  `ZCODE_PET_SETTINGS_SHOT` +（可选）`ZCODE_PET_SETTINGS_PANE=<appearance|assets|physics|
weights|texts|zcode>`：打开设置窗 900ms 后 `request_screenshot` 写 PNG 退出；真机 6 分区
  截图逐一核过（表单回填/中文/emoji/权重条/素材网格）。
- **单实例唤起**：首次实例建命名事件 `Local\zcode-pet-show`（auto-reset）+ 监听线程
  （CreationContext 起）；二实例 `signal_existing_instance` 置位后即退；主循环收到置位
  恢复显示窗口 + 托盘文案（对齐 Electron `second-instance → show()`，不聚焦）。
  设置窗已开时再次触发「设置」只发 `ViewportCommand::Focus`，不重填丢草稿。
- **测试**：pet 50（+7 设置表单/校验/分区 id 契约）+ core 113 + hook 19 = **182 全绿**，
  clippy 0 告警（顺带修掉既有 core/pet 测试里的 7 条新 lint）。

**字体/内存收口（同日）**：

- 实测（release，默认 100% scale）：全量字体（软糖体 4.1MB + 系统 Noto VF 17.8MB）WS≈124MB /
  Private≈111MB；去掉 Noto 后 WS≈106-110 / Private≈103；**最终方案：软糖体 GB2312 全集
  6763 汉字用 `include_bytes!` 静态内嵌（`FontData::from_static`，file-backed 不复制进私有
  堆），彻底删掉 Noto 系统字体回落依赖**（软糖体自带 ASCII/标点/常用字全覆盖，emoji 走 egui
  自带 monochrome emoji 字体）。写入 `FontDefinitions` 后比例与等宽族都首选软糖体。
- 另顺手收：帧环 6→4（-1.8MB 常驻；4×33ms≈130ms 对 16ms/帧解码余量足够）；SQLite 只读连接
  `PRAGMA cache_size=-512`（默认 2MB → 512KB）。
- **最终实测**（release，含 AMD OpenGL 驱动共享页）：scale 70：WS 103.6MB / Private 96.3MB /
  TaskManager 口径 WorkingSetPrivate **77.2MB**；scale 100：WS 106.5MB / Private 101.1MB /
  WorkingSetPrivate **79.1MB**——任务管理器「内存」口径落在 40-80MB 目标区间，门禁 ≤100MB
  通过；WS64 含 atio6axx.dll 驱动共享页（~69MB）故偏高，不作为判据。exe 7.5→11.6MB
  （内嵌字体 4.1MB；插件总体仍 ~28MB « 120MB 验收线）。
- 自检链复验：`ZCODE_PET_SHOT`+`PreToolUse` 气泡中文+🧱 emoji 正常；`ZCODE_PET_SETTINGS_SHOT`
  六分区正常（等宽族也切软糖体）。

**ffmpeg 随包化（同日）**：

- **最小静态 ffmpeg 自建**（`assets/ffmpeg/ffmpeg.exe`，**2.86MB**，对比官方全功能静态 110MB）：
  MSVC 14.52（v145）+ nasm 2.16.03 + GNU make 4.4.1 构建 libvpx 1.16.0（仅 VP9）与 ffmpeg 7.1.1；
  configure 只开 matroska 解复用 + `libvpx_vp9` 解码 + swscale/scale 转 rgba + rawvideo 编/复用 +
  file/pipe 协议 + `-stream_loop` 所需 CLI。实测 640×360 alpha 正确（角落透明/人物不透明）、
  `-stream_loop -1` 连续出帧 **1.2ms/帧**（SIMD 全开）——比原本机 ffmpeg 更快（省大而全的模块）。
  许可 LGPL 2.1+（无 GPL 组件），同目录附 `COPYING.LGPLv2.1` + `README.md`（完整构建配方与
  踩坑：MSVC 长命令行截断→手动调 vcxproj 生成器；MSBuild FileTracker 正斜杠 IndexOutOfRange
  → TrackFileAccess=false；原生 make 下 awk 依赖规则反斜杠被吞→DEP 置 `:`；中文用户名 TEMP
  链接器炸→TEMP 压纯 ASCII；`--enable-protocol=pipe` 必须有）。
- `video::find_ffmpeg()` 查找顺序：`ZCODE_PET_FFMPEG` → **随包 `assets/ffmpeg/ffmpeg.exe`**
  （app root / exe 邻侧）→ 常见安装位置 → PATH；`app::run` 启动登记 root。新增单测钉住随包
  定位与回落（pet 测试 51）。
- 真机验证：运行桌宠时子进程 `ffmpeg.exe` 路径确为 `assets/ffmpeg/ffmpeg.exe`；
  `ZCODE_PET_SHOT` 自检链（带事件→气泡/动画）通过，输出截图正常。
- **ffmpeg 同日升级 9.1（2026-12-24 晚）**：7.1.1 → 9.1（源码 `ffmpeg-9.1.tar.xz`，
  sha256 `1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433`）；裁剪参数不变，
  9.1 的 MSVC configure 已自行置空 `CCDEP/CXXDEP/ASDEP/HOSTCCDEP`，只需把 `SRC_PATH/SRC_LINK`
  与 Makefile include 改成 `D:/...` 路径。产物 **3.61MB**（7.1.1 为 2.86MB，+0.75MB；
  libvpx 1.16 未换）。实测 90 帧/150 帧/320 帧（含 `-stream_loop -1` 跨循环）输出与 7.1.1
  **逐字节一致**，解码速度持平（含子进程启动 ≈1.7ms/帧）；升级只为跟进版本维护/安全修复，
  对性能/CPU 无可见收益。

**Phase 5/6 完成记录（2026-12-24，同日收尾）**：

- **hook 热路径修正（实测驱动的回落）**：`zcode-pet.exe hook` 子命令实测进程初始化就
  **~80ms**（主 exe 链接 egui/托盘/SQLite/OpenGL 共 25 个导入 DLL；消息、stdin 都还没读）；
  standalone `zcode-pet-hook.exe` 280KB 实测 ~4ms（含 node spawn 总计 p50 18ms）。按方案
  预留口子：**`hooks.json` 直指 `${ZCODE_PLUGIN_ROOT}\zcode-pet-hook.exe`**（同 workspace
  同源码）；插件同时带 `zcode-pet.exe` + `zcode-pet-hook.exe`（后者由 launch.rs 拉起前者：
  无参重起同目录 `zcode-pet.exe`，哨兵改为 `assets/config.default.jsonc`，兼容插件目录与
  `rust/target/release` 开发布局；删除 Electron 的 icudtl/asar.pack/runtime 逻辑）。主 exe
  的 `hook` 子命令保留备用。winresource 编译期嵌图标（`assets/icon.ico`←logo-glm.png）+
  版本信息 0.3.0；托盘改用 logo-glm.png（失败回落占位圆点）。
- **打包瘦身**：`build:plugin` 重写 = `zcode-pet.exe`(11.85MB) + `zcode-pet-hook.exe`(0.28MB)
  - 插件清单/命令/hooks + `assets/{config.default.jsonc,webm(15.8MB),ffmpeg(3.61MB)}` =
    **30.8MB**（Electron 版 ~380MB）。删除 `src/`、`tsconfig.json`、`lib/`、Electron 依赖
    （package.json 仅剩 prettier）、brand-electron/build.mjs/copy-hook/convert-webp、
    notify.mjs/cmd/launch.cmd；新增 `scripts/{build-rust,start,verify}.mjs`；check-assets 改
    纯 JS（不依赖 tsc）；clean-plugin-cache 内置 semver 比较；`/state` 补 `lifecycle:{bound,
ownerPid}`（watchdog 共享 AtomicI64，语义同原 TS）；旧版本插件缓存自动清理接入启动
    （services/plugin_cache.rs；实测清掉 0.2.8，0.2.7 被 ZCode 客户端锁 asar → WARN 下次重试）；
    版本 bump 0.3.0（plugin.json / package.json / Cargo workspace）。
- **实机切换**：dev 市场产物 `../plugins/zcode-pet`（30.8MB）→ 复制到
  `~/.zcode/cli/plugins/cache/dev-pet-9d9b4b27/zcode-pet/0.3.0`，更新 `installed_plugins.json`
  （version/installPath/updatedAt/cacheTransactionId，备份 `.zcode-pet.bak`）与 dev 市场
  `marketplace.json`（原 GBK 乱码+版本 0.2.7 一并修正）。旧版 Electron 实现保留在 git 历史。
- **文档**：README 全面重写为 Rust 架构/命令/排查/来源；AGENTS zcode-pet 段与
  ROADMAP（标历史）同步；pet.md 启动方式改 PowerShell 直起 zcode-pet.exe；
  config.default.jsonc 注释路径更新；assets/ffmpeg/README.md 记构建配方与许可。
- **Phase 6 真机回归（本机，最终 cache 0.3.0）**：
  - `npm run verify` 全绿：check-assets + cargo test **186**（pet 53 + core 113 + hook 20）+
    clippy `-D warnings` 0 告警；prettier check 通过。
  - 功能链：`zcode-pet-hook.exe` SessionStart（stdout 0B、exit 0）拉起 cache 内
    `zcode-pet.exe`（bound），/state `lifecycle:{bound:true,ownerPid:…}`；PreToolUse →
    state=working/tool=Bash；Stop → state=done「搞定！」；手动启动 lifecycle={false,null}；
    二实例 90ms 退出 0 且首实例存活；`/act hello` 200 并被消费；`ZCODE_PET_SHOT` 与
    `ZCODE_PET_SETTINGS_SHOT`（6 分区截图此前逐一核过）从 cache 安装路径均 exit 0；
    随包 ffmpeg 子进程路径确为 cache 内 `assets/ffmpeg/ffmpeg.exe`。

| 指标                      | Electron 0.2.7/0.2.8             | Rust 0.3.0（cache 实测）                                                |
| ------------------------- | -------------------------------- | ----------------------------------------------------------------------- |
| 插件目录体积              | ~380MB（含 Electron runtime）    | **30.8MB**（exe 12.1 + assets 19.4，含 FFmpeg 9.1 3.61MB）              |
| 内存（任务管理器内存）    | 200-300MB                        | **76-83MB**（scale 70：80.3；100：82.6；早前 76.5-79.1；门禁 ≤100）     |
| WS64（含 AMD GL 驱动）    | —                                | 104-110MB（驱动共享页 ~69MB，非私有判据）                               |
| hook 延迟（含 node 拉起） | ~100ms+（Electron-as-Node 冷启） | **p50 18.0ms / p95 38.1ms**（hook 自身 ~4ms；40 次 0 异常）             |
| 冷启动→窗口可见           | 400-800ms                        | **275ms**（/state 就绪 236ms；含主 exe 初始化 ~80ms，未达 <150ms 目标） |
| 动画解码                  | Chromium 内置                    | 随包最小 ffmpeg **1.2ms/帧**（640×360 VP9-alpha，SIMD）                 |
| exe 体积                  | runtime ~350MB + app             | zcode-pet.exe 11.85MB（内嵌字体 4.1MB）+ hook 0.28MB                    |

**仍存差异/未自动化项**：冷启动 275ms 距离 <150ms 理想线（主要成本：主 exe 25 个导入 DLL
与 egui/托盘初始化；hook 热路径已由独立小 exe 解决）；0.2.7 旧缓存因 ZCode 锁 asar 待下次
启动自动重试；多屏异 DPI 矩阵/真机拖拽抛掷手感等人工交互项仅靠单测（186 项）+ 自检截图
覆盖，无显示器环境未补自动化；rustfmt 组件未安装，clippy 已入 verify。

---

## 性能优化轮（2026-12-25，0.3.0 → 0.3.1）

审计驱动的一轮优化（度量先行：新增 `scripts/perf-sample.mjs` 采样器与
`ZCODE_PET_TRACE=1` 启动/解码打点，输出 `<userData>/trace.log`）。基线与成果
（4K@200%，单核 % 口径，任务管理器「内存」= 私有工作集；同一台 Ryzen 7 5800H）：

| 场景                    | 0.3.0 基线                           | 0.3.1                       | 说明                            |
| ----------------------- | ------------------------------------ | --------------------------- | ------------------------------- |
| 可见·搬砖（30fps）      | pet 25.9% + ffmpeg 10.3% = **36.2%** | pet **30.3%**（单进程）     | 进程内解码后总账 −16%           |
| 可见·空闲（24fps 降帧） | pet 24.0% + ffmpeg 8.5% = **32.5%**  | pet **28.7%**（空闲链平均） | 纯静止段 24fps                  |
| **托盘隐藏**            | pet 7.8% + ffmpeg 5.2% = **13.0%**   | **0.0%**                    | 挂起门：渲染+解码+排帧全停      |
| 锁屏/熄屏               | 同上（无处理）                       | **≈0.0%**                   | WTS 会话通知 + 电源显示状态通知 |
| 内存（私有提交合计）    | 98 + 23.6 = **121.6MB**              | **104.6MB**                 | ffmpeg 子进程（~23MB）消失      |
| 窗口出现→首张动画帧     | +160-520ms（ffmpeg spawn）           | **≈19ms**                   | 进程内解码                      |
| 换动画段空转            | request_repaint_after(0) ~500ms      | 8ms 重试上限                | 环空且未 EOF 的节拍兜底         |
| 插件包体                | 30.8MB                               | 30.8MB（exe 13.1MB）        | ffmpeg.exe 本期保留作回落       |

各项内容：

1. **挂起降载（2a）**：`WM_WTSSESSION_CHANGE`（锁屏/会话断开）与
   `WM_POWERBROADCAST(GUID_CONSOLE_DISPLAY_STATE)`（熄屏）置挂起标志；ui() 见
   挂起只消费轻事件（桥/act/托盘/用量，/state 保持新鲜）且**不排下一帧**，恢复靠
   `wake_ui()`（wndproc resume、托盘阻塞泵线程、桥线程）。托盘事件从每帧
   try_recv 改为两条阻塞泵线程 + 本地队列（挂起后主循环不醒，必须主动唤醒）。
   挂起判定读真实窗口态（`IsWindowVisible && !IsIconic`）兜底外部隐藏
   （ShowWindow/Win+D）；设置窗开着时例外（独立 viewport 的 ops 队列靠主循环排水）。
   挂起期间解码 worker 阻塞在帧环 Condvar、ffmpeg 阻塞在管道写——天然零 CPU。
2. **空闲降帧 24fps（2b）**：配置 `performance.idleFps`（10-60，默认 24），
   纯空闲循环（无搬砖/气泡/菜单/拖拽/抛掷/挤压/漫游）降到 idleFps；实现是
   「环未满不消费」（worker 阻塞在环满），解码速率精确贴住显示速率——注意
   **不能**「排空到最新帧」：那会让 worker 每 42ms 全速补 4 帧，ffmpeg 反而冲到
   ~45% 单核（实测教训）。设置页「尺寸与位置」加空闲帧率滑杆。
3. **TURN_SQL rowid 候选（2c）**：与 CALL_SQL 同构（`ORDER BY rowid DESC LIMIT 64`
   子查询再按完成时间取最新），单测钉回填乱序语义。
4. **呈现后端 POC（Step 3，决策：不切换）**：同一 exe 内 `ZCODE_PET_RENDERER=glow|wgpu`
   A/B（`--features wgpu`）。wgpu(DX12) CPU 惊人地好（搬砖 10.3%、可见空闲 **4.4%**，
   −60~82%），截图平价全过——但**私有提交 379MB（+277MB）**且静置不回落、
   FXC 编译器/wgpu-GL 后端都救不了，撞穿项目 ≤100MB 内存红线；「去 LAYERED」只省
   1.8pt 还破坏跨进程穿透。**默认保持 glow**；wgpu 代码保留在 feature 后面
   （默认构建零成本），上游 wgpu/AMD 驱动后续版本若解决内存即可重测切换。
5. **libvpx 进程内解码（Step 4）**：`video/webm.rs`（手写 EBML 解析，含 lacing 与
   BlockAdditional）+ `video/vpx.rs`（手写最小绑定，ABI v12）+ SSE4.1 YUV→预乘 RGBA。
   解码 1.61ms/帧 + 转换 1.73ms/帧（合计 3.34ms，预算 33ms）；`open_decoder` 默认
   libvpx，解析失败或 `ZCODE_PET_DECODER=ffmpeg` 回落 ffmpeg 管道（ffmpeg.exe 保留
   随包）。**门禁测试**：全量 24 段素材 × ffmpeg 路径逐帧对拍——alpha 逐字节相等、
   RGB ≤2；wave 全片帧数对齐（155=155，superframe 攒队列）；SIMD vs 标量在
   640×360 合成全域上逐字节一致。踩坑存档：
   - EBML **ID 保留 marker 位、size 去掉**（同一个 VINT 读法套两者会把 ID 高位抹掉）；
   - **ffmpeg muxer 写 BlockMore=0xA6 / BlockAdditional=0xA5**，不是规范的
     0xE6/0xED（ffmpeg-9.1 matroska.h:240,243，自家 demuxer 也只认自己的）——素材
     全是 ffmpeg 编的，两套 ID 都要收；
   - VP9-alpha 的 alpha 流是**普通 VP9 帧**（透明度在 Y 平面，planes[3] 恒空）；
   - 超级帧：一个块载荷可含多个帧单元（wave 155 帧 / 128 块），取「每块最后一帧」
     会丢帧，必须攒队列逐个返回；
   - Cluster 在 read_chunk 里要当**透明层**（跳过 end 会吞掉体内所有块）；
   - swscale 复刻：`cy=(1<<16)*255/219=76309`（整数除法，浮点近似差 3）、系数按
     cy 重标定（`((crv<<16)+0x8000)/cy`，漏了 chroma 偏 ±12）、表三段共享同一
     yb0 重填（物理索引要换算回段内）。SIMD 路径注意 `packus_epi32` 只饱和到
     u16，预乘前必须再 min 255（否则 YUV 越界值直接进预乘，RGB 差 255）。
6. **启动拆分（Step 5）**：托盘（~20ms）与用量监听延后到首帧之后（`pending_init`），
   窗口早 ~30ms；`proc→main` 的 165-190ms 是 Defender/磁盘缓存波动（热态仅 ~29ms），
   不再追；crt-static 与 /MD 编译的 vpx.lib CRT 冲突（LNK4098/4217），收益小已放弃
   （要静态就得 /MT 重编 libvpx）。GL 上下文+字体 ~190ms 是剩余大头（winit/glutin
   硬成本），不动。
7. **磁盘清理**：`rust/target/debug` 6.9GB 已删，dev profile 改
   `debug="line-tables-only"` 防再涨；ZCode 市场镜像里旧 Electron 快照（app+runtime
   378MB）已删（市场镜像残留 .zcode-plugin/commands/hooks 共 317KB）。
8. **已证伪的方向**（留档防重试）：ffmpeg 管道「小块读取」假设不成立（实测 23.9
   次 read/帧 ≈38KB/次，命名管道大缓冲无收益）；字体压缩（省 2MB 磁盘换 4MB 内存）
   不值；`settings.rs` 每帧克隆等仅设置页打开时发生，收益可忽略。
9. **同轮审查修复**（2026-12-25）：① 空闲降帧门改 `FrameRing::ready_for_idle`——
   环满 **或** `ended`/`error` 才消费（只认环满会把循环素材的解码错误永远挡在环里：
   `pop` 读不到错误 → `on_anim_ended` 不触发、定格在最后一帧，且每 8ms 重试一次整帧
   绘制空转；`once` 看门狗不兜循环素材）；② 过期 Decode 合并——`drain_commands` 只派发
   `generation == play_token` 的请求、`decode_one_inner` 先查世代再 `open_decoder`
   （挂起期间事件仍会 `stage.play` 把 Decode 压进 `commands`，恢复时不再逐个开解码器
   把最新一段的首帧挤到队尾）；③ `err_name` 对齐 libvpx 1.16 的 `vpx_codec_err_t`
   （0..=9；旧表是别家绑定的顺序，会把每个非 0 错误码都报成别的意思）；
   ④ `idleFps` 间隔改 `round`（`ceil(1000/30)=34ms` 让「30 = 不降帧」成了 29.4fps）；
   ⑤ `.gitignore` 的 Electron 时代 `lib/` 规则把 `rust/crates/pet/lib/`（vpx.lib 等
   三个必须入库的文件）一起吞了——补 `!rust/crates/pet/lib/` 例外，否则克隆后链接挂；
   ⑥ 空闲降帧的状态门槛从「只认 `WorkState::Idle`」改成「非进行中/等待态」
   （`idle_eligible_state` = `!is_sticky_state` → Idle/Done/Error）——`reduce_event`
   没有 Done→Idle 转换，一轮 Stop 之后 state 一直停在 Done（出错停在 Error），
   原判定会让真实使用里**最长的空闲段**（一轮结束等用户下一句）根本拿不到降帧；
   Done 的 once 段与气泡由 `!once` / `!bubble.visible` 另行排除。verify：pet 65 +
   core 114 + hook 20 全绿，clippy 0 告警。
   已知边角（未做）：启动时已锁屏/熄屏感知不到（两个挂起标志只由转换消息置位，
   启动时已锁屏会在锁屏桌面白跑 30fps 到第一次解锁）；`.gitignore` 之外的旧 dev 市场
   清单（`D:\git\pet\plugins\marketplace.json` 0.3.0、镜像 0.2.8）已随手同步到 0.3.1。

### 0.3.2 挂起门卡死复盘（2026-12-25 晚）

真机现象：隐藏/显示一次后窗口变成「系统标题栏 + 黑底、宠物定格」；再点托盘干脆看不见。
进程仍活着（PID 在、hook 照常投递），但 `state.json` 不再更新——主循环从 15:04:18 起没再跑
过完整帧。四条叠在一起：

1. **winit `set_visible` 重写样式**：`ViewportCommand::Visible` → winit `apply_diff` 用
   `to_window_styles()` 重写 `GWL_STYLE/GWL_EXSTYLE`（`WS_CAPTION|WS_BORDER|...`，丢掉
   `WS_POPUP/WS_EX_LAYERED/NOACTIVATE/TOOLWINDOW`）→ 透明失效变黑底 + 标题栏；
   `apply_window_styles()` 只在完整帧里跑，帧不再来就永远修不回去。
2. **命令帧末才应用**：`Visible(true)` 在 `handle_viewport_output` 才 ShowWindow；挂起帧里
   `consume_light` 处理「显示我」后，第二次 `is_suspended` 仍看到 `window_visible()==false`
   → 提前 return（不排帧）。
3. **意图位与真实窗口态做「与」**：旧 `is_suspended = (sys || !self.visible || !window_visible)`；
   外部 ShowWindow（Win+D 恢复 / shell）把隐藏窗口显示出来后 `self.visible` 仍是 false →
   永远挂起（黑底窗口定格）。
4. **egui 吞唤醒**：`request_repaint` 只在 `delay < repaint_delay` 时回调；挂起帧里
   `repaint_delay==0` 时 `wake_ui()` / `WM_SHOWWINDOW` 的唤醒都不触发回调，挂起分支也没有
   任何定时兜底。

修法（0.3.2）：

- 显隐不再走 `ViewportCommand::Visible`：`platform::set_window_visible` 直接
  `ShowWindow(SW_SHOWNOACTIVATE/SW_HIDE)` + 立即 `apply_window_styles()`——同步生效，同一帧
  重查即可落进完整帧，样式位不被 winit 冲掉。
- `is_suspended` 只看真实窗口可见性 + 系统挂起（+ 设置窗例外）；`self.visible` 退为托盘
  文案/切换基准，`reconcile_visible_with_window` 每拍对齐真实态，`ToggleVisible` 按真实可见性
  定方向；首帧用 `full_frame_done` 豁免（eframe 建窗先隐藏防白闪）。
- 挂起分支保留轻事件消费，并加 **1s 心跳** `request_repaint_after(1000ms)` + 顺手
  `apply_window_styles()`：唤醒被吞/漏收都能自愈，且心跳让 `repaint_delay` 保持非 0，
  `wake_ui()` 能正常回调。
- 实现 `App::logic`（eframe 在 `ui()` 前先调；最小化时只跑 logic、不跑 `ui()`）：
  `show_requested` + `reconcile` + `consume_light` 都在 logic 先跑，最小化后托盘「显示我」
  也能把窗口捞回来。
- 顺带修：tray-icon 默认 `menu_on_left_click=true`，左键既发 Click 又弹菜单——在菜单里再点
  「显示我/隐藏我」就是两次 `ToggleVisible`（翻两次 = 没反应）；改
  `.with_menu_on_left_click(false)`（右键菜单）。**后续（2026-12-25 晚）左键行为改为打开
  设置页**（`Click(Left,Up)` → `TrayEvent::OpenSettings`），显隐只走右键菜单的「隐藏我/显示我」。
  右键菜单「隐藏我」经统一入口顺带刷新托盘文案。

验证（0.3.2，真机 4K@200%）：`verify` 全绿（pet 65 + core 114 + hook 20，clippy 0 告警；
1 个 ignored 是速度基准）。托盘左键显隐往返 ×5：样式位始终 `WS_POPUP|WS_EX_LAYERED|
WS_EX_TOOLWINDOW|WS_EX_NOACTIVATE`、无 `WS_CAPTION`；外部 `ShowWindow` 隐藏/显示（旧卡死
路径）→ 隐藏 CPU **0.0%**（3–5s 采样 avg/max 均 0.0）、显示 ≈31%；`SW_MINIMIZE`（iconic）
→ 托盘点击恢复 ≈30%；隐藏期间 SessionStart 事件仍更新 `/state`，恢复后 `state.json` 正常落盘。

同轮 logo 修复（2026-12-25 晚）：设置页左上品牌位原用 emoji `🧹`，但 egui 自带
`NotoEmoji-Regular` 子集没有 U+1F9F9 → 白框空白；`🧩`（ZCode 分区图标）同样缺字形改 `🔌`。
改为与旧 Electron 版一致：设置窗首次绘制时解码 `assets/logo-glm.png` 上纹理（圆角 13px
裁切、失败回落 `🐠`）；托盘图标读同一文件。真机托盘没 logo 的根因是
`scripts/build-plugin.mjs` 的随包素材清单漏了 `assets/logo-glm.png`（104KB），
插件缓存里只有 config/webm/ffmpeg → `load_tray_icon` 回落占位圆点。打包脚本已补校验+拷贝。
另外设置窗**标题栏**显示的是 Windows 通用应用图标：`NativeOptions.viewport` 没设
`with_icon`，根 viewport 的 `builder.icon` 为 None，子 viewport（设置窗）继承不到图标，
winit 注册的窗口类 `hIcon` 又是 0 → 系统回落通用图标（不是 eframe 默认 hexagon）。
现在 `app.rs` 读 `assets/logo-glm.png` 按 4×4 盒式平均（预乘 alpha）缩 64×64 设到根
viewport 的 `with_icon`，设置 viewport 继承之（真机 `WM_GETICON` 已拿到 small/big HICON）。

设置窗位置记忆（同晚）：原来 `settings::viewport_builder()` 从不传 `position`，第二 viewport
每次都在左上角冒出。现在 `state.json` 增加 `settingsWindowPosition`（外框左上角，屏幕 DIP，
即 egui points）；`draw` 收到 `close_requested` 时取 `i.viewport().outer_rect.min` 投
`SettingsOp::SaveWindowPos`，主循环 `ConfigStore::set_settings_window_position` 立即写盘
（不走防抖：关窗低频，且关窗后可能马上挂起/退出）；`present_settings` 里
`resolve_window_position(saved, geo)` 决定位置：记录点仍在工作区并集内→原样恢复，离屏
（拔显示器/换分辨率）→夹回最近工作区并尽量整窗可见，无记录→主屏工作区居中。设置 ops
排水在 `logic()` 里也跑一次（`ui()` 挂起时提前 return 且 Quit 在 consume_light 直接 exit），
保证桌宠隐藏时关设置窗也能落盘。实测（4K@200%）：首次居中物理 (1180,432)，移到物理
(560,240) 关窗→state 记 DIP (280,120)→重启恢复到物理 (560,240)。重打包后同步到
cache 0.3.2 并重启桌宠。

字体设置与双槽位（2026-12-25 晚）：设置页新增第 7 分区「字体」，`fonts.pet` 与 `fonts.settings`
两个槽位互不影响（`builtin` 内置软糖体 / `system-default` Windows 系统界面字体 /
`system:<显示名>` 系统字体库）。实现要点（`rust/crates/pet/src/fonts.rs`）：
- 宠物窗文字（气泡、速度角标、右键菜单）走自定义 `FontFamily::Name("pet")`，设置窗继续用
  egui 默认 `Proportional`/`Monospace`——同一 Context 两套字体族，互不干扰；两套各自回退链
  `选中字体 → 内置软糖体 → Ubuntu-Light（等宽再走 Hack）→ egui-icons/NotoEmoji/emoji-icon-font`。
- 系统字体枚举走注册表 `HKLM/HKCU\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts`
  （显示名去 `(TrueType)` 后缀、TTC 取 face 0），默认字体取 `SPI_GETNONCLIENTMETRICS.lfMessageFont`
  并对 `Microsoft YaHei & Microsoft YaHei UI` 这类组合名按 `&` 拆别名匹配；`system-default`
  先系统消息字体再补 `msyh.ttc` 作中文兜底（Segoe UI 系不含 CJK）。
- **系统字体文件用 `CreateFileMappingW`+`MapViewOfFile` 只读 mmap**，经
  `FontData::from_blob` 交给 epaint：页是共享文件页，不进私有提交——实测 4K@200% 下
  `system-default`（含 19.7MB `msyh.ttc`）与 `builtin` 私有内存 125.8MB vs 125.6MB（≈持平），
  不选系统字体时不碰注册表/不映射文件（启动零开销）；两槽位选同一文件共享同一映射。
- 保存/恢复默认/重载配置在 `apply_config` 比较 `fonts` 段，变了才置 `fonts_dirty`，由 `logic()`
  调 `apply_fonts` 即时切换（不动的保存不重建字形图集）；runtime 找不到字体/映射失败只告警并
  回落内置。设置页预览示例用 ⚡（🧱 不在 egui emoji 子集里，一直是无字形字）。
- 验证：verify 全绿（pet 77 + core 115 + hook 20，clippy 0 告警；含注册表枚举/系统默认字体名/
  mmap 字节一致/字体配置双槽位校验单测）；`ZCODE_PET_SETTINGS_PANE=fonts` 截图确认 7 分区 UI
  与 203 个系统字体；`fonts.settings=system-default` 设置窗变系统字体；`fonts.pet=system-default`
  气泡截图变系统字体而设置窗保持软糖体（槽位独立）。重打包同步 cache 0.3.2 并重启。

---

### Phase 0：Rust hook 先行（约 1 天，独立可回滚，稳赚）

- 新 crate（或后续主 exe 的 `hook` 子命令雏形）：stdin JSON → `POST 127.0.0.1:7411/event`
  （800ms 超时，不等响应体）；**stdout 严格为空、任何异常吞掉、永远 exit 0**；
  仅 SessionStart 投递失败时 detached 拉起现有 Electron 桌宠并清理
  `ELECTRON_RUN_AS_NODE`/`NODE_OPTIONS`（照搬 `notify.mjs:183-226, 251-259`）；
  hook 日志照旧写 `~/.zcode/zcode-pet/hook.log` 保留 100 行。
- `scripts/install-plugin.mjs:53-69` hooks 注册指向新 exe；`notify.cmd` 留回落。
- **验收**：新旧 hook 计时对比（目标个位数 ms）；ZCode 工具调用链无感知差异；
  hook.log 格式不变。

### Phase 1：egui POC 门禁（3-5 天，决定生死）

最小 egui 工程（**优先 wgpu 后端**，同时记录 glow 表现）验证：

1. 透明 alpha 正确合成到桌面（无黑底/白底、无 resize 才透明的老 bug，盯 #4451）；
2. `always_on_top` 显示正确（盯 #4458）+ 不抢焦点（`focusable(false)`）+ skip taskbar + 无阴影；
3. 一段动画 WebP `into_frames()` 逐帧上传 `TextureHandle` 跑 60fps，alpha/premultiply 正确；
4. 命中→穿透切换：`WM_NCHITTEST` + 光标轮询（矩形 `HIT_BOX` 保 parity；同时试像素 alpha
   命中的可行性/手感，列后续可选增强）；
5. 中文气泡（上首软糖体 + 微软雅黑/Noto 回退）、emoji、设置页 TextEdit + 中文 IME、第二 viewport；
6. 多屏/DPI 快速验证（100%/150%），拖出窗外仍收 `WM_LBUTTONUP`（`SetCapture`）；
7. 实测空闲 RSS、冷启动、30/60fps 单核 CPU、exe 体积。

**门禁决策**：

- egui 透明/置顶踩死且无 workaround → 切备胎：winit + `UpdateLayeredWindow`（premultiplied
  ARGB32）分层窗 CPU 合成（UI 自绘，Phase 4 设置页工作量 +1-2 周）；
- 内存实测改善有限（>100MB）→ 先查后端/配置；仍不行降级回 Tauri 方案（hook 已保留）。
- 不达标不进 Phase 3。

### Phase 1 实测结果（2026-12-24，本机 4K@200% 单屏，rust/crates/poc）✅ 通过（附条件）

| 门禁项                                        | 实测                                                                                                                                                                | 结论                                                                            |
| --------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| 透明 alpha 合成                               | wgpu/glow 双后端均正确（背景透过窗口可见，无黑/白底）                                                                                                               | ✅                                                                              |
| always_on_top / NOACTIVATE / taskbar / 无阴影 | 补丁（创建期 SetWindowPos HWND_TOPMOST + WS_EX_NOACTIVATE\|WS_EX_TOOLWINDOW）生效，窗口盖住终端                                                                     | ✅                                                                              |
| 动画 WebP 解帧 → 纹理播放                     | image-webp 流式解帧 + 预乘 alpha 正确渲染，首帧 14.8-16.2ms                                                                                                         | ✅（解码慢，见下）                                                              |
| WM_NCHITTEST + 光标轮询                       | 子类化生效，`interactive` 状态行实时正确                                                                                                                            | ✅                                                                              |
| 中文气泡 + emoji + 第二 viewport              | 上首软糖体渲染正常（egui 0.38 新 `App::ui` API、`CreationContext: HasWindowHandle` 拿 HWND——ViewportInfo 已无 native_window 字段）                                  | ✅                                                                              |
| 多屏/DPI                                      | 单屏 4K@200%：egui ppp=2 正确、DIP↔物理换算正确；**排坑**：DPI-unaware 的 PowerShell 截图坐标被虚化，物理坐标需 SetProcessDPIAware 后抓（本节截图脚本均 DPI-aware） | ✅（多屏矩阵留真机回归）                                                        |
| 空闲 RSS                                      | **124MB**（带全量字体）/ **99MB**（无自定义字体）；glow≈wgpu（120/124MB），后端不是变量；字体驻留 ~25MB（Noto VF 全量 17.8MB + 软糖体 4.1MB）                       | ⚠️ 条件通过：**字体子集化是必要优化**（正式版嵌 ~2-3MB 子集），门禁 ≤100MB 可达 |
| 冷启动                                        | 进程→窗口补丁完成 **217-234ms**（含窗口创建；POC 无预热优化）                                                                                                       | ⚠️ 接近 <150ms 线，正式版需砍冷启动路径（字体子集化同样受益）                   |
| exe 体积                                      | **4.7MB**（release, opt-z+lto+strip）                                                                                                                               | ✅                                                                              |
| 解码速度                                      | **14.8-16.7ms/帧**（解码+预乘，单线程；>8ms 门禁线，<33ms/30fps 播放预算）                                                                                          | ❌ 见素材门禁结论                                                               |
| 素材体积（Phase 2 同步实测）                  | 全量转码 q60/m4：webm 15.77MB → **WebP 66.11MB（>60MB 门禁线）**；q50/q45 仅再省 7-10%，压参无效                                                                    | ❌                                                                              |

**素材门禁结论（Phase 2 提前落定）**：体积与解码双双不达标，**按 §4.4 切 R1（FFmpeg/libvpx
动态库直解原 VP9-alpha webm，素材零改动）**。插件体积从 WebP 方案的 ~70MB 降到
**webm 16MB + exe ~5MB ≈ 21MB**（远优于验收线）；解码交给 libvpx C 实现（~2-4ms/帧）。
`scripts/convert-webp.mjs` 保留（体积报告见 `assets/webp/webp-report.json`），WebP 降级为
可选派生格式。R1 的 libvpx/ffmpeg 裁剪选型在 Phase 4 video 后端落位。

**排坑记录（防重蹈）**：

1. 本机窗口一直渲染正常——「窗口不可见」是 DPI-unaware 截图工具的坐标虚化假象（4K@200%
   下逻辑坐标 ≠ 物理坐标），验证 UI 必须先 SetProcessDPIAware。
2. egui 0.38 App 主方法是 `fn ui(&mut self, ui: &mut Ui, frame)`（不再有 `update`）；
   HWND 从 `CreationContext` 的 `HasWindowHandle` 拿（`ViewportInfo.native_window` 已移除）；
   第二 viewport 用 `show_viewport_deferred(id, builder, |ui, class|)`。
3. winit 0.30 透明 = `DwmEnableBlurBehindWindow` 空区域；wgpu/glow 均可。
4. `WS_EX_NOACTIVATE` 样式在窗口可见前设置（创建期）才可靠。

不达标不进 Phase 3。

### Phase 2：素材管线（2-3 天）

- `port-glm-assets.mjs` 加 WebP 转码步；全部动画重转；体积对比表留档。
- `check-assets.mjs`、回落链、`animations.*` 配置名核对不变。
- **验收/门禁**：转出的 WebP 在 Phase 1 工程里逐帧 alpha 正确、无色彩偏移（yuva420p→RGBA
  的 premultiply 问题在转码侧验证掉）；**总素材 >60MB 或解码 >8ms/帧 → 切 R1**（FFmpeg/libvpx
  动态库，素材零改动）；R1 也不可行才考虑帧包格式。

### Phase 3：shared 纯逻辑移植（1-1.5 周，1075 行单测就是移植规格）✅ 完成（2026-12-24）

> **完成记录**：`rust/crates/core` 已移植全部 13 个模块（rng/constants/types/displays/
> pickers/motion/plugin_cache/lifecycle/user_assets/actions/token_speed/physics/zcode_state/
> config），9 个 `*.test.ts`（1075 行）逐条转译为 **113 个 Rust 测试，cargo test 全绿，
> clippy 0 告警**。契约数字一个不改；§3.5 已知瑕疵（`throwStepRegion` 的 `cy` 误用、
> 4px 拖拽阈值）原样保留并钉住测试。时钟经 `now_ms` 注入、随机经 `rng::Rng` 注入。
> 依赖仅 serde/serde_json（hook 仍零依赖）。TS 侧源码与测试原样保留。

- 按 `src/shared/` 逐文件移植到 `crates/core`（见 §4.5）：physics(425)、config(336)、
  zcode-state(256)、token-speed(160)、user-assets(155)、displays(101)、motion(96)、
  plugin-cache(88)、actions(75)、lifecycle(51)、pickers(40)、constants(37)、types。
- **9 个 `*.test.ts`（1075 行）同步转译为 Rust 单测，契约数字一个不改**——physics 的抛掷
  初速锚点、zcode-state 的状态契约、token-speed 的格式化是防走样的根；时钟/RNG 注入。
- §3.5 的已知瑕疵（`throwStepRegion` `cy`、4px 阈值）在这里用测试钉住。
- **验收**：`cargo test` 全绿；TS 侧测试此时仍保留（旧程序还在跑）。

### Phase 4：主程序移植（1.5-2 周，可拆 4A 服务+舞台 / 4B 设置页）

- **4A 窗口与服务**：
  - 窗口/多屏/DPI/命中穿透（§4.6）；托盘全菜单项；单实例互斥体 + 唤起；PID 看门狗（bound 模式，
    2s/3 次/重启改绑/显式 PID）；旧版本缓存清扫；黑匣子日志；截图自检 env。
  - 桥：`tiny_http` 7411——`POST /event`（7 事件白名单 + 1MiB + 未知 200）、`GET /state`、
    `POST /act`；mpsc → update loop → `reduceEvent`。
  - 用量监听：rusqlite 只读（busy_timeout 2000 + 5s 重开退避 + Stop poke）。
  - 配置存储（整段替换/白名单透传/state 1.5s 防抖/flush）；user-assets（回落链/导入/删除/
    套件/预览/路径穿越防护/中文路径安全删除）。
  - 动画层：解码线程 + 4-8 帧环形缓冲；按名加载；A/B 双缓冲语义照搬（playToken 代际失效、
    `Ended` 驱动续链、10s 看门狗、切前台等首帧）；方向性素材规则（自带两份，不叠镜像）。
  - 舞台：拖拽弹簧/抛掷/漫游/squash 调 `core` physics，帧循环 = egui update；每帧挪窗；
    矩形命中 + 穿透双通道（`interactive`/`inputBusy`，拖拽与菜单期间绝不翻回）；气泡/角标；
    右键菜单与两列动作选择页；点击回应；朝向；位置持久化/重置；显示热插拔；`/act` 映射。
- **4B 设置窗口**：egui 第二 viewport 重写 settings（489+759 行）——6 分区（见 §4.6）、表单、
  rfd 多选导入、套件管理、预览、confirm 模态、dirty 提示、错误语义、热应用；最小保底方案：
  核心设置项 + 暴露配置文件手动编辑（止损用）。
- **验收**：§6 parity 清单全过。

### Phase 5：hook 合并 + 打包 + 切换（3-4 天）

- hook 并入主 exe（`zcode-pet.exe hook`，argv 分发；若 GUI 子系统管道有问题则保留同 workspace
  独立 console bin），单文件分发。
- `build:plugin` 瘦身：插件 = exe + assets；删 brand-electron/rcedit/asar.pack/350MB runtime
  拷贝/ICU 哨兵/clean-plugin-cache 大头；图标版本走 cargo/打包配置；`install:zcode` hooks
  直接指 exe 路径（`.cmd` 壳、CRLF 坑消失）。
- **插件版本 bump**（客户端按版本锁插件缓存，同版本重建不刷新，必须升号）。
- parity 全过后删 `src/main/`、`src/renderer/`、Electron 依赖与死脚本，仓库内切换保 git 历史；
  同步更新 README 架构段、AGENTS 与 dev 重启流程（Electron-as-Node 链不复存在）。

### Phase 6：真机回归（2-4 天）

- §6 全部回归项 + 指标对比表留档（任务管理器 RSS、插件目录大小、冷启动计时、hook 延迟）。
- 保留 legacy-electron（原 master）分支的 Electron 版本作为回退路径，确认无阻塞后收尾。
- **真机回归修复（2026-12-24 晚，0.3.0 上线后）**：
  - **透明区点击不穿透**：实测 `WM_NCHITTEST` 返回 `HTTRANSPARENT` 只对同线程窗口生效，
    ZCode 在另一进程仍被桌宠窗口吞点击。改主通道为 `WS_EX_LAYERED | WS_EX_TRANSPARENT`
    （`WS_EX_LAYERED` 常驻；`WS_EX_TRANSPARENT` 按 `GetCursorPos` 每帧轮询「光标在命中框内
    or inputBusy」切换；`WM_NCHITTEST` 保留作同线程兜底）。另实测 winit 在自身标志变化时
    会用 `SetWindowLongW` 重写整份 `GWL_STYLE/GWL_EXSTYLE`（冲掉 `NOACTIVATE|TOOLWINDOW`），
    故每帧 `sync_pointer_state` 兜底校验样式，缺位即补。
  - **窗口一周亮线/圆角边框**：winit `decorations(false)` 仍保留 `WS_CAPTION`，Win11 DWM
    按普通窗画圆角+边框；egui-winit 又对无装饰窗强制 undecorated shadow，winit 在
    `WM_NCCALCSIZE` 里把客户区上下各挪 1px，顶边再留 1px 线。修法：样式改纯 `WS_POPUP`
    （去 CAPTION/BORDER/SYSMENU/THICKFRAME/MAX/MIN）+ DWM 关边框/圆角
    （`DWMWA_BORDER_COLOR=NONE`、`DWMWA_WINDOW_CORNER_PREFERENCE=DONOTROUND`）+
    子类化拦截 `WM_NCCALCSIZE` 让客户区 = 整窗（实测 GetClientRect == GetWindowRect）；
    同时补 `.with_resizable(false)` 对齐 Electron `resizable:false`。
  - **CPU 占用优化（2026-12-24 晚）**：实测（4K@200%、scale 70、working 状态）zcode-pet
    ~24% 单核 + ffmpeg 子进程 ~5-15% 单核（合计约 2.5% 整机 CPU，16 线程口径）。做了 5 项
    优化（A/B 同条件 10s 采样：old 24.9% → new 22.9% 单核）：
    ① `usage.rs` `CALL_SQL` 原 `ORDER BY completed_at DESC` 全表扫描 2.7 万行+排序 ~40ms/2.5s
    （~2% 单核）→ 先 `ORDER BY rowid DESC LIMIT 512` 候选再按 completed_at 排序，<0.3ms
    （ZCode 完成时整行插入，27k 行 rowid 与 completed_at 零逆序）；
    ② `video/mod.rs` 帧环满时 worker 旧 `sleep(2ms)` 轮询（500 次/秒唤醒 ~2%）→ `Condvar`
    阻塞等 `pop/bump` 唤醒；`premultiply_in_place` 对 `a==0` 透明像素直接清零跳过乘除；
    ③ 纹理更新 `TextureHandle::set`（`ImageDelta::full` → 每帧 `glTexImage2D` 重分配 0.92MB
    存储）→ 首帧 `load_texture` + 后续 `set_partial` → `glTexSubImage2D` 原位替换；
    ④ `glow_options.vsync = false`（30fps 由 `request_repaint_after` 驱动，避免叠一层 vsync
    等待）；
    ⑤ 实测剩余大头是 eframe/glow 每帧固定开销（即使空窗 200×200、不绘制不上传纹理也
    ~16-18% 单核，来自 AMD OpenGL 驱动线程；按帧率线性缩放）。进一步优化方向（未做）：
    空闲/锁屏时降帧或暂停重绘（30fps→10fps 实测该开销降到 ~6%）、换 wgpu 后端需 POC、
    缩小窗口外扩区（气泡边距）可省若干百分比。内存："任务管理器 内存"（Working Set -
    Private）≈73-77MB；WS≈106MB、Private commit≈96MB（大头为 AMD GL 驱动共享/映射页与
    egui/托盘/字体）；ffmpeg 子进程 WS≈26MB/Private≈23MB。

总投入约 **6-8 周**。

## 6. 验证清单（最终 parity）

1. **单测/构建**：`cargo test` 全绿（契约数字 = TS 单测原值）；`cargo clippy`/fmt 加入 CI；
   `npm run verify` 在切换前仍全绿；新 `npm run verify` 包含 cargo 测试与 Node 侧
   format/check-assets。
2. **状态与动画链路**：七事件→七状态（SessionStart 拉起 → UserPromptSubmit 托腮 →
   PreToolUse/PostToolUse 埋头+5s 滞回 → PermissionRequest 举手+橙色气泡 → Stop 蹦跳+用量角标
   刷新 → PostToolUseFailure 垂头）；shouldInterrupt/task 优先/错误截断；空闲链权重
   idle/turn/move/action、工作模式抑制、`once`+10s 看门狗、A/B 不闪黑、朝向与 `noMirror`、
   点击回应、`replay`、`/pet` 全部动作（中英文名）、托盘动作。
3. **物理与交互**：拖拽弹簧跟手、松手初速锚点/软上限/重力/反弹/摩擦/子步、逐屏 AABB 与邻屏
   穿越、squash 落地与点击、漫游、矩形命中仅身体可点、穿透双通道（`inputBusy` 保活）、
   菜单贴光标/`windowViewport` 夹取/自动收起（6s/12s）/点外关、缩放 25-400 即时生效、
   位置 1.5s 防抖/重置/多屏热插拔；异 DPI 双屏（100%/150%）位置与夹取无偏移；全屏应用覆盖
   30 分钟回来动画仍在走。
4. **气泡与角标**：sticky/定时/配色/换行/箭头/淡入、多行长气泡不被窗口裁切；速度角标
   live/final/turnKey 换轮作废/开关关闭；`/state` 快照字段完整。
5. **设置与素材**：6 分区回填/保存/恢复默认/打开配置文件夹/dirty 提示/非法字段通用错误；
   动画清单来源徽标/替换/预览/删除；导入多选 `.webm` 计数；导入套件即启用/切换/删除套件
   回落内置/悬空套件显示；`animations` 等高级字段透传不丢；文件占用报错文案。
6. **系统与链路**：托盘全项与文案；单实例唤起；生命周期 bound/非 bound/重启改绑/3 次未找到
   退出/显式 PID；7411 无监听 hook 秒退 exit 0 且 stdout 空、ZCode 工具调用零阻塞；hook
   仅 SessionStart 自启、`ZCODE_PET_DISABLE_AUTOSTART`、hook.log 保留 100 行；桥 413/未知
   200/白名单/`/state` 未就绪；旧版本缓存清扫；日志轮转/`ZCODE_PET_LOG=0`；`ZCODE_PET_SHOT*`
   自检；`ZCODE_PET_SETTINGS_SHOT` 行为按既定口径。
7. **指标**：内存/体积/启动/hook 延迟实测前后对比表留档（RSS、插件目录大小、冷启动计时、
   hook 计时）。

## 7. 风险与止损

| 风险                                                                        | 缓解                                                                                           | 止损                                                                                                |
| --------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------- |
| egui Windows 透明/置顶 bug（#4451 glow 透明黑窗、#4458 always_on_top 异常） | Phase 1 优先验 wgpu 后端与 always_on_top；关注上游修复                                         | 踩死 → 切 winit + `UpdateLayeredWindow` 分层窗备胎（Phase 4 UI 自绘 +1-2 周）                       |
| 动画 WebP 体积膨胀/解码慢                                                   | Phase 2 体积对比表 + 解码 ms 实测（门禁 >60MB 或 >8ms/帧）                                     | 切 R1：FFmpeg/libvpx 动态库（素材零改动、+15-25MB）；R1 不行才考虑帧包（zstd 原始帧，估 150-340MB） |
| 内存实测改善有限（>100MB）                                                  | Phase 1 实测校准；查后端/配置                                                                  | 降级回 Tauri 方案（Phase 0 hook 已保留，前功不弃）；不硬推                                          |
| 总工期失控                                                                  | 每阶段独立可停、每阶段有验收                                                                   | Phase 0 后任意阶段停下都有可用增量                                                                  |
| 设置页 egui 重写超估                                                        | 先核心项 + 配置文件手动编辑保底                                                                | 设置功能不回退，验收按保底口径                                                                      |
| 多屏/DPI 坐标错位                                                           | 内部单一 DIP 模型、Win32 边界换算收口 `platform/monitors.rs`、现有数学原样移植                 | 异 DPI 真机矩阵 + 单测锚点                                                                          |
| 工具链/网络（rustup、crates.io）                                            | 本机代理 127.0.0.1:10808；必要时 vendor crates                                                 | Phase 0 先只用 std，零外部依赖也能跑                                                                |
| 行为回归                                                                    | 契约数字一个不改、测试向量钉住；Electron 留在 legacy-electron 可回退                           | Phase 5 parity 全过后才删旧代码                                                                     |
| 许可                                                                        | 新代码 MIT；R1 用 FFmpeg 动态链接 + 声明；字体沿用现有资产；GLM 素材许可边界不变、不入公开历史 | 公开前仍须 filter-repo 清素材                                                                       |

## 去 Node 化轮（2026-12-28，编排迁 cargo xtask）

0.3.x 运行时是零依赖纯 Rust，但编排一直是 9 个 Node 脚本（`scripts/*.mjs`，1089 行）
+ package.json + prettier——结果「从源码构建」要先装 Node ≥ 22.12。本轮把编排整体
搬进 workspace 内的 `rust/crates/xtask`（`cargo xtask <子命令>`，alias 在
`rust/.cargo/config.toml`，必须在 `rust/` 目录下跑），开发环境收敛到只剩 Rust 工具链
本身（本来就是构建的硬前提）。`scripts/`、`package.json`、`package-lock.json`、
`node_modules`、prettier 全部删除；CI 去掉 setup-node / npm install / prettier 步骤，
只剩 `cargo xtask verify`。运行时（pet/hook/core）零改动。

命令映射：`build` ← build:rust、`start` ← start、`verify` ← verify、
`check-assets` ← check:assets、`build-plugin` ← build:plugin、
`install`/`uninstall` ← install:zcode/uninstall:zcode、`clean-cache` ← clean:cache、
`port-glm` ← port:glm、`perf` ← perf-sample.mjs。

迁移中钉住的口径（细节都在 xtask 各模块头注释）：

1. **依赖纪律**：xtask 只引 serde_json（开 `preserve_order`——Map 默认 BTreeMap 是
   字母序，JS JSON.stringify 是插入序，install 改写 config.json 必须保序否则整篇重排）
   + zcode-pet-core（semver 比较复用 `core::plugin_cache`、JSONC 解析复用
   `core::config::parse_jsonc_text`，与主程序同一份实现，不复制粘贴）。
2. **install 的安全措施原样保留**：备份 `config.json.zcode-pet.bak` → 写 → 读回
   parse → 失败回滚；只动 args/command 含 zcode-pet 的自条目；`hooks.enabled` 置
   true；检测到市场已装拒绝（`--force` 才放行）。serde_json pretty 恰好也是 2 空格
   缩进，与 JS 输出对齐。
3. **clean-cache 的删除语义**：Rust std::fs 没有 Node rmSync 的中文路径静默假成功
   bug（见性能优化轮存档），但保留「删后 exists 复核 + 3 次重试」防御；探活改为
   std TcpStream GET /state（800ms 预算；不复用 hook 的 iphlpapi 快失败预检——
   一次性探测等满超时可接受，回环死端口坑见 `hook/src/net.rs` 头注释）。
4. **check-assets**：不再自带 JSONC 去注释器（原 JS 手写 40 行），直接用主程序同一份
   解析器；actions.rs 的两条正则（`anim: "x"` / `"x" =>`）改为按字节手扫——首跑踩了
   UTF-8 边界 panic（`text[i..]` 切进中文注释的字符中间），必须 `bytes[i..]` 按字节比。
5. **perf**：编排搬进 Rust，但采样本身仍是一段固定 PowerShell（Get-Process 双快照
   差分，中文 Windows 计数器名本地化的坑见模块头注释），经 -EncodedCommand
   （UTF-16LE base64，手写 20 行编码器）注入。
6. **prettier 随 Node 移除**：其服务对象（scripts/*.mjs + package.json）已不存在，
   Markdown 长文档格式转手写自律，CI 不再有格式门禁。

验证：`cargo xtask verify` 全绿（素材 24/24 + workspace 216 测试 + clippy -D warnings，
`preserve_order` 对 core 既有测试无影响）；build-plugin 产物 32.2MB、目录结构与旧
脚本一致；install --dry-run 输出键序保持；clean-cache --dry-run 正常；perf 实采
桌宠数据成功。

## 托盘右键卡死修复（2026-12-28，P0+P1）

真机反馈：右下角托盘图标右键菜单有几率让桌宠卡死不动。定位到两条叠加原因：

1. **托盘右键模态循环占住 UI 线程**：`tray-icon` 0.29.0 的 Windows 实现把
   `TrackPopupMenu` 同步放在托盘隐藏窗口的窗口过程里（`WM_RBUTTONUP` → `show_tray_menu`），
   托盘窗建在 winit/eframe 主线程上 → 菜单打开期间整个主循环停住（上游 tray-icon#358、
   winit#1484 同款；winit 源码注释也承认 system menu 模态循环会冻住事件循环）。
2. **eframe 0.38 Windows overdue LogicOnly 会睡死主循环**：`check_redraw_requests`
   在 `window.request_redraw()` 后 250ms 内等不到 `RedrawRequested`
   （`MISSED_REDRAW_TIMEOUT`）就降级成 `PassMode::LogicOnly`（只调 `App::logic`、不调
   `ui`），并把窗口从 `windows_next_repaint_times` / `windows_redraw_deadlines` 两个调度表
   删掉。我们原来所有排帧都只写在 `PetApp::ui()` 末尾（`request_repaint_after`）和挂起分支
   的 1s 心跳里，`logic()` 从不请求重绘 → 一旦被降级成 LogicOnly，就没有任何定时唤醒，
   eframe 直接 `ControlFlow::Wait` 永久休眠（托盘右键消息是 posted message，优先级高于
   WM_PAINT；若右键刚好落在「已 request_redraw、WM_PAINT 还没派发」的窗口期，菜单模态
   循环挡住超过 250ms 后关菜单，正好踩中）。主线程没死但不再出帧：宠物定格最后一帧、
   解码 worker 满环阻塞，直到某个外部事件（鼠标扫过宠物 / hook / 托盘点击）再碰巧触发
   `request_repaint` 才醒——所以表现为「有几率卡死」。

修法：

- **P0 排帧兜底**：`PetApp::logic()` 每拍都调一次 `ctx.request_repaint_after`
  （可见/正常 500ms，隐藏/系统挂起 1000ms 对齐心跳；`run_logic` 开头
  `begin_pass_repaint_logic` 已重置 `repaint_delay`，所以兜底请求必能发出
  `RequestRepaint`）。正常完整帧由 `ui()` 末尾更短的 `when` 覆盖（eframe 取 min），
  30fps / idleFps / 隐藏 0% CPU 口径不变；即使被降级成 LogicOnly，最多 0.5s 自动续上帧链。
- **P0 看门狗**：新增 `platform::spawn_ui_watchdog`（`ui-watchdog` 线程）：`ui()`/挂起拍
  更新 `LAST_UI_FRAME_MS` 心跳，`logic()` 维护 `UI_EXPECT_FRAMES`（挂起态 false）；
  超过 2s 未出帧时写一条 warn 日志（同一次停摆只报一次）+ `wake_ui()` +
  `InvalidateRect(hwnd)` 强制触发 WM_PAINT→RedrawRequested→完整帧（绕开 egui 排程门控）。
  设置页的 `rfd` 原生文件对话框是阻塞模态，打开前先 `set_ui_expect_frames(false)` 防误报。
- **P1 托盘线程化**：tray-icon/muda 对象（`TrayIcon`/`Menu`/`MenuItem`/`Submenu`，都是
  `Rc<RefCell>` 非 Send）整体搬进独立 `tray-owner` 线程：该线程建托盘（隐藏窗自带线程
  消息队列）后自跑 `GetMessageW`/`TranslateMessage`/`DispatchMessageW` 消息泵；右键
  `TrackPopupMenu` 阻塞也只阻塞托盘线程，主循环照常 30fps（菜单开着宠物也继续动）。
  主线程的 `Tray` 退化成代理：`SetVisibleState` / `RefreshPlayMenu` /
  `SetZcodeEnabled` 经 mpsc + `PostThreadMessageW(WM_APP+42)` 唤醒托盘线程执行；菜单/托盘
  事件仍由原两条阻塞泵线程收 muda/tray-icon 全局 channel → 本地队列 + `wake_ui()`，
  `app::handle_tray_event` 逻辑不变。

验证：`cargo xtask verify` 全绿；真机验证托盘右键菜单打开期间主线程 CPU 仍 ~30%（旧版
会掉到 ~0）、关闭菜单后无卡死；主线程人为挂起 >500ms 模拟 overdue 降级后 500ms 内自愈；
隐藏态心跳仍 1s、CPU 0%。

## 8. 参考资料

- egui 透明窗问题：emilk/egui#4451（glow 透明黑窗）、#4458（always_on_top 显示异常）
- 动画 WebP 纯 Rust 解码：[image-rs/image-webp](https://github.com/image-rs/image-webp)
  （0.2+ 支持动画帧 + alpha，`into_frames()`）；备选 [zenwebp](https://crates.io/crates/zenwebp)
- 轻量 HTTP：[tiny_http](https://crates.io/crates/tiny_http)（同步线程 + mpsc，不引 tokio）
- Tauri 路线预检存档（若降级回退用）：`additional_browser_args` 会覆盖 wry 默认参数
  （wry#1805，需合并 `--disable-features` 列表）；同 exe 不同 args 需不同 data dir
  （tauri#11144）；窗口 owner 用 `setOwner`（GWLP_HWNDPARENT）
- Win32 备胎要点：`UpdateLayeredWindow`（premultiplied ARGB32）是原生桌宠的经典路径；
  per-pixel alpha 的 GL/DX 窗口走 `DwmEnableBlurBehindWindow` 空区域 + framebuffer alpha
