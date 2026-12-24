#!/usr/bin/env node
/**
 * 开发启动：构建 release 主程序并直接运行它（对齐旧 `npm start`）。
 *
 * 注意单实例语义：已有 zcode-pet 在跑（或 ZCode 插件的桌宠在跑）时新实例会把
 * 「显示桌宠」信号发给已有实例后退出，不会出现两只宠物。要重启开发版请先从托盘
 * 「退出」已有实例。
 */
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const build = spawnSync(process.execPath, [join(ROOT, 'scripts', 'build-rust.mjs')], {
  cwd: ROOT,
  stdio: 'inherit',
});
if (build.status !== 0) process.exit(build.status ?? 1);

const exe = join(ROOT, 'rust', 'target', 'release', process.platform === 'win32' ? 'zcode-pet.exe' : 'zcode-pet');
if (!existsSync(exe)) {
  console.error(`[start] 构建完成但找不到 ${exe}`);
  process.exit(1);
}
const run = spawnSync(exe, process.argv.slice(2), { cwd: ROOT, stdio: 'inherit' });
if (run.error) {
  console.error(`[start] 启动失败：${run.error.message}`);
  process.exit(1);
}
process.exit(run.status ?? 0);
