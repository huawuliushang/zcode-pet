#!/usr/bin/env node
/**
 * 构建脚本：esbuild 打包三份产物。
 *
 * 为什么要分三份（而不是一个包）：
 *   - main   → Node/ESM：跑在 Electron 主进程，用 electron 外部化
 *   - renderer → 浏览器 IIFE：渲染层没有 nodeIntegration，只能是经典脚本
 *   - preload → CommonJS：contextBridge 的沙箱桥必须走 CJS（sandbox:false 时 ESM 也行，但 CJS 更稳）
 *
 * renderer 打成 IIFE 而不是 ESM 的原因同 dsh-pet 的硬约束：
 * 渲染层用 file:// 加载，ESM 模块脚本在 file:// 下会被 CORS 拦掉。
 */
import { build, context } from 'esbuild';
import { mkdirSync, copyFileSync, rmSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
const OUT = join(ROOT, 'lib');
const watch = process.argv.includes('--watch');

rmSync(OUT, { recursive: true, force: true });
mkdirSync(OUT, { recursive: true });

/** @type {import('esbuild').BuildOptions} */
const mainOpts = {
  entryPoints: [join(ROOT, 'src', 'main', 'index.ts')],
  bundle: true,
  platform: 'node',
  format: 'esm',
  target: 'node22',
  outfile: join(OUT, 'main.js'),
  // electron 是运行时提供的，不能打进包
  external: ['electron'],
  sourcemap: true,
  logLevel: 'info',
};

/** @type {import('esbuild').BuildOptions} */
const rendererOpts = {
  entryPoints: [join(ROOT, 'src', 'renderer', 'renderer.ts')],
  bundle: true,
  platform: 'browser',
  format: 'iife',
  target: 'chrome130',
  outfile: join(OUT, 'renderer', 'renderer.js'),
  sourcemap: true,
  logLevel: 'info',
};

// 设置页：普通窗口的独立入口（与桌宠渲染层同一打包约束：file:// 下必须是经典脚本）
/** @type {import('esbuild').BuildOptions} */
const settingsOpts = {
  entryPoints: [join(ROOT, 'src', 'renderer', 'settings.ts')],
  bundle: true,
  platform: 'browser',
  format: 'iife',
  target: 'chrome130',
  outfile: join(OUT, 'renderer', 'settings.js'),
  sourcemap: true,
  logLevel: 'info',
};

// preload 保持 CJS，原样拷贝（它是手写的 .cjs，不经过 TS 编译）
copyFileSync(join(ROOT, 'src', 'main', 'preload.cjs'), join(OUT, 'preload.cjs'));

// 渲染层的 HTML 与打好的 renderer.js 放同一目录（index.html 里用相对路径引脚本）
mkdirSync(join(OUT, 'renderer'), { recursive: true });
copyFileSync(join(ROOT, 'src', 'renderer', 'index.html'), join(OUT, 'renderer', 'index.html'));
copyFileSync(join(ROOT, 'src', 'renderer', 'settings.html'), join(OUT, 'renderer', 'settings.html'));

if (watch) {
  const ctxs = await Promise.all([context(mainOpts), context(rendererOpts), context(settingsOpts)]);
  await Promise.all(ctxs.map((c) => c.watch()));
  console.log('[build] 监听中…');
} else {
  await Promise.all([build(mainOpts), build(rendererOpts), build(settingsOpts)]);
  console.log('[build] 完成 →', OUT);
}
