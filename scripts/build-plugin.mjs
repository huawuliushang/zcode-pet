#!/usr/bin/env node
/**
 * 把 zcode-pet 组装成一个**自包含**的 ZCode 插件目录，供本地插件市场安装。
 *
 * 为什么需要这一步：
 *   ZCode 插件市场安装时会把插件目录复制到自己的 cache 里，源码目录里的
 *   `node_modules/` 不会被带过去。所以插件必须自带：
 *     - 构建好的应用（lib/ + assets/）
 *     - Electron 运行时（runtime/，否则用户机器上没装 Node/Electron 就跑不起来）
 *   hook 侧用 `ELECTRON_RUN_AS_NODE=1 runtime/electron.exe notify.mjs` 执行，
 *   不依赖系统 PATH。
 *
 * 输出布局（默认 <workspace>/plugins/zcode-pet/）：
 *   .zcode-plugin/plugin.json
 *   hooks/{hooks.json,notify.mjs,notify.cmd,launch.cmd}
 *   commands/pet.md
 *   app/{package.json,lib/,assets/}
 *   runtime/zcode-pet.exe + Chromium 资源
 *     （exe 在打包时由 electron.exe 改名并改写版本资源，见 scripts/brand-electron.mjs，
 *      否则任务管理器里进程名叫 electron.exe；hook 侧对旧名保持兼容回退）
 *
 * 用法：
 *   node scripts/build-plugin.mjs                  # 输出到 ../plugins/zcode-pet
 *   node scripts/build-plugin.mjs <输出父目录>      # 自定义
 *
 * 注意：runtime 约 350MB。已经拷贝且版本未变时不会重复拷贝，
 * 但首次构建和 Electron 升级后会明显慢一点。
 */
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { ensureBranded } from './brand-electron.mjs';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const SRC_PLUGIN = join(ROOT, 'plugin');
const OUT_PARENT = resolve(process.argv[2] ?? join(ROOT, '..', 'plugins'));
const OUT = join(OUT_PARENT, 'zcode-pet');
const ELECTRON_DIST = join(ROOT, 'node_modules', 'electron', 'dist');
const ELECTRON_PKG = join(ROOT, 'node_modules', 'electron', 'package.json');

const fail = (message) => {
  console.error(`[build-plugin] ${message}`);
  process.exit(1);
};

// ---------- 前置检查：缺什么就直说，别产出一个半残插件 ----------

if (!existsSync(join(ROOT, 'lib', 'main.js')) || !existsSync(join(ROOT, 'lib', 'renderer', 'index.html'))) {
  fail('找不到 lib/ 构建产物，先运行 npm run build');
}
if (!existsSync(join(ROOT, 'assets', 'webm'))) {
  fail('找不到 assets/webm，素材不完整');
}
if (
  process.platform === 'win32' &&
  !existsSync(join(ELECTRON_DIST, 'electron.exe')) &&
  !existsSync(join(ELECTRON_DIST, 'zcode-pet.exe'))
) {
  fail('找不到 node_modules/electron/dist 下的 Electron 可执行体，先运行 npm install');
}
if (!existsSync(ELECTRON_PKG)) {
  fail('找不到 node_modules/electron/package.json，先运行 npm install');
}

const electronVersion = JSON.parse(readFileSync(ELECTRON_PKG, 'utf8')).version;
const appPkg = JSON.parse(readFileSync(join(ROOT, 'package.json'), 'utf8'));

// ---------- 清理输出目录（保留版本一致的 runtime，省一次 350MB 拷贝） ----------

mkdirSync(OUT, { recursive: true });
for (const entry of readdirSync(OUT)) {
  if (entry === 'runtime') continue;
  rmSync(join(OUT, entry), { recursive: true, force: true });
}

// ---------- 插件清单 / hooks / commands ----------

cpSync(SRC_PLUGIN, OUT, { recursive: true });

// Windows 的 .cmd 用 CRLF 更稳（LF 在部分 cmd.exe 版本上会吞掉最后一行）。
for (const name of ['notify.cmd', 'launch.cmd']) {
  const file = join(OUT, 'hooks', name);
  if (!existsSync(file)) continue;
  const text = readFileSync(file, 'utf8').replace(/\r?\n/gu, '\r\n');
  writeFileSync(file, text, 'utf8');
}

// ---------- 应用本体 ----------

const APP = join(OUT, 'app');
mkdirSync(join(APP, 'lib'), { recursive: true });
cpSync(join(ROOT, 'lib'), join(APP, 'lib'), { recursive: true });
cpSync(join(ROOT, 'assets'), join(APP, 'assets'), { recursive: true });

// Electron 用这个 package.json 找入口；字段保持最小，避免把开发依赖带进去。
writeFileSync(
  join(APP, 'package.json'),
  `${JSON.stringify(
    {
      name: appPkg.name,
      version: appPkg.version,
      private: true,
      type: 'module',
      main: 'lib/main.js',
    },
    null,
    2,
  )}\n`,
  'utf8',
);

// ---------- Electron 运行时 ----------

const RUNTIME = join(OUT, 'runtime');
const stamp = join(RUNTIME, '.electron-version');
const runtimeReady = existsSync(stamp) && readFileSync(stamp, 'utf8').trim() === electronVersion;

if (!runtimeReady) {
  console.log(`[build-plugin] 拷贝 Electron ${electronVersion} 运行时（约 350MB，首次较慢）…`);
  rmSync(RUNTIME, { recursive: true, force: true });
  cpSync(ELECTRON_DIST, RUNTIME, { recursive: true });
  writeFileSync(stamp, `${electronVersion}\n`, 'utf8');
} else {
  console.log(`[build-plugin] Electron ${electronVersion} 运行时已存在，跳过拷贝`);
}

// ---------- 可执行体改姓（electron.exe → zcode-pet.exe） ----------
// 无论 runtime 是刚拷的还是复用旧目录，都要保证里面是改过姓的 exe；
// 旧目录里可能还躺着上一版打包留下的 electron.exe，就地改名即可。
// 桌宠正在运行时 exe 被锁，这里会抛错——报给用户先退出桌宠，别产出半残插件。
if (!(await ensureBranded(RUNTIME, { log: (m) => console.log(`[build-plugin] ${m}`) }))) {
  fail(`runtime 里找不到 Electron 可执行体（${join(RUNTIME, 'electron.exe')} / zcode-pet.exe）`);
}

// ---------- 输出摘要 ----------

const dirSize = (dir) => {
  let total = 0;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    total += entry.isDirectory() ? dirSize(path) : statSync(path).size;
  }
  return total;
};

const mb = (bytes) => `${(bytes / 1024 / 1024).toFixed(1)} MB`;

console.log(`[build-plugin] 完成 → ${OUT}`);
console.log(`[build-plugin] 应用 ${mb(dirSize(APP))}，运行时 ${mb(dirSize(RUNTIME))}`);
console.log(
  `[build-plugin] 插件版本 ${JSON.parse(readFileSync(join(OUT, '.zcode-plugin', 'plugin.json'), 'utf8')).version}`,
);
