//! 移动几何与角落定位：纯计算（无渲染依赖），可独立单测。
//!
//! 坐标语义：移动规划归一化为视口比例（ratio），px 换算由调用方完成；
//! 角落定位返回宠物根节点左上角的像素坐标。

use crate::displays::rect_at_point;
use crate::rng::Rng;
use crate::types::Rect;

/// 一次移动的几何参数（比例坐标）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovePlan {
    pub start_ratio: f64,
    pub start_y_ratio: f64,
    pub target_ratio: f64,
    pub total_ratio: f64,
}

/// 计算一次移动的起点/终点比例坐标；目标越出视口边缘（含边距）时返回 None。
///
/// side_allow = 左右透明边余量（视频画布内宠物身体居中、两侧透明）：边界按"身体"贴边
/// 而不是按"整个视频盒"贴边——宠物能走到屏幕边缘，但身体永不越界（不会漫游到屏幕外丢失）。
///
/// areas 传入时（桌面多显示器）边界改判**工作区并集**而不是视口外接矩形。
#[allow(clippy::too_many_arguments)]
pub fn plan_move(
    rng: &mut dyn Rng,
    cx: f64,
    cy: f64,
    w: f64,
    h: f64,
    dir: f64,
    min_dist: i64,
    max_dist: i64,
    margin: f64,
    half_w: f64,
    side_allow: Option<f64>,
    areas: Option<&[Rect]>,
) -> Option<MovePlan> {
    let side = side_allow.unwrap_or(0.0);
    let distance = crate::pickers::random_between(rng, min_dist, max_dist) as f64;
    let target = cx + dir * distance;
    if let Some(areas) = areas.filter(|a| !a.is_empty()) {
        // 身体左右缘各外扩 margin 后都得落在某块屏上（可以分属不同屏 = 允许骑缝行走）
        let body_half = half_w - side;
        rect_at_point(areas, target - body_half - margin, cy)?;
        rect_at_point(areas, target + body_half + margin, cy)?;
    } else {
        let left_bound = margin + half_w - side;
        let right_bound = w - margin - half_w + side;
        if target < left_bound || target > right_bound {
            return None;
        }
    }
    Some(MovePlan {
        start_ratio: cx / w,
        start_y_ratio: cy / h,
        target_ratio: target / w,
        total_ratio: (target - cx).abs() / w,
    })
}

/// 宠物锚定的角落。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Corner {
    #[serde(rename = "top-left")]
    TopLeft,
    #[serde(rename = "top-right")]
    TopRight,
    #[serde(rename = "bottom-left")]
    BottomLeft,
    #[serde(rename = "bottom-right")]
    BottomRight,
}

/// 角落 + 边距 → 宠物根节点左上角像素坐标。
///
/// area 传入时角落取**那块屏**而不是视口外接矩形——多显示器不规则布局下外接矩形的角落
/// 可能压根不属于任何显示器（实测右倒 T 型双屏：top-left 落在主屏上方的空洞里，
/// 配了该角落的宠物开机即隐身），所以必须传主屏工作区。
pub fn anchor_pixel(corner: Corner, margin_x: f64, margin_y: f64, size: f64, w: f64, h: f64, area: Option<&Rect>) -> (f64, f64) {
    let height = size * 9.0 / 16.0;
    let a = area.copied().unwrap_or(Rect::new(0.0, 0.0, w, h));
    let left = a.x + margin_x;
    let top = a.y + margin_y;
    let right = a.x + a.width - size - margin_x;
    let bottom = a.y + a.height - height - margin_y;
    match corner {
        Corner::TopLeft => (left, top),
        Corner::TopRight => (right, top),
        Corner::BottomLeft => (left, bottom),
        Corner::BottomRight => (right, bottom),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::SeqRng;

    #[test]
    fn plan_move_视口边界内返回比例坐标() {
        // 随机数 0 → 距离 = min(60)，向右
        let p = plan_move(&mut SeqRng::new([0.0]), 500.0, 300.0, 1920.0, 1080.0, 1.0, 60, 220, 20.0, 231.0, Some(0.0), None).expect("应成功");
        assert!((p.start_ratio - 500.0 / 1920.0).abs() < 1e-12);
        assert!((p.target_ratio - 560.0 / 1920.0).abs() < 1e-12);
        assert!((p.total_ratio - 60.0 / 1920.0).abs() < 1e-12);
        assert!((p.start_y_ratio - 300.0 / 1080.0).abs() < 1e-12);
    }

    #[test]
    fn plan_move_越视口边缘返回_none() {
        // 距离 60 向右：600 > 右界 1920-20-231=1669？不会越。改为贴边：cx=1700
        assert!(plan_move(&mut SeqRng::new([0.999]), 1700.0, 300.0, 1920.0, 1080.0, 1.0, 60, 220, 20.0, 231.0, Some(0.0), None).is_none());
        // 向左同理
        assert!(plan_move(&mut SeqRng::new([0.999]), 200.0, 300.0, 1920.0, 1080.0, -1.0, 60, 220, 20.0, 231.0, Some(0.0), None).is_none());
    }

    #[test]
    fn plan_move_areas_按工作区并集判界() {
        // 两屏并排：0-1920 与 1920-3840
        let areas = [Rect::new(0.0, 0.0, 1920.0, 1040.0), Rect::new(1920.0, 0.0, 1920.0, 1040.0)];
        // 目标 2400（骑缝到第二屏）应放行（视口单矩形语义同样放行，但空洞场景只有并集能放行）
        assert!(plan_move(&mut SeqRng::new([0.0]), 2300.0, 500.0, 3840.0, 1040.0, 1.0, 100, 100, 0.0, 231.0, Some(0.0), Some(&areas)).is_some());
        // 空洞：屏 A 0-1000，屏 B 2000-3000，目标 1500 落空洞 → None
        let hole = [Rect::new(0.0, 0.0, 1000.0, 500.0), Rect::new(2000.0, 0.0, 1000.0, 500.0)];
        assert!(plan_move(&mut SeqRng::new([0.0]), 900.0, 100.0, 3000.0, 500.0, 1.0, 600, 600, 0.0, 100.0, Some(0.0), Some(&hole)).is_none());
    }

    #[test]
    fn anchor_pixel_四角锚定基于传入工作区() {
        let area = Rect::new(1920.0, 0.0, 1920.0, 1040.0); // 右屏
        let size = 462.0;
        let h = size * 9.0 / 16.0; // 259.875
        assert_eq!(anchor_pixel(Corner::TopLeft, 10.0, 20.0, size, 3840.0, 1040.0, Some(&area)), (1930.0, 20.0));
        assert_eq!(anchor_pixel(Corner::BottomRight, 10.0, 20.0, size, 3840.0, 1040.0, Some(&area)), (1920.0 + 1920.0 - size - 10.0, 1040.0 - h - 20.0));
        // 不传 area：按 W/H 外接矩形
        assert_eq!(anchor_pixel(Corner::TopLeft, 0.0, 0.0, size, 3840.0, 1040.0, None), (0.0, 0.0));
    }
}
