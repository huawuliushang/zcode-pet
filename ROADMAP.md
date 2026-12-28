# ROADMAP — zcode-pet 功能路线图（对照 dsh-pet）

> **历史文档（2026-12-24 注）**：项目已在 v0.3.0 重写为纯 Rust（egui + Win32），
> 文中 `src/`、Electron、`notify.mjs` 等路径与架构都是 Electron 时代的记录；现行架构、
> 逐阶段进度与实施口径见 [RUST-REWRITE.md](RUST-REWRITE.md)，日常构建/安装见 [README.md](README.md)。

> **定位**：这是一份「差距清单 + 施工单」，不是排期承诺。已经有的能力不再重复设计，
> 只记录**缺什么、参考哪份 dsh 实现、怎么验收**。补完一项就把 `[ ]` 改成 `[x]`，
> 并在末尾「变更记录」写一行。
>
> **基线**：2026-10-22，zcode-pet 初始提交（`feat: ZCode 桌面宠物`，开源准备时
> 历史重写过、hash 已变，按提交名索引），dsh-pet `df60ac3`。
> 下面的 dsh 参考路径均相对 `../dsh-pet/dsh-pet/`（工作区里的另一个仓库）。

## 1. 基线快照

| 维度       | zcode-pet                                                                                         | dsh-pet                                              |
| ---------- | ------------------------------------------------------------------------------------------------- | ---------------------------------------------------- |
| 非测试源码 | 4,195 行（M2 基线）                                                                               | 19,665 行                                            |
| 单测       | 70 个（physics / zcode-state / lifecycle / displays / pickers / actions / plugin-cache / config） | 986 个                                               |
| 动画素材   | 60 个 webm（36 鱼素材入库 + 24 GLM 本地换装实验），代码实际引用 23 个                             | 106 个 webm，全部进动画池                            |
| 运行形态   | 独立 Electron 桌面窗                                                                              | DSH 插件：浏览器 overlay + 桌面 helper + standalone  |
| 配置       | `assets/config.default.jsonc` + 用户层 config.jsonc + 设置窗口 + 托盘热重载（M2）                 | `assets/config.jsonc` + 用户层配置 + 设置页 + 热重载 |
| 对外接口   | 3 个（`/event` `/state` `/act`）                                                                  | 近 30 个 HTTP 端点 + 4 个 Cordis 方法                |
| 平台       | Windows 为主                                                                                      | Windows / Linux / macOS                              |
| 发布       | `private: true`，未打包                                                                           | npm 包 + 跨平台 Electron 运行时                      |

**一句话结论**：核心闭环（单宠 + 动画 + 拖拽抛掷 + ZCode 七事件联动）已经能用；
缺的是**配置/多实例、LLM 事件、对外接口、桌面工程**四块，按完整功能面约完成 20%。

## 2. 已经做完的（不要重做）

- 透明置顶窗、点击穿透、命中区、单实例锁、跨虚拟桌面：`src/main/index.ts`
- 多显示器工作区并集几何、热插拔：`src/shared/displays.ts`、`src/main/geometry.ts`
- 拖拽/抛掷物理（重力、反弹、摩擦、分步防穿墙、落地 Q 弹）：`src/shared/physics.ts`
- 漫游规划：`src/shared/motion.ts`
- A/B 双 video 交叉淡入、一次性动画回待机：`src/renderer/pet.ts`
- 点击回应、随机小动作、走路、右键简易菜单、气泡：`src/renderer/pet.ts`
- 七事件 → 六状态归约、工具名中文化、状态文案：`src/shared/zcode-state.ts`
- hook 静默上报（800ms 超时、退出码 0、stdout 干净）：`plugin/hooks/notify.mjs`
- `/state` `/act` 与 `/pet` 斜命令：`src/main/bridge.ts`、`plugin/commands/pet.md`
- 安装脚本（备份、只删自己的条目、回滚）：已迁 `rust/crates/xtask/src/install.rs`（原 `scripts/install-plugin.mjs`，2026-12 去 Node 化）
- 托盘、截图自检、素材校验、typecheck + 38 个单测

## 3. 差距总表

优先级：**P0 = 手感/正确性，先做**；**P1 = 产品化，能用得舒服**；**P2 = 生态/LLM，按需做**。
规模粗估：S < 1 天，M 1~3 天，L 1~2 周，XL > 2 周（单人、熟悉代码后的量级）。

| #   | 能力                           | dsh 参考                                                                          | zcode 现状                                          | 优先级 | 规模 | 完成 |
| --- | ------------------------------ | --------------------------------------------------------------------------------- | --------------------------------------------------- | ------ | ---- | ---- |
| 1   | 朝向镜像                       | `src/shared/state.ts` `PetFacing`、`src/client/pet.ts`                            | facing + videoBox 镜像 + 方向素材豁免（M1 已做）    | P0     | M    | [x]  |
| 2   | 连续动画链                     | `src/client/pet.ts` 的 `pickNext`、`src/shared/pickers.ts`、`assets/config.jsonc` | ended 驱动链 + 权重常量（M1 已做）                  | P0     | M    | [x]  |
| 3   | `result`（整理）档             | `src/shared/work-status.ts`                                                       | result 档 + 5s 滞回（M1 已做）                      | P0     | S    | [x]  |
| 4   | 工作气泡常驻 + 任务详情        | `src/client/pet.ts`、`src/host/work-status.ts`                                    | sticky 气泡 + extractTask（M1 已做）                | P0     | M    | [x]  |
| 5   | 气泡/工作模式小 bug            | —                                                                                 | say 竞态 / error 不锁 / 托盘探测（M1 已做）         | P0     | S    | [x]  |
| 6   | 配置文件 + 默认值              | `assets/config.jsonc`、`src/host/config.ts`                                       | jsonc 两层合并 + 整段替换（M2 已做）                | P1     | L    | [x]  |
| 7   | 设置界面                       | `src/client/settings.ts`（2014 行）                                               | 托盘「设置…」独立窗口（M2 已做）                    | P1     | L    | [x]  |
| 8   | 多宠物                         | `src/client/pet.ts` `PetMulti`、`runtime/electron-helper/main.js`                 | 单实例单窗口（2026-10-27 按用户决定暂缓）           | P1     | L    | [ ]  |
| 9   | 自定义动画 / pet pack          | `src/host/index.ts` 素材路由、`README` 方式四                                     | 散装 + 套件两层用户素材（M3 已做）                  | P1     | M    | [x]  |
| 10  | 位置/尺寸持久化                | `src/host/config.ts`                                                              | state.json 防抖写入 + 启动读回 clamp（M2 已做）     | P1     | S    | [x]  |
| 11  | 系统通知                       | `src/client/notify.ts`、`src/host/notify-events.ts`                               | 只有气泡，无系统 toast                              | P1     | M    | [ ]  |
| 12  | 自动启动 / 打包发布            | `scripts/prepare.js`、`runtime/electron-helper`                                   | `private: true`，无安装包                           | P1     | M    | [ ]  |
| 13  | 跨平台                         | `runtime/electron-helper/*`、README 兼容性                                        | Windows 路径/素材/测试为主                          | P1     | L    | [ ]  |
| 14  | 余额                           | `src/host/balance/`、`src/shared/balance/`                                        | 无                                                  | P2     | L    | [ ]  |
| 15  | 碎碎念                         | `src/host/whisper.ts`、`src/shared/whisper.ts`                                    | 无（素材里有 3 段碎碎念动画未用）                   | P2     | L    | [ ]  |
| 16  | 对话 + 记忆                    | `src/host/chat.ts`                                                                | 无                                                  | P2     | L    | [ ]  |
| 17  | 表情包                         | `src/host/memes.ts`                                                               | 无                                                  | P2     | M    | [ ]  |
| 18  | 对外 HTTP API 扩展             | `src/host/index.ts`、`API.md`、`openapi.yaml`                                     | 只有 `/event` `/state` `/act`                       | P2     | L    | [ ]  |
| 19  | 播放回执 / 锁 / 第三方菜单     | `src/host/playback.ts`、`src/host/lock.ts`、`src/host/menu.ts`                    | 无                                                  | P2     | L    | [ ]  |
| 20  | 弹弓 / 飞行点击积分 / 悬浮提示 | `src/shared/physics.ts`、`src/shared/score-popup.ts`、`src/shared/tooltip.ts`     | 无                                                  | P2     | M    | [ ]  |
| 21  | 宠物互撞                       | `src/shared/physics.ts` `collidePet`                                              | 无（依赖多宠，随其暂缓）                            | P2     | M    | [ ]  |
| 22  | 中英双语 / 无障碍              | `src/client/settings.ts`、`prefers-reduced-motion`                                | 中文；仅关闭视频过渡                                | P2     | S    | [ ]  |
| 23  | tokens 速度角标                | —（dsh 无此功能；读库做法参考 `zcode-fox-widget/lib/turn-cost.mjs`）              | 脚下 ⚡ 角标，实时单次速度 + 收工轮汇总（M 后新增） | P1     | M    | [x]  |

## 4. P0 — 手感与正确性

### 4.1 朝向镜像

- **现状**：`wander()` 抽了 `dir`，但只影响目标点；动画永远原样播放，宠物可能「面朝右却向左走」。
- **dsh 做法**：`PetFacing = 'left' | 'right'`，渲染端对容器贴 `scaleX(-1)`；`noMirror` 的
  文字类动画在镜像朝向时跳过（文字会反）。
- **实现要点**：
  1. `Pet` 增加 `facing`，`play()` 时按当前朝向设置容器 transform。
  2. 挤压动画目前直接写 `stage.style.transform = scaleY(...)`，会和 `scaleX(-1)` 互相覆盖——
     改成组合 transform（例如 `scaleX(${facing === 'right' ? -1 : 1}) scaleY(${s})`）或加一层
     专用 wrapper。
  3. 走路前按 `dir` 定朝向；转向动画（`东张西望`）播完翻转朝向。
  4. 给 `写代码` 等含文字/方向性动作加 `noMirror` 名单。
- **验收**：向左走时人物朝左，向右走时朝右；转身动画能翻转；文字类动画在镜像朝向时不被翻转。

### 4.2 连续动画链

- **现状**：`待机呼吸休闲` 无限循环，`startIdleLoop()` 每 9~23 秒才抽一次动作；
  权重 idle 62 / turn 10 / move 8 / action 20，大部分时间看起来是静止的。
- **dsh 做法**：每段动画（含待机）播完即按权重接下一段；顶层权重 idle/turn/move +
  categories 分类权重；事件动画不进随机链。
- **实现要点**：
  1. 把「定时抽动作」改成「`ended` 事件驱动」：一次播完 → 按权重抽下一段。
  2. 保留 workMode 抑制：工作期间只播工作动画，结束才恢复链。
  3. 权重先做成常量，等 P1 配置化再搬进配置。
  4. 一次性动画（点击回应、工作状态）仍用 `once`，不要进链。
- **验收**：静置 1 分钟能看到多段不同动作连续衔接，不闪黑、不长时间卡在同一帧；
  工作状态下不会被自主动作顶掉。

### 4.3 `result`（整理）档

- **现状**：`PostToolUse` 直接归到 `working`，六档里没有「工具完成、正在整理结果」。
- **实现思路**：ZCode 的 hook 只有七个事件，不需要新事件：
  - `PreToolUse` → `working`
  - `PostToolUse` → `result`
  - 下一个 `PreToolUse` / `UserPromptSubmit` → 回 `working`
  - `Stop` → `done`
- **注意事项**：工具调用密集时 `working ↔ result` 会高频横跳。dsh 用
  `WORK_STATE_GAP_MS`（约 400ms）滞回压抖动，这里也要加同样的节流。
- **动画**：`工作状态-清点归档` 已经在素材里（当前未引用），直接用。
- **验收**：连续多次工具调用时气泡/动画不抽搐；`/state` 能读到 `result` 档。

### 4.4 工作气泡常驻 + 任务详情

- **现状**：`pet.say(..., 4000)`，4 秒后气泡消失；没有「当前任务是什么」。
- **dsh 做法**：非终态（thinking/working/result/waiting）气泡常驻；success/error 播一遍、
  10 秒收起；`task` 来自 todo/write 工具输入，优先于随机文案。
- **实现要点**：
  1. `say()` 增加 `sticky` 模式；状态切换时先清旧气泡。
  2. 从 `payload.tool_input` 里提取 `TodoWrite` / `Write` 的文件名或 todo 第一条，
     截断后作为任务详情；拿不到就回落到随机文案。
  3. `done` / `error` 用 10 秒定时收起。
- **验收**：工作期间始终能看到「在干什么」；结束/出错后 10 秒内自动消失。

### 4.5 两个小 bug

- `src/renderer/pet.ts` 的 `say()` 没有 `clearTimeout` 上一次的隐藏定时器：
  连续说话时，新气泡可能被旧定时器提前隐藏。加一个 `bubbleTimer`。
- `src/renderer/renderer.ts` 在 `error` 后把 `workMode` 置为 true，直到下一个事件才恢复；
  出错动画播完回待机后，自主动作会一直被锁。让 error 动画 `ended` 后解锁，或用定时器兜底。
- `src/main/index.ts` 托盘「打开 ZCode」写死 `D:\Program Files\ZCode\ZCode.exe`：
  改成可配置路径 + 常见安装路径探测，找不到时禁用该项而不是静默失败。

## 5. P1 — 产品化

### 5.1 配置文件 + 默认值

- **目标**：所有硬编码的体验参数可改，且非法配置不崩。
- **参考**：`../dsh-pet/dsh-pet/assets/config.jsonc`（336 行，字段注释齐全）、
  `src/host/config.ts`（合并语义：对象字段整段替换，不做子键回填）。
- **建议字段**：`pet.size`、`pet.position`（corner/marginX/marginY）、`physics`、
  `animationWeights`、`animations`（idle/turn/clicks/moves/categories/events）、
  `workStatusTexts`、`font`、`notificationsEnabled`、`autostart`、`multiPets[]`。
- **落盘位置**：`app.getPath('userData')/config.jsonc`；包内放一份
  `assets/config.default.jsonc` 作为绝对正确的默认值来源。
- **验收**：删掉用户配置能回落默认；写错一个字段不会白屏/崩溃；改完能通过托盘或设置页重载。

### 5.2 设置界面

- **现状**：只有托盘和右键，改大小/位置要改代码。
- **dsh 参考**：`src/client/settings.ts`（多开、大小、位置、显示位置、余额开关、
  物理参数、AI 模型、字体、保存/同步）。
- **zcode 形态**：ZCode 没有宿主 UI 插槽，建议单独开一个普通 `BrowserWindow`
  （非透明、可缩放），或者做成 `pet://` 下的一个设置页；保存后通过 IPC 通知
  主进程重载配置。
- **验收**：不改代码能改大小、位置、物理手感、动画权重；保存即时生效。

### 5.3 多宠物

> **2026-10-27 按用户决定暂缓，不做多宠。** 单宠即当前最终形态：
> `/state` 协议保持单宠快照不动；互撞（总表 #21）随之搁置；本节的窗口表改造方案
> 留作将来重启时的参考，不排期。

- **现状**：`main/index.ts` 是一组单例全局变量（`petWindow`、`lastStatus`、`inputBusy`…）。
- **改造点**：
  1. 窗口表 `Map<petId, BrowserWindow>`、状态表 `Map<petId, snapshot>`。
  2. 每只宠物独立尺寸/位置/动画状态；`/state` 返回 `{ pets: { <id>: ... } }`。
  3. 托盘按宠物切换显示/隐藏（参考 `runtime/electron-helper/main.js` 的 `traySetPetDisplay`）。
  4. 宠物互撞（可选）：`shared/physics.ts` 的 `collidePet` 可以移植。
- **验收**：两只宠物同屏、各自独立拖拽/抛掷/动画；关掉一只不影响另一只。

### 5.4 自定义动画 / pet pack

- **已做（M3，2026-10-27）**：散装目录 `<userData>/animations/` + 人物套件
  `<userData>/pets/<套件名>-animation/`；`pet://` 的 webm 命名空间按**散装 → 套件 →
  内置**逐层回落，同名用户优先（放一套同名素材即整体换形象）；新名字进「换个动作」
  点播目录（`mergeMenuActions` 合并，文件名即显示名）；套件经配置顶层 `assetPack`
  选择（设置页下拉）；让新素材进空闲链/点击回应仍由用户层 config 的 animations 段
  点名（配置层本就认任意名字）。路径安全换成 dsh 的 normalize+尾分隔符前缀模式，
  外加 webm 单段名白名单。**原建议的 `<套件名>-config.json` 没做**：套件只管素材，
  行为差异用用户层 config 表达，需要时再加。

### 5.5 位置/尺寸持久化

- **现状**：重启回主屏右下角。
- **实现**：拖拽/抛掷停稳或窗口移动结束时防抖写入配置；启动时读回并用
  `clampPointToRegion` 夹到当前显示器（防止上次的屏幕已拔掉）。
- **验收**：移动后重启，宠物还在原位置；拔掉副屏后不跑到屏幕外。

### 5.6 系统通知

- **dsh 参考**：`src/client/notify.ts`（聚焦门、五类事件、点击聚焦）、
  `src/host/notify-events.ts`（turn/end、approval/asked、ask_user_question、agent/error）。
- **zcode 可用的信号**：七个 hook 里 `Stop`（完成）、`PermissionRequest`（权限）、
  `PostToolUseFailure`（失败）；没有 DSH 的 `turn/end reason`，需要从 payload 里
  取 `last_assistant_message` / `error` 自行判断。
- **实现**：Electron `Notification`，仅在宠物窗口/ ZCode 窗口失焦时弹；点击唤起 ZCode。
- **验收**：ZCode 在后台跑完/要权限时能收到系统通知；前台时不打扰。

### 5.7 自动启动 / 打包发布

- **自动启动**：Windows/macOS 用 `app.setLoginItemSettings`；Linux 写
  `~/.config/autostart/*.desktop`，做成配置开关。
- **打包**：electron-builder / electron-forge 出安装包；`package.json` 的 `private`
  改为可发布（或明确只做本地安装包）；资源清单要包含 `assets/webm`、字体、托盘图标。
- **验收**：新机器装完能开机自启、托盘可见、卸载干净。

### 5.8 跨平台

- 托盘「打开 ZCode」改为探测（`ZCODE_EXE` 环境变量 → 常见安装路径 → PATH）。
- macOS：模板托盘图标、`setVisibleOnAllWorkspaces` 行为、窗口层级；素材透明解码。
- Linux：透明窗/点击穿透在部分 WM 下受限，需要降级策略（参考 dsh 的无显示环境检测）。
- 构建脚本里的路径分隔符、`cmd /c` 之类 Windows 特判要复核。
- **验收**：三端至少能启动、显示、拖拽、联动；CI 或手动清单记录结果。

## 6. P2 — LLM 与生态

> 这一层工作量最大，且有一个前提问题：**ZCode 不向外部进程暴露 LLM 调用接口**。
> dsh 能用 `ctx.llm`，zcode-pet 只能自己配 provider（baseURL/apiKey/model），
> 或者复用 ZCode 的配置文件（不稳定，版本一变就坏）。先决定走哪条路再动手。

### 6.1 余额

- 参考：`src/host/balance/`（deepseek-official / opencode-go / commandcode）、
  `src/shared/balance/`（解析、百分比、分档、气泡行）。
- 需要：provider 配置、API key、HTTP 请求、6 档百分比、失败原因气泡。
- 验收：三档余额能拉到并播对应动画；未配置/失败时明确说明，不静默。

### 6.2 碎碎念

- 参考：`src/host/whisper.ts`、`src/host/persona.ts`、`src/host/time-context.ts`、
  `src/host/memes.ts`、`src/host/model-selection.ts`。
- 需要：周期定时器、手动菜单、人设、时间背景、表情包配图、模型回落。
- 素材里已有 3 段碎碎念动画（当前未引用），可以直接用。
- 验收：到点自动说一句 + 气泡；右键可手动触发；失败不伪造文案。

### 6.3 对话 + 记忆

- 参考：`src/host/chat.ts`（最近 N 轮、256 token、60s 超时、配图、记忆持久化）。
- 需要：输入框（单独小窗或设置窗里的输入区）、`memory.json`、多轮历史、清空记忆。
- 验收：重启后还能接着聊；历史轮数可配置。

### 6.4 对外接口扩展

- 参考：`../dsh-pet/API.md`、`openapi.yaml`、`src/host/index.ts`。
- 建议按需补，不必一次全做：
  - `/anim` + 播放回执 + `GET /playback/{id}?wait=`（第三方点播最需要）
  - `/state` 长轮询（`?since=&timeout=`）
  - `/config`（读/写，带校验）
  - `/work-status`（外部写入工作状态）
  - `/position`、`/throw`、`/lock`
  - `/menu/events`、`/menu/item`（第三方右键菜单）
  - `/models`（如果做了 LLM）
- **安全**：只绑 `127.0.0.1`，请求体上限，写操作可选 token；不要照搬 DSH 的 `surface`
  参数（zcode 没有多渲染端，除非将来加浏览器端）。
- 验收：`curl` 能完成点播/查询/等待；第三方菜单项能注册并收到点击。

### 6.5 播放回执 / 锁 / 第三方菜单

- `playback.ts`：accepted → playing → ended/failed/cancelled，终态不可变；
  等待者支持 `wait=ended,failed&timeout=`。
- `lock.ts`：第三方在改位置/抛掷前拿锁，释放必须永远成功。
- `menu.ts`：owner → label → petId 的闩锁式注册表，查询即消费。
- 这三个是「别人愿意接进来」的关键，建议和 6.4 一起做。

### 6.6 小玩法

- 弹弓（双击拽出皮筋）、飞行中点击积分 + 粒子、悬浮名称提示、宠物互撞。
- 代码基础：`src/shared/physics.ts` 里已有 `slingshotVelocity`（当前未被调用）、
  dsh 的 `score-popup.ts` / `tooltip.ts` 可以移植。
- 验收：双击宠物能拉弓；飞行中点击有分数；鼠标悬停显示名字。

## 7. 明确不做

这些是 dsh 的宿主架构带来的，zcode-pet 不需要 1:1 对齐：

- **浏览器 overlay**：ZCode 插件体系没有客户端 UI 注入槽，独立 Electron 窗就是正解。
- **Cordis 服务**：zcode 没有 Cordis，对应能力用 HTTP 接口替代。
- **Safari / HEVC `.mov`**：Electron 用 Chromium，直接播 VP9-alpha webm。
- **DSH bridge 模式 / 访问闸门适配**：不依赖 DSH，没有这个问题。
- **DSH 设置页插槽**：改成独立设置窗口。

## 8. 建议里程碑

| 里程碑          | 内容                                            | 完成标志                            |
| --------------- | ----------------------------------------------- | ----------------------------------- |
| M1 手感补齐     | P0 全部（镜像、动画链、result、气泡、两个 bug） | 静置 1 分钟动作自然；工作状态不抽搐 |
| M2 可配置单宠   | 5.1 + 5.2 + 5.5（5.6/5.7 按用户决定暂缓）       | 不改代码能改大小/位置/手感 ✅       |
| M3 素材与跨平台 | 5.4 + 5.8（5.3 多宠按用户决定暂缓）             | 丢 webm 即生效；三端能跑            |
| M4 LLM 能力     | 6.1 + 6.2 + 6.3                                 | 余额/碎碎念/对话可用，失败有原因    |
| M5 对外生态     | 6.4 + 6.5 + 6.6                                 | 第三方能点播/注册菜单/拿播放回执    |

M1/M2 是「从能用到好用」，建议优先；M4 之前先解决 provider 配置与密钥存储；
M5 可以按真实需求逐项补，不必等 LLM。

## 9. 已知问题清单

- [x] `say()` 的隐藏定时器竞态（`src/renderer/pet.ts`）——M1 修复：`bubbleTimer` 每次先清
- [x] `error` 后 `workMode` 不解锁（`src/renderer/renderer.ts`）——M1 修复：error 从一开始就不锁（与 done 同语义），动画播完经 `onAnimEnded` 回空闲链
- [x] 托盘「打开 ZCode」写死路径（`src/main/index.ts`）——M1 修复：`ZCODE_EXE` 环境变量 + 常见安装路径探测，找不到时禁用该菜单项
- [x] 素材未引用偏多：换装实验期间 36 个鱼素材全部未被代码引用，GLM 24 个里 23 个在用
      （只有 `emotion-exasperated` 闲着——M2 起已进「换个动作」目录，全部 24 个都在用）。
      收尾（2026-10-27）：36 个鱼 webm 先迁至 `legacy/fish-webm/` 留档，开源准备时
      （同日）连留档与 git 历史一并清除，仓库不再含任何鱼素材；运行包只有 GLM 的 24 个。
- [x] `scripts/check-assets.mjs` 的扫描模式还认旧的池常量名（M2 已修：动画名搬进
      `assets/config.default.jsonc`，校验改用 shared/config.ts 的 JSONC 解析器真解析配置，
      `play('xxx')` 字面量与 actions.ts 目录仍照旧扫）
- [ ] `/state` 是单宠快照，多宠改造时要改协议（会破坏现有 `/pet` 命令，需同步改）
      ——多宠暂缓后协议保持现状，此项随之搁置，仅当重启多宠时才需要处理
- [x] 没有配置文件的问题（M2 已做）：尺寸/物理/动画池/文案/权重全部进
      `assets/config.default.jsonc` + 用户层 `config.jsonc`，设置页可改，托盘可热重载

## 10. 维护约定

1. 每补完一项：勾选对应条目的复选框，在「变更记录」加一行（日期 + 一句话）。
2. 基线数字（行数/测试数/素材数）在里程碑完成后更新一次，不要每次提交都改。
3. 新增差距先写进第 3 节总表，再决定优先级；不要在代码里留「TODO + 口头约定」。
4. 改对外接口时同步更新 `README.md` 和本文件第 6.4 节；如果将来补了 `API.md`/`openapi.yaml`，
   按 dsh 的规矩四处同步（文档、规范、实现、测试）。
5. 保留 zcode-pet 的架构优势：独立进程、hook 静默、ZCode 关掉也能活。
   **移植功能，不移植 dsh 的宿主耦合。**

## 变更记录

- 2026-10-22：初版，基于 zcode-pet 初始提交（`feat: ZCode 桌面宠物`）/ dsh-pet `df60ac3` 的代码与素材盘点。
- 2026-10-22：插件化打包（`npm run build:plugin`）。插件自带 `app/` + `runtime/`（Electron），
  hook 改用 `ELECTRON_RUN_AS_NODE` 执行、不再依赖系统 Node；`SessionStart` 自动拉起桌宠。
  5.7 的「打包」部分已覆盖，开机自启/安装包仍未做。
- 2026-10-22：宿主生命周期绑定。插件拉起的桌宠设置 `ZCODE_PET_BOUND_TO_ZCODE=1`，
  每 2 秒探活 ZCode 主进程；宿主退出后自动退出，宿主重启自动改绑（`shared/lifecycle.ts`，
  新增 6 个解析器单测）。手动 `npm start` 仍保持独立常驻。
- 2026-10-23：**M1 手感补齐（P0 五项全部完成）**，在 GLM 换装实验的工作区状态下实施
  （素材名按 GLM 英文名落表；鱼素材基线的对应关系见各表注释）：
  - 朝向镜像：`PetFacing`（left=素材原样 / right=videoBox 镜像 scaleX(-1)），镜像只翻视频层，
    命中区/气泡不跟着翻；`move-left/right` 是预翻转素材，播它们豁免镜像并隐含设朝向；
    转身（look）播完翻转朝向。GLM 包暂无带文字动画，`NO_MIRROR_ANIMS` 机制就绪、名单留空。
  - 连续动画链：删掉 9~23 秒定时抽动作，改为 **ended 事件驱动**——每段（含待机，按有限段播）
    播完按权重接下一段（idle 62 / turn 10 / move 8 / action 20，常量 `CHAIN_WEIGHTS`）；
    工作模式下动画播完**重播**工作动画（旧行为是缩回待机装没事）；统一路由 `onAnimEnded`。
  - `result`（整理）档：PostToolUse → result；working↔result 互切由 `WORK_STATE_GAP_MS=5000`
    滞回压住（与 dsh 实际值一致，ROADMAP 初版估的 400ms 有误）；task 变化不压；纯函数实现
    （`busyAt` 时间锚），测试 24→24+ 新增滞回/任务用例。
  - 工作气泡常驻：thinking/working/result/waiting 常驻并随 tool/task 刷新，done/error 展示
    10 秒；`extractTask` 从 TodoWrite 取第一条未完成待办、Write/Edit 取文件名，展示为
    「改文件：pet.ts」式点名（优先于随机文案）。
  - 三个小 bug：`say()` 先清旧定时器（气泡闪没）；error 不再锁 workMode（出错动画播完回链）；
    托盘「打开 ZCode」改为 `ZCODE_EXE` 环境变量 + 常见路径探测，找不到禁用菜单项。
  - 验收：`npm run verify` 全绿（55 测试）；截图通道验收 idle / result / waiting 三档，
    顺带补上了 GLM 换装的视觉验收。素材包各段时长统一约 5.2s，链式节奏以此为准。
- 2026-10-23：**GLM 女仆角色转正**（用户拍板，不再是实验）。代码里的映射表以 GLM 素材名
  为正式基线；上游衍生素材因非商用许可继续不入 git（`.git/info/exclude`），
  转码脚本已迁 `rust/crates/xtask/src/port_glm.rs`（原 `scripts/port-glm-assets.mjs`，2026-12 去 Node 化），克隆后须跑 `cargo xtask port-glm` 重新生成素材；
  README 的映射表/素材来源/许可章节同步改写。原鱼 webm 保留在 git 里作回落。
- 2026-10-23：手动转身。`Pet.flipFacing()` 立即翻转朝向（顺手清掉挂起的自动转身标记，
  用户操作优先于动画回调），入口三处：右键菜单「转个身」、托盘菜单（TrayAction 新增
  `flip-facing`）、`/pet flip` 斜命令。朝向本身不持久化——重启回默认朝左，等 P1 配置化一起做。
- 2026-10-23：「换个动作」大修。原来只从 6 个的 IDLE_ACTIONS 抽、不排除当前动画，且池里
  的 reviewing 就是工作档动画——ZCode 忙时点它有 1/6 概率纹丝不动，其余选择 5 秒后也被
  工作动画接回去，观感「总是一个动作」。现在改用 MENU_ACTIONS（空闲∪随机∪点击回应并集
  - 闲置的 emotion-exasperated + jump/look，共 17 个）并排除正在播的动画；右键菜单与托盘
    统一走 `replay()`；check-assets 扫描名单补 MENU_ACTIONS。工作期间点播仍会被工作动画
    接回（设计如此：工作优先），但至少每次点都有可见变化。
- 2026-10-23：「换个动作」可点名。新增 `shared/actions.ts` 目录（17 个动作 + 中文名，
  右键菜单/托盘/测试共用）：右键点「换个动作」进选择页（随机 + 两列动作目录 + 返回，
  自动收起放宽到 12 秒）；托盘改子菜单（随机来一个 + 按名点名，TrayAction 新增
  `play-anim` 携带动画名，preload 转发第二参数）；`/pet replay` 随机、`/pet play <动作>`
  点名（中文名/英文名都认）。契约测试 actions.test.ts 钉住「有素材、名字不重复」。
- 2026-10-27：**M2 主体落地（5.1 + 5.5 + 5.2；5.6/5.7 按用户决定暂缓）**。
  - 5.1 配置层：`assets/config.default.jsonc`（唯一默认值来源，带注释）+ 用户层
    `<userData>/config.jsonc` 两层合并（语义抄 dsh：顶层整段替换、没写静默取默认、
    写了非法告警回落）；纯函数与校验在 `shared/config.ts`（11 个新单测，含「默认文件
    永远合法」钉子）；尺寸/物理/权重/动画池/工作文案/ZCode 路径全部搬进配置，
    `WORK_STATE_ANIM`/`WORK_STATE_TEXT` 与 pet.ts 的池常量删除。渲染端经
    `--pet-config=` 启动参数拿首份、`pet:reload` 推送热更新（applyConfig 只重排尺寸
    派生的 DOM，物理/池/文案换引用即生效）。
  - 5.5 位置持久化：朝向与上次位置存 `<userData>/state.json`（与 config 分文件——
    高频防抖写盘不毁用户手改的配置注释）；渲染端停稳补报一帧静止位置（enterIdle 里
    reportBounds，否则抛掷收口后主进程拿不到 vx=0 的终位）→ 主进程 1.5s 防抖落盘，
    before-quit flush 兜底；启动读回并 clampPointToRegion 夹回现存显示器。
    顺手修了构造/resetPosition 的 anchorPixel 绝对坐标被二次叠加 hull/area 原点的
    旧错位隐患。
  - 5.2 设置窗口：托盘「设置…」开独立 BrowserWindow（settings.html/ts 第三份构建
    入口），表单覆盖尺寸/角落/边距/记住位置/物理五参/三档权重/七档文案/ZCode 路径，
    保存走「传了才算白名单 + 未提交字段透传」(dsh saveUserConfig 语义)，
    `animations` 段不在表单里、保存时原样透传；「恢复默认」删用户层文件。
    另有「重载配置」托盘项与「打开配置文件夹」。
  - 工程配套：check-assets 改为用 shared 的 JSONC 解析器真扫默认配置（顺带修了
    旧池常量名扫描盲区）；构建加 settings 入口；`ZCODE_PET_SETTINGS_SHOT` 截图自检。
  - 踩坑记录：prettier `trailingComma:"all"` 会给 jsonc 加尾逗号 → 严格 JSON.parse
    拒绝（dsh 用 .prettierignore 忽略 assets 解决，照抄），「默认文件永远合法」单测
    正好当场拦住。验收：verify 全绿（70 测试）、截图通道验过启动/事件/设置页回填/
    用户层覆盖（尺寸 280 生效）/state.json 落盘。
- 2026-10-27（补充）：按用户要求微调。①右键菜单加「设置」入口（`pet:open-settings`
  IPC，与托盘同一条 openSettings 路径）；②尺寸从绝对 DIP 改为**相对原尺寸的百分比**
  （`pet.size` → `pet.scale`，默认 100 = 462 DIP，合法区间 [25, 400] 由用户拍板；
  DIP 换算收口在 shared/config.ts 的 `petDipSize`，主进程建窗与渲染端共用，不各算各的）。
- 2026-10-27：**多宠暂缓（用户拍板「暂缓不做了」），单宠即当前最终形态**。总表 #8 与
  5.3、M3（改名「素材与跨平台」，剩 5.4 + 5.8）同步标注；互撞 #21、`/state` 多宠协议
  条目随之搁置。5.3 的窗口表方案保留作将来重启的参考，不排期。
- 2026-10-27：**5.4 自定义动画 / 人物套件落地（M3 过半）**。两个用户素材目录
  （散装 `animations/`、套件 `pets/<名>-animation/`）+ 同名用户优先的三层 webm 解析
  （散装 → 套件 → 内置）；配置新增顶层 `assetPack` 选套件（设置页「素材套件」下拉 +
  「打开素材文件夹」入口）；「换个动作」目录动态化（`mergeMenuActions`，文件名即
  显示名，经 `pet:user-anims` 推送热更）；`pet://` 路径校验换 dsh 模式并加 webm
  单段名白名单。新增 shared/user-assets.ts 纯函数层，测试 70 → 81。同名替换即时
  生效、新名字重载后进目录（README「自定义动画与人物套件」有完整口径）。
- 2026-10-27（补充）：**按用户反馈把素材管理做成设置页一等公民**（原版要求用户去
  资源管理器放文件，"一点都不智能"）。设置页新增「动画与形象」分区：动作清单
  （`buildAssetItems` 并集 + 来源徽标 内置/散装/套件/·替换）逐项**预览**（桌宠当场
  播，`preview <名>` 动词走 /act 通道）/删除；**文件选择器导入动画**（多选 webm，
  即时生效进点播目录）；**文件夹选择器导入套件（导入即启用）**；「当前形象」下拉
  即时切换（assetPack 移出「保存」表单，由本区独占管理）。`assets:*` IPC 家族 +
  `ZCODE_PET_SETTINGS_PANE` 截图自检钩子；测试 81 → 84，设置页截图通道验收
  （24 卡网格、替换徽标、套件计数下拉均正确）。
- 2026-10-27（补充二）：用户指出清单里出现了原 DSH 鲸鱼的动作（可爱宅舞/吃Token 等）。
  原因：inventory 初版扫 `assets/webm` 全目录（60 个文件），而其中 36 个鱼素材是
  **未被任何配置引用**的回落保底（GLM 素材不入 git，克隆后须重新生成）。修复：
  清单的「内置」定义改为**当前配置引用的动画 ∪ 点播目录**（新增纯函数
  `referencedAnimNames`，引用即生效——用户把鱼动画写进配置池它也会自然出现），
  鱼素材沉睡不出现在任何界面、也不可 /pet 点名（本就不在点播目录）。测试 84 → 85，
  截图复验（24 卡全 GLM、无中文名鱼动作）。
- 2026-10-27（补充三）：**鱼素材整体迁出运行包**（用户拍板）。36 个鱼 webm 从
  `assets/webm/` git mv 至仓库 `legacy/fish-webm/` 留档——不随插件构建分发、无任何
  代码引用，`assets/webm` 只剩当前角色 GLM 的 24 个。同轮把 README「素材来源」的
  许可表述改精确：上游项目代码 Apache-2.0 + Commons Clause（作者注明按 OSI 不算
  开源）、旧图与立绘各自授权且上游注明「未验证通用再分发许可」——个人本地转码
  使用没问题，素材入 git / 构建物对外分发的口径由作者自行把握（2026-12-28 起
  素材已经多轮深度修改，不再受此约束）。
- 2026-10-27（补充四）：用户指出清单里 7 个动画是纯英文卡（idle/working/waiting/
  fail/throw-loop/move-left/move-right）。原因：中文名原本只挂在点播目录
  MENU_ACTIONS 上，这 7 个功能位动画当初刻意不进目录（脱离状态机单播观感怪）。
  新增 `FUNCTIONAL_ANIM_LABELS` 表：进清单展示、不进点播目录；并加契约测试
  「默认配置引用的每个动画都有中文名」，以后往配置池加新动画忘了配中文名会在
  verify 拦下。测试 85 → 86，截图复验 24 卡全中文。
- 2026-10-27（开源准备）：按用户决定开源。**默认形象维持 GLM**（素材经转码脚本
  自理，不随仓库分发——上游衍生素材的许可口径 2026-12-28 起由作者自行把握），
  **鲸鱼娘素材连 legacy
  留档带 git 历史一并清除**（git-filter-repo 重写全部 17 个提交，仓库 18.6 MiB →
  2.74 MiB；重写前全量备份在仓库外 `../zcode-pet-pre-rewrite.bundle`）。配套：
  port 脚本素材源路径参数化（版本不再钉死）并补 logo-glm.png 生成；托盘/
  brand-electron 在无素材环境占位圆点/跳过图标（原鲸鱼 logo 回落删除）；README
  快速开始重写（素材两路获取指引 + 「构建物不得分发」警告置顶）；LICENSE（MIT）
  落盘、package.json 去 private 加 port:glm；check-assets 与 actions 契约测试在
  无素材环境降级/带因跳过；新增 GitHub Actions CI（verify + format:check）。
  模拟克隆验收：无素材克隆跑 verify 全绿（84 pass + 2 skip），check-assets 输出
  降级指引；本机有素材时严格模式照旧（86/86）。
- 2026-10-27（补充五）：**仓库定为私有自用，GLM 素材全部入库**（用户拍板）。个人
  使用不构成分发，`assets/webm/` 24 个 webm + `assets/logo-glm.png` 从
  `.git/info/exclude` 移除并直接提交——跨机克隆私库即用，转码脚本降级为「上游
  升级时更新素材」的工具。**铁律写入 README 素材来源节：转公开前必须先
  filter-repo 清除素材并重写历史**（命令原文在 README），exclude 里留了注释版
  条目防回灌。check-assets/契约测试的无素材降级逻辑保留（转公开后的克隆形态
  依然走得通）。代码注释 9 处口径同步。
- 2026-11-01：**tokens 速度角标（总表 #23）**。干活时宠物脚下常驻「⚡ 42 tok/s」
  （每次模型调用完成即刷新），收工随 done 档定格「⚡ 总token · 轮均速度」10 秒后收，
  设置页可关（`tokenSpeed.enabled`）。要点：
  - **数据源是直读 ZCode 用量库，不是 hook**——hook 载荷不带 token 用量（fox-widget
    同样不依赖）。读法照抄 fox-widget：`node:sqlite` readOnly + timeout 2s、打开失败
    5s 退避、查询失败弃句柄重开；`ZCODE_HOME` 可覆盖库路径。对本机库做了打开前后
    字节数对比，**零写入已实测证实**。
  - **真实库比 fox-widget 手写 fixture 富**（PRAGMA table_info 定案）：model_usage
    每行自带 first_token_at / completed_at / duration_ms / time_to_first_token_ms，
    可算精确单次生成速度（窗口 = completed_at − first_token_at，与 duration − ttft
    实测恒等；<500ms 视为 TTFT 假尖峰拒出数）；turn_usage 没有 running 态——轮行
    只在轮结束落库，所以**实时盯 model_usage（调用行轮中即落），轮汇总才用
    turn_usage**，轮均分母用 first_model_start_at 剔除轮首开销。不做相邻行差分
    （区间含工具时间，失真）。
  - 分层：算式/格式化在 `shared/token-speed.ts`（12 个单测钉契约，含 12345→"12.3k"、
    19997→"20k" 锚点）；读库薄壳 `main/usage-watcher.ts`（2.5s 两条小查询实测
    ≈18ms，首拍只对齐不发样防误报历史轮；Stop 事件触发即时 poke 降低定格延迟）；
    渲染端 `renderer.ts` 按工作档门控显隐（sticky 显实时、done 显定格），样本与
    状态两条到达路径都触发重刷；`/state` 快照附带 tokenSpeed 字段（/pet 命令兼容）。
  - 配置五件套走标准流程（默认 jsonc + 守卫 + 整段替换 + 设置页开关）；关开关仅
    隐藏角标，轮询照跑（不值得为它接热重载生命周期）。测试 86 → 99。
- 2026-11-01（补充）：**收工定格速度改纯生成口径**（用户指出两数应可比）。原轮均
  分母是整轮墙钟（first_model_start_at → completed_at），工具执行时间被摊进去，
  本轮实测 62.7 tok/s，与干活时实时的 100+ 对不上；改为 Σtokens ÷ Σ各次调用
  生成窗口（每段从各自首 token 起算，TTFT 不进分母），同轮 ≈146.7 tok/s，与实时
  同语义。墙钟轮均保留作回落（旧库无 first_token_at 时），聚合查询走
  model_usage_session_turn_idx（轮内几十行，瞬间）。测试 99 → 101。
