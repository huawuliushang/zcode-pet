/**
 * 运行时几何常量 —— 与 640×360 的播放变体强耦合，不作为配置项。
 *
 * 这些值与 dsh-pet 保持一致：zcode-pet 直接复用同一批 webm 素材，
 * 命中区/脚底线必须按同一套画布坐标换算，否则点击位置会偏。
 */

/** thumb 画布高度 */
export const CANVAS_H = 360;
/** thumb 画布上"脚底"的 y 坐标（人物站在 y=330 线上） */
export const FEET_Y = 330;
/** 点击/拖拽命中矩形（thumb 640×360 像素坐标） */
export const HIT_BOX = { x0: 200, y0: 50, x1: 440, y1: 335 };
/** 拖拽判定阈值（px） */
export const DRAG_THRESHOLD = 5;

/** 宠物默认尺寸（DIP）。素材是 640×360，按 16:9 缩放。 */
export const DEFAULT_PET_SIZE = 462;

/**
 * 窗口四周外扩 = 该比例 × 宠物尺寸：为气泡/弹窗预留显示空间。
 * 外扩区透明且点击穿透（只有身体命中区可交互）。
 */
export const WINDOW_MARGIN_RATIO = 0.5;

/** 播放动画扩展名：VP9-alpha webm，Electron(Chromium) 直接透明播放。 */
export const ANIMATION_EXT = '.webm';

/**
 * 本地事件桥的端口。
 *
 * 选 7411 是为了避开 dsh-pet 的 7340 段和常见端口；桌宠与 ZCode 插件靠它通信。
 */
export const BRIDGE_PORT = 7411;

/** 事件桥监听地址：只绑回环，绝不对外暴露。 */
export const BRIDGE_HOST = '127.0.0.1';
