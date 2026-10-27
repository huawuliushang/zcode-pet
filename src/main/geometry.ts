/**
 * 桌面几何：把 Electron 的 screen API 换算成"渲染端 CSS 像素"坐标系。
 *
 * 坐标系约定（**整个项目只有这两个收口点做换算**，其它地方一律 CSS 像素）：
 *   - 主进程侧：物理像素（screen.getAllDisplays 返回的就是物理像素）
 *   - 渲染端侧：CSS 像素（DIP），主进程对窗口做了 setZoomFactor(scale) 后一致
 *
 * 为什么要分两套：Windows 上显示缩放（125%/150%）会让物理像素与 CSS 像素不等。
 * 渲染端拿到的 DOM 度量、鼠标事件坐标全是 CSS 像素；主进程算窗口 bounds 用物理像素。
 * 两者混用会让宠物在高分屏上偏移半个身位。
 */
import { screen } from 'electron';
import type { DesktopGeometry, Rect } from '../shared/types.ts';

/** 取主显示器的缩放比（Windows: screen.getPrimaryDisplay().scaleFactor）。 */
export const primaryScale = (): number => {
  try {
    const s = screen.getPrimaryDisplay().scaleFactor;
    return Number.isFinite(s) && s > 0 ? s : 1;
  } catch {
    return 1;
  }
};

/**
 * 采集当前桌面几何。
 *
 * 返回的坐标全是**屏幕物理像素**（不是视口相对坐标）——主进程与渲染端之间直接用绝对坐标，
 * 中间不做原点平移，避免两处各减一次原点导致的偏移。
 *
 * areas = 逐显示器**工作区**（去掉任务栏）：宠物的活动边界。
 * panels = 逐显示器**完整面板**（含任务栏区）：抛掷越界探测用——
 *   任务栏在接缝处挖掉的条带不当墙，否则上下叠放的屏之间永远穿不过去。
 */
export const collectGeometry = (): DesktopGeometry => {
  const displays = screen.getAllDisplays();
  const primary = screen.getPrimaryDisplay();

  const areas: Rect[] = [];
  const panels: Rect[] = [];
  const workAreas: Rect[] = [];

  for (const d of displays) {
    const b = d.bounds;
    const w = d.workArea;
    panels.push({ x: b.x, y: b.y, width: b.width, height: b.height });
    workAreas.push({ x: w.x, y: w.y, width: w.width, height: w.height });
    areas.push({ x: w.x, y: w.y, width: w.width, height: w.height });
  }

  // 外接矩形（视口基准）
  let x0 = Infinity;
  let y0 = Infinity;
  let x1 = -Infinity;
  let y1 = -Infinity;
  for (const r of areas) {
    x0 = Math.min(x0, r.x);
    y0 = Math.min(y0, r.y);
    x1 = Math.max(x1, r.x + r.width);
    y1 = Math.max(y1, r.y + r.height);
  }
  const hull: Rect =
    areas.length > 0 ? { x: x0, y: y0, width: x1 - x0, height: y1 - y0 } : { x: 0, y: 0, width: 1920, height: 1080 };

  const primaryIndex = Math.max(
    0,
    displays.findIndex((d) => d.id === primary.id),
  );

  // 主屏工作区上沿相对外接矩形顶部的比例（0 = 贴着顶）
  const primaryWork = workAreas[primaryIndex];
  const topInsetRatio = primaryWork && hull.height > 0 ? (primaryWork.y - hull.y) / hull.height : 0;

  return {
    hull,
    areas,
    panels,
    workAreas,
    primaryIndex,
    topInsetRatio,
  };
};
