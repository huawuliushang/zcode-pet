/**
 * 多显示器几何：把"桌面"建模为**工作区矩形的并集**，而不是它们的外接矩形。
 *
 * 为什么必须是并集：显示器摆放不规则时（副屏竖置且上下都超出主屏、屏幕错位排列等），
 * 外接矩形里会出现大片不属于任何显示器的**空洞**。以外接矩形为边界的漫游/抛掷/角落定位
 * 会把宠物放进空洞里——用户完全看不到它。
 *
 * 坐标系：本文件所有函数与调用方同坐标系（桌面端 = 视口相对坐标 = 屏幕坐标 − 视口原点）。
 */
import type { Rect } from './types.ts';

/** 矩形右缘（不含） */
export const rectRight = (r: Rect): number => r.x + r.width;
/** 矩形下缘（不含） */
export const rectBottom = (r: Rect): number => r.y + r.height;

/** 外接矩形：视口仍取它（坐标系原点与比例换算基准），但**边界判定一律走并集**。 */
export const boundingRect = (rects: Rect[]): Rect => {
  if (rects.length === 0) return { x: 0, y: 0, width: 0, height: 0 };
  let x0 = Infinity;
  let y0 = Infinity;
  let x1 = -Infinity;
  let y1 = -Infinity;
  for (const r of rects) {
    x0 = Math.min(x0, r.x);
    y0 = Math.min(y0, r.y);
    x1 = Math.max(x1, rectRight(r));
    y1 = Math.max(y1, rectBottom(r));
  }
  return { x: x0, y: y0, width: x1 - x0, height: y1 - y0 };
};

/** 点是否落在矩形内（右/下缘不含） */
export const pointInRect = (r: Rect, x: number, y: number): boolean =>
  x >= r.x && x < rectRight(r) && y >= r.y && y < rectBottom(r);

/** 点被哪块屏覆盖；无则 null。重叠时取列表中第一块。 */
export const rectAtPoint = (rects: Rect[], x: number, y: number): Rect | null => {
  for (const r of rects) if (pointInRect(r, x, y)) return r;
  return null;
};

/** 同上，返回下标（−1 = 无覆盖） */
export const indexAtPoint = (rects: Rect[], x: number, y: number): number => {
  for (let i = 0; i < rects.length; i++) if (pointInRect(rects[i], x, y)) return i;
  return -1;
};

/** 点到矩形的最短距离平方（点在矩形内为 0） */
export const distToRectSq = (r: Rect, x: number, y: number): number => {
  const dx = Math.max(r.x - x, 0, x - rectRight(r));
  const dy = Math.max(r.y - y, 0, y - rectBottom(r));
  return dx * dx + dy * dy;
};

/** 离点最近的屏下标（并集非空时恒有解；空列表返回 −1）。 */
export const nearestIndex = (rects: Rect[], x: number, y: number): number => {
  let best = -1;
  let bestD = Infinity;
  for (let i = 0; i < rects.length; i++) {
    const d = distToRectSq(rects[i], x, y);
    if (d < bestD) {
      bestD = d;
      best = i;
    }
  }
  return best;
};

/** 把点夹进指定矩形（右/下缘留 1px） */
export const clampPointInRect = (r: Rect, x: number, y: number): { x: number; y: number } => ({
  x: Math.min(Math.max(x, r.x), rectRight(r) - 1),
  y: Math.min(Math.max(y, r.y), rectBottom(r) - 1),
});

/** 把点夹进并集：已在并集内原样返回，否则夹进最近的那块屏。 */
export const clampPointToRegion = (rects: Rect[], x: number, y: number): { x: number; y: number } => {
  if (rectAtPoint(rects, x, y)) return { x, y };
  const i = nearestIndex(rects, x, y);
  return i < 0 ? { x, y } : clampPointInRect(rects[i], x, y);
};

/** 把一组矩形整体平移（屏幕坐标 → 视口相对坐标） */
export const translateRects = (rects: Rect[], dx: number, dy: number): Rect[] =>
  rects.map((r) => ({ x: r.x + dx, y: r.y + dy, width: r.width, height: r.height }));

/**
 * 窗口与某块屏的交集，转成**窗口局部坐标**（原点 = 窗口左上角）；无交集返回 null。
 *
 * 桌宠窗口为给气泡留空间会向四周外扩（WINDOW_MARGIN_RATIO × 宠物尺寸），宠物贴屏幕边时
 * 外扩区在屏幕外——OS 会裁掉落在屏幕外的部分。右键菜单这类**要点的 UI** 只按窗口边界
 * 夹取会掉进出屏区（表现为：宠物在右下角右键，菜单下半截点不到），必须夹进这个交集里。
 */
export const windowViewport = (win: Rect, area: Rect): Rect | null => {
  const x0 = Math.max(win.x, area.x);
  const y0 = Math.max(win.y, area.y);
  const x1 = Math.min(rectRight(win), rectRight(area));
  const y1 = Math.min(rectBottom(win), rectBottom(area));
  if (x1 <= x0 || y1 <= y0) return null;
  return { x: x0 - win.x, y: y0 - win.y, width: x1 - x0, height: y1 - y0 };
};
