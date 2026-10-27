import type { PetConfig, PetFacing } from './config.ts';

/**
 * zcode-pet 共享类型 —— 宿主侧（Electron 主进程）与渲染侧（preload/renderer）共用的契约。
 *
 * 这层是纯类型，不含运行时逻辑，可以安全地被任何一端 import。
 * 工作档动画名与文案不在这里：它们是**配置**（assets/config.default.jsonc），
 * 代码里只认类型（WorkState），值由配置层下发。
 */

/** ZCode 的七个 hook 事件（与 ZCode 客户端的实现严格对齐，不要自造名字）。 */
export type ZCodeHookEvent =
  | 'SessionStart'
  | 'UserPromptSubmit'
  | 'PreToolUse'
  | 'PermissionRequest'
  | 'PostToolUse'
  | 'PostToolUseFailure'
  | 'Stop';

/**
 * 桌宠的"工作状态"——把 ZCode 的事件流归约成有限档位。
 *
 * 为什么不直接把 hook 事件当状态：ZCode 的事件是"动作"（PreToolUse / PostToolUse），
 * 而桌宠需要的是"持续状态"（正在思考 / 正在干活 / 在等你批准 / 出错了）。
 * 中间这层归约是本项目的核心价值——它决定了宠物在什么时刻露出什么表情。
 */
export type WorkState =
  /** 空闲：没有 ZCode 在跑 */
  | 'idle'
  /** 刚收到你的提问，正在理解要做什么 */
  | 'thinking'
  /** 正在调用工具干活 */
  | 'working'
  /** 工具干完一步，正在整理结果（PreToolUse 与 PreToolUse 之间的间隙） */
  | 'result'
  /** 在等你批准（权限请求）——宠物会举牌子提醒你 */
  | 'waiting'
  /** 工具失败了 */
  | 'error'
  /** 一轮结束 */
  | 'done';

/** 桌面几何：单块显示器的工作区（物理像素）。 */
export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/**
 * 主进程下发给渲染端的桌面几何。
 *
 * hull = 全部显示器工作区的外接矩形（坐标系原点 + 比例换算基准）；
 * areas = 逐显示器工作区（**边界判定一律走这个并集**，不是外接矩形——不规则多屏布局下
 * 外接矩形里有大片空洞，宠物走进去用户就看不见了）；
 * panels = 逐显示器完整面板（含任务栏区），抛掷越界探测用。
 */
export interface DesktopGeometry {
  hull: Rect;
  areas: Rect[];
  panels: Rect[];
  workAreas: Rect[];
  primaryIndex: number;
  /** 主屏工作区上沿相对视口的比例（0 = 贴着顶） */
  topInsetRatio: number;
}

/** 主进程 → 渲染端的窗口控制指令。 */
export interface PetCommandMap {
  /** 宠物包围盒移到指定屏幕坐标 */
  'pet:set-bounds': {
    x: number;
    y: number;
    width: number;
    height: number;
    /** 包围盒左上角（工作区坐标）——碰撞站场登记用 */
    boxX: number;
    boxY: number;
    /** 包围盒宽（宠物尺寸） */
    size: number;
    /** 底部垫高 */
    bottomPad: number;
    /** 当前速度（飞行中实时值，静止/拖拽为 0） */
    vx: number;
    vy: number;
    /** 窗口四周外扩余量（DIP），主进程据此算命中区 */
    marginL: number;
    marginT: number;
  };
  /** 点击穿透开关 */
  'pet:set-interactive': { interactive: boolean };
  /** 渲染端正在占用鼠标输入（拖拽/菜单/弹窗） */
  'pet:input-busy': { busy: boolean };
  /** 托盘菜单动作（play-anim 时 anim 带要播的动画名）。 */
  'pet:tray-action': { action: TrayAction; anim?: string };
  /** 主进程下发新配置（设置页保存/恢复默认/托盘重载后），payload = 合并后的完整配置。 */
  'pet:reload': PetConfig;
  /** 渲染端上报朝向变化（主进程写进 state.json 做持久化）。 */
  'pet:facing': { facing: PetFacing };
}

/** 托盘菜单动作。 */
export type TrayAction =
  | 'toggle-visible'
  | 'reset-position'
  | 'replay'
  | 'flip-facing'
  /** 播放指定动画（anim 字段带动画名，「换个动作」子菜单用）。 */
  | 'play-anim'
  | 'quit';
