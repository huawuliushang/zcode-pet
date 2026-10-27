/**
 * ZCode 事件 → 桌宠工作状态的归约层。**本项目最核心的逻辑。**
 *
 * 为什么要这层：ZCode 的 hook 事件是"动作"语义（PreToolUse / PostToolUse 成对出现），
 * 而桌宠需要表达的是"持续状态"（正在思考 / 正在干活 / 在等你批准 / 出错了）。
 * 直接把 hook 事件名映射成动画会有两个问题：
 *   1. 一次任务里 PreToolUse/PostToolUse 会触发几十次，宠物会疯狂抖动；
 *   2. "等你批准"这个最该被看见的时刻（PermissionRequest）在动作流里只是一个普通事件。
 *
 * 所以这里维护一个**状态机**：事件推进状态，状态决定动画与气泡文案。
 * 纯函数，无 DOM，可单测。
 */
import type { WorkState, ZCodeHookEvent } from './types.ts';
import { pick } from './pickers.ts';

/**
 * hook 事件载荷（ZCode 客户端 stdin JSON 的子集）。
 *
 * 字段名严格按 ZCode 的实现：`hook_event_name` / `tool_name` / `session_id` 等
 * 都是 snake_case（与 Claude Code 兼容的约定），不要改成 camelCase。
 */
export interface ZCodeHookPayload {
  hook_event_name?: string;
  session_id?: string;
  agent_type?: string;
  cwd?: string;
  permission_mode?: string;
  tool_name?: string;
  tool_input?: unknown;
  tool_response?: unknown;
  error?: string;
  error_details?: unknown;
  is_interrupt?: boolean;
  last_assistant_message?: string;
  stop_hook_active?: boolean;
  permission_suggestions?: unknown;
  [k: string]: unknown;
}

/** 归约后的桌宠状态快照。 */
export interface PetStatus {
  state: WorkState;
  /** 最近一次事件的工具名（用于气泡里说"我在改 foo.ts"） */
  tool?: string;
  /** 当前任务详情（TodoWrite 第一条待办 / Write·Edit 的文件名），优先于随机文案展示 */
  task?: string;
  /** 最近一次错误信息（error 档用） */
  error?: string;
  /** 触发本次状态变化的事件 */
  event?: ZCodeHookEvent;
  /** 状态变化的时间戳（ms） */
  at: number;
  /**
   * 上次**落地**忙碌档（working/result）的时间戳（ms）。
   * 只在这两档之间真正切换时刷新——它是滞回的时间锚点，被压住的事件不能动它，
   * 否则持续快速的工具序列会把滞回无限顺延（这正是想要的效果：忙起来就别抖）。
   */
  busyAt?: number;
}

/** 初始状态。 */
export const initialStatus = (): PetStatus => ({ state: 'idle', at: Date.now() });

/**
 * 忙碌档互切的滞回窗口（ms）。与 dsh 的同名常量同值（5000）：
 * 工具秒回时 PreToolUse/PostToolUse 成对轰炸，working ↔ result 一次回复能互切十几次，
 * 每切一次动画就从头重播，观感是"一秒一刀"。距上次落地不足 GAP 的忙碌档互切先压住，
 * 文案（tool/task）照常刷新——最终状态一定会在某次间隔超过 GAP 的切换时落地。
 * 刻意不压：waiting / done / error / thinking 等进出忙碌档的变化（反馈不能迟到），
 * 以及 task 变化（任务文案优先于动画平滑）。
 */
export const WORK_STATE_GAP_MS = 5000;

/** 忙碌档：只有这两个档位之间的互切算"抖动"。 */
const isBusyTier = (s: WorkState): boolean => s === 'working' || s === 'result';

/**
 * 事件 → 新状态。
 *
 * 映射规则（有意做成"有向"而非对称）：
 *   - UserPromptSubmit → thinking（你说完了，它在理解）
 *   - PreToolUse       → working（动手了）
 *   - PostToolUse      → result（干完一步，正在整理——**不**回 thinking，
 *                        否则多工具任务会反复横跳；working↔result 的互切
 *                        由 WORK_STATE_GAP_MS 滞回压住，见上）
 *   - PostToolUseFailure→ error（出错了）
 *   - PermissionRequest→ waiting（在等你批准——这是最需要被看见的状态）
 *   - Stop             → done（收工）
 *   - SessionStart     → idle（刚开机打招呼）
 */
export const reduceEvent = (prev: PetStatus, event: ZCodeHookEvent, payload: ZCodeHookPayload): PetStatus => {
  const tool = typeof payload.tool_name === 'string' ? payload.tool_name : undefined;
  const task = extractTask(tool, payload.tool_input) ?? prev.task;
  const at = Date.now();

  switch (event) {
    case 'SessionStart':
      return { state: 'idle', event, at };

    case 'UserPromptSubmit':
      return { state: 'thinking', event, at };

    case 'PreToolUse':
    case 'PostToolUse': {
      const next: WorkState = event === 'PreToolUse' ? 'working' : 'result';
      // 滞回：忙碌档互切、文案没变、距上次落地不足 GAP → 保持原档，只刷新 tool/task。
      // busyAt 不动（时间锚点必须停在最后一次真正落地上，见 PetStatus.busyAt 注释）。
      const churn =
        task === prev.task &&
        isBusyTier(prev.state) &&
        isBusyTier(next) &&
        prev.busyAt !== undefined &&
        at - prev.busyAt < WORK_STATE_GAP_MS;
      if (churn) {
        return { ...prev, tool: tool ?? prev.tool, task, event, at };
      }
      return { state: next, tool: tool ?? prev.tool, task, event, at, busyAt: at };
    }

    case 'PostToolUseFailure':
      return {
        state: 'error',
        tool: tool ?? prev.tool,
        task,
        error: typeof payload.error === 'string' ? payload.error : undefined,
        event,
        at,
      };

    case 'PermissionRequest':
      return { state: 'waiting', tool: tool ?? prev.tool, task, event, at };

    case 'Stop':
      return { state: 'done', event, at };

    default:
      return prev;
  }
};

/**
 * 是否应该打断当前动画播工作状态动画。
 *
 * 关键：**idle → done 的切换要播庆祝动画**（用户等的就是这个反馈），
 * 而 working → working 这类同状态重复**不播**（否则工具一多就疯狂抽搐）。
 */
export const shouldInterrupt = (prev: WorkState, next: WorkState): boolean => {
  if (prev === next) return false;
  // 庆祝与错误是"一次性事件"，无论从哪来都要播
  if (next === 'done' || next === 'error') return true;
  // 等待批准必须立刻切过去（这是要提醒用户的关键时刻）
  if (next === 'waiting') return true;
  return true;
};

/**
 * 工具名 → 人类可读的中文描述（气泡里说"我在改 xxx"）。
 * 未知工具原样透出，不猜。
 */
export const describeTool = (tool: string | undefined): string | undefined => {
  if (!tool) return undefined;
  switch (tool) {
    case 'Bash':
    case 'Shell':
      return '跑命令';
    case 'Read':
      return '读文件';
    case 'Write':
    case 'Edit':
    case 'ApplyPatch':
      return '改文件';
    case 'Grep':
    case 'Search':
      return '搜代码';
    case 'Glob':
      return '找文件';
    case 'Agent':
    case 'Task':
      return '派子任务';
    case 'WebFetch':
    case 'WebSearch':
      return '查资料';
    case 'TodoWrite':
      return '记待办';
    default:
      return tool;
  }
};

/**
 * 从工具输入里提取「当前任务详情」（气泡里展示"具体在干什么"，优先于随机文案）。
 *
 * 只挑信息密度最高的两类输入：
 *   - TodoWrite：待办列表的第一条**未完成**项（正在推进的那条）；
 *   - Write / Edit：目标文件名（不是完整路径——气泡宽度有限，目录前缀是噪音）。
 * 拿不到（其它工具 / 输入形状不符）返回 undefined，调用方回落随机文案。
 * 纯函数，不依赖 node:path（shared 层保持可被任何端加载）。
 */
export const extractTask = (tool: string | undefined, toolInput: unknown): string | undefined => {
  if (!tool || typeof toolInput !== 'object' || toolInput === null) return undefined;
  const input = toolInput as Record<string, unknown>;

  if (tool === 'TodoWrite' && Array.isArray(input.todos)) {
    const contents = input.todos
      .map((t) => (typeof t === 'object' && t !== null ? (t as Record<string, unknown>) : null))
      .filter((t): t is Record<string, unknown> => t !== null && typeof t.content === 'string');
    const current = contents.find((t) => t.status !== 'completed') ?? contents[0];
    const text = typeof current?.content === 'string' ? current.content.trim() : '';
    return text || undefined;
  }

  if (tool === 'Write' || tool === 'Edit' || tool === 'MultiEdit') {
    const path =
      typeof input.file_path === 'string' ? input.file_path : typeof input.path === 'string' ? input.path : '';
    // Windows / POSIX 两种分隔符都切一刀，取最后一段
    const base = path.split(/[\\/]/).pop()?.trim();
    return base || undefined;
  }

  return undefined;
};

/**
 * 拼出气泡文案。
 *
 * 展示优先级：任务详情 > 工具描述 > 随机文案——
 * 有 task（正在写哪个文件 / 推进哪条待办）时直接点名，这是用户最想看的；
 * 没有就按状态随机抽一句，再按需拼上工具描述（"我在改文件呢"）。
 */
export const statusLine = (status: PetStatus, texts: Record<WorkState, string[]>): string => {
  const pool = texts[status.state] ?? [];
  const base = pool.length ? pick(pool) : '';
  const desc = describeTool(status.tool);

  // 任务详情：忙碌/整理档点名具体任务，比"干活ing"信息量大得多
  if (status.task && desc && (status.state === 'working' || status.state === 'result')) {
    return `${desc}：${truncate(status.task, 24)}`;
  }

  if (!desc) return base;
  switch (status.state) {
    case 'working':
    case 'result':
      return `${base}（${desc}）`;
    case 'error':
      return status.error ? `${base}：${truncate(status.error, 40)}` : `${base}（${desc}）`;
    case 'waiting':
      return desc ? `${base}（${desc}）` : base;
    default:
      return base;
  }
};

/** 截断长文本（气泡宽度有限）。 */
export const truncate = (s: string, max: number): string =>
  s.length <= max ? s : `${s.slice(0, Math.max(0, max - 1))}…`;
