//! Coding Agent 执行引擎 (FM-15 Phase 3 重构版)。
//!
//! 关键变更（FR-09 / FR-11）：
//! - 完成检测从"无 tool_use 即完成"改为"必须调用 `task_complete` 工具"
//! - `task_complete` 触发 guardrails 顺序检查；失败则注入 user message 让 LLM 重试
//! - 重试预算耗尽 / 超时 / 步数超限 → 任务 failed（已修改文件仍 commit）
//! - 整个执行循环包裹 `tokio::time::timeout`，剩余 5 步时注入"请尽快收尾"提示
//!
//! 兼容性：当 task 没有任何 guardrails 配置时，guardrail run 仍会跑（结果为空 → 全部通过），
//! 等价于 Phase 2 行为；不会再因为 LLM "顺嘴说一句" 就误判完成。

use anyhow::Result;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{Emitter, Manager};
use tokio::time::{timeout, Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::db::{queries, Database};
use crate::llm::LlmProvider;
use crate::tools::ToolExecutor;

// P0-2: BudgetStopReason 由 BudgetDecision 内部携带，主循环只 match Stop variant，
// 不直接构造 reason，所以这里不 import；`.as_str()` 通过 method dispatch 触达。
use super::codebase_intel;
use super::delivery::{
    mark_mission_delivery_stale_best_effort, task_complete_handoff_is_agent_authored,
    DeliveryArtifactRef, TaskHandoffPacket,
};
use super::guardrail::{self, Guardrail, GuardrailContext};
use super::runtime_env;
use super::task_contract::{self, ContractContext, TaskContract};
use super::types::*;

/// FR-11 默认值；Scheduler 可从配置覆盖。
///
/// 1800s（30 min）是为了配合 Phase 4 的"卡住才算超时"策略：LLM 流式响应有 stream-idle
/// 兜底（默认 60s 静默就杀），shell_exec 有进程级 watchdog（默认 60s idle / 5min wall），
/// 这层 wall-clock 仅作为兜底防御无限循环；正常任务远到不了。
pub const DEFAULT_AGENT_TIMEOUT_SECS: u64 = 1800;
pub const DEFAULT_MAX_AGENT_STEPS: u32 = 80;
/// 单条 tool_result 的预算（chars）；超出部分会被截断以控制上下文长度。
const TOOL_RESULT_BUDGET_CHARS: usize = 8 * 1024;
/// Issue 3: 单步 LLM 流被 idle watchdog 中止（卡住 180s）时，给 LLM 发"continue"
/// 重试的次数预算。耗尽则真失败。**Step 级**：每个 step 开始时重置。
///
/// 之前一次 IdleTimeout 就把整个 agent 标 failed，对于经常半截卡住的 reseller
/// （DeepSeek-V4 / SiliconFlow Qwen）非常痛。改成"卡住就 continue"，更接近用户
/// 在 Cursor / Claude Desktop 看到 "continue" 按钮的直觉。
///
/// 为什么 step 级而非任务级：任务级 budget 等于把"可恢复故障"当"不可恢复故障"
/// 处理——一个 80-step 任务里偶发 3 次卡就直接 failed，违背 retry 的本意。
/// max_steps 自身（80）已是 retry 总次数的隐式上限，加上 cancel_token + UI 可见
/// 的 system_hint，无需再加任务级 budget。
const DEFAULT_IDLE_RETRY_BUDGET: u32 = 2;

/// Single-Agent Uplift P1-3: 撞顶 (`stop_reason == "length"`) 时升档使用的 max_tokens。
///
/// **第一档恢复**：默认 `max_output_tokens`（16K）撞顶时，**同 step 内**升档到 64K
/// 重发。覆盖 80% 撞顶场景——大多数撞顶其实只略超 8-16K。
///
/// 选 64K 是因为：Anthropic Claude 4 / OpenAI o-series / DeepSeek-V4 都支持
/// ≥64K output；更小窗口模型（如 deepseek-coder-32k）由 `compute_escalated_cap`
/// 在 caller 端 clamp 到 `context_window / 2`，避免无谓重试。
pub(crate) const ESCALATED_MAX_OUTPUT_TOKENS: u32 = 65_536;


/// P1-3 升档值的 clamp 计算：不超过模型 context_window / 2，且不低于 caller 当前值。
///
/// 为什么不超过 ctx/2：升档输出占去一半 ctx 就没空间给后续 user 输入 + tool_result。
/// 为什么不低于当前值：clamp 之后还比当前低就直接跳过升档（caller 应判定后走 multi-turn）。
pub(crate) fn compute_escalated_cap(provider: &str, model: &str, current: u32) -> u32 {
    let caps = crate::llm::registry::get_capabilities(provider, model);
    let upper = (caps.context_window / 2) as u32;
    upper.min(ESCALATED_MAX_OUTPUT_TOKENS).max(current)
}

/// `stop_reason` 是否表示"被 max_tokens 截断"。
///
/// 三个字面量而非一个：Anthropic 报 `max_tokens`，OpenAI 系报 `length`，
/// 少数 reseller 自造 `max_output_tokens`。漏掉任何一个，撞顶都会被当成
/// "模型自愿收尾"处理——这正是 planner "produced text without using tools"
/// 那次误诊的机制。四条链路（engine / planner / preflight / chat）共用这一个
/// 判据，避免下次有人只在其中一处补新字面量。
pub(crate) fn stop_reason_is_truncation(stop_reason: &str) -> bool {
    matches!(
        stop_reason,
        "length" | "max_tokens" | "max_output_tokens"
    )
}

/// 每步 LLM 请求的 max_tokens 默认值。
/// 详细动机参见 [`AgentRunOptions::max_output_tokens`]。
pub const DEFAULT_AGENT_MAX_OUTPUT_TOKENS: u32 = 16_384;


fn plan_contains_tool_markup(plan: &str) -> bool {
    let lower = plan.to_ascii_lowercase();
    lower.contains("<｜｜dsml｜｜tool_calls>")
        || lower.contains("<tool_use")
        || lower.contains("<tool_call")
        || lower.contains("invoke name=\"")
        || lower.contains("</invoke>")
}


#[derive(Debug, Clone, serde::Serialize)]
struct AgentEventPayload {
    agent_id: String,
    step: u32,
    kind: String,
    content: String,
    /// Single-Agent Uplift Phase 0.2: 结构化 payload。前端按 kind 解析渲染（diff、todo
    /// 列表、guardrail report）。`None` 表示纯文本事件，前端走 fallback 行为。
    #[serde(skip_serializing_if = "Option::is_none")]
    meta: Option<serde_json::Value>,
}

#[async_trait::async_trait]
pub trait CustomToolHandler: Send + Sync {
    fn handles_tool(&self, name: &str) -> bool;

    async fn execute_tool(&self, name: &str, input: &serde_json::Value)
        -> crate::tools::ToolOutput;
}

/// AgentEngine 运行时配置（FR-09 / FR-11）。
pub struct AgentRunOptions {
    pub model: String,
    pub max_steps: u32,
    pub timeout_secs: u64,
    pub guardrails: Vec<Guardrail>,
    pub task_contract: Option<TaskContract>,
    pub guardrail_retry_budget: u32,
    /// 来自 task.produces_artifacts 解析后的 (local_name, type) 对，供 ArtifactsExist guardrail 使用。
    pub produces: Vec<(String, String)>,
    pub expected_output: Option<String>,
    /// Issue 3: stream idle timeout 时给 LLM 发"continue"重试的次数预算。
    pub idle_retry_budget: u32,
    /// 每步 LLM 请求的 `max_tokens`。从 AppConfig.agent_max_output_tokens 读取；
    /// 旧实现固定 4096 → 一次生成大文档时 tool_use args 被截断为非法 JSON。
    pub max_output_tokens: u32,
    /// stream "未收到首 chunk" 时网络错误的指数退避重试次数。
    /// 0 = 不重试；3 = 1s/2s/4s 三次。
    pub stream_network_retries: u32,
    /// 网络重试首次退避毫秒数。
    pub stream_initial_retry_delay_ms: u64,
    /// Single-Agent Uplift P0-2: 单 agent 整个任务的 output_token 软上限。
    ///
    /// `Some(n)` → 启用 [`budget_tracker::BudgetTracker`]：累计 output ≥ 90% 或者
    /// 连续 3 轮 delta < 500 token 时往 conversation 注入一条"该收尾了"的提示，
    /// 让 agent 自己调 task_complete。`max_steps` 仍是硬上限兜底。
    ///
    /// `None` → 关闭，行为同 P0-2 之前（只走 `max_steps` 硬上限）。
    ///
    /// 推荐值：模型 `context_window × 30%`。30% 来自经验——output 通常是 input 的
    /// 1/3 到 1/5，task 完成时 output 占 ctx 30% 已是"高消耗"。计算放在 caller
    /// （commands/scheduler），engine 只负责执行。
    pub output_token_budget: Option<u64>,
    /// Single-Agent Uplift P1-2: 可选的备用模型。
    ///
    /// `Some(name)` → 主模型遇到 Overloaded/RateLimited 时切到该模型重发当前 step
    /// （本 step 只切一次，避免环路）。`None` → 关闭 fallback，行为同 P1-2 之前
    /// （overload → bail）。
    ///
    /// **跨 provider fallback 暂不支持**：fallback 模型必须能被同一 provider 调起
    /// （即 OpenAI-compat 内部不同模型，或 Anthropic 内部不同模型）。跨厂商切换
    /// 会触发 tool schema / cache control 不兼容，单独 PR 处理。
    pub fallback_model: Option<String>,
    /// Single-Agent Uplift P1-2: fallback 触发后的粘性策略。
    ///
    /// `true`（默认）→ 切到 fallback 后后续 step 继续用 fallback，直到 agent 结束。
    /// 原因：reseller overload 通常持续 5-30 分钟，频繁回切 primary 等于反复撞墙。
    ///
    /// `false` → 下一个 step 重新尝试 primary。当用户希望"只是临时切一下"时用，
    /// 但要意识到大概率立刻再次撞 overload。
    pub fallback_sticky: bool,
    /// Benchmark-only extension point. Defaults empty so normal AgentSwarm and
    /// existing benchmarks see the exact default coding tool list.
    pub extra_tools: Vec<crate::llm::ToolDefinition>,
}

impl Default for AgentRunOptions {
    fn default() -> Self {
        Self {
            model: String::new(),
            max_steps: DEFAULT_MAX_AGENT_STEPS,
            timeout_secs: DEFAULT_AGENT_TIMEOUT_SECS,
            guardrails: Vec::new(),
            task_contract: None,
            guardrail_retry_budget: 3,
            produces: Vec::new(),
            expected_output: None,
            idle_retry_budget: DEFAULT_IDLE_RETRY_BUDGET,
            max_output_tokens: DEFAULT_AGENT_MAX_OUTPUT_TOKENS,
            stream_network_retries: 5,
            stream_initial_retry_delay_ms: 1000,
            // P0-2: 默认关闭，需 caller (scheduler / commands::agent::run) 显式启用。
            // 这保证 P0-2 PR 完全向后兼容——旧调用点 Default::default() 还是走 max_steps。
            output_token_budget: None,
            // P1-2: 默认关闭——大部分用户没配 fallback model。caller 显式注入 Some(name) 才启用。
            fallback_model: None,
            // P1-2: 启用 fallback 时默认 sticky=true（见字段文档）
            fallback_sticky: true,
            extra_tools: Vec::new(),
        }
    }
}

pub struct AgentEngine {
    provider: Arc<dyn LlmProvider>,
    tool_executor: ToolExecutor,
    workspace_root: PathBuf,
    app_handle: tauri::AppHandle,
    cancel_token: CancellationToken,
    /// Single-Agent Uplift B2: 可选的小模型 summarizer。
    /// None 时 apply_tool_result_budget 退化到旧版"截尾保留 1KB"行为。
    tool_summarizer: Option<crate::agent::tool_summarizer::ToolSummarizer>,
    /// 摘要触发阈值（chars）。超过此值的 tool_result 才走摘要路径，
    /// 减少没意义的小请求往返。
    tool_summary_threshold_chars: usize,
    /// Single-Agent Uplift P2-1 Phase B：通用 hook registry。
    ///
    /// 默认空（行为同旧版）。caller 用 [`with_hooks`] 注入：典型链路为
    /// builtin（GuardrailHook 等）+ workspace `.agent_swarm/hooks.json`
    /// （Phase C 落地）。engine 在 7 个 [`HookPhase`] 调用点 fan-out 给 registry。
    ///
    /// 用 [`Arc`] 是因为 registry 在多个 phase 调用点共享只读访问，且 hooks 内部
    /// 可能持有 Send + Sync 资源（线程池 / DB 连接池等），Arc 让 engine 自身
    /// 不持有 phase 调用的可变借用。
    hook_registry: Arc<crate::agent::hooks::HookRegistry>,
    custom_tool_handler: Option<Arc<dyn CustomToolHandler>>,
}

impl AgentEngine {
    pub fn new(
        provider: Arc<dyn LlmProvider>,
        workspace_root: PathBuf,
        app_handle: tauri::AppHandle,
        cancel_token: CancellationToken,
    ) -> Self {
        Self {
            provider,
            tool_executor: ToolExecutor::new(workspace_root.clone())
                .with_rg_resource_dir(app_handle.path().resource_dir().ok())
                .with_cancel_token(cancel_token.clone()),
            workspace_root,
            app_handle,
            cancel_token,
            tool_summarizer: None,
            tool_summary_threshold_chars: TOOL_RESULT_BUDGET_CHARS,
            hook_registry: Arc::new(crate::agent::hooks::HookRegistry::new()),
            custom_tool_handler: None,
        }
    }

    /// Single-Agent Uplift B2: 注入 tool_summary 小模型。
    /// 由 caller 从 ConfigManager 读 tool_summary_* 配置 + api_key 自行构造，
    /// 这里只负责"挂上来"。caller 不传 = 关闭摘要。
    pub fn with_tool_summarizer(
        mut self,
        summarizer: crate::agent::tool_summarizer::ToolSummarizer,
        threshold_chars: usize,
    ) -> Self {
        self.tool_summarizer = Some(summarizer);
        self.tool_summary_threshold_chars = threshold_chars.max(TOOL_RESULT_BUDGET_CHARS);
        self
    }

    /// Single-Agent Uplift P2-1 Phase B：注入 hook registry。
    ///
    /// Caller 构造好包含 builtin + workspace + user-global 的 registry 后传进来。
    /// 不调此方法 = 空 registry = 所有 phase 调用点 `Pass`，行为完全等同旧版。
    ///
    /// 设计上接受 owned `HookRegistry` 然后 `Arc::new`：避免 caller 关心 Arc，
    /// 也避免在 multi-engine 场景（极少）误把 registry 同步给意料外的 agent。
    pub fn with_hooks(mut self, registry: crate::agent::hooks::HookRegistry) -> Self {
        self.hook_registry = Arc::new(registry);
        self
    }

    pub fn with_custom_tool_handler(mut self, handler: Arc<dyn CustomToolHandler>) -> Self {
        self.custom_tool_handler = Some(handler);
        self
    }

    /// 兼容旧调用点：保留旧签名（max_steps），其它走 Default。
    /// FM-15 Phase 3 后续应迁移到 `run_with_options`。
    pub async fn run(
        &self,
        agent_id: &str,
        task_description: &str,
        model: &str,
        max_steps: u32,
    ) -> Result<AgentStatus> {
        // 兼容入口：尝试从 ConfigManager 读相关字段；没有 ConfigManager 时（单测）落 Default。
        let (max_output_tokens, stream_retries, stream_delay) = self
            .app_handle
            .try_state::<crate::commands::ConfigManager>()
            .map(|m| {
                let c = m.get_config_snapshot();
                (
                    c.agent_max_output_tokens,
                    c.stream_network_retries,
                    c.stream_initial_retry_delay_ms,
                )
            })
            .unwrap_or((DEFAULT_AGENT_MAX_OUTPUT_TOKENS, 5, 1000));
        let opts = AgentRunOptions {
            model: model.to_string(),
            max_steps: if max_steps == 0 || max_steps == u32::MAX {
                DEFAULT_MAX_AGENT_STEPS
            } else {
                max_steps
            },
            max_output_tokens,
            stream_network_retries: stream_retries,
            stream_initial_retry_delay_ms: stream_delay,
            ..AgentRunOptions::default()
        };
        self.run_with_options(agent_id, task_description, &opts)
            .await
    }

    /// FM-15 Phase 3 主入口：携带 guardrail / timeout / max_steps 配置完整运行 Coding Agent。
    pub async fn run_with_options(
        &self,
        agent_id: &str,
        task_description: &str,
        opts: &AgentRunOptions,
    ) -> Result<AgentStatus> {
        let outer_dur = Duration::from_secs(opts.timeout_secs.max(1));
        match timeout(
            outer_dur,
            self.run_via_codeagent_harness(agent_id, task_description, opts),
        )
        .await {
            Ok(res) => res,
            Err(_) => {
                tracing::warn!(
                    "Agent {agent_id} hit wall-clock timeout ({:?}); marking failed",
                    outer_dur
                );
                let reason = format!("timeout: wall_clock {}s exceeded", opts.timeout_secs);
                self.emit_event(agent_id, 0, "error", &reason);
                self.emit_event(agent_id, 0, "status_change", "failed");
                self.update_agent_status(agent_id, "failed");
                self.expire_agent_notes(agent_id);
                self.mark_task_failed_with_reason(agent_id, "failed", &reason);
                Ok(AgentStatus::Failed)
            }
        }
    }

    /// 组装 system prompt（CodeAgentCLI ACP 完成协议）。
    fn build_system_prompt(
        &self,
        agent_id: &str,
        task_description: &str,
        opts: &AgentRunOptions,
    ) -> String {
        let workspace_dir = self.tool_executor.workspace_display();
        let contract_brief = render_task_contract_brief(opts.task_contract.as_ref());
        let guardrail_brief = render_guardrail_brief(&opts.guardrails);
        let produces_brief = render_produces_brief(&opts.produces);
        let expected_brief = opts
            .expected_output
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| format!("\n\n## Expected Output\n{s}"))
            .unwrap_or_default();

        // FR-10: Codebase Intelligence —— 注入 [Project Structure] / [Tech Stack] /
        // [Upstream Context] / [Base Conflicts]。task_id 通过 agent_id 反查；任何步骤失败则
        // 该块为空，不阻塞 agent 启动。
        let db_state = self.app_handle.state::<Database>();
        let task_id_for_intel: Option<String> = db_state
            .with_conn(|conn| queries::get_task_id_for_agent(conn, agent_id))
            .ok()
            .flatten();
        let intel = codebase_intel::build_intel(
            &self.workspace_root,
            task_id_for_intel.as_deref(),
            Some(&db_state),
        );
        let intel_block = intel.render_system_block();
        let runtime_env_block =
            runtime_env::build_profile(&self.workspace_root).render_system_block();

        let delivery_contract = "\n\n## Delivery Contract\n\
             - If the task asks for a direct final answer, exact text, a JSON block, or says not to write files, put that requested answer itself in task_complete.summary. Do not summarize that you produced it; task_complete.summary is the final response seen by graders/users.\n\
             - If the task asks for a file, notebook, script, report, dataset, or generated output, persist the final answer in the requested artifact; do not rely on task_complete.summary as the only place where key answers exist.\n\
             - For statically evaluated notebooks, scripts, reports, and data files, make final constants, conclusions, required fields, and generated content visible in the source artifact or saved output. If you use derived expressions, keep the final values auditable in the artifact as visible comments, assertions, literals, or saved outputs while preserving the derivation.\n\
             - For generated artifacts, prefer small complete generators or incremental append chunks over one very large write_file payload. Escape nested quotes safely; if a generator fails near the step limit, overwrite it with a simpler complete generator instead of debugging it line-by-line.\n\
             - For presentations or PPTX files, make checklist requirements machine-readable in slide text: use plain ASCII/standard numbering such as `1.`, `2.`, `3.` or `①②③`, not decorative symbol numerals or icon-only bullets. Validate the saved presentation by extracting slide text from the file, not just by inspecting your source script.\n\
             - For long tasks, create required output skeletons early and update them after each major finding. Near the step or token limit, stop exploring and make the existing artifacts valid before completing.";

        let evidence_contract = "\n\n## Evidence Contract\n\
             - Large, medium, or repeated shell/read/search/list outputs may be returned as compact evidence refs instead of full text. The original output remains preserved in the referenced evidence path or agent events.\n\
             - Do not repeat broad fetch/cat/list commands only to see the same full output again. Use the evidence path, a narrower grep pattern, read_file with offset/limit, or a targeted extraction command.\n\
             - Treat [tool_result_ref] and [tool_result_repeat] as valid observations: use their source/hash/excerpt to decide the next focused retrieval step.";

        let completion_protocol = format!(
            "## Tools & Completion Protocol\n\
             - Use the provided tools to explore, read, write, and search files.\n\
             - All file paths are relative to the workspace root.\n\
             - AgentSwarm workflow tools are exposed through the local MCP bridge with a \
             `agent_swarm_` prefix: `agent_swarm_todo_write`, `agent_swarm_enter_plan_mode`, \
             `agent_swarm_ask_user_question`, `agent_swarm_publish_artifact`, \
             `agent_swarm_report_upstream_defect`, and `agent_swarm_task_complete`.\n\
             - When you have finished implementing the task and saved all files, call \
             `agent_swarm_task_complete` with the requested final answer in `summary`, then reply \
             with a brief note. Do NOT just stop while work remains.\n\
             - Before calling `agent_swarm_task_complete`, make sure every required output file \
             exists on disk and publish every artifact that was planned for this task using \
             `agent_swarm_publish_artifact` (file_paths must point to files that already exist).\
             {contract_brief}{guardrail_brief}\n\
             - ALWAYS provide all required parameters when calling a tool."
        );

        format!(
            "You are a coding agent working in the directory: {workspace_dir}\n\n\
             ## Task\n{task_description}{expected_brief}{produces_brief}\n\n\
             {completion_protocol}{runtime_env_block}{delivery_contract}{evidence_contract}{intel_block}"
        )
    }

    /// Unified agent harness: 通过 CodeAgentCLI headless sidecar（`-p --output-format
    /// stream-json`）驱动同一个 agent loop。角色差异通过 [`HarnessProfile`] 的
    /// system prompt / tools / max_turns 表达。
    async fn run_via_codeagent_harness(
        &self,
        agent_id: &str,
        task_description: &str,
        opts: &AgentRunOptions,
    ) -> Result<AgentStatus> {
        use crate::harness::{
            build_harness_backend, run_harness, AcpPermissionPolicy, HarnessError, HarnessEvent,
            HarnessProfile, HarnessRequest,
        };
        use std::sync::atomic::{AtomicU32, Ordering};

        let cfg = self
            .app_handle
            .try_state::<crate::commands::ConfigManager>()
            .map(|mgr| mgr.get_config_snapshot())
            .unwrap_or_default();

        let provider_key = if cfg.api_keys.contains_key(&cfg.provider) {
            cfg.provider.clone()
        } else {
            "default".to_string()
        };
        let api_key = cfg.api_keys.get(&provider_key).cloned().unwrap_or_default();
        if api_key.trim().is_empty() {
            let reason = "harness: no API key configured for CodeAgentCLI backend".to_string();
            self.fail_harness_run(agent_id, 0, &reason);
            return Ok(AgentStatus::Failed);
        }

        // 复用 AgentSwarm 的 provider 配置作为 CodeAgentCLI enterprise gateway。
        let env = crate::harness::enterprise_env(
            &cfg.provider,
            &cfg.base_url,
            &api_key,
            &opts.model,
        );

        let backend = build_harness_backend(
            &cfg.codeagent_binary,
            AcpPermissionPolicy::AutoAllow,
        );
        tracing::info!(
            agent_id = %agent_id,
            backend = backend.name(),
            "running coding agent via unified harness backend"
        );

        let system_prompt = self.build_system_prompt(agent_id, task_description, opts);
        let mut profile = HarnessProfile::coding_agent();
        profile.append_system_prompt = Some(system_prompt);
        profile.max_turns = Some(opts.max_steps.max(1));

        let bridge_engine = AgentEngine::new(
            self.provider.clone(),
            self.workspace_root.clone(),
            self.app_handle.clone(),
            self.cancel_token.clone(),
        );
        let bridge = Arc::new(CodingAgentMcpHandler::new(
            bridge_engine,
            agent_id,
            &opts.extra_tools,
            self.custom_tool_handler.clone(),
        ));
        let permission_handler = Arc::new(
            crate::agent::approval::HarnessApprovalHandler::for_agent(
                self.app_handle.clone(),
                agent_id,
            ),
        );

        self.emit_event(agent_id, 0, "status_change", "running");
        self.update_agent_status(agent_id, "running");

        let step_counter = Arc::new(AtomicU32::new(0));
        let app = self.app_handle.clone();
        let aid = agent_id.to_string();
        let step_ref = step_counter.clone();
        let sink = move |ev: HarnessEvent| {
            harness_event_sink(&app, &aid, &step_ref, ev);
        };

        let session_id = Uuid::parse_str(agent_id).ok().map(|_| agent_id.to_string());
        let mut prompt = task_description.to_string();
        let mut resume_session_id: Option<String> = None;
        let mut retries_left = opts.guardrail_retry_budget;

        loop {
            let mut request = HarnessRequest::new(
                self.workspace_root.clone(),
                opts.model.clone(),
                prompt.clone(),
                profile.clone(),
            );
            request.fallback_model = opts.fallback_model.clone();
            request.session_id = if resume_session_id.is_none() {
                session_id.clone()
            } else {
                None
            };
            request.resume_session_id = resume_session_id.clone();
            request.timeout = Some(Duration::from_secs(opts.timeout_secs.max(1)));
            request.env = env.clone();
            let request = request
                .with_custom_tools(bridge.clone())
                .with_permission_handler(permission_handler.clone());

            let res = run_harness(backend.as_ref(), request, self.cancel_token.clone(), &sink).await;
            let completion_input = bridge.take_completion();
            match res {
                Ok(outcome) => {
                    let step = step_counter.load(Ordering::Relaxed);
                    self.update_agent_step(agent_id, step);
                    if outcome.is_error {
                        let reason = if outcome.errors.is_empty() {
                            format!(
                                "harness: codeagentcli reported error: {}",
                                outcome.final_text.chars().take(200).collect::<String>()
                            )
                        } else {
                            format!("harness: {}", outcome.errors.join("; "))
                        };
                        self.fail_harness_run(agent_id, step, &reason);
                        return Ok(AgentStatus::Failed);
                    }

                    self.persist_cost_record(
                        agent_id,
                        &opts.model,
                        outcome.usage.input_tokens,
                        outcome.usage.output_tokens,
                        outcome.total_cost_usd,
                    );
                    self.accumulate_agent_cost(
                        agent_id,
                        outcome.usage.input_tokens,
                        outcome.usage.output_tokens,
                        outcome.total_cost_usd,
                    );

                    let summary = {
                        let completed_summary = completion_input
                            .as_ref()
                            .and_then(|input| input.get("summary"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        let trimmed = completed_summary.unwrap_or(outcome.final_text.trim());
                        if trimmed.is_empty() {
                            "completed via codeagentcli harness".to_string()
                        } else {
                            trimmed.to_string()
                        }
                    };

                    match self
                        .evaluate_completion(agent_id, step, &summary, opts)
                        .await
                    {
                        CompletionOutcome::Completed => {
                            self.emit_event(agent_id, step, "message", &summary);
                            self.persist_completion_summary(agent_id, &summary);
                            if let Some(input) = completion_input.as_ref() {
                                self.persist_task_handoff_packet(agent_id, input);
                            }
                            self.emit_event(agent_id, step, "status_change", "completed");
                            self.update_agent_status(agent_id, "completed");
                            self.expire_agent_notes(agent_id);
                            return Ok(AgentStatus::Completed);
                        }
                        CompletionOutcome::Retry { feedback } => {
                            if retries_left == 0 {
                                let reason = format!(
                                    "harness guardrail: retry budget exhausted ({}); last_feedback={}",
                                    opts.guardrail_retry_budget,
                                    feedback.chars().take(160).collect::<String>()
                                );
                                self.fail_harness_run(agent_id, step, &reason);
                                return Ok(AgentStatus::Failed);
                            }
                            retries_left -= 1;
                            self.emit_event(agent_id, step, "system_hint", &feedback);
                            prompt = format!(
                                "[Guardrail repair requested]\n{feedback}\n\n\
                                 Repair the workspace so the guardrails pass, then call \
                                 `agent_swarm_task_complete` with the corrected final summary."
                            );
                            resume_session_id = if outcome.session_id.is_empty() {
                                None
                            } else {
                                Some(outcome.session_id.clone())
                            };
                        }
                    }
                }
                Err(HarnessError::Cancelled) => {
                    return self.finish_cancelled(agent_id, step_counter.load(Ordering::Relaxed));
                }
                Err(HarnessError::Timeout(dur)) => {
                    let reason = format!("harness timeout after {dur:?}");
                    self.fail_harness_run(agent_id, step_counter.load(Ordering::Relaxed), &reason);
                    return Ok(AgentStatus::Failed);
                }
                Err(e) => {
                    let reason = format!("harness error: {e}");
                    self.fail_harness_run(agent_id, step_counter.load(Ordering::Relaxed), &reason);
                    return Ok(AgentStatus::Failed);
                }
            }
        }
    }

    fn fail_harness_run(&self, agent_id: &str, step: u32, reason: &str) {
        self.emit_event(agent_id, step, "error", reason);
        self.emit_event(agent_id, step, "status_change", "failed");
        self.update_agent_status(agent_id, "failed");
        self.expire_agent_notes(agent_id);
        self.mark_task_failed_with_reason(agent_id, "failed", reason);
    }






    /// Single-Agent Uplift Phase 1.2: 执行 todo_write 工具。
    ///
    /// 行为：
    ///   1. 解析 input.todos[]（{id, content, status}）；任何不合法格式都 is_error=true
    ///      让 LLM 重试（保持工具一致的"结构化错误"哲学）。
    ///   2. 调 queries::replace_agent_todos 全量替换 agent_todos 表。
    ///   3. emit `todo_update` 事件携带 todos 数组，前端 TodoListPanel 直接消费。
    ///   4. 工具返回值是简短文本（"Updated N todo(s)..."）让 LLM 不再啰嗦地把
    ///      整个清单复述一遍——前端看不到也无所谓，反正它只显示 panel。
    async fn execute_todo_write(
        &self,
        agent_id: &str,
        input: &serde_json::Value,
    ) -> crate::tools::ToolOutput {
        use crate::tools::ToolOutput;

        #[derive(serde::Deserialize)]
        struct TodoIn {
            id: String,
            content: String,
            status: String,
        }
        #[derive(serde::Deserialize)]
        struct TodoWriteInput {
            todos: Vec<TodoIn>,
        }

        let parsed: TodoWriteInput = match serde_json::from_value(input.clone()) {
            Ok(v) => v,
            Err(e) => {
                return ToolOutput {
                    content: serde_json::json!({
                        "error": "parameter_error",
                        "message": format!("todo_write input parse failed: {e}"),
                    })
                    .to_string(),
                    is_error: true,
                    meta: None,
                };
            }
        };

        // 校验 status 取值；invalid 直接拒绝并把允许的值告诉 LLM。
        const ALLOWED: &[&str] = &["pending", "in_progress", "completed", "cancelled"];
        for td in &parsed.todos {
            if !ALLOWED.contains(&td.status.as_str()) {
                return ToolOutput {
                    content: serde_json::json!({
                        "error": "parameter_error",
                        "message": format!(
                            "Invalid status `{}` for todo `{}`. Allowed: pending / in_progress / completed / cancelled.",
                            td.status, td.id
                        ),
                    })
                    .to_string(),
                    is_error: true,
                    meta: None,
                };
            }
        }
        // 校验"最多一个 in_progress"——不强制（语义建议，不写进契约），
        // 但触发时给 LLM 一个 hint 让它自己收敛。这条不阻塞写盘。
        let in_progress_count = parsed
            .todos
            .iter()
            .filter(|t| t.status == "in_progress")
            .count();

        let db = self.app_handle.state::<Database>();
        let agent_owned = agent_id.to_string();
        let inputs: Vec<(String, String, String)> = parsed
            .todos
            .iter()
            .map(|t| (t.id.clone(), t.content.clone(), t.status.clone()))
            .collect();

        let write_result = db.with_conn(move |conn| {
            let refs: Vec<crate::db::queries::TodoInput<'_>> = inputs
                .iter()
                .map(|(id, content, status)| crate::db::queries::TodoInput {
                    id: id.as_str(),
                    content: content.as_str(),
                    status: status.as_str(),
                })
                .collect();
            crate::db::queries::replace_agent_todos(conn, &agent_owned, &refs)
        });

        if let Err(e) = write_result {
            return ToolOutput {
                content: serde_json::json!({
                    "error": "db_error",
                    "message": format!("Failed to persist todos: {e}"),
                })
                .to_string(),
                is_error: true,
                meta: None,
            };
        }

        // emit todo_update 事件。meta 是完整 todo 列表（按数组顺序），前端按它整体刷新。
        let todos_meta: Vec<serde_json::Value> = parsed
            .todos
            .iter()
            .map(|t| {
                serde_json::json!({
                    "id": t.id,
                    "content": t.content,
                    "status": t.status,
                })
            })
            .collect();
        self.emit_event_with_meta(
            agent_id,
            self.read_agent_step(agent_id),
            "todo_update",
            &format!("Updated {} todo(s)", parsed.todos.len()),
            Some(serde_json::json!({ "todos": todos_meta })),
        );

        let mut summary = format!(
            "todos updated: {} item(s); {} pending, {} in_progress, {} completed",
            parsed.todos.len(),
            parsed
                .todos
                .iter()
                .filter(|t| t.status == "pending")
                .count(),
            in_progress_count,
            parsed
                .todos
                .iter()
                .filter(|t| t.status == "completed")
                .count(),
        );
        if in_progress_count > 1 {
            summary.push_str(
                " (note: prefer at most one in_progress at a time so progress is unambiguous)",
            );
        }
        ToolOutput {
            content: summary,
            is_error: false,
            meta: None,
        }
    }

    /// Single-Agent Uplift Phase 2.4: 执行 enter_plan_mode。
    ///
    /// 没有副作用：解析 input.plan 文本，emit 一条带结构化 meta 的 `system_hint`
    /// 让前端醒目展示（黄色边框 + 多行 plan），返回简短确认字符串给 LLM。
    /// 用 `system_hint` kind 是因为它已经接好了"突出展示"渲染（SystemHintLine），
    /// 且不需要单独建一个新 kind 进 migration。
    fn execute_enter_plan_mode(
        &self,
        agent_id: &str,
        input: &serde_json::Value,
    ) -> crate::tools::ToolOutput {
        use crate::tools::ToolOutput;
        let plan = match input.get("plan").and_then(|v| v.as_str()) {
            Some(p) if !p.trim().is_empty() => p.to_string(),
            _ => {
                return ToolOutput {
                    content: serde_json::json!({
                        "error": "parameter_error",
                        "message": "enter_plan_mode requires non-empty `plan` (markdown text).",
                    })
                    .to_string(),
                    is_error: true,
                    meta: None,
                };
            }
        };
        if plan_contains_tool_markup(&plan) {
            return ToolOutput {
                content: serde_json::json!({
                    "error": "plan_contains_tool_call_markup",
                    "message": "enter_plan_mode only records a plan; it does not execute tools. Remove embedded tool-call markup from the plan, then call the real write/read/shell tools in later steps. If the plan says to create required files early, the next tool call should actually write those files."
                })
                .to_string(),
                is_error: true,
                meta: Some(serde_json::json!({
                    "plan_contains_tool_call_markup": true,
                    "requires_actual_tool_call_next": true,
                })),
            };
        }
        let step = self.read_agent_step(agent_id);
        // 用 system_hint kind 复用前端 SystemHintLine 渲染。meta 里带 plan_mode flag
        // 让未来如果想拆出独立面板时可以前端查找。
        self.emit_event_with_meta(
            agent_id,
            step,
            "system_hint",
            &format!("[plan-mode] {}", plan.lines().next().unwrap_or("")),
            Some(serde_json::json!({
                "kind": "plan_mode",
                "plan": plan,
            })),
        );
        ToolOutput {
            content: format!(
                "Plan recorded ({} lines). Proceed with implementation; use todo_write to track step progress.",
                plan.lines().count()
            ),
            is_error: false,
            meta: None,
        }
    }

    /// Single-Agent Uplift B1: 执行 ask_user_question 工具。
    ///
    /// 行为：
    ///   1. 解析 input.questions[]；任何 schema 偏差立即结构化报错，让 LLM 自己重试。
    ///   2. 用 uuid 生成 session_id，注册到 user_questions 全局表拿到 oneshot::Receiver。
    ///   3. emit 一条 `system_hint` 事件，meta.kind="ask_user_question"，meta.session_id
    ///      + meta.questions 让前端 AskUserQuestionLine 渲染卡片。
    ///   4. select! 等：
    ///        - oneshot 完成 → 用户答了 → 返回 JSON answers 给 LLM
    ///        - 30 分钟超时 → 撤销 session，返回 timed_out=true
    ///        - cancel_token 触发 → 撤销 session，返回 cancelled
    ///   5. 不论哪条分支结束都 emit 一条 `system_hint` (kind=`"ask_user_question_resolved"`)
    ///      让前端从"等输入"UI 退回到"已回答"摘要。
    async fn execute_ask_user_question(
        &self,
        agent_id: &str,
        input: &serde_json::Value,
    ) -> crate::tools::ToolOutput {
        use crate::tools::ToolOutput;

        enum AskOutcome {
            Answered(crate::agent::user_questions::UserAnswerSet),
            TimedOut,
            Cancelled,
        }

        #[derive(serde::Deserialize)]
        struct OptionIn {
            id: String,
            label: String,
        }
        #[derive(serde::Deserialize)]
        struct QuestionIn {
            id: String,
            prompt: String,
            options: Vec<OptionIn>,
            #[serde(default)]
            allow_multiple: bool,
        }
        #[derive(serde::Deserialize)]
        struct AskInput {
            questions: Vec<QuestionIn>,
        }

        let parsed: AskInput = match serde_json::from_value(input.clone()) {
            Ok(v) => v,
            Err(e) => {
                return ToolOutput {
                    content: serde_json::json!({
                        "error": "parameter_error",
                        "message": format!("ask_user_question input parse failed: {e}"),
                    })
                    .to_string(),
                    is_error: true,
                    meta: None,
                };
            }
        };
        if parsed.questions.is_empty() {
            return ToolOutput {
                content: serde_json::json!({
                    "error": "parameter_error",
                    "message": "ask_user_question requires at least one question.",
                })
                .to_string(),
                is_error: true,
                meta: None,
            };
        }
        for q in &parsed.questions {
            if q.options.len() < 2 {
                return ToolOutput {
                    content: serde_json::json!({
                        "error": "parameter_error",
                        "message": format!(
                            "Question `{}` has fewer than 2 options. Provide multiple choices \
                             so the user has something to pick.", q.id
                        ),
                    })
                    .to_string(),
                    is_error: true,
                    meta: None,
                };
            }
        }

        let session_id = uuid::Uuid::new_v4().to_string();
        let rx = crate::agent::user_questions::register(&session_id);

        let questions_meta = serde_json::json!(parsed
            .questions
            .iter()
            .map(|q| serde_json::json!({
                "id": q.id,
                "prompt": q.prompt,
                "allow_multiple": q.allow_multiple,
                "options": q.options.iter().map(|o| serde_json::json!({
                    "id": o.id,
                    "label": o.label,
                })).collect::<Vec<_>>(),
            }))
            .collect::<Vec<_>>());

        let step = self.read_agent_step(agent_id);
        self.emit_event_with_meta(
            agent_id,
            step,
            "system_hint",
            &format!(
                "[ask-user] {} question(s) — waiting for your answer",
                parsed.questions.len()
            ),
            Some(serde_json::json!({
                "kind": "ask_user_question",
                "session_id": session_id,
                "agent_id": agent_id,
                "questions": questions_meta,
            })),
        );

        // 30 分钟兜底；和工具描述里的 timeout 一致。
        let timeout = std::time::Duration::from_secs(30 * 60);

        let outcome = tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => {
                crate::agent::user_questions::drop_pending(&session_id);
                AskOutcome::Cancelled
            }
            res = rx => {
                match res {
                    Ok(answers) => AskOutcome::Answered(answers),
                    Err(_) => AskOutcome::Cancelled, // sender dropped
                }
            }
            _ = tokio::time::sleep(timeout) => {
                crate::agent::user_questions::drop_pending(&session_id);
                AskOutcome::TimedOut
            }
        };

        // 通知前端：不管哪条分支都让卡片切回"已结束"。
        let resolution_meta = match &outcome {
            AskOutcome::Answered(set) => serde_json::json!({
                "kind": "ask_user_question_resolved",
                "session_id": session_id,
                "outcome": "answered",
                "answers": set.answers,
            }),
            AskOutcome::TimedOut => serde_json::json!({
                "kind": "ask_user_question_resolved",
                "session_id": session_id,
                "outcome": "timed_out",
            }),
            AskOutcome::Cancelled => serde_json::json!({
                "kind": "ask_user_question_resolved",
                "session_id": session_id,
                "outcome": "cancelled",
            }),
        };
        let summary_text = match &outcome {
            AskOutcome::Answered(_) => "[ask-user] answers received",
            AskOutcome::TimedOut => "[ask-user] timed out (no answer in 30 min)",
            AskOutcome::Cancelled => "[ask-user] cancelled",
        };
        self.emit_event_with_meta(
            agent_id,
            step,
            "system_hint",
            summary_text,
            Some(resolution_meta),
        );

        // 给 LLM 的返回值：保持简单 JSON。answered 时把 question id → option id 列表 echo 回去。
        let payload = match outcome {
            AskOutcome::Answered(set) => serde_json::json!({
                "session_id": session_id,
                "answers": set.answers,
            }),
            AskOutcome::TimedOut => serde_json::json!({
                "session_id": session_id,
                "timed_out": true,
                "hint": "User did not answer in 30 minutes. Pick a sensible default and proceed, \
                        or call task_complete to report you cannot continue.",
            }),
            AskOutcome::Cancelled => serde_json::json!({
                "session_id": session_id,
                "cancelled": true,
            }),
        };
        ToolOutput {
            content: payload.to_string(),
            is_error: false,
            meta: None,
        }
    }

    /// Helper：从 DB 读 agent.current_step，给那些没有 step 上下文的代码路径用
    /// （比如 todo_write 不在主循环 step 里被调用——其实在的，但这层封装让加点更随意）。
    fn read_agent_step(&self, agent_id: &str) -> u32 {
        let db = self.app_handle.state::<Database>();
        db.with_conn(|conn| {
            conn.query_row(
                "SELECT current_step FROM agents WHERE id = ?1",
                rusqlite::params![agent_id],
                |row| row.get::<_, i64>(0),
            )
            .map(|v| v as u32)
            .or_else(|_| Ok(0u32))
        })
        .unwrap_or(0)
    }

    /// 执行 publish_artifact 工具：基于 agent_id 反查 task_id / mission_id，
    /// 调用 artifacts 模块的校验 + 持久化路径。
    async fn execute_publish_artifact(
        &self,
        agent_id: &str,
        input: &serde_json::Value,
    ) -> crate::tools::ToolOutput {
        use crate::agent::artifacts::{record_publish, PublishArtifactInput};
        use crate::tools::ToolOutput;
        let parsed: PublishArtifactInput = match serde_json::from_value(input.clone()) {
            Ok(v) => v,
            Err(e) => {
                return ToolOutput {
                    content: serde_json::json!({
                        "error": "parameter_error",
                        "message": format!("publish_artifact input parse failed: {e}"),
                    })
                    .to_string(),
                    is_error: true,
                    meta: None,
                };
            }
        };
        let db = self.app_handle.state::<Database>();
        let agent = agent_id.to_string();
        let workspace = self.workspace_root.clone();
        let parsed_for_db = parsed.clone();
        let result = db.with_conn(move |conn| {
            let Some(task_id) = queries::get_task_id_for_agent(conn, &agent)? else {
                return Ok(None);
            };
            let mission_id = queries::get_mission_id_for_agent(conn, &agent)?
                .ok_or_else(|| anyhow::anyhow!("agent {agent} has no mission binding"))?;
            let decls_json: String = conn
                .query_row(
                    "SELECT produces_artifacts FROM tasks WHERE id = ?1",
                    rusqlite::params![&task_id],
                    |row| row.get::<_, String>(0),
                )
                .unwrap_or_else(|_| "[]".to_string());
            let decls: Vec<crate::agent::artifacts::ArtifactDecl> =
                serde_json::from_str(&decls_json).unwrap_or_default();
            let artifact = record_publish(
                conn,
                &workspace,
                &mission_id,
                &task_id,
                &parsed_for_db,
                Some(&decls),
            )
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
            mark_mission_delivery_stale_best_effort(
                conn,
                &mission_id,
                "artifact publish succeeded",
            );
            Ok(Some(artifact))
        });
        match result {
            Ok(Some(artifact)) => {
                let _ = self.app_handle.emit(
                    "artifact-published",
                    serde_json::json!({
                        "agentId": agent_id,
                        "artifactId": artifact.id,
                        "missionId": artifact.mission_id,
                        "taskId": artifact.producer_task_id,
                        "type": artifact.artifact_type,
                        "localName": artifact.local_name,
                        "filePaths": artifact.file_paths,
                    }),
                );
                ToolOutput {
                    content: format!(
                        "Published artifact `{}` ({}) with {} file(s).",
                        artifact.local_name,
                        artifact.artifact_type,
                        artifact.file_paths.len()
                    ),
                    is_error: false,
                    meta: None,
                }
            }
            Ok(None) => ToolOutput {
                content: format!(
                    "Artifact `{}` accepted for this dev-only agent with {} file(s).",
                    parsed.local_name,
                    parsed.file_paths.len()
                ),
                is_error: false,
                meta: None,
            },
            Err(e) => ToolOutput {
                content: serde_json::json!({
                    "error": "artifact_error",
                    "message": e.to_string(),
                })
                .to_string(),
                is_error: true,
                meta: None,
            },
        }
    }

    /// 执行 `report_upstream_defect` 工具：反查当前 task_id → 校验 target 在上游闭包内 →
    /// 去重 → 插入 `task_defect_reports`(status='open') → 双向记事件 → 返回"已受理"。
    ///
    /// 展开动作由 scheduler poll 统一消费，agent 这里**不阻塞**。这是关键设计：
    /// agent 的 worktree 从上游产物派生，等在这里也等不到新版本；本 agent 的克隆
    /// 会重跑，现在这次执行的产出注定被 supersede，卡住只是白烧 wall-clock。
    async fn execute_report_upstream_defect(
        &self,
        agent_id: &str,
        step: u32,
        input: &serde_json::Value,
    ) -> crate::tools::ToolOutput {
        use crate::tools::ToolOutput;

        #[derive(Debug, serde::Deserialize)]
        struct Input {
            target_task_id: String,
            severity: String, // "blocking" | "major" | "minor"
            description: String,
            evidence: String,
            artifact_ref: Option<String>,
        }

        let parsed: Input = match serde_json::from_value(input.clone()) {
            Ok(v) => v,
            Err(e) => {
                return ToolOutput {
                    content: serde_json::json!({
                        "error": "parameter_error",
                        "message": format!("report_upstream_defect input parse failed: {e}"),
                    })
                    .to_string(),
                    is_error: true,
                    meta: None,
                };
            }
        };

        let db = self.app_handle.state::<Database>();
        let agent = agent_id.to_string();
        // 闭包要 move 走 parsed，但事件与返回文案还要用到这两个字段——先留一份副本。
        let target_task_id = parsed.target_task_id.clone();
        let severity = parsed.severity.clone();
        let result = db.with_conn(move |conn| {
            crate::agent::rework::file_agent_defect_report(
                conn,
                &agent,
                &crate::agent::rework::AgentDefectRequest {
                    target_task_id: &parsed.target_task_id,
                    severity: &parsed.severity,
                    description: &parsed.description,
                    evidence: &parsed.evidence,
                    artifact_ref: parsed.artifact_ref.as_deref(),
                },
            )
        });

        match result {
            Ok(filed) => {
                let (mission_id, reporter_task_id, defect_id, was_dup) = (
                    filed.mission_id,
                    filed.reporter_task_id,
                    filed.defect_id,
                    filed.was_duplicate,
                );
                // 记在 reporter 自己的事件流上（emit + 落 agent_events.kind='defect_reported'，
                // 迁移 046 已把这个 kind 加进 CHECK 约束）。target 侧的 `defect_received`
                // 由 scheduler 在展开那一波时补——此刻 target 的 agent 可能早就退出了，
                // 事件挂在一个已结束的 agent 上对用户没有意义。
                self.emit_event_with_meta(
                    agent_id,
                    step,
                    "defect_reported",
                    &format!(
                        "Reported {} defect against upstream task {}",
                        severity, target_task_id
                    ),
                    Some(serde_json::json!({
                        "defectId": defect_id,
                        "missionId": mission_id,
                        "targetTaskId": target_task_id,
                        "reporterTaskId": reporter_task_id,
                        "severity": severity,
                        "duplicate": was_dup,
                    })),
                );

                let _ = self.app_handle.emit(
                    "defect-reported",
                    serde_json::json!({
                        "missionId": mission_id,
                        "defectId": defect_id,
                        "targetTaskId": target_task_id,
                        "reporterTaskId": reporter_task_id,
                        "severity": severity,
                        "duplicate": was_dup,
                    }),
                );

                let msg = if was_dup {
                    format!(
                        "Defect report accepted (duplicate of existing report {defect_id}). \
                         Continue your work and call task_complete when ready."
                    )
                } else {
                    format!(
                        "Defect report {} filed against task {}. The orchestrator will \
                         evaluate it for rework; a rerun is NOT guaranteed (depends on \
                         rework budget and severity). Continue your work and call \
                         task_complete when ready.",
                        defect_id, target_task_id
                    )
                };
                ToolOutput {
                    content: msg,
                    is_error: false,
                    meta: None,
                }
            }
            Err(e) => ToolOutput {
                content: serde_json::json!({
                    "error": "defect_report_error",
                    "message": e.to_string(),
                })
                .to_string(),
                is_error: true,
                meta: None,
            },
        }
    }

    /// 执行 guardrails 并决定后续动作。
    ///
    /// `task_description` 与 `summary` 一并传给 `LlmJudge`，作为评判的素材。
    async fn evaluate_completion(
        &self,
        agent_id: &str,
        step: u32,
        summary: &str,
        opts: &AgentRunOptions,
    ) -> CompletionOutcome {
        let db = self.app_handle.state::<Database>();
        let (task_id_opt, mission_id_opt) = match db.with_conn(|conn| {
            let task_id = queries::get_task_id_for_agent(conn, agent_id)?;
            let mission_id = queries::get_mission_id_for_agent(conn, agent_id)?;
            Ok((task_id, mission_id))
        }) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("evaluate_completion: cannot resolve agent->task: {e}");
                return CompletionOutcome::Completed;
            }
        };

        let has_task = task_id_opt.is_some();
        let has_explicit_contract = opts
            .task_contract
            .as_ref()
            .map(|contract| !contract.is_empty())
            .unwrap_or(false);
        let has_explicit_guardrails =
            !opts.guardrails.is_empty() || !opts.produces.is_empty() || has_explicit_contract;
        let task_id = match task_id_opt {
            Some(t) => t,
            None if has_explicit_guardrails => {
                tracing::warn!(
                    "Agent {agent_id} has no task; running explicit completion guardrails with synthetic task id"
                );
                agent_id.to_string()
            }
            None => {
                tracing::warn!("Agent {agent_id} has no task; treating task_complete as success");
                return CompletionOutcome::Completed;
            }
        };
        let mission_id = mission_id_opt.unwrap_or_default();

        // 取 LLM provider（LlmJudge 用）。失败时退化为 None（LlmJudge 走 warn+pass 路径）。
        let (llm_for_judge, model_for_judge): (
            Option<std::sync::Arc<dyn crate::llm::LlmProvider>>,
            Option<String>,
        ) = match crate::commands::build_provider(&self.app_handle) {
            Ok((p, m)) => (Some(p), Some(m)),
            Err(_) => (None, None),
        };

        // 取 task description（LlmJudge 上下文）
        let task_desc_for_judge: Option<String> = if has_task {
            db.with_conn(|conn| {
                conn.query_row(
                    "SELECT description FROM tasks WHERE id = ?1",
                    rusqlite::params![&task_id],
                    |row| row.get::<_, String>(0),
                )
                .map(Some)
                .or_else(|_| Ok(None))
            })
            .unwrap_or(None)
        } else {
            None
        };

        let ctx = GuardrailContext {
            task_id: &task_id,
            mission_id: &mission_id,
            repo_root: &self.workspace_root,
            expected_output: opts.expected_output.clone(),
            produces: opts.produces.clone(),
            task_description: task_desc_for_judge,
            completion_summary: Some(summary.to_string()),
            llm: llm_for_judge,
            default_model: model_for_judge,
        };

        let guardrails: Vec<Guardrail> = if opts.guardrails.is_empty() {
            // 即便 task 没显式声明 guardrail，仍跑一次"产出对账" 以避免 Agent 谎称完成
            if !opts.produces.is_empty() {
                vec![Guardrail::ArtifactsExist]
            } else {
                Vec::new()
            }
        } else {
            opts.guardrails.clone()
        };

        if let Some(contract) = opts
            .task_contract
            .as_ref()
            .filter(|contract| !contract.is_empty())
        {
            let contract_ctx = ContractContext {
                repo_root: &self.workspace_root,
                completion_summary: Some(summary),
            };
            let result = task_contract::validate_task_contract(contract, &contract_ctx);
            let serialized = serde_json::to_string(&result.reports).unwrap_or_default();
            let reports_meta = serde_json::to_value(&result.reports).ok();
            self.emit_event_with_meta(
                agent_id,
                step,
                if result.all_passed {
                    "contract_pass"
                } else {
                    "contract_fail"
                },
                &serialized,
                reports_meta,
            );
            if !result.all_passed {
                return CompletionOutcome::Retry {
                    feedback: result.format_failure_for_agent(),
                };
            }
        }

        if guardrails.is_empty() {
            self.emit_event(
                agent_id,
                step,
                "guardrail_summary",
                "no legacy guardrails configured after task contract validation; accepting task_complete",
            );
            return CompletionOutcome::Completed;
        }

        let result = guardrail::run_guardrails(&guardrails, &ctx, &db).await;
        let serialized = serde_json::to_string(&result.reports).unwrap_or_default();
        // Single-Agent Uplift Phase 0.2: 把 reports 直接作为 meta，前端可按 array 渲染
        // 每条 guardrail 的 pass/fail badge + 折叠 detail，不再让用户看一坨 JSON 串。
        let reports_meta = serde_json::to_value(&result.reports).ok();
        self.emit_event_with_meta(
            agent_id,
            step,
            if result.all_passed {
                "guardrail_pass"
            } else {
                "guardrail_fail"
            },
            &serialized,
            reports_meta,
        );
        let _ = summary; // 仅用于事件层；持久化在 caller 处
        if result.all_passed {
            CompletionOutcome::Completed
        } else {
            CompletionOutcome::Retry {
                feedback: result.format_failure_for_agent(),
            }
        }
    }

    fn finish_cancelled(&self, agent_id: &str, step: u32) -> Result<AgentStatus> {
        self.expire_agent_notes(agent_id);
        self.emit_event(agent_id, step, "status_change", "cancelled");
        self.update_agent_status(agent_id, "cancelled");
        self.mark_task_failed_with_reason(agent_id, "cancelled", "cancelled: user stop");
        Ok(AgentStatus::Cancelled)
    }

    /// 在 engine 层把失败原因写入 `tasks.last_error` + `agents.error_message`，让前端 DAG /
    /// TaskDetailPanel 能直接 hover 看为什么红了。`reason` 推荐带分类前缀
    /// （`timeout:` / `max_steps:` / `guardrail:` / `cancelled:` / `llm_error:`）。

    fn mark_task_failed_with_reason(&self, agent_id: &str, status: &str, reason: &str) {
        let db = self.app_handle.state::<Database>();
        let aid = agent_id.to_string();
        let st = status.to_string();
        let r = reason.to_string();
        let _ = db.with_conn(move |conn| {
            queries::fail_task_for_agent(conn, &aid, &st, &r)?;
            conn.execute(
                "UPDATE agents SET error_message = COALESCE(error_message, ?2), \
                 updated_at = datetime('now') WHERE id = ?1",
                rusqlite::params![&aid, &r],
            )?;
            Ok(())
        });
    }

    fn emit_event(&self, agent_id: &str, step: u32, kind: &str, content: &str) {
        self.emit_event_with_meta(agent_id, step, kind, content, None);
    }

    /// Single-Agent Uplift Phase 0.2: emit + persist 一个带结构化 meta 的事件。
    /// `meta` 不为 None 时同时进 `agent-event` 推送和 `agent_events.meta` 列。
    /// 前端按 kind 决定如何解析（不同 kind 的 schema 各不一样，记得保持兼容）。
    fn emit_event_with_meta(
        &self,
        agent_id: &str,
        step: u32,
        kind: &str,
        content: &str,
        meta: Option<serde_json::Value>,
    ) {
        emit_event_raw(&self.app_handle, agent_id, step, kind, content, meta);
    }

    fn update_agent_status(&self, agent_id: &str, status: &str) {
        let db = self.app_handle.state::<Database>();
        if let Err(e) = db.with_conn(|conn| {
            conn.execute(
                "UPDATE agents SET status = ?1, updated_at = datetime('now') WHERE id = ?2",
                rusqlite::params![status, agent_id],
            )?;
            Ok(())
        }) {
            tracing::warn!("Failed to update agent status: {e}");
        }
    }

    fn persist_completion_summary(&self, agent_id: &str, summary: &str) {
        if summary.trim().is_empty() {
            return;
        }
        let db = self.app_handle.state::<Database>();
        let agent = agent_id.to_string();
        let summary_owned = summary.to_string();
        if let Err(e) = db.with_conn(move |conn| {
            if let Some(task_id) = queries::get_task_id_for_agent(conn, &agent)? {
                conn.execute(
                    "UPDATE tasks SET completion_summary = ?1 WHERE id = ?2",
                    rusqlite::params![summary_owned, task_id],
                )?;
            }
            Ok(())
        }) {
            tracing::warn!("Failed to persist completion summary: {e}");
        }
    }

    fn persist_task_handoff_packet(&self, agent_id: &str, task_complete_input: &serde_json::Value) {
        let db = self.app_handle.state::<Database>();
        let agent = agent_id.to_string();
        let input = task_complete_input.clone();
        if let Err(e) = db.with_conn(move |conn| {
            use rusqlite::OptionalExtension;

            let Some(task_id) = queries::get_task_id_for_agent(conn, &agent)? else {
                return Ok(());
            };

            let Some((mission_id, title, description)) = conn
                .query_row(
                    "SELECT mission_id, title, COALESCE(description, '') FROM tasks WHERE id = ?1",
                    rusqlite::params![&task_id],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()?
            else {
                tracing::warn!(agent_id = %agent, task_id = %task_id, "Cannot persist handoff: task row not found");
                return Ok(());
            };

            let generation_status = if task_complete_handoff_is_agent_authored(&input) {
                "agent_authored"
            } else {
                "fallback"
            };

            if generation_status == "fallback" {
                if let Some(existing) = queries::get_task_handoff_packet(conn, &task_id)? {
                    if existing.generation_status == "agent_authored" {
                        tracing::debug!(
                            task_id = %task_id,
                            "Skipping fallback handoff persistence because an agent-authored packet already exists"
                        );
                        return Ok(());
                    }
                }
            }

            let published_artifacts = queries::list_artifacts_for_task(conn, &task_id)?
                .into_iter()
                .filter(|artifact| artifact.published)
                .map(|artifact| {
                    let file_paths = serde_json::from_str::<Vec<String>>(&artifact.file_paths)
                        .unwrap_or_default();
                    DeliveryArtifactRef {
                        artifact_id: Some(artifact.id),
                        local_name: artifact.local_name,
                        artifact_type: artifact.artifact_type,
                        summary: artifact.summary,
                        file_paths,
                    }
                })
                .collect::<Vec<_>>();

            let packet = TaskHandoffPacket::from_task_complete_value(
                &mission_id,
                &task_id,
                title,
                description,
                &input,
                published_artifacts,
            )?;
            let packet_json = serde_json::to_string(&packet)?;
            queries::upsert_task_handoff_packet(
                conn,
                &task_id,
                &mission_id,
                &packet_json,
                generation_status,
            )?;
            mark_mission_delivery_stale_best_effort(
                conn,
                &mission_id,
                "task handoff persistence changed",
            );
            Ok(())
        }) {
            tracing::warn!(agent_id = %agent_id, "Failed to persist task handoff packet: {e}");
        }
    }

    fn persist_cost_record(
        &self,
        agent_id: &str,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
    ) {
        let db = self.app_handle.state::<Database>();
        let record_id = Uuid::new_v4().to_string();
        if let Err(e) = db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO cost_records (id, agent_id, model, input_tokens, output_tokens, cost_usd)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![record_id, agent_id, model, input_tokens as i64, output_tokens as i64, cost_usd],
            )?;
            Ok(())
        }) {
            tracing::warn!("Failed to persist cost record: {e}");
        }
    }

    fn accumulate_agent_cost(
        &self,
        agent_id: &str,
        input_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
    ) {
        let db = self.app_handle.state::<Database>();
        let total_tokens = input_tokens + output_tokens;
        if let Err(e) = db.with_conn(|conn| {
            conn.execute(
                "UPDATE agents SET tokens_used = tokens_used + ?1, cost_usd = cost_usd + ?2, updated_at = datetime('now') WHERE id = ?3",
                rusqlite::params![total_tokens as i64, cost_usd, agent_id],
            )?;
            Ok(())
        }) {
            tracing::warn!("Failed to accumulate agent cost: {e}");
        }
    }

    fn update_agent_step(&self, agent_id: &str, step: u32) {
        let db = self.app_handle.state::<Database>();
        if let Err(e) = db.with_conn(|conn| {
            conn.execute(
                "UPDATE agents SET current_step = ?1, updated_at = datetime('now') WHERE id = ?2",
                rusqlite::params![step, agent_id],
            )?;
            Ok(())
        }) {
            tracing::warn!("Failed to update agent step: {e}");
        }
    }

    fn expire_agent_notes(&self, agent_id: &str) {
        let db = self.app_handle.state::<Database>();
        match db.with_conn(|conn| queries::expire_notes_for_agent(conn, agent_id)) {
            Ok(count) if count > 0 => {
                tracing::info!("Expired {count} queued note(s) for agent {agent_id}");
            }
            Err(e) => {
                tracing::warn!("Failed to expire notes for agent {agent_id}: {e}");
            }
            _ => {}
        }
    }

}

enum CompletionOutcome {
    Completed,
    Retry { feedback: String },
}

fn render_task_contract_brief(contract: Option<&TaskContract>) -> String {
    let Some(contract) = contract.filter(|contract| !contract.is_empty()) else {
        return String::new();
    };
    let mut lines = Vec::new();
    lines.push("\n- Active task contract validation is enabled; task_complete will be accepted only after the declared final response and artifact contract passes.".to_string());
    if let Some(final_response) = &contract.final_response {
        if final_response.required {
            let mut parts = vec!["final response required".to_string()];
            match final_response.format {
                task_contract::FinalResponseFormat::Json => parts.push("valid JSON".to_string()),
                task_contract::FinalResponseFormat::Text => parts.push("text".to_string()),
                task_contract::FinalResponseFormat::Any => {}
            }
            if final_response.fenced {
                parts.push("fenced code block".to_string());
            }
            if !final_response.required_json_keys.is_empty() {
                parts.push(format!(
                    "keys: {}",
                    final_response.required_json_keys.join(", ")
                ));
            }
            lines.push(format!(
                "  - Final response contract: {}.",
                parts.join("; ")
            ));
        }
    }
    if !contract.artifacts.is_empty() {
        lines.push(format!(
            "  - Required artifact contract(s): {}. Create these artifacts early, keep them non-empty and parseable, replace placeholders, then validate before task_complete.",
            contract.required_artifact_paths().join(", ")
        ));
        let text_length_constraints = contract
            .artifacts
            .iter()
            .filter_map(|artifact| {
                let mut parts = Vec::new();
                if let Some(min) = artifact.min_text_chars {
                    parts.push(format!("at least {min} chars"));
                }
                if let Some(max) = artifact.max_non_ws_chars {
                    parts.push(format!("at most {max} non-whitespace chars"));
                }
                (!parts.is_empty()).then(|| format!("{} ({})", artifact.path, parts.join(", ")))
            })
            .collect::<Vec<_>>();
        if !text_length_constraints.is_empty() {
            lines.push(format!(
                "  - Text length contract(s): {}. Keep generated text artifacts within these bounds before task_complete.",
                text_length_constraints.join("; ")
            ));
        }
        let notebook_paths = contract
            .artifacts
            .iter()
            .filter(|artifact| {
                artifact.kind == task_contract::ArtifactKind::Notebook
                    || artifact.path.ends_with(".ipynb")
            })
            .map(|artifact| artifact.path.as_str())
            .collect::<Vec<_>>();
        if !notebook_paths.is_empty() {
            let static_paths = contract
                .artifacts
                .iter()
                .filter(|artifact| artifact.require_static_visible_derived_values)
                .map(|artifact| artifact.path.as_str())
                .collect::<Vec<_>>();
            if !static_paths.is_empty() {
                lines.push(format!(
                    "  - Notebook static visibility contract: for {}, if a code cell computes final values from variables, keep the derivation and also make the final computed constants visibly present in notebook source comments, assertions, literals, or saved outputs.",
                    static_paths.join(", ")
                ));
            }
        }
    }
    if contract.source_grounding.is_some() {
        lines.push("  - Source grounding contract: preserve required quoted/source marker substrings verbatim in the final response when requested.".to_string());
    }
    lines.join("\n")
}

fn render_guardrail_brief(guardrails: &[Guardrail]) -> String {
    if guardrails.is_empty() {
        return String::new();
    }
    let mut out = String::from("\n- Active guardrails for completion: ");
    let names: Vec<&str> = guardrails.iter().map(|g| g.name()).collect();
    out.push_str(&names.join(", "));
    out
}

fn render_produces_brief(produces: &[(String, String)]) -> String {
    if produces.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = produces
        .iter()
        .map(|(name, ty)| format!("  - {name} ({ty})"))
        .collect();
    format!("\n\n## Required Artifacts\n{}", lines.join("\n"))
}

/// 无 `&self` 的事件发送 + 持久化 helper（harness event sink 需要在闭包里调用）。
fn emit_event_raw(
    app_handle: &tauri::AppHandle,
    agent_id: &str,
    step: u32,
    kind: &str,
    content: &str,
    meta: Option<serde_json::Value>,
) {
    let _ = app_handle.emit(
        "agent-event",
        AgentEventPayload {
            agent_id: agent_id.to_string(),
            step,
            kind: kind.to_string(),
            content: content.to_string(),
            meta: meta.clone(),
        },
    );

    let db = app_handle.state::<Database>();
    let event_id = Uuid::new_v4().to_string();
    let meta_str = meta.as_ref().map(|v| v.to_string());
    if let Err(e) = db.with_conn(|conn| {
        crate::db::queries::insert_event_with_meta(
            conn,
            &event_id,
            agent_id,
            step as i64,
            kind,
            content,
            meta_str.as_deref(),
        )
    }) {
        tracing::warn!("Failed to persist agent event (kind={kind}): {e}");
    }
}

fn emit_stream_raw(
    app_handle: &tauri::AppHandle,
    agent_id: &str,
    step: u32,
    kind: &str,
    content: &str,
    meta: Option<serde_json::Value>,
) {
    let _ = app_handle.emit(
        "agent-stream",
        AgentEventPayload {
            agent_id: agent_id.to_string(),
            step,
            kind: kind.to_string(),
            content: content.to_string(),
            meta,
        },
    );
}

/// 把 unified harness 的归一化事件映射到 AgentSwarm 的 `agent-event` / `agent-stream`。
/// Strip the MCP namespace CodeAgentCLI adds for model-visible tool names.
fn canonical_coding_tool_name(name: &str) -> String {
    name.strip_prefix("mcp__agent_swarm__")
        .or_else(|| name.strip_prefix("agent_swarm_"))
        .unwrap_or(name)
        .to_string()
}

/// AgentSwarm workflow tools that the coding-agent harness exposes through the
/// local MCP bridge. File/shell execution is handled natively by CodeAgentCLI;
/// these are the orchestration tools that live in AgentSwarm's DB/UI layer.
fn coding_workflow_tool_definitions() -> Vec<crate::llm::ToolDefinition> {
    vec![
        crate::tools::todo_write_tool_definition(),
        crate::tools::enter_plan_mode_tool_definition(),
        crate::tools::ask_user_question_tool_definition(),
        crate::agent::artifacts::publish_artifact_tool_definition(),
        crate::tools::report_upstream_defect_tool_definition(),
        crate::tools::task_complete_tool_definition(),
    ]
}

fn custom_tool_from_definition(
    definition: &crate::llm::ToolDefinition,
) -> crate::harness::CustomTool {
    crate::harness::CustomTool::new(
        definition.name.clone(),
        definition.description.clone(),
        definition.input_schema.clone(),
    )
}

/// MCP bridge handler for the coding agent: exposes AgentSwarm workflow tools
/// (plus any caller-supplied custom tools) to CodeAgentCLI.
struct CodingAgentMcpHandler {
    /// Lightweight engine context used to reuse the existing tool handlers
    /// (`execute_todo_write`, `execute_publish_artifact`, ...). Those handlers
    /// only depend on `app_handle`, `workspace_root`, and `cancel_token`, all
    /// of which are shared with the running engine.
    engine: AgentEngine,
    agent_id: String,
    workflow_tools: Vec<crate::harness::CustomTool>,
    extra_tools: Vec<crate::harness::CustomTool>,
    custom_tool_handler: Option<Arc<dyn CustomToolHandler>>,
    /// Full `task_complete` tool input captured from the MCP bridge (summary +
    /// optional handoff packet). Taken once per harness invocation.
    completion: std::sync::Mutex<Option<serde_json::Value>>,
}

impl std::fmt::Debug for CodingAgentMcpHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodingAgentMcpHandler")
            .field("agent_id", &self.agent_id)
            .field("workflow_tools", &self.workflow_tools.len())
            .field("extra_tools", &self.extra_tools.len())
            .finish()
    }
}

impl CodingAgentMcpHandler {
    fn new(
        engine: AgentEngine,
        agent_id: &str,
        extra_tools: &[crate::llm::ToolDefinition],
        custom_tool_handler: Option<Arc<dyn CustomToolHandler>>,
    ) -> Self {
        let workflow_tools = coding_workflow_tool_definitions()
            .iter()
            .map(custom_tool_from_definition)
            .collect();
        let extra_tools = extra_tools
            .iter()
            .filter(|definition| {
                !coding_workflow_tool_definitions()
                    .iter()
                    .any(|workflow| workflow.name == definition.name)
            })
            .map(custom_tool_from_definition)
            .collect();
        Self {
            engine,
            agent_id: agent_id.to_string(),
            workflow_tools,
            extra_tools,
            custom_tool_handler,
            completion: std::sync::Mutex::new(None),
        }
    }

    fn take_completion(&self) -> Option<serde_json::Value> {
        self.completion.lock().ok().and_then(|mut slot| slot.take())
    }
}

fn tool_output_to_custom_result(output: crate::tools::ToolOutput) -> crate::harness::CustomToolResult {
    if output.is_error {
        crate::harness::CustomToolResult::err(output.content)
    } else {
        crate::harness::CustomToolResult::ok(output.content)
    }
}

/// Validate and record a bridged `task_complete` call. The full input (summary
/// + optional handoff packet) is returned to the harness loop once the turn
/// ends, so guardrail validation and handoff persistence keep working.
fn record_task_completion(
    slot: &std::sync::Mutex<Option<serde_json::Value>>,
    input: &serde_json::Value,
) -> crate::harness::CustomToolResult {
    use crate::harness::CustomToolResult;
    let summary = input
        .get("summary")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if summary.is_empty() {
        return CustomToolResult::err(
            r#"{"error":"parameter_error","message":"task_complete requires a non-empty `summary` string."}"#,
        );
    }
    match slot.lock() {
        Ok(mut slot) => *slot = Some(input.clone()),
        Err(_) => {
            return CustomToolResult::err(
                r#"{"error":"internal","message":"completion state lock poisoned"}"#,
            )
        }
    }
    CustomToolResult::ok(
        "Completion recorded. Automated guardrails will validate the workspace after your final reply.",
    )
}

#[async_trait::async_trait]
impl crate::harness::CustomToolHandler for CodingAgentMcpHandler {
    fn tools(&self) -> Vec<crate::harness::CustomTool> {
        self.workflow_tools
            .iter()
            .chain(self.extra_tools.iter())
            .cloned()
            .collect()
    }

    async fn call_tool(&self, name: &str, input: serde_json::Value) -> crate::harness::CustomToolResult {
        use crate::harness::CustomToolResult;
        use crate::tools::TASK_COMPLETE_TOOL;

        if let Some(handler) = self.custom_tool_handler.as_ref() {
            if handler.handles_tool(name) {
                return tool_output_to_custom_result(handler.execute_tool(name, &input).await);
            }
        }

        match name {
            "todo_write" => {
                tool_output_to_custom_result(
                    self.engine
                        .execute_todo_write(&self.agent_id, &input)
                        .await,
                )
            }
            "enter_plan_mode" => tool_output_to_custom_result(
                self.engine
                    .execute_enter_plan_mode(&self.agent_id, &input),
            ),
            "ask_user_question" => {
                tool_output_to_custom_result(
                    self.engine
                        .execute_ask_user_question(&self.agent_id, &input)
                        .await,
                )
            }
            "publish_artifact" => {
                tool_output_to_custom_result(
                    self.engine
                        .execute_publish_artifact(&self.agent_id, &input)
                        .await,
                )
            }
            "report_upstream_defect" => {
                let step = self.engine.read_agent_step(&self.agent_id);
                tool_output_to_custom_result(
                    self.engine
                        .execute_report_upstream_defect(&self.agent_id, step, &input)
                        .await,
                )
            }
            TASK_COMPLETE_TOOL => record_task_completion(&self.completion, &input),
            other => CustomToolResult::err(format!(
                r#"{{"error":"unknown_tool","message":"Unknown AgentSwarm workflow tool: {other}"}}"#
            )),
        }
    }
}

fn harness_event_sink(
    app_handle: &tauri::AppHandle,
    agent_id: &str,
    step_counter: &std::sync::atomic::AtomicU32,
    event: crate::harness::HarnessEvent,
) {
    use crate::harness::HarnessEvent;
    use std::sync::atomic::Ordering;

    let step = step_counter.load(Ordering::Relaxed);
    match event {
        HarnessEvent::SessionStarted {
            session_id,
            model,
            tools,
            cwd,
        } => {
            emit_event_raw(
                app_handle,
                agent_id,
                step,
                "message",
                &format!(
                    "CodeAgentCLI harness session started ({model}, {} tools)",
                    tools.len()
                ),
                Some(serde_json::json!({
                    "harness": "codeagentcli",
                    "session_id": session_id,
                    "model": model,
                    "tools": tools,
                    "cwd": cwd,
                })),
            );
        }
        HarnessEvent::TurnStarted => {
            step_counter.fetch_add(1, Ordering::Relaxed);
        }
        HarnessEvent::TextDelta { text } => {
            emit_stream_raw(app_handle, agent_id, step, "text_delta", &text, None);
        }
        HarnessEvent::ReasoningDelta { text } => {
            emit_stream_raw(app_handle, agent_id, step, "reasoning_delta", &text, None);
        }
        HarnessEvent::AssistantText { text } => {
            emit_event_raw(app_handle, agent_id, step, "assistant_text", &text, None);
        }
        HarnessEvent::ToolUseStarted { id, name } => {
            let display = canonical_coding_tool_name(&name);
            emit_stream_raw(
                app_handle,
                agent_id,
                step,
                "tool_use_started",
                &display,
                Some(serde_json::json!({
                    "tool_use_id": id,
                    "tool_name": display,
                    "phase": "started",
                })),
            );
        }
        HarnessEvent::ToolUse { id, name, input } => {
            let display = canonical_coding_tool_name(&name);
            let content = format!(
                "{display}({})",
                serde_json::to_string(&input).unwrap_or_default()
            );
            emit_event_raw(
                app_handle,
                agent_id,
                step,
                "tool_use",
                &content,
                Some(serde_json::json!({
                    "tool": display,
                    "tool_use_id": id,
                    "input": input,
                })),
            );
        }
        HarnessEvent::ToolResult {
            tool_use_id,
            tool_name,
            content,
            is_error,
        } => {
            let kind = if is_error { "error" } else { "tool_result" };
            let display = tool_name.as_deref().map(canonical_coding_tool_name);
            emit_event_raw(
                app_handle,
                agent_id,
                step,
                kind,
                &content,
                Some(serde_json::json!({
                    "tool": display,
                    "tool_use_id": tool_use_id,
                    "is_error": is_error,
                    "size_chars": content.chars().count(),
                })),
            );
        }
        HarnessEvent::ToolProgress { data } => {
            emit_event_raw(
                app_handle,
                agent_id,
                step,
                "tool_progress",
                "",
                Some(data),
            );
        }
        HarnessEvent::Status { status } => {
            if let Some(status) = status {
                emit_event_raw(
                    app_handle,
                    agent_id,
                    step,
                    "message",
                    &format!("harness status: {status}"),
                    Some(serde_json::json!({
                        "harness": "codeagentcli",
                        "status": status,
                    })),
                );
            }
        }
        HarnessEvent::Compaction {
            trigger,
            pre_tokens,
        } => {
            emit_event_raw(
                app_handle,
                agent_id,
                step,
                "compact",
                &format!("context compacted ({trigger}, pre_tokens={pre_tokens})"),
                Some(serde_json::json!({
                    "trigger": trigger,
                    "pre_tokens": pre_tokens,
                })),
            );
        }
        HarnessEvent::PermissionDenied {
            tool_name,
            tool_use_id,
        } => {
            let display = canonical_coding_tool_name(&tool_name);
            emit_event_raw(
                app_handle,
                agent_id,
                step,
                "error",
                &format!("permission denied for tool {display}"),
                Some(serde_json::json!({
                    "tool": display,
                    "tool_use_id": tool_use_id,
                })),
            );
        }
        HarnessEvent::Error { message } => {
            emit_event_raw(app_handle, agent_id, step, "error", &message, None);
        }
    }
}

#[cfg(test)]
mod escalated_cap_tests {
    //! 回归：撞顶升档这条恢复路径必须对**主力模型**真的生效。
    //!
    //! 这里守的不是算式（那太显然），而是"算式 × registry"的组合结果。
    //! 生产事故正是死在组合上：`openai_compat` 在 registry 里没有对应 arm →
    //! ctx 落到 default 的 32768 → upper = 16384 = 默认 cap → 升档静默失效，
    //! 用户看到的却是"模型不肯用工具"。单看两边任何一侧都是"对的"。
    use super::{compute_escalated_cap, stop_reason_is_truncation, DEFAULT_AGENT_MAX_OUTPUT_TOKENS};

    #[test]
    fn escalates_for_reasoning_models_behind_openai_compat() {
        for model in ["deepseek-v4-pro", "qwen3-max", "glm-5"] {
            let escalated = compute_escalated_cap(
                "openai_compat",
                model,
                DEFAULT_AGENT_MAX_OUTPUT_TOKENS,
            );
            assert!(
                escalated > DEFAULT_AGENT_MAX_OUTPUT_TOKENS,
                "{model}: escalation silently disabled (got {escalated})"
            );
        }
    }

    /// 认不出来的模型不升档——但也绝不**降档**。caller 依赖这个单调性来判定
    /// "升不动了，走下一档恢复"。
    #[test]
    fn never_returns_below_current() {
        let current = 200_000;
        assert_eq!(
            compute_escalated_cap("openai_compat", "some-local-llm-v0", current),
            current
        );
    }

    /// 三家 provider 的截断字面量都得认。少认一个 = 撞顶被当成"模型自愿收尾"，
    /// 走 nudge 路径 → 上下文更长 → 必然再撞顶，用户看到的是完全无关的报错。
    #[test]
    fn recognizes_every_provider_truncation_literal() {
        for s in ["length", "max_tokens", "max_output_tokens"] {
            assert!(stop_reason_is_truncation(s), "{s} must count as truncation");
        }
        for s in ["stop", "end_turn", "tool_use", ""] {
            assert!(!stop_reason_is_truncation(s), "{s} must not be truncation");
        }
    }
}




#[cfg(test)]
mod max_output_tokens_escalation_tests {
    //! Single-Agent Uplift P1-3：max_output_tokens 三档恢复的 escalation cap 计算。
    //!
    //! 三档行为本身需要 mock provider 跑集成测试（独立 PR），这里**只**守住
    //! `compute_escalated_cap` 的纯函数行为——主循环的状态机依赖它正确。
    //!
    //! 守住的不变量：
    //!   ① 大 ctx 模型 → 升档到 ESCALATED_MAX_OUTPUT_TOKENS（64K）封顶
    //!   ② 中 ctx 模型 → 升档到 context_window/2
    //!   ③ 小 ctx 模型 → 升档值 ≤ 当前值 = "不该升"（caller 据此跳过升档分支）
    //!   ④ current 已经在 ESCALATED → 永不再升

    use super::*;

    #[test]
    fn large_ctx_model_escalates_to_64k() {
        // anthropic claude-4-sonnet ctx = 200K → 200K/2 = 100K，与 64K 取 min = 64K
        let cap = compute_escalated_cap("anthropic", "claude-4-sonnet", 16_384);
        assert_eq!(cap, ESCALATED_MAX_OUTPUT_TOKENS);
    }

    #[test]
    fn medium_ctx_model_escalates_to_half_window() {
        // dashscope 未命中 qwen3 系列时走 dashscope_default → ctx=32768
        // → upper(16384).min(64K).max(8K) = 16384
        let cap = compute_escalated_cap("dashscope", "some-other-model", 8_192);
        assert_eq!(cap, 16_384, "32K ctx fallback 模型升档值 = ctx/2 = 16K");
    }

    #[test]
    fn small_ctx_model_clamps_below_current_means_no_escalation() {
        // 32K ctx 模型，caller current 已是 32K → upper(16384).max(32K) = 32K
        // 等于 current → caller 检查 escalated_cap > current 为 false → 跳过升档
        let cap = compute_escalated_cap("dashscope", "some-other-model", 32_000);
        assert_eq!(
            cap, 32_000,
            "升档值不能低于当前值；upper(ctx/2)=16K < current=32K → 取 current"
        );
    }

    #[test]
    fn already_at_64k_stays_at_64k() {
        // current 已是 64K：upper(100K).max(64K) = 64K，等于 current → caller 跳过升档
        let cap =
            compute_escalated_cap("anthropic", "claude-4-sonnet", ESCALATED_MAX_OUTPUT_TOKENS);
        assert_eq!(cap, ESCALATED_MAX_OUTPUT_TOKENS);
    }

    #[test]
    fn unknown_model_uses_default_ctx() {
        // unknown provider/model fallback 到 default ctx=32768
        let cap = compute_escalated_cap("unknown-provider", "unknown-model", 4_096);
        // default ctx=32768 → upper(16K).max(4K) = 16K
        assert_eq!(cap, 16_384);
    }

    #[test]
    fn escalated_constant_is_within_reasonable_range() {
        // 防御：常量本身被错误调小（如 8K）会让 P1-3 整个失效
        assert!(
            ESCALATED_MAX_OUTPUT_TOKENS >= 32_768,
            "ESCALATED_MAX_OUTPUT_TOKENS 太小，无法覆盖大多数撞顶场景"
        );
        // 上限 256K：超过此值多数生产模型不支持，clamp 也救不回来
        assert!(
            ESCALATED_MAX_OUTPUT_TOKENS <= 262_144,
            "ESCALATED_MAX_OUTPUT_TOKENS 太大，可能被 provider 直接 400"
        );
    }
}

#[cfg(test)]
mod coding_harness_bridge_tests {
    use super::{
        canonical_coding_tool_name, coding_workflow_tool_definitions, record_task_completion,
    };
    use crate::tools::TASK_COMPLETE_TOOL;

    #[test]
    fn workflow_tool_definitions_cover_coding_control_tools() {
        let names: Vec<String> = coding_workflow_tool_definitions()
            .into_iter()
            .map(|definition| definition.name)
            .collect();
        for expected in [
            "todo_write",
            "enter_plan_mode",
            "ask_user_question",
            "publish_artifact",
            "report_upstream_defect",
            TASK_COMPLETE_TOOL,
        ] {
            assert!(names.iter().any(|name| name == expected), "missing {expected}");
        }
    }

    #[test]
    fn record_task_completion_requires_summary_and_preserves_handoff() {
        let slot = std::sync::Mutex::new(None);
        let empty = record_task_completion(&slot, &serde_json::json!({"summary": "  "}));
        assert!(empty.is_error);
        assert!(slot.lock().unwrap().is_none());

        let input = serde_json::json!({
            "summary": "final answer",
            "handoff": {"summary": "context for children"}
        });
        let ok = record_task_completion(&slot, &input);
        assert!(!ok.is_error);
        assert_eq!(slot.lock().unwrap().as_ref(), Some(&input));
    }

    #[test]
    fn canonical_coding_tool_name_strips_mcp_prefixes() {
        assert_eq!(
            canonical_coding_tool_name("agent_swarm_task_complete"),
            "task_complete"
        );
        assert_eq!(
            canonical_coding_tool_name("mcp__agent_swarm__publish_artifact"),
            "publish_artifact"
        );
        assert_eq!(canonical_coding_tool_name("Write"), "Write");
    }
}
