/**
 * 本地事件桥：ZCode 插件的 hook 脚本把事件 POST 到这里，桌宠据此换表情。
 *
 * 为什么走 HTTP 而不是别的通道：
 *   - hook 脚本必须**秒回**（它挡在 ZCode 的工具调用前面，多等一秒用户就多卡一秒），
 *     HTTP 的一次本机往返是毫秒级；
 *   - 只绑 127.0.0.1，局域网里别人碰不到；
 *   - 插件侧不需要常驻进程或共享内存，脚本写完就退。
 *
 * 安全：只接受 POST，body 有大小上限，返回体固定。事件名做白名单校验——
 * 桌宠不会因为收到一个乱七八糟的事件名就崩。
 */
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http';
import { BRIDGE_HOST, BRIDGE_PORT } from '../shared/constants.ts';
import type { ZCodeHookEvent } from '../shared/types.ts';

/** 合法的事件名白名单（与 ZCode 的七个 hook 事件严格一致）。 */
const VALID_EVENTS: ReadonlySet<string> = new Set<ZCodeHookEvent>([
  'SessionStart',
  'UserPromptSubmit',
  'PreToolUse',
  'PermissionRequest',
  'PostToolUse',
  'PostToolUseFailure',
  'Stop',
]);

/** 请求体大小上限（字节）：hook 载荷很小，1 MiB 足够且能挡住恶意大包。 */
const MAX_BODY = 1024 * 1024;

/** 收到一个合法事件时的回调。 */
export type EventSink = (event: ZCodeHookEvent, payload: Record<string, unknown>) => void;

/**
 * 状态查询与动作点播的回调。
 * status 返回当前状态的可读快照；act 让桌宠做一个动作。
 */
export interface ControlHooks {
  /** 返回当前状态快照（同步返回，null 表示渲染端还没起来） */
  status(): Record<string, unknown> | null;
  /** 点播一个动作 */
  act(action: string): boolean;
}

/** 启动事件桥；返回关闭函数。 */
export const startBridge = (sink: EventSink, control: ControlHooks): Promise<() => Promise<void>> =>
  new Promise((resolve, reject) => {
    const server = createServer((req, res) => {
      handle(req, res, sink, control).catch(() => {
        respond(res, 500, { ok: false });
      });
    });

    // 只绑回环：绝不对外暴露
    server.on('error', (err) => reject(err));
    server.listen(BRIDGE_PORT, BRIDGE_HOST, () => {
      console.log(`[zcode-pet] 事件桥已启动：http://${BRIDGE_HOST}:${BRIDGE_PORT}/event`);
      resolve(
        () =>
          new Promise<void>((done) => {
            server.close(() => done());
          }),
      );
    });
  });

const handle = async (
  req: IncomingMessage,
  res: ServerResponse,
  sink: EventSink,
  control: ControlHooks,
): Promise<void> => {
  // 状态查询（GET /state）：给 /pet 斜命令用
  if (req.method === 'GET' && req.url === '/state') {
    const snapshot = control.status();
    respond(res, 200, snapshot ?? { ok: false, reason: 'renderer-not-ready' });
    return;
  }

  // 动作点播（POST /act）：给 /pet 斜命令用
  if (req.method === 'POST' && req.url === '/act') {
    const body = await readBody(req);
    if (body === null) {
      respond(res, 413, { ok: false });
      return;
    }
    let action = '';
    try {
      const parsed = JSON.parse(body) as { action?: unknown };
      if (typeof parsed.action === 'string') action = parsed.action;
    } catch {
      action = '';
    }
    const ok = action ? control.act(action) : false;
    respond(res, ok ? 200 : 400, { ok });
    return;
  }

  if (req.method !== 'POST' || req.url !== '/event') {
    respond(res, 404, { ok: false });
    return;
  }

  const body = await readBody(req);
  if (body === null) {
    respond(res, 413, { ok: false });
    return;
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(body);
  } catch {
    respond(res, 400, { ok: false });
    return;
  }

  // 载荷形状：{ event, payload } 或直接就是 hook 的 stdin JSON（含 hook_event_name）
  let event: string | undefined;
  let payload: Record<string, unknown>;

  if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
    const obj = parsed as Record<string, unknown>;
    const inner = obj.payload;
    if (inner && typeof inner === 'object' && !Array.isArray(inner)) {
      event = typeof obj.event === 'string' ? obj.event : undefined;
      payload = inner as Record<string, unknown>;
      if (!event && typeof payload.hook_event_name === 'string') event = payload.hook_event_name;
    } else {
      event = typeof obj.hook_event_name === 'string' ? obj.hook_event_name : undefined;
      payload = obj;
    }
  } else {
    respond(res, 400, { ok: false });
    return;
  }

  if (!event || !VALID_EVENTS.has(event)) {
    // 未知事件：静默忽略但仍回 200 —— hook 脚本不该因为一个不认识的事件就报错
    respond(res, 200, { ok: true, ignored: true });
    return;
  }

  try {
    sink(event as ZCodeHookEvent, payload);
  } catch (e) {
    console.error('[zcode-pet] 处理事件失败：', e);
  }
  respond(res, 200, { ok: true });
};

/**
 * 读请求体。返回字符串；体积超限时返回 null（调用方负责回 413）。
 */
const readBody = async (req: IncomingMessage): Promise<string | null> => {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    const buf = chunk as Buffer;
    size += buf.length;
    if (size > MAX_BODY) {
      return null;
    }
    chunks.push(buf);
  }
  return Buffer.concat(chunks).toString('utf8');
};

const respond = (res: ServerResponse, code: number, body: unknown): void => {
  const json = JSON.stringify(body);
  res.writeHead(code, {
    'content-type': 'application/json; charset=utf-8',
    'content-length': Buffer.byteLength(json),
  });
  res.end(json);
};
