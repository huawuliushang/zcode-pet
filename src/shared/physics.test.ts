/**
 * 物理契约测试。
 *
 * 沿用 dsh-pet 的做法：钉死**数值锚点**（抛掷初速、软上限、重力），
 * 改公式必须同步改这里的期望值。锚点的作用是让"手感变了"这件事在 CI 里就暴露出来。
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  softClampSpeed,
  slingshotPower,
  slingshotVelocity,
  estimateReleaseVelocity,
  throwStep,
  throwBounds,
  landingSquash,
  squashScale,
  throwSubsteps,
  GRAVITY,
  RESTITUTION,
  DEAD_ZONE_SPEED,
  THROW_SPEED_ANCHOR,
  MAX_THROW_SPEED,
  SLINGSHOT_REF_RATIO,
} from './physics.ts';
import type { DragSample } from './physics.ts';

const BOUNDS = throwBounds({ W: 1920, H: 1080, size: 462, sideAllow: 0 });

test('softClampSpeed 单调且不超过上限', () => {
  assert.ok(Math.abs(softClampSpeed(1000)) < 1000);
  assert.ok(Math.abs(softClampSpeed(1e9)) <= MAX_THROW_SPEED);
  assert.ok(Math.abs(softClampSpeed(500)) < Math.abs(softClampSpeed(1500)));
  assert.equal(softClampSpeed(0), 0);
});

test('softClampSpeed 保持符号', () => {
  assert.ok(softClampSpeed(-1000) < 0);
});

test('slingshotPower 在参考距离处为 1，超出被夹住', () => {
  const size = 462;
  const ref = size * SLINGSHOT_REF_RATIO;
  assert.equal(slingshotPower(ref, size), 1);
  assert.equal(slingshotPower(ref * 2, size), 1);
  assert.equal(slingshotPower(0, size), 0);
});

test('slingshotVelocity 参考距离处初速等于锚点', () => {
  const size = 462;
  const ref = size * SLINGSHOT_REF_RATIO;
  const v = slingshotVelocity(ref, 0, size);
  assert.ok(Math.abs(Math.abs(v.vx) - THROW_SPEED_ANCHOR) < 1, `实际 ${v.vx}`);
  assert.ok(Math.abs(v.vy) < 1e-6);
});

test('estimateReleaseVelocity：匀速右甩得到正的 vx', () => {
  const now = 10_000;
  const trail: DragSample[] = [
    { t: now - 100, x: 0, y: 0 },
    { t: now - 60, x: 100, y: 0 },
    { t: now - 20, x: 200, y: 0 },
  ];
  const v = estimateReleaseVelocity(trail, now);
  assert.ok(v.vx > 0, `期望 vx>0，实际 ${v.vx}`);
  assert.ok(Math.abs(v.vy) < 1, `期望 vy≈0，实际 ${v.vy}`);
});

test('estimateReleaseVelocity：松手前停顿 → 温柔放下（速度为 0）', () => {
  const now = 10_000;
  const trail: DragSample[] = [
    { t: now - 500, x: 0, y: 0 },
    { t: now - 400, x: 200, y: 0 },
  ];
  const v = estimateReleaseVelocity(trail, now);
  assert.equal(v.vx, 0);
  assert.equal(v.vy, 0);
});

test('estimateReleaseVelocity：慢速拖拽落在死区内 → 不抛', () => {
  const now = 10_000;
  // 100ms 走 20px = 200px/s < DEAD_ZONE_SPEED(500)
  const trail: DragSample[] = [
    { t: now - 100, x: 0, y: 0 },
    { t: now - 50, x: 10, y: 0 },
    { t: now - 10, x: 20, y: 0 },
  ];
  const v = estimateReleaseVelocity(trail, now);
  assert.equal(v.vx, 0);
});

test('estimateReleaseVelocity：样本不足返回 0', () => {
  assert.deepEqual(estimateReleaseVelocity([], 1000), { vx: 0, vy: 0 });
  assert.deepEqual(estimateReleaseVelocity([{ t: 900, x: 0, y: 0 }], 1000), { vx: 0, vy: 0 });
});

test('throwStep：重力把物体往下拉', () => {
  const s = throwStep({ x: 100, y: 100, vx: 0, vy: 0 }, 0.016, BOUNDS);
  assert.ok(s.y > 100, '应当下落');
  assert.ok(s.vy > 0, '速度应当朝下');
});

test('throwStep：落地反弹后 vy 反号，且不穿出下边界', () => {
  let s = { x: 100, y: BOUNDS.maxY - 1, vx: 0, vy: 900 };
  s = throwStep(s, 0.016, BOUNDS);
  assert.ok(s.y <= BOUNDS.maxY + 1e-6, `不该穿出下边界，实际 ${s.y}`);
  assert.ok(s.vy < 0, '落地后应当反弹向上');
});

test('throwStep：低速落地直接停住（vy=0）', () => {
  const s = throwStep({ x: 100, y: BOUNDS.maxY, vx: 0, vy: 10 }, 0.016, BOUNDS);
  assert.equal(s.vy, 0);
});

test('throwStep：地面摩擦让 vx 衰减', () => {
  const s = throwStep({ x: 100, y: BOUNDS.maxY, vx: 1000, vy: 0 }, 0.1, BOUNDS);
  assert.ok(Math.abs(s.vx) < 1000, '地面摩擦应当衰减水平速度');
});

test('throwStep：撞左墙反弹', () => {
  const s = throwStep({ x: BOUNDS.minX, y: 100, vx: -500, vy: 0 }, 0.016, BOUNDS);
  assert.ok(s.vx > 0, '撞墙后水平速度应当反号');
});

test('throwStep：重力数值锚点', () => {
  const s = throwStep({ x: 100, y: 0, vx: 0, vy: 0 }, 1, BOUNDS);
  // dt 被 MAX_STEP_DT 截到 0.05s，所以 vy = 1400 * 0.05 = 70
  assert.ok(Math.abs(s.vy - GRAVITY * 0.05) < 1e-6, `实际 ${s.vy}`);
});

test('落地挤压：速度越大压得越狠，但有下限', () => {
  const soft = landingSquash(100);
  const hard = landingSquash(2000);
  assert.ok(hard < soft, '重落地应当压得更扁（scaleY 更小）');
  // 公式是 min(0.8, 1 - t*(1-0.55))：轻落地封顶 0.8（可见下压），重落地落到 0.55
  assert.ok(Math.abs(soft - 0.8) < 1e-9, `轻落地应为 0.8，实际 ${soft}`);
  assert.ok(Math.abs(hard - 0.55) < 1e-9, `重落地应为 0.55，实际 ${hard}`);
});

test('squashScale：起点为 1，凹点压到 squash，中段回弹过冲', () => {
  assert.ok(Math.abs(squashScale(0) - 1) < 1e-9);
  const mid = squashScale(0.45);
  assert.ok(Math.abs(mid - 0.55) < 1e-9, `凹点应为 0.55，实际 ${mid}`);
  const rebound = squashScale(0.8);
  assert.ok(rebound > 0.55, '回弹段应高于凹点');
});

test('throwSubsteps：高速时增加子步，慢速时为 1', () => {
  assert.equal(throwSubsteps(0, 0, 0.016), 1);
  assert.ok(throwSubsteps(5000, 0, 0.016) > 1);
  assert.ok(throwSubsteps(1e9, 0, 0.016) <= 64, '子步数有上限');
});

test('恢复系数锚点', () => {
  assert.equal(RESTITUTION, 0.78);
  assert.equal(DEAD_ZONE_SPEED, 500);
});
