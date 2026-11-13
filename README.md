# zcode-pet

一只住在 Windows 桌面上的 Q 版蓝发小女仆（GLM 女仆），盯着你的 ZCode 干活：你提问她托腮想，调工具她埋头点按，**要权限批准她举手、气泡变橙色**（ZCode 在后台也看得见），失败垂头、收工蹦跳。ZCode 没开时她自己溜达、打盹、被拖来甩去。

> **私有仓库（自用）**：角色素材（素材上游 衍生，非商用）已入库供本人跨机使用；**转公开前必须移除素材并重写 git 历史**，见[参考与来源](#参考与来源)。

## 架构：独立进程 + 插件

ZCode 插件体系只有 skills / commands / hooks / MCP / agents，**没有 UI 注入槽**，所以桌宠是独立 Electron 进程，靠 hooks 联动（同型参考 [zcode-fox-widget](https://github.com/pigeon189/zcode-fox-widget)，那边 3 个 hook，这边 7 个）：

```
┌─────────────────────┐   hook（stdin JSON）   ┌──────────────────────────┐
│  ZCode 客户端       │ ─────────────────────► │ hooks/notify.cmd         │
│  (7 个 hook 事件)   │                        │  → notify.mjs            │
└─────────────────────┘                        │  一次本地 HTTP POST      │
                                               └───────────┬──────────────┘
                                                           │ http://127.0.0.1:7411/event
┌──────────────────────────────────────────────────────────▼──────────────┐
│  zcode-pet（独立 Electron 进程）                                        │
│   main/bridge.ts          收事件，白名单校验                            │
│   shared/zcode-state.ts   事件 → 工作状态（纯函数，24 个单测钉契约）     │
│   renderer/pet.ts         状态 → 动画 + 气泡 + 拖拽抛掷物理             │
│   main/index.ts           透明置顶窗 / 托盘 / 多屏几何 / 点击穿透        │
└──────────────────────────────────────────────────────────────────────────┘
```

手动 `npm start` 不依赖 ZCode、独立常驻；插件拉起的实例绑定宿主生命周期；hook 连不上时静默退出，不拖慢 ZCode。

## 安装

构建需要 Node ≥ 22.12；插件装好后运行不依赖系统 Node（hook 用自带 Electron runtime 执行）。

### 方式一：ZCode 插件（推荐）

```bash
npm install          # 首次：下载 Electron（约 250MB）+ 给 runtime 改名换图标
npm run build:plugin # 组装自包含插件 → ../plugins/zcode-pet（约 380MB）
```

```
plugins/
  marketplace.json
  zcode-pet/
    .zcode-plugin/plugin.json
    hooks/                  # hooks.json + notify.mjs + notify.cmd + launch.cmd
    commands/pet.md
    app/                    # package.json + lib/ + assets/
    runtime/                # zcode-pet.exe + Chromium 资源（约 357MB；Electron 的
                            # default_app.asar 以 .asar.pack 随包，启动前由 hook 还原）
```

ZCode 里「插件市场 → 添加 → 添加插件市场」粘贴 `D:\git\pet\plugins`，安装后**新建任务**即自动拉起。关键点：

- hook 用自带 `runtime/zcode-pet.exe`（`ELECTRON_RUN_AS_NODE=1`）执行 `notify.mjs`，不依赖系统 Node。
- Electron exe 会被改名 `zcode-pet.exe`、写入图标（`scripts/brand-electron.mjs`）；桌宠运行中改不了（exe 被锁，会明确报错）。
- 自动拉起只在 `SessionStart`；托盘主动「退出」后要等下一次新会话。
- **生命周期绑定**：插件拉起时设 `ZCODE_PET_BOUND_TO_ZCODE=1`，每 2 秒探活 ZCode，退出后最多 6 秒自动退出，ZCode 重启自动改绑。手动 `npm start` 不绑定。`/state` 的 `lifecycle` 可查。
- hook 入口目前是 `cmd.exe` 包装，macOS/Linux 用方式二。

> 插件 hooks 是唯一注册方式；`npm run install:zcode` 只用于临时开发。两者不要同装——`install:zcode` 检测到市场里已装 zcode-pet 会直接拒绝（`--force` 可强制）。

#### 清理插件版本缓存

ZCode 按版本各缓存一份（每份约 380MB），装新版不删旧版。新版桌宠启动时自动删同级更旧副本（旧实例占锁时等下次补删）；手动：

```bash
npm run clean:cache              # 各市场只留最新版
npm run clean:cache -- --all     # 连最新一起删
npm run clean:cache -- --dry-run # 只打印
```

### 方式二：源码运行（开发 / macOS·Linux）

```bash
npm install && npm start   # start = build + 启动；托盘左键显隐、右键菜单
```

可选手动挂 hook（不装插件）：

```bash
npm run install:zcode      # 七个事件写入 ~/.zcode/cli/config.json（备份、失败回滚、绝对路径）
npm run uninstall:zcode    # 只删自己的条目
```

### 更新角色素材（可选）

装 [ffmpeg](https://ffmpeg.org)，从 [素材上游 releases](https://github.com/素材上游作者/素材上游/releases) 下载发行包解压：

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
| 托盘          | 左键显隐；右键：换个动作、转身、**设置…**、重载配置、打开 ZCode、退出 |
| `/pet` 斜命令 | 查看状态；`/pet dance`、`/pet play <动作名>`（中英文都行）、`reset`   |

「换个动作」打开选择目录：内置 17 个动作带中文名，用户素材按文件名追加。

## 配置与设置

- **内置默认**：`assets/config.default.jsonc`（带中文注释）。
- **用户层**：`%APPDATA%/zcode-pet/config.jsonc`，写了的字段**整段替换**默认，支持 `//` 注释；托盘「重载配置」生效。
- **位置状态**：`<userData>/state.json` 停稳约 1.5 秒防抖写入，重启回原地；设置里可关「记住位置」。

尺寸 `pet.scale` 是相对原尺寸的百分比（默认 100 = 462 DIP 宽，合法 25%–400%）。托盘右键「设置…」表单保存即生效；动画池（`animations` 段）设置页不管理，保存时原样透传。「恢复默认」删用户层文件。

## 自定义动画与形象

设置 → **动画与形象**：动作清单（带来源徽标、可预览、可删）、导入动画（散装 webm，可多选）、导入形象套件（文件夹名即套件名，整套换形象），全部即时生效。

手动放文件到 `%APPDATA%/zcode-pet/`（设置页左下角可直达）：

```
animations/               散装动作：单个 webm
pets/<套件名>-animation/   人物套件：整套素材，「当前形象」下拉可选
```

- 动画名 = 文件名（不含 .webm），中文可直接点名；**同名用户优先**，解析顺序：散装 → 当前套件 → 内置（套件里放同名 webm 即整套换形象）。
- 同名替换立即生效（每次播放现查盘）；新名字要「重载配置」才进点播目录。
- 素材要求 640×360 VP9-alpha webm（转码参数参考 `port-glm-assets.mjs`）；目录约定沿用 dsh-pet 的 pet pack。

## 事件 → 状态映射

规则集中在 `src/shared/zcode-state.ts`（纯函数）。动画与文案列来自默认配置，改配置即换：

| ZCode 事件           | 工作状态 | 动画      | 气泡                 |
| -------------------- | -------- | --------- | -------------------- |
| `SessionStart`       | idle     | idle      | 我在这儿蹲着         |
| `UserPromptSubmit`   | thinking | working   | 让我想想……           |
| `PreToolUse`         | working  | reviewing | 干活ing（改文件）    |
| `PostToolUse`        | result   | look      | 这步成了，收个尾     |
| `PostToolUseFailure` | error    | fail      | 手滑了：<错误摘要>   |
| `PermissionRequest`  | waiting  | waiting   | 等你点头呢（跑命令） |
| `Stop`               | done     | jump      | 收工～               |

设计要点：`PostToolUse` 归 result（整理档）而非切回 thinking，working↔result 由 5 秒滞回（`WORK_STATE_GAP_MS`）压住，防工具秒回时换片轰炸；同状态不重播动画（`shouldInterrupt`）但任务详情变了会刷新气泡；干活期间气泡常驻点名任务（「改文件：pet.ts」），done/error 10 秒收起。

## tokens 速度角标

干活时宠物脚下常驻一枚 ⚡ 角标（设置页可关）：每次模型调用完成即刷新为该次的生成速度「⚡ 42 tok/s」（口径 = 生成 token 数 ÷ 生成窗口，已剔除首字延迟）；收工后随 done 档定格为「⚡ 51.7k tok · 146.7 tok/s」（本轮总量 + 纯生成速度，Σtokens ÷ Σ各次调用窗口，与实时同口径、可直接比；不含跑工具的等待时间）。

数据不来自 hook（hook 载荷没有用量），而是主进程**只读轮询** ZCode 自己落库的用量 SQLite（`~/.zcode/cli/db/db.sqlite`，`ZCODE_HOME` 可覆盖）——桌宠对该库零写入，库不可用时角标静默不显示，其余功能不受影响。算式与格式化在 `src/shared/token-speed.ts`（纯函数单测钉契约），读库薄壳在 `src/main/usage-watcher.ts`。

## 代码结构

```
src/
  shared/      纯逻辑：物理、多屏几何、漫游、宿主生命周期、事件归约、配置合并、token 速度（99 个单测）
  main/        Electron 主进程：透明置顶窗、托盘、事件桥、配置仓库、用量库轮询
  renderer/    渲染层：动画、拖拽抛掷、气泡、右键菜单、设置窗口
plugin/        ZCode 插件源码：.zcode-plugin/ + hooks/ + /pet 斜命令
scripts/       构建 / 插件打包 / 素材校验 / 安装 / 截图自检 / GLM 转码
assets/        默认配置 + 气泡字体 + webm 动画与图标（私库已入库，转公开前须清除）
```

`npm run build:plugin` 的产物是发行形态，改源码要重新打包，市场里的安装副本才更新。

### 工程细节（改代码前先读）

- **坐标只用 DIP 一套**：`screen` / `setBounds` / DOM 三处天然一致，任何一处再乘 `scaleFactor` 都会偏移。`HIT_BOX` 按 640×360 画布定义，渲染时按 `宠物尺寸 / 640` 等比换算。
- **点击穿透**：窗口默认 `setIgnoreMouseEvents(true)`，光标进命中区才翻可交互；拖拽/开菜单期间（`inputBusy`）主进程绝不翻回，否则丢 `pointerup`、宠物按旧速度飞出。
- **防冻结四开关**（`src/main/index.ts`，借鉴 zcode-fox-widget 真机结论）：`CalculateNativeWinOcclusion` + 三条 backgrounding/throttling 开关，防透明窗被覆盖后停帧、渲染被节流到 1–4fps。

## 开发

```bash
npm run verify       # typecheck + test（86 个）+ check:assets + build
npm run watch        # esbuild 监听
npm run build:plugin # 同安装一节
```

功能差距清单见 [ROADMAP.md](ROADMAP.md)。截图自检（无 GUI 环境确认渲染）：

```bash
ZCODE_PET_SHOT=./shot.png npx electron .                                  # 待机画面
ZCODE_PET_SHOT=./shot.png ZCODE_PET_SHOT_EVENT=PermissionRequest npx electron .  # 注入事件验证联动
ZCODE_PET_SETTINGS_SHOT=./settings.png npx electron .                     # 设置窗口
```

## 排查

- **桌宠不出现**：插件方式要**新建任务**（自动拉起只在 `SessionStart`）或跑 `/pet`；源码方式看 `npm start` 是否在跑、托盘左键点一下。
- **ZCode 里没反应**：`curl http://127.0.0.1:7411/state` 确认活着 → 插件已启用（或 `hooks.enabled` 为 true 且有七条）→ 两种安装方式别同装（先 `npm run uninstall:zcode`）→ 端口被占则日志有「事件桥启动失败」，改 `src/shared/constants.ts` 的 `BRIDGE_PORT` 重建。
- **插件装了起不来**：安装目录缺 `runtime/zcode-pet.exe` 或 `app/lib/main.js` 即打包不完整，重新 `npm run build:plugin`。
- **市场刷新报 `Invalid package ...default_app.asar`**：ZCode 的 UI 刷新跑在 Electron 运行时里，路径里的 `.asar` 会被 asar 虚拟文件系统拦截（用系统 Node 跑的 CLI 不受影响）。插件把 `default_app.asar` 以 `default_app.asar.pack` 随包，启动前由 `notify.mjs` / `launch.cmd` 还原；重新 `npm run build:plugin` 后刷新即可。**不要删这个文件**——Electron 启动必需，删了桌宠会无输出秒退。
- **市场刷新报 `EPERM rename ... -> .<市场>.backup`**：上一次刷新留下的 `.dev-pet-*.backup` 目录还在，或瞬时扫描占用；删掉 `~/.zcode/cli/plugins/marketplaces/.<市场>.backup` 后重试。CLI 刷新偶尔也会撞到，原样重跑一次通常就过。
- **不随 ZCode 退出**：`/state` 看 `lifecycle`——`bound:false` 是手动启动的常驻实例，属正常；`bound:true` 时 ZCode 退出后最多 6 秒会退。
- **气泡中文变方块**：`assets/上首软糖体.ttf` 丢了，从 [dsh-pet](https://github.com/PC2005-cloud/dsh-pet) 的 `assets/fonts/` 拷回。
- **配置没生效**：托盘「重载配置」；解析失败看 `<userData>/zcode-pet.log`（常见原因：尾逗号）。
- **素材加载不出来**：日志会打 `[zcode-pet] 素材不存在：<绝对路径>`。

## 参考与来源

| 来源                                                                                            | 是什么                        | 本项目取用了                                                                           | 许可                                         |
| ----------------------------------------------------------------------------------------------- | ----------------------------- | -------------------------------------------------------------------------------------- | -------------------------------------------- |
| [素材上游](https://github.com/素材上游作者/素材上游)（素材上游项目，作者 素材上游作者）                      | 本地 AI 用量监控 + 多角色桌宠 | **GLM 女仆素材**：24 个 webm + 头像（`port-glm-assets.mjs` 本地转码）                  | 代码 Apache-2.0 + Commons Clause；素材非商用 |
| [dsh-pet](https://github.com/PC2005-cloud/dsh-pet)（作者 PC2005-cloud）                         | DSH 侧桌宠插件                | **抛掷物理**（整体移植）、气泡字体、640×360 VP9-alpha 几何、套件目录约定               | MIT                                          |
| [zcode-fox-widget](https://github.com/pigeon189/zcode-fox-widget)（狐娘小挂件，作者 pigeon189） | 同型 ZCode 插件挂件           | **架构型**（hooks + 本地服务 + 独立 Electron 浮层）、防冻结四开关、取证日志、hook 防御 | MIT                                          |

### 素材与许可红线

角色素材来自 素材上游 发行包的 glm 角色（本地转码到 640×360 / FEET_Y=330 几何），字体来自 dsh-pet 的 `assets/fonts/`。素材上游 素材**不允许再分发**：代码 Apache-2.0 + Commons Clause，旧图 CC BY-NC-SA 4.0，GLM 立绘上游 THIRD_PARTY_NOTICES 注明「未验证通用再分发许可」——与本项目 MIT 均不兼容。私有自用不构成分发所以入库；**转公开前必须**移除素材并重写历史：

```bash
git filter-repo --invert-paths --path assets/webm --path assets/logo-glm.png
```

并在 `.git/info/exclude` 恢复这两条防回灌。`port-glm-assets.mjs` 是原创代码可随仓库分发。原 DSH 鲸鱼娘素材已于 2026-10-27 连 git 历史移除，本项目唯一形象是 GLM 女仆。

### 代码借鉴明细

- `src/shared/physics.ts` 整体移植自 dsh-pet，手感参数逐条一致（两边单测钉住抛掷初速锚点）。
- `src/main/index.ts` 防冻结四开关、`notify.mjs` 的落盘取证 / runtime 哨兵检查 / hook 永远退出 0、`blackbox.ts` 常开日志——均借鉴 zcode-fox-widget 的真机结论。
- hook 事件取舍：fox-widget 3 个，本项目 7 个（补 PreToolUse / PostToolUse / PostToolUseFailure / Stop，为做全工作档位）。

### 谱系

```
素材一脉：JAdpp/dsh-whale-galgame → 素材上游作者/素材上游（GLM 为 11 角色之一）→ 本项目形象
          同谱系 dsh-pet（PC2005-cloud）→ 本项目物理 / 字体 / 素材约定
挂件一脉：MeteorNOX 的 DSH 版 → zcode-whale-widget → pigeon189/zcode-fox-widget → 本项目架构型
```

## 许可

代码 MIT；GLM 角色素材遵循 素材上游 的非商用许可，不随本仓库分发（见[参考与来源](#参考与来源)）。
