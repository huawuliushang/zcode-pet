/**
 * 渲染层入口：装配桌宠、接上 ZCode 事件流。
 *
 * 事件 → 状态的归约在 shared/zcode-state.ts（纯函数，可单测），
 * 这里只负责把归约结果翻译成"播什么动画、说什么话"。
 * 动画映射与文案来自主进程下发的配置（assets/config.default.jsonc + 用户层合并），
 * 代码里不再有第二份默认值；配置更新走 onConfigChanged 热应用。
 */
import { Pet } from './pet.ts';
import { initialStatus, reduceEvent, shouldInterrupt, statusLine } from '../shared/zcode-state.ts';
import { MENU_ACTIONS, mergeMenuActions } from '../shared/actions.ts';
import { formatSpeed, formatTokens } from '../shared/token-speed.ts';
import type { MenuAction } from '../shared/actions.ts';
import type { TokenSpeedSample } from '../shared/token-speed.ts';
import type { WorkState } from '../shared/types.ts';

// window.petBridge 的形状在 ./bridge.d.ts（桌宠窗口与设置窗口共用的全局声明）。

const root = document.getElementById('root');
if (!root) throw new Error('找不到 #root 容器');

// 首屏几何由 preload 从启动参数里取（screen 模块只有主进程能用）
const geo = window.petBridge.getInitialGeometry() ?? {
  hull: { x: 0, y: 0, width: 1920, height: 1080 },
  areas: [{ x: 0, y: 0, width: 1920, height: 1080 }],
  panels: [{ x: 0, y: 0, width: 1920, height: 1080 }],
  workAreas: [{ x: 0, y: 0, width: 1920, height: 1080 }],
  primaryIndex: 0,
  topInsetRatio: 0,
};

// 配置与运行时状态同理由主进程下发（渲染端不读盘）。缺失说明 preload/主进程接线断了，
// 硬失败比带着默认值静默跑更容易排查。
const cfg = window.petBridge.getInitialConfig();
if (!cfg) throw new Error('启动配置未下发（主进程 → preload 链路断了）');
const state = window.petBridge.getInitialState() ?? { lastPosition: null, facing: 'left' as const };

// 工作档动画映射与文案指向配置（热更新时随 onConfigChanged 换引用）
let stateAnims = cfg.animations.events;
let texts = cfg.workStatusTexts;

const pet = new Pet(root, geo, cfg, { facing: state.facing, restorePosition: state.lastPosition });

// ---------- tokens 速度样本（主进程只读轮询 ZCode 用量库，经 pet:token-speed 下发） ----------
// 数据面与展示面解耦：样本只是数据，什么时候露脸由下面的工作状态门控决定——
// 数据迟到/没有数据（库不可用等）都不影响状态气泡的表现。live 样本在两次模型调用
// 之间会停留一阵（工具在跑），语义是「最近一次生成速度」，工作档期间一直显示是本意。
// 变量须先于 reportStatus 声明（快照里要带最新读数给 /state）。
let liveSample: TokenSpeedSample | null = null;
let finalSample: TokenSpeedSample | null = null;
let speedEnabled = cfg.tokenSpeed.enabled;

// 初始状态
let status = initialStatus();
pet.say(statusLine(status, texts), 4000);

/** 把当前状态上报给主进程（/state 端点要读它）。 */
const reportStatus = (): void => {
  window.petBridge.reportStatus({
    ok: true,
    state: status.state,
    tool: status.tool,
    error: status.error,
    event: status.event,
    line: statusLine(status, texts),
    at: status.at,
    tokenSpeed: liveSample
      ? {
          phase: liveSample.phase,
          turnKey: liveSample.turnKey,
          tokPerSec: liveSample.tokPerSec,
          tokens: liveSample.tokens,
          at: liveSample.at,
        }
      : null,
  });
};
reportStatus();

// ---------- 空闲行为 ----------
// 空闲链由 pet 内部的 ended 事件驱动（构造时已进入待机段），不再需要外部起定时器。
pet.startDragLoop();

// ---------- 「换个动作」目录（内置 ∪ 用户素材，5.4） ----------
// 合并结果三处消费：右键选择页与 replay()（pet 内部持有）、托盘 play-anim 的中文名、
// /pet play 点名查找。初始用 getUserAnims 拉取（推送可能早于本页监听就绪），之后靠推送。
let menuActions: MenuAction[] = [...MENU_ACTIONS];
const applyUserAnims = (anims: unknown): void => {
  const list = Array.isArray(anims) ? anims.filter((s): s is string => typeof s === 'string') : [];
  menuActions = mergeMenuActions(MENU_ACTIONS, list);
  pet.setMenuActions(menuActions);
};
void window.petBridge.getUserAnims().then(applyUserAnims, () => undefined);
window.petBridge.onUserAnimsChanged(applyUserAnims);

// 非终态的工作档气泡常驻（sticky）；终态/空闲按时长收起。
const isStickyState = (s: WorkState): boolean =>
  s === 'thinking' || s === 'working' || s === 'result' || s === 'waiting';

/** 展示状态气泡：sticky 档常驻并随 tool/task 刷新，done/error 展示 10 秒，idle 4 秒。 */
const showStatusBubble = (): void => {
  const line = statusLine(status, texts);
  if (isStickyState(status.state)) {
    pet.say(line, 0, bubbleKind(status.state), true);
  } else {
    pet.say(line, status.state === 'done' || status.state === 'error' ? 10000 : 4000, bubbleKind(status.state));
  }
};

// ---------- tokens 速度角标（展示门控） ----------
// sticky 档显示实时速度（「⚡ 42 tok/s」）；done 档显示收工定格（「⚡ 20k tok · 28 tok/s」，
// 轮均含工具时间，是诚实均值）；其余档位隐藏。样本比状态晚到也没关系——两条路径
// （事件 → 状态变化、样本 → IPC）都会触发 updateSpeedBadge，谁后到谁补刷新。
const updateSpeedBadge = (): void => {
  if (!speedEnabled) {
    pet.setSpeedBadge(null);
    return;
  }
  if (isStickyState(status.state)) {
    const s = liveSample;
    pet.setSpeedBadge(s && s.tokPerSec !== null ? `⚡ ${formatSpeed(s.tokPerSec)}` : null);
  } else if (status.state === 'done') {
    const s = finalSample;
    pet.setSpeedBadge(s ? `⚡ ${formatTokens(s.tokens)} tok · ${formatSpeed(s.tokPerSec)}` : null);
  } else {
    pet.setSpeedBadge(null);
  }
};

window.petBridge.onTokenSpeed((sample) => {
  if (sample.phase === 'final') {
    finalSample = sample;
  } else {
    // 新一轮开始：上一轮的定格作废（turnKey 变化即换轮）
    if (finalSample && finalSample.turnKey !== sample.turnKey) finalSample = null;
    liveSample = sample;
  }
  updateSpeedBadge();
  // 样本到达也补一次状态上报：/state 的 tokenSpeed 才是活的（否则它只在事件时刷新，
  // 两次事件之间拿到的永远是旧读数）。频率 = 每次模型调用一条 IPC，可忽略。
  reportStatus();
});

// ---------- ZCode 事件流 ----------
let lastBubbleLine = statusLine(status, texts);

window.petBridge.onZcodeEvent((event, payload) => {
  const prev = status.state;
  status = reduceEvent(status, event, payload);

  // **先上报再决定要不要打断动画**。
  // 上报的是"当前在干什么"（工具名可能变了），动画是"要不要换表情"，两者不是一回事：
  // 同状态重复（成对的 Pre/PostToolUse）不换表情，但状态里的 tool/at 必须刷新，
  // 否则 /state 会一直返回上一轮的工具名。
  reportStatus();
  // 状态档位可能变了，速度角标跟着门控走（早退路径也要刷，所以放在 return 之前）
  updateSpeedBadge();

  // 同状态重复不打断当前动画；但任务详情变了要刷新常驻气泡（工具换了/待办推进了）
  const line = statusLine(status, texts);
  if (!shouldInterrupt(prev, status.state)) {
    if (line !== lastBubbleLine && isStickyState(status.state)) {
      lastBubbleLine = line;
      showStatusBubble();
    }
    return;
  }
  lastBubbleLine = line;

  // **先改 workMode，再决定播什么**。顺序反了会留死窗：回 idle 档时若还锁着
  // workMode，enterIdle 会直接 return（它拒绝在工作状态播空闲链），而此刻正在播的
  // 工作动画恰好刚 ended（重播循环的间隙），之后就没有任何动画在播了——宠物僵住。
  const workStates = isStickyState(status.state);
  if (workStates) {
    pet.setWorkMode(true, stateAnims[status.state]);
  } else {
    pet.setWorkMode(false);
  }

  // 空闲档不能直接 play：循环素材不触发 ended，空闲链会断——走 enterIdle 恢复链
  if (status.state === 'idle') {
    pet.enterIdle();
  } else {
    const anim = stateAnims[status.state];
    pet.play(anim, status.state === 'done' || status.state === 'error');
  }

  showStatusBubble();

  // 等待批准 / 出错：额外给个视觉强调（Q 弹一下，用户更容易注意到）
  if (status.state === 'waiting') pet.squash(0.8, 240);
  if (status.state === 'error') pet.squash(0.7, 240);
});

// ---------- 动作点播（来自 /pet 斜命令；设置页「预览」也走这条通道） ----------
window.petBridge.onAct((action, label) => {
  // 「preview <动画名>」：设置页清单预览。主进程已校验素材存在，按名直放——
  // 不经点播目录查找（内置非目录动作 idle/fail/move-* 等也要能预览）；
  // 气泡用主进程附带的显示名（含功能位动画的中文名），缺省回落动画名，
  // 播完经 onAnimEnded 自然回链，与手动点播同语义
  if (action.startsWith('preview ')) {
    const anim = action.slice('preview '.length).trim();
    if (anim) pet.playAction(anim, label || anim);
    return;
  }
  switch (action) {
    case 'hello':
      pet.play('wave', true);
      pet.say('你好呀', 2500);
      break;
    case 'dance':
      pet.play('jump', true);
      pet.say('看我跳舞！', 2500);
      break;
    case 'sleep':
      pet.play('sleep-loop', true);
      pet.say('那我先眯一会儿……', 2500);
      break;
    case 'work':
      pet.play('reviewing', true);
      pet.say('开工！', 2500);
      break;
    case 'wait':
      pet.play('waiting', true);
      pet.say('等你点头呢', 2500);
      break;
    case 'celebrate':
      pet.play('jump', true);
      pet.say('搞定！', 2500);
      break;
    case 'flip':
      pet.flipFacing();
      pet.say('咦，这边？', 2000);
      break;
    case 'replay':
      pet.replay();
      break;
    case 'reset':
      pet.resetPosition();
      pet.say('回原位啦', 2000);
      break;
    default: {
      // 「play <动画名>」：按点播目录点名（中文名或动画名都认，用户素材的名字两者同值）
      if (action.startsWith('play ')) {
        const key = action.slice(5).trim();
        const def = menuActions.find((a) => a.anim === key || a.label === key);
        if (def) {
          pet.playAction(def.anim, def.label);
          break;
        }
      }
      pet.play('wave', true);
      pet.say('？', 2000);
    }
  }
});

/** 状态 → 气泡配色。 */
function bubbleKind(state: WorkState): string {
  switch (state) {
    case 'waiting':
      return 'is-waiting';
    case 'error':
      return 'is-error';
    case 'done':
      return 'is-done';
    default:
      return '';
  }
}

// ---------- 托盘动作 ----------
window.petBridge.onTrayAction((action, anim) => {
  switch (action) {
    case 'reset-position':
      pet.resetPosition();
      break;
    case 'replay':
      pet.replay();
      break;
    case 'play-anim': {
      // 「换个动作」子菜单点名：气泡用目录里的中文名当确认；
      // 用户动画名与显示名同值，查不到说明扫描列表已过期，忽略本次点播
      const def = menuActions.find((a) => a.anim === anim);
      if (def) pet.playAction(def.anim, def.label);
      break;
    }
    case 'flip-facing':
      pet.flipFacing();
      break;
    case 'toggle-visible':
      // 窗口显隐由主进程管，这里不需要动
      break;
    case 'quit':
      break;
  }
});

// ---------- 显示器几何更新 ----------
window.petBridge.onDisplays((next) => {
  pet.updateGeometry(next as Parameters<Pet['updateGeometry']>[0]);
});

// ---------- 配置热更新（设置页保存/托盘重载） ----------
window.petBridge.onConfigChanged((next) => {
  pet.applyConfig(next);
  stateAnims = next.animations.events;
  texts = next.workStatusTexts;
  speedEnabled = next.tokenSpeed.enabled;
  // 常驻气泡按新文案立即刷新（下一事件自然会用新值，这里管当下正在显示的这条）
  if (isStickyState(status.state)) showStatusBubble();
  updateSpeedBadge(); // 关开关立即生效，不必等下一个事件/样本
});
