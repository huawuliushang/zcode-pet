/**
 * zcode-pet 主进程：管理透明置顶窗口、托盘、桌面几何与事件桥。
 *
 * 与 dsh-pet 桌面模式的架构差别（这是本项目的关键设计点）：
 *   dsh-pet 的桌宠是 **DSH 插件的一部分**，窗口由宿主（DSH 桌面应用）拉起，
 *   配置/素材/余额都从宿主 HTTP 端点取，宿主不在了桌宠也跟着死。
 *   zcode-pet 是 **独立进程**：ZCode 只通过 hook 事件"通知"它，双方没有父子关系。
 *   好处是 ZCode 没开时桌宠照样在桌面待着（空闲状态），ZCode 一跑起来它就自动进入工作状态。
 *
 * 坐标约定（**全项目只用这一套，不做第二套换算**）：
 *   Electron 的 screen API 与 BrowserWindow.setBounds 都用 **DIP**（与显示缩放无关的逻辑像素），
 *   渲染端 DOM 度量、鼠标事件坐标也是 DIP。三者天然一致，任何一处再乘 scale 都会引入偏移。
 *
 * 窗口模型（与 dsh-pet 对齐）：
 *   窗口 = 宠物包围盒 + 四周外扩余量（给气泡留空间）；
 *   外扩区透明且**点击穿透**，只有身体命中区能点到 —— 不挡用户点下层应用。
 */
import { app, BrowserWindow, ipcMain, screen, Menu, Tray, nativeImage, shell, protocol, net, dialog } from 'electron';
import { join, dirname, basename, normalize, sep } from 'node:path';
import { existsSync, writeFileSync } from 'node:fs';
import { readdir } from 'node:fs/promises';
import { execFile } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { collectGeometry } from './geometry.ts';
import { startBridge } from './bridge.ts';
import { initBlackbox } from './blackbox.ts';
import { removeTree } from './remove-tree.ts';
import { startUsageWatcher } from './usage-watcher.ts';
import { parseVersion, pickStaleVersionDirs } from '../shared/plugin-cache.ts';

// ---------- Chromium 开关（必须在 app ready 前设置） ----------
// 透明置顶窗口的防冻结四开关（借鉴 zcode-fox-widget 的真机事故结论）：
//   · CalculateNativeWinOcclusion —— 透明窗被全屏应用完全覆盖后，Chromium 的
//     原生遮挡计算可能卡死在「被遮挡 → 停止出帧」，遮挡消失后画面永远停在
//     旧帧，只能重建窗口恢复。关掉它，代价只是被覆盖期间照常出帧（桌宠窗口
//     本来就常年透明被看穿，这份开销是设计内的）。
//   · 后三条是第二道保险 —— 即便禁了遮挡计算，特定窗口环境（叠加的置顶透明
//     窗等）仍会把渲染帧调度节流到 1–4fps：页面 visibilityState 依旧 visible，
//     单靠 backgroundThrottling 开关拦不住这条原生路径。桌宠的抛掷物理对帧率
//     敏感，被节流的表现是「动画卡成幻灯片、拖拽像失灵」。
app.commandLine.appendSwitch('disable-features', 'CalculateNativeWinOcclusion');
app.commandLine.appendSwitch('disable-backgrounding-occluded-windows');
app.commandLine.appendSwitch('disable-renderer-backgrounding');
app.commandLine.appendSwitch('disable-background-timer-throttling');

import { WINDOW_MARGIN_RATIO } from '../shared/constants.ts';
import { parsePid, pickZCodePid } from '../shared/lifecycle.ts';
import { MENU_ACTIONS, mergeMenuActions, FUNCTIONAL_ANIM_LABELS } from '../shared/actions.ts';
import { referencedAnimNames } from '../shared/user-assets.ts';
import { clampPointToRegion } from '../shared/displays.ts';
import { anchorPixel } from '../shared/motion.ts';
import { ConfigStore } from './config-store.ts';
import { UserAssets } from './user-assets.ts';
import { petDipSize, type PetConfig } from '../shared/config.ts';
import type { DesktopGeometry, PetCommandMap, TrayAction } from '../shared/types.ts';

const __dirname_ = dirname(fileURLToPath(import.meta.url));
/**
 * 项目根。构建产物在 lib/main.js，所以从这里上溯**一层**就是项目根。
 * （早期写成上溯两层，结果指向了仓库的**父目录**——素材全找不到。）
 */
const ROOT = join(__dirname_, '..');

/**
 * webm 文件名白名单（pet:// 的 webm 命名空间用）：单段、无路径分隔符/盘符/控制字符，
 * 必带 .webm 扩展（大小写不限）。`%2e%2e%2f` 一类解码后含 `/`，在这里第一道挡掉；
 * resolveUnder 的根内检查是第二道保险。
 */
const WEBM_NAME_RE = /^[^/\\:\x00-\x1f]+\.webm$/i;

/**
 * 把相对路径安全地解析进指定根目录（防穿越）：normalize(join) 之后必须仍严格落在根内。
 * 与 dsh-pet 的 resolveAsset 同模式——根补上尾分隔符再比前缀；旧实现的裸 `startsWith`
 * 会被 `<root>2` 这类同前缀目录绕过（5.4 重写素材路由时顺手换掉）。
 */
function resolveUnder(root: string, rel: string): string | undefined {
  if (!rel) return undefined;
  const candidate = normalize(join(root, rel));
  const rootWithSep = root.endsWith(sep) ? root : root + sep;
  if (candidate === root || !candidate.startsWith(rootWithSep)) return undefined;
  return candidate;
}

let petWindow: BrowserWindow | null = null;
let settingsWindow: BrowserWindow | null = null;
/** 配置/状态仓库：main() 里初始化（需要 userData 路径）。 */
let store: ConfigStore;
/** 用户素材层（散装 animations/ + 套件 pets/<名>-animation/）：main() 里初始化。 */
let userAssets: UserAssets;
let tray: Tray | null = null;
/** 渲染端是否正在占用鼠标输入（拖拽/菜单/弹窗）—— 期间主进程绝不把穿透翻回来。 */
let inputBusy = false;
/** 当前是否可交互（渲染端上报的命中区状态）。 */
let interactive = false;
/** 宠物是否可见（托盘可切换）。 */
let petVisible = true;
/**
 * 渲染端上报的最近一次状态快照（给 /state 端点用）。
 * 渲染端还没起来时为 null —— 这时 /state 会告诉调用方"桌宠尚未就绪"。
 */
let lastStatus: Record<string, unknown> | null = null;

// ---------- 宿主生命周期绑定 ----------
/**
 * 插件拉起桌宠时置 1：桌宠跟随 ZCode 生命周期，ZCode 退出后自动退出。
 *
 * 为什么需要它：ZCode 没有 UI 注入槽，桌宠只能独立跑一个 Electron 进程；
 * 但"独立进程"不该等于"永久驻留"。绑定后主进程每 2 秒探活一次 ZCode，
 * 宿主关闭就 `app.quit()`。手动 `npm start` 不设置这个变量，保持原来的
 * "独立常驻"语义（ZCode 没开也能自己溜达）。
 */
const BOUND_TO_ZCODE = process.env.ZCODE_PET_BOUND_TO_ZCODE === '1';
/** 显式宿主 PID（测试/精确绑定用）：只认这个 PID，死了直接退出。 */
const EXPLICIT_OWNER_PID = parsePid(process.env.ZCODE_PET_OWNER_PID);
/** 探活间隔：2 秒足够快；ZCode 正常退出后最多 ~6 秒桌宠跟着退。 */
const OWNER_POLL_MS = 2000;
/** 连续多少次找不到 ZCode 才退出：给宿主重启/helper 换代留一点窗口。 */
const OWNER_MISS_LIMIT = 3;

let ownerPid: number | null = EXPLICIT_OWNER_PID;
let ownerMisses = 0;
let ownerProbeInFlight = false;

/** PID 是否存在。Windows 上权限不足会抛 EPERM，按"存在"处理。 */
function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return (err as NodeJS.ErrnoException).code === 'EPERM';
  }
}

/** 用 tasklist 找当前 ZCode 进程（Windows）；其它平台返回 null。 */
function findZCodePid(): Promise<number | null> {
  if (process.platform !== 'win32') return Promise.resolve(null);
  return new Promise((resolve) => {
    execFile(
      'tasklist',
      ['/FI', 'IMAGENAME eq ZCode.exe', '/FO', 'CSV', '/NH'],
      { windowsHide: true, timeout: 4000 },
      (error, stdout) => {
        resolve(error ? null : pickZCodePid(stdout));
      },
    );
  });
}

/**
 * 每 2 秒检查一次宿主：
 *   - 当前 PID 还活着 → 什么都不做；
 *   - 死了 → 重新扫描 ZCode.exe，找到就改绑（ZCode 重启/helper 换代），
 *     连续 3 次找不到 → 认为宿主已关闭，桌宠退出。
 * 显式绑定（ZCODE_PET_OWNER_PID）不重新扫描：绑定目标死了就退出。
 */
function checkOwner(): void {
  if (!BOUND_TO_ZCODE) return;

  if (ownerPid !== null) {
    if (isProcessAlive(ownerPid)) {
      ownerMisses = 0;
      return;
    }
    ownerPid = null;
    if (EXPLICIT_OWNER_PID !== null) {
      console.warn('[zcode-pet] 绑定的 ZCode 进程已退出，桌宠随之退出');
      app.quit();
      return;
    }
  }

  if (ownerProbeInFlight) return;
  ownerProbeInFlight = true;
  void findZCodePid().then((pid) => {
    ownerProbeInFlight = false;
    if (pid !== null) {
      ownerPid = pid;
      ownerMisses = 0;
      return;
    }
    ownerMisses += 1;
    if (ownerMisses >= OWNER_MISS_LIMIT) {
      console.warn('[zcode-pet] 没找到运行中的 ZCode，桌宠退出');
      app.quit();
    }
  });
}

function startOwnerWatchdog(): void {
  if (!BOUND_TO_ZCODE) return;
  const timer = setInterval(checkOwner, OWNER_POLL_MS);
  timer.unref?.();
  checkOwner();
}

// ---------- 旧版本插件缓存清理 ----------

/**
 * 清扫 ZCode 插件缓存里比自己旧的同级版本副本。
 *
 * ZCode 市场安装是按版本各缓存一份（`~/.zcode/cli/plugins/cache/<marketplace>/
 * zcode-pet/<版本>/`）且**从不删除**：每份自带约 380MB 的 Electron 运行时 + webm
 * 素材，反复安装会积出上 GB 死重。本函数在启动后找出同级**严格更旧**的版本目录
 * 删掉。安全边界：
 *   - 只信自己所在的目录名（parseVersion 判不出版本形态就整体跳过——源码
 *     `npm start` 和工作区发行目录都没有版本化父目录）。绝不能用
 *     `app.getVersion()`：它跟的是 app/package.json（历史上一直是 0.1.0），
 *     与缓存目录名（插件清单版本）是两套号，按它比会把自己也判成"过期"。
 *   - 同版本/更新版本绝不动：更新副本可能是装完还没轮到启动的新版。
 *   - 旧副本不可能还在运行——单实例锁保证全场只有我们一只桌宠；万一删除时
 *     撞上文件占用，removeTree 会重试，仍失败就记日志下次启动再试。
 *   - 删除必须用 removeTree 而不是 fs.rm：本机真机踩过 rmSync 对中文用户名
 *     路径"静默假成功"的坑（详见 src/main/remove-tree.ts 头注释），所以删完
 *     还要 existsSync 复核一次，没删掉按失败算。
 *   - 旧版本的桌宠还占着单实例锁时，新版本实例在 main() 之前就退出了，本轮
 *     清不了；等旧实例退出、下次会话拉起新版本时补删。
 */
async function cleanupStalePluginCopies(): Promise<void> {
  const ownDir = dirname(ROOT);
  const ownVersion = basename(ownDir);
  if (parseVersion(ownVersion) === null) return;
  const cacheRoot = dirname(ownDir);
  let names: string[];
  try {
    names = (await readdir(cacheRoot, { withFileTypes: true }))
      .filter((entry) => entry.isDirectory())
      .map((entry) => entry.name);
  } catch {
    return; // 读不到同级目录就当没有旧副本，不值得为清扫报错
  }
  for (const name of pickStaleVersionDirs(names, ownVersion)) {
    const target = join(cacheRoot, name);
    try {
      await removeTree(target);
      if (existsSync(target)) {
        console.warn(`[zcode-pet] 旧版本插件缓存删除未生效（下次启动重试）：${target}`);
        continue;
      }
      console.warn(`[zcode-pet] 已清理旧版本插件缓存：${target}`);
    } catch (err) {
      console.warn(`[zcode-pet] 清理旧版本插件缓存失败（下次启动重试）：${name}`, err);
    }
  }
}

// ---------- 单实例锁 ----------
// 第二次启动时把已有实例唤到前台并退出：避免桌宠开两只叠在一起。
if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  app.on('second-instance', () => {
    if (petWindow) {
      petVisible = true;
      petWindow.show();
    }
  });
  void main();
}

async function main(): Promise<void> {
  // 黑匣子最先装：之后的每一条告警都要落到磁盘上（detached 启动时 console 没人看）。
  initBlackbox(join(app.getPath('userData'), 'zcode-pet.log'));

  // 配置仓库：所有尺寸/物理/动画池/文案默认值与用户层覆盖都在这里合并完成。
  // 构造即读盘；默认文件损坏会抛（安装损坏不该带病跑）。
  store = new ConfigStore(ROOT, app.getPath('userData'));

  // 用户素材层（5.4）：散装 animations/ + 套件 pets/<名>-animation/ + 内置 webm 清单。
  // 服务链（pet:// 每请求查盘）与扫描链（rescan）见 src/main/user-assets.ts 头注释。
  userAssets = new UserAssets(app.getPath('userData'), join(ROOT, 'assets', 'webm'));
  userAssets.rescan(store.get().assetPack);

  // 关掉 Chromium 的 HTTP 缓存：渲染层是从 file:// 加载的，缓存会把**上一次构建的**
  // renderer.js 端上来——改了代码重新构建，跑起来的还是老版本（症状极其迷惑：
  // 日志里请求的素材路径和源码里写的不一致）。
  app.commandLine.appendSwitch('disable-http-cache');

  // 自定义协议必须在 app ready 之前注册（否则协议处理句柄会失效）。
  protocol.registerSchemesAsPrivileged([
    { scheme: 'pet', privileges: { standard: true, secure: true, supportFetchAPI: true } },
  ]);

  await app.whenReady();

  // 插件拉起时跟随 ZCode 生命周期；手动启动时这个函数直接返回。
  startOwnerWatchdog();

  // 清扫市场缓存里遗留的旧版本副本（源码/发行目录布局下自动跳过）。
  void cleanupStalePluginCopies();

  // 素材走 pet:// 协议：避免 file:// 下的 origin 限制导致 video 无法加载。
  // webm 命名空间带**用户层回落链**（散装 → 套件 → 内置，同名用户优先——往用户目录
  // 放一套与内置同名的素材即可整体换形象）；其余资源（字体/图标）随仓库分发。
  protocol.handle('pet', (request) => {
    const url = new URL(request.url);
    // 只服务 pet://assets/… 这一个命名空间。
    // **注意**：不能写成 pet:///webm/x —— Chromium 会把空 host 折叠成第一个路径段，
    // 结果 host 变成 `webm`、pathname 里丢掉这一段。必须显式给 host。
    if (url.host !== 'assets') {
      return new Response('not found', { status: 404 });
    }
    const rel = decodeURIComponent(url.pathname).replace(/^\/+/, '');
    const assetsRoot = join(ROOT, 'assets');

    if (rel.toLowerCase().startsWith('webm/')) {
      const name = rel.slice('webm/'.length);
      if (!WEBM_NAME_RE.test(name)) {
        return new Response('bad animation name', { status: 400 });
      }
      // 每请求即时查盘（无缓存）：用户往目录丢新文件，正在播的名字立刻解析得到
      const roots = [...userAssets.webmRoots(store.get().assetPack), join(assetsRoot, 'webm')];
      for (const root of roots) {
        const file = resolveUnder(root, name);
        if (file && existsSync(file)) {
          return net.fetch(pathToFileURL(file).toString());
        }
      }
      // 素材缺失是常见情况（改名/漏拷/名字写错），日志点名找过哪些根，
      // 别只甩一个 ERR_FILE_NOT_FOUND
      console.error(`[zcode-pet] 素材不存在：${name}（按序找过 ${roots.join(' → ')}）`);
      return new Response('not found', { status: 404 });
    }

    const file = resolveUnder(assetsRoot, rel);
    if (!file) {
      return new Response('forbidden', { status: 403 });
    }
    if (!existsSync(file)) {
      console.error(`[zcode-pet] 素材不存在：${file}（请求 ${request.url}）`);
      return new Response('not found', { status: 404 });
    }
    return net.fetch(pathToFileURL(file).toString());
  });

  const geo = collectGeometry();
  createPetWindow(geo);

  // tokens 速度（脚下角标）：只读轮询 ZCode 用量库，样本推给渲染端。
  // 该功能对用量库零写入、失败静默降级（角标不显示而已），不随配置开关启停——
  // 2.5s 一拍的两条小查询实测 ≈18ms，不值得为它接配置热重载的生命周期。
  const usageWatcher = startUsageWatcher({
    onSample: (sample) => {
      petWindow?.webContents.send('pet:token-speed', sample);
    },
  });

  startBridge(
    (event, payload) => {
      // 事件 → 渲染端。渲染端自己维护状态机（shared/zcode-state.ts），主进程只做转发。
      petWindow?.webContents.send('pet:zcode-event', { event, payload });
      // Stop（收工）时立即戳一次用量库：轮行通常随轮结束落库，不等下一拍，
      // 「⚡ 20k tok · 28 tok/s」的定格最多滞后一个轮询周期的情况就不会出现。
      if (event === 'Stop') usageWatcher.poke();
    },
    {
      // 状态查询：向渲染端要快照。渲染端没起来就返回 null。
      // lifecycle 是主进程自己的信息（是否绑定 ZCode、当前绑到哪个 PID），
      // 放在 /state 里方便排查"为什么桌宠没跟着退出"。
      status: () => ({
        ...(lastStatus ?? { ok: false, reason: 'renderer-not-ready' }),
        lifecycle: { bound: BOUND_TO_ZCODE, ownerPid },
      }),
      // 动作点播：转发给渲染端执行
      act: (action) => {
        if (!petWindow) return false;
        petWindow.webContents.send('pet:act', { action });
        return true;
      },
    },
  ).catch((err) => {
    // 桥起不来不该让桌宠整个死掉：桌宠仍能作为独立桌宠使用，只是没有联动。
    console.error('[zcode-pet] 事件桥启动失败（桌宠仍可独立运行）：', err);
  });

  startTray();

  // 开发自检：设 ZCODE_PET_SETTINGS_SHOT=<路径> 则打开设置窗口，回填后抓一张截图再退出
  // （与 ZCODE_PET_SHOT 同款模式，验证设置窗口/preload invoke/表单回填这条链）。
  // ZCODE_PET_SETTINGS_PANE=<分区名>（appearance/assets/…）先切到对应分区再截——
  // 不然截图永远停在首个分区，后面加的分区在自检里看不见。
  const settingsShot = process.env.ZCODE_PET_SETTINGS_SHOT;
  if (settingsShot) {
    openSettings();
    settingsWindow?.webContents.once('did-finish-load', () => {
      const pane = process.env.ZCODE_PET_SETTINGS_PANE;
      const switchPane = pane
        ? settingsWindow?.webContents
            .executeJavaScript(`document.querySelector('.nav-item[data-pane=${JSON.stringify(pane)}]')?.click()`)
            .catch(() => undefined)
        : undefined;
      void switchPane?.finally(() => {
        setTimeout(() => {
          void settingsWindow?.webContents
            .capturePage()
            .then((img) => {
              writeFileSync(settingsShot, img.toPNG());
              console.log(`[zcode-pet] 设置页截图已保存：${settingsShot}`);
            })
            .catch(() => undefined)
            .finally(() => app.quit());
        }, 900);
      });
    });
  }

  // 显示器热更新：分辨率/缩放变化、插拔屏、旋转后重算几何并推给渲染端
  const onDisplayChange = () => {
    const next = collectGeometry();
    petWindow?.webContents.send('pet:displays', next);
  };
  screen.on('display-metrics-changed', onDisplayChange);
  screen.on('display-added', onDisplayChange);
  screen.on('display-removed', onDisplayChange);

  app.on('window-all-closed', () => {
    // 桌宠常驻：关窗口不退出（托盘还在）
  });

  app.on('activate', () => {
    if (petWindow) petWindow.show();
  });

  // 退出前把位置/朝向状态落盘（防抖未到期的兜底，否则丢最后一次移动）。
  app.on('before-quit', () => store.flushState());
}

/** 创建透明置顶的桌宠窗口。 */
function createPetWindow(geo: DesktopGeometry): void {
  const cfg = store.get();
  const size = petDipSize(cfg.pet.scale);
  const margin = Math.round(size * WINDOW_MARGIN_RATIO);
  const width = size + margin * 2;
  const height = Math.round((size * 9) / 16) + margin * 2;
  const primary = geo.areas[geo.primaryIndex] ?? { x: 0, y: 0, width: 1920, height: 1080 };

  // 初始位置：有上次停留位置 → 夹回现存显示器（上次那块屏可能已拔掉）；
  // 没有 → 按配置的角落锚定主屏。渲染端起来后会按同一份数据重算并逐帧上报，
  // 这里只是把首帧画在正确的地方，避免窗口先落在默认角落再跳过去。
  let x: number;
  let y: number;
  const saved = store.stateSnapshot.lastPosition;
  if (saved) {
    const fixed = clampPointToRegion(geo.areas, saved.x, saved.y);
    x = fixed.x - margin;
    y = fixed.y - margin;
  } else {
    const anchor = anchorPixel({
      corner: cfg.pet.position.corner,
      marginX: cfg.pet.position.marginX,
      marginY: cfg.pet.position.marginY,
      size,
      W: primary.width,
      H: primary.height,
      area: primary,
    });
    x = anchor.x - margin;
    y = anchor.y - margin;
  }

  petWindow = new BrowserWindow({
    width,
    height,
    x: Math.round(x),
    y: Math.round(y),
    frame: false,
    transparent: true,
    resizable: false,
    minimizable: false,
    maximizable: false,
    fullscreenable: false,
    skipTaskbar: true,
    alwaysOnTop: true,
    hasShadow: false,
    backgroundColor: '#00000000',
    webPreferences: {
      preload: join(__dirname_, 'preload.cjs'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
      // 首屏几何/配置/状态随启动参数传给 preload（Electron 的 screen 模块只有主进程能用；
      // 配置与状态同理——渲染端不读盘，一切经主进程下发）
      additionalArguments: [
        `--pet-geometry=${encodeURIComponent(JSON.stringify(geo))}`,
        `--pet-config=${encodeURIComponent(JSON.stringify(cfg))}`,
        `--pet-state=${encodeURIComponent(JSON.stringify(store.stateSnapshot))}`,
      ],
    },
  });

  // 置顶但**不抢焦点**：桌宠不该打断用户正在做的事。
  // 'screen-saver' 是最高层级，保证在最大化窗口之上；配合 setVisibleOnAllWorkspaces
  // 覆盖虚拟桌面。
  petWindow.setAlwaysOnTop(true, 'screen-saver');
  petWindow.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: false });
  // 默认整窗穿透：只有身体命中区才临时翻成可交互
  petWindow.setIgnoreMouseEvents(true, { forward: true });

  petWindow.loadFile(join(__dirname_, 'renderer', 'index.html'));

  // 开发自检：设 ZCODE_PET_SHOT=<路径> 则渲染完成后抓一张窗内截图再退出。
  // 可选 ZCODE_PET_SHOT_EVENT=<事件名> 会在截图前先注入一条 ZCode 事件，
  // 用来在无交互环境里验证"事件 → 换动画 + 换气泡"这条链路。
  const shotPath = process.env.ZCODE_PET_SHOT;
  if (shotPath) {
    petWindow.webContents.once('did-finish-load', () => {
      const fakeEvent = process.env.ZCODE_PET_SHOT_EVENT;
      if (fakeEvent) {
        petWindow?.webContents.send('pet:zcode-event', {
          event: fakeEvent,
          payload: { hook_event_name: fakeEvent, tool_name: 'Bash' },
        });
      }
      setTimeout(
        () => {
          void petWindow?.webContents
            .capturePage()
            .then((img) => {
              writeFileSync(shotPath, img.toPNG());
              console.log(`[zcode-pet] 截图已保存：${shotPath}`);
            })
            .catch(() => undefined)
            .finally(() => app.quit());
        },
        fakeEvent ? 1200 : 2500,
      );
    });
  }

  petWindow.on('closed', () => {
    petWindow = null;
  });
}

/** 托盘图标与菜单。 */
function startTray(): void {
  // GLM 女仆角色：托盘头像与角色一致（logo-glm.png 由 port-glm-assets.mjs 从 素材上游
  // 素材裁切。素材上游 衍生（非商用许可）：私库自用已入库，转公开前须清除
  // （README「素材来源」）；缺文件时（素材被清的形态）画占位圆点，托盘不至于空着。
  const glmIcon = join(ROOT, 'assets', 'logo-glm.png');
  const image = existsSync(glmIcon)
    ? nativeImage.createFromPath(glmIcon)
    : nativeImage.createFromDataURL(
        'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAAACXBIWXMAAAABAAAAAQBPJcTWAAAAUElEQVR4nGOsWvSdgRLAgkP8Pw5xRkIG/Cdg4X90g1hI0IxuECM+LxANWMiwHcUVLNRyAdmAZfgYwEhGTFA3HTCQ6AqsSRlZguzMhFMhLgAAdfEMUvbessgAAAAASUVORK5CYII=',
      );
  // macOS 用 template 图标（跟随明暗主题）；Windows 用彩色小图标
  if (process.platform === 'darwin') image.setTemplateImage(true);

  tray = new Tray(image);
  tray.setToolTip('ZCode 桌宠');
  refreshTrayMenu();

  tray.on('click', () => {
    if (!petWindow) return;
    petVisible = !petVisible;
    petVisible ? petWindow.show() : petWindow.hide();
    refreshTrayMenu();
  });
}

/**
 * 探测 ZCode 主程序路径：配置显式指定优先（设置页可改），
 * 其次环境变量，最后常见安装位置。
 * 找不到返回 null——托盘里「打开 ZCode」要据此**禁用**而不是点了静默失败。
 */
function resolveZCodeExe(): string | null {
  const candidates = [
    store?.get().zcodeExe.trim() || undefined,
    process.env.ZCODE_EXE,
    'D:\\Program Files\\ZCode\\ZCode.exe',
    'C:\\Program Files\\ZCode\\ZCode.exe',
    process.env.LOCALAPPDATA ? join(process.env.LOCALAPPDATA, 'Programs', 'ZCode', 'ZCode.exe') : '',
  ].filter((p): p is string => !!p);
  return candidates.find((p) => existsSync(p)) ?? null;
}

/** 重建托盘菜单（可见状态变化后要刷新文案）。 */
function refreshTrayMenu(): void {
  if (!tray) return;
  const zcodeExe = resolveZCodeExe();
  const menu = Menu.buildFromTemplate([
    {
      label: petVisible ? '隐藏桌宠' : '显示桌宠',
      click: () => {
        if (!petWindow) return;
        petVisible = !petVisible;
        petVisible ? petWindow.show() : petWindow.hide();
        refreshTrayMenu();
      },
    },
    {
      label: '回到初始位置',
      click: () => sendTrayAction('reset-position'),
    },
    {
      // 子菜单 = 随机 + 指定动作目录（内置 MENU_ACTIONS ∪ 用户素材，shared/actions.ts）：
      // 用户点名想看的动作，比盲抽可控；内置条目在前（带中文名），用户文件按文件名追加。
      label: '换个动作',
      submenu: [
        { label: '随机来一个', click: () => sendTrayAction('replay') },
        { type: 'separator' },
        ...mergeMenuActions(MENU_ACTIONS, userAssets.userAnims).map((a) => ({
          label: a.label,
          click: () => sendTrayAction('play-anim', a.anim),
        })),
      ],
    },
    {
      label: '转个身',
      click: () => sendTrayAction('flip-facing'),
    },
    { type: 'separator' },
    {
      label: '设置…',
      click: () => openSettings(),
    },
    {
      label: '重载配置',
      click: () => {
        pushConfig(store.reload());
        console.warn('[zcode-pet] 已重载配置（托盘）');
      },
    },
    { type: 'separator' },
    {
      label: zcodeExe ? '打开 ZCode' : '打开 ZCode（未找到，可用 ZCODE_EXE 环境变量指定）',
      enabled: zcodeExe !== null,
      click: () => {
        if (!zcodeExe) return;
        void shell.openPath(zcodeExe).catch(() => {
          /* 打不开就算了，不打扰用户 */
        });
      },
    },
    { type: 'separator' },
    {
      label: '退出',
      click: () => {
        app.quit();
      },
    },
  ]);
  tray.setContextMenu(menu);
}

function sendTrayAction(action: TrayAction, anim?: string): void {
  petWindow?.webContents.send('pet:tray-action', { action, anim });
}

// ---------- IPC：渲染端 → 主进程 ----------

/**
 * 窗口跟着宠物走。
 *
 * 渲染端报 CSS 像素，Electron 的 setBounds 收 DIP——两者在 Electron 里是同一个单位
 * （DOM 坐标已经按显示缩放归一过了），所以这里**不做任何换算**。
 */
ipcMain.on('pet:set-bounds', (_e, p: PetCommandMap['pet:set-bounds']) => {
  if (!petWindow) return;
  petWindow.setBounds({
    x: Math.round(p.x),
    y: Math.round(p.y),
    width: Math.round(p.width),
    height: Math.round(p.height),
  });
  // 静止（无速度）时的位置交给状态仓库防抖持久化：拖拽/抛掷/漫游期间每帧都在动，
  // 真正停稳后约 1.5 秒才落盘。飞行中的帧（vx/vy ≠ 0）不记。
  if (p.vx === 0 && p.vy === 0) store.noteRestingPosition(p.boxX, p.boxY);
});

/** 渲染端上报朝向变化（翻转即记，写盘仍走防抖）。 */
ipcMain.on('pet:facing', (_e, p: PetCommandMap['pet:facing']) => {
  store.setFacing(p.facing);
});

/** 右键菜单「设置」：渲染端请求打开设置窗口（与托盘同一条路径）。 */
ipcMain.on('pet:open-settings', () => {
  openSettings();
});

/**
 * 点击穿透开关。
 *
 * 默认整窗穿透（透明像素不该挡下层应用）。渲染端检测到光标进入身体命中区就翻成可交互。
 * 但**渲染端正在拖拽/开菜单时绝不能翻回穿透**——那样会丢掉 pointerup，
 * 宠物会按旧速度飞出去，连松手都收不到。
 */
ipcMain.on('pet:set-interactive', (_e, p: { interactive: boolean }) => {
  if (!petWindow) return;
  interactive = p.interactive;
  applyIgnore();
});

ipcMain.on('pet:input-busy', (_e, p: { busy: boolean }) => {
  inputBusy = p.busy;
  applyIgnore();
});

/** 渲染端上报状态快照（供 /state 端点查询）。 */
ipcMain.on('pet:status', (_e, snapshot: Record<string, unknown>) => {
  lastStatus = snapshot;
});

/** 右键菜单「隐藏我」：隐藏窗口并同步托盘菜单文案。 */
ipcMain.on('pet:hide', () => {
  if (!petWindow) return;
  petVisible = false;
  petWindow.hide();
  refreshTrayMenu();
});

/** 统一决定当前要不要穿透。 */
function applyIgnore(): void {
  if (!petWindow) return;
  // 忙碌态优先：正在用输入时永远保持可交互
  petWindow.setIgnoreMouseEvents(!(inputBusy || interactive), { forward: true });
}

// ---------- 设置窗口（5.2） ----------

/**
 * 打开设置窗口（普通窗口，非透明）。
 *
 * ZCode 没有宿主 UI 插槽，桌宠窗口本身又是不规则透明窗——设置界面只能是独立
 * BrowserWindow。与桌宠窗口共用同一份 preload：配置读写走 invoke，不暴露 node。
 */
function openSettings(): void {
  if (settingsWindow) {
    settingsWindow.show();
    settingsWindow.focus();
    return;
  }
  settingsWindow = new BrowserWindow({
    width: 700,
    height: 540,
    minWidth: 620,
    minHeight: 500,
    title: 'ZCode 桌宠 · 设置',
    autoHideMenuBar: true,
    maximizable: false,
    backgroundColor: '#f5f6fb',
    // 先建后显：窗口若在首帧合成好之前上屏，Windows 上会先黑一块（backgroundColor
    // 压不住"合成器还没产帧"的阶段；GPU 缓存被打脏时这段黑窗期可长达数十秒，
    // 2026-10-27 实测）。等 ready-to-show 再放出来，窗口出现时必已可画。
    show: false,
    webPreferences: {
      preload: join(__dirname_, 'preload.cjs'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
    },
  });
  settingsWindow.once('ready-to-show', () => settingsWindow?.show());
  // 兜底：极端情况（加载卡死）下 ready-to-show 不来，最多等 1.5s 也要把窗放出来
  setTimeout(() => settingsWindow?.show(), 1500);
  settingsWindow.loadFile(join(__dirname_, 'renderer', 'settings.html'));
  settingsWindow.on('closed', () => {
    settingsWindow = null;
  });
}

/**
 * 配置变更后统一出口：重扫用户素材 → 推给桌宠渲染端热应用 → 刷新托盘。
 * 重扫放这里是因为配置变更可能换了套件（assetPack），动画目录要跟着换；
 * 顺带让「托盘重载」也能吃到用户刚丢进目录的新素材（文件播放本身无需重扫）。
 */
function pushConfig(cfg: PetConfig): void {
  userAssets.rescan(cfg.assetPack);
  petWindow?.webContents.send('pet:reload', cfg);
  petWindow?.webContents.send('pet:user-anims', userAssets.userAnims);
  refreshTrayMenu();
}

// ---------- IPC：设置页 ----------

ipcMain.handle('settings:get', () => ({
  config: store.get(),
  userFile: store.userConfigPath,
  hasUserFile: existsSync(store.userConfigPath),
  // 设置页头像：与托盘同一套选择（GLM 优先、鱼回落），经 pet:// 给页面 <img>
  iconUrl: existsSync(join(ROOT, 'assets', 'logo-glm.png')) ? 'pet://assets/logo-glm.png' : 'pet://assets/logo.png',
}));

ipcMain.handle('settings:save', (_e, patch: unknown) => {
  const next = store.save(patch);
  if (!next) return { ok: false as const, error: '有字段不合法（检查数值范围与完整段落），已取消保存' };
  pushConfig(next);
  return { ok: true as const };
});

ipcMain.handle('settings:reset', () => {
  pushConfig(store.reset());
  return { ok: true as const };
});

ipcMain.handle('settings:reveal', () => {
  const file = store.userConfigPath;
  if (existsSync(file)) shell.showItemInFolder(file);
  else void shell.openPath(dirname(file));
  return { ok: true as const };
});

/** 渲染端启动时拉首份用户动画列表（推送通道可能早于渲染端监听就绪，拉取避免竞态）。 */
ipcMain.handle('pet:get-user-anims', () => userAssets.userAnims);

// ---------- IPC：设置页「动画与形象」（5.4） ----------
// 清单/导入/删除/切换/预览一组。文件操作直接落盘，成功后 pushConfig 让桌宠与托盘
// 即时跟上（渲染端动画目录经 pet:user-anims 推送）——用户不用再点「重载配置」。
// 注意 assetPack 由本组接口独占管理（立即生效），不走设置页的「保存」表单。

/** 清单的 label 列：点播目录的中文名 ∪ 功能位动画的中文名（后者见 shared/actions.ts）。 */
const MENU_LABELS = new Map<string, string>([
  ...MENU_ACTIONS.map((a) => [a.anim, a.label] as const),
  ...Object.entries(FUNCTIONAL_ANIM_LABELS),
]);

ipcMain.handle('assets:list', () => {
  const cfg = store.get();
  // 「内置」= 当前配置引用的动画 ∪ 点播目录（referencedAnimNames 的注释说了为什么
  // 不扫目录全量：清单只认"当前角色实际引用"的素材）
  const builtinNames = referencedAnimNames(
    cfg.animations,
    MENU_ACTIONS.map((a) => a.anim),
  );
  return userAssets.inventory(cfg.assetPack, MENU_LABELS, builtinNames);
});

ipcMain.handle('assets:import-anims', async (e) => {
  const parent = BrowserWindow.fromWebContents(e.sender);
  const picked = parent
    ? await dialog.showOpenDialog(parent, {
        title: '导入动画（可多选 webm）',
        filters: [{ name: '动画素材', extensions: ['webm'] }],
        properties: ['openFile', 'multiSelections'],
      })
    : await dialog.showOpenDialog({
        title: '导入动画（可多选 webm）',
        filters: [{ name: '动画素材', extensions: ['webm'] }],
        properties: ['openFile', 'multiSelections'],
      });
  if (picked.canceled || picked.filePaths.length === 0) {
    return { ok: true as const, imported: 0, replaced: 0, skipped: 0 };
  }
  const r = userAssets.importLoose(picked.filePaths);
  pushConfig(store.get());
  return { ok: true as const, ...r };
});

ipcMain.handle('assets:import-pack', async (e) => {
  const parent = BrowserWindow.fromWebContents(e.sender);
  const picked = parent
    ? await dialog.showOpenDialog(parent, {
        title: '选择套件文件夹（其下的 webm 将整套导入并启用）',
        properties: ['openDirectory'],
      })
    : await dialog.showOpenDialog({
        title: '选择套件文件夹（其下的 webm 将整套导入并启用）',
        properties: ['openDirectory'],
      });
  if (picked.canceled || picked.filePaths.length === 0) {
    return { ok: true as const, canceled: true as const };
  }
  try {
    const r = userAssets.importPack(picked.filePaths[0]);
    // 导入即替换当前形象（导入套件的意图就是换上它；想回内置在下拉一键切回）
    if (!store.save({ assetPack: r.pack })) {
      return { ok: false as const, error: '套件已拷入，但写入配置失败（可在「当前形象」手动选择）' };
    }
    pushConfig(store.get());
    return { ok: true as const, ...r };
  } catch (err) {
    return { ok: false as const, error: err instanceof Error ? err.message : String(err) };
  }
});

ipcMain.handle('assets:set-pack', (_e, pack: unknown) => {
  const name = typeof pack === 'string' ? pack.trim() : '';
  if (name && !userAssets.listAssetPacks().includes(name)) {
    return { ok: false as const, error: `套件不存在：${name}（先「导入形象套件」）` };
  }
  if (!store.save({ assetPack: name })) {
    return { ok: false as const, error: '写入配置失败' };
  }
  pushConfig(store.get());
  return { ok: true as const };
});

ipcMain.handle('assets:delete-anim', (_e, p: { source?: unknown; anim?: unknown; pack?: unknown }) => {
  const anim = typeof p?.anim === 'string' ? p.anim : '';
  const ok =
    p?.source === 'pack'
      ? userAssets.deletePackAnim(typeof p.pack === 'string' ? p.pack : '', anim)
      : userAssets.deleteLooseAnim(anim);
  if (!ok) return { ok: false as const, error: '删除失败：文件不存在，或正被播放占用（换台后再试）' };
  pushConfig(store.get());
  return { ok: true as const };
});

ipcMain.handle('assets:delete-pack', async (_e, pack: unknown) => {
  const name = typeof pack === 'string' ? pack.trim() : '';
  const ok = await userAssets.deletePack(name);
  if (!ok) return { ok: false as const, error: '删除失败：套件不存在，或套件里有文件被占用' };
  if (store.get().assetPack.trim() === name) {
    store.save({ assetPack: '' }); // 删的就是当前形象：回落内置
  }
  pushConfig(store.get());
  return { ok: true as const };
});

ipcMain.handle('assets:preview', (_e, anim: unknown) => {
  const name = typeof anim === 'string' ? anim : '';
  if (!petWindow) return { ok: false as const, error: '桌宠窗口未打开' };
  if (userAssets.animSource(name, store.get().assetPack) === null) {
    return { ok: false as const, error: `素材不存在：${name}` };
  }
  // 走 /pet 点播通道的动词扩展：主进程已校验存在，渲染端按名直放（不经点播目录查找，
  // 内置非目录动作 idle/fail 等也要能预览）；label 带上中文名——渲染端不认
  // FUNCTIONAL_ANIM_LABELS，不带的话气泡会报英文文件名（2026-10-27 用户点名过）
  petWindow.webContents.send('pet:act', { action: `preview ${name}`, label: MENU_LABELS.get(name) ?? name });
  return { ok: true as const };
});
