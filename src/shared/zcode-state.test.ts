/**
 * ZCode 事件归约层的契约测试。
 *
 * 这些用例钉的是**行为契约**而不是实现细节：一次多工具任务里宠物不该疯狂抽搐
 * （working → working 不播新动画），以及"等你批准"必须切到 waiting。
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  initialStatus,
  reduceEvent,
  shouldInterrupt,
  describeTool,
  statusLine,
  truncate,
  extractTask,
  WORK_STATE_GAP_MS,
  type PetStatus,
} from './zcode-state.ts';
import type { WorkState } from './types.ts';

const texts: Record<WorkState, string[]> = {
  idle: ['闲着呢'],
  thinking: ['让我想想'],
  working: ['干活中'],
  result: ['整理中'],
  waiting: ['等你点头'],
  error: ['出错了'],
  done: ['搞定'],
};

/** 构造一个"忙碌了 ms 毫秒"的 working 快照（滞回的时间锚点从这里起算）。 */
const busyFor = (ms: number, extra: Partial<PetStatus> = {}): PetStatus => ({
  ...initialStatus(),
  state: 'working',
  tool: 'Read',
  at: Date.now() - ms,
  busyAt: Date.now() - ms,
  ...extra,
});

test('初始状态是 idle', () => {
  assert.equal(initialStatus().state, 'idle');
});

test('UserPromptSubmit → thinking', () => {
  const s = reduceEvent(initialStatus(), 'UserPromptSubmit', {});
  assert.equal(s.state, 'thinking');
});

test('PreToolUse → working 并记住工具名', () => {
  const s = reduceEvent(initialStatus(), 'PreToolUse', { tool_name: 'Edit' });
  assert.equal(s.state, 'working');
  assert.equal(s.tool, 'Edit');
});

test('GAP 内的 PostToolUse 被滞回压住仍是 working（多工具任务不该来回横跳）', () => {
  const working = reduceEvent(initialStatus(), 'PreToolUse', { tool_name: 'Read' });
  const after = reduceEvent(working, 'PostToolUse', { tool_name: 'Read' });
  assert.equal(after.state, 'working');
  // 压住≠丢事件：tool/at 要刷新，busyAt 锚点不动
  assert.equal(after.tool, 'Read');
  assert.ok(after.at >= working.at);
  assert.equal(after.busyAt, working.busyAt);
});

test('超过 GAP 的 PostToolUse 落到 result（整理档）', () => {
  const longBusy = busyFor(WORK_STATE_GAP_MS + 1000);
  const after = reduceEvent(longBusy, 'PostToolUse', { tool_name: 'Read' });
  assert.equal(after.state, 'result');
  assert.ok(after.busyAt !== undefined && after.busyAt > longBusy.busyAt!);
});

test('GAP 内 result → working（新工具开始）同样压住', () => {
  const longBusy = busyFor(WORK_STATE_GAP_MS + 1000);
  const result = reduceEvent(longBusy, 'PostToolUse', { tool_name: 'Read' });
  const next = reduceEvent(result, 'PreToolUse', { tool_name: 'Edit' });
  assert.equal(next.state, 'result');
  assert.equal(next.tool, 'Edit');
});

test('超过 GAP 的 PreToolUse 正常落到 working', () => {
  const result = reduceEvent(busyFor(WORK_STATE_GAP_MS + 1000), 'PostToolUse', { tool_name: 'Read' });
  const next = reduceEvent(
    { ...result, at: Date.now() - WORK_STATE_GAP_MS - 1, busyAt: Date.now() - WORK_STATE_GAP_MS - 1 },
    'PreToolUse',
    {
      tool_name: 'Edit',
    },
  );
  assert.equal(next.state, 'working');
});

test('task 变化不被滞回压住（任务文案优先于动画平滑）', () => {
  const working = reduceEvent(initialStatus(), 'PreToolUse', { tool_name: 'Read' });
  const after = reduceEvent(working, 'PostToolUse', {
    tool_name: 'Write',
    tool_input: { file_path: 'D:\\x\\new-file.ts' },
  });
  assert.equal(after.state, 'result');
  assert.equal(after.task, 'new-file.ts');
});

test('waiting / done 不受滞回影响（反馈不能迟到）', () => {
  const working = reduceEvent(initialStatus(), 'PreToolUse', { tool_name: 'Bash' });
  const waiting = reduceEvent(working, 'PermissionRequest', { tool_name: 'Bash' });
  assert.equal(waiting.state, 'waiting');
  const done = reduceEvent(waiting, 'Stop', {});
  assert.equal(done.state, 'done');
});

test('PostToolUseFailure → error 并带错误信息', () => {
  const s = reduceEvent(initialStatus(), 'PostToolUseFailure', {
    tool_name: 'Bash',
    error: '命令超时',
  });
  assert.equal(s.state, 'error');
  assert.equal(s.error, '命令超时');
});

test('PermissionRequest → waiting', () => {
  const s = reduceEvent(initialStatus(), 'PermissionRequest', { tool_name: 'Bash' });
  assert.equal(s.state, 'waiting');
});

test('Stop → done', () => {
  const s = reduceEvent(initialStatus(), 'Stop', {});
  assert.equal(s.state, 'done');
});

test('SessionStart → idle', () => {
  const s = reduceEvent({ ...initialStatus(), state: 'working' }, 'SessionStart', {});
  assert.equal(s.state, 'idle');
});

test('同状态不打断动画（避免工具一多就抽搐）', () => {
  assert.equal(shouldInterrupt('working', 'working'), false);
  assert.equal(shouldInterrupt('idle', 'idle'), false);
});

test('切到 waiting / done / error 都要打断', () => {
  assert.equal(shouldInterrupt('working', 'waiting'), true);
  assert.equal(shouldInterrupt('working', 'done'), true);
  assert.equal(shouldInterrupt('working', 'error'), true);
  assert.equal(shouldInterrupt('idle', 'thinking'), true);
});

test('describeTool 覆盖常见工具，未知工具原样透出', () => {
  assert.equal(describeTool('Bash'), '跑命令');
  assert.equal(describeTool('Edit'), '改文件');
  assert.equal(describeTool('ApplyPatch'), '改文件');
  assert.equal(describeTool('Agent'), '派子任务');
  assert.equal(describeTool('SomeFutureTool'), 'SomeFutureTool');
  assert.equal(describeTool(undefined), undefined);
});

test('statusLine 在工作态带上工具描述', () => {
  const s = reduceEvent(initialStatus(), 'PreToolUse', { tool_name: 'Bash' });
  const line = statusLine(s, texts);
  assert.match(line, /跑命令/);
});

test('statusLine 在错误态带上错误信息并截断', () => {
  const s = reduceEvent(initialStatus(), 'PostToolUseFailure', {
    tool_name: 'Bash',
    error: 'x'.repeat(100),
  });
  const line = statusLine(s, texts);
  assert.ok(line.length < 100, `气泡文案不该把整段错误贴出来，实际 ${line.length} 字`);
  assert.match(line, /…/);
});

test('truncate 边界：不超过上限时原样返回', () => {
  assert.equal(truncate('abc', 5), 'abc');
  assert.equal(truncate('abcde', 5), 'abcde');
  assert.equal(truncate('abcdef', 5), 'abcd…');
});

test('extractTask：TodoWrite 取第一条未完成待办', () => {
  const task = extractTask('TodoWrite', {
    todos: [
      { content: '已完成的事', status: 'completed' },
      { content: '正在修的 bug', status: 'in_progress' },
    ],
  });
  assert.equal(task, '正在修的 bug');
});

test('extractTask：全部完成时取第一条兜底', () => {
  const task = extractTask('TodoWrite', { todos: [{ content: '唯一一条', status: 'completed' }] });
  assert.equal(task, '唯一一条');
});

test('extractTask：Write/Edit 取文件名（去目录）', () => {
  assert.equal(extractTask('Write', { file_path: 'D:\\git\\pet\\src\\pet.ts' }), 'pet.ts');
  assert.equal(extractTask('Edit', { file_path: '/home/x/aaa.md' }), 'aaa.md');
  assert.equal(extractTask('MultiEdit', { path: 'relative/dir/b.txt' }), 'b.txt');
});

test('extractTask：其它工具 / 形状不符返回 undefined', () => {
  assert.equal(extractTask('Bash', { command: 'ls' }), undefined);
  assert.equal(extractTask('Write', { file_path: 42 }), undefined);
  assert.equal(extractTask('Write', 'not-an-object'), undefined);
  assert.equal(extractTask(undefined, { file_path: 'x' }), undefined);
});

test('statusLine 在忙碌/整理档点名任务详情', () => {
  const s = reduceEvent(initialStatus(), 'PreToolUse', {
    tool_name: 'Write',
    tool_input: { file_path: 'C:\\a\\very\\long\\path\\组件文档.md' },
  });
  assert.equal(statusLine(s, texts), '改文件：组件文档.md');
  const r = reduceEvent(
    { ...s, at: Date.now() - WORK_STATE_GAP_MS - 1, busyAt: Date.now() - WORK_STATE_GAP_MS - 1 },
    'PostToolUse',
    { tool_name: 'Write', tool_input: { file_path: 'C:\\a\\组件文档.md' } },
  );
  assert.equal(r.state, 'result');
  assert.match(statusLine(r, texts), /^改文件：/);
});
