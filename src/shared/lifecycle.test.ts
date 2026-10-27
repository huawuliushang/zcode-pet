/**
 * 生命周期解析的契约测试。
 *
 * 这些用例钉的是 `tasklist` 的真实输出形状——Windows 版本/语言变化时，
 * 先在这里失败，而不是让桌宠在用户机器上莫名其妙地不退出。
 */
import test from 'node:test';
import assert from 'node:assert/strict';

import { parsePid, pickZCodePid } from './lifecycle.ts';

test('parsePid：合法正整数通过，其余返回 null', () => {
  assert.equal(parsePid('1234'), 1234);
  assert.equal(parsePid(' 42 '), 42);
  assert.equal(parsePid(undefined), null);
  assert.equal(parsePid(''), null);
  assert.equal(parsePid('0'), null);
  assert.equal(parsePid('-1'), null);
  assert.equal(parsePid('12abc'), 12); // parseInt 的前缀语义
  assert.equal(parsePid('abc'), null);
});

test('pickZCodePid：解析单行 tasklist CSV', () => {
  const csv = '"ZCode.exe","1234","Console","1","123,456 K"\r\n';
  assert.equal(pickZCodePid(csv), 1234);
});

test('pickZCodePid：多个 ZCode 进程取最小 PID（主进程先启动）', () => {
  const csv = [
    '"ZCode.exe","9000","Console","1","100,000 K"',
    '"ZCode.exe","1200","Console","1","200,000 K"',
    '"ZCode.exe","7300","Console","1","150,000 K"',
  ].join('\r\n');
  assert.equal(pickZCodePid(csv), 1200);
});

test('pickZCodePid：映像名大小写不敏感', () => {
  assert.equal(pickZCodePid('"zcode.exe","77","Console","1","1 K"'), 77);
});

test('pickZCodePid：忽略其它进程和本地化提示行', () => {
  const csv = [
    'INFO: No tasks are running which match the specified criteria.',
    '"node.exe","111","Console","1","10,000 K"',
    '"ZCode.exe","222","Console","1","20,000 K"',
  ].join('\r\n');
  assert.equal(pickZCodePid(csv), 222);
});

test('pickZCodePid：空输出/畸形行返回 null', () => {
  assert.equal(pickZCodePid(''), null);
  assert.equal(pickZCodePid('INFO: No tasks are running'), null);
  assert.equal(pickZCodePid('"ZCode.exe"\r\n"ZCode.exe","abc"'), null);
});
