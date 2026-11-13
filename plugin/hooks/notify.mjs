#!/usr/bin/env node
/**
 * ZCode hook → 桌宠事件桥的通知脚本（插件版）。
 *
 * 这个脚本跑在 ZCode 的关键路径上：它挡在工具调用之前，**必须秒回**。
 * 所以这里的每一条设计都围绕"绝不打扰用户"：
 *
 *   1. 桌宠没开 → `SessionStart` 时顺手把它拉起来；其它事件连不上就安静退出，
 *      ZCode 完全不受影响；
 *   2. 桌宠开了 → 发一个 HTTP 请求就退，不等响应体（避免连接池占用）；
 *   3. 任何异常都吞掉，退出码永远是 0（hook 的非零退出码会被 ZCode 当成错误）；
 *   4. **stdout 必须是空的**——ZCode 会把 stdout 解析成 JSON 校验，
 *      多打一个字符都可能让 hook 被标记为失败；
 *   5. 自启相关的决策写 `~/.zcode/zcode-pet/hook.log`——hook 本身零输出，
 *      「桌宠为什么没出来」只能靠落盘取证（借鉴 zcode-fox-widget 的 autostart.log）。
 *
 * 运行方式（见 hooks.json + notify.cmd）：
 *   安装后的插件把 Electron 运行时一起带上了，所以优先用
 *   `ELECTRON_RUN_AS_NODE=1 runtime/zcode-pet.exe notify.mjs` 执行，不依赖系统 Node；
 *   （exe 是打包时从 electron.exe 改姓来的，见 scripts/brand-electron.mjs；
 *   旧版插件包里仍是 electron.exe，查找时两个名字都认）
 *   源码目录里没有 runtime 时，notify.cmd 回落到系统 `node`。
 *
 * default_app.asar 的 .pack 还原：
 *   ZCode 3.18.2 的 UI 市场刷新跑在 Electron 运行时里，路径里的 .asar 会被 asar 虚拟
 *   文件系统拦截，复制阶段报 Invalid package。所以 build:plugin 把 Electron 启动必需的
 *   default_app.asar 存成 default_app.asar.pack，这里在 spawn 前还原；launch.cmd 同理。
 *
 * 自启动的边界：
 *   只有 `SessionStart` 会拉起桌宠。用户在托盘里主动"退出"后，
 *   下一次工具事件不会又把宠物弹回来——这是刻意的，重启发生在下一次新会话。
 *   设 `ZCODE_PET_DISABLE_AUTOSTART=1` 可整体关掉自启动（调试用）。
 */
import { request } from 'node:http';
import { spawn } from 'node:child_process';
import { appendFileSync, copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import os from 'node:os';

const PORT = Number(process.env.ZCODE_PET_PORT || 7411);
const HOST = '127.0.0.1';
const TIMEOUT_MS = 800;

// ---------- 黑匣子日志 ----------
// 只在 SessionStart（低频）和自启失败时写，保留最后 ~100 行。写入必须整体
// 包 try：取证手段绝不能反过来弄挂 hook。写在这里而不是插件目录里，是插件
// 更新会整目录替换，正好把要排查的那次现场一起删掉。
const LOG_DIR = join(os.homedir(), '.zcode', 'zcode-pet');
const LOG_FILE = join(LOG_DIR, 'hook.log');
const LOG_KEEP_LINES = 100;

const record = (text) => {
  try {
    mkdirSync(LOG_DIR, { recursive: true });
    appendFileSync(LOG_FILE, new Date().toISOString() + ' ' + text + '\n', 'utf8');
    const lines = readFileSync(LOG_FILE, 'utf8').split(/\r?\n/).filter(Boolean);
    if (lines.length > LOG_KEEP_LINES) {
      writeFileSync(LOG_FILE, lines.slice(-LOG_KEEP_LINES).join('\n') + '\n', 'utf8');
    }
  } catch {
    /* 静默 */
  }
};

/** 本文件在 <plugin>/hooks/ 下，上溯一层就是插件根。 */
const PLUGIN_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
/**
 * 运行时可执行体的候选名，按优先级排：新打包的 runtime 是改过姓的 zcode-pet(.exe)
 * （scripts/brand-electron.mjs，为了让任务管理器不显示 electron.exe），
 * 旧插件包 / 未跑 postinstall 的源码目录里还是 electron(.exe)——两个都要认。
 */
const ELECTRON_BINS = process.platform === 'win32' ? ['zcode-pet.exe', 'electron.exe'] : ['zcode-pet', 'electron'];

/** 读 stdin 全部内容（hook 的载荷）。 */
const readStdin = () =>
  new Promise((resolve) => {
    let buf = '';
    process.stdin.setEncoding('utf8');
    process.stdin.on('data', (chunk) => {
      buf += chunk;
    });
    process.stdin.on('end', () => resolve(buf));
    // 兜底：某些宿主不关闭 stdin
    setTimeout(() => resolve(buf), 300).unref?.();
  });

/**
 * 发一条事件。返回是否真的送到了（连接失败/超时都算没送到）。
 * 不抛异常：调用方只关心"要不要顺手拉起桌宠"。
 */
const postEvent = (body) =>
  new Promise((resolve) => {
    let settled = false;
    const done = (delivered) => {
      if (settled) return;
      settled = true;
      resolve(delivered);
    };

    try {
      const req = request(
        {
          host: HOST,
          port: PORT,
          path: '/event',
          method: 'POST',
          headers: {
            'content-type': 'application/json',
            'content-length': Buffer.byteLength(body),
          },
        },
        (res) => {
          // 不关心响应体，直接消费掉让连接正常结束
          res.resume();
          res.on('end', () => done(true));
          res.on('error', () => done(false));
        },
      );
      req.on('error', () => done(false));
      req.setTimeout(TIMEOUT_MS, () => {
        req.destroy();
        done(false);
      });
      req.end(body);
    } catch {
      done(false);
    }
  });

/**
 * Electron 运行时「装完整了」的哨兵检查（借鉴 zcode-fox-widget 的真机事故）：
 * 只看可执行体存在会被装了一半的运行时骗过——缺 icudtl.dat / v8 快照时
 * 每次启动都死在 ICU 数据上，表现是桌宠永远不出现且无任何报错。这两个文件与
 * 可执行体同目录（Windows/Linux 平铺布局）；macOS 在 .app 包内路径不同，跳过。
 */
const RUNTIME_SENTINELS = ['icudtl.dat', 'v8_context_snapshot.bin'];
const runtimeComplete = (exe) => {
  if (process.platform === 'darwin') return true;
  return RUNTIME_SENTINELS.every((name) => existsSync(join(dirname(exe), name)));
};

/**
 * 找出可用的「Electron 可执行文件 + 应用目录」组合。
 *
 * 两种布局（可执行体名新旧都认，见 ELECTRON_BINS）：
 *   1. 插件发行版：<plugin>/runtime/zcode-pet.exe + <plugin>/app/（自包含）
 *   2. 源码开发版：<plugin>/../node_modules/electron/dist/zcode-pet.exe + <plugin>/../
 * 后者让 `plugin/` 目录不打包也能直接当本地插件调试。
 */
const findApp = () => {
  const candidates = ELECTRON_BINS.flatMap((bin) => [
    { exe: join(PLUGIN_ROOT, 'runtime', bin), app: join(PLUGIN_ROOT, 'app') },
    {
      exe: join(PLUGIN_ROOT, '..', 'node_modules', 'electron', 'dist', bin),
      app: resolve(PLUGIN_ROOT, '..'),
    },
  ]);
  return candidates.find(
    (item) => existsSync(item.exe) && runtimeComplete(item.exe) && existsSync(join(item.app, 'lib', 'main.js')),
  );
};

/**
 * 把打包时改名的 default_app.asar.pack 还原成 Electron 启动必需的 default_app.asar。
 *
 * 为什么不直接随包 asar：ZCode 的 UI 市场刷新/安装在 Electron 运行时里做复制，路径里
 * 的 .asar 会被 asar 虚拟文件系统拦截，报 `Invalid package ...default_app.asar`。存成
 * 普通文件后缀后复制链正常；这里只在真正启动前还原（110KB，幂等，已存在就跳过）。
 * 任何失败都静默：hook 挡在工具调用前，绝不能因为还原失败影响到 ZCode。
 */
const ensureDefaultAppAsar = (exe) => {
  try {
    const resources = join(dirname(exe), 'resources');
    const asar = join(resources, 'default_app.asar');
    const pack = join(resources, 'default_app.asar.pack');
    if (!existsSync(asar) && existsSync(pack)) copyFileSync(pack, asar);
  } catch {
    /* 静默：Electron 自己会报启动错误，别把 hook 的退出码弄脏 */
  }
};

/**
 * 拉起桌宠（detached + 忽略 stdio）。
 *
 * 关键点：必须把 `ELECTRON_RUN_AS_NODE` 从子进程环境里删掉。
 * hook 进程本身是以 Electron-as-Node 方式跑的，这个变量会被继承；
 * 带着它启动 electron.exe 只会把应用目录当成 JS 脚本执行，桌宠起不来。
 */
const launchPet = () => {
  const target = findApp();
  if (!target) {
    record('launch-skip: 找不到完整的 Electron 运行时（缺 exe / 哨兵文件 / lib/main.js）');
    return;
  }

  // 插件发行版里 asar 以 .pack 存放，Electron 启动前必须还原（见上方说明）。
  ensureDefaultAppAsar(target.exe);

  const env = { ...process.env };
  delete env.ELECTRON_RUN_AS_NODE;
  // 宿主可能注入 NODE_OPTIONS（如 --require 指向它自己的 node shim），会跟着
  // 进桌宠主进程——没有收益只有串味风险，与 ELECTRON_RUN_AS_NODE 同口径清掉
  // （借鉴 zcode-fox-widget 的浮层环境清理）。
  delete env.NODE_OPTIONS;
  // 告诉桌宠：你是被 ZCode 拉起来的，宿主关掉就跟着退出。
  env.ZCODE_PET_BOUND_TO_ZCODE = '1';

  try {
    const child = spawn(target.exe, [target.app], {
      detached: true,
      stdio: 'ignore',
      windowsHide: true,
      env,
    });
    child.on('error', (err) => {
      // spawn 的 'error' 是异步 emit 的，必须挂监听器：否则未捕获异常会带走
      // hook 进程，以非零退出码拖累 ZCode（借鉴 zcode-fox-widget 的防御）。
      record('launch-error: ' + String((err && err.message) || err));
    });
    child.unref();
    record('launch: ' + target.exe + ' pid=' + child.pid);
  } catch (err) {
    record('launch-throw: ' + String((err && err.message) || err));
  }
};

const main = async () => {
  let raw = '';
  try {
    raw = await readStdin();
  } catch {
    return;
  }

  let payload;
  try {
    payload = JSON.parse(raw);
  } catch {
    // 载荷不是合法 JSON：没有事件名可推，直接放弃
    return;
  }

  const event = typeof payload?.hook_event_name === 'string' ? payload.hook_event_name : '';
  if (!event) return;

  const delivered = await postEvent(JSON.stringify({ event, payload }));

  // 只有新会话才自动拉起：用户主动退出后不会被下一次工具调用弹回来。
  // 分支展开只为留取证痕迹（SessionStart 是低频事件，日志量可忽略）。
  if (event === 'SessionStart') {
    if (delivered) {
      record('session-start: 桌宠已在运行，仅转发事件');
    } else if (process.env.ZCODE_PET_DISABLE_AUTOSTART) {
      record('session-start: ZCODE_PET_DISABLE_AUTOSTART=1，跳过自启');
    } else {
      launchPet();
    }
  }
};

main()
  .catch(() => {
    /* 静默 */
  })
  .finally(() => {
    // 退出码必须为 0，且不往 stdout 写任何东西
    process.exit(0);
  });
