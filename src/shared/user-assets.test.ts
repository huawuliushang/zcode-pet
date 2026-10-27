/**
 * 用户素材层纯逻辑的契约测试：钉住「文件名 ⇄ 动画名」与套件目录名约定。
 * 这些规则是主进程扫描与 pet:// 解析链的地基，写错的症状是"丢进去的素材不生效"，
 * 编译期抓不到，只能靠测试钉死。
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  buildAssetItems,
  isAssetAnimName,
  packDirName,
  packNameFromDir,
  referencedAnimNames,
  webmStems,
} from './user-assets.ts';

test('webmStems：只留 webm、去扩展名（大小写不限）、去空名与重复、排序', () => {
  // 顺序断言只用纯 ASCII 输入：localeCompare 的中文序随系统 locale 漂
  // （本机 zh-CN 把 CJK 排在拉丁前），混排顺序钉不稳
  assert.deepEqual(webmStems(['b.webm', 'a.webm', 'a.webm', 'c.txt', 'd', '.webm']), ['a', 'b']);
  // 中文文件名合法（dsh 的 pet pack 就是中文名素材），单独验过滤与在场
  assert.deepEqual(webmStems(['打滚.webm', 'e.txt']), ['打滚']);
  assert.deepEqual(webmStems([]), []);
});

test('packDirName：套件名 → 目录名；穿越/盘符/隐藏名一律拒绝', () => {
  assert.equal(packDirName('pig'), 'pig-animation');
  assert.equal(packDirName('  拼接  '), '拼接-animation'); // 首尾空白容忍
  assert.equal(packDirName(''), null);
  assert.equal(packDirName('   '), null);
  assert.equal(packDirName('..'), null); // 不以点开头：挡 `..` 与隐藏目录
  assert.equal(packDirName('../x'), null);
  assert.equal(packDirName('a/b'), null);
  assert.equal(packDirName('a\\b'), null);
  assert.equal(packDirName('a:b'), null); // Windows 盘符/ADS 冒号
});

test('packNameFromDir：目录名 → 套件名；不符合约定的目录不是套件', () => {
  assert.equal(packNameFromDir('pig-animation'), 'pig');
  assert.equal(packNameFromDir('a-b-animation'), 'a-b');
  assert.equal(packNameFromDir('animations'), null); // 没有名字部分
  assert.equal(packNameFromDir('.-animation'), null); // 名字以点开头，反推不合法
  assert.equal(packNameFromDir('plain-dir'), null);
});

test('isAssetAnimName：常规名字合法，路径成分/盘符/点开头一律拒绝', () => {
  assert.ok(isAssetAnimName('idle'));
  assert.ok(isAssetAnimName('打滚'));
  assert.ok(isAssetAnimName('my.action'));
  assert.ok(isAssetAnimName('a-b_c'));
  assert.equal(isAssetAnimName(''), false);
  assert.equal(isAssetAnimName('.'), false);
  assert.equal(isAssetAnimName('..'), false);
  assert.equal(isAssetAnimName('.hidden'), false);
  assert.equal(isAssetAnimName('a/b'), false);
  assert.equal(isAssetAnimName('a\\b'), false);
  assert.equal(isAssetAnimName('a:b'), false);
});

// ---------- 动画清单（设置页「动画与形象」） ----------

test('referencedAnimNames：配置各池/事件引用的名字去重并集，附加名单并入', () => {
  const names = referencedAnimNames(
    {
      idle: 'idle',
      turn: 'look',
      drag: 'throw-loop',
      moveLeft: 'move-left',
      moveRight: 'move-right',
      clickResponses: ['wave', 'idle'], // idle 与待机段重复
      randomActions: ['wave', '写代码'], // 用户层配置点了鱼动画也会自然出现
      noMirror: [],
      events: { idle: 'idle', working: 'reviewing' },
    },
    ['emotion-exasperated', 'wake'],
  );
  assert.deepEqual(
    new Set(names),
    new Set([
      'idle',
      'look',
      'throw-loop',
      'move-left',
      'move-right',
      'wave',
      '写代码',
      'reviewing',
      'emotion-exasperated',
      'wake',
    ]),
  );
  assert.equal(names.length, 10); // 不重复
});

test('buildAssetItems：内置排前、同名顶掉标注 override、独有名字按来源追加', () => {
  const labels = new Map([
    ['wave', '挥手'],
    ['idle', '待机'],
  ]);
  const items = buildAssetItems(
    ['idle', 'wave'], // 内置
    ['idle', '打滚'], // 散装：idle 顶掉内置，打滚是独有
    ['wave', '劈叉'], // 套件：wave 顶掉内置，劈叉是独有
    labels,
  );
  assert.deepEqual(
    items.map((i) => [i.anim, i.source, i.override, i.label]),
    [
      ['idle', 'loose', true, '待机'], // 名字留在内置区，来源标散装、标注顶掉内置
      ['wave', 'pack', true, '挥手'],
      ['打滚', 'loose', false, null], // 用户动画没有目录中文名
      ['劈叉', 'pack', false, null],
    ],
  );
  assert.equal(items.length, 4); // 同名不重复出条目
});

test('buildAssetItems：空来源与全空清单', () => {
  assert.deepEqual(buildAssetItems([], [], [], new Map()), []);
  const items = buildAssetItems(['idle'], [], [], new Map());
  assert.equal(items.length, 1);
  assert.equal(items[0].source, 'builtin');
  assert.equal(items[0].override, false);
});
