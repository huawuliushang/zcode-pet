#!/usr/bin/env node
/**
 * 构建 Rust 桌宠主程序（release）：`cargo build --release -p zcode-pet`。
 *
 * 为什么单独一个脚本而不是 package.json 里写 `cd rust && cargo build`：
 *   - 本机（以及很多开发者机器）rustup 把 cargo 装在 `~/.cargo/bin`，但已有终端的
 *     PATH 往往还没刷新、或 npm 通过 cmd.exe 跑脚本看不到用户级 PATH 更新——脚本
 *     兜底去 `~/.cargo/bin/cargo.exe` 找；
 *   - 统一 cwd 到 `rust/` 工作区、统一转发参数（`npm run build:rust -- --features ...`）。
 *
 * 构建产物：`rust/target/release/zcode-pet.exe`（GUI 主程序；`hook` 子命令也在同一
 * exe 里：`zcode-pet.exe hook`）。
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
  const candidates = [process.env.CARGO, join(homedir(), '.cargo', 'bin', exe)].filter(Boolean);
  for (const c of candidates) {
    if (existsSync(c)) return c;
  }
  return exe;
}

const cargo = findCargo();
const cargoDir = dirname(cargo);
const env = {
  ...process.env,
  PATH: [cargoDir, process.env.PATH ?? ''].filter(Boolean).join(delimiter),
};
// 同时构建两个 bin：主程序 zcode-pet（GUI 桌宠）+ zcode-pet-hook（极小 hook 入口）。
// 为什么 hook 不直接走 `zcode-pet.exe hook` 子命令：主程序链接了 egui/托盘/SQLite 等一大套
// DLL，单次进程启动 ~80ms；hook 挡在每次工具调用前必须 ≤5ms，独立小 exe 实测 ~4ms（自）。
const args = ['build', '--release', '-p', 'zcode-pet', '-p', 'zcode-pet-hook', ...process.argv.slice(2)];
console.log(`[build:rust] ${cargo} ${args.join(' ')}（cwd=${RUST_DIR}）`);
const r = spawnSync(cargo, args, { cwd: RUST_DIR, stdio: 'inherit', env });
if (r.error) {
  console.error(`[build:rust] 启动 cargo 失败：${r.error.message}`);
  console.error('[build:rust] 请安装 Rust 工具链（https://rustup.rs），并确保 cargo 在 PATH。');
  process.exit(1);
}
if (r.status !== 0) process.exit(r.status ?? 1);
