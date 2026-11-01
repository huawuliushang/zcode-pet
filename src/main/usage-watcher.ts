/**
 * tokens 速度数据源：只读轮询 ZCode 自落库的用量 SQLite，产出 TokenSpeedSample。
 *
 * 为什么直读 DB：ZCode 的 hook 载荷不带 token 用量，而它自己会把每轮/每次调用的
 * 真实用量写进 `~/.zcode/cli/db/db.sqlite`（env ZCODE_HOME 可覆盖）。打开与降级
 * 策略照抄 zcode-fox-widget（lib/turn-cost.mjs，生产验证过的读法）：
 * readOnly + busy timeout、打开失败 5s 退避、查询失败弃句柄下一拍重开（库被重建/
 * 迁移时句柄会失效）。桌宠对该库**零写入**（只读连接不写库、不建 journal、不做
 * WAL checkpoint），关掉这个功能也不产生任何磁盘痕迹。
 *
 * 轮询模型（2026-11-01 对真实库实测后的定案，见 shared/token-speed.ts 头注释）：
 *   - model_usage（11k 行，completed_at 无索引，最新行全表扫实测 ≈18ms）每次模型调用
 *     完成就落一行——**实时速度盯它的最新完成行**，id 变化即新调用；
 *   - turn_usage（658 行，0.25ms/查）只在轮结束后落行（没有 running 态）——
 *     **轮汇总盯它的最新完成行**，键与 lastTurnKey 一致才认（启动对齐期看到的历史轮不发）。
 *   - 每拍两条小查询共 ≈18ms（2.5s 周期占单核 0.7%），表页热后常驻页缓存，不碰大文件冷区。
 *
 * 本层是主进程薄壳：所有算式与格式化在 shared/token-speed.ts（纯函数、有单测），
 * 这里只负责「读行 → 映射 → 时机」，不测（项目约定：纯逻辑下沉 shared，真定时器留 main）。
 */
import { homedir } from 'node:os';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';

import {
  callSpeedPerSec,
  callTokens,
  turnAveragePerSec,
  turnKey,
  turnPureSpeedPerSec,
  type ModelCallUsage,
  type TokenSpeedSample,
  type TurnUsageRow,
} from '../shared/token-speed.ts';

export interface UsageWatcher {
  /** 立即轮询一次（Stop 事件到达时调用，让「收工定格」少等最多一个轮询周期）。 */
  poke(): void;
  /** 停止轮询并关闭连接（幂等）。 */
  stop(): void;
}

export interface UsageWatcherOptions {
  onSample: (sample: TokenSpeedSample) => void;
  /** 轮询间隔（ms）。默认 2500：与 fox-widget 的 TURN_POLL_MS 同值（只读连接建不了索引，太快纯浪费）。 */
  pollMs?: number;
}

/** 打开失败后的重开退避：库暂时锁死/被杀时不要每拍都撞。 */
const REOPEN_BACKOFF_MS = 5000;

const CALL_SQL =
  'SELECT id, session_id, turn_id, output_tokens, reasoning_tokens, started_at, ' +
  'first_token_at, completed_at, duration_ms, time_to_first_token_ms ' +
  'FROM model_usage ' +
  'WHERE completed_at IS NOT NULL AND (output_tokens > 0 OR reasoning_tokens > 0) ' +
  'ORDER BY completed_at DESC LIMIT 1';

const TURN_SQL =
  'SELECT session_id, turn_id, started_at, first_model_start_at, completed_at, ' +
  'output_tokens, reasoning_tokens ' +
  'FROM turn_usage ' +
  'ORDER BY COALESCE(completed_at, started_at) DESC LIMIT 1';

// 轮内聚合（model_usage_session_turn_idx 索引命中，轮内行数 ~几十，瞬间完成）。
// 分子分母统计同一批行：只算带有效生成窗口的行，速度才不会被「有 token 无窗口」
// 的行抬高。速度 = Σtokens ÷ Σ(completed_at − first_token_at)，TTFT 不进分母。
const TURN_AGG_SQL =
  'SELECT COALESCE(SUM(output_tokens + reasoning_tokens), 0) AS tokens, ' +
  'SUM(completed_at - first_token_at) AS gen_ms ' +
  'FROM model_usage ' +
  'WHERE session_id = ? AND turn_id = ? ' +
  'AND completed_at IS NOT NULL AND first_token_at IS NOT NULL AND completed_at > first_token_at ' +
  'AND (output_tokens > 0 OR reasoning_tokens > 0)';

interface RawAggRow {
  tokens: number;
  gen_ms: number | null;
}

/** node:sqlite 返回的行是列名原样的 snake_case 对象。 */
interface RawCallRow {
  id: string;
  session_id: string;
  turn_id: string | null;
  output_tokens: number;
  reasoning_tokens: number;
  started_at: number;
  first_token_at: number | null;
  completed_at: number | null;
  duration_ms: number | null;
  time_to_first_token_ms: number | null;
}

interface RawTurnRow {
  session_id: string;
  turn_id: string | null;
  started_at: number;
  first_model_start_at: number | null;
  completed_at: number | null;
  output_tokens: number;
  reasoning_tokens: number;
}

const num = (v: unknown): number => (typeof v === 'number' && Number.isFinite(v) ? v : 0);
const numOrNull = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null);

/** 库文件路径：ZCODE_HOME 覆盖 → 默认 ~/.zcode（插件拉起时继承 ZCode 进程的环境，天然一致）。 */
export const resolveUsageDbPath = (): string =>
  join(process.env.ZCODE_HOME || join(homedir(), '.zcode'), 'cli', 'db', 'db.sqlite');

export function startUsageWatcher(options: UsageWatcherOptions): UsageWatcher {
  const { onSample, pollMs = 2500 } = options;

  let timer: NodeJS.Timeout | null = null;
  let stopped = false;
  let db: DatabaseSync | null = null;
  /** 首拍只对齐不发声（避免启动时把历史轮当成刚发生的）——fox-widget「首次对齐不弹泡」同款。 */
  let aligned = false;
  let lastCallId: string | null = null;
  let lastTurnKey: string | null = null;
  let finalReportedKey: string | null = null;
  let lastOpenFailAt = 0;
  /** 失败告警只发一次/每轮故障（成功后复位），别把黑匣子刷成瀑布。 */
  let warned = false;
  let ticking = false;

  const emit = (sample: TokenSpeedSample): void => {
    try {
      onSample(sample);
    } catch {
      // 渲染端死了/窗口重建瞬间：数据照常算，投递失败不致命
    }
  };

  const openDb = async (): Promise<DatabaseSync | null> => {
    if (db) return db;
    if (stopped) return null;
    const now = Date.now();
    if (now - lastOpenFailAt < REOPEN_BACKOFF_MS) return null;
    try {
      db = new DatabaseSync(resolveUsageDbPath(), { readOnly: true, timeout: 2000 });
      return db;
    } catch (err) {
      lastOpenFailAt = now;
      if (!warned) {
        warned = true;
        console.warn(`[zcode-pet] tokens 速度：用量库打不开（${String(err)}），角标暂不显示，稍后自动重试`);
      }
      return null;
    }
  };

  const mapCall = (r: RawCallRow): ModelCallUsage => ({
    id: String(r.id ?? ''),
    sessionId: String(r.session_id ?? ''),
    turnId: typeof r.turn_id === 'string' ? r.turn_id : null,
    outputTokens: num(r.output_tokens),
    reasoningTokens: num(r.reasoning_tokens),
    startedAt: num(r.started_at),
    firstTokenAt: numOrNull(r.first_token_at),
    completedAt: numOrNull(r.completed_at),
    durationMs: numOrNull(r.duration_ms),
    timeToFirstTokenMs: numOrNull(r.time_to_first_token_ms),
  });

  const mapTurn = (r: RawTurnRow): TurnUsageRow => ({
    sessionId: String(r.session_id ?? ''),
    turnId: typeof r.turn_id === 'string' ? r.turn_id : null,
    startedAt: num(r.started_at),
    firstModelStartAt: numOrNull(r.first_model_start_at),
    completedAt: numOrNull(r.completed_at),
    outputTokens: num(r.output_tokens),
    reasoningTokens: num(r.reasoning_tokens),
  });

  const tick = async (): Promise<void> => {
    if (stopped || ticking) return;
    ticking = true;
    try {
      const conn = await openDb();
      if (!conn) return;
      const callRow = conn.prepare(CALL_SQL).get() as RawCallRow | undefined;
      const turnRow = conn.prepare(TURN_SQL).get() as RawTurnRow | undefined;
      if (!callRow && !turnRow) return; // 空库：保持未对齐，等第一条真实数据再对齐

      if (!aligned) {
        aligned = true;
        warned = false;
        lastCallId = String(callRow?.id ?? '');
        lastTurnKey = callRow ? turnKey(mapCall(callRow).sessionId, mapCall(callRow).turnId) : null;
        return;
      }
      warned = false;

      // 实时：最新完成调用变化 → 发 live 样本（速度算不出就不发，省一次无意义的 IPC）
      if (callRow && String(callRow.id) !== lastCallId) {
        lastCallId = String(callRow.id);
        const mapped = mapCall(callRow);
        const key = turnKey(mapped.sessionId, mapped.turnId);
        if (key !== lastTurnKey) lastTurnKey = key; // 新轮开始（渲染端按 turnKey 清旧定格）
        const speed = callSpeedPerSec(mapped);
        if (speed !== null) {
          emit({ phase: 'live', turnKey: key, tokPerSec: speed, tokens: callTokens(mapped), at: Date.now() });
        }
      }

      // 收工：轮行完成且就是刚才在跑的那轮 → 发 final（总量 + 纯生成速度）。
      // 速度 = Σtokens ÷ Σ生成窗口（每段从各自首 token 起算，与实时口径同语义，
      // 两个数可以直接比）；聚合不可用（旧库无 first_token_at）才回落墙钟轮均。
      if (turnRow && turnRow.completed_at !== null && turnRow.completed_at !== undefined) {
        const mapped = mapTurn(turnRow);
        const key = turnKey(mapped.sessionId, mapped.turnId);
        const tokens = mapped.outputTokens + mapped.reasoningTokens;
        if (key === lastTurnKey && key !== finalReportedKey && tokens > 0) {
          finalReportedKey = key;
          const agg = conn.prepare(TURN_AGG_SQL).get(mapped.sessionId, mapped.turnId) as RawAggRow | undefined;
          emit({
            phase: 'final',
            turnKey: key,
            tokPerSec:
              turnPureSpeedPerSec({ tokens: num(agg?.tokens), genWindowMs: numOrNull(agg?.gen_ms) }) ??
              turnAveragePerSec(mapped, Date.now()),
            tokens,
            at: Date.now(),
          });
        }
      }
    } catch (err) {
      // 查询失败：句柄可能已失效（库被重建/迁移），丢弃连接下一拍重开（fox-widget 同款）
      try {
        db?.close();
      } catch {
        // 连接已死时 close 也会抛，忽略
      }
      db = null;
      if (!warned) {
        warned = true;
        console.warn(`[zcode-pet] tokens 速度：用量库查询失败（${String(err)}），稍后自动重试`);
      }
    } finally {
      ticking = false;
    }
  };

  const start = (): void => {
    void tick(); // 启动即对齐一次
    timer = setInterval(() => void tick(), pollMs);
    timer.unref(); // 不拦退出
  };

  const watcher: UsageWatcher = {
    poke: () => void tick(),
    stop: () => {
      stopped = true;
      if (timer) clearInterval(timer);
      timer = null;
      try {
        db?.close();
      } catch {
        // 忽略
      }
      db = null;
    },
  };
  start();
  return watcher;
}
