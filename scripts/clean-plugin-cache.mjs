#!/usr/bin/env node
/**
 * 手动清扫 ZCode 插件缓存里的 zcode-pet 旧版本副本。
 *
 * 背景：ZCode 市场安装是按版本各缓存一份
 * （`~/.zcode/cli/plugins/cache/<marketplace>/zcode-pet/<版本>/`）且**从不删除**，
 * 每份自带主程序 + 随包素材（现在约 35MB；旧 Electron 版约 380MB）。Rust 桌宠主程序
 * 启动时会自动清比自己旧的副本（rust/crates/pet/src/services/plugin_cache.rs），本脚本
 * 是它的人工兜底：桌宠跑在源码目录时、或者卸载插件后想收回磁盘时用它。
 *
 * 用法：
 *   npm run clean:cache              各 marketplace 里只保留最新版本，删更旧的
 *   npm run clean:cache -- --all     连最新版一起删（卸载插件后彻底清场）
 *   npm run clean:cache -- --dry-run 只打印要删什么，不动磁盘
 *
 * 安全边界：
 *   - 只碰每个 marketplace 下名为 zcode-pet 的这一层，别的插件的缓存（官方市场等）
 *     绝不看第二眼；
 *   - 只删版本形态的目录名（与 rust/crates/core/src/plugin_cache.rs 同一套 semver 口径）；
 *   - 删之前探一下本机桌宠端口，桌宠在跑就提示——虽然正在运行的副本通常因为
 *     文件占用删不干净，但**素材是可以被删掉的**（webm 是按需读取的），删到
 *     正在跑的那份会让动画中途 404。
 */
import { readdirSync, rmdirSync, statSync, unlinkSync, existsSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { request } from 'node:http';

/** 宽松 semver：`x.y.z[-pre]`；非法名返回 null（与 core::plugin_cache 同口径）。 */
const parseVersion = (name) => {
  const m = /^(\d+)\.(\d+)\.(\d+)(?:-(.+))?$/u.exec(name);
  if (!m) return null;
  if (m[4] === '') return null;
  return { major: Number(m[1]), minor: Number(m[2]), patch: Number(m[3]), pre: m[4] ? m[4].split('.') : [] };
};
const compareVersions = (a, b) => {
  const pa = parseVersion(a);
  const pb = parseVersion(b);
  if (pa && !pb) return -1;
  if (!pa && pb) return 1;
  if (!pa && !pb) return 0;
  for (const k of ['major', 'minor', 'patch']) {
    if (pa[k] !== pb[k]) return pa[k] < pb[k] ? -1 : 1;
  }
  if (!pa.pre.length || !pb.pre.length) return pb.pre.length - pa.pre.length; // 正式版 > 预发布
  const kind = (x) => (/^\d+$/u.test(x) ? 0 : 1);
  const n = Math.min(pa.pre.length, pb.pre.length);
  for (let i = 0; i < n; i += 1) {
    const x = pa.pre[i];
    const y = pb.pre[i];
    if (x === y) continue;
    if (kind(x) !== kind(y)) return kind(x) - kind(y);
    if (kind(x) === 0) return Number(x) - Number(y);
    return x < y ? -1 : 1;
  }
  return pa.pre.length - pb.pre.length;
};
const pickStaleVersionDirs = (names, own) => {
  if (!parseVersion(own)) return [];
  return names.filter((n) => parseVersion(n) && compareVersions(n, own) < 0).sort(compareVersions);
};

const CACHE_ROOT = join(homedir(), '.zcode', 'cli', 'plugins', 'cache');
const dryRun = process.argv.includes('--dry-run');
const removeAll = process.argv.includes('--all');
const mb = (bytes) => `${(bytes / 1024 / 1024).toFixed(1)} MB`;

const dirSize = (dir) => {
  let total = 0;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    total += entry.isDirectory() ? dirSize(path) : statSync(path).size;
  }
  return total;
};

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * 后序遍历删整棵目录树，不用 rmSync。
 * 本机真机踩坑（Windows + 中文用户名）：rmSync 对 `C:\Users\<非 ASCII 用户名>\...`
 * 这类路径会静默假成功（不抛错、什么都不删），而 unlinkSync/rmdirSync 等
 * 原语全部正常——与 src/main/remove-tree.ts 的头注释是同一次事故，两边口径一致。
 */
const removeTreeSync = async (target, maxRetries = 3, retryDelayMs = 200) => {
  const tryOnce = async (op) => {
    for (let attempt = 0; ; attempt += 1) {
      try {
        op();
        return;
      } catch (err) {
        if (err?.code === 'ENOENT') return;
        if (attempt >= maxRetries) throw err;
        await sleep(retryDelayMs);
      }
    }
  };
  let entries;
  try {
    entries = readdirSync(target, { withFileTypes: true });
  } catch (err) {
    if (err?.code === 'ENOENT') return;
    throw err;
  }
  for (const entry of entries) {
    const child = join(target, entry.name);
    if (entry.isDirectory()) await removeTreeSync(child, maxRetries, retryDelayMs);
    else await tryOnce(() => unlinkSync(child));
  }
  await tryOnce(() => rmdirSync(target));
};

/** 桌宠事件桥是否在线（GET /state，800ms 内应答算在跑）。探不动就当没在跑。 */
const petAlive = () =>
  new Promise((resolve) => {
    try {
      const req = request({ host: '127.0.0.1', port: 7411, path: '/state', method: 'GET', timeout: 800 }, (res) => {
        res.resume();
        resolve(res.statusCode === 200);
      });
      req.on('error', () => resolve(false));
      req.on('timeout', () => {
        req.destroy();
        resolve(false);
      });
      req.end();
    } catch {
      resolve(false);
    }
  });

const main = async () => {
  let marketplaces;
  try {
    marketplaces = readdirSync(CACHE_ROOT, { withFileTypes: true }).filter((e) => e.isDirectory());
  } catch (err) {
    console.error(`[clean-cache] 读不到插件缓存目录 ${CACHE_ROOT}：${err.message}`);
    process.exit(1);
  }

  // 汇总每个 marketplace 下 zcode-pet 的版本目录
  const groups = [];
  for (const market of marketplaces) {
    const pluginDir = join(CACHE_ROOT, market.name, 'zcode-pet');
    let entries;
    try {
      entries = readdirSync(pluginDir, { withFileTypes: true });
    } catch {
      continue; // 这个 marketplace 下没装过 zcode-pet
    }
    const versions = entries.filter((e) => e.isDirectory() && parseVersion(e.name) !== null).map((e) => e.name);
    if (versions.length === 0) continue;
    // 排序/挑选复用 shared 的 compareVersions（localeCompare 处理不了 0.2.3-alpha < 0.2.3）
    const sorted = [...versions].sort(compareVersions);
    const keep = removeAll ? null : sorted[sorted.length - 1];
    const stale = keep === null ? sorted : pickStaleVersionDirs(versions, keep);
    if (stale.length > 0) groups.push({ market: market.name, pluginDir, stale });
  }

  if (groups.length === 0) {
    console.log('[clean-cache] 没有需要清理的旧版本缓存。');
    return;
  }

  if (await petAlive()) {
    console.warn('[clean-cache] 检测到桌宠正在运行。');
    console.warn('           正在运行的副本若在待删目录里，素材被删后动画会 404；');
    console.warn('           建议先从托盘退出桌宠再跑一次。继续执行，5 秒后开始……');
    await new Promise((resolve) => setTimeout(resolve, 5000));
  }

  let freed = 0;
  let failed = 0;
  for (const { market, pluginDir, stale } of groups) {
    for (const name of stale) {
      const target = join(pluginDir, name);
      let size = 0;
      try {
        size = dirSize(target);
      } catch {
        /* 量不出大小就按 0 报 */
      }
      console.log(`[clean-cache] ${dryRun ? '将删除' : '删除'} ${market}/${name}（${mb(size)}）`);
      if (dryRun) {
        freed += size;
        continue;
      }
      try {
        await removeTreeSync(target);
        if (existsSync(target)) {
          failed += 1;
          console.warn(`[clean-cache] 删除未生效（rm 静默失败，可能有文件被占用）：${target}`);
          continue;
        }
        freed += size;
      } catch (err) {
        failed += 1;
        console.warn(`[clean-cache] 删除失败（可能有文件被占用）：${target} —— ${err.message}`);
      }
    }
  }

  console.log(
    `[clean-cache] ${dryRun ? '（dry-run）将释放' : '已释放'} ${mb(freed)}` +
      (failed > 0 ? `，${failed} 个目录删除失败` : ''),
  );
};

main();
