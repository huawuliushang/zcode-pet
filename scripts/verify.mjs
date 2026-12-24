#!/usr/bin/env node
/**
 * 验证链（替代旧 `npm run verify` 的 typecheck+TS 测试方案）：
 *   1. `node scripts/check-assets.mjs`（默认配置/点播目录引用的动画都有 webm）
 *   2. `cargo test --workspace`（core / hook / pet 单测）
 *   3. `cargo clippy --workspace --all-targets -- -D warnings`（0 告警门禁）
 *
 * 为什么不用 `npm run format:check` 混在 verify 里：Markdown 长文档的 prettier
 * 规则与内容编辑无关，单独 `npm run format:check` 跑即可（CI 可分开）。
 */
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { homedir } from 'node:os';
import { delimiter, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const RUST_DIR = join(ROOT, 'rust');

function findCargo() {
  const exe = process.platform === 'win32' ? 'cargo.exe' : 'cargo';
  for (const c of [process.env.CARGO, join(homedir(), '.cargo', 'bin', exe)].filter(Boolean)) {
    if (existsSync(c)) return c;
  }
  return exe;
}
const cargo = findCargo();
const env = {
  ...process.env,
  PATH: [dirname(cargo), process.env.PATH ?? ''].filter(Boolean).join(delimiter),
};

function run(label, cmd, args, cwd) {
  console.log(`[verify] ${label}: ${cmd} ${args.join(' ')}`);
  const r = spawnSync(cmd, args, { cwd, stdio: 'inherit', env });
  if (r.error) {
    console.error(`[verify] 启动失败：${r.error.message}`);
    process.exit(1);
  }
  if (r.status !== 0) process.exit(r.status ?? 1);
}

run('素材校验', process.execPath, [join(ROOT, 'scripts', 'check-assets.mjs')], ROOT);
run('cargo test', cargo, ['test', '--workspace'], RUST_DIR);
run('cargo clippy', cargo, ['clippy', '--workspace', '--all-targets', '--', '-D', 'warnings'], RUST_DIR);
console.log('[verify] 全部通过');
