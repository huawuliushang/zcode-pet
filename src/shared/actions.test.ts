/**
 * 点播目录的契约测试：钉住「菜单里每个动作都有素材、名字都不重复」这两条——
 * 目录是手工清单，写错动画名的症状是"点了没反应"，编译期抓不到（与 check-assets 同理，
 * 但这里还能查 label 的重复/空白，check-assets 只对素材存在性负责）。
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import { FUNCTIONAL_ANIM_LABELS, MENU_ACTIONS, mergeMenuActions, type MenuAction } from './actions.ts';
import { parseJsoncText } from './config.ts';

const webmDir = join(dirname(fileURLToPath(import.meta.url)), '..', '..', 'assets', 'webm');
// 素材已随私库入库；这里仍为「素材被清除/未生成」的形态兜底（如转公开清素材后的
// 克隆）——目录不存在按空集处理并跳过素材存在性用例（与 check-assets 降级同口径）；
// label/合并逻辑等纯代码契约照常校验。
const available = new Set(
  (existsSync(webmDir) ? readdirSync(webmDir) : []).filter((f) => f.endsWith('.webm')).map((f) => f.slice(0, -5)),
);
const noAssets = available.size === 0 && '素材未生成（克隆后先跑 npm run port:glm，见 README）';

test('点播目录足够丰富（≥12 个，选起来有得挑）', () => {
  assert.ok(MENU_ACTIONS.length >= 12, `目录只有 ${MENU_ACTIONS.length} 个动作`);
});

test('每个动作都有素材、动画名不重复', { skip: noAssets }, () => {
  const anims = MENU_ACTIONS.map((a) => a.anim);
  assert.equal(new Set(anims).size, anims.length, '动画名有重复');
  for (const a of MENU_ACTIONS) {
    assert.ok(available.has(a.anim), `素材缺失：${a.anim}.webm`);
  }
});

test('每个动作的中文名非空且不重复', () => {
  const labels = MENU_ACTIONS.map((a) => a.label);
  assert.equal(new Set(labels).size, labels.length, '中文名有重复');
  for (const l of labels) {
    assert.ok(l.trim().length > 0, '存在空白 label');
  }
});

test('资产目录本身存在（防呆：测试跑在错误的工作目录也不误报）', { skip: noAssets }, () => {
  assert.ok(existsSync(webmDir), `找不到素材目录 ${webmDir}`);
});

// ---------- 用户素材并入目录（5.4） ----------

test('mergeMenuActions：同名复用内置条目、新名按序追加、基座不被改动', () => {
  const base: readonly MenuAction[] = [
    { anim: 'wave', label: '挥手' },
    { anim: 'jump', label: '蹦一下' },
  ];
  // 排序断言只用 ASCII 名（localeCompare 的中文序随系统 locale 漂，钉不稳）
  const merged = mergeMenuActions(base, ['wave', 'b', 'a', '']);
  assert.deepEqual(
    merged.map((a) => a.anim),
    ['wave', 'jump', 'a', 'b'],
  );
  // 与内置同名的用户动画不新加条目（文件解析层已按「用户优先」处理），中文名不丢
  assert.equal(merged[0].label, '挥手');
  // 新动作以动画名（=文件名）当 label，用户点播的气泡报名用它
  assert.equal(merged[2].label, 'a');
  // 基座是模块级只读常量，合并绝不能原地改
  assert.equal(base.length, 2);
});

test('mergeMenuActions：空列表返回与基座同内容的副本', () => {
  const merged = mergeMenuActions(MENU_ACTIONS, []);
  assert.equal(merged.length, MENU_ACTIONS.length);
  assert.deepEqual(merged, [...MENU_ACTIONS]);
  assert.notEqual(merged, MENU_ACTIONS); // 是副本，不是同一引用（消费端可安全持有）
});

test('默认配置引用的每个动画都有中文名（清单不出裸英文卡）', () => {
  // label 覆盖 = 点播目录 ∪ 功能位表（与 main/index.ts 的 MENU_LABELS 同两张源）。
  // 新增配置引用的动画时必须给其中一张表补中文名，否则设置页清单出现纯文件名卡
  // （2026-10-27 用户点名过 idle/working/waiting/fail/throw-loop/move-* 这七个）。
  const labels = new Set<string>([...MENU_ACTIONS.map((a) => a.anim), ...Object.keys(FUNCTIONAL_ANIM_LABELS)]);
  const raw = parseJsoncText(
    readFileSync(join(dirname(fileURLToPath(import.meta.url)), '..', '..', 'assets', 'config.default.jsonc'), 'utf8'),
  ) as {
    animations: Record<string, unknown>;
  };
  const anims = raw.animations;
  const referenced = new Set<string>();
  for (const key of ['idle', 'turn', 'drag', 'moveLeft', 'moveRight'] as const) {
    referenced.add(anims[key] as string);
  }
  for (const key of ['clickResponses', 'randomActions', 'noMirror'] as const) {
    for (const n of anims[key] as string[]) referenced.add(n);
  }
  for (const n of Object.values(anims.events as Record<string, string>)) referenced.add(n);
  const unlabeled = [...referenced].filter((n) => !labels.has(n));
  assert.deepEqual(unlabeled, [], `这些动画缺中文名：${unlabeled.join(', ')}`);
});
