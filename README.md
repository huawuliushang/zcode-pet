# zcode-pet

一只住在 Windows 桌面上的 Q 版蓝发小女仆。她盯着你的 ZCode 干活：

- 你提问 → 她托腮开始想
- ZCode 调工具 → 她埋头点按（气泡里会说"我在改文件"）
- **ZCode 要权限批准 → 她举起手、气泡变橙色**（这是她最有用的时刻：ZCode 窗口在后台也能看见）
- 工具失败 → 她气馁地垂下来
- 一轮结束 → 她蹦起来庆祝

ZCode 没开的时候，她就自己溜达、伸懒腰、打盹、被鼠标拖来甩去。

## 为什么是「独立进程 + 插件」

DSH 那边的桌宠是 Cordis 插件的一部分，能直接注入宿主的页面。ZCode 的插件体系只提供
skills / commands / hooks / MCP / agents 五类扩展，**没有客户端 UI 注入槽**，
所以这里换了架构：

```
┌─────────────────────┐   hook（stdin JSON）   ┌──────────────────────────┐
│  ZCode 客户端       │ ─────────────────────► │ hooks/notify.cmd         │
│  (7 个 hook 事件)   │                        │  → notify.mjs            │
└─────────────────────┘                        │  一次本地 HTTP POST      │
                                               └───────────┬──────────────┘
                                                           │ http://127.0.0.1:7411/event
┌──────────────────────────────────────────────────────────▼──────────────┐
│  zcode-pet（独立 Electron 进程）                                        │
│                                                                          │
│   main/bridge.ts   收事件，做白名单校验                                  │
│   shared/zcode-state.ts  事件 → 工作状态（纯函数，38 个单测钉住契约）     │
│   renderer/pet.ts  状态 → 动画 + 气泡 + 拖拽抛掷物理                     │
│   main/index.ts    透明置顶窗口 / 托盘 / 多屏几何 / 点击穿透              │
└──────────────────────────────────────────────────────────────────────────┘
```

好处是两边解耦：手动启动的桌宠（`npm start`）不依赖 ZCode，ZCode 没开也能活；
插件拉起的桌宠则绑定宿主生命周期（见下），ZCode 退出后自动退出。hook 连不上时
**静默退出**，既不会报错也不会拖慢 ZCode。

## 快速开始

需要 Node ≥ 22.12。

```bash
npm install          # 会下载 Electron（约 250MB，只此一次）
npm run build
npm start            # = build + 启动桌宠
```

启动后主屏右下角会出现桌宠，系统托盘里也有图标（左键显隐，右键有菜单）。

> **⚠️ 本仓库是私有仓库（自用）**：角色素材（素材上游 衍生，非商用许可）已直接
> 入库供本人跨机使用。**将来若要转公开，必须先移除全部素材并重写 git 历史**——
> 素材对外分发违反上游许可，详见[素材来源](#素材来源)。

### 更新角色素材（可选）

上游 素材上游 出新版本想跟进时：装 [ffmpeg](https://ffmpeg.org)（需要 libvpx-vp9，
官方全量包都带），从 [素材上游 releases](https://github.com/素材上游作者/素材上游/releases)
下载发行包解压，然后：

```bash
npm run port:glm -- <发行包解压路径>   # 仓库根 / builds/<版本> / assets 任意一层都认
```

重新生成 `assets/webm/` 的 24 个动画 + `assets/logo-glm.png`，提交即可。

### 作为 ZCode 插件安装（推荐）

```bash
npm run build:plugin
```

这条命令会把**构建产物 + 素材 + Electron 运行时**一起组装到
`../plugins/zcode-pet/`（自包含，约 380MB），目录结构就是可安装的 ZCode 插件：

```
plugins/
  marketplace.json          # 本地开发市场清单
  zcode-pet/
    .zcode-plugin/plugin.json
    hooks/                  # hooks.json + notify.mjs + notify.cmd + launch.cmd
    commands/pet.md
    app/                    # package.json + lib/ + assets/
    runtime/                # zcode-pet.exe + Chromium 资源（约 357MB）
```

然后在 ZCode 里打开「插件市场 → 添加 → 添加插件市场」，粘贴
`D:\git\pet\plugins`。安装后**新建任务**：`SessionStart` 会自动拉起桌宠，
之后七个 hook 事件实时联动。

几个关键点：

- 插件 hook 用自带的 `runtime/zcode-pet.exe`（`ELECTRON_RUN_AS_NODE=1`）执行
  `notify.mjs`，**不依赖系统 Node**；源码目录下没有 runtime 时才回落到 `node`。
- **进程名和图标都是自己的**：打包/安装时会把 Electron 运行时的 exe 从
  `electron.exe` 改名、改写版本资源并写入图标（`scripts/brand-electron.mjs`，
  `postinstall` 和 `build:plugin` 都会执行），任务管理器里因此显示
  `zcode-pet.exe`／「ZCode 桌宠」和项目 logo，而不是 Electron 的。图标源跟随
  托盘的换装约定（`logo-glm.png` 优先，回落 `logo.png`）。重新 `npm install`
  （重装 electron 后 dist 会被还原）会自动重新改姓；改姓时桌宠不能在运行中
  （exe 被系统锁住时会明确报错）。
- 自动启动只发生在 `SessionStart`。你在托盘里主动"退出"后，下一次工具调用
  不会把宠物弹回来——重启留给下一次新会话。
- **生命周期跟随宿主**：插件拉起桌宠时设置 `ZCODE_PET_BOUND_TO_ZCODE=1`，主进程每 2 秒
  探活一次 ZCode；ZCode 退出后最多约 6 秒桌宠自动退出。ZCode 重启时会自动改绑到新的
  主进程，不需要重新拉起。手动 `npm start` 启动的桌宠不设置这个变量，保持原来的
  "独立常驻"语义。`/state` 里的 `lifecycle` 字段可以看到当前是否绑定、绑到了哪个 PID。
- 目前 hook 入口是 `cmd.exe` 包装（Windows 优先）。macOS/Linux 暂时继续用下面的手动安装方式。

> **手动装 hook 的开发方式仍然保留**：`npm run install:zcode` / `npm run uninstall:zcode`。
> 如果之前用过它，**装插件前先跑一次 `npm run uninstall:zcode`**，
> 否则配置里的 hooks 和插件 hooks 会同时上报（事件重复，不致命但没必要）。

#### 手动安装（源码开发）

```bash
npm run install:zcode      # 写入 ~/.zcode/cli/config.json（自动备份）
npm run uninstall:zcode    # 想撤掉时执行，只删自己的条目
```

安装脚本做三件事：

1. 在 `hooks.events` 里为七个事件各挂一条 `process` hook，指向本项目的 `plugin/hooks/notify.mjs`；
2. 把 `hooks.enabled` 置为 `true`（配置文件里的 hook 默认是关的）；
3. 写之前备份成 `config.json.zcode-pet.bak`，写完读回校验，失败自动回滚。

用的是**绝对路径**（node 可执行文件 + 脚本路径），不依赖 PATH。

#### 清理旧版本的插件缓存

ZCode 市场安装是**按版本各缓存一份**（`~/.zcode/cli/plugins/cache/<marketplace>/zcode-pet/<版本>/`）
且装新版不删旧版——每份自带约 380MB 的 Electron 运行时 + webm 素材，反复安装会积出上 GB 死重。

两层清理：

- **自动**：新版桌宠启动时（从缓存的版本目录里跑起来时）会把同级**严格更旧**的版本副本删掉。
  旧实例还占着单实例锁时新实例起不来、清不了；等旧实例退出、下一次会话拉起新版本时补删。
  源码 `npm start` 和工作区发行目录没有版本化父目录，自动跳过。
- **手动**：

  ```bash
  npm run clean:cache              # 各 marketplace 只保留最新版本
  npm run clean:cache -- --all     # 连最新版一起删（卸载插件后彻底清场）
  npm run clean:cache -- --dry-run # 只打印要删什么
  ```

  脚本只碰 `*/zcode-pet/` 这一层，不碰其他插件的缓存；检测到桌宠正在运行会先提醒
  （正在跑的那份若在待删目录里，素材按需读取，删了动画会中途 404）。

## 用法

| 操作          | 效果                                                                   |
| ------------- | ---------------------------------------------------------------------- |
| 左键点她      | 随机播放一个点击回应 + Q 弹                                            |
| 按住拖动      | 跟着鼠标走，松手按甩出的速度抛出去（重力 + 反弹）                      |
| 右键          | 打招呼 / 换个动作 / 摸摸头 / 转个身 / 回到初始位置 / **设置** / 隐藏我 |
| 托盘左键      | 显示 / 隐藏                                                            |
| 托盘右键      | 换个动作、转个身、**设置…**、重载配置、打开 ZCode、退出                |
| `/pet` 斜命令 | 查看状态；`/pet dance` 之类可以指挥她做动作                            |

可点播的动作：`hello` `dance` `sleep` `work` `wait` `celebrate` `flip`（转身）`replay`（随机换动作）
`play <动作名>`（点名播放，中文名英文都行）`reset`。
右键菜单和托盘里的「换个动作」都会打开**选择目录**：可以随机，也可以点名
（内置 17 个动作带中文名；用户素材目录里的动画按文件名追加，见下一节）。

## 配置与设置

所有体验参数（尺寸百分比、初始角落、物理手感、动画权重、动画池、状态文案、ZCode 路径）都在配置里，
代码不再硬编码。尺寸以**相对原尺寸的百分比**表达（`pet.scale`，默认 100 = 462 DIP 宽，
合法区间 25% ~ 400%，超出按非法整段回落默认）：

- **内置默认**：`assets/config.default.jsonc`（绝对正确的默认值来源，带中文注释）。
- **用户层**：`<userData>/config.jsonc`（Windows 下 `%APPDATA%/zcode-pet/config.jsonc`）。
  写了的字段**整段替换**默认，没写取默认，写了非法告警回落默认；支持 `//` 注释。
  手改后在托盘点「重载配置」即可生效，不用重启。
- **运行时状态**：`<userData>/state.json`（上次停留位置与朝向）。拖拽/抛掷停稳约 1.5 秒后
  防抖写入，重启回到原地；在设置里关掉「记住位置」则每次按配置角落重新锚定。

改配置最省事的路径是托盘右键 **设置…**：表单改完保存**即时生效**（尺寸/物理/权重/文案/
ZCode 路径），不用碰配置文件。设置页不管理动画池（`animations` 段）——那是给愿意手改
config.jsonc 的人留的，保存设置时会原样透传、不会被抹掉。「恢复默认」删除用户层文件。

## 自定义动画与人物套件

不碰配置文件、不重新构建，在设置 → **动画与形象** 里全程管理：

- **动作清单**：内置 + 用户素材全部列出，每项带来源徽标（内置 / 散装 / 套件 / ·替换），
  「▶ 预览」让桌宠当场播一段；用户素材可单条删除（删除后同名内置动作自动恢复）。
- **导入动画…**：文件选择器选 webm（可多选）→ 进散装目录，**立即生效**并出现在
  「换个动作」菜单里；重复导入同名文件 = 更新。
- **导入形象套件…**：选一个文件夹（里面平铺放整套 webm），文件夹名即套件名，
  **导入即启用**（整套换形象）；「当前形象」下拉随时切回内置或其它套件，切换即时生效。
- 本分区操作（导入/删除/切换/预览）都**立即生效**，不经底部「保存」按钮。

高手路径（资源管理器直接放文件）也保留：素材放 `<userData>`（Windows 即
`%APPDATA%/zcode-pet/`）下两个目录，设置页左下角「打开素材文件夹」直达散装目录：

```
animations/               散装动作：单个 webm，永远生效
pets/<套件名>-animation/   人物套件：整套素材，套件名在「当前形象」下拉里出现
```

- **动画名 = 文件名（不含 .webm）**，中文文件名可以直接点名（`/pet play 打滚`）。
- **同名素材用户优先**，播放解析顺序：散装 → 当前套件 → 内置——套件里放一套与内置
  同名（`idle` `wave` `reviewing`……）的 webm 即完成整套换形象。
- 新素材默认进「换个动作」点播目录（文件名即显示名）。想让它进空闲链 / 点击回应 /
  工作档，把名字写进用户层 config.jsonc 的 `animations` 段对应池。
- 手动放文件的生效口径：同名替换**立即**生效（每次播放都现查盘）；新名字要等托盘
  「重载配置」后才出现在点播目录（设置页导入没有这一步）。
- 素材要求：640×360 的 VP9-alpha webm（与内置一致；转码参考 `scripts/port-glm-assets.mjs`
  里的 ffmpeg 参数）。目录约定沿用 dsh-pet 的 pet pack（那边叫 pet pack，这边单宠简化成
  一个套件名 + 一个散装目录）。

## 事件 → 状态映射

映射规则集中在 `src/shared/zcode-state.ts`，是纯函数，直接可测。
下表的**动画与文案列来自默认配置**（`assets/config.default.jsonc` 的 `animations.events` /
`workStatusTexts`），改配置即换，不用改代码：

| ZCode 事件           | 工作状态 | 动画      | 气泡                 |
| -------------------- | -------- | --------- | -------------------- |
| `SessionStart`       | idle     | idle      | 我在这儿蹲着         |
| `UserPromptSubmit`   | thinking | working   | 让我想想……           |
| `PreToolUse`         | working  | reviewing | 干活ing（改文件）    |
| `PostToolUse`        | result   | look      | 这步成了，收个尾     |
| `PostToolUseFailure` | error    | fail      | 手滑了：<错误摘要>   |
| `PermissionRequest`  | waiting  | waiting   | 等你点头呢（跑命令） |
| `Stop`               | done     | jump      | 收工～               |

几个刻意的设计：

- **`PostToolUse` 归到 `result`（整理档）而不是切回 `thinking`**。working↔result 的互切由
  5 秒滞回（`WORK_STATE_GAP_MS`）压住：工具秒回时这对档位会成对轰炸，不压的话宠物一秒一刀地换片。
- **同状态重复不重播动画**（`shouldInterrupt`）。只有真正换档才打断当前动画；但任务详情变了
  （换工具了/待办推进了）会刷新常驻气泡。
- **干活期间气泡常驻**（thinking/working/result/waiting），点名具体任务
  （「改文件：pet.ts」/ 第一条未完成待办）；done/error 展示 10 秒收起。

## 目录结构

```
src/
  shared/      纯逻辑：物理、多屏几何、漫游规划、宿主生命周期、ZCode 事件归约、配置合并、用户素材命名（81 个单测）
  main/        Electron 主进程：透明置顶窗、托盘、事件桥、几何采集、配置仓库（config-store）
  renderer/    渲染层：动画播放、拖拽抛掷、气泡、右键菜单、设置窗口
plugin/        ZCode 插件源码：.zcode-plugin/ + hooks/ + /pet 斜命令
scripts/       构建 / 插件打包 / 素材校验 / 安装脚本 / 截图自检 / GLM 素材转码
assets/        config.default.jsonc（默认配置）+ 气泡字体 + webm 动画与图标（**私库自用已入库**，转公开前须清除，见素材来源）
```

`npm run build:plugin` 生成的 `../plugins/zcode-pet/` 是**发行形态**：
`plugin/` 的内容 + `app/`（lib + assets）+ `runtime/`（Electron）。
它和源码目录是两回事——改完源码要重新跑一次打包，插件市场里的安装副本才会更新。

### 坐标约定（改代码前先读）

Electron 的 `screen` API、`BrowserWindow.setBounds`、渲染端 DOM 坐标**都是 DIP**
（与显示缩放无关的逻辑像素），三者天然一致。**任何一处再乘 `scaleFactor` 都会引入偏移**，
所以全项目只维护这一套坐标。

唯一的边界：动画素材是 640×360 的画布，命中区 `HIT_BOX` 按这个坐标系定义，
渲染时按 `宠物尺寸 / 640` 等比换算。

### 点击穿透

窗口比宠物大一圈（四周各 `size × 0.5` 的透明余量，给气泡用）。整个窗口默认
`setIgnoreMouseEvents(true)`，只有渲染端检测到光标进入身体命中区时才翻成可交互。
渲染端在拖拽/开菜单期间会置 `inputBusy`，**这期间主进程绝不把穿透翻回来**——
否则会丢掉 `pointerup`，宠物按旧速度飞出去，连松手都收不到。

## 开发

路线图与 dsh-pet 的功能差距清单见 [ROADMAP.md](ROADMAP.md)——按 P0/P1/P2 列好了
待补项、dsh 参考实现和验收标准，补完一项勾一项。

```bash
npm run typecheck    # tsc --noEmit
npm test             # 纯逻辑单测（node:test）
npm run check:assets # 校验配置与代码里引用的动画名都有对应 webm
npm run verify       # 上面三步 + 构建
npm run build:plugin # 组装自包含插件 → ../plugins/zcode-pet（约 380MB）
npm run watch        # esbuild 监听
```

截图自检（无 GUI 交互环境下确认渲染）：

```bash
# 抓一张待机画面
ZCODE_PET_SHOT=./shot.png npx electron .
# 注入一条事件后再抓（验证联动）
ZCODE_PET_SHOT=./shot.png ZCODE_PET_SHOT_EVENT=PermissionRequest npx electron .
# 抓一张设置窗口（验证设置页 → IPC 拉配置 → 表单回填）
ZCODE_PET_SETTINGS_SHOT=./settings.png npx electron .
```

## 排查

**桌宠不在桌面上**：

- 插件安装方式：自动拉起只发生在 `SessionStart`，**新建一个任务**即可；也可以跑 `/pet`
  （它会调用插件里的 `hooks/launch.cmd`）；
- 源码运行方式：`npm start` 没跑，或窗口被关了。托盘图标还在的话左键点一下。

**ZCode 里没反应**：

1. 桌宠开着吗？`curl http://127.0.0.1:7411/state` 有 JSON 就说明活着；
2. 插件方式：设置 → 插件里确认 `zcode-pet` 已安装并启用；手动方式：看
   `~/.zcode/cli/config.json` 的 `hooks.enabled` 是不是 `true`、`hooks.events` 里有没有七条；
3. 两种方式是不是都装了？插件 hook 和配置里的 hook 会同时上报（事件重复）。先跑
   `npm run uninstall:zcode` 拆掉手动安装的那份；
4. 端口被占了吗？日志里会写 `事件桥启动失败`，改 `src/shared/constants.ts` 的 `BRIDGE_PORT`
   后重新构建（插件方式还要重新 `npm run build:plugin` 并在市场里更新）。

**插件装了但宠物起不来**：检查插件安装目录下 `runtime/zcode-pet.exe`（旧版插件包是
`runtime/electron.exe`）和 `app/lib/main.js` 是否存在。缺了说明打包不完整，回到源码目录
重新 `npm run build:plugin` 并更新插件。

**桌宠不随 ZCode 退出**：看 `/state` 里的 `lifecycle`：

- `bound:false`：这是手动 `npm start` 启动的独立实例，本来就设计成常驻。退出它，
  下次会话让插件重新拉起，或执行 `launch.cmd --bound`；
- `bound:true` 且 `ownerPid` 指向 ZCode.exe：看守在跑，ZCode 退出后最多约 6 秒会退出；
- 想确认看守逻辑：用 `ZCODE_PET_BOUND_TO_ZCODE=1 ZCODE_PET_OWNER_PID=<某个进程 PID>`
  启动，杀掉那个进程，桌宠应在 2 秒内退出。

**气泡中文变方块**：`assets/上首软糖体.ttf` 丢了。从 dsh-pet 的 `assets/fonts/` 拷回来。

**改了配置没生效**：托盘右键「重载配置」；还没建用户层就先在设置里保存一次（会生成
`config.jsonc`）。用户层解析失败时日志（`<userData>/zcode-pet.log`）会点名文件并按默认配置
运行——最常见原因：自己加了尾逗号（严格 JSON 不收）。

**素材加载不出来**：日志会打印 `[zcode-pet] 素材不存在：<绝对路径>`，按路径补文件即可。

## 素材来源

**角色是 GLM 女仆**（2026-10-23 起，用户拍板转正，不再是实验）。动画 webm 与托盘头像
来自 `素材上游` 发行包的 glm 角色素材，由 `scripts/port-glm-assets.mjs` 本地转码对齐到
本项目的 640×360 / FEET_Y=330 几何。气泡字体来自 `dsh-pet` 的 `assets/fonts/`。

**许可与入库边界（重要）**：素材上游 的素材许可**不允许对外再分发**——代码是
Apache-2.0 + Commons Clause（作者自己注明按 OSI 定义不算"开源"）；21 张旧图是
CC BY-NC-SA 4.0；GLM 属于十套 AI 生成的新增立绘，上游 THIRD_PARTY_NOTICES 明确写了
「**未验证通用再分发许可**」（参考的原始角色设计另有作者）。本仓库代码是 MIT，
与上述任何一种都不兼容。**当前是私有仓库 + 本人自用**：个人使用不构成分发，
所以素材（`assets/webm/` 的 24 个 webm 与 `assets/logo-glm.png`）直接入库，
跨机克隆即用。代价是一条铁律——**本仓库转公开之前，必须先移除全部素材并重写
git 历史**：

```bash
git filter-repo --invert-paths --path assets/webm --path assets/logo-glm.png
```

并在 `.git/info/exclude` 恢复 `/assets/webm/`、`/assets/logo-glm.png` 防止回灌。
转码脚本 `scripts/port-glm-assets.mjs` 本身是原创代码，随仓库分发没有问题。

原 DSH 鲸鱼娘的 36 个 webm 曾作为初始素材入库，2026-10-27 起已从仓库**彻底移除
（含 git 历史）**——本项目唯一形象是 GLM 女仆，素材获取方式见「快速开始」。

## 许可

代码 MIT。素材另行授权：GLM 角色素材遵循 素材上游 的非商用许可，不随本仓库分发。
