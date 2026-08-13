pub mod approval;
pub mod approval_gate;
pub mod artifacts;
pub mod belief_state;
pub mod budget_tracker;
pub mod chat;
pub mod codebase_intel;
pub mod conflict_resolver;
pub mod delivery;
mod engine;
pub mod evaluator;
pub mod exploration_cache;
pub mod fallback;
pub mod guardrail;
pub mod hooks;
pub mod merge_prompt;
pub mod planner;
pub mod planner_engine;
pub mod planner_fetch;
pub mod planner_merge_inject;
pub mod planner_state;
pub mod planner_tools;
pub mod preflight_perf;
pub mod recovery_log;
mod registry;
pub mod report_generator;
pub mod rework;
/// 返工闭环的端到端 harness（真 git + 真 DB + 脚本化 agent），只在测试构建里存在。
#[cfg(test)]
mod rework_e2e;
pub mod roles;
pub mod runtime_env;
pub mod scheduler;
pub mod streaming_tool_executor;
pub mod task_contract;
pub mod tick;
pub mod tool_result_policy;
pub mod tool_summarizer;
mod types;
pub mod user_questions;

pub use engine::{AgentEngine, AgentRunOptions, CustomToolHandler};
/// 四条主链路（engine / planner / preflight / chat）+ provider 层共用的截断判据。
/// 在这里再导出一次，让 `crate::llm` 也能用同一个函数，避免 provider 自己
/// 再写一份 `== "length"` 的判断然后漏掉某个字面量。
pub(crate) use engine::stop_reason_is_truncation;
pub use evaluator::EvaluatorAgent;
pub use registry::AgentRegistry;
pub use scheduler::Scheduler;
pub use types::*;

/// 从 `AppConfig` 构造网络重试策略。
///
/// 存在的理由：`stream_network_retries`（默认 5）以前**只有 engine.rs 读**。
/// planner / preflight / chat / evaluator 全都调 `stream_chat_with_idle_guard`，
/// 而它内部用的是 `StreamRetryPolicy::default()` —— `max_retries: 0`。结果是
/// coding agent 能扛住 reseller 抽风，而"点一下就报错"的主链路（签约、规划、
/// 聊天）一次 connection reset 就直接把红字甩给用户。同一个配置项，两套行为。
///
/// 重试只在 `chunks_received == 0` 时发生（见 `StreamRetryPolicy` 契约），
/// 所以对已经开始流式输出的场景零影响，不会出现重复文本。
pub fn stream_retry_policy_from_config(app: &tauri::AppHandle) -> crate::llm::StreamRetryPolicy {
    use tauri::Manager;
    let mut policy = crate::llm::StreamRetryPolicy::default();
    if let Some(cfg) = app.try_state::<crate::ConfigManager>() {
        let snap = cfg.get_config_snapshot();
        policy.max_retries = snap.stream_network_retries;
        policy.initial_backoff =
            std::time::Duration::from_millis(snap.stream_initial_retry_delay_ms.max(100));
    }
    policy
}
