//! ZCode 事件 → 桌宠工作状态的归约层。**本项目最核心的逻辑。**
//!
//! 为什么要这层：ZCode 的 hook 事件是"动作"语义（PreToolUse / PostToolUse 成对出现），
//! 而桌宠需要表达的是"持续状态"（正在思考 / 正在干活 / 在等你批准 / 出错了）。
//! 直接把 hook 事件名映射成动画会有两个问题：
//!   1. 一次任务里 PreToolUse/PostToolUse 会触发几十次，宠物会疯狂抖动；
//!   2. "等你批准"这个最该被看见的时刻（PermissionRequest）在动作流里只是一个普通事件。
//!
//! 所以这里维护一个**状态机**：事件推进状态，状态决定动画与气泡文案。
//! 纯函数，时钟经 `now_ms` 显式注入（TS 侧是 Date.now() 全局态），可单测。

use crate::pickers::pick;
use crate::rng::Rng;
use crate::types::{WorkState, ZCodeHookEvent};
use std::collections::HashMap;

/// hook 事件载荷（ZCode 客户端 stdin JSON 的子集）。
///
/// 字段名严格按 ZCode 的实现：`hook_event_name` / `tool_name` / `session_id` 等
/// 都是 snake_case（与 Claude Code 兼容的约定），不要改成 camelCase。
/// 未知字段在解析层即被忽略（这里只取状态机需要的）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ZCodeHookPayload {
    pub session_id: Option<String>,
    pub agent_type: Option<String>,
    pub cwd: Option<String>,
    pub permission_mode: Option<String>,
    pub tool_name: Option<String>,
    /// 原始 tool_input JSON（任务提取只看它的形状，保留为 Value）
    pub tool_input: Option<serde_json::Value>,
    pub tool_response: Option<serde_json::Value>,
    pub error: Option<String>,
    pub is_interrupt: Option<bool>,
    pub last_assistant_message: Option<String>,
    pub stop_hook_active: Option<bool>,
}

impl ZCodeHookPayload {
    /// 从桥收到的 JSON 里提取状态机关心的字段（宽容解析：字段缺失/类型不符按 None 走）。
    pub fn from_json(v: &serde_json::Value) -> Self {
        let s = |key: &str| v.get(key).and_then(|x| x.as_str()).map(str::to_string);
        Self {
            session_id: s("session_id"),
            agent_type: s("agent_type"),
            cwd: s("cwd"),
            permission_mode: s("permission_mode"),
            tool_name: s("tool_name"),
            tool_input: v.get("tool_input").cloned(),
            tool_response: v.get("tool_response").cloned(),
            error: s("error").or_else(|| {
                // ZCode 的 PostToolUseFailure 把错误对象放在 error_details.error
                v.get("error_details")
                    .and_then(|d| d.get("error"))
                    .and_then(|e| e.as_str())
                    .map(str::to_string)
            }),
            is_interrupt: v.get("is_interrupt").and_then(|x| x.as_bool()),
            last_assistant_message: s("last_assistant_message"),
            stop_hook_active: v.get("stop_hook_active").and_then(|x| x.as_bool()),
        }
    }
}

/// 归约后的桌宠状态快照。
#[derive(Debug, Clone, PartialEq)]
pub struct PetStatus {
    pub state: WorkState,
    /// 最近一次事件的工具名（用于气泡里说"我在改 foo.ts"）
    pub tool: Option<String>,
    /// 当前任务详情（TodoWrite 第一条待办 / Write·Edit 的文件名），优先于随机文案展示
    pub task: Option<String>,
    /// 最近一次错误信息（error 档用）
    pub error: Option<String>,
    /// 触发本次状态变化的事件
    pub event: Option<ZCodeHookEvent>,
    /// 状态变化的时间戳（ms）
    pub at: i64,
    /// 上次**落地**忙碌档（working/result）的时间戳（ms）。
    /// 只在这两档之间真正切换时刷新——它是滞回的时间锚点，被压住的事件不能动它，
    /// 否则持续快速的工具序列会把滞回无限顺延（这正是想要的效果：忙起来就别抖）。
    pub busy_at: Option<i64>,
}

/// 初始状态。
pub fn initial_status(now_ms: i64) -> PetStatus {
    PetStatus {
        state: WorkState::Idle,
        tool: None,
        task: None,
        error: None,
        event: None,
        at: now_ms,
        busy_at: None,
    }
}

/// 忙碌档互切的滞回窗口（ms）。与 dsh 的同名常量同值（5000）：
/// 工具秒回时 PreToolUse/PostToolUse 成对轰炸，working ↔ result 一次回复能互切十几次，
/// 每切一次动画就从头重播，观感是"一秒一刀"。距上次落地不足 GAP 的忙碌档互切先压住，
/// 文案（tool/task）照常刷新——最终状态一定会在某次间隔超过 GAP 的切换时落地。
/// 刻意不压：waiting / done / error / thinking 等进出忙碌档的变化（反馈不能迟到），
/// 以及 task 变化（任务文案优先于动画平滑）。
pub const WORK_STATE_GAP_MS: i64 = 5000;

/// 忙碌档：只有这两个档位之间的互切算"抖动"。
fn is_busy_tier(s: WorkState) -> bool {
    matches!(s, WorkState::Working | WorkState::Result)
}

/// 事件 → 新状态。
///
/// 映射规则（有意做成"有向"而非对称）：
///   - UserPromptSubmit → thinking（你说完了，它在理解）
///   - PreToolUse       → working（动手了）
///   - PostToolUse      → result（干完一步，正在整理——**不**回 thinking，
///     否则多工具任务会反复横跳；working↔result 的互切
///     由 WORK_STATE_GAP_MS 滞回压住，见上）
///   - PostToolUseFailure→ error（出错了）
///   - PermissionRequest→ waiting（在等你批准——这是最需要被看见的状态）
///   - Stop             → done（收工）
///   - SessionStart     → idle（刚开机打招呼）
pub fn reduce_event(prev: &PetStatus, event: ZCodeHookEvent, payload: &ZCodeHookPayload, now_ms: i64) -> PetStatus {
    let tool = payload.tool_name.clone();
    let task = extract_task(payload.tool_name.as_deref(), payload.tool_input.as_ref()).or_else(|| prev.task.clone());

    match event {
        ZCodeHookEvent::SessionStart => PetStatus {
            state: WorkState::Idle,
            tool: None,
            task: None,
            error: None,
            event: Some(event),
            at: now_ms,
            busy_at: None,
        },

        ZCodeHookEvent::UserPromptSubmit => PetStatus {
            state: WorkState::Thinking,
            tool: None,
            task: None,
            error: None,
            event: Some(event),
            at: now_ms,
            busy_at: None,
        },

        ZCodeHookEvent::PreToolUse | ZCodeHookEvent::PostToolUse => {
            let next = if event == ZCodeHookEvent::PreToolUse {
                WorkState::Working
            } else {
                WorkState::Result
            };
            // 滞回：忙碌档互切、文案没变、距上次落地不足 GAP → 保持原档，只刷新 tool/task。
            // busy_at 不动（时间锚点必须停在最后一次真正落地上，见 PetStatus.busy_at 注释）。
            let churn = task == prev.task
                && is_busy_tier(prev.state)
                && is_busy_tier(next)
                && match prev.busy_at {
                    Some(busy_at) => now_ms - busy_at < WORK_STATE_GAP_MS,
                    None => false,
                };
            if churn {
                return PetStatus {
                    // 与 TS 的 `{ ...prev, tool, task, event, at }` 对齐：除这四项外全取 prev
                    state: prev.state,
                    tool: tool.or_else(|| prev.tool.clone()),
                    task,
                    error: prev.error.clone(),
                    event: Some(event),
                    at: now_ms,
                    busy_at: prev.busy_at,
                };
            }
            PetStatus {
                state: next,
                tool: tool.or_else(|| prev.tool.clone()),
                task,
                error: None,
                event: Some(event),
                at: now_ms,
                busy_at: Some(now_ms),
            }
        }

        ZCodeHookEvent::PostToolUseFailure => PetStatus {
            state: WorkState::Error,
            tool: tool.or_else(|| prev.tool.clone()),
            task,
            error: payload.error.clone(),
            event: Some(event),
            at: now_ms,
            busy_at: None,
        },

        ZCodeHookEvent::PermissionRequest => PetStatus {
            state: WorkState::Waiting,
            tool: tool.or_else(|| prev.tool.clone()),
            task,
            error: None,
            event: Some(event),
            at: now_ms,
            busy_at: None,
        },

        ZCodeHookEvent::Stop => PetStatus {
            state: WorkState::Done,
            tool: None,
            task: None,
            error: None,
            event: Some(event),
            at: now_ms,
            busy_at: None,
        },
    }
}

/// 是否应该打断当前动画播工作状态动画。
///
/// 关键：**idle → done 的切换要播庆祝动画**（用户等的就是这个反馈），
/// 而 working → working 这类同状态重复**不播**（否则工具一多就疯狂抽搐）。
pub fn should_interrupt(prev: WorkState, next: WorkState) -> bool {
    prev != next
}

/// 语音播报的触发口径（与气泡分开）：气泡每次状态切换都换，语音只在**里程碑**出声——
/// 等待批准 / 出错 / 收工 / 回到空闲，以及从空闲、收工、出错**进入**忙碌（思考 / 干活 /
/// 整理结果）。忙碌档内部的互切是逐工具发生的（每次工具调用始末各一次），不出声；
/// 批准之后从等待回到忙碌也不出声——刚说过「等你点头」，紧接着再来一句就吵了。
pub fn is_voice_milestone(prev: WorkState, next: WorkState) -> bool {
    if prev == next {
        return false;
    }
    match next {
        WorkState::Waiting | WorkState::Error | WorkState::Done | WorkState::Idle => true,
        WorkState::Thinking | WorkState::Working | WorkState::Result => {
            matches!(prev, WorkState::Idle | WorkState::Done | WorkState::Error)
        }
    }
}

/// 工具名 → 人类可读的中文描述（气泡里说"我在改 xxx"）。
/// 未知工具原样透出，不猜。
pub fn describe_tool(tool: Option<&str>) -> Option<String> {
    let tool = tool?;
    Some(
        match tool {
            "Bash" | "Shell" => "跑命令",
            "Read" => "读文件",
            "Write" | "Edit" | "ApplyPatch" => "改文件",
            "Grep" | "Search" => "搜代码",
            "Glob" => "找文件",
            "Agent" | "Task" => "派子任务",
            "WebFetch" | "WebSearch" => "查资料",
            "TodoWrite" => "记待办",
            other => other,
        }
        .to_string(),
    )
}

/// 从工具输入里提取「当前任务详情」（气泡里展示"具体在干什么"，优先于随机文案）。
///
/// 只挑信息密度最高的两类输入：
///   - TodoWrite：待办列表的第一条**未完成**项（正在推进的那条）；
///   - Write / Edit：目标文件名（不是完整路径——气泡宽度有限，目录前缀是噪音）。
///
/// 拿不到（其它工具 / 输入形状不符）返回 None，调用方回落随机文案。
pub fn extract_task(tool: Option<&str>, tool_input: Option<&serde_json::Value>) -> Option<String> {
    let tool = tool?;
    let input = tool_input?.as_object()?;

    if tool == "TodoWrite" {
        if let Some(todos) = input.get("todos").and_then(|t| t.as_array()) {
            // 单次遍历保持 (content, status) 配对（TS 的 filter 语义：只留 content 是字符串的项）
            let contents: Vec<(&str, Option<&str>)> = todos
                .iter()
                .filter_map(|t| t.as_object())
                .filter_map(|t| t.get("content").and_then(|c| c.as_str()).map(|c| (c, t.get("status").and_then(|s| s.as_str()))))
                .collect();
            let current = contents
                .iter()
                .find(|(_, status)| *status != Some("completed"))
                .or_else(|| contents.first())
                .map(|(c, _)| *c);
            let text = current.map(str::trim).unwrap_or("");
            return if text.is_empty() { None } else { Some(text.to_string()) };
        }
        return None;
    }

    if tool == "Write" || tool == "Edit" || tool == "MultiEdit" {
        let path = input
            .get("file_path")
            .and_then(|p| p.as_str())
            .or_else(|| input.get("path").and_then(|p| p.as_str()))
            .unwrap_or("");
        // Windows / POSIX 两种分隔符都切一刀，取最后一段
        let base = path.rsplit(['/', '\\']).next().unwrap_or("").trim();
        return if base.is_empty() { None } else { Some(base.to_string()) };
    }

    None
}

/// 拼出气泡文案。
///
/// 展示优先级：任务详情 > 工具描述 > 随机文案——
/// 有 task（正在写哪个文件 / 推进哪条待办）时直接点名，这是用户最想看的；
/// 没有就按状态随机抽一句，再按需拼上工具描述（"我在改文件呢"）。
pub fn status_line(
    rng: &mut dyn Rng,
    status: &PetStatus,
    texts: &HashMap<WorkState, Vec<String>>,
) -> String {
    status_line_picked(rng, status, texts).0
}

/// [`status_line`] 的完整版：同时返回这次**抽中的随机台词**（`None` = 池空没抽）。
/// 语音播报靠它做台词→语音关联：就算展示行被任务详情整体顶掉，抽中的台词也照样
/// 返回——她"说"的还是这句，气泡只是把这行的细节写得更具体。
pub fn status_line_picked(
    rng: &mut dyn Rng,
    status: &PetStatus,
    texts: &HashMap<WorkState, Vec<String>>,
) -> (String, Option<String>) {
    let pool: &[String] = texts.get(&status.state).map(|v| v.as_slice()).unwrap_or(&[]);
    let base = if pool.is_empty() {
        String::new()
    } else {
        pick(rng, pool, None).clone()
    };
    let picked = (!base.is_empty()).then(|| base.clone());
    let desc = describe_tool(status.tool.as_deref());

    // 任务详情：忙碌/整理档点名具体任务，比"干活ing"信息量大得多
    if let (Some(task), Some(desc)) = (&status.task, &desc)
        && (status.state == WorkState::Working || status.state == WorkState::Result) {
            return (format!("{}：{}", desc, truncate(task, 24)), picked);
        }

    let Some(desc) = desc else {
        return (base, picked);
    };
    let line = match status.state {
        WorkState::Working | WorkState::Result => format!("{}（{}）", base, desc),
        WorkState::Error => match &status.error {
            Some(err) => format!("{}：{}", base, truncate(err, 40)),
            None => format!("{}（{}）", base, desc),
        },
        WorkState::Waiting => format!("{}（{}）", base, desc),
        _ => base,
    };
    (line, picked)
}

/// 截断长文本（气泡宽度有限）。按**字符数**截断（与 JS 的 UTF-16 code unit 语义在
/// 中文场景等价；代理对字符不会出现在桌宠文案里）。
pub fn truncate(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    let keep = max.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::SeqRng;

    fn texts() -> HashMap<WorkState, Vec<String>> {
        let pairs = [
            (WorkState::Idle, vec!["闲着呢"]),
            (WorkState::Thinking, vec!["让我想想"]),
            (WorkState::Working, vec!["干活中"]),
            (WorkState::Result, vec!["整理中"]),
            (WorkState::Waiting, vec!["等你点头"]),
            (WorkState::Error, vec!["出错了"]),
            (WorkState::Done, vec!["搞定"]),
        ];
        pairs
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().map(String::from).collect()))
            .collect()
    }

    fn payload(json: serde_json::Value) -> ZCodeHookPayload {
        ZCodeHookPayload::from_json(&json)
    }

    /// 构造一个"忙碌了 ms 毫秒"的 working 快照（滞回的时间锚点从这里起算）。
    fn busy_for(now_ms: i64, ms: i64) -> PetStatus {
        PetStatus {
            at: now_ms - ms,
            busy_at: Some(now_ms - ms),
            ..initial_status(now_ms)
        }
        .with_state(WorkState::Working)
        .with_tool("Read")
    }

    impl PetStatus {
        fn with_state(mut self, s: WorkState) -> Self {
            self.state = s;
            self
        }
        fn with_tool(mut self, t: &str) -> Self {
            self.tool = Some(t.into());
            self
        }
    }

    #[test]
    fn 初始状态是_idle() {
        assert_eq!(initial_status(0).state, WorkState::Idle);
    }

    #[test]
    fn user_prompt_submit_到_thinking() {
        let s = reduce_event(&initial_status(0), ZCodeHookEvent::UserPromptSubmit, &payload(serde_json::json!({})), 100);
        assert_eq!(s.state, WorkState::Thinking);
    }

    #[test]
    fn pre_tooluse_到_working_并记住工具名() {
        let s = reduce_event(
            &initial_status(0),
            ZCodeHookEvent::PreToolUse,
            &payload(serde_json::json!({"tool_name": "Edit"})),
            100,
        );
        assert_eq!(s.state, WorkState::Working);
        assert_eq!(s.tool.as_deref(), Some("Edit"));
    }

    #[test]
    fn gap_内的_posttooluse_被滞回压住仍是_working() {
        let now = 10_000;
        let working = reduce_event(
            &initial_status(now),
            ZCodeHookEvent::PreToolUse,
            &payload(serde_json::json!({"tool_name": "Read"})),
            now,
        );
        let after = reduce_event(
            &working,
            ZCodeHookEvent::PostToolUse,
            &payload(serde_json::json!({"tool_name": "Read"})),
            now + 100,
        );
        assert_eq!(after.state, WorkState::Working);
        // 压住≠丢事件：tool/at 要刷新，busy_at 锚点不动
        assert_eq!(after.tool.as_deref(), Some("Read"));
        assert!(after.at >= working.at);
        assert_eq!(after.busy_at, working.busy_at);
    }

    #[test]
    fn 超过_gap_的_posttooluse_落到_result() {
        let now = 100_000;
        let long_busy = busy_for(now, WORK_STATE_GAP_MS + 1000);
        let after = reduce_event(
            &long_busy,
            ZCodeHookEvent::PostToolUse,
            &payload(serde_json::json!({"tool_name": "Read"})),
            now,
        );
        assert_eq!(after.state, WorkState::Result);
        assert!(after.busy_at.is_some() && after.busy_at.unwrap() > long_busy.busy_at.unwrap());
    }

    #[test]
    fn gap_内_result_到_working_同样压住() {
        let now = 100_000;
        let long_busy = busy_for(now, WORK_STATE_GAP_MS + 1000);
        let result = reduce_event(
            &long_busy,
            ZCodeHookEvent::PostToolUse,
            &payload(serde_json::json!({"tool_name": "Read"})),
            now,
        );
        let next = reduce_event(
            &result,
            ZCodeHookEvent::PreToolUse,
            &payload(serde_json::json!({"tool_name": "Edit"})),
            now + 100,
        );
        assert_eq!(next.state, WorkState::Result);
        assert_eq!(next.tool.as_deref(), Some("Edit"));
    }

    #[test]
    fn 超过_gap_的_pretooluse_正常落到_working() {
        let now = 100_000;
        let result = reduce_event(
            &busy_for(now, WORK_STATE_GAP_MS + 1000),
            ZCodeHookEvent::PostToolUse,
            &payload(serde_json::json!({"tool_name": "Read"})),
            now,
        );
        let old = now - WORK_STATE_GAP_MS - 1;
        let next = reduce_event(
            &PetStatus { at: old, busy_at: Some(old), ..result },
            ZCodeHookEvent::PreToolUse,
            &payload(serde_json::json!({"tool_name": "Edit"})),
            now,
        );
        assert_eq!(next.state, WorkState::Working);
    }

    #[test]
    fn task_变化不被滞回压住() {
        let now = 10_000;
        let working = reduce_event(
            &initial_status(now),
            ZCodeHookEvent::PreToolUse,
            &payload(serde_json::json!({"tool_name": "Read"})),
            now,
        );
        let after = reduce_event(
            &working,
            ZCodeHookEvent::PostToolUse,
            &payload(serde_json::json!({"tool_name": "Write", "tool_input": {"file_path": "D:\\x\\new-file.ts"}})),
            now + 100,
        );
        assert_eq!(after.state, WorkState::Result);
        assert_eq!(after.task.as_deref(), Some("new-file.ts"));
    }

    #[test]
    fn waiting_done_不受滞回影响() {
        let now = 10_000;
        let working = reduce_event(
            &initial_status(now),
            ZCodeHookEvent::PreToolUse,
            &payload(serde_json::json!({"tool_name": "Bash"})),
            now,
        );
        let waiting = reduce_event(
            &working,
            ZCodeHookEvent::PermissionRequest,
            &payload(serde_json::json!({"tool_name": "Bash"})),
            now + 1,
        );
        assert_eq!(waiting.state, WorkState::Waiting);
        let done = reduce_event(&waiting, ZCodeHookEvent::Stop, &payload(serde_json::json!({})), now + 2);
        assert_eq!(done.state, WorkState::Done);
    }

    #[test]
    fn failure_到_error_并带错误信息() {
        let now = 10_000;
        let s = reduce_event(
            &initial_status(now),
            ZCodeHookEvent::PostToolUseFailure,
            &payload(serde_json::json!({"tool_name": "Bash", "error": "命令超时"})),
            now,
        );
        assert_eq!(s.state, WorkState::Error);
        assert_eq!(s.error.as_deref(), Some("命令超时"));
    }

    #[test]
    fn permission_request_到_waiting() {
        let now = 10_000;
        let s = reduce_event(
            &initial_status(now),
            ZCodeHookEvent::PermissionRequest,
            &payload(serde_json::json!({"tool_name": "Bash"})),
            now,
        );
        assert_eq!(s.state, WorkState::Waiting);
    }

    #[test]
    fn stop_到_done() {
        let now = 10_000;
        let s = reduce_event(&initial_status(now), ZCodeHookEvent::Stop, &payload(serde_json::json!({})), now);
        assert_eq!(s.state, WorkState::Done);
    }

    #[test]
    fn session_start_到_idle() {
        let now = 10_000;
        let s = reduce_event(
            &initial_status(now).with_state(WorkState::Working),
            ZCodeHookEvent::SessionStart,
            &payload(serde_json::json!({})),
            now,
        );
        assert_eq!(s.state, WorkState::Idle);
    }

    #[test]
    fn 同状态不打断动画() {
        assert!(!should_interrupt(WorkState::Working, WorkState::Working));
        assert!(!should_interrupt(WorkState::Idle, WorkState::Idle));
    }

    #[test]
    fn 切到_waiting_done_error_都要打断() {
        assert!(should_interrupt(WorkState::Working, WorkState::Waiting));
        assert!(should_interrupt(WorkState::Working, WorkState::Done));
        assert!(should_interrupt(WorkState::Working, WorkState::Error));
        assert!(should_interrupt(WorkState::Idle, WorkState::Thinking));
    }

    #[test]
    fn describe_tool_覆盖常见工具_未知原样透出() {
        assert_eq!(describe_tool(Some("Bash")).as_deref(), Some("跑命令"));
        assert_eq!(describe_tool(Some("Edit")).as_deref(), Some("改文件"));
        assert_eq!(describe_tool(Some("ApplyPatch")).as_deref(), Some("改文件"));
        assert_eq!(describe_tool(Some("Agent")).as_deref(), Some("派子任务"));
        assert_eq!(describe_tool(Some("SomeFutureTool")).as_deref(), Some("SomeFutureTool"));
        assert_eq!(describe_tool(None), None);
    }

    #[test]
    fn status_line_工作态带上工具描述() {
        let now = 10_000;
        let s = reduce_event(
            &initial_status(now),
            ZCodeHookEvent::PreToolUse,
            &payload(serde_json::json!({"tool_name": "Bash"})),
            now,
        );
        let line = status_line(&mut SeqRng::new([0.0]), &s, &texts());
        assert!(line.contains("跑命令"), "实际：{line}");
    }

    #[test]
    fn status_line_错误态带上错误信息并截断() {
        let now = 10_000;
        let s = reduce_event(
            &initial_status(now),
            ZCodeHookEvent::PostToolUseFailure,
            &payload(serde_json::json!({"tool_name": "Bash", "error": "x".repeat(100)})),
            now,
        );
        let line = status_line(&mut SeqRng::new([0.0]), &s, &texts());
        assert!(line.chars().count() < 100, "气泡文案不该把整段错误贴出来，实际 {} 字", line.chars().count());
        assert!(line.contains('…'));
    }

    #[test]
    fn truncate_边界() {
        assert_eq!(truncate("abc", 5), "abc");
        assert_eq!(truncate("abcde", 5), "abcde");
        assert_eq!(truncate("abcdef", 5), "abcd…");
    }

    #[test]
    fn extract_task_todowrite_取第一条未完成待办() {
        let task = extract_task(
            Some("TodoWrite"),
            Some(&serde_json::json!({
                "todos": [
                    {"content": "已完成的事", "status": "completed"},
                    {"content": "正在修的 bug", "status": "in_progress"},
                ]
            })),
        );
        assert_eq!(task.as_deref(), Some("正在修的 bug"));
    }

    #[test]
    fn extract_task_全部完成时取第一条兜底() {
        let task = extract_task(
            Some("TodoWrite"),
            Some(&serde_json::json!({"todos": [{"content": "唯一一条", "status": "completed"}]})),
        );
        assert_eq!(task.as_deref(), Some("唯一一条"));
    }

    #[test]
    fn extract_task_write_edit_取文件名去目录() {
        assert_eq!(extract_task(Some("Write"), Some(&serde_json::json!({"file_path": "D:\\git\\pet\\src\\pet.ts"}))).as_deref(), Some("pet.ts"));
        assert_eq!(extract_task(Some("Edit"), Some(&serde_json::json!({"file_path": "/home/x/aaa.md"}))).as_deref(), Some("aaa.md"));
        assert_eq!(extract_task(Some("MultiEdit"), Some(&serde_json::json!({"path": "relative/dir/b.txt"}))).as_deref(), Some("b.txt"));
    }

    #[test]
    fn extract_task_其它工具形状不符返回_none() {
        assert_eq!(extract_task(Some("Bash"), Some(&serde_json::json!({"command": "ls"}))), None);
        assert_eq!(extract_task(Some("Write"), Some(&serde_json::json!({"file_path": 42}))), None);
        assert_eq!(extract_task(Some("Write"), Some(&serde_json::json!("not-an-object"))), None);
        assert_eq!(extract_task(None, Some(&serde_json::json!({"file_path": "x"}))), None);
    }

    #[test]
    fn status_line_忙碌整理档点名任务详情() {
        let now = 10_000;
        let s = reduce_event(
            &initial_status(now),
            ZCodeHookEvent::PreToolUse,
            &payload(serde_json::json!({
                "tool_name": "Write",
                "tool_input": {"file_path": "C:\\a\\very\\long\\path\\组件文档.md"},
            })),
            now,
        );
        assert_eq!(status_line(&mut SeqRng::new([0.0]), &s, &texts()), "改文件：组件文档.md");
        let old = now - WORK_STATE_GAP_MS - 1;
        let r = reduce_event(
            &PetStatus { at: old, busy_at: Some(old), ..s },
            ZCodeHookEvent::PostToolUse,
            &payload(serde_json::json!({
                "tool_name": "Write",
                "tool_input": {"file_path": "C:\\a\\组件文档.md"},
            })),
            now,
        );
        assert_eq!(r.state, WorkState::Result);
        let line = status_line(&mut SeqRng::new([0.0]), &r, &texts());
        assert!(line.starts_with("改文件："), "实际：{line}");
    }

    #[test]
    fn status_line_picked_返回抽中台词_池空返回_none() {
        let now = 10_000;
        let s = reduce_event(
            &initial_status(now),
            ZCodeHookEvent::PreToolUse,
            &payload(serde_json::json!({"tool_name": "Bash"})),
            now,
        );
        // 展示行被工具描述装饰，但抽中的台词原样返回（语音关联用）
        let (line, picked) = status_line_picked(&mut SeqRng::new([0.0]), &s, &texts());
        let working = "干活中";
        assert_eq!(picked.as_deref(), Some(working));
        assert!(line.contains(working), "实际：{line}");
        // 任务详情顶掉展示行时，抽中的台词也照样返回（她"说"的还是这句）
        let s2 = reduce_event(
            &initial_status(now),
            ZCodeHookEvent::PreToolUse,
            &payload(serde_json::json!({
                "tool_name": "Write",
                "tool_input": {"file_path": "C:\\a\\组件文档.md"},
            })),
            now,
        );
        let (line2, picked2) = status_line_picked(&mut SeqRng::new([0.0]), &s2, &texts());
        assert_eq!(picked2.as_deref(), Some(working));
        assert_eq!(line2, "改文件：组件文档.md");
        // 池空：没抽 → None（展示行仍按既有规则拼工具描述，与本函数无关）
        let empty = HashMap::new();
        let (_, picked3) = status_line_picked(&mut SeqRng::new([0.0]), &s, &empty);
        assert_eq!(picked3, None);
    }

    #[test]
    fn 语音里程碑_只在关键节点出声_忙碌档内部互切与批准后恢复不出声() {
        use WorkState::{Done, Error, Idle, Result, Thinking, Waiting, Working};
        // 出声：等待批准 / 出错 / 收工 / 回空闲，以及从空闲、收工、出错进入忙碌
        for (prev, next) in [
            (Idle, Thinking),
            (Idle, Working),
            (Done, Thinking),
            (Done, Working),
            (Error, Working),
            (Error, Idle),
            (Working, Waiting),
            (Result, Error),
            (Working, Done),
            (Thinking, Done),
            (Done, Idle),
            (Waiting, Error),
        ] {
            assert!(is_voice_milestone(prev, next), "{prev:?} → {next:?} 应出声");
        }
        // 不出声：忙碌档内部互切（逐工具）、批准后从等待回到忙碌、同状态
        for (prev, next) in [
            (Thinking, Working),
            (Thinking, Result),
            (Working, Result),
            (Result, Working),
            (Result, Thinking),
            (Waiting, Working),
            (Waiting, Thinking),
            (Waiting, Result),
            (Idle, Idle),
            (Working, Working),
            (Done, Done),
        ] {
            assert!(!is_voice_milestone(prev, next), "{prev:?} → {next:?} 不应出声");
        }
    }
}
