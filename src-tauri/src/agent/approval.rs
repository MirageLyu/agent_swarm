//! FM-14: Approval Queue 协调器。
//!
//! 设计要点：
//! - **统一入口**：所有人审批（tool 拦截 / Planner fetch_url / Chat propose / budget /
//!   chat_commit 软阈值）都走这里，落库到 `approval_requests`，前端在 `ApprovalQueue`
//!   组件统一展示。
//! - **DB 是 source of truth**：协调器自身只持有"等用户决定"的 oneshot 通道；表里的
//!   `status`、`expires_at`、`decision_note` 才是真实状态。前端刷新只查 DB。
//! - **三种解除路径**：
//!     1. 用户在前端点 Approve / Reject → `commands/approval.rs::resolve_approval` →
//!        `coord.resolve(req_id, decision)` → oneshot 唤醒等待 task。
//!     2. 后端清理协程定期扫 `expire_overdue_approvals` → 已不存在用户回路 →
//!        oneshot 也会因为 `forget` 被 drop，等待方收到 RecvError → 视为 Expired。
//!     3. Mission 被 stop / restart → `cancel_pending_approvals_for_mission` →
//!        类似 expire，等待方收到 RecvError → 视为 Cancelled。
//!
//! Watchdog 协调（重要、易踩坑）：
//! - `agent/engine.rs` 用 `tokio::time::timeout(agent_timeout_seconds, ...)` 兜底 wall-clock，
//!   但 *不* 在 approval 等待期间暂停。这是有意的简化决定（参见 FM-14 实施记录）：
//!     * approval 默认 timeout 600s = agent 默认 timeout 1800s 的 1/3，
//!       单次 approval 不会把 agent 顶到 wall-clock；
//!     * 连续 ≥ 3 次 approval 才可能打满，这种情况 LLM 大概率在循环死磕，
//!       wall-clock 触发是合理的；
//!     * 真要做 approval 暂停 wall-clock，需要把 engine 的 `timeout` 替换为
//!       手写 deadline + select! 循环，那是个独立 commit，不放进 FM-14。
//! - `tools/executor.rs::shell_exec` 的 idle / wall watchdog 是对*正在跑的子进程*
//!   计时；进入 approval 等待时 *没有* 子进程在跑，所以那层 watchdog 天然不受影响。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, Mutex};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::db::{queries, Database};

/// 审批默认超时——超过即 expired，等待方默认按 reject 处理。
///
/// 600s = 10min，足够用户切回应用看一眼；同时确保 < 默认 agent_timeout (1800s)
/// 以维护 watchdog 协调原则（见模块级 doc）。
pub const DEFAULT_APPROVAL_TIMEOUT_SECS: i64 = 600;

/// 用户对一次审批的决定。Expired / Cancelled 由系统侧产生。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Approved,
    Rejected,
    Expired,
    Cancelled,
}

impl ApprovalDecision {
    pub fn as_db_status(&self) -> &'static str {
        match self {
            ApprovalDecision::Approved => "approved",
            ApprovalDecision::Rejected => "rejected",
            ApprovalDecision::Expired => "expired",
            ApprovalDecision::Cancelled => "cancelled",
        }
    }
}

/// 审批结果（含可选用户备注，rejected 时用于回灌 agent 上下文）。
#[derive(Debug, Clone)]
pub struct ApprovalOutcome {
    pub decision: ApprovalDecision,
    pub note: Option<String>,
}

/// 审批种类——与 `approval_requests.kind` CHECK 约束一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalKind {
    Tool,
    Fetch,
    Escalation,
    Budget,
    ChatCommit,
}

impl ApprovalKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ApprovalKind::Tool => "tool",
            ApprovalKind::Fetch => "fetch",
            ApprovalKind::Escalation => "escalation",
            ApprovalKind::Budget => "budget",
            ApprovalKind::ChatCommit => "chat_commit",
        }
    }
}

/// 调用方提交一个审批请求时的全量参数。
#[derive(Debug, Clone)]
pub struct ApprovalRequestSpec {
    pub mission_id: String,
    pub kind: ApprovalKind,
    /// 与 kind 对应的来源标识；三者最多设一个非 None，未限制（DB 会兜底允许全 NULL）。
    pub agent_id: Option<String>,
    pub planner_session_id: Option<String>,
    pub chat_message_id: Option<String>,
    /// 一行短标题，例如 `"Write to package.json"` / `"Fetch oauth.net"`。
    pub title: String,
    /// JSON 字符串，结构由 kind 决定（前端按 kind 渲染）。
    pub payload: String,
    /// LLM 自述/系统判定的"为什么需要审批"。
    pub reason: String,
    /// 可选上下文摘要（最近一次 LLM 思考前 200 字、当前 task title 等）。
    pub context_summary: String,
    /// 自定义超时；None 用 `DEFAULT_APPROVAL_TIMEOUT_SECS`。
    pub timeout_seconds: Option<i64>,
}

impl ApprovalRequestSpec {
    pub fn new(
        mission_id: impl Into<String>,
        kind: ApprovalKind,
        title: impl Into<String>,
    ) -> Self {
        Self {
            mission_id: mission_id.into(),
            kind,
            agent_id: None,
            planner_session_id: None,
            chat_message_id: None,
            title: title.into(),
            payload: "{}".into(),
            reason: String::new(),
            context_summary: String::new(),
            timeout_seconds: None,
        }
    }
}

/// 全局协调器（`tauri::manage` 注册）。
///
/// 内部只维护"等待槽" oneshot map；所有持久化都由 `queries` 负责，超时清理由
/// 后台任务调用 `expire_overdue_approvals` 后再调本协调器 `forget`。
pub struct ApprovalCoordinator {
    pending: Mutex<HashMap<String, oneshot::Sender<ApprovalOutcome>>>,
}

impl ApprovalCoordinator {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            pending: Mutex::new(HashMap::new()),
        })
    }

    /// 内部：注册等待槽。返回 receiver 给等待方。
    async fn register(&self, request_id: String) -> oneshot::Receiver<ApprovalOutcome> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(request_id, tx);
        rx
    }

    /// IPC / 命令侧：用户在前端点 Approve / Reject 时调用。
    /// 返回 false 表示 request_id 不在等待槽（可能已超时被清掉、或 mission 被取消）。
    pub async fn resolve(
        &self,
        request_id: &str,
        decision: ApprovalDecision,
        note: Option<String>,
    ) -> bool {
        let tx = self.pending.lock().await.remove(request_id);
        match tx {
            Some(sender) => sender.send(ApprovalOutcome { decision, note }).is_ok(),
            None => false,
        }
    }

    /// 后台清理 / mission 取消路径调用：把等待槽 drop 掉，等待方收到 RecvError。
    pub async fn forget(&self, request_id: &str) {
        self.pending.lock().await.remove(request_id);
    }

    /// 当前 pending 槽位数（用于诊断 / 测试）。
    pub async fn pending_count(&self) -> usize {
        self.pending.lock().await.len()
    }
}

/// 完整流程：写库 → 设置 agent waiting → 等待用户决议 → 写库 → 恢复 agent 状态 → 返回。
///
/// `cancel_token`：mission/agent 被外部 cancel 时立即返回 `Cancelled`，避免 stop 后还堵在
/// approval 上。
pub async fn submit_and_wait(
    coord: &ApprovalCoordinator,
    db: &Database,
    spec: &ApprovalRequestSpec,
    cancel_token: &CancellationToken,
) -> anyhow::Result<(String, ApprovalOutcome)> {
    submit_and_wait_inner(coord, db, spec, cancel_token, None).await
}

/// Like [`submit_and_wait`], but also emits `approval-requested` after the row
/// is persisted and `approval-resolved` when the wait ends by timeout/cancel,
/// so the ApprovalQueue UI updates without a manual refresh.
pub async fn submit_and_wait_with_app(
    coord: &ApprovalCoordinator,
    db: &Database,
    spec: &ApprovalRequestSpec,
    cancel_token: &CancellationToken,
    app: &tauri::AppHandle,
) -> anyhow::Result<(String, ApprovalOutcome)> {
    submit_and_wait_inner(coord, db, spec, cancel_token, Some(app)).await
}

async fn submit_and_wait_inner(
    coord: &ApprovalCoordinator,
    db: &Database,
    spec: &ApprovalRequestSpec,
    cancel_token: &CancellationToken,
    app: Option<&tauri::AppHandle>,
) -> anyhow::Result<(String, ApprovalOutcome)> {
    let request_id = Uuid::new_v4().to_string();
    let timeout_secs = spec
        .timeout_seconds
        .unwrap_or(DEFAULT_APPROVAL_TIMEOUT_SECS)
        .max(1);

    // 1) 写 approval_requests 表
    {
        let new_req = queries::NewApproval {
            id: &request_id,
            mission_id: &spec.mission_id,
            kind: spec.kind.as_str(),
            agent_id: spec.agent_id.as_deref(),
            planner_session_id: spec.planner_session_id.as_deref(),
            chat_message_id: spec.chat_message_id.as_deref(),
            title: &spec.title,
            payload: &spec.payload,
            reason: &spec.reason,
            context_summary: &spec.context_summary,
            timeout_seconds: timeout_secs,
        };
        db.with_conn(|conn| queries::insert_approval(conn, &new_req))?;
    }

    if let Some(app) = app {
        use tauri::Emitter;
        let _ = app.emit(
            "approval-requested",
            serde_json::json!({
                "request_id": request_id,
                "mission_id": spec.mission_id,
                "kind": spec.kind.as_str(),
                "title": spec.title,
            }),
        );
    }

    // 2) 如果绑定了 agent，置 waiting_approval；恢复在 finally 段。
    if let Some(agent_id) = spec.agent_id.as_deref() {
        let agent_id = agent_id.to_string();
        let _ = db.with_conn(|conn| queries::set_agent_waiting_approval(conn, &agent_id));
    }

    // 3) 注册等待槽 + 等待解除（select on: oneshot / cancel / timeout）
    let rx = coord.register(request_id.clone()).await;

    let outcome = tokio::select! {
        biased;
        _ = cancel_token.cancelled() => ApprovalOutcome {
            decision: ApprovalDecision::Cancelled,
            note: None,
        },
        res = rx => match res {
            Ok(outcome) => outcome,
            // sender 被 drop（超时清理 / mission cancel）→ 视为 Expired，
            // 由调用上游具体决定接下来动作。
            Err(_) => ApprovalOutcome { decision: ApprovalDecision::Expired, note: None },
        },
        _ = tokio::time::sleep(Duration::from_secs(timeout_secs as u64)) => {
            ApprovalOutcome { decision: ApprovalDecision::Expired, note: None }
        }
    };

    // 4) 兜底：把状态写回库（resolve 路径上 commands 也会写一次，DB 行为是
    //    "WHERE status='pending'"，幂等不会双写）。
    let _ = db.with_conn(|conn| {
        queries::resolve_approval(
            conn,
            &request_id,
            outcome.decision.as_db_status(),
            match outcome.decision {
                ApprovalDecision::Approved | ApprovalDecision::Rejected => "user",
                ApprovalDecision::Expired => "auto_expire",
                ApprovalDecision::Cancelled => "auto_expire",
            },
            outcome.note.as_deref(),
        )
    });

    if let Some(app) = app {
        if matches!(
            outcome.decision,
            ApprovalDecision::Expired | ApprovalDecision::Cancelled
        ) {
            use tauri::Emitter;
            let _ = app.emit(
                "approval-resolved",
                serde_json::json!({
                    "request_id": request_id,
                    "status": outcome.decision.as_db_status(),
                    "decided_by": "system",
                    "note": outcome.note,
                }),
            );
        }
    }

    // 5) 主动放弃等待槽（防御：resolve 走过的不会留，但 timeout/cancel 可能没清）。
    coord.forget(&request_id).await;

    // 6) 恢复 agent.status —— 不论 outcome 如何，agent 都不再"waiting_approval"；
    //    实际 running / failed / cancelled 状态由调用方根据 outcome 自行更新。
    if let Some(agent_id) = spec.agent_id.as_deref() {
        let agent_id = agent_id.to_string();
        let _ = db.with_conn(|conn| queries::set_agent_running(conn, &agent_id));
    }

    Ok((request_id, outcome))
}

/// Bridges ACP `session/request_permission` into AgentSwarm's unified
/// ApprovalQueue. Approve -> allow_once; Reject/Expire -> reject_once;
/// mission cancellation -> cancelled. Missing coordinator/DB/mission context
/// falls back to allow_once (preserving the previous AutoAllow behaviour).
#[derive(Clone)]
pub struct HarnessApprovalHandler {
    app_handle: tauri::AppHandle,
    mission_id: Option<String>,
    agent_id: Option<String>,
    planner_session_id: Option<String>,
    chat_message_id: Option<String>,
    /// `threads.id`（用户 Thread 走 ACP session 时的审批来源标识；仅写入 payload）。
    thread_id: Option<String>,
}

impl std::fmt::Debug for HarnessApprovalHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HarnessApprovalHandler")
            .field("mission_id", &self.mission_id)
            .field("agent_id", &self.agent_id)
            .field("planner_session_id", &self.planner_session_id)
            .field("chat_message_id", &self.chat_message_id)
            .field("thread_id", &self.thread_id)
            .finish()
    }
}

impl HarnessApprovalHandler {
    pub fn for_agent(app_handle: tauri::AppHandle, agent_id: impl Into<String>) -> Self {
        Self {
            app_handle,
            mission_id: None,
            agent_id: Some(agent_id.into()),
            planner_session_id: None,
            chat_message_id: None,
            thread_id: None,
        }
    }

    pub fn for_chat(
        app_handle: tauri::AppHandle,
        mission_id: impl Into<String>,
        chat_message_id: impl Into<String>,
    ) -> Self {
        Self {
            app_handle,
            mission_id: Some(mission_id.into()),
            agent_id: None,
            planner_session_id: None,
            chat_message_id: Some(chat_message_id.into()),
            thread_id: None,
        }
    }

    pub fn for_planner(app_handle: tauri::AppHandle, planner_session_id: impl Into<String>) -> Self {
        Self {
            app_handle,
            mission_id: None,
            agent_id: None,
            planner_session_id: Some(planner_session_id.into()),
            chat_message_id: None,
            thread_id: None,
        }
    }

    /// 用户 Thread 的审批：`approval_requests` 没有 thread 列，审批行挂在 Thread
    /// 当前的活动 mission 上，`thread_id` 写入 payload 供前端识别来源。
    pub fn for_thread(
        app_handle: tauri::AppHandle,
        mission_id: impl Into<String>,
        thread_id: impl Into<String>,
    ) -> Self {
        Self {
            app_handle,
            mission_id: Some(mission_id.into()),
            agent_id: None,
            planner_session_id: None,
            chat_message_id: None,
            thread_id: Some(thread_id.into()),
        }
    }

    fn resolve_mission_id(&self, db: &Database) -> Option<String> {
        if let Some(mission_id) = &self.mission_id {
            return Some(mission_id.clone());
        }
        if let Some(agent_id) = &self.agent_id {
            return db
                .with_conn(|conn| queries::get_mission_id_for_agent(conn, agent_id))
                .ok()
                .flatten();
        }
        if let Some(session_id) = &self.planner_session_id {
            return db
                .with_conn(|conn| {
                    queries::get_planner_session(conn, session_id)
                        .map(|opt| opt.and_then(|s| s.mission_id))
                })
                .ok()
                .flatten();
        }
        None
    }
}

#[async_trait::async_trait]
impl crate::harness::HarnessPermissionHandler for HarnessApprovalHandler {
    async fn decide(
        &self,
        request: crate::harness::HarnessPermissionRequest,
        cancel: &CancellationToken,
    ) -> crate::harness::HarnessPermissionDecision {
        use crate::harness::HarnessPermissionDecision;
        use tauri::Manager;

        let Some(coord) = self.app_handle.try_state::<Arc<ApprovalCoordinator>>() else {
            tracing::warn!(
                "[harness.permission] ApprovalCoordinator not registered; allowing `{}`",
                request.tool_name
            );
            return HarnessPermissionDecision::AllowOnce;
        };
        let Some(db) = self.app_handle.try_state::<Database>() else {
            tracing::warn!(
                "[harness.permission] Database not registered; allowing `{}`",
                request.tool_name
            );
            return HarnessPermissionDecision::AllowOnce;
        };
        let Some(mission_id) = self.resolve_mission_id(&db) else {
            tracing::warn!(
                "[harness.permission] no mission context for `{}`; allowing",
                request.tool_name
            );
            return HarnessPermissionDecision::AllowOnce;
        };

        let timeout_secs = self
            .app_handle
            .try_state::<crate::commands::ConfigManager>()
            .map(|c| c.get_config_snapshot().approval_policy.timeout_seconds as i64)
            .unwrap_or(DEFAULT_APPROVAL_TIMEOUT_SECS);

        let summary = if request.title.trim().is_empty() {
            request.tool_name.clone()
        } else {
            request.title.trim().to_string()
        };
        let input_preview = truncate_preview(&request.input.to_string(), 280);
        let title = format!("CodeAgentCLI: {summary}");
        let payload = serde_json::json!({
            "tool_name": request.tool_name,
            "summary": summary,
            "input_preview": input_preview,
            "tool_call_id": request.tool_call_id,
            "kind": request.kind,
            "session_id": request.session_id,
            "thread_id": self.thread_id,
        })
        .to_string();
        let reason = format!(
            "CodeAgentCLI requested permission to run `{}`.",
            request.tool_name
        );

        let mut spec = ApprovalRequestSpec::new(mission_id, ApprovalKind::Tool, title);
        spec.agent_id = self.agent_id.clone();
        spec.planner_session_id = self.planner_session_id.clone();
        spec.chat_message_id = self.chat_message_id.clone();
        spec.payload = payload;
        spec.reason = reason;
        spec.context_summary = truncate_preview(&format!("CodeAgentCLI tool: {summary}"), 240);
        spec.timeout_seconds = Some(timeout_secs);

        match submit_and_wait_with_app(
            coord.inner(),
            db.inner(),
            &spec,
            cancel,
            &self.app_handle,
        )
        .await
        {
            Ok((_id, outcome)) => match outcome.decision {
                ApprovalDecision::Approved => HarnessPermissionDecision::AllowOnce,
                ApprovalDecision::Rejected => HarnessPermissionDecision::RejectOnce,
                ApprovalDecision::Expired => HarnessPermissionDecision::RejectOnce,
                ApprovalDecision::Cancelled => HarnessPermissionDecision::Cancelled,
            },
            Err(e) => {
                tracing::warn!(
                    "[harness.permission] submit_and_wait failed for `{}`: {e}; allowing",
                    request.tool_name
                );
                HarnessPermissionDecision::AllowOnce
            }
        }
    }
}

/// 用户 Thread（单 ACP session 主线）的交互式权限桥。
///
/// - `permission_policy = "auto_allow"`：始终放行（显式跳过所有审批）；
/// - `permission_policy = "auto_deny"`：始终拒绝（只读/无副作用运行）；
/// - 其余（`None` / 空串）：沿用默认语义——Thread 有活动 Mission 时复用
///   [`HarnessApprovalHandler::for_thread`] 把审批行挂在该 mission 上进入
///   统一 ApprovalCenter；没有活动 Mission 时 `approval_requests.mission_id`
///   是 NOT NULL 外键，无处落库，沿用「无 mission 上下文 → 自动放行」回退
///   语义并记录 debug 日志。
#[derive(Clone)]
pub struct ThreadPermissionHandler {
    inner: Option<HarnessApprovalHandler>,
    thread_id: String,
    policy: Option<String>,
}

impl std::fmt::Debug for ThreadPermissionHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThreadPermissionHandler")
            .field("thread_id", &self.thread_id)
            .field("has_active_mission", &self.inner.is_some())
            .field("policy", &self.policy)
            .finish()
    }
}

fn normalize_thread_permission_policy(policy: Option<&str>) -> Option<&'static str> {
    match policy.map(str::trim) {
        Some("auto_allow") => Some("auto_allow"),
        Some("auto_deny") => Some("auto_deny"),
        _ => None,
    }
}

impl ThreadPermissionHandler {
    pub fn new(
        app_handle: tauri::AppHandle,
        thread_id: &str,
        active_mission_id: Option<&str>,
        permission_policy: Option<&str>,
    ) -> Self {
        let normalized = normalize_thread_permission_policy(permission_policy);
        Self {
            inner: active_mission_id.map(|mission_id| {
                HarnessApprovalHandler::for_thread(app_handle, mission_id, thread_id)
            }),
            thread_id: thread_id.to_string(),
            policy: normalized.map(str::to_string),
        }
    }
}

#[async_trait::async_trait]
impl crate::harness::HarnessPermissionHandler for ThreadPermissionHandler {
    async fn decide(
        &self,
        request: crate::harness::HarnessPermissionRequest,
        cancel: &CancellationToken,
    ) -> crate::harness::HarnessPermissionDecision {
        match self.policy.as_deref() {
            Some("auto_allow") => {
                tracing::debug!(
                    thread_id = %self.thread_id,
                    tool = %request.tool_name,
                    "[harness.permission] thread policy auto_allow; allowing tool call"
                );
                crate::harness::HarnessPermissionDecision::AllowOnce
            }
            Some("auto_deny") => {
                tracing::debug!(
                    thread_id = %self.thread_id,
                    tool = %request.tool_name,
                    "[harness.permission] thread policy auto_deny; rejecting tool call"
                );
                crate::harness::HarnessPermissionDecision::RejectOnce
            }
            _ => match &self.inner {
                Some(handler) => handler.decide(request, cancel).await,
                None => {
                    tracing::debug!(
                        thread_id = %self.thread_id,
                        tool = %request.tool_name,
                        "[harness.permission] thread has no active mission; allowing tool call"
                    );
                    crate::harness::HarnessPermissionDecision::AllowOnce
                }
            },
        }
    }
}

fn truncate_preview(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        s.chars().take(max_chars).collect::<String>() + "…"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn coordinator_resolve_sends_outcome() {
        let coord = ApprovalCoordinator::new();
        let coord2 = coord.clone();
        let rx = coord.register("req-1".into()).await;
        assert_eq!(coord.pending_count().await, 1);

        let h = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            coord2
                .resolve("req-1", ApprovalDecision::Approved, Some("ok".into()))
                .await
        });

        let outcome = rx.await.unwrap();
        assert_eq!(outcome.decision, ApprovalDecision::Approved);
        assert_eq!(outcome.note.as_deref(), Some("ok"));
        assert!(h.await.unwrap());

        // 同一 id 第二次 resolve 应返回 false
        assert!(
            !coord
                .resolve("req-1", ApprovalDecision::Rejected, None)
                .await
        );
    }

    #[tokio::test]
    async fn coordinator_forget_drops_sender() {
        let coord = ApprovalCoordinator::new();
        let rx = coord.register("req-2".into()).await;
        coord.forget("req-2").await;
        assert_eq!(coord.pending_count().await, 0);
        assert!(rx.await.is_err());
    }

    #[test]
    fn thread_permission_policy_normalizes_known_values() {
        assert_eq!(
            normalize_thread_permission_policy(Some("auto_allow")),
            Some("auto_allow")
        );
        assert_eq!(
            normalize_thread_permission_policy(Some(" auto_deny ")),
            Some("auto_deny")
        );
        assert_eq!(normalize_thread_permission_policy(None), None);
        assert_eq!(normalize_thread_permission_policy(Some("")), None);
        assert_eq!(normalize_thread_permission_policy(Some("ask")), None);
    }

    #[tokio::test]
    async fn coordinator_unknown_resolve_returns_false() {
        let coord = ApprovalCoordinator::new();
        assert!(
            !coord
                .resolve("nope", ApprovalDecision::Approved, None)
                .await
        );
    }

    // ---- FM-14 IT: 端到端走 submit_and_wait 的三条路径 ----

    use crate::db::{queries, Database};
    use tokio_util::sync::CancellationToken;

    fn setup_db_with_mission_and_agent() -> Database {
        let db = Database::open_in_memory().unwrap();
        db.with_conn(|c| {
            c.execute("INSERT INTO missions (id, title) VALUES ('m1', 'Test')", [])?;
            c.execute(
                "INSERT INTO tasks (id, mission_id, title, description) VALUES ('t1', 'm1', 'task', '')",
                [],
            )?;
            queries::insert_agent_for_task(c, "ag-1", "Test Agent", "t1", "/tmp/wt")?;
            Ok(())
        })
        .unwrap();
        db
    }

    fn make_spec(mission_id: &str, agent_id: &str, timeout: i64) -> ApprovalRequestSpec {
        let mut spec = ApprovalRequestSpec::new(mission_id, ApprovalKind::Tool, "Test approval");
        spec.agent_id = Some(agent_id.to_string());
        spec.payload = "{}".into();
        spec.reason = "IT".into();
        spec.timeout_seconds = Some(timeout);
        spec
    }

    #[tokio::test]
    async fn it_submit_and_wait_user_approve_round_trip() {
        let db = setup_db_with_mission_and_agent();
        let coord = ApprovalCoordinator::new();
        let cancel = CancellationToken::new();
        let spec = make_spec("m1", "ag-1", 5);

        let coord_for_resolve = coord.clone();
        let resolver = tokio::spawn(async move {
            // 等 coordinator 注册槽位（pending_count 至少 1）
            for _ in 0..50 {
                if coord_for_resolve.pending_count().await >= 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // 找到唯一 pending id 并 resolve（IT 里只可能有一个）
            let ids: Vec<String> = {
                let pending = coord_for_resolve.pending.lock().await;
                pending.keys().cloned().collect()
            };
            assert_eq!(ids.len(), 1, "exactly one pending request");
            coord_for_resolve
                .resolve(&ids[0], ApprovalDecision::Approved, Some("looks ok".into()))
                .await
        });

        let (req_id, outcome) = submit_and_wait(&coord, &db, &spec, &cancel).await.unwrap();
        assert_eq!(outcome.decision, ApprovalDecision::Approved);
        assert_eq!(outcome.note.as_deref(), Some("looks ok"));
        assert!(resolver.await.unwrap());

        // DB 应是 approved，agent 应回到 running
        let row = db
            .with_conn(|c| queries::get_approval(c, &req_id))
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "approved");
        assert_eq!(row.decided_by.as_deref(), Some("user"));
        assert_eq!(row.decision_note.as_deref(), Some("looks ok"));

        let agent_status: String = db
            .with_conn(|c| {
                Ok(
                    c.query_row("SELECT status FROM agents WHERE id='ag-1'", [], |r| {
                        r.get::<_, String>(0)
                    })?,
                )
            })
            .unwrap();
        assert_eq!(agent_status, "running");
    }

    #[tokio::test]
    async fn it_submit_and_wait_timeout_expires() {
        let db = setup_db_with_mission_and_agent();
        let coord = ApprovalCoordinator::new();
        let cancel = CancellationToken::new();
        // 1s 超时；不让任何 resolver 出手 → 必走 sleep 分支
        let spec = make_spec("m1", "ag-1", 1);

        let start = std::time::Instant::now();
        let (req_id, outcome) = submit_and_wait(&coord, &db, &spec, &cancel).await.unwrap();
        let elapsed = start.elapsed();
        assert!(elapsed >= Duration::from_millis(900), "should wait ≥ ~1s");
        assert_eq!(outcome.decision, ApprovalDecision::Expired);

        let row = db
            .with_conn(|c| queries::get_approval(c, &req_id))
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "expired");
        assert_eq!(row.decided_by.as_deref(), Some("auto_expire"));
    }

    #[tokio::test]
    async fn it_submit_and_wait_external_cancel_returns_quickly() {
        let db = setup_db_with_mission_and_agent();
        let coord = ApprovalCoordinator::new();
        let cancel = CancellationToken::new();
        let spec = make_spec("m1", "ag-1", 30);

        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancel_clone.cancel();
        });

        let start = std::time::Instant::now();
        let (req_id, outcome) = submit_and_wait(&coord, &db, &spec, &cancel).await.unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "cancel must short-circuit, not wait full timeout"
        );
        assert_eq!(outcome.decision, ApprovalDecision::Cancelled);

        let row = db
            .with_conn(|c| queries::get_approval(c, &req_id))
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "cancelled");

        // agent 也应被恢复
        let agent_status: String = db
            .with_conn(|c| {
                Ok(
                    c.query_row("SELECT status FROM agents WHERE id='ag-1'", [], |r| {
                        r.get::<_, String>(0)
                    })?,
                )
            })
            .unwrap();
        assert_eq!(agent_status, "running");
    }
}
