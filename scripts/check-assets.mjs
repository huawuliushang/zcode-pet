#!/usr/bin/env node
/**
 * 素材校验：确认**被引用的每一个动画名**都有对应的 webm 文件。
 *
 * 为什么需要：动画名是**字符串**，写错一个字的症状是"点下去没反应"，
 * 编译期和类型检查都抓不到。这里做一次静态核对，把这类问题挡在提交前。
 *
 * 动画名的出处（M2 配置化后）：
 *   - assets/config.default.jsonc 的 animations 段（idle/turn/drag/moveLeft/moveRight/
 *     三个池/events 映射）——用 shared/config.ts 的 JSONC 解析器真解析，
 *     不搞正则全文扫字符串（那会把注释、文案里的字也扫进来）；
 *   - 渲染层 play('xxx') 字面量（/pet 点播动作的硬编码回落）；
 *   - shared/actions.ts 的点播目录（anim: 'xxx'）。
 *
 * 必须用 --experimental-strip-types 跑（要 import TS 的解析器），
 * 见 package.json 的 check:assets。
 */
import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import { parseJsoncText } from '../src/shared/config.ts';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
const WEBM_DIR = join(ROOT, 'assets', 'webm');

/** 存在的动画名集合（不含扩展名）。目录不存在（克隆后未跑转码脚本）按空集处理。 */
const webmFiles = existsSync(WEBM_DIR) ? readdirSync(WEBM_DIR).filter((f) => f.endsWith('.webm')) : [];
const available = new Set(webmFiles.map((f) => f.slice(0, -'.webm'.length)));

const referenced = new Set();

// ---------- 默认配置的 animations 段（真解析，别正则扫） ----------
const configPath = join(ROOT, 'assets', 'config.default.jsonc');
const config = parseJsoncText(readFileSync(configPath, 'utf8'));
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
const events = anims.events;
if (events && typeof events === 'object') {
  for (const name of Object.values(events)) {
    if (typeof name === 'string' && name) referenced.add(name);
  }
}

// ---------- 渲染层的 play('xxx') 字面量 ----------
for (const file of [join(ROOT, 'src', 'renderer', 'pet.ts'), join(ROOT, 'src', 'renderer', 'renderer.ts')]) {
  if (!existsSync(file)) continue;
  const text = readFileSync(file, 'utf8');
  for (const m of text.matchAll(/play\(\s*'([^']+)'/g)) referenced.add(m[1]);
}

// ---------- 「换个动作」目录（shared/actions.ts）：anim: 'xxx' 字段就是动画名。 ----------
const actionsText = readFileSync(join(ROOT, 'src', 'shared', 'actions.ts'), 'utf8');
for (const m of actionsText.matchAll(/anim:\s*'([^']+)'/g)) referenced.add(m[1]);

const missing = [...referenced].filter((n) => !available.has(n)).sort();

// 素材目录为空/不存在视为「未生成或已被清除」（正常形态——素材随私库入库，
// 转公开清素材后的克隆就是这样），不算错误：降级为提示 + 退出 0，让 CI 和
// 无素材克隆的 verify 能走通。部分缺失才说明真有问题（如转码不完整）。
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
