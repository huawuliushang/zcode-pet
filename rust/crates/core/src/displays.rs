//! 多显示器几何：把"桌面"建模为**工作区矩形的并集**，而不是它们的外接矩形。
//!
//! 为什么必须是并集：显示器摆放不规则时（副屏竖置且上下都超出主屏、屏幕错位排列等），
//! 外接矩形里会出现大片不属于任何显示器的**空洞**。以外接矩形为边界的漫游/抛掷/角落定位
//! 会把宠物放进空洞里——用户完全看不到它。
//!
//! 坐标系：本文件所有函数与调用方同坐标系（桌面端 = 屏幕 DIP 坐标；窗口局部函数
//! 以窗口左上角为原点）。

use crate::types::Rect;

/// 矩形右缘（不含）
pub fn rect_right(r: &Rect) -> f64 {
    r.x + r.width
}
/// 矩形下缘（不含）
pub fn rect_bottom(r: &Rect) -> f64 {
    r.y + r.height
}

/// 外接矩形：视口仍取它（坐标系原点与比例换算基准），但**边界判定一律走并集**。
pub fn bounding_rect(rects: &[Rect]) -> Rect {
    if rects.is_empty() {
        return Rect::default();
    }
    let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for r in rects {
        x0 = x0.min(r.x);
        y0 = y0.min(r.y);
        x1 = x1.max(rect_right(r));
        y1 = y1.max(rect_bottom(r));
    }
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

/// 点是否落在矩形内（右/下缘不含）
pub fn point_in_rect(r: &Rect, x: f64, y: f64) -> bool {
    x >= r.x && x < rect_right(r) && y >= r.y && y < rect_bottom(r)
}

/// 点被哪块屏覆盖；无则 None。重叠时取列表中第一块。
pub fn rect_at_point(rects: &[Rect], x: f64, y: f64) -> Option<Rect> {
    rects.iter().copied().find(|r| point_in_rect(r, x, y))
}

/// 同上，返回下标（None = 无覆盖）
pub fn index_at_point(rects: &[Rect], x: f64, y: f64) -> Option<usize> {
    rects.iter().position(|r| point_in_rect(r, x, y))
}

/// 点到矩形的最短距离平方（点在矩形内为 0）
pub fn dist_to_rect_sq(r: &Rect, x: f64, y: f64) -> f64 {
    let dx = (r.x - x).max(0.0).max(x - rect_right(r));
    let dy = (r.y - y).max(0.0).max(y - rect_bottom(r));
    dx * dx + dy * dy
}

/// 离点最近的屏下标（并集非空时恒有解；空列表返回 None）。
pub fn nearest_index(rects: &[Rect], x: f64, y: f64) -> Option<usize> {
    let mut best = None;
    let mut best_d = f64::INFINITY;
    for (i, r) in rects.iter().enumerate() {
        let d = dist_to_rect_sq(r, x, y);
        if d < best_d {
            best_d = d;
            best = Some(i);
        }
    }
    best
}

/// 把点夹进指定矩形（右/下缘留 1px）
pub fn clamp_point_in_rect(r: &Rect, x: f64, y: f64) -> (f64, f64) {
    (x.clamp(r.x, rect_right(r) - 1.0), y.clamp(r.y, rect_bottom(r) - 1.0))
}

/// 把点夹进并集：已在并集内原样返回，否则夹进最近的那块屏。
pub fn clamp_point_to_region(rects: &[Rect], x: f64, y: f64) -> (f64, f64) {
    if rect_at_point(rects, x, y).is_some() {
        return (x, y);
    }
    match nearest_index(rects, x, y) {
        Some(i) => clamp_point_in_rect(&rects[i], x, y),
        None => (x, y),
    }
}

/// 把一组矩形整体平移（屏幕坐标 → 视口相对坐标）
pub fn translate_rects(rects: &[Rect], dx: f64, dy: f64) -> Vec<Rect> {
    rects
        .iter()
        .map(|r| Rect::new(r.x + dx, r.y + dy, r.width, r.height))
        .collect()
}

/// 窗口与某块屏的交集，转成**窗口局部坐标**（原点 = 窗口左上角）；无交集返回 None。
///
/// 桌宠窗口为给气泡留空间会向四周外扩（WINDOW_MARGIN_RATIO × 宠物尺寸），宠物贴屏幕边时
/// 外扩区在屏幕外——OS 会裁掉落在屏幕外的部分。右键菜单这类**要点的 UI** 只按窗口边界
/// 夹取会掉进出屏区（表现为：宠物在右下角右键，菜单下半截点不到），必须夹进这个交集里。
pub fn window_viewport(win: &Rect, area: &Rect) -> Option<Rect> {
    let x0 = win.x.max(area.x);
    let y0 = win.y.max(area.y);
    let x1 = rect_right(win).min(rect_right(area));
    let y1 = rect_bottom(win).min(rect_bottom(area));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(Rect::new(x0 - win.x, y0 - win.y, x1 - x0, y1 - y0))
}

#[cfg(test)]
mod tests {
    use super::*;

    // 真实形态锚点：默认宠物 462 DIP、外扩 0.5×462=231 → 窗口 924×722
    // （DEFAULT_PET_SIZE / WINDOW_MARGIN_RATIO / 16:9 画布）；主屏工作区按 1920×1040。
    const AREA: Rect = Rect::new(0.0, 0.0, 1920.0, 1040.0);

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect::new(x, y, w, h)
    }

    #[test]
    fn window_viewport_窗口全在屏内_整窗局部原点00() {
        let win = rect(500.0, 300.0, 924.0, 722.0);
        assert_eq!(window_viewport(&win, &AREA), Some(rect(0.0, 0.0, 924.0, 722.0)));
    }

    #[test]
    fn window_viewport_贴右下角_只剩左上可见区() {
        // 宠物包围盒贴工作区右下角 (1458, 780)，窗口原点 = 包围盒 − 231 外扩
        let win = rect(1458.0 - 231.0, 780.0 - 231.0, 924.0, 722.0);
        assert_eq!(window_viewport(&win, &AREA), Some(rect(0.0, 0.0, 693.0, 491.0)));
    }

    #[test]
    fn window_viewport_贴左上角_可见区带正的局部偏移() {
        let win = rect(-400.0, -300.0, 924.0, 722.0);
        assert_eq!(window_viewport(&win, &AREA), Some(rect(400.0, 300.0, 524.0, 422.0)));
    }

    #[test]
    fn window_viewport_只右缘出屏_宽度被裁高度完整() {
        let win = rect(1500.0, 100.0, 924.0, 722.0);
        assert_eq!(window_viewport(&win, &AREA), Some(rect(0.0, 0.0, 420.0, 722.0)));
    }

    #[test]
    fn window_viewport_无交集或擦边返回_none() {
        assert_eq!(window_viewport(&rect(2000.0, 0.0, 100.0, 100.0), &AREA), None);
        // 右缘恰好贴上屏幕右缘（交集退化成线）也按无交集处理
        assert_eq!(window_viewport(&rect(1920.0, 100.0, 100.0, 100.0), &AREA), None);
    }

    #[test]
    fn 并集与最近屏的基本行为() {
        let a = rect(0.0, 0.0, 1920.0, 1040.0);
        let b = rect(1920.0, -200.0, 1080.0, 1240.0);
        let rects = [a, b];
        assert_eq!(index_at_point(&rects, 2000.0, 0.0), Some(1));
        assert_eq!(index_at_point(&rects, 1900.0, 0.0), Some(0));
        // 外接矩形中点在两屏之间无空洞时仍属于某屏；空洞场景用错位屏验证
        let c = rect(0.0, 0.0, 1000.0, 500.0);
        let d = rect(2000.0, 0.0, 1000.0, 500.0);
        let hole = [c, d];
        assert_eq!(index_at_point(&hole, 1500.0, 100.0), None);
        assert_eq!(nearest_index(&hole, 1500.0, 100.0), Some(0));
        assert_eq!(nearest_index(&[], 1.0, 1.0), None);
        // 夹回并集：点在空洞里 → 夹进最近屏（c）的右缘内 1px
        assert_eq!(clamp_point_to_region(&hole, 1500.0, 100.0), (999.0, 100.0));
    }
}
