//! 运行时几何常量 —— 与 640×360 的播放变体强耦合，不作为配置项。
//!
//! 这些值与 dsh-pet 保持一致：zcode-pet 直接复用同一批素材（原 webm / 派生 WebP），
//! 命中区/脚底线必须按同一套画布坐标换算，否则点击位置会偏。

/// thumb 画布高度
pub const CANVAS_H: f64 = 360.0;
/// thumb 画布上"脚底"的 y 坐标（人物站在 y=330 线上）
pub const FEET_Y: f64 = 330.0;
/// thumb 画布宽度（640×360 画布的横轴；命中区按它换算）
pub const CANVAS_W: f64 = 640.0;

/// 点击/拖拽命中矩形（thumb 640×360 像素坐标）
pub const HIT_BOX: HitBox = HitBox {
    x0: 200.0,
    y0: 50.0,
    x1: 440.0,
    y1: 335.0,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitBox {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

/// 拖拽判定阈值（px）。
/// 已知瑕疵（RUST-REWRITE.md §3.5）：渲染端实际用的硬编码是 4px，这个 5 没被用到——
/// Rust 侧保持 4px 行为，本常量只为对齐 TS 常量面而保留。
pub const DRAG_THRESHOLD: f64 = 5.0;

/// 宠物默认尺寸（DIP）。素材是 640×360，按 16:9 缩放。
pub const DEFAULT_PET_SIZE: f64 = 462.0;

/// 窗口四周外扩 = 该比例 × 宠物尺寸：为气泡/弹窗预留显示空间。
/// 外扩区透明且点击穿透（只有身体命中区可交互）。
pub const WINDOW_MARGIN_RATIO: f64 = 0.5;

/// 本地事件桥的端口。
/// 选 7411 是为了避开 dsh-pet 的 7340 段和常见端口；桌宠与 ZCode 插件靠它通信。
pub const BRIDGE_PORT: u16 = 7411;

/// 事件桥监听地址：只绑回环，绝不对外暴露。
pub const BRIDGE_HOST: &str = "127.0.0.1";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 锚点数字与_ts_侧一致() {
        // RUST-REWRITE.md §4.5 钉住的契约数字，一个都不许动
        assert_eq!(CANVAS_H, 360.0);
        assert_eq!(FEET_Y, 330.0);
        assert_eq!(HIT_BOX, HitBox { x0: 200.0, y0: 50.0, x1: 440.0, y1: 335.0 });
        assert_eq!(DEFAULT_PET_SIZE, 462.0);
        assert_eq!(WINDOW_MARGIN_RATIO, 0.5);
        assert_eq!(BRIDGE_PORT, 7411);
    }
}
