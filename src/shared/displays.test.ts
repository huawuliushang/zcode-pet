/**
 * windowViewport 的契约测试：窗口 ∩ 屏幕 → 窗口局部坐标。
 *
 * 这是右键菜单夹取的基准矩形。用例钉住「宠物贴屏幕边时窗口外扩区在屏幕外」的
 * 真实数值形态——改外扩比例或菜单定位逻辑时，先在这里失败，而不是让菜单在
 * 用户屏幕角落里被裁掉点不到。
 */
import test from 'node:test';
import assert from 'node:assert/strict';

import { windowViewport } from './displays.ts';

// 真实形态锚点：默认宠物 462 DIP、外扩 0.5×462=231 → 窗口 924×722
// （DEFAULT_PET_SIZE / WINDOW_MARGIN_RATIO / 16:9 画布）；主屏工作区按 1920×1040。
const AREA = { x: 0, y: 0, width: 1920, height: 1040 };

test('windowViewport：窗口全在屏内 → 整窗，局部原点 (0,0)', () => {
  const win = { x: 500, y: 300, width: 924, height: 722 };
  assert.deepEqual(windowViewport(win, AREA), { x: 0, y: 0, width: 924, height: 722 });
});

test('windowViewport：宠物贴右下角（右/下各外扩 231 出屏）→ 只剩左上可见区', () => {
  // 宠物包围盒贴工作区右下角 (1458, 780)，窗口原点 = 包围盒 − 231 外扩
  const win = { x: 1458 - 231, y: 780 - 231, width: 924, height: 722 };
  assert.deepEqual(windowViewport(win, AREA), { x: 0, y: 0, width: 693, height: 491 });
});

test('windowViewport：贴屏幕左上角（负坐标外扩）→ 可见区带正的局部偏移', () => {
  const win = { x: -400, y: -300, width: 924, height: 722 };
  assert.deepEqual(windowViewport(win, AREA), { x: 400, y: 300, width: 524, height: 422 });
});

test('windowViewport：只右缘出屏 → 宽度被裁、高度完整', () => {
  const win = { x: 1500, y: 100, width: 924, height: 722 };
  assert.deepEqual(windowViewport(win, AREA), { x: 0, y: 0, width: 420, height: 722 });
});

test('windowViewport：与屏幕无交集 / 恰好擦边 → null（不产生零宽矩形）', () => {
  assert.equal(windowViewport({ x: 2000, y: 0, width: 100, height: 100 }, AREA), null);
  // 右缘恰好贴上屏幕右缘（交集退化成线）也按无交集处理
  assert.equal(windowViewport({ x: 1920, y: 100, width: 100, height: 100 }, AREA), null);
});
