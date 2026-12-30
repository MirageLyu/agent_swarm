//! FM-15 v2.2 P4-S5: Follow-up Chat Agent (FR-15)。
//!
//! 设计要点：
//! - **不开 worktree**：直接在 mission.repo_path 的 main 分支上工作。
//! - **会话持久化**：所有用户/Agent 消息写入 `mission_chats` 表，刷新或切 view 都不丢。
//! - **小改动直接做**：≤ 3 文件 / ≤ 30 行 / 无新模块 → Agent 直接编辑并 `task_complete`。
//!   完成后由 `commit_main_workdir` 提交并做硬阈值校验，越界则视为失败并提示用户走 propose。
//! - **大改动走 propose**：Agent 调用 `propose_followup_mission` 工具；本模块发出
//!   `followup-proposed` 事件后立即返回，等待用户在前端确认。确认 → 走 `plan_mission` 创建
//!   子 mission；拒绝 → 前端可再次 `chat_send_message` 并设置 `force_direct=true` 强制直接执行。
//! - **流式输出**：通过 `chat-stream` 事件给前端，与 Coding Agent 的 `agent-stream` 不冲突。
//!
//! 依赖：复用 `tools::ToolExecutor` + `tools::chat_agent_tools()`。

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{Emitter, Manager};
use tokio::time::{timeout, Duration};
use uuid::Uuid;

use crate::db::{queries, Database};
use crate::git::WorktreeManager;
use crate::harness::{
    build_harness_backend, run_harness, AcpPermissionPolicy, CustomTool, CustomToolHandler,
    CustomToolResult, HarnessError, HarnessEvent, HarnessProfile,
    HarnessRequest,
};
use crate::llm::LlmProvider;
use crate::tools::{chat_agent_tools, PROPOSE_FOLLOWUP_TOOL, TASK_COMPLETE_TOOL};

/// FR-15.5 硬阈值。LLM 自由发挥 → 实际 commit diff 行数超过 30 即拒绝并要求走 propose。
pub const CHAT_LINES_HARD_LIMIT: usize = 30;
pub const CHAT_FILES_HARD_LIMIT: usize = 3;
pub const CHAT_DEFAULT_TIMEOUT_SECS: u64 = 300;
pub const CHAT_DEFAULT_MAX_STEPS: u32 = 20;

#[derive(Debug, Clone, serde::Serialize)]
pub struct ChatStreamPayload {
    pub mission_id: String,
    pub message_id: String,
    pub kind: String,
    pub content: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct FollowupProposedPayload {
    pub mission_id: String,
    pub chat_message_id: String,
    pub title: String,
    pub rationale: String,
    pub estimated_tasks: u32,
    pub request_summary: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ChatTurnSummary {
    pub mission_id: String,
    pub user_message_id: String,
    pub assistant_message_id: String,
    pub status: String,
    pub commit_hash: Option<String>,
    pub files_changed: Option<usize>,
    pub lines_changed: Option<usize>,
    pub error: Option<String>,
    pub proposed_followup: Option<FollowupProposedPayload>,
}

pub struct ChatAgent {
    model: String,
    repo_path: PathBuf,
    main_branch: String,
    app_handle: tauri::AppHandle,
}

/// MCP bridge handler exposing the chat control tools (`propose_followup_mission`
/// / `task_complete`) to CodeAgentCLI. File edits themselves use CodeAgentCLI's
/// built-in tools; the control tools set flags consumed after the harness run.
struct ChatMcpHandler {
    mission_id: String,
    assistant_msg_id: String,
    force_direct: bool,
    proposal: std::sync::Mutex<Option<FollowupProposedPayload>>,
    completion: std::sync::Mutex<Option<String>>,
}

impl ChatMcpHandler {
    fn new(
        mission_id: &str,
        assistant_msg_id: &str,
        force_direct: bool,
    ) -> Self {
        Self {
            mission_id: mission_id.to_string(),
            assistant_msg_id: assistant_msg_id.to_string(),
            force_direct,
            proposal: std::sync::Mutex::new(None),
            completion: std::sync::Mutex::new(None),
        }
    }

    fn take_proposal(&self) -> Option<FollowupProposedPayload> {
        self.proposal.lock().ok().and_then(|mut slot| slot.take())
    }

    fn take_completion(&self) -> Option<String> {
        self.completion.lock().ok().and_then(|mut slot| slot.take())
    }
}

impl std::fmt::Debug for ChatMcpHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatMcpHandler")
            .field("mission_id", &self.mission_id)
            .field("force_direct", &self.force_direct)
            .finish()
    }
}

#[async_trait]
impl CustomToolHandler for ChatMcpHandler {
    fn tools(&self) -> Vec<CustomTool> {
        chat_agent_tools()
            .into_iter()
            .filter(|tool| {
                tool.name == PROPOSE_FOLLOWUP_TOOL || tool.name == TASK_COMPLETE_TOOL
            })
            .map(|tool| CustomTool::new(tool.name, tool.description, tool.input_schema))
            .collect()
    }

    async fn call_tool(&self, name: &str, input: serde_json::Value) -> CustomToolResult {
        if name == PROPOSE_FOLLOWUP_TOOL {
            if self.force_direct {
                return CustomToolResult::err(
                    "[System] Escalation rejected by user — call agent_swarm_task_complete \
                     or continue editing instead of agent_swarm_propose_followup_mission.",
                );
            }
            let payload = FollowupProposedPayload {
                mission_id: self.mission_id.clone(),
                chat_message_id: self.assistant_msg_id.clone(),
                title: input
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                rationale: input
                    .get("rationale")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                estimated_tasks: input
                    .get("estimated_tasks")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32,
                request_summary: input
                    .get("request_summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            };
            if let Ok(mut slot) = self.proposal.lock() {
                *slot = Some(payload);
            }
            return CustomToolResult::ok(
                "Proposal recorded. Stop calling tools now; the user will be asked to confirm.",
            );
        }
        if name == TASK_COMPLETE_TOOL {
            let summary = input
                .get("summary")
                .and_then(|v| v.as_str())
                .unwrap_or("(no summary)")
                .to_string();
            if let Ok(mut slot) = self.completion.lock() {
                *slot = Some(summary);
            }
            return CustomToolResult::ok(
                "Task marked complete. Stop calling tools now; the working directory will be \
                 committed.",
            );
        }
        CustomToolResult::err(format!("unknown chat control tool: {name}"))
    }
}

fn format_history_transcript(history: &[queries::MissionChatRow]) -> String {
    let mut out = String::from("Conversation so far (most recent message last):\n\n");
    for row in history {
        let role = match row.role.as_str() {
            "assistant" => "Assistant",
            "system" => "System",
            _ => "User",
        };
        out.push_str(&format!("[{role}]\n{}\n\n", row.content));
    }
    out.push_str("Continue the conversation as the Follow-up Chat Agent.");
    out
}

fn chat_harness_profile(system_prompt: String) -> HarnessProfile {
    let mut profile = HarnessProfile::chat();
    profile.system_prompt = Some(system_prompt);
    profile.no_session_persistence = Some(true);
    profile.permission_mode = Some("bypassPermissions".to_string());
    profile
}

impl ChatAgent {
    pub fn new(
        _provider: Arc<dyn LlmProvider>,
        model: String,
        repo_path: PathBuf,
        main_branch: String,
        app_handle: tauri::AppHandle,
    ) -> Self {
        Self {
            model,
            repo_path,
            main_branch,
            app_handle,
        }
    }

    /// 处理一条用户消息，运行一轮 chat-agent loop。
    ///
    /// `force_direct = true` 时即使大改动也强制直接做（用户拒绝了升级提议）。
    pub async fn handle_user_message(
        &self,
        mission_id: &str,
        user_content: &str,
        force_direct: bool,
    ) -> Result<ChatTurnSummary> {
        let db = self.app_handle.state::<Database>();

        // 1. 持久化用户消息
        let user_msg_id = Uuid::new_v4().to_string();
        db.with_conn(|c| {
            queries::insert_mission_chat(
                c,
                &user_msg_id,
                mission_id,
                "user",
                user_content,
                None,
                None,
                None,
            )
        })
        .context("insert user mission_chat")?;

        // 2. 生成 system prompt
        let system_prompt = self.build_system_prompt(mission_id, force_direct)?;

        // 3. 加载历史 chats 转成 LLM messages
        let history: Vec<queries::MissionChatRow> = db
            .with_conn(|c| queries::list_mission_chats(c, mission_id))
            .context("list mission chats")?;

        // 4. 跑 agent loop（带超时）
        let outer_dur = Duration::from_secs(CHAT_DEFAULT_TIMEOUT_SECS);
        let assistant_msg_id = Uuid::new_v4().to_string();

        let result = timeout(
            outer_dur,
            self.run_loop(
                mission_id,
                &assistant_msg_id,
                system_prompt,
                &history,
                force_direct,
            ),
        )
        .await;

        match result {
            Ok(Ok(turn)) => Ok(ChatTurnSummary {
                mission_id: mission_id.to_string(),
                user_message_id: user_msg_id,
                assistant_message_id: assistant_msg_id,
                ..turn
            }),
            Ok(Err(err)) => {
                let err_str = format!("{err:#}");
                let _ = db.with_conn(|c| {
                    queries::insert_mission_chat(
                        c,
                        &assistant_msg_id,
                        mission_id,
                        "system",
                        &format!("[error] {err_str}"),
                        None,
                        None,
                        None,
                    )
                });
                Ok(ChatTurnSummary {
                    mission_id: mission_id.to_string(),
                    user_message_id: user_msg_id,
                    assistant_message_id: assistant_msg_id,
                    status: "failed".into(),
                    commit_hash: None,
                    files_changed: None,
                    lines_changed: None,
                    error: Some(err_str),
                    proposed_followup: None,
                })
            }
            Err(_) => {
                let _ = db.with_conn(|c| {
                    queries::insert_mission_chat(
                        c,
                        &assistant_msg_id,
                        mission_id,
                        "system",
                        "[timeout] chat agent did not finish in time",
                        None,
                        None,
                        None,
                    )
                });
                Ok(ChatTurnSummary {
                    mission_id: mission_id.to_string(),
                    user_message_id: user_msg_id,
                    assistant_message_id: assistant_msg_id,
                    status: "timeout".into(),
                    commit_hash: None,
                    files_changed: None,
                    lines_changed: None,
                    error: Some(format!("timeout after {}s", CHAT_DEFAULT_TIMEOUT_SECS)),
                    proposed_followup: None,
                })
            }
        }
    }

    fn build_system_prompt(&self, mission_id: &str, force_direct: bool) -> Result<String> {
        let db = self.app_handle.state::<Database>();
        let mission = db
            .with_conn(|c| {
                c.query_row(
                    "SELECT title, description FROM missions WHERE id = ?1",
                    [mission_id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .map_err(anyhow::Error::from)
            })
            .context("load mission")?;

        let artifacts = db
            .with_conn(|c| queries::list_artifacts_for_mission(c, mission_id))
            .unwrap_or_default();

        let task_summaries = db
            .with_conn(|c| {
                let mut stmt = c.prepare(
                    "SELECT title, completion_summary FROM tasks
                     WHERE mission_id = ?1 AND status = 'completed'
                     ORDER BY created_at ASC",
                )?;
                let rows = stmt
                    .query_map([mission_id], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                anyhow::Ok(rows)
            })
            .unwrap_or_default();

        let mut artifacts_md = String::new();
        for a in &artifacts {
            artifacts_md.push_str(&format!(
                "- `{}` ({}): {}\n",
                a.local_name, a.artifact_type, a.summary
            ));
        }
        if artifacts_md.is_empty() {
            artifacts_md.push_str("(no artifacts published)\n");
        }

        let mut tasks_md = String::new();
        for (title, summary) in &task_summaries {
            let s = summary.as_deref().unwrap_or("(no summary)");
            tasks_md.push_str(&format!("- {title}: {s}\n"));
        }
        if tasks_md.is_empty() {
            tasks_md.push_str("(no completed tasks)\n");
        }

        let delivery_context = db
            .with_conn(|c| {
                let Some(row) = queries::get_mission_delivery(c, mission_id)? else {
                    return Ok(String::new());
                };
                let snapshot = serde_json::from_str::<
                    crate::agent::delivery::MissionDeliverySnapshot,
                >(&row.snapshot_json)
                .map_err(|e| anyhow!("invalid delivery snapshot json: {e}"))?;
                Ok(crate::agent::delivery::render_delivery_for_prompt(
                    &snapshot, 4_000,
                ))
            })
            .unwrap_or_else(|err| {
                tracing::warn!(
                    mission_id = %mission_id,
                    error = %err,
                    "failed to load delivery context for follow-up chat"
                );
                String::new()
            });

        let mut delivery_md = String::new();
        if !delivery_context.trim().is_empty() {
            delivery_md.push_str("## Delivery Snapshot\n");
            delivery_md.push_str(delivery_context.trim());
            delivery_md.push('\n');
        }

        let task_complete_tool = "agent_swarm_task_complete";
        let propose_tool = "agent_swarm_propose_followup_mission";

        let escalation_block = if force_direct {
            format!(
                "\n\n## IMPORTANT — Escalation Override\n\
                 The user has explicitly REJECTED any escalation. You MUST attempt the change \
                 directly using the file tools. Do NOT call `{propose_tool}` again.\n\
                 If the change is genuinely too large, do as much as you safely can and \
                 clearly state in the `summary` field of `{task_complete_tool}` what was deferred."
            )
        } else {
            format!(
                "\n\n## Escalation Policy (FR-15.4)\n\
                 Estimate the scope BEFORE editing:\n\
                 - If your edit will touch ≤ {files_limit} files AND ≤ {lines_limit} lines AND \
                   creates no new module / dependency → make the edit directly with file tools, \
                   then call `{task_complete_tool}`.\n\
                 - Otherwise call `{propose_tool}` (the user will see a confirm dialog).\n\
                 Hard guardrail: if the actual commit exceeds these limits the system will \
                 reject your changes and the user will be asked to escalate.",
                files_limit = CHAT_FILES_HARD_LIMIT,
                lines_limit = CHAT_LINES_HARD_LIMIT,
            )
        };

        let tools_md = format!(
            "- Built-in CodeAgentCLI tools (`Read` / `Write` / `Edit` / `Glob` / `Grep` / `Bash`) for code edits.\n\
             - `{propose_tool}` to escalate large requests.\n\
             - `{task_complete_tool}` to signal you're done; the system will then commit the working \
               directory to `{main}`.\n\
             Do not delegate work to subagents or other orchestration tools.\n",
            main = self.main_branch,
        );

        Ok(format!(
            "You are AgentSwarm's Follow-up Chat Agent for mission `{mission_id}`.\n\n\
             Working directory (already on the `{main}` branch — DO NOT switch branches): \
             {workdir}\n\n\
             ## Mission\n**{title}**\n\n{desc}\n\n\
             ## Completed Tasks\n{tasks_md}\n\
             ## Published Artifacts\n{artifacts_md}\n\
             {delivery_md}\
             ## Tools\n\
             {tools_md}\
             {escalation_block}",
            mission_id = mission_id,
            main = self.main_branch,
            workdir = self.repo_path.display(),
            title = mission.0,
            desc = if mission.1.trim().is_empty() { "(no description)".to_string() } else { mission.1 },
            delivery_md = delivery_md,
        ))
    }

    /// Chat harness entry：CodeAgentCLI ACP 负责文件工具与 agent loop，
    /// AgentSwarm 通过本地 MCP bridge 注入 `propose_followup_mission` / `task_complete`。
    async fn run_loop(
        &self,
        mission_id: &str,
        assistant_msg_id: &str,
        system_prompt: String,
        history: &[queries::MissionChatRow],
        force_direct: bool,
    ) -> Result<ChatTurnSummary> {
        let db = self.app_handle.state::<Database>();

        let cfg = self
            .app_handle
            .try_state::<crate::ConfigManager>()
            .map(|mgr| mgr.get_config_snapshot())
            .unwrap_or_default();
        let provider_key = if cfg.api_keys.contains_key(&cfg.provider) {
            cfg.provider.clone()
        } else {
            "default".to_string()
        };
        let api_key = cfg.api_keys.get(&provider_key).cloned().unwrap_or_default();
        if api_key.trim().is_empty() {
            return Err(anyhow!(
                "Chat: no API key configured for CodeAgentCLI harness"
            ));
        }
        let env = crate::harness::enterprise_env(
            &cfg.provider,
            &cfg.base_url,
            &api_key,
            &self.model,
        );
        let backend = build_harness_backend(
            &cfg.codeagent_binary,
            AcpPermissionPolicy::AutoAllow,
        );

        let handler = Arc::new(ChatMcpHandler::new(
            mission_id,
            assistant_msg_id,
            force_direct,
        ));
        let permission_handler = Arc::new(
            crate::agent::approval::HarnessApprovalHandler::for_chat(
                self.app_handle.clone(),
                mission_id,
                assistant_msg_id,
            ),
        );
        let transcript = format_history_transcript(history);
        let mut request = HarnessRequest::new(
            self.repo_path.clone(),
            self.model.clone(),
            transcript,
            chat_harness_profile(system_prompt),
        )
        .with_custom_tools(handler.clone())
        .with_permission_handler(permission_handler);
        request.env = env;

        let app_handle = self.app_handle.clone();
        let mission_owned = mission_id.to_string();
        let msg_owned = assistant_msg_id.to_string();
        let sink = move |event: HarnessEvent| {
            if let HarnessEvent::TextDelta { text } = event {
                let _ = app_handle.emit(
                    "chat-stream",
                    ChatStreamPayload {
                        mission_id: mission_owned.clone(),
                        message_id: msg_owned.clone(),
                        kind: "text_delta:0".into(),
                        content: text,
                    },
                );
            }
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let outcome = run_harness(backend.as_ref(), request, cancel, &sink)
            .await
            .map_err(|err| match err {
                HarnessError::Cancelled => anyhow!("chat harness run was cancelled"),
                other => anyhow!("chat harness failed: {other}"),
            })?;
        if outcome.is_error {
            let detail = if outcome.errors.is_empty() {
                outcome
                    .stop_reason
                    .clone()
                    .unwrap_or_else(|| "harness reported an error".to_string())
            } else {
                outcome.errors.join("; ")
            };
            return Err(anyhow!("chat harness error: {detail}"));
        }
        let assistant_text = outcome.final_text;

        // 1. propose_followup_mission 优先：发出事件并写审批队列
        if let Some(payload) = handler.take_proposal() {
            let combo = format!(
                "{}\n\n[propose_followup_mission] {} — {}",
                assistant_text, payload.title, payload.rationale
            );
            let tool_calls_json = serde_json::to_string(&payload).ok();
            db.with_conn(|c| {
                queries::insert_mission_chat(
                    c,
                    assistant_msg_id,
                    mission_id,
                    "assistant",
                    &combo,
                    tool_calls_json.as_deref(),
                    None,
                    None,
                )
            })
            .ok();
            let _ = self.app_handle.emit("followup-proposed", payload.clone());

            let approval_id = Uuid::new_v4().to_string();
            let payload_json = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
            let title_for_q = format!("Follow-up mission: {}", payload.title);
            let reason_for_q = if payload.rationale.is_empty() {
                format!(
                    "Estimated {} task(s); chat agent suggests escalating.",
                    payload.estimated_tasks
                )
            } else {
                payload.rationale.clone()
            };
            let timeout_secs = self
                .app_handle
                .try_state::<crate::commands::ConfigManager>()
                .map(|c| c.get_config_snapshot().approval_policy.timeout_seconds as i64)
                .unwrap_or(crate::agent::approval::DEFAULT_APPROVAL_TIMEOUT_SECS);
            let context_summary_text = trim_context(&combo, 240);
            let new_req = crate::db::queries::NewApproval {
                id: &approval_id,
                mission_id,
                kind: "escalation",
                agent_id: None,
                planner_session_id: None,
                chat_message_id: Some(assistant_msg_id),
                title: &title_for_q,
                payload: &payload_json,
                reason: &reason_for_q,
                context_summary: context_summary_text.as_str(),
                timeout_seconds: timeout_secs,
            };
            if let Err(e) = db.with_conn(|c| crate::db::queries::insert_approval(c, &new_req)) {
                tracing::warn!(
                    "[chat] failed to mirror followup proposal to approval_requests: {e}"
                );
            } else {
                // Phase 4: 往 origin Thread 追加摘要级 mission_event（审批请求）。
                let event_content = format!(
                    "Escalation proposed: {} ({} estimated task(s)).",
                    payload.title, payload.estimated_tasks
                );
                let event_meta = serde_json::json!({
                    "event": "escalation_proposed",
                    "approval_id": approval_id,
                    "chat_message_id": assistant_msg_id,
                    "title": payload.title,
                })
                .to_string();
                let event_msg = db
                    .with_conn(|c| {
                        crate::db::threads::append_mission_event_for_mission(
                            c,
                            mission_id,
                            "escalation_proposed",
                            &event_content,
                            Some(&event_meta),
                        )
                    })
                    .ok()
                    .flatten();
                if let Some(message) = event_msg {
                    let _ = self.app_handle.emit(
                        "thread-message-created",
                        crate::agent::thread_session::ThreadMessageCreatedPayload {
                            thread_id: message.thread_id.clone(),
                            message,
                        },
                    );
                }
                let _ = self.app_handle.emit(
                    "approval-requested",
                    serde_json::json!({
                        "request_id": approval_id,
                        "mission_id": mission_id,
                        "kind": "escalation",
                        "title": title_for_q,
                    }),
                );
            }

            return Ok(ChatTurnSummary {
                mission_id: mission_id.to_string(),
                user_message_id: String::new(),
                assistant_message_id: assistant_msg_id.to_string(),
                status: "proposed".into(),
                commit_hash: None,
                files_changed: None,
                lines_changed: None,
                error: None,
                proposed_followup: Some(payload),
            });
        }

        // 2. task_complete → 提交 main 工作区并做硬阈值校验
        if let Some(summary) = handler.take_completion() {
            let manager = WorktreeManager::with_main_branch(
                self.repo_path.clone(),
                self.main_branch.clone(),
            );
            let commit_msg = format!("chat: {}", truncate(&summary, 70));
            let outcome_res =
                tokio::task::spawn_blocking(move || manager.commit_main_workdir(&commit_msg))
                    .await
                    .map_err(|e| anyhow!("commit task panicked: {e}"))?;
            let combo = format!("{}\n\n[task_complete] {}", assistant_text, summary);

            match outcome_res {
                Ok(Some(outcome)) => {
                    if outcome.lines_changed > CHAT_LINES_HARD_LIMIT
                        || outcome.files_changed > CHAT_FILES_HARD_LIMIT
                    {
                        let warn = format!(
                            "[guardrail] commit exceeded chat hard limit: \
                             {} files, {} lines (limit {} files / {} lines). \
                             Please re-run with `propose_followup_mission`.",
                            outcome.files_changed,
                            outcome.lines_changed,
                            CHAT_FILES_HARD_LIMIT,
                            CHAT_LINES_HARD_LIMIT
                        );
                        db.with_conn(|c| {
                            queries::insert_mission_chat(
                                c,
                                assistant_msg_id,
                                mission_id,
                                "assistant",
                                &combo,
                                None,
                                None,
                                None,
                            )?;
                            let warn_id = Uuid::new_v4().to_string();
                            queries::insert_mission_chat(
                                c, &warn_id, mission_id, "system", &warn, None, None, None,
                            )
                        })
                        .ok();
                        return Ok(ChatTurnSummary {
                            mission_id: mission_id.to_string(),
                            user_message_id: String::new(),
                            assistant_message_id: assistant_msg_id.to_string(),
                            status: "rejected_oversize".into(),
                            commit_hash: Some(outcome.commit_hash),
                            files_changed: Some(outcome.files_changed),
                            lines_changed: Some(outcome.lines_changed),
                            error: Some(warn),
                            proposed_followup: None,
                        });
                    }

                    let artifact_refs = serde_json::to_string(&outcome.changed_paths).ok();
                    db.with_conn(|c| {
                        queries::insert_mission_chat(
                            c,
                            assistant_msg_id,
                            mission_id,
                            "assistant",
                            &combo,
                            None,
                            artifact_refs.as_deref(),
                            None,
                        )
                    })
                    .ok();
                    return Ok(ChatTurnSummary {
                        mission_id: mission_id.to_string(),
                        user_message_id: String::new(),
                        assistant_message_id: assistant_msg_id.to_string(),
                        status: "committed".into(),
                        commit_hash: Some(outcome.commit_hash),
                        files_changed: Some(outcome.files_changed),
                        lines_changed: Some(outcome.lines_changed),
                        error: None,
                        proposed_followup: None,
                    });
                }
                Ok(None) => {
                    db.with_conn(|c| {
                        queries::insert_mission_chat(
                            c,
                            assistant_msg_id,
                            mission_id,
                            "assistant",
                            &combo,
                            None,
                            None,
                            None,
                        )
                    })
                    .ok();
                    return Ok(ChatTurnSummary {
                        mission_id: mission_id.to_string(),
                        user_message_id: String::new(),
                        assistant_message_id: assistant_msg_id.to_string(),
                        status: "answered".into(),
                        commit_hash: None,
                        files_changed: Some(0),
                        lines_changed: Some(0),
                        error: None,
                        proposed_followup: None,
                    });
                }
                Err(e) => {
                    let err_str = format!("{e:#}");
                    db.with_conn(|c| {
                        queries::insert_mission_chat(
                            c,
                            assistant_msg_id,
                            mission_id,
                            "system",
                            &format!("[commit-failed] {err_str}"),
                            None,
                            None,
                            None,
                        )
                    })
                    .ok();
                    return Ok(ChatTurnSummary {
                        mission_id: mission_id.to_string(),
                        user_message_id: String::new(),
                        assistant_message_id: assistant_msg_id.to_string(),
                        status: "commit_failed".into(),
                        commit_hash: None,
                        files_changed: None,
                        lines_changed: None,
                        error: Some(err_str),
                        proposed_followup: None,
                    });
                }
            }
        }

        // 3. 纯回答 / 未调用控制工具：持久化 assistant 文本后按已回答返回
        db.with_conn(|c| {
            queries::insert_mission_chat(
                c,
                assistant_msg_id,
                mission_id,
                "assistant",
                &assistant_text,
                None,
                None,
                None,
            )
        })
        .ok();
        Ok(ChatTurnSummary {
            mission_id: mission_id.to_string(),
            user_message_id: String::new(),
            assistant_message_id: assistant_msg_id.to_string(),
            status: "answered".into(),
            commit_hash: None,
            files_changed: Some(0),
            lines_changed: Some(0),
            error: None,
            proposed_followup: None,
        })
    }
}

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect::<String>() + "…"
}

/// FM-14: 简易上下文摘要（按字符截断）。供 approval_requests.context_summary 使用。
fn trim_context(s: &str, max: usize) -> String {
    truncate(s, max)
}

#[cfg(test)]
mod harness_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chat_mcp_handler_exposes_only_control_tools() {
        let handler = ChatMcpHandler::new("m-1", "msg-1", false);
        let mut names: Vec<String> = handler.tools().into_iter().map(|t| t.name).collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                PROPOSE_FOLLOWUP_TOOL.to_string(),
                TASK_COMPLETE_TOOL.to_string()
            ]
        );
    }

    #[tokio::test]
    async fn chat_mcp_handler_records_proposal_and_completion() {
        let handler = ChatMcpHandler::new("m-1", "msg-1", false);
        let res = handler
            .call_tool(
                PROPOSE_FOLLOWUP_TOOL,
                json!({
                    "title": "Big change",
                    "rationale": "touches many files",
                    "estimated_tasks": 3,
                    "request_summary": "refactor module"
                }),
            )
            .await;
        assert!(!res.is_error);
        let payload = handler.take_proposal().expect("proposal recorded");
        assert_eq!(payload.mission_id, "m-1");
        assert_eq!(payload.chat_message_id, "msg-1");
        assert_eq!(payload.title, "Big change");
        assert_eq!(payload.estimated_tasks, 3);

        let res = handler
            .call_tool(TASK_COMPLETE_TOOL, json!({"summary": "done"}))
            .await;
        assert!(!res.is_error);
        assert_eq!(handler.take_completion().as_deref(), Some("done"));
    }

    #[tokio::test]
    async fn chat_mcp_handler_rejects_escalation_when_force_direct() {
        let handler = ChatMcpHandler::new("m-1", "msg-1", true);
        let res = handler
            .call_tool(PROPOSE_FOLLOWUP_TOOL, json!({"title": "Nope"}))
            .await;
        assert!(res.is_error);
        assert!(handler.take_proposal().is_none());
    }

    #[test]
    fn chat_harness_profile_uses_bypass_mode_and_system_prompt() {
        let profile = chat_harness_profile("SYS PROMPT".to_string());
        assert_eq!(profile.system_prompt.as_deref(), Some("SYS PROMPT"));
        assert_eq!(profile.permission_mode.as_deref(), Some("bypassPermissions"));
        assert_eq!(profile.no_session_persistence, Some(true));
    }
}
