#!/usr/bin/env node
/**
 * 素材校验：确认**被引用的每一个动画名**都有对应的 assets/webm/<名>.webm。
 *
 * 为什么需要：动画名是字符串，写错一个字的症状是「点下去没反应」，编译期和类型
 * 检查都抓不到。这里在 verify 里做一次静态核对。
 *
 * 动画名的出处：
 *   - assets/config.default.jsonc 的 animations 段（idle/turn/drag/moveLeft/moveRight/
 *     三个池/events 映射）——JSONC 去注释后 JSON.parse 真解析，不靠正则扫文案；
 *   - rust/crates/core/src/actions.rs：`MENU_ACTIONS` 点播目录（`anim: "xxx"`）与
 *     `functional_anim_label` 的功能位动画名（`"xxx" =>`）。
 *
 * 素材目录为空（克隆后未跑转码脚本）按降级处理：提示 + 退出 0；部分缺失才报错退出 1。
 */
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
const WEBM_DIR = join(ROOT, 'assets', 'webm');

/** 极简 JSONC 去注释（字符串内的 // 与 /* 不动），保留原字符位置外的所有 token。 */
function stripJsonc(src) {
  let out = '';
  let i = 0;
  while (i < src.length) {
    const c = src[i];
    if (c === '"') {
      out += c;
      i += 1;
      while (i < src.length) {
        const ch = src[i];
        out += ch;
        i += 1;
        if (ch === '\\') {
          if (i < src.length) {
            out += src[i];
            i += 1;
          }
          continue;
        }
        if (ch === '"') break;
      }
      continue;
    }
    if (c === '/' && src[i + 1] === '/') {
      i += 2;
      while (i < src.length && src[i] !== '\n') i += 1;
      continue;
    }
    if (c === '/' && src[i + 1] === '*') {
      i += 2;
      while (i < src.length && !(src[i] === '*' && src[i + 1] === '/')) i += 1;
      i += 2;
      continue;
    }
    out += c;
    i += 1;
  }
  return out;
}

const webmFiles = existsSync(WEBM_DIR) ? readdirSync(WEBM_DIR).filter((f) => f.endsWith('.webm')) : [];
const available = new Set(webmFiles.map((f) => f.slice(0, -'.webm'.length)));
const referenced = new Set();

// ---------- 默认配置的 animations 段 ----------
const configPath = join(ROOT, 'assets', 'config.default.jsonc');
let config;
try {
  config = JSON.parse(stripJsonc(readFileSync(configPath, 'utf8')));
} catch (e) {
  console.error(`[check-assets] 解析 ${configPath} 失败：${e.message}`);
  process.exit(1);
}
const anims = config.animations;
if (!anims || typeof anims !== 'object') {
  console.error('[check-assets] 默认配置缺 animations 段');
  process.exit(1);
}
for (const key of ['idle', 'turn', 'drag', 'moveLeft', 'moveRight']) {
  const name = anims[key];
  if (typeof name === 'string' && name) referenced.add(name);
}
for (const key of ['clickResponses', 'randomActions', 'noMirror']) {
  const pool = anims[key];
  if (Array.isArray(pool)) {
    for (const n of pool) if (typeof n === 'string' && n) referenced.add(n);
  }
}
if (anims.events && typeof anims.events === 'object') {
  for (const name of Object.values(anims.events)) {
    if (typeof name === 'string' && name) referenced.add(name);
  }
}

// ---------- Rust 侧点播目录 + 功能位动画名 ----------
const actionsPath = join(ROOT, 'rust', 'crates', 'core', 'src', 'actions.rs');
const actionsText = readFileSync(actionsPath, 'utf8');
for (const m of actionsText.matchAll(/anim:\s*"([a-z0-9-]+)"/gu)) referenced.add(m[1]);
for (const m of actionsText.matchAll(/"([a-z0-9-]+)"\s*=>/gu)) referenced.add(m[1]);

const missing = [...referenced].filter((n) => !available.has(n)).sort();

if (available.size === 0) {
  console.warn(
    `[check-assets] 降级：assets/webm 为空——共 ${referenced.size} 个引用待补。` +
      '跑 `npm run port:glm -- <素材上游 发行包路径>` 转码，或放自制 webm（见 README）。',
  );
  process.exit(0);
}
if (missing.length > 0) {
  console.error('[check-assets] 引用了不存在的动画：');
  for (const n of missing) console.error(`  - ${n}`);
  console.error('\n把对应的 webm 放进 assets/webm/，或改掉引用。');
  process.exit(1);
}
console.log(`[check-assets] OK —— ${referenced.size} 个引用全部有对应素材（共 ${available.size} 个可用动画）`);
