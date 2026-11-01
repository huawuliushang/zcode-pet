/**
 * 配置层契约测试：JSONC 解析、字段校验、合并语义（整段替换/非法回落）、
 * 以及最关键的一条——**内置默认配置文件永远完整合法**（它是唯一的默认值来源，
 * 坏了所有用户层都补不回来；这条测试把「改坏默认文件」挡在提交前）。
 */
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import assert from 'node:assert/strict';

import {
  assertCompleteConfig,
  buildUserConfig,
  configFieldValid,
  mergeConfig,
  parseJsoncText,
  type PetConfig,
} from './config.ts';

/** 仓库里的内置默认文件（src/shared → 上溯两级到仓库根）。 */
const DEFAULT_FILE = join(dirname(fileURLToPath(import.meta.url)), '..', '..', 'assets', 'config.default.jsonc');

/** 读内置默认并断言完整合法——多数用例以它为合并基座。 */
function loadDefaults(): PetConfig {
  const raw = parseJsoncText(readFileSync(DEFAULT_FILE, 'utf8'));
  assertCompleteConfig(raw);
  return raw;
}

// ---------- JSONC 解析 ----------

test('stripJsonc 剥行注释与块注释，保留字符串里的斜杠', () => {
  const src = `{
  // 行注释
  "a": "http://x", /* 块
  注释 */
  "b": "// 不是注释"
}`;
  assert.deepEqual(parseJsoncText(src), { a: 'http://x', b: '// 不是注释' });
});

test('stripJsonc 字符串里的转义引号不提前闭合', () => {
  const src = `{"a": "he said \\"hi // there\\"", "b": 1}`;
  assert.deepEqual(parseJsoncText(src), { a: 'he said "hi // there"', b: 1 });
});

test('parseJsoncText 顶层非对象抛错', () => {
  assert.throws(() => parseJsoncText('[1, 2]'));
  assert.throws(() => parseJsoncText('42'));
});

// ---------- 内置默认（唯一默认值来源，必须永远合法） ----------

test('内置默认配置完整且合法（所有段齐全、通过逐段校验）', () => {
  const cfg = loadDefaults();
  // 抽查几个与旧硬编码对齐的锚点：这些值来自 M1 手感调优，被无意改掉应亮红灯
  assert.equal(cfg.pet.scale, 100);
  assert.equal(cfg.physics.gravity, 1400);
  assert.equal(cfg.animationWeights.idle, 62);
  assert.equal(cfg.animations.events.result, 'look');
  assert.equal(cfg.workStatusTexts.done[0], '搞定！');
  assert.equal(cfg.assetPack, ''); // 5.4：默认不启用套件（散装目录仍生效）
});

// ---------- 合并语义 ----------

test('用户层没写的字段静默取默认', () => {
  const base = loadDefaults();
  const out = mergeConfig(base, { zcodeExe: 'D:/ZCode.exe' });
  assert.equal(out.zcodeExe, 'D:/ZCode.exe');
  assert.equal(out.pet.scale, base.pet.scale);
  assert.equal(out.animations.idle, base.animations.idle);
});

test('对象字段整段替换，缺的子键不从默认补回', () => {
  const base = loadDefaults();
  // 只写 scale 不写 position/persistPosition → 整段用自己的，但该段本身必须完整才合法
  const out = mergeConfig(base, {
    pet: { scale: 80, position: { corner: 'top-left', marginX: 10, marginY: 10 }, persistPosition: false },
  });
  assert.equal(out.pet.scale, 80);
  assert.equal(out.pet.position.corner, 'top-left');
  assert.equal(out.pet.persistPosition, false);
  // 残缺段（缺 persistPosition）→ 非法 → 整段回落默认 + 告警；
  // scale 超出 [25, 400] 同样整段非法（75 的合法值也不带过去）
  const warned: string[] = [];
  const out2 = mergeConfig(base, { pet: { scale: 80, position: base.pet.position } }, (m) => warned.push(m));
  assert.equal(out2.pet.scale, base.pet.scale);
  const out3 = mergeConfig(base, {
    pet: { scale: 9999, position: base.pet.position, persistPosition: true },
  });
  assert.equal(out3.pet.scale, base.pet.scale);
  assert.equal(warned.length, 1);
});

test('显式写了但非法 → 告警 + 回落默认', () => {
  const base = loadDefaults();
  const warned: string[] = [];
  const out = mergeConfig(
    base,
    {
      physics: { gravity: -1, restitution: 0.78, groundFriction: 2.5, ceilingBounce: true, throwPower: 1 },
      animationWeights: { idle: 62, turn: -5, move: 8 },
      zcodeExe: 123,
    },
    (m) => warned.push(m),
  );
  assert.equal(out.physics.gravity, base.physics.gravity);
  assert.equal(out.animationWeights.turn, base.animationWeights.turn);
  assert.equal(out.zcodeExe, '');
  assert.equal(warned.length, 3);
});

test('用户层整体不是对象 → 原样返回默认', () => {
  const base = loadDefaults();
  assert.equal(mergeConfig(base, null), base);
  assert.equal(mergeConfig(base, 'nonsense'), base);
});

test('events 缺一档即整段非法（静默坏一个工作状态不行）', () => {
  const base = loadDefaults();
  const broken = { ...base.animations, events: { ...base.animations.events } } as Record<string, unknown>;
  const events = broken.events as Record<string, unknown>;
  delete events.waiting;
  assert.equal(configFieldValid('animations', broken), false);
  const out = mergeConfig(base, { animations: broken });
  assert.equal(out.animations.events.waiting, 'waiting');
});

test('assetPack：顶层字符串，没写取默认空串，非字符串告警回落（5.4）', () => {
  const base = loadDefaults();
  const out = mergeConfig(base, { assetPack: 'demo' });
  assert.equal(out.assetPack, 'demo');
  const warned: string[] = [];
  const out2 = mergeConfig(base, { assetPack: 3 }, (m) => warned.push(m));
  assert.equal(out2.assetPack, '');
  assert.equal(warned.length, 1);
});

test('tokenSpeed 段：默认开，整段替换，非法回落', () => {
  const base = loadDefaults();
  assert.equal(base.tokenSpeed.enabled, true); // 默认开：这是功能主开关
  const out = mergeConfig(base, { tokenSpeed: { enabled: false } });
  assert.equal(out.tokenSpeed.enabled, false);
  const warned: string[] = [];
  const out2 = mergeConfig(base, { tokenSpeed: { enabled: 'yes' } }, (m) => warned.push(m));
  assert.equal(out2.tokenSpeed.enabled, true);
  assert.equal(warned.length, 1);
  assert.equal(configFieldValid('tokenSpeed', { enabled: false }), true);
  assert.equal(configFieldValid('tokenSpeed', { enabled: 1 }), false);
  assert.equal(configFieldValid('tokenSpeed', null), false);
});

// ---------- 设置页保存（白名单重建 + 透传保留） ----------

test('buildUserConfig：管理字段来自提交，animations 从磁盘透传', () => {
  const base = loadDefaults();
  const existing = { animations: { ...base.animations, idle: 'sleep-loop' } };
  const out = buildUserConfig(
    {
      pet: { scale: 80, position: base.pet.position, persistPosition: true },
      zcodeExe: '',
    },
    existing,
  );
  assert.ok(out);
  assert.equal((out.pet as { scale: number }).scale, 80);
  // 设置页不编辑的动画池：磁盘写了什么就带什么（用户手改不被保存抹掉）
  assert.equal((out.animations as Record<string, unknown>).idle, 'sleep-loop');
});

test('buildUserConfig：任一管理字段非法 → 整包拒绝（不落半份配置）', () => {
  const base = loadDefaults();
  assert.equal(
    buildUserConfig({ pet: { scale: 9999, position: base.pet.position, persistPosition: true } }, undefined),
    null,
  );
  assert.equal(buildUserConfig({ physics: { gravity: '很大' } }, undefined), null);
  assert.equal(buildUserConfig('nonsense', undefined), null);
});
