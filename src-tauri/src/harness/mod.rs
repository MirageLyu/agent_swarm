//! Unified single-agent harness kernel.
//!
//! AgentSwarm 的四条 agent 链路（`AgentEngine` / `planner_engine` / `evaluator` /
//! `chat`）历史上各自手写 LLM <-> tool 循环。这个模块把它们收敛到一套可复用的
//! **harness 内核接口**：
//!
//! - [`HarnessRequest`] + [`HarnessProfile`]：调用方只描述 *可插拔配置* ——
//!   system prompt（追加/替换）、tools 策略、skills / extra dirs、model、cwd、
//!   权限模式、结构化输出 schema。**内核不关心角色**。
//! - [`HarnessBackend`]：真正驱动 agent loop 的实现。当前唯一实现是
//!   [`acp::AcpCodeAgentBackend`]（通过 ACP JSON-RPC over stdio 驱动
//!   CodeAgentCLI 长生命周期会话）。后续可以替换为 in-process Rust 内核或
//!   其它 harness，而不动上层四条链路。
//! - [`HarnessEvent`] / [`HarnessOutcome`]：统一的事件流与终态结果，上层可以
//!   直接映射到 AgentSwarm 的 `agent_events` / `agent-stream` / 成本记账。
//!
//! 设计原则：
//! 1. **内核不持有 UI/DB/AppHandle**。事件通过回调抛出，持久化由调用方决定。
//! 2. **角色差异全部在 profile 里表达**。例如 evaluator profile = 无工具 +
//!    JSON schema；planner profile = 只读工具 + planner prompt；coding agent
//!    profile = 默认编码工具 + task contract/guardrail 追加 prompt。
//! 3. **取消统一走 [`tokio_util::sync::CancellationToken`]**，与 AgentSwarm 现有
//!    `AgentRegistry` 体系对齐。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

pub mod acp;
pub mod mcp;

pub use acp::{AcpCodeAgentBackend, AcpConfig, AcpPermissionPolicy};
pub use mcp::{
    CustomTool, CustomToolHandler, CustomToolResult, McpHttpServer,
};

/// 按约定顺序定位 `codeagentcli` 二进制。
pub fn resolve_codeagent_binary() -> PathBuf {
    const BIN_NAME: &str = if cfg!(windows) {
        "codeagentcli.exe"
    } else {
        "codeagentcli"
    };

    if let Ok(explicit) = std::env::var("AGENT_SWARM_CODEAGENT_BIN") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("harness").join(BIN_NAME));
        candidates.push(cwd.join("src-tauri").join("harness").join(BIN_NAME));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("harness").join(BIN_NAME));
            candidates.push(dir.join(BIN_NAME));
            // macOS `.app` bundle: Contents/MacOS/<exe> -> Contents/Resources/harness/
            if let Some(contents) = dir.parent() {
                candidates.push(
                    contents
                        .join("Resources")
                        .join("harness")
                        .join(BIN_NAME),
                );
            }
        }
    }
    candidates.push(
        PathBuf::from("/Users/miragelyu/codespace/harbor-eval/CodeAgentCLI").join(BIN_NAME),
    );

    for candidate in &candidates {
        if candidate.is_file() {
            return candidate.clone();
        }
    }

    // 最后交给 PATH 解析。
    PathBuf::from(BIN_NAME)
}

/// 优先使用调用方配置的二进制覆盖路径，否则交给 [`resolve_codeagent_binary`]。
pub fn resolve_binary_override(override_path: &str) -> PathBuf {
    let trimmed = override_path.trim();
    if trimmed.is_empty() {
        resolve_codeagent_binary()
    } else {
        PathBuf::from(trimmed)
    }
}

/// 把 AgentSwarm 的 provider 配置映射为 CodeAgentCLI enterprise gateway 环境变量。
///
/// 四条 agent 链路（coding agent / evaluator / chat / planner）都复用这一份映射，
/// 避免各自手写 `ENTERPRISE_*` 环境变量。
pub fn enterprise_env(
    provider: &str,
    base_url: &str,
    api_key: &str,
    model: &str,
) -> std::collections::BTreeMap<String, String> {
    let mut env = std::collections::BTreeMap::new();
    let resolved_base_url = if base_url.trim().is_empty() {
        "https://api.anthropic.com"
    } else {
        base_url.trim()
    };
    env.insert(
        "ENTERPRISE_API_BASE_URL".to_string(),
        resolved_base_url.to_string(),
    );
    env.insert("ENTERPRISE_API_KEY".to_string(), api_key.to_string());
    env.insert("ENTERPRISE_MAIN_MODEL".to_string(), model.to_string());
    env.insert("ENTERPRISE_SMALL_MODEL".to_string(), model.to_string());
    env.insert("ENTERPRISE_DEEP_MODEL".to_string(), model.to_string());
    let is_anthropic = provider.eq_ignore_ascii_case("anthropic");
    env.insert(
        "ENTERPRISE_PROTOCOL".to_string(),
        if is_anthropic {
            "anthropic".to_string()
        } else {
            "openai".to_string()
        },
    );
    if is_anthropic {
        env.insert(
            "ENTERPRISE_ANTHROPIC_BASE_URL".to_string(),
            resolved_base_url.to_string(),
        );
    }
    env
}

/// 构造 CodeAgentCLI ACP harness backend。
pub fn build_harness_backend(
    binary_override: &str,
    permission_policy: AcpPermissionPolicy,
) -> Arc<dyn HarnessBackend> {
    let binary = resolve_binary_override(binary_override);
    Arc::new(AcpCodeAgentBackend::with_config(
        AcpConfig::default()
            .with_binary(binary)
            .with_permission_policy(permission_policy),
    ))
}

/// 工具策略：可插拔地控制 harness 暴露哪些工具。
#[derive(Debug, Clone, Default)]
pub struct HarnessToolPolicy {
    /// 只允许这些工具（CodeAgentCLI `--allowed-tools`）。
    ///
    /// 空 = 不限制（配合 `builtin` / `disallowed` 使用）。
    pub allowed: Vec<String>,
    /// 明确禁用这些工具（CodeAgentCLI `--disallowed-tools`）。
    pub disallowed: Vec<String>,
    /// 精确指定可用内置工具集（CodeAgentCLI `--tools`）。
    ///
    /// - `None`：使用 harness 默认工具集；
    /// - `Some(vec![])`：关闭全部工具（纯 LLM 调用，evaluator 用）；
    /// - `Some(vec!["Read", "Grep"])`：只保留指定工具。
    pub builtin: Option<Vec<String>>,
}

/// 一个 agent 角色的可插拔配置。
///
/// 这是"统一内核 + 可插拔差异"里的 **差异** 部分。上层为 coding agent /
/// planner / evaluator / chat 各构造一个 profile，内核实现保持不变。
#[derive(Debug, Clone, Default)]
pub struct HarnessProfile {
    /// profile 标识（日志/调试用，如 `"coding_agent"` / `"planner"`）。
    pub name: String,
    /// 完整替换 harness 默认 system prompt（CodeAgentCLI `--system-prompt`）。
    pub system_prompt: Option<String>,
    /// 追加到 harness 默认 system prompt 之后（CodeAgentCLI `--append-system-prompt`）。
    pub append_system_prompt: Option<String>,
    /// 工具策略。
    pub tool_policy: HarnessToolPolicy,
    /// 权限模式（CodeAgentCLI `--permission-mode`）。
    ///
    /// `None` 时由 backend 使用自己的默认值（CodeAgentCLI backend 默认
    /// `bypassPermissions`，因为 AgentSwarm 在隔离 worktree 里运行 agent）。
    pub permission_mode: Option<String>,
    /// 额外允许访问的目录（CodeAgentCLI `--add-dir`）。
    pub extra_dirs: Vec<PathBuf>,
    /// MCP 配置文件（CodeAgentCLI `--mcp-config`）。
    pub mcp_config: Option<PathBuf>,
    /// 是否使用最小模式（CodeAgentCLI `--bare`）。`None` = backend 默认。
    pub bare: Option<bool>,
    /// 是否禁用 session 持久化（CodeAgentCLI `--no-session-persistence`）。
    pub no_session_persistence: Option<bool>,
    /// 是否请求流式 partial 消息（CodeAgentCLI `--include-partial-messages`）。
    pub include_partial_messages: bool,
    /// 最大 agentic turns（CodeAgentCLI `--max-turns`）。
    pub max_turns: Option<u32>,
    /// 额外 CLI 参数 escape hatch（后续定制用）。
    pub extra_args: Vec<String>,
}

impl HarnessProfile {
    /// Coding agent（FM-15 work/merge 节点）profile。
    ///
    /// - 使用 CodeAgentCLI 默认编码工具集（Read/Write/Edit/Bash/Glob/Grep/...）
    /// - 禁用会阻塞或递归拉起新 agent 的交互/编排工具
    pub fn coding_agent() -> Self {
        Self {
            name: "coding_agent".to_string(),
            tool_policy: HarnessToolPolicy {
                disallowed: vec![
                    // 交互类：headless 下没人回答，会让进程挂住。
                    "AskUserQuestion".to_string(),
                    "EnterPlanMode".to_string(),
                    "ExitPlanMode".to_string(),
                    // 递归/编排类：避免 CodeAgentCLI 内部再 spawn 子 agent，
                    // 破坏 AgentSwarm 的调度/预算/审批控制面。
                    "Agent".to_string(),
                    "Task".to_string(),
                    "Workflow".to_string(),
                ],
                ..HarnessToolPolicy::default()
            },
            include_partial_messages: true,
            ..HarnessProfile::default()
        }
    }

    /// Planner profile（FM-15 planner loop）。
    ///
    /// CodeAgentCLI 内核本身没有 AgentSwarm 的自定义 planner 工具
    /// （`propose_task` / `validate_plan` / ...）；通过 `plan` 权限模式 +
    /// 本地 MCP bridge（`HarnessRequest::custom_tools`）注入这些工具。
    pub fn planner() -> Self {
        Self {
            name: "planner".to_string(),
            tool_policy: HarnessToolPolicy {
                builtin: Some(vec![
                    "Read".to_string(),
                    "Glob".to_string(),
                    "Grep".to_string(),
                ]),
                disallowed: vec![
                    "Write".to_string(),
                    "Edit".to_string(),
                    "Bash".to_string(),
                    "NotebookEdit".to_string(),
                    "AskUserQuestion".to_string(),
                    "EnterPlanMode".to_string(),
                    "ExitPlanMode".to_string(),
                    "Agent".to_string(),
                    "Task".to_string(),
                    "Workflow".to_string(),
                ],
                ..HarnessToolPolicy::default()
            },
            include_partial_messages: true,
            ..HarnessProfile::default()
        }
    }

    /// Evaluator profile：纯 LLM 评审，不允许任何工具，且不等待任何审批。
    pub fn evaluator() -> Self {
        Self {
            name: "evaluator".to_string(),
            permission_mode: Some("dontAsk".to_string()),
            tool_policy: HarnessToolPolicy {
                builtin: Some(Vec::new()),
                ..HarnessToolPolicy::default()
            },
            ..HarnessProfile::default()
        }
    }

    /// Follow-up chat profile：允许文件读写，但不递归调度 agent。
    pub fn chat() -> Self {
        Self {
            name: "chat".to_string(),
            tool_policy: HarnessToolPolicy {
                disallowed: vec![
                    "AskUserQuestion".to_string(),
                    "EnterPlanMode".to_string(),
                    "ExitPlanMode".to_string(),
                    "Agent".to_string(),
                    "Task".to_string(),
                    "Workflow".to_string(),
                ],
                ..HarnessToolPolicy::default()
            },
            include_partial_messages: true,
            ..HarnessProfile::default()
        }
    }
}

/// 一次 harness 运行请求。
#[derive(Debug, Clone)]
pub struct HarnessRequest {
    /// 工作目录（coding agent = worktree；planner/chat = repo；evaluator = worktree）。
    pub cwd: PathBuf,
    /// 用户 prompt / 任务描述。
    pub prompt: String,
    /// 角色可插拔配置。
    pub profile: HarnessProfile,
    /// 模型名。
    pub model: String,
    /// 备用模型（过载/限速时切换）。
    pub fallback_model: Option<String>,
    /// 指定 session id（可选；唯一 session 便于日志关联/恢复）。
    pub session_id: Option<String>,
    /// 恢复已有 session（可选）。
    pub resume_session_id: Option<String>,
    /// 成本硬上限（美元，CodeAgentCLI `--max-budget-usd`）。
    pub max_budget_usd: Option<f64>,
    /// 结构化输出 schema（CodeAgentCLI `--json-schema`）。
    pub json_schema: Option<serde_json::Value>,
    /// wall-clock 超时（调用方也会包 timeout；这里作为 backend 内部兜底）。
    pub timeout: Option<Duration>,
    /// 额外环境变量（例如 provider 凭据/代理）。
    pub env: BTreeMap<String, String>,
    /// 可选：AgentSwarm 进程内自定义工具。backend 通过本地 MCP bridge
    /// （server 名固定为 `agent_swarm`）暴露给 harness，用于 planner / chat 等
    /// 依赖自定义工具链路的角色。
    pub custom_tools: Option<Arc<dyn CustomToolHandler>>,
    /// 可选：交互式权限桥。ACP backend 收到 `session/request_permission` 时
    /// 优先询问它（例如转成 AgentSwarm 统一审批队列）；None 时退回 backend
    /// 静态策略（AutoAllow / AutoDeny）。
    pub permission_handler: Option<Arc<dyn HarnessPermissionHandler>>,
}

impl HarnessRequest {
    pub fn new(cwd: PathBuf, model: impl Into<String>, prompt: impl Into<String>, profile: HarnessProfile) -> Self {
        Self {
            cwd,
            prompt: prompt.into(),
            profile,
            model: model.into(),
            fallback_model: None,
            session_id: None,
            resume_session_id: None,
            max_budget_usd: None,
            json_schema: None,
            timeout: None,
            env: BTreeMap::new(),
            custom_tools: None,
            permission_handler: None,
        }
    }

    /// Attach custom tools exposed to the harness over the local MCP bridge.
    pub fn with_custom_tools(mut self, handler: Arc<dyn CustomToolHandler>) -> Self {
        self.custom_tools = Some(handler);
        self
    }

    /// Attach an interactive permission handler (e.g. AgentSwarm ApprovalQueue).
    pub fn with_permission_handler(
        mut self,
        handler: Arc<dyn HarnessPermissionHandler>,
    ) -> Self {
        self.permission_handler = Some(handler);
        self
    }
}

/// One option offered by ACP's `session/request_permission`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HarnessPermissionOption {
    pub kind: String,
    pub name: String,
    pub option_id: String,
}

/// Normalized `session/request_permission` request handed to
/// [`HarnessPermissionHandler`].
#[derive(Debug, Clone)]
pub struct HarnessPermissionRequest {
    pub session_id: Option<String>,
    pub tool_call_id: String,
    pub tool_name: String,
    pub title: String,
    pub kind: Option<String>,
    pub input: serde_json::Value,
    pub options: Vec<HarnessPermissionOption>,
}

/// Decision returned by [`HarnessPermissionHandler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessPermissionDecision {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    Cancelled,
}

/// Async permission gate used by ACP backend for interactive approvals.
#[async_trait]
pub trait HarnessPermissionHandler: Send + Sync + std::fmt::Debug {
    async fn decide(
        &self,
        request: HarnessPermissionRequest,
        cancel: &CancellationToken,
    ) -> HarnessPermissionDecision;
}

/// Canonical tool name used by non-interactive permission allowlists.
///
/// CodeAgentCLI refers to bridged MCP tools as `mcp__agent_swarm__<tool>` in
/// permission requests and `agent_swarm_<tool>` in model messages; normalize
/// both (plus raw names) to `<tool>` so allowlists are representation-agnostic.
pub fn canonical_permission_tool_name(name: &str) -> String {
    mcp::normalize_mcp_tool_name(name.trim()).to_string()
}

/// Non-interactive permission gate for autonomous profiles (planner /
/// evaluator).
///
/// Unlike `HarnessApprovalHandler`, this never blocks on a human: allowlisted
/// tools are approved immediately (`AllowOnce`) and everything else is rejected
/// immediately (`RejectOnce`). This lets `plan` / `dontAsk` profiles stay safe
/// (tool-kind allowlist + mode enforcement) without interrupting the user.
#[derive(Debug, Clone)]
pub struct ToolAllowListPermissionHandler {
    allowed: BTreeSet<String>,
}

impl ToolAllowListPermissionHandler {
    pub fn new<I, S>(allowed: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            allowed: allowed
                .into_iter()
                .map(|name| canonical_permission_tool_name(&name.into()))
                .collect(),
        }
    }

    pub fn allows(&self, tool_name: &str) -> bool {
        self.allowed
            .contains(&canonical_permission_tool_name(tool_name))
    }
}

#[async_trait]
impl HarnessPermissionHandler for ToolAllowListPermissionHandler {
    async fn decide(
        &self,
        request: HarnessPermissionRequest,
        _cancel: &CancellationToken,
    ) -> HarnessPermissionDecision {
        if self.allows(&request.tool_name) {
            HarnessPermissionDecision::AllowOnce
        } else {
            HarnessPermissionDecision::RejectOnce
        }
    }
}

/// Model-visible MCP tool alias produced by CodeAgentCLI for server
/// `"agent_swarm"` and a given raw tool name (e.g. `propose_task` ->
/// `agent_swarm_propose_task`).
pub fn mcp_tool_alias(tool_name: &str) -> String {
    format!("agent_swarm_{}", tool_name)
}

/// Backend 上报的归一化事件。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HarnessEvent {
    SessionStarted {
        session_id: String,
        model: String,
        tools: Vec<String>,
        cwd: Option<String>,
    },
    /// 新一轮 LLM 调用开始（CodeAgentCLI stream_event `message_start`）。
    TurnStarted,
    TextDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    AssistantText {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolUseStarted {
        id: String,
        name: String,
    },
    ToolResult {
        tool_use_id: String,
        tool_name: Option<String>,
        content: String,
        is_error: bool,
    },
    ToolProgress {
        data: serde_json::Value,
    },
    Status {
        status: Option<String>,
    },
    Compaction {
        trigger: String,
        pre_tokens: u64,
    },
    PermissionDenied {
        tool_name: String,
        tool_use_id: String,
    },
    Error {
        message: String,
    },
}

/// Token / 成本用量（归一化自 CodeAgentCLI `result.usage`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HarnessUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
}

/// 一次 harness 运行的终态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessOutcome {
    pub session_id: String,
    pub is_error: bool,
    /// 最终回复文本（CodeAgentCLI `result.result`）。
    pub final_text: String,
    pub stop_reason: Option<String>,
    pub usage: HarnessUsage,
    pub num_turns: u32,
    pub duration_ms: u64,
    pub total_cost_usd: f64,
    pub errors: Vec<String>,
    pub permission_denials: Vec<serde_json::Value>,
    /// `--json-schema` 模式下的结构化输出。
    pub structured_output: Option<serde_json::Value>,
}

impl Default for HarnessOutcome {
    fn default() -> Self {
        Self {
            session_id: String::new(),
            is_error: false,
            final_text: String::new(),
            stop_reason: None,
            usage: HarnessUsage::default(),
            num_turns: 0,
            duration_ms: 0,
            total_cost_usd: 0.0,
            errors: Vec::new(),
            permission_denials: Vec::new(),
            structured_output: None,
        }
    }
}

/// Harness 错误。
#[derive(Debug, Clone, thiserror::Error)]
pub enum HarnessError {
    #[error("harness binary not found: {0}")]
    BinaryNotFound(String),
    #[error("harness spawn failed: {0}")]
    Spawn(String),
    #[error("harness protocol error: {0}")]
    Protocol(String),
    #[error("harness cancelled")]
    Cancelled,
    #[error("harness timeout after {0:?}")]
    Timeout(Duration),
    #[error("harness failed: {0}")]
    Backend(String),
}

/// Harness 内核实现。
///
/// 实现者负责：驱动 agent loop、解析 backend 协议、在取消时尽快终止，
/// 并把中途进度以 [`HarnessEvent`] 形式通过 `event_sink` 吐出。
#[async_trait]
pub trait HarnessBackend: Send + Sync {
    fn name(&self) -> &'static str;

    async fn run(
        &self,
        request: HarnessRequest,
        cancel: CancellationToken,
        event_sink: &(dyn Fn(HarnessEvent) + Send + Sync),
    ) -> Result<HarnessOutcome, HarnessError>;
}

/// 上层便捷入口：带超时/取消地执行一次 harness 请求。
pub async fn run_harness(
    backend: &dyn HarnessBackend,
    request: HarnessRequest,
    cancel: CancellationToken,
    event_sink: &(dyn Fn(HarnessEvent) + Send + Sync),
) -> Result<HarnessOutcome, HarnessError> {
    let timeout = request.timeout;
    let fut = backend.run(request, cancel, event_sink);
    match timeout {
        Some(dur) => match tokio::time::timeout(dur, fut).await {
            Ok(res) => res,
            Err(_) => Err(HarnessError::Timeout(dur)),
        },
        None => fut.await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_distinct_and_pluggable() {
        let coding = HarnessProfile::coding_agent();
        let planner = HarnessProfile::planner();
        let evaluator = HarnessProfile::evaluator();
        let chat = HarnessProfile::chat();

        assert_eq!(coding.name, "coding_agent");
        assert!(coding.tool_policy.disallowed.iter().any(|t| t == "Agent"));
        assert!(planner.tool_policy.disallowed.iter().any(|t| t == "Write"));
        assert_eq!(evaluator.tool_policy.builtin, Some(Vec::new()));
        assert_eq!(chat.name, "chat");
    }

    #[test]
    fn enterprise_env_maps_anthropic_protocol() {
        let env = enterprise_env(
            "anthropic",
            "https://api.anthropic.com",
            "sk-test",
            "model-a",
        );
        assert_eq!(
            env.get("ENTERPRISE_PROTOCOL").map(String::as_str),
            Some("anthropic")
        );
        assert_eq!(
            env.get("ENTERPRISE_ANTHROPIC_BASE_URL").map(String::as_str),
            Some("https://api.anthropic.com")
        );
        assert_eq!(
            env.get("ENTERPRISE_MAIN_MODEL").map(String::as_str),
            Some("model-a")
        );
        assert_eq!(
            env.get("ENTERPRISE_SMALL_MODEL").map(String::as_str),
            Some("model-a")
        );
        assert_eq!(
            env.get("ENTERPRISE_DEEP_MODEL").map(String::as_str),
            Some("model-a")
        );
    }

    #[test]
    fn enterprise_env_maps_openai_protocol_and_blank_base_url() {
        let env = enterprise_env("openai", "   ", "sk-test", "model-b");
        assert_eq!(
            env.get("ENTERPRISE_PROTOCOL").map(String::as_str),
            Some("openai")
        );
        assert_eq!(
            env.get("ENTERPRISE_API_BASE_URL").map(String::as_str),
            Some("https://api.anthropic.com")
        );
        assert!(!env.contains_key("ENTERPRISE_ANTHROPIC_BASE_URL"));
    }

    #[test]
    fn build_harness_backend_always_selects_acp() {
        let backend = build_harness_backend("", AcpPermissionPolicy::AutoAllow);
        assert_eq!(backend.name(), "codeagentcli-acp");
    }

    #[test]
    fn request_new_sets_defaults() {
        let req = HarnessRequest::new(
            PathBuf::from("/tmp/repo"),
            "model-x",
            "do the thing",
            HarnessProfile::coding_agent(),
        );
        assert_eq!(req.model, "model-x");
        assert_eq!(req.prompt, "do the thing");
        assert!(req.fallback_model.is_none());
        assert!(req.timeout.is_none());
    }

    #[test]
    fn evaluator_profile_is_explicitly_non_interactive() {
        assert_eq!(
            HarnessProfile::evaluator().permission_mode.as_deref(),
            Some("dontAsk")
        );
    }

    #[tokio::test]
    async fn allowlist_permission_handler_is_non_interactive() {
        let handler = ToolAllowListPermissionHandler::new(vec![
            "Read".to_string(),
            "mcp__agent_swarm__finalize_plan".to_string(),
        ]);
        let request = |tool_name: &str| HarnessPermissionRequest {
            session_id: None,
            tool_call_id: "call-1".to_string(),
            tool_name: tool_name.to_string(),
            title: String::new(),
            kind: None,
            input: serde_json::Value::Null,
            options: Vec::new(),
        };
        let cancel = CancellationToken::new();

        assert!(handler.allows("Read"));
        assert!(handler.allows("agent_swarm_finalize_plan"));
        assert!(!handler.allows("Bash"));
        assert!(!handler.allows("mcp__agent_swarm__propose_task"));

        assert_eq!(
            handler.decide(request("Read"), &cancel).await,
            HarnessPermissionDecision::AllowOnce
        );
        assert_eq!(
            handler
                .decide(request("mcp__agent_swarm__finalize_plan"), &cancel)
                .await,
            HarnessPermissionDecision::AllowOnce
        );
        assert_eq!(
            handler.decide(request("Write"), &cancel).await,
            HarnessPermissionDecision::RejectOnce
        );
    }
}
