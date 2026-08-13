//! FM-15 v2.2 Slice 1: Planner Agent Loop 引擎。
//!
//! S1 范围（最小可工作）：
//! - 创建 `planner_session` 行
//! - 装载 `planner_tool_definitions`（read-only filesystem + DAG state machine 工具）
//! - 主循环：LLM 调用 → 处理 tool_use → 持久化 step → 发事件
//! - 终止：`finalize_plan` 工具返回 `Some(PlannerOutput)`
//! - 兜底校验：`finalize` 后再走 `parse_and_validate`（DAG 一致性 guardrail）
//! - 上限：`max_steps`（默认 30 次 LLM 迭代）+ `PLANNER_TIMEOUT`
//!
//! 与现有 `AgentEngine` 暂时**并行**存在：S2 提取共享 trait 后再统一。
//! 这样避免 S1 把 Coding Agent 主路径搅乱。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use serde::Serialize;
use tauri::{Emitter, Manager};
use tokio::sync::{mpsc, Mutex};
use uuid::Uuid;

use crate::agent::engine::compute_escalated_cap;
use crate::agent::planner::{parse_and_validate, PlannerError, PlannerOutput};
use crate::agent::planner_fetch::FetchPolicy;
use crate::agent::planner_state::{ContractGuardrail, PlannerState};
use crate::agent::planner_tools::{
    planner_tool_definitions, PlannerFetchRuntime, PlannerToolExecutor,
};
use crate::commands::ConfigManager;
use crate::db::{queries, Database};
use crate::llm::{
    stream_chat_with_idle_guard_full, ContentBlock, LlmProvider, LlmRequest, Message, MessageRole,
    StreamChunk, StreamChunkKind, DEFAULT_STREAM_IDLE_TIMEOUT,
};

/// 单次 plan_mission 的总超时（wall-clock 兜底）。
///
/// 之前是 180s 硬上限，对生成 5~10 个任务的 DAG 来说远远不够：仅 stream_chat 本身
/// 跑完就要 30~60s，再加多轮 propose_task / validate_plan 工具调用，常态需要 5~10 min。
/// 现在的策略：
/// 1. **空闲 watchdog**：每次 LLM 流式调用通过 `stream_chat_with_idle_guard` 复用统一
///    实现（`llm::stream_guard`），相邻 chunk 没有进度才算"卡死"。
/// 2. **配置化 wall-clock cap**：从 `AppConfig.planner_timeout_seconds` 读取（默认 600s），
///    用户可在 Settings 调整，对超长 mission 提供逃生通道。
/// 3. **Step 上限**（`PLANNER_MAX_STEPS`）独立兜底，防止死循环。
const PLANNER_FALLBACK_WALL_TIMEOUT: Duration = Duration::from_secs(600);
/// 最大 LLM 迭代次数（每次 = 一轮 stream_chat）。
///
/// 仅作为 `AppConfig.planner_max_steps` 缺省时的兜底——之前这个常量是**唯一**
/// 真源，配置项写了却没人读，用户在 Settings 调大完全不生效。
const PLANNER_FALLBACK_MAX_STEPS: u32 = 80;
/// 单次 LLM 输出 token 上限的兜底值。真源是 `AppConfig.planner_max_output_tokens`。
const PLANNER_FALLBACK_MAX_OUTPUT_TOKENS: u32 = 16384;

/// 撞顶已到升档上限后，"请缩短思考"这条提示最多重发几次。
///
/// 2 次而非无限：这条提示对**偶发**的过度思考有效（换个说法模型就收敛了），
/// 但如果模型在这个任务上稳定需要超预算的推理，再多说几遍也只是烧钱和拖时间。
/// 2 次之后转成一条能照着做的错误，比让用户盯着转圈更诚实。
const PLANNER_TRUNCATION_NUDGE_LIMIT: u32 = 2;

/// 连续几轮"只有散文没有工具调用"就放弃。
///
/// **连续**是关键：旧代码用的是 `iteration >= 2`（累计），跑了 30 轮工具调用、
/// 第 31 轮偶发一次散文也会立刻 abort，把前面 30 轮的规划成果一起丢掉。
const PLANNER_PROSE_STREAK_LIMIT: u32 = 2;

/// FM-15 FR-06.1 (S1 缩减版): Planner Agent Loop system prompt。
/// 不含 skill / artifact / contract / fetch_url——这些将在 S2/S3/S4 加入。
pub const PLANNER_SYSTEM_PROMPT_V2: &str = r#"# Mission Planner Agent (Miragenty)

You are Miragenty's Mission Planner. Your job is to break a user requirement
into a directed acyclic Task graph that downstream coding agents will execute
autonomously.

## Workflow

1. **Scout** — Use `list_directory` (start at ".") and `read_file` to understand
   the repository: tech stack, existing modules, conventions. Always start here.
2. **Pick roles & skills** — Call `list_roles` ONCE for the closed role set,
   and `list_skills` ONCE to see the available skill ids and which roles they
   are compatible with.
3. **Propose** — Use `propose_task` one task at a time. Each call is validated
   immediately; on validation error, fix the input and retry the same tool.
4. **Wire** — Use `add_dependency` to declare upstream relationships.
   A → B means B consumes information / artifacts from A. Pure time-ordering
   without information flow is NOT a dependency.
5. **Validate** — Call `validate_plan`; if any issue is reported, fix it
   (revise_task / drop_task / add_dependency) and re-validate.
6. **Finalize** — When `validate_plan` returns zero issues, call
   `finalize_plan` with a 5–10 word `mission_title`. This exits the loop.

## Decision principles

- **Self-contained tasks**: Each `description` must contain enough detail for a
  coding agent to execute without re-asking the user.
- **Verifiable contract**: Each `expected_output` must be objectively checkable
  (e.g. "build passes", "endpoint returns 200 for /api/auth/login",
  "design doc at docs/design/auth.md exists with sections X, Y, Z").
- **Right role**: Pick from architect / implementer / refactorer / tester /
  integrator / researcher based on the actual nature of the work.
- **Granularity**: Aim for 3–10 tasks. Each task should be ~20–50 steps of
  coding-agent work. Don't make 1-line tasks; don't make month-long tasks.
- **Tester pairing**: For meaningful new logic, pair an `implementer` task with
  a downstream `tester` task that depends on it.

## Skills (FR-02)

- Each role already loads its default skills automatically. Use
  `additional_skills` ONLY when the task needs domain knowledge beyond the
  role default — e.g. attach `system-design` to an architect task that
  produces an API spec, attach `api-design` to an implementer that designs
  a public REST surface.
- Every skill in `additional_skills` must (a) appear in `list_skills` and
  (b) be compatible with the chosen `role`. The runtime rejects unknown or
  incompatible skills.
- Don't carpet-bomb skills. Two well-chosen skills beat five generic ones.

## Artifacts (FR-03)

Artifacts are the *named, durable* outputs of a task that downstream tasks may
consume. They are how information flows along the DAG.

- Declare every meaningful output in `produces_artifacts`. Use a
  `local_name` in `snake_case` that is unique within the task, plus a
  `type` from this closed set: `design_doc | api_spec | schema |
  code_module | test_module | config | docs | report`.
- A downstream task that needs an upstream output declares the artifact id in
  `consumes_artifacts` using the form `<upstream_task_id>.<local_name>`
  (e.g. `T1.api_spec`).
- The runtime enforces that the producing task is in the consumer's
  *transitive* `depends_on` closure. If you declare a consumes-edge, also
  declare the depends_on edge — otherwise validation will reject the plan.
- Self-contained tasks may have an empty `produces_artifacts`; that's fine.

## File scope hints (FR-04)

`file_scope_hints` is a best-effort signal used for conflict prediction and
worktree warm-up — NOT a hard sandbox.

- `definite`: relative paths the task is essentially guaranteed to modify.
- `possible`: paths it might touch.
- All paths are repo-relative. No leading `/`, no `..` segments. Globs are
  not supported here; just enumerate the most relevant files / directories.
- It's better to leave both empty than to lie. The runtime trusts these
  hints only as a tiebreaker.

## Tool discipline

- One change per tool call. Don't try to batch 5 propose_task calls in a single
  turn — submit one, see the result, then submit the next.
- On validation error: read the error message carefully, fix the specific
  problem, re-call the same tool. Do not argue or rationalize.
- Read tools (`list_directory`, `read_file`) have no quota, but re-reading the
  same file is wasteful — remember what you've already seen.
- `fetch_url` is **expensive** and almost always requires the human at the
  keyboard to click "allow". Only call it when (a) you genuinely need an
  external spec / docs that is NOT in the repo, AND (b) you can name the
  reason in one short sentence. Local hosts are blocked. Per-session quota
  applies. Prefer reading the repo first.
- `finalize_plan` exits the loop. Only call it after `validate_plan` is clean.

## Hard constraints (will fail finalize)

- The final DAG must contain at least one task.
- No cycles, no dangling dependencies, no duplicate task ids.
- Every task must have a non-empty `expected_output` and a valid `role`.
- Every `additional_skills` entry must be a known skill id compatible with
  the task's role.
- Every `consumes_artifacts` entry must reference an artifact declared by
  some task in the consumer's transitive depends_on closure.

## Contract guardrails (warnings, not blockers)

If a Mission Contract was signed via Pre-flight, `validate_plan` may surface
`severity: "warn"` issues:
- `WARN_EXCLUSION_TOUCHED`: a task's `file_scope_hints` overlaps with an item
  in the Exclusions section. Re-scope the task or drop the offending path.
- `WARN_SCOPE_NOT_COVERED`: a Scope item is not visibly covered by any task's
  title / description / expected_output. Either add a task that addresses it,
  or revise an existing task to call it out.

These warnings DO NOT block `finalize_plan`, but you should resolve them when
the cause is a real oversight. If the contract item is intentionally out of
this DAG (e.g. it's a multi-mission roadmap item), explain it in the final
text answer rather than silently ignoring it.
"#;

/// 给前端的流式事件 payload。前端按 `kind` 区分渲染。
#[derive(Debug, Clone, Serialize)]
pub struct PlannerStepEvent {
    pub session_id: String,
    pub step_no: i64,
    pub kind: String, // tool_call | tool_result | text | thinking | error | status
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_args: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_result: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Planner Loop 的最终结果。
#[derive(Debug, Clone)]
pub struct PlannerLoopOutcome {
    pub session_id: String,
    pub output: PlannerOutput,
    pub total_steps: u32,
    pub total_tokens: u64,
}

/// Planner session 的来源类型，决定写入 DB 的 `kind` 与 prompt 拼装。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlannerKind {
    /// 直接来自 Quick Plan：只有用户的自然语言描述。
    Planner,
    /// 来自 Pre-flight 签约后：会读取并注入 mission_contracts / contract_items。
    Preflight,
}

impl PlannerKind {
    fn db_value(self) -> &'static str {
        match self {
            PlannerKind::Planner => "planner",
            PlannerKind::Preflight => "preflight",
        }
    }
}

/// `run()` 入参集合，避免参数列表无限增长。
pub struct PlannerRunRequest<'a> {
    pub kind: PlannerKind,
    pub description: &'a str,
    pub mission_id: Option<&'a str>,
    pub contract_id: Option<&'a str>,
}

/// planner loop 遇到"零 tool_call"时的连击状态。
///
/// 单独建模而不是散在 loop 里的四个 `let mut`：这套状态机的行为**必须可单测**。
/// 它守的正是用户实际撞上的那条链路（签约 → planner 撞 max_tokens → 报
/// "produced text without using tools"），而 loop 本体要真 AppHandle + 真 DB +
/// 真 provider 才能跑，单测进不去。把决策抽成纯函数后，policy 只有一份，
/// 测试直接断言状态转移。
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct NoToolCallState {
    /// 连续撞顶次数，只用于错误文案里的"连撞几次"。
    pub truncation_streak: u32,
    /// "缩短思考"提示已用配额。与 `truncation_streak` 分开计，否则升档那一轮
    /// 也会吃掉一个 nudge 名额，实际重试次数少于常量写的值。
    pub truncation_nudges: u32,
    /// 升档只允许一次。
    pub escalated_cap_used: bool,
    /// 连续几轮只有散文没有工具调用。**连续**是关键，见 `Prose` 分支。
    pub prose_streak: u32,
}

/// 零 tool_call 时的下一步动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoToolCallAction {
    /// 抬输出预算到 `new_cap`，重发同一 prompt。
    EscalateCap { old_cap: u32, new_cap: u32 },
    /// 预算已到顶，改从另一头下手：要求模型少想、直接吐工具调用。
    NudgeShorterReasoning { cap: u32, nudge: u32 },
    /// 升档 + nudge 都无效，放弃并给一条照着做就能解决的错误。
    GiveUpTruncated { cap: u32, attempts: u32 },
    /// 模型自愿收尾在写散文，nudge 拉回工具流程。
    NudgeUseTools,
    /// 连续散文超限，放弃。
    GiveUpProse,
}

impl NoToolCallState {
    /// 决定零 tool_call 这一轮怎么处理，并就地推进状态。
    ///
    /// 零 tool_call 有**两个完全不同的成因**，混在一起处理就必然误诊：
    ///
    /// (a) `stop_reason` 表示截断 —— 输出被 max_tokens 砍断。推理模型把预算
    ///     全烧在 `reasoning_content` 上，正文和工具调用都还没开始。此时
    ///     "请继续使用工具"这种 nudge 是纯粹的浪费：上下文只会更长，思考负担
    ///     一点没减，下一轮必然又撞顶。要做的是**抬预算**。
    /// (b) 其他 stop_reason —— 模型确实自愿收了尾，在做 free-form 总结。
    ///     这才是 nudge 的适用场景。
    ///
    /// 之前两者共用一条"iteration >= 2 就 abort"的路径，于是 (a) 报出
    /// "produced text without using tools"——而 (a) 恰恰连一个字符的 text
    /// 都没有。用户照着这句话去改需求描述，方向完全是反的。
    pub(crate) fn advance(
        &mut self,
        truncated: bool,
        current_cap: u32,
        escalated_cap: u32,
        nudge_limit: u32,
        prose_limit: u32,
    ) -> NoToolCallAction {
        if truncated {
            self.truncation_streak += 1;
            if !self.escalated_cap_used && escalated_cap > current_cap {
                self.escalated_cap_used = true;
                return NoToolCallAction::EscalateCap {
                    old_cap: current_cap,
                    new_cap: escalated_cap,
                };
            }
            if self.truncation_nudges < nudge_limit {
                self.truncation_nudges += 1;
                return NoToolCallAction::NudgeShorterReasoning {
                    cap: current_cap,
                    nudge: self.truncation_nudges,
                };
            }
            return NoToolCallAction::GiveUpTruncated {
                cap: current_cap,
                attempts: self.truncation_streak,
            };
        }

        self.truncation_streak = 0;
        self.prose_streak += 1;
        if self.prose_streak >= prose_limit {
            NoToolCallAction::GiveUpProse
        } else {
            NoToolCallAction::NudgeUseTools
        }
    }

    /// 拿到工具调用就说明这一轮翻过去了，两个连击计数都清零。
    ///
    /// 漏掉 `prose_streak` 的清零会让"连续两轮"退化成"累计两轮"——跑了 30 轮
    /// 工具调用、第 31 轮偶发一次散文也会立刻 abort，整张 DAG 连同前面 30 轮的
    /// 成果一起丢。偶发一次散文是正常的模型抖动，nudge 一下就回来了。
    pub(crate) fn on_tool_round(&mut self) {
        self.truncation_streak = 0;
        self.prose_streak = 0;
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PlannerEngineError {
    #[error("Planner LLM error: {0}")]
    Llm(String),
    /// LLM 输出被 `max_tokens` 截断且一个工具调用都没吐出来，升档重试后依然如此。
    ///
    /// 单独成一类而不是并进 [`Self::Llm`]，是因为**误诊比失败本身更贵**。这个场景
    /// 原本报的是 "produced text without using tools"，把用户引向"我的需求写得太模糊
    /// 导致模型在瞎聊"——而真相是模型连一个字符的正文都没吐出来，全部预算被
    /// `reasoning_content` 吃光。方向完全相反：该调预算，不是改需求。
    #[error(
        "Planner output was truncated at the {cap} token cap {attempts}x in a row with no tool \
         call — the model spent the whole budget on reasoning. Raise \
         planner_max_output_tokens in Settings, or pick a model that reasons less."
    )]
    OutputTruncated { cap: u32, attempts: u32 },
    #[error("Planner timed out after {0}s")]
    Timeout(u64),
    #[error("Planner exhausted {0} steps without finalizing the plan")]
    StepBudgetExhausted(u32),
    #[error("Planner finalize_plan output failed validation guardrail: {0}")]
    GuardrailFailed(PlannerError),
    #[error("Database error: {0}")]
    Db(String),
}

pub struct PlannerEngine {
    provider: Arc<dyn LlmProvider>,
    model: String,
    repo_root: PathBuf,
    app_handle: tauri::AppHandle,
}

impl PlannerEngine {
    pub fn new(
        provider: Arc<dyn LlmProvider>,
        model: String,
        repo_root: PathBuf,
        app_handle: tauri::AppHandle,
    ) -> Self {
        Self {
            provider,
            model,
            repo_root,
            app_handle,
        }
    }

    /// Backward-compatible: 旧的 plan_mission 调用方一直用 `(description, mission_id)`，
    /// 默认按 `PlannerKind::Planner` 启动。
    pub async fn run(
        &self,
        description: &str,
        mission_id: Option<&str>,
    ) -> Result<PlannerLoopOutcome, PlannerEngineError> {
        self.run_with(PlannerRunRequest {
            kind: PlannerKind::Planner,
            description,
            mission_id,
            contract_id: None,
        })
        .await
    }

    /// 完整版入口：支持 `PlannerKind::Preflight` + 注入 contract 上下文。
    /// 返回 `(session_id, PlannerOutput)`。
    pub async fn run_with(
        &self,
        req: PlannerRunRequest<'_>,
    ) -> Result<PlannerLoopOutcome, PlannerEngineError> {
        let session_id = Uuid::new_v4().to_string();
        let repo_path_display = self.repo_root.display().to_string();

        let db = self.app_handle.try_state::<Database>().ok_or_else(|| {
            PlannerEngineError::Db("Database state not registered with Tauri".into())
        })?;
        db.with_conn(|conn| {
            queries::create_planner_session(
                conn,
                &session_id,
                req.mission_id,
                req.kind.db_value(),
                &repo_path_display,
                req.description,
            )
        })
        .map_err(|e| PlannerEngineError::Db(e.to_string()))?;

        // FM-15 v2.2 (S2 / FR-PF-01): preflight 模式下加载 contract，作为额外上下文塞进首条消息
        // FM-15 v2.2 (S4): 同时拿到结构化 ContractGuardrail，注入 PlannerState 做 guardrail
        let (contract_block, contract_guardrail): (Option<String>, Option<ContractGuardrail>) =
            if req.kind == PlannerKind::Preflight {
                match req.mission_id {
                    Some(mid) => match db.with_conn(|conn| Ok(load_contract_payload(conn, mid))) {
                        Ok((text, guardrail)) => (Some(text), Some(guardrail)),
                        Err(_) => (None, None),
                    },
                    None => (None, None),
                }
            } else {
                (None, None)
            };

        self.emit_status(&session_id, "started");

        // wall-clock cap 从配置读取（用户可调）；缺省走 PLANNER_FALLBACK_WALL_TIMEOUT。
        let wall_timeout = self
            .app_handle
            .try_state::<ConfigManager>()
            .map(|c| Duration::from_secs(c.get_config_snapshot().planner_timeout_seconds))
            .unwrap_or(PLANNER_FALLBACK_WALL_TIMEOUT);

        let loop_result = tokio::time::timeout(
            wall_timeout,
            self.drive_loop(
                &session_id,
                req.description,
                contract_block.as_deref(),
                contract_guardrail,
            ),
        )
        .await;

        match loop_result {
            Ok(Ok(outcome)) => {
                if let Err(e) = db.with_conn(|conn| {
                    queries::complete_planner_session(
                        conn,
                        &session_id,
                        outcome.total_steps as i64,
                        outcome.total_tokens as i64,
                    )
                }) {
                    tracing::warn!("complete_planner_session failed: {e}");
                }
                self.emit_status(&session_id, "completed");
                Ok(outcome)
            }
            Ok(Err(e)) => {
                let msg = e.to_string();
                if let Err(db_err) = db
                    .with_conn(|conn| queries::fail_planner_session(conn, &session_id, 0, 0, &msg))
                {
                    tracing::warn!("fail_planner_session failed: {db_err}");
                }
                self.emit_step(&PlannerStepEvent {
                    session_id: session_id.clone(),
                    step_no: -1,
                    kind: "error".into(),
                    tool_name: None,
                    tool_args: None,
                    tool_result: None,
                    text_content: None,
                    error: Some(msg),
                });
                self.emit_status(&session_id, "failed");
                Err(e)
            }
            Err(_) => {
                let secs = wall_timeout.as_secs();
                let msg = format!("Planner exceeded wall-clock cap of {secs}s");
                if let Err(db_err) = db
                    .with_conn(|conn| queries::fail_planner_session(conn, &session_id, 0, 0, &msg))
                {
                    tracing::warn!("fail_planner_session failed: {db_err}");
                }
                self.emit_status(&session_id, "failed");
                Err(PlannerEngineError::Timeout(secs))
            }
        }
    }

    async fn drive_loop(
        &self,
        session_id: &str,
        description: &str,
        contract_block: Option<&str>,
        contract_guardrail: Option<ContractGuardrail>,
    ) -> Result<PlannerLoopOutcome, PlannerEngineError> {
        let state = Arc::new(Mutex::new(PlannerState::new()));
        if let Some(guardrail) = contract_guardrail {
            if !guardrail.is_empty() {
                state.lock().await.set_contract(guardrail);
            }
        }
        let mut executor = PlannerToolExecutor::new(self.repo_root.clone(), state.clone());

        // FM-15 v2.2 (S3-4) + FM-14 重构：装载 fetch_url runtime。
        // policy 来自 AppConfig；用户确认走统一 ApprovalCoordinator（在 fetch_url 内部
        // 通过 try_state 拿，无需在 runtime 里持有）。
        if let Some(cfg) = self.app_handle.try_state::<ConfigManager>() {
            let policy = FetchPolicy::from_app_config(&cfg.get_config_snapshot());
            executor = executor.with_fetch_runtime(PlannerFetchRuntime {
                session_id: session_id.to_string(),
                app_handle: self.app_handle.clone(),
                policy,
            });
        } else {
            tracing::warn!("[planner_engine] fetch_url disabled: ConfigManager not registered");
        }

        let tools = planner_tool_definitions();

        // FM-15 v2.2 (S2): 当 mission 走 Pre-flight → 签约链路时，把已澄清的 contract
        // 作为首轮 user message 的一部分注入。S4 会做格式化 / guardrail，本期裸 dump 即可。
        let user_text = if let Some(contract_text) = contract_block {
            format!(
                "User requirement:\n\n{description}\n\nRepository root: {}\n\n\
                ## Mission Contract (signed via Pre-flight)\n\n{contract_text}\n\n\
                Treat the contract above as authoritative: do not propose tasks that violate \
                Exclusions, and ensure every Scope item is covered by at least one task.",
                self.repo_root.display()
            )
        } else {
            format!(
                "User requirement:\n\n{description}\n\nRepository root: {}",
                self.repo_root.display()
            )
        };

        let user_message = Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text { text: user_text }],
            cache_control: None,
        };
        let mut messages: Vec<Message> = vec![user_message];

        let mut iteration: u32 = 0;
        let mut step_no: i64 = 0;
        let mut total_tokens: u64 = 0;

        // 两个上限从配置读，常量只作兜底。之前 max_steps 写死 30 而配置项
        // `planner_max_steps`（默认 80）从头到尾没人读过。
        let (max_steps, base_cap) = self
            .app_handle
            .try_state::<ConfigManager>()
            .map(|c| {
                let snap = c.get_config_snapshot();
                (
                    snap.planner_max_steps.max(1),
                    snap.planner_max_output_tokens.max(1024),
                )
            })
            .unwrap_or((
                PLANNER_FALLBACK_MAX_STEPS,
                PLANNER_FALLBACK_MAX_OUTPUT_TOKENS,
            ));

        // 当前生效的输出预算。撞顶（`stop_reason=length` 且零 tool_call）时升一档
        // 重试，见下方 truncation 分支。
        let mut current_cap = base_cap;
        // 零 tool_call 的连击状态机。行为契约与单测见 [`NoToolCallState`]。
        let mut no_tool = NoToolCallState::default();

        loop {
            if iteration >= max_steps {
                return Err(PlannerEngineError::StepBudgetExhausted(max_steps));
            }
            iteration += 1;

            let request = LlmRequest {
                model: self.model.clone(),
                system: Some(PLANNER_SYSTEM_PROMPT_V2.to_string()),
                messages: messages.clone(),
                tools: tools.clone(),
                max_tokens: current_cap,
                provider_extras: None,
            };

            let response = self.call_llm_streaming(request).await?;
            total_tokens += response.usage.input_tokens + response.usage.output_tokens;

            // 持久化文本输出（供前端事后回溯）
            for block in &response.content {
                if let ContentBlock::Text { text } = block {
                    if !text.trim().is_empty() {
                        step_no += 1;
                        self.persist_step(
                            session_id,
                            step_no,
                            "text",
                            None,
                            None,
                            None,
                            Some(text),
                            response.usage.output_tokens as i64,
                        );
                        self.emit_step(&PlannerStepEvent {
                            session_id: session_id.to_string(),
                            step_no,
                            kind: "text".into(),
                            tool_name: None,
                            tool_args: None,
                            tool_result: None,
                            text_content: Some(text.clone()),
                            error: None,
                        });
                    }
                }
            }

            // 收集本轮所有 tool_use
            let tool_uses: Vec<(String, String, serde_json::Value)> = response
                .content
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::ToolUse { id, name, input } => {
                        Some((id.clone(), name.clone(), input.clone()))
                    }
                    _ => None,
                })
                .collect();

            // 把 assistant 消息推进 history
            messages.push(Message {
                role: MessageRole::Assistant,
                content: response.content.clone(),
                cache_control: None,
            });

            if tool_uses.is_empty() {
                // 决策全在 [`NoToolCallState::advance`]（纯函数、有单测），这里只负责
                // 把决策落到 messages / cap / 事件上。
                let truncated =
                    crate::agent::stop_reason_is_truncation(&response.stop_reason);
                let escalated =
                    compute_escalated_cap(self.provider.name(), &self.model, current_cap);
                let action = no_tool.advance(
                    truncated,
                    current_cap,
                    escalated,
                    PLANNER_TRUNCATION_NUDGE_LIMIT,
                    PLANNER_PROSE_STREAK_LIMIT,
                );

                // 升档 / nudge 两条路都要 pop 掉半截 assistant 消息：它们都等于
                // 重发，留着被砍断的输出 + 同样的 prompt，模型行为不确定。
                // 同 engine.rs P1-3 升档分支的处理。
                let pop_truncated_assistant = |messages: &mut Vec<Message>| {
                    if matches!(messages.last().map(|m| &m.role), Some(MessageRole::Assistant)) {
                        messages.pop();
                    }
                };

                match action {
                    NoToolCallAction::EscalateCap { old_cap, new_cap } => {
                        current_cap = new_cap;
                        pop_truncated_assistant(&mut messages);
                        tracing::warn!(
                            session_id = %session_id,
                            iteration,
                            old_cap,
                            new_cap,
                            "planner output truncated with zero tool calls; escalating cap and retrying same prompt"
                        );
                        self.emit_step(&PlannerStepEvent {
                            session_id: session_id.to_string(),
                            step_no,
                            kind: "text".into(),
                            tool_name: None,
                            tool_args: None,
                            tool_result: None,
                            text_content: Some(format!(
                                "模型输出在 {old_cap} token 处被截断且未产生工具调用，\
                                 已自动把输出预算升到 {new_cap} 重试。"
                            )),
                            error: None,
                        });
                        continue;
                    }
                    NoToolCallAction::NudgeShorterReasoning { cap, nudge } => {
                        pop_truncated_assistant(&mut messages);
                        tracing::warn!(
                            session_id = %session_id,
                            iteration,
                            cap,
                            nudge,
                            "planner truncated at max cap; asking model to shorten reasoning"
                        );
                        messages.push(Message {
                            role: MessageRole::User,
                            content: vec![ContentBlock::Text {
                                text: format!(
                                    "[System] Your previous response hit the {cap}-token \
                                     output limit before emitting any tool call — the entire budget \
                                     went to internal reasoning. Do NOT reason at length. Emit ONE \
                                     tool call immediately as your very first output, with minimal \
                                     preamble. If you were mid-plan, call propose_task for the next \
                                     single task rather than re-deriving the whole plan."
                                ),
                            }],
                            cache_control: None,
                        });
                        continue;
                    }
                    NoToolCallAction::GiveUpTruncated { cap, attempts } => {
                        return Err(PlannerEngineError::OutputTruncated { cap, attempts });
                    }
                    NoToolCallAction::GiveUpProse => {
                        return Err(PlannerEngineError::Llm(format!(
                            "Planner returned no tool call twice in a row (stop_reason={}). \
                             The model is answering in prose instead of driving the planning tools.",
                            response.stop_reason
                        )));
                    }
                    NoToolCallAction::NudgeUseTools => {}
                }
                messages.push(Message {
                    role: MessageRole::User,
                    content: vec![ContentBlock::Text {
                        text: "Please continue using tools (list_directory / list_roles / \
                              propose_task / validate_plan / finalize_plan). Do not produce \
                              free-form text without a tool call."
                            .into(),
                    }],
                    cache_control: None,
                });
                continue;
            }

            no_tool.on_tool_round();

            // 依次执行每个 tool_use；finalize_plan 命中即终止
            let mut tool_results: Vec<ContentBlock> = Vec::new();
            let mut finalized: Option<PlannerOutput> = None;

            for (tool_use_id, name, input) in tool_uses {
                step_no += 1;
                let args_str = serde_json::to_string(&input).unwrap_or_default();
                self.persist_step(
                    session_id,
                    step_no,
                    "tool_call",
                    Some(&name),
                    Some(&args_str),
                    None,
                    None,
                    0,
                );
                self.emit_step(&PlannerStepEvent {
                    session_id: session_id.to_string(),
                    step_no,
                    kind: "tool_call".into(),
                    tool_name: Some(name.clone()),
                    tool_args: Some(args_str.clone()),
                    tool_result: None,
                    text_content: None,
                    error: None,
                });

                let result = executor.execute(&name, &input).await;

                step_no += 1;
                let result_content = result.output.content.clone();
                let kind = if result.output.is_error {
                    "tool_result_error"
                } else {
                    "tool_result"
                };
                self.persist_step(
                    session_id,
                    step_no,
                    kind,
                    Some(&name),
                    None,
                    Some(&result_content),
                    None,
                    0,
                );
                self.emit_step(&PlannerStepEvent {
                    session_id: session_id.to_string(),
                    step_no,
                    kind: kind.to_string(),
                    tool_name: Some(name.clone()),
                    tool_args: None,
                    tool_result: Some(result_content.clone()),
                    text_content: None,
                    error: None,
                });

                tool_results.push(ContentBlock::ToolResult {
                    tool_use_id,
                    content: result_content,
                    is_error: result.output.is_error,
                });

                if let Some(out) = result.finalized {
                    finalized = Some(out);
                }
            }

            messages.push(Message {
                role: MessageRole::User,
                content: tool_results,
                cache_control: None,
            });

            if let Some(out) = finalized {
                // ---- DAG 一致性 guardrail (FR-06.3) ----
                // finalize_plan 内部已校验，但作为 belt-and-suspenders 再走一遍序列化-反序列化路径。
                let serialized = serde_json::to_string(&out).map_err(|e| {
                    PlannerEngineError::Llm(format!("Cannot serialize finalized plan: {e}"))
                })?;
                let revalidated =
                    parse_and_validate(&serialized).map_err(PlannerEngineError::GuardrailFailed)?;
                return Ok(PlannerLoopOutcome {
                    session_id: session_id.to_string(),
                    output: revalidated,
                    total_steps: step_no as u32,
                    total_tokens,
                });
            }
        }
    }

    /// 走 stream_chat 拉响应：text_delta 通过 `planner-stream` 透传给前端
    /// （兼容现有 PlannerStreamPanel）；最终 LlmResponse 用于驱动主循环。
    ///
    /// 空闲看门狗复用 `llm::stream_guard::stream_chat_with_idle_guard`：
    /// 任意 chunk 都算活动，超 `DEFAULT_STREAM_IDLE_TIMEOUT` 自动 abort。
    async fn call_llm_streaming(
        &self,
        request: LlmRequest,
    ) -> Result<crate::llm::LlmResponse, PlannerEngineError> {
        let (tx, mut rx) = mpsc::channel::<StreamChunk>(256);

        let app_handle = self.app_handle.clone();
        let forwarder = tokio::spawn(async move {
            while let Some(chunk) = rx.recv().await {
                if let StreamChunkKind::TextDelta = chunk.kind {
                    let _ = app_handle.emit(
                        "planner-stream",
                        serde_json::json!({
                            "kind": "text_delta",
                            "content": chunk.content,
                        }),
                    );
                }
            }
        });

        let result = stream_chat_with_idle_guard_full(
            self.provider.clone(),
            request,
            tx,
            DEFAULT_STREAM_IDLE_TIMEOUT,
            tokio_util::sync::CancellationToken::new(),
            crate::agent::stream_retry_policy_from_config(&self.app_handle),
        )
        .await;
        let _ = forwarder.await;

        result.map_err(|e| PlannerEngineError::Llm(e.user_message_zh()))
    }

    fn persist_step(
        &self,
        session_id: &str,
        step_no: i64,
        kind: &str,
        tool_name: Option<&str>,
        tool_args: Option<&str>,
        tool_result: Option<&str>,
        text_content: Option<&str>,
        tokens_used: i64,
    ) {
        let Some(db) = self.app_handle.try_state::<Database>() else {
            return;
        };
        let id = Uuid::new_v4().to_string();
        if let Err(e) = db.with_conn(|conn| {
            queries::insert_planner_step(
                conn,
                &id,
                session_id,
                step_no,
                kind,
                tool_name,
                tool_args,
                tool_result,
                text_content,
                tokens_used,
            )
        }) {
            tracing::warn!("insert_planner_step failed: {e}");
        }
    }

    fn emit_step(&self, payload: &PlannerStepEvent) {
        let _ = self.app_handle.emit("planner-step", payload);
    }

    fn emit_status(&self, session_id: &str, status: &str) {
        let _ = self.app_handle.emit(
            "planner-session-status",
            serde_json::json!({
                "session_id": session_id,
                "status": status,
            }),
        );
    }
}

/// FM-15 v2.2 (S4): 把 mission 已签约的合同条目读取成结构化形式 + 文本 dump。
///
/// - 文本 dump 拼到首条 prompt 让 LLM 看到；
/// - 结构化 `ContractGuardrail` 注入 PlannerState，由 `validate_plan` 做轻量
///   guardrail（exclusion 触碰 / scope 未覆盖）。
fn load_contract_payload(
    conn: &rusqlite::Connection,
    mission_id: &str,
) -> (String, ContractGuardrail) {
    let rows = conn
        .prepare(
            "SELECT ci.section, ci.text \
             FROM contract_items ci \
             JOIN mission_contracts mc ON mc.id = ci.contract_id \
             WHERE mc.mission_id = ? \
             ORDER BY \
               CASE ci.section \
                 WHEN 'scope' THEN 0 \
                 WHEN 'constraints' THEN 1 \
                 WHEN 'exclusions' THEN 2 \
                 WHEN 'assumptions' THEN 3 \
                 ELSE 4 END, \
               ci.created_at",
        )
        .and_then(|mut stmt| {
            stmt.query_map([mission_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()
        });

    let items = match rows {
        Ok(rs) => rs,
        Err(e) => {
            tracing::warn!("load_contract_payload failed: {e}");
            return (
                "(contract not available)".into(),
                ContractGuardrail::default(),
            );
        }
    };
    if items.is_empty() {
        return ("(contract is empty)".into(), ContractGuardrail::default());
    }

    let mut guardrail = ContractGuardrail::default();
    let mut out = String::new();
    let mut last_section: Option<String> = None;
    for (section, text) in items {
        if last_section.as_deref() != Some(section.as_str()) {
            if last_section.is_some() {
                out.push('\n');
            }
            out.push_str(&format!("### {}\n", section));
            last_section = Some(section.clone());
        }
        out.push_str(&format!("- {}\n", text));
        match section.as_str() {
            "scope" => guardrail.scope.push(text),
            "exclusions" => guardrail.exclusions.push(text),
            "constraints" => guardrail.constraints.push(text),
            "assumptions" => guardrail.assumptions.push(text),
            _ => {}
        }
    }
    (out, guardrail)
}

#[cfg(test)]
mod no_tool_call_tests {
    use super::*;

    const NUDGE_LIMIT: u32 = PLANNER_TRUNCATION_NUDGE_LIMIT;
    const PROSE_LIMIT: u32 = PLANNER_PROSE_STREAK_LIMIT;

    /// 用户实际撞上的那条链路的完整回归：签约 → planner 撞 max_tokens →
    /// 升档 → 两次"少想" → 才放弃。**第一次撞顶不能报错**，更不能报
    /// "produced text without using tools"。
    #[test]
    fn truncation_escalates_then_nudges_twice_before_giving_up() {
        let mut s = NoToolCallState::default();

        // 第 1 次：能升档就升档。
        assert_eq!(
            s.advance(true, 4096, 65536, NUDGE_LIMIT, PROSE_LIMIT),
            NoToolCallAction::EscalateCap {
                old_cap: 4096,
                new_cap: 65536
            }
        );
        // 第 2、3 次：升到顶了，改要求缩短思考。
        assert_eq!(
            s.advance(true, 65536, 65536, NUDGE_LIMIT, PROSE_LIMIT),
            NoToolCallAction::NudgeShorterReasoning {
                cap: 65536,
                nudge: 1
            }
        );
        assert_eq!(
            s.advance(true, 65536, 65536, NUDGE_LIMIT, PROSE_LIMIT),
            NoToolCallAction::NudgeShorterReasoning {
                cap: 65536,
                nudge: 2
            }
        );
        // 第 4 次才放弃，且错误里带的是"撞顶 4 次"而不是"没用工具"。
        assert_eq!(
            s.advance(true, 65536, 65536, NUDGE_LIMIT, PROSE_LIMIT),
            NoToolCallAction::GiveUpTruncated {
                cap: 65536,
                attempts: 4
            }
        );
    }

    /// registry 认不出模型时 `compute_escalated_cap` 返回 current，升不动。
    /// 此时必须直接进 nudge 档，而不是白白浪费一轮重发同样的请求。
    #[test]
    fn no_headroom_skips_escalation_and_goes_straight_to_nudge() {
        let mut s = NoToolCallState::default();
        assert_eq!(
            s.advance(true, 16384, 16384, NUDGE_LIMIT, PROSE_LIMIT),
            NoToolCallAction::NudgeShorterReasoning {
                cap: 16384,
                nudge: 1
            }
        );
        assert!(!s.escalated_cap_used, "没升成不该占掉升档名额");
    }

    /// 升档只做一次：升完再撞顶就得换招，不能来回抬预算。
    #[test]
    fn escalation_happens_at_most_once() {
        let mut s = NoToolCallState::default();
        s.advance(true, 4096, 32768, NUDGE_LIMIT, PROSE_LIMIT);
        // 即使 registry 还能给出更高的 cap，也不再升。
        assert!(matches!(
            s.advance(true, 32768, 65536, NUDGE_LIMIT, PROSE_LIMIT),
            NoToolCallAction::NudgeShorterReasoning { .. }
        ));
    }

    /// 升档那一轮不能吃掉 nudge 配额——否则实际重试次数少于常量写的值。
    #[test]
    fn escalation_does_not_consume_a_nudge() {
        let mut s = NoToolCallState::default();
        s.advance(true, 4096, 65536, NUDGE_LIMIT, PROSE_LIMIT);
        assert_eq!(s.truncation_nudges, 0);
    }

    /// 核心回归：判据是**连续**两轮散文，不是"累计两轮"。
    /// 旧代码是 `iteration >= 2`，30 轮工具调用后偶发一次散文就会 abort，
    /// 把整张 DAG 连同前面的成果一起丢掉。
    #[test]
    fn prose_streak_is_consecutive_not_cumulative() {
        let mut s = NoToolCallState::default();
        for _ in 0..30 {
            // 第 1 次散文 → nudge，然后模型回到工具流程。
            assert_eq!(
                s.advance(false, 16384, 16384, NUDGE_LIMIT, PROSE_LIMIT),
                NoToolCallAction::NudgeUseTools
            );
            s.on_tool_round();
        }
        // 跑了 30 轮，第 31 次散文依然只是 nudge。
        assert_eq!(
            s.advance(false, 16384, 16384, NUDGE_LIMIT, PROSE_LIMIT),
            NoToolCallAction::NudgeUseTools
        );
        // 真·连续第二次才放弃。
        assert_eq!(
            s.advance(false, 16384, 16384, NUDGE_LIMIT, PROSE_LIMIT),
            NoToolCallAction::GiveUpProse
        );
    }

    /// 截断和散文是两个独立成因，各自的连击计数不能互相污染。
    #[test]
    fn truncation_and_prose_counters_do_not_bleed_into_each_other() {
        let mut s = NoToolCallState::default();
        s.advance(false, 16384, 16384, NUDGE_LIMIT, PROSE_LIMIT); // 散文 1
        assert_eq!(s.prose_streak, 1);
        // 中间来一次截断：prose 计数不清零（模型没成功用工具），
        // 但截断路径不会因为 prose_streak=1 就走 GiveUpProse。
        assert!(matches!(
            s.advance(true, 4096, 65536, NUDGE_LIMIT, PROSE_LIMIT),
            NoToolCallAction::EscalateCap { .. }
        ));
        assert_eq!(s.truncation_streak, 1);
        // 一轮成功的工具调用把两个计数一起清零。
        s.on_tool_round();
        assert_eq!(s.prose_streak, 0);
        assert_eq!(s.truncation_streak, 0);
    }

    /// 一次成功的工具调用之后又撞顶，`truncation_streak` 必须从头数，
    /// 错误文案里的"连撞 N 次"才是真的连撞。
    #[test]
    fn tool_round_resets_truncation_streak() {
        let mut s = NoToolCallState::default();
        s.advance(true, 65536, 65536, NUDGE_LIMIT, PROSE_LIMIT);
        s.advance(true, 65536, 65536, NUDGE_LIMIT, PROSE_LIMIT);
        assert_eq!(s.truncation_streak, 2);
        s.on_tool_round();
        s.advance(true, 65536, 65536, NUDGE_LIMIT, PROSE_LIMIT);
        assert_eq!(s.truncation_streak, 1);
    }

    /// 四家 provider 的截断字面量都必须能进 truncation 分支——漏一个，
    /// 撞顶就会被当成"模型自愿收尾"，退回那条误诊路径。
    #[test]
    fn every_truncation_literal_takes_the_truncation_path() {
        for sr in ["length", "max_tokens", "max_output_tokens"] {
            let mut s = NoToolCallState::default();
            let truncated = crate::agent::stop_reason_is_truncation(sr);
            assert!(truncated, "{sr} must be classified as truncation");
            assert!(
                matches!(
                    s.advance(truncated, 4096, 65536, NUDGE_LIMIT, PROSE_LIMIT),
                    NoToolCallAction::EscalateCap { .. }
                ),
                "{sr} should escalate, not nudge-for-prose"
            );
        }
    }
}
