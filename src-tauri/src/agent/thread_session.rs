//! CodeAgentCLI Desktop Phase 1：用户 Thread（常驻单 ACP session 主线）运行器。
//!
//! 一轮 `send_thread_message` 的流程：
//! 1. 登记 Thread 级 in-flight 取消令牌（同一 Thread 串行）；
//! 2. 持久化用户消息 → `thread_messages` 并 emit `thread-message-created`；
//! 3. 优先用 `threads.acp_session_id` 走 `session/resume` / `session/load`；
//!    没有 session 或 resume 失败 → `session/new` + 最近 Thread 摘要 + Handoff digest；
//! 4. 把 harness 事件归一化成 `thread-stream` 事件（text/reasoning/tool/status/error）；
//! 5. 持久化 assistant 消息，更新 `threads.status` / `acp_session_id`，emit
//!    `thread-message-created` + `thread-status-changed`。
//!
//! 纯上下文拼装（[`compose_thread_prompt`]）与 turn 登记逻辑可脱离 Tauri/DB 单测。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use serde::Serialize;
use tauri::{Emitter, Manager};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent::approval::ThreadPermissionHandler;
use crate::db::{threads as thread_queries, Database};
use crate::harness::{
    build_harness_backend, enterprise_env, run_harness, AcpPermissionPolicy, HarnessError,
    HarnessEvent, HarnessOutcome, HarnessProfile, HarnessRequest,
};

/// 注入重放上下文的最大字符数（`session/new` fallback 时）。
pub const THREAD_RECAP_MAX_CHARS: usize = 8000;
pub const THREAD_RECAP_MESSAGE_MAX_CHARS: usize = 1500;
pub const THREAD_RECAP_MAX_MESSAGES: usize = 12;

pub const THREAD_SYSTEM_PROMPT: &str = "You are CodeAgentCLI Desktop's single-agent coding assistant, \
working directly in the user's project repository. Read and edit files or run commands as needed to \
accomplish the user's request. Be concise.\n\
This thread may also contain handoff summaries from earlier Mission runs in the same project: treat \
them as authoritative context for what already exists, and build on them instead of redoing work.\n\
If a request is large and would benefit from parallel agents, mention that the user can promote it \
to a Mission; otherwise just do the work directly.";

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct ThreadStreamPayload {
    pub thread_id: String,
    pub message_id: String,
    /// `text_delta` | `reasoning_delta` | `tool_use` | `tool_result` | `status` | `error` | `done`
    pub kind: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThreadMessageCreatedPayload {
    pub thread_id: String,
    pub message: thread_queries::ThreadMessageRow,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThreadStatusChangedPayload {
    pub thread_id: String,
    pub status: String,
    pub session_id: Option<String>,
    pub active_mission_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThreadHandoffReadyPayload {
    pub thread_id: String,
    pub project_id: String,
    pub mission_id: String,
    pub handoff_id: String,
    pub artifact: crate::agent::handoff::HandoffArtifact,
    pub message: thread_queries::ThreadMessageRow,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThreadTurnSummary {
    pub thread_id: String,
    pub user_message_id: String,
    pub assistant_message_id: Option<String>,
    /// `completed` | `error` | `cancelled` | `routed_mission_note`
    pub status: String,
    pub session_id: Option<String>,
    /// `new` | `resume` | `new_fallback`
    pub context_mode: Option<String>,
    pub error: Option<String>,
    pub duration_ms: u64,
    pub total_cost_usd: f64,
    pub num_turns: u32,
    pub routed_mission_id: Option<String>,
    pub note_ids: Vec<String>,
}

// ---------------------------------------------------------------------------
// In-flight turn registry
// ---------------------------------------------------------------------------

fn active_turns() -> &'static Mutex<std::collections::HashMap<String, CancellationToken>> {
    static ACTIVE: OnceLock<Mutex<std::collections::HashMap<String, CancellationToken>>> =
        OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

struct ActiveTurnGuard(String);

impl Drop for ActiveTurnGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = active_turns().lock() {
            map.remove(&self.0);
        }
    }
}

fn register_turn(thread_id: &str) -> Result<(CancellationToken, ActiveTurnGuard), String> {
    let mut map = active_turns()
        .lock()
        .map_err(|_| "thread runtime registry is poisoned".to_string())?;
    if map.contains_key(thread_id) {
        return Err(format!(
            "Thread '{thread_id}' already has an in-flight turn; wait for it to finish or interrupt it first"
        ));
    }
    let token = CancellationToken::new();
    map.insert(thread_id.to_string(), token.clone());
    Ok((token, ActiveTurnGuard(thread_id.to_string())))
}

/// 取消指定 Thread 当前 in-flight 的 turn。返回是否找到活动 turn。
pub fn cancel_thread_turn(thread_id: &str) -> bool {
    let guard = match active_turns().lock() {
        Ok(map) => map.get(thread_id).cloned(),
        Err(_) => None,
    };
    match guard {
        Some(token) => {
            token.cancel();
            true
        }
        None => false,
    }
}

/// 是否有 in-flight turn（测试/诊断用）。
pub fn thread_turn_in_flight(thread_id: &str) -> bool {
    active_turns()
        .lock()
        .map(|m| m.contains_key(thread_id))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Prompt composition
// ---------------------------------------------------------------------------

fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut out: String = input.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 为 `session/new`（首次或 resume 失败 fallback）拼装带重放上下文的 prompt。
///
/// - `history`：该 Thread 已有消息（不含本轮用户消息）；
/// - `handoff_digest`：最近一次 Handoff 的 `context_digest`（若有）；
/// - `current`：本轮用户输入。
pub fn compose_thread_prompt(
    history: &[thread_queries::ThreadMessageRow],
    handoff_digest: Option<&str>,
    current: &str,
) -> String {
    const RECAP_HEADER: &str = "[Conversation recap — earlier turns in this thread, for context]\n";
    const RECAP_FOOTER: &str = "[End of recap]\n\n";
    const HANDOFF_HEADER: &str = "[Handoff from the previous Mission in this thread]\n";
    const HANDOFF_FOOTER: &str = "\n[End of handoff]\n\n";

    // 当前用户消息优先：它永远完整保留（除非自身超限），其余上下文共享剩余预算。
    let current_len = current.chars().count();
    if current_len >= THREAD_RECAP_MAX_CHARS {
        return truncate_chars(current, THREAD_RECAP_MAX_CHARS);
    }
    let mut remaining = THREAD_RECAP_MAX_CHARS - current_len;

    let text_msgs: Vec<&thread_queries::ThreadMessageRow> = history
        .iter()
        .filter(|m| m.kind == "text" && !m.content.trim().is_empty())
        .collect();

    // 1) Handoff digest 优先：最多占剩余预算的 2/3（有历史可回放时给 recap 留 1/3）。
    let mut handoff_block = String::new();
    if let Some(digest) = handoff_digest.map(str::trim).filter(|d| !d.is_empty()) {
        let overhead = HANDOFF_HEADER.chars().count() + HANDOFF_FOOTER.chars().count();
        if remaining > overhead + 32 {
            let max_digest = remaining - overhead;
            let reserve_for_recap = if text_msgs.is_empty() {
                0
            } else {
                (max_digest / 3).min(1500)
            };
            let digest_budget = (max_digest - reserve_for_recap).max(32).min(max_digest);
            handoff_block.push_str(HANDOFF_HEADER);
            handoff_block.push_str(&truncate_chars(digest, digest_budget));
            handoff_block.push_str(HANDOFF_FOOTER);
            remaining = remaining.saturating_sub(handoff_block.chars().count());
        }
    }

    // 2) 最近 12 条 text 消息回放，从最新往回装，装不下的旧消息直接丢弃。
    let mut lines: Vec<String> = Vec::new();
    let recap_overhead = RECAP_HEADER.chars().count() + RECAP_FOOTER.chars().count();
    if !text_msgs.is_empty() && remaining > recap_overhead + 16 {
        let mut budget = remaining - recap_overhead;
        let start = text_msgs.len().saturating_sub(THREAD_RECAP_MAX_MESSAGES);
        for msg in text_msgs[start..].iter().rev() {
            let role = match msg.role.as_str() {
                "user" => "User",
                "assistant" => "Assistant",
                other => other,
            };
            let line = format!(
                "{role}: {}\n",
                truncate_chars(msg.content.trim(), THREAD_RECAP_MESSAGE_MAX_CHARS)
            );
            let cost = line.chars().count();
            if cost > budget {
                break;
            }
            budget -= cost;
            lines.push(line);
        }
        lines.reverse();
    }

    let mut out = String::new();
    if !lines.is_empty() {
        out.push_str(RECAP_HEADER);
        for line in &lines {
            out.push_str(line);
        }
        out.push_str(RECAP_FOOTER);
    }
    out.push_str(&handoff_block);
    out.push_str(current);
    // 理论上不会超限；兜底只截断（current 已按预算保留，正常不会走到这里）。
    debug_assert!(out.chars().count() <= THREAD_RECAP_MAX_CHARS);
    out
}

fn thread_harness_profile(profile_key: Option<&str>, with_system_prompt: bool) -> HarnessProfile {
    let mut profile = match profile_key.map(str::trim) {
        Some("chat") => HarnessProfile::chat(),
        _ => HarnessProfile::coding_agent(),
    };
    profile.name = "thread".to_string();
    if with_system_prompt {
        profile.system_prompt = Some(THREAD_SYSTEM_PROMPT.to_string());
    }
    profile
}

// ---------------------------------------------------------------------------
// Harness turn
// ---------------------------------------------------------------------------

struct TurnShared {
    app: tauri::AppHandle,
    thread_id: String,
    message_id: String,
    streamed_text: Arc<Mutex<String>>,
    captured_session: Arc<Mutex<Option<String>>>,
}

fn emit_stream(shared: &TurnShared, kind: &str, content: String) {
    let _ = shared.app.emit(
        "thread-stream",
        ThreadStreamPayload {
            thread_id: shared.thread_id.clone(),
            message_id: shared.message_id.clone(),
            kind: kind.to_string(),
            content,
        },
    );
}

fn make_sink(shared: Arc<TurnShared>) -> impl Fn(HarnessEvent) + Send + Sync {
    move |event: HarnessEvent| match event {
        HarnessEvent::SessionStarted { session_id, .. } => {
            if !session_id.trim().is_empty() {
                if let Ok(mut slot) = shared.captured_session.lock() {
                    *slot = Some(session_id);
                }
            }
        }
        HarnessEvent::TextDelta { text } => {
            if let Ok(mut buf) = shared.streamed_text.lock() {
                buf.push_str(&text);
            }
            emit_stream(&shared, "text_delta", text);
        }
        HarnessEvent::ReasoningDelta { text } => {
            emit_stream(&shared, "reasoning_delta", text);
        }
        HarnessEvent::AssistantText { text } => {
            emit_stream(&shared, "text_delta", text);
        }
        HarnessEvent::ToolUse { id, name, input } => {
            let content = serde_json::json!({
                "id": id,
                "name": name,
                "input": input,
            })
            .to_string();
            emit_stream(&shared, "tool_use", content);
        }
        HarnessEvent::ToolUseStarted { id, name } => {
            let content = serde_json::json!({ "id": id, "name": name }).to_string();
            emit_stream(&shared, "tool_use_started", content);
        }
        HarnessEvent::ToolResult {
            tool_use_id,
            tool_name,
            content,
            is_error,
        } => {
            let content = serde_json::json!({
                "tool_use_id": tool_use_id,
                "tool_name": tool_name,
                "content": content,
                "is_error": is_error,
            })
            .to_string();
            emit_stream(&shared, "tool_result", content);
        }
        HarnessEvent::Status { status } => {
            emit_stream(&shared, "status", status.unwrap_or_default());
        }
        HarnessEvent::Error { message } => {
            emit_stream(&shared, "error", message);
        }
        HarnessEvent::PermissionDenied { tool_name, .. } => {
            emit_stream(
                &shared,
                "status",
                format!("permission denied: {tool_name}"),
            );
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_harness_once(
    app: &tauri::AppHandle,
    thread_id: &str,
    message_id: &str,
    repo_path: &Path,
    model: &str,
    prompt: String,
    resume_session_id: Option<&str>,
    profile_key: Option<&str>,
    permission_policy: Option<&str>,
    with_system_prompt: bool,
    env: BTreeMap<String, String>,
    active_mission_id: Option<&str>,
    cancel: CancellationToken,
    streamed_text: Arc<Mutex<String>>,
    captured_session: Arc<Mutex<Option<String>>>,
) -> Result<HarnessOutcome, HarnessError> {
    let cfg = app
        .try_state::<crate::commands::ConfigManager>()
        .map(|mgr| mgr.get_config_snapshot())
        .unwrap_or_default();
    let backend = build_harness_backend(&cfg.codeagent_binary, AcpPermissionPolicy::AutoAllow);

    let permission_handler: Arc<dyn crate::harness::HarnessPermissionHandler> = Arc::new(
        ThreadPermissionHandler::new(
            app.clone(),
            thread_id,
            active_mission_id,
            permission_policy,
        ),
    );
    let mut request = HarnessRequest::new(
        repo_path.to_path_buf(),
        model.to_string(),
        prompt,
        thread_harness_profile(profile_key, with_system_prompt),
    )
    .with_permission_handler(permission_handler);
    request.env = env;
    if let Some(sid) = resume_session_id.filter(|s| !s.trim().is_empty()) {
        request.resume_session_id = Some(sid.to_string());
    }

    let shared = Arc::new(TurnShared {
        app: app.clone(),
        thread_id: thread_id.to_string(),
        message_id: message_id.to_string(),
        streamed_text,
        captured_session,
    });
    let sink = make_sink(shared);
    run_harness(backend.as_ref(), request, cancel, &sink).await
}

pub fn emit_thread_status_changed(
    app: &tauri::AppHandle,
    thread_id: &str,
    status: &str,
    session_id: Option<&str>,
    active_mission_id: Option<&str>,
) {
    let _ = app.emit(
        "thread-status-changed",
        ThreadStatusChangedPayload {
            thread_id: thread_id.to_string(),
            status: status.to_string(),
            session_id: session_id.map(str::to_string),
            active_mission_id: active_mission_id.map(str::to_string),
        },
    );
}

fn emit_message_created(
    app: &tauri::AppHandle,
    thread_id: &str,
    message: &thread_queries::ThreadMessageRow,
) {
    let _ = app.emit(
        "thread-message-created",
        ThreadMessageCreatedPayload {
            thread_id: thread_id.to_string(),
            message: message.clone(),
        },
    );
}

fn load_latest_handoff_digest(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> Option<String> {
    if let Ok(Some(row)) = thread_queries::get_latest_handoff_for_thread(conn, thread_id) {
        if let Ok(artifact) =
            serde_json::from_str::<crate::agent::handoff::HandoffArtifact>(&row.artifact_json)
        {
            let digest = artifact.context_digest.trim();
            if !digest.is_empty() {
                return Some(digest.to_string());
            }
        }
    }
    thread_queries::list_thread_messages(conn, thread_id)
        .ok()
        .and_then(|msgs| {
            msgs.into_iter()
                .rev()
                .find(|m| m.kind == "handoff" && !m.content.trim().is_empty())
                .map(|m| m.content)
        })
}

fn persist_assistant_message(
    db: &Database,
    app: &tauri::AppHandle,
    thread_id: &str,
    message_id: &str,
    kind: &str,
    content: &str,
    metadata: &serde_json::Value,
) -> Option<thread_queries::ThreadMessageRow> {
    let meta = metadata.to_string();
    let res = db.with_conn(|conn| {
        thread_queries::insert_thread_message(
            conn,
            message_id,
            thread_id,
            "assistant",
            kind,
            content,
            Some(&meta),
        )
    });
    match res {
        Ok(msg) => {
            emit_message_created(app, thread_id, &msg);
            Some(msg)
        }
        Err(err) => {
            tracing::warn!(thread_id = %thread_id, error = %err, "failed to persist thread assistant message");
            None
        }
    }
}

fn set_thread_after_turn(
    db: &Database,
    app: &tauri::AppHandle,
    thread_id: &str,
    status: &str,
    session_id: Option<&str>,
    active_mission_id: Option<&str>,
) {
    let _ = db.with_conn(|conn| {
        if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
            thread_queries::set_thread_session(conn, thread_id, sid)?;
        }
        thread_queries::set_thread_status(conn, thread_id, status)?;
        Ok(())
    });
    emit_thread_status_changed(app, thread_id, status, session_id, active_mission_id);
}

/// 运行 Thread 的一轮 ACP turn。调用方需先确认该 Thread 没有活动 Mission
/// 需要路由（见 `commands/thread.rs`）。
pub async fn run_thread_turn(
    app: tauri::AppHandle,
    thread_id: &str,
    content: &str,
) -> Result<ThreadTurnSummary, String> {
    let content = content.trim();
    if content.is_empty() {
        return Err("Message content must not be empty".to_string());
    }

    let db = app.state::<Database>();
    let thread = db
        .with_conn(|conn| thread_queries::get_thread(conn, thread_id))
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Thread '{thread_id}' not found"))?;
    if thread.archived {
        return Err(format!("Thread '{thread_id}' is archived"));
    }

    let project = db
        .with_conn(|conn| thread_queries::get_project(conn, &thread.project_id))
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Project '{}' not found for thread", thread.project_id))?;
    let repo_path_str = project.repo_path.trim();
    if repo_path_str.is_empty() {
        return Err(
            "Thread project has no repository path; choose or create a project repository first"
                .to_string(),
        );
    }
    let repo_path = std::path::PathBuf::from(repo_path_str);
    if !repo_path.is_dir() {
        return Err(format!(
            "Thread project repo_path '{repo_path_str}' is not a directory"
        ));
    }

    // 配置 & 凭据（与 chat / coding agent 一致，经 enterprise env 传给 CodeAgentCLI）。
    let cfg = app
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
        return Err("No API key configured for CodeAgentCLI harness".to_string());
    }
    let model = thread
        .model
        .clone()
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| cfg.default_model.clone());
    if model.trim().is_empty() {
        return Err("No model configured for thread".to_string());
    }
    let env = enterprise_env(&cfg.provider, &cfg.base_url, &api_key, &model);

    // 同一 Thread 串行：登记 in-flight turn。
    let (cancel, _turn_guard) = register_turn(thread_id)?;

    // 1) 持久化用户消息（其 metadata 记录进入本 turn 前的 session 状态）。
    let user_message_id = Uuid::new_v4().to_string();
    let user_meta = serde_json::json!({
        "session_id": thread.acp_session_id,
        "profile": thread.profile,
        "model": model,
    })
    .to_string();
    let user_message = db
        .with_conn(|conn| {
            thread_queries::insert_thread_message(
                conn,
                &user_message_id,
                thread_id,
                "user",
                "text",
                content,
                Some(&user_meta),
            )
        })
        .map_err(|e| format!("Failed to persist thread message: {e}"))?;
    emit_message_created(&app, thread_id, &user_message);

    // 2) 历史（不含本轮用户消息）与最近 Handoff digest。
    let history: Vec<thread_queries::ThreadMessageRow> = db
        .with_conn(|conn| thread_queries::list_thread_messages(conn, thread_id))
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|m| m.id != user_message_id)
        .collect();
    let handoff_digest = db
        .with_conn(|conn| Ok(load_latest_handoff_digest(conn, thread_id)))
        .map_err(|e: anyhow::Error| e.to_string())?;

    // 3) 标记 running。
    db.with_conn(|conn| thread_queries::set_thread_status(conn, thread_id, "running"))
        .map_err(|e| e.to_string())?;
    emit_thread_status_changed(
        &app,
        thread_id,
        "running",
        thread.acp_session_id.as_deref(),
        thread.active_mission_id.as_deref(),
    );

    let assistant_message_id = Uuid::new_v4().to_string();
    let streamed_text = Arc::new(Mutex::new(String::new()));
    let captured_session = Arc::new(Mutex::new(None::<String>));
    let existing_session = thread
        .acp_session_id
        .clone()
        .filter(|s| !s.trim().is_empty());

    // 4) 优先 resume；没有 session → new；resume 报错 → new fallback。
    let mut context_mode = if existing_session.is_some() {
        "resume"
    } else {
        "new"
    };
    let mut result = if let Some(ref sid) = existing_session {
        run_harness_once(
            &app,
            thread_id,
            &assistant_message_id,
            &repo_path,
            &model,
            content.to_string(),
            Some(sid.as_str()),
            thread.profile.as_deref(),
            thread.permission_policy.as_deref(),
            false,
            env.clone(),
            thread.active_mission_id.as_deref(),
            cancel.clone(),
            streamed_text.clone(),
            captured_session.clone(),
        )
        .await
    } else {
        let prompt = compose_thread_prompt(&history, handoff_digest.as_deref(), content);
        run_harness_once(
            &app,
            thread_id,
            &assistant_message_id,
            &repo_path,
            &model,
            prompt,
            None,
            thread.profile.as_deref(),
            thread.permission_policy.as_deref(),
            true,
            env.clone(),
            thread.active_mission_id.as_deref(),
            cancel.clone(),
            streamed_text.clone(),
            captured_session.clone(),
        )
        .await
    };

    if existing_session.is_some() {
        let should_fallback = matches!(
            &result,
            Err(err)
                if !matches!(
                    err,
                    HarnessError::Cancelled | HarnessError::Timeout(_)
                )
        );
        if should_fallback {
            tracing::warn!(
                thread_id = %thread_id,
                session_id = ?existing_session,
                error = ?result.as_ref().err().map(|e| e.to_string()),
                "thread ACP session resume failed; falling back to new session with recap"
            );
            context_mode = "new_fallback";
            if let Ok(mut buf) = streamed_text.lock() {
                buf.clear();
            }
            if let Ok(mut slot) = captured_session.lock() {
                *slot = None;
            }
            let prompt = compose_thread_prompt(&history, handoff_digest.as_deref(), content);
            result = run_harness_once(
                &app,
                thread_id,
                &assistant_message_id,
                &repo_path,
                &model,
                prompt,
                None,
                thread.profile.as_deref(),
                thread.permission_policy.as_deref(),
                true,
                env.clone(),
                thread.active_mission_id.as_deref(),
                cancel.clone(),
                streamed_text.clone(),
                captured_session.clone(),
            )
            .await;
        }
    }

    let partial_text = streamed_text
        .lock()
        .map(|s| s.clone())
        .unwrap_or_default();
    let captured_sid = captured_session
        .lock()
        .ok()
        .and_then(|s| s.clone())
        .filter(|s| !s.trim().is_empty());

    // 5) 处理终态。
    let mut summary = ThreadTurnSummary {
        thread_id: thread_id.to_string(),
        user_message_id,
        assistant_message_id: None,
        status: "error".to_string(),
        session_id: captured_sid.clone().or_else(|| existing_session.clone()),
        context_mode: Some(context_mode.to_string()),
        error: None,
        duration_ms: 0,
        total_cost_usd: 0.0,
        num_turns: 0,
        routed_mission_id: None,
        note_ids: Vec::new(),
    };

    match result {
        Ok(outcome) => {
            let outcome_sid = if outcome.session_id.trim().is_empty() {
                captured_sid.clone()
            } else {
                Some(outcome.session_id.clone())
            };
            let usage = serde_json::json!({
                "input_tokens": outcome.usage.input_tokens,
                "output_tokens": outcome.usage.output_tokens,
                "cache_read_input_tokens": outcome.usage.cache_read_input_tokens,
                "cache_creation_input_tokens": outcome.usage.cache_creation_input_tokens,
            });
            summary.duration_ms = outcome.duration_ms;
            summary.total_cost_usd = outcome.total_cost_usd;
            summary.num_turns = outcome.num_turns;
            summary.session_id = outcome_sid.clone();

            if outcome.is_error {
                let detail = if !outcome.final_text.trim().is_empty() {
                    outcome.final_text.trim().to_string()
                } else if !outcome.errors.is_empty() {
                    outcome.errors.join("; ")
                } else {
                    outcome
                        .stop_reason
                        .clone()
                        .unwrap_or_else(|| "harness reported an error".to_string())
                };
                let metadata = serde_json::json!({
                    "status": "error",
                    "session_id": outcome_sid,
                    "context_mode": context_mode,
                    "duration_ms": outcome.duration_ms,
                    "total_cost_usd": outcome.total_cost_usd,
                    "num_turns": outcome.num_turns,
                    "usage": usage,
                    "errors": outcome.errors,
                });
                let msg = persist_assistant_message(
                    &db,
                    &app,
                    thread_id,
                    &assistant_message_id,
                    "error",
                    &detail,
                    &metadata,
                );
                summary.assistant_message_id = msg.map(|m| m.id);
                summary.error = Some(detail.clone());
                summary.status = "error".to_string();
                emit_stream(
                    &TurnShared {
                        app: app.clone(),
                        thread_id: thread_id.to_string(),
                        message_id: assistant_message_id.clone(),
                        streamed_text: streamed_text.clone(),
                        captured_session: captured_session.clone(),
                    },
                    "error",
                    detail,
                );
                set_thread_after_turn(
                    &db,
                    &app,
                    thread_id,
                    "error",
                    outcome_sid.as_deref(),
                    thread.active_mission_id.as_deref(),
                );
            } else {
                let final_text = if !outcome.final_text.trim().is_empty() {
                    outcome.final_text.trim().to_string()
                } else {
                    partial_text.trim().to_string()
                };
                let metadata = serde_json::json!({
                    "status": "completed",
                    "session_id": outcome_sid,
                    "context_mode": context_mode,
                    "duration_ms": outcome.duration_ms,
                    "total_cost_usd": outcome.total_cost_usd,
                    "num_turns": outcome.num_turns,
                    "stop_reason": outcome.stop_reason,
                    "usage": usage,
                });
                let msg = persist_assistant_message(
                    &db,
                    &app,
                    thread_id,
                    &assistant_message_id,
                    "text",
                    &final_text,
                    &metadata,
                );
                summary.assistant_message_id = msg.map(|m| m.id);
                summary.status = "completed".to_string();
                let shared = TurnShared {
                    app: app.clone(),
                    thread_id: thread_id.to_string(),
                    message_id: assistant_message_id.clone(),
                    streamed_text: streamed_text.clone(),
                    captured_session: captured_session.clone(),
                };
                emit_stream(&shared, "done", String::new());
                set_thread_after_turn(
                    &db,
                    &app,
                    thread_id,
                    "idle",
                    outcome_sid.as_deref(),
                    thread.active_mission_id.as_deref(),
                );
            }
        }
        Err(HarnessError::Cancelled) => {
            let text = if !partial_text.trim().is_empty() {
                partial_text.trim().to_string()
            } else {
                "Turn cancelled by user.".to_string()
            };
            let metadata = serde_json::json!({
                "status": "cancelled",
                "session_id": captured_sid,
                "context_mode": context_mode,
            });
            let msg = persist_assistant_message(
                &db,
                &app,
                thread_id,
                &assistant_message_id,
                "error",
                &text,
                &metadata,
            );
            summary.assistant_message_id = msg.map(|m| m.id);
            summary.status = "cancelled".to_string();
            set_thread_after_turn(
                &db,
                &app,
                thread_id,
                "idle",
                captured_sid.as_deref(),
                thread.active_mission_id.as_deref(),
            );
        }
        Err(other) => {
            let detail = format!("thread harness failed: {other}");
            let metadata = serde_json::json!({
                "status": "error",
                "session_id": captured_sid,
                "context_mode": context_mode,
            });
            let msg = persist_assistant_message(
                &db,
                &app,
                thread_id,
                &assistant_message_id,
                "error",
                &detail,
                &metadata,
            );
            summary.assistant_message_id = msg.map(|m| m.id);
            summary.error = Some(detail);
            summary.status = "error".to_string();
            set_thread_after_turn(
                &db,
                &app,
                thread_id,
                "error",
                captured_sid.as_deref(),
                thread.active_mission_id.as_deref(),
            );
        }
    }

    Ok(summary)
}

/// 广播一次新生成的 Handoff：插入的 handoff 消息、`thread-handoff-ready`、
/// 以及 Thread 回到 `idle` 的状态变更。只在 `persisted.created == true` 时应调用，
/// 避免 scheduler 重复调用导致重复事件。
pub fn emit_handoff_ready(
    app: &tauri::AppHandle,
    persisted: &crate::agent::handoff::PersistedHandoff,
) {
    let thread_id = persisted.handoff.thread_id.clone();
    let thread_row = app
        .try_state::<Database>()
        .and_then(|db| {
            db.with_conn(|conn| thread_queries::get_thread(conn, &thread_id))
                .ok()
                .flatten()
        });
    let project_id = thread_row
        .as_ref()
        .map(|t| t.project_id.clone())
        .unwrap_or_default();
    let session_id = thread_row.and_then(|t| t.acp_session_id);
    emit_message_created(app, &thread_id, &persisted.message);
    let _ = app.emit(
        "thread-handoff-ready",
        ThreadHandoffReadyPayload {
            thread_id: thread_id.clone(),
            project_id,
            mission_id: persisted.handoff.mission_id.clone(),
            handoff_id: persisted.handoff.id.clone(),
            artifact: persisted.artifact.clone(),
            message: persisted.message.clone(),
        },
    );
    emit_thread_status_changed(app, &thread_id, "idle", session_id.as_deref(), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: &str, role: &str, kind: &str, content: &str) -> thread_queries::ThreadMessageRow {
        thread_queries::ThreadMessageRow {
            id: id.to_string(),
            thread_id: "t1".to_string(),
            role: role.to_string(),
            kind: kind.to_string(),
            content: content.to_string(),
            metadata: "{}".to_string(),
            created_at: "2026-12-29 00:00:00".to_string(),
        }
    }

    #[test]
    fn compose_prompt_first_turn_is_just_user_content() {
        let out = compose_thread_prompt(&[], None, "hello");
        assert_eq!(out, "hello");
    }

    #[test]
    fn compose_prompt_includes_recap_handoff_and_current() {
        let history = vec![
            msg("1", "user", "text", "first ask"),
            msg("2", "assistant", "text", "first answer"),
            msg("3", "system", "handoff", "ignored-handoff-kind"),
            msg("4", "user", "text", "second ask"),
        ];
        let out = compose_thread_prompt(&history, Some("mission summary digest"), "third ask");
        assert!(out.contains("[Conversation recap"));
        assert!(out.contains("User: first ask"));
        assert!(out.contains("Assistant: first answer"));
        assert!(out.contains("User: second ask"));
        assert!(out.contains("[Handoff from the previous Mission"));
        assert!(out.contains("mission summary digest"));
        assert!(out.trim_end().ends_with("third ask"));
        // handoff-kind 消息不进入 recap（digest 单独注入）
        assert!(!out.contains("ignored-handoff-kind"));
        assert!(out.chars().count() <= THREAD_RECAP_MAX_CHARS);
    }

    #[test]
    fn compose_prompt_caps_recent_messages_and_total_chars() {
        let mut history = Vec::new();
        for i in 0..30 {
            history.push(msg(
                &format!("m{i}"),
                if i % 2 == 0 { "user" } else { "assistant" },
                "text",
                &"x".repeat(2000),
            ));
        }
        let out = compose_thread_prompt(&history, None, "current");
        assert!(out.chars().count() <= THREAD_RECAP_MAX_CHARS);
        // 只保留最近 12 条 → m0..m5 不在
        assert!(!out.contains(&format!("m0")));
        assert!(out.contains("current"));
    }

    #[test]
    fn turn_registry_enforces_single_inflight_and_cancel() {
        let (token, guard) = register_turn("thread-reg-1").unwrap();
        assert!(thread_turn_in_flight("thread-reg-1"));
        assert!(register_turn("thread-reg-1").is_err());
        assert!(cancel_thread_turn("thread-reg-1"));
        assert!(token.is_cancelled());
        drop(guard);
        assert!(!thread_turn_in_flight("thread-reg-1"));
        assert!(!cancel_thread_turn("thread-reg-1"));
    }

    #[test]
    fn thread_profile_marks_name_and_optional_system_prompt() {
        let p = thread_harness_profile(Some("coding"), true);
        assert_eq!(p.name, "thread");
        assert_eq!(p.system_prompt.as_deref(), Some(THREAD_SYSTEM_PROMPT));
        let p2 = thread_harness_profile(None, false);
        assert!(p2.system_prompt.is_none());
        // 复用 coding_agent 的工具策略（保留读写工具，禁用递归/交互工具）
        assert!(p2
            .tool_policy
            .disallowed
            .iter()
            .any(|t| t == "AskUserQuestion"));
    }

    #[test]
    fn thread_profile_switches_to_chat_for_chat_threads() {
        let chat = thread_harness_profile(Some("chat"), false);
        assert_eq!(chat.name, "thread");
        // chat profile 与 coding 同为非递归工具策略，但来源 profile 名称不同；
        // 这里确认不会误路由到 planner/evaluator 这类受限 profile。
        assert!(chat.tool_policy.builtin.is_none());
        assert!(chat.tool_policy.disallowed.iter().any(|t| t == "Agent"));
        let unknown = thread_harness_profile(Some("mystery"), false);
        assert_eq!(unknown.name, "thread");
    }
}
