#!/usr/bin/env node
/**
 * 把 zcode-pet 的 hooks 装进 ZCode 用户配置（~/.zcode/cli/config.json）。
 *
 * 为什么还保留这条路：本地开发时改一行 hook 就要重新打包 380MB 的插件太麻烦；
 * 配置文件的 hooks 段是 ZCode 文档里支持的正式入口，改完下次会话即生效。
 * 面向用户安装请优先用 `npm run build:plugin` + 本地插件市场（见 README）。
 * 注意：两种方式不要同时装，否则同一事件会被上报两次——所以检测到市场里已装
 * zcode-pet 时本脚本直接拒绝安装，确实要临时双装请显式加 --force。
 *
 * 安全措施（这个脚本会改用户的全局配置，必须小心）：
 *   - 写之前先备份成 config.json.zcode-pet.bak（覆盖上一次的备份）
 *   - 只动 hooks 段里**自己写的条目**（按 args 里是否含 zcode-pet 识别），
 *     别人的 hook 原样保留
 *   - 写之前把 hooks.enabled 置 true（配置文件的 hook 默认是关的，不置 true 整段不执行）
 *   - 写完立刻读回来重新 parse 一次，parse 失败就回滚
 *
 * 用法：
 *   node scripts/install-plugin.mjs            安装
 *   node scripts/install-plugin.mjs --dry-run  只打印将要写入的内容
 *   node scripts/install-plugin.mjs --uninstall 移除本项目的 hooks
 */
import { existsSync, readFileSync, writeFileSync, copyFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
const CONFIG_PATH = join(homedir(), '.zcode', 'cli', 'config.json');
/**
 * Phase 5（RUST-REWRITE.md）：hook 是独立的极小 exe（`zcode-pet-hook.exe`，~4ms/次）——
 * 主 exe 链接 egui/托盘/SQLite 后仅进程初始化就 ~80ms，不能走 hook 热路径。
 * 全局 hooks 直指构建产物 `rust/target/release/zcode-pet-hook.exe`；`npm run build:rust`
 * 重新构建后无需再拷。
 */
const HOOK_EXE = resolve(ROOT, 'rust', 'target', 'release', 'zcode-pet-hook.exe');

const dryRun = process.argv.includes('--dry-run');
const uninstall = process.argv.includes('--uninstall');
const force = process.argv.includes('--force');

/** 市场安装记录：ZCode 把已装插件写在这里。 */
const INSTALLED_PLUGINS = join(homedir(), '.zcode', 'cli', 'plugins', 'installed_plugins.json');

/** 市场里已经装了 zcode-pet 吗（任意 marketplace）？读不到/坏 JSON 都当没装。 */
const findInstalledPet = () => {
  if (!existsSync(INSTALLED_PLUGINS)) return null;
  try {
    const data = JSON.parse(readFileSync(INSTALLED_PLUGINS, 'utf8'));
    const plugins = Array.isArray(data?.plugins) ? data.plugins : [];
    return plugins.find((p) => p?.name === 'zcode-pet' || String(p?.id ?? '').startsWith('zcode-pet@')) ?? null;
  } catch {
    return null;
  }
};

/** ZCode 支持的七个事件（与本项目 hooks.json 严格一致）。 */
const EVENTS = [
  'SessionStart',
  'UserPromptSubmit',
  'PreToolUse',
  'PermissionRequest',
  'PostToolUse',
  'PostToolUseFailure',
  'Stop',
];

/** 本项目的 hook 条目。hook 小 exe 直调，不经过 cmd.exe / Node。 */
const ourHook = () => ({
  type: 'process',
  command: HOOK_EXE,
  args: [],
  timeoutMs: 2500,
});

/** 判断一条 hook 是不是我们写的。旧条目（args 里的 notify.mjs / 独立 hook exe）与新条目（主 exe + hook）都要认。 */
const isOurs = (h) => {
  if (!h || typeof h !== 'object') return false;
  const args = Array.isArray(h.args) ? h.args : [];
  const command = typeof h.command === 'string' ? h.command : '';
  return args.some((a) => typeof a === 'string' && a.includes('zcode-pet')) || command.includes('zcode-pet');
};

const main = () => {
  if (!existsSync(CONFIG_PATH)) {
    console.error(`[install] 找不到 ZCode 配置：${CONFIG_PATH}`);
    console.error('先启动一次 ZCode 客户端让它生成配置，再回来跑这个脚本。');
    process.exit(1);
  }

  // hook exe 还没构建就直说，别把一个指到不存在文件的 hooks 段写进全局配置
  if (!uninstall && !existsSync(HOOK_EXE)) {
    console.error(`[install] 找不到 hook 入口：${HOOK_EXE}`);
    console.error('[install] 先运行 npm run build:rust（需要 Rust 工具链，见 rust/ 目录）。');
    process.exit(1);
  }

  // 已装插件时拒绝再写全局 hooks：两套同时生效会让每个事件上报两次。
  if (!uninstall && !force) {
    const installed = findInstalledPet();
    if (installed) {
      console.error(`[install] 检测到市场里已安装 ${installed.id ?? 'zcode-pet'}。`);
      console.error(`[install] 位置：${installed.installPath ?? '(未知)'}`);
      console.error('[install] 插件 hooks 与全局 hooks 同时生效会让每个事件上报两次；');
      console.error('          保留插件 hooks 就不要装全局 hooks。确实要临时双装请加 --force。');
      process.exit(1);
    }
  }

  const raw = readFileSync(CONFIG_PATH, 'utf8');
  let config;
  try {
    config = JSON.parse(raw);
  } catch (e) {
    console.error(`[install] 配置文件不是合法 JSON，不敢动它：${e.message}`);
    process.exit(1);
  }

  const hooks = config.hooks && typeof config.hooks === 'object' ? config.hooks : {};
  const events = hooks.events && typeof hooks.events === 'object' ? hooks.events : {};

  for (const name of EVENTS) {
    const groups = Array.isArray(events[name]) ? events[name] : [];
    // 先剔掉我们之前写过的条目（幂等）
    const cleaned = groups
      .map((g) => {
        const inner = Array.isArray(g?.hooks) ? g.hooks.filter((h) => !isOurs(h)) : [];
        return { ...g, hooks: inner };
      })
      .filter((g) => Array.isArray(g.hooks) && g.hooks.length > 0);

    if (uninstall) {
      if (cleaned.length > 0) events[name] = cleaned;
      else delete events[name];
    } else {
      events[name] = [...cleaned, { hooks: [ourHook()] }];
    }
  }

  if (uninstall) {
    // 只剩空对象就把整个 hooks 段收掉，恢复成没装过的样子
    if (Object.keys(events).length === 0) delete hooks.events;
    else hooks.events = events;
    if (Object.keys(hooks).length === 0) delete config.hooks;
    else config.hooks = hooks;
  } else {
    hooks.enabled = true;
    hooks.events = events;
    config.hooks = hooks;
  }

  const next = JSON.stringify(config, null, 2);

  if (dryRun) {
    console.log('[install] --dry-run，将写入：');
    console.log(next);
    return;
  }

  // 备份 → 写 → 读回校验（失败回滚）
  copyFileSync(CONFIG_PATH, `${CONFIG_PATH}.zcode-pet.bak`);
  writeFileSync(CONFIG_PATH, next, 'utf8');
  try {
    JSON.parse(readFileSync(CONFIG_PATH, 'utf8'));
  } catch (e) {
    copyFileSync(`${CONFIG_PATH}.zcode-pet.bak`, CONFIG_PATH);
    console.error(`[install] 写回后校验失败，已回滚：${e.message}`);
    process.exit(1);
  }

  if (uninstall) {
    console.log('[install] 已移除 zcode-pet 的 hooks。');
    console.log('（备份留在 ' + CONFIG_PATH + '.zcode-pet.bak）');
  } else {
    console.log('[install] 已装好。ZCode 下次启动时会调用：');
    console.log(`           ${HOOK_EXE}`);
    console.log('（备份留在 ' + CONFIG_PATH + '.zcode-pet.bak）');
    console.log('[install] 桌宠没开也不影响 ZCode —— 连不上时 hook 直接静默退出。');
  }
};

main();
