//! zcode-pet 共享契约类型。
//!
//! 原计划 `PetCommandMap`（主进程 → 渲染端的 IPC 指令集）不移植：Electron 的
//! main/renderer 是两个进程，那批 `pet:set-bounds` / `pet:input-busy` 消息是给
//! IPC 用的；纯 Rust 单进程后这些变成函数调用，IPC 契约层整体消失
//! （RUST-REWRITE.md §4.2）。[`TrayAction`] 保留——托盘仍是异步事件源。

/// ZCode 的七个 hook 事件（与 ZCode 客户端的实现严格对齐，不要自造名字）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ZCodeHookEvent {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PermissionRequest,
    PostToolUse,
    PostToolUseFailure,
    Stop,
}

impl ZCodeHookEvent {
    /// 线格式名（snake_case 的 `hook_event_name` 值）；桥白名单也按这七个字符串比对。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::PreToolUse => "PreToolUse",
            Self::PermissionRequest => "PermissionRequest",
            Self::PostToolUse => "PostToolUse",
            Self::PostToolUseFailure => "PostToolUseFailure",
            Self::Stop => "Stop",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "SessionStart" => Self::SessionStart,
            "UserPromptSubmit" => Self::UserPromptSubmit,
            "PreToolUse" => Self::PreToolUse,
            "PermissionRequest" => Self::PermissionRequest,
            "PostToolUse" => Self::PostToolUse,
            "PostToolUseFailure" => Self::PostToolUseFailure,
            "Stop" => Self::Stop,
            _ => return None,
        })
    }
}

/// 桌宠的"工作状态"——把 ZCode 的事件流归约成有限档位。
///
/// 为什么不直接把 hook 事件当状态：ZCode 的事件是"动作"（PreToolUse / PostToolUse），
/// 而桌宠需要的是"持续状态"（正在思考 / 正在干活 / 在等你批准 / 出错了）。
/// 中间这层归约是本项目的核心价值——它决定了宠物在什么时刻露出什么表情
/// （归约本体在 [`crate::zcode_state`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkState {
    /// 空闲：没有 ZCode 在跑
    Idle,
    /// 刚收到你的提问，正在理解要做什么
    Thinking,
    /// 正在调用工具干活
    Working,
    /// 工具干完一步，正在整理结果（PreToolUse 与 PreToolUse 之间的间隙）
    Result,
    /// 在等你批准（权限请求）——宠物会举牌子提醒你
    Waiting,
    /// 工具失败了
    Error,
    /// 一轮结束
    Done,
}

/// 配置/文案层的七档键序（与 assets/config.default.jsonc 的键严格一致）。
pub const WORK_STATES: [WorkState; 7] = [
    WorkState::Idle,
    WorkState::Thinking,
    WorkState::Working,
    WorkState::Result,
    WorkState::Waiting,
    WorkState::Error,
    WorkState::Done,
];

impl WorkState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Thinking => "thinking",
            Self::Working => "working",
            Self::Result => "result",
            Self::Waiting => "waiting",
            Self::Error => "error",
            Self::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        WORK_STATES.iter().copied().find(|w| w.as_str() == s)
    }
}

/// 矩形（DIP / 工作区坐标）。TS 版注释里写"物理像素"是历史口误，
/// 实际全程 DIP（RUST-REWRITE.md §3.5 已勘误），Rust 侧统一为 DIP。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    #[inline]
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { x, y, width, height }
    }
}

/// 桌面几何（由主侧的显示器枚举层填充）。
///
/// hull = 全部显示器工作区的外接矩形（坐标系原点 + 比例换算基准）；
/// areas = 逐显示器工作区（**边界判定一律走这个并集**，不是外接矩形——不规则多屏布局下
/// 外接矩形里有大片空洞，宠物走进去用户就看不见了）；
/// panels = 逐显示器完整面板（含任务栏区），抛掷越界探测用。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DesktopGeometry {
    pub hull: Rect,
    pub areas: Vec<Rect>,
    pub panels: Vec<Rect>,
    pub work_areas: Vec<Rect>,
    pub primary_index: usize,
    /// 主屏工作区上沿相对视口的比例（0 = 贴着顶）
    pub top_inset_ratio: f64,
}

/// 托盘菜单动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ToggleVisible,
    ResetPosition,
    Replay,
    FlipFacing,
    /// 播放指定动画（附带动画名，「换个动作」子菜单用）。
    PlayAnim,
    Quit,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 事件名线格式与解析互逆() {
        for e in [
            ZCodeHookEvent::SessionStart,
            ZCodeHookEvent::UserPromptSubmit,
            ZCodeHookEvent::PreToolUse,
            ZCodeHookEvent::PermissionRequest,
            ZCodeHookEvent::PostToolUse,
            ZCodeHookEvent::PostToolUseFailure,
            ZCodeHookEvent::Stop,
        ] {
            assert_eq!(ZCodeHookEvent::parse(e.as_str()), Some(e));
        }
        assert_eq!(ZCodeHookEvent::parse("Unknown"), None);
    }

    #[test]
    fn 七档状态键集合() {
        let keys: Vec<&str> = WORK_STATES.iter().map(|w| w.as_str()).collect();
        assert_eq!(
            keys,
            vec!["idle", "thinking", "working", "result", "waiting", "error", "done"]
        );
    }
}
