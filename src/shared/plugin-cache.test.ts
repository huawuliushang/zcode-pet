/**
 * plugin-cache 的契约测试。
 *
 * 钉住的数字都是真实事故锚点：缓存里实际出现过的 0.2.0/0.2.1/0.2.2 三份共存，
 * 以及「目录名按字符串比较会把 0.10.0 排到 0.9.0 前面」这类陷阱。
 */
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { compareVersions, pickStaleVersionDirs } from './plugin-cache.ts';

test('compareVersions：按数值比较，不受位数影响', () => {
  assert.ok(compareVersions('0.2.0', '0.2.1') < 0);
  assert.ok(compareVersions('0.2.2', '0.2.10') < 0);
  assert.ok(compareVersions('0.10.0', '0.9.9') > 0);
  assert.ok(compareVersions('1.0.0', '0.99.99') > 0);
  assert.equal(compareVersions('0.2.2', '0.2.2'), 0);
});

test('compareVersions：预发布版低于正式版', () => {
  assert.ok(compareVersions('0.2.3-alpha', '0.2.3') < 0);
  assert.ok(compareVersions('0.2.3', '0.2.3-rc.1') > 0);
  // 预发布段里的数字标识符按数值比
  assert.ok(compareVersions('0.2.3-2', '0.2.3-10') < 0);
  assert.ok(compareVersions('0.2.3-alpha', '0.2.3-beta') < 0);
});

test('pickStaleVersionDirs：真实缓存场景（0.2.0/0.2.1/0.2.2 三份共存）', () => {
  assert.deepEqual(pickStaleVersionDirs(['0.2.0', '0.2.1', '0.2.2'], '0.2.2'), ['0.2.0', '0.2.1']);
});

test('pickStaleVersionDirs：自己是唯一版本时返回空数组', () => {
  assert.deepEqual(pickStaleVersionDirs(['0.2.2'], '0.2.2'), []);
});

test('pickStaleVersionDirs：绝不包含同版本与更新版本', () => {
  // 自己重复出现（重装覆盖失败留下的同名目录）不动
  assert.deepEqual(pickStaleVersionDirs(['0.2.2', '0.2.2'], '0.2.2'), []);
  // 降级场景：自己是 0.2.2、旁边还有 0.2.3（可能等着下次启动）→ 什么都不删
  assert.deepEqual(pickStaleVersionDirs(['0.2.2', '0.2.3'], '0.2.2'), []);
});

test('pickStaleVersionDirs：非版本形态的名字一律忽略', () => {
  // 源码仓/发行目录的父层会混进这些名字
  assert.deepEqual(pickStaleVersionDirs(['zcode-pet', 'app', 'runtime', '0.2.0', 'latest', '0.2'], '0.2.1'), ['0.2.0']);
});

test('pickStaleVersionDirs：自己所在目录名不是版本号时不挑任何东西', () => {
  // 从源码跑（父目录叫 zcode-pet）时的防线：返回空，什么都不删
  assert.deepEqual(pickStaleVersionDirs(['0.1.0', '0.2.0'], 'zcode-pet'), []);
});
