use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{Emitter, Manager};
use uuid::Uuid;

use crate::agent::scheduler::{MissionStatusChangedPayload, Scheduler};
use crate::agent::{AgentEngine, AgentRegistry};
use crate::commands::ConfigManager;
use crate::db::{queries, Database};
use crate::llm::{AnthropicProvider, LlmProvider, OpenAICompatProvider};

// ---- Request / Response types ----

#[derive(Debug, Deserialize)]
pub struct RunAgentRequest {
    pub task_description: String,
    pub workspace_path: String,
}

#[derive(Debug, Deserialize)]
pub struct StartMissionRequest {
    pub mission_id: String,
    pub repo_path: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct SchedulerStatus {
    pub active_agents: i64,
    pub ready_tasks: i64,
    pub blocked_tasks: i64,
}

#[derive(Debug, Serialize, Clone)]
pub struct MissionAgentInfo {
    pub id: String,
    pub name: String,
    pub task_id: Option<String>,
    pub status: String,
    pub worktree_path: Option<String>,
    pub current_step: u32,
    pub tokens_used: u64,
    pub cost_usd: f64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct RunAgentResponse {
    pub agent_id: String,
    pub status: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct AgentEventRecord {
    pub id: String,
    pub agent_id: String,
    pub step: u32,
    pub kind: String,
    pub content: String,
    /// Single-Agent Uplift Phase 0.2: structured payload (JSON string) for tool_use /
    /// tool_result / guardrail_* / tool_progress 等结构化事件。前端按 kind 解析后渲染。
    pub meta: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct AgentDetail {
    pub id: String,
    pub name: String,
    pub status: String,
    pub current_step: u32,
    pub tokens_used: u64,
    pub cost_usd: f64,
    pub created_at: String,
    pub updated_at: String,
}

// ---- Commands ----

#[tauri::command]
pub async fn run_agent(
    app: tauri::AppHandle,
    request: RunAgentRequest,
) -> Result<RunAgentResponse, String> {
    let config_mgr = app.state::<ConfigManager>();
    let config = config_mgr.get_config_snapshot();

    let provider_key = if config.api_keys.contains_key(&config.provider) {
        &config.provider
    } else {
        "default"
    };

    let api_key = config_mgr.get_api_key(provider_key).ok_or_else(|| {
        // i18n: 返回 IpcError JSON 让前端 i18n 渲染本地化文案。
        // 兜底：如果前端还没 update i18n，JSON.parse 会失败，前端显示原 JSON——
        // 仍可读，不会"白屏"。
        crate::error_code::IpcError::no_api_key(provider_key.to_string()).to_string()
    })?;

    let stream_idle = config.agent_step_idle_seconds;
    let provider: Arc<dyn LlmProvider> = match config.provider.as_str() {
        "anthropic" => Arc::new(AnthropicProvider::with_stream_idle(api_key, stream_idle)),
        _ => Arc::new(OpenAICompatProvider::with_stream_idle(
            api_key,
            config.base_url.clone(),
            stream_idle,
        )),
    };

    let agent_id = Uuid::new_v4().to_string();
    let workspace = std::path::PathBuf::from(&request.workspace_path);
    let model = config.default_model.clone();

    let db = app.state::<Database>();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO agents (id, name, status) VALUES (?1, ?2, 'idle')",
            rusqlite::params![agent_id, format!("Agent {}", &agent_id[..8])],
        )?;
        Ok(())
    })
    .map_err(|e| format!("Failed to create agent record: {e}"))?;

    let registry = app.state::<AgentRegistry>();
    let cancel_token = registry.register(&agent_id);

    let mut engine = AgentEngine::new(provider, workspace, app.app_handle().clone(), cancel_token);
    // Single-Agent Uplift B2: 配置了 tool_summary_model + 有对应 api_key → 挂上小模型摘要。
    // api_key 优先按 tool_summary_provider name 找（典型 "deepseek"）；缺则 "default"。
    if !config.tool_summary_model.trim().is_empty() {
        let summary_api_key = config_mgr
            .get_api_key("deepseek")
            .or_else(|| config_mgr.get_api_key(&config.tool_summary_provider))
            .or_else(|| config_mgr.get_api_key("default"));
        if let Some(key) = summary_api_key {
            if let Some(s) = crate::agent::tool_summarizer::ToolSummarizer::try_openai_compat(
                key,
                config.tool_summary_base_url.clone(),
                config.tool_summary_model.clone(),
            ) {
                engine =
                    engine.with_tool_summarizer(s, config.tool_summary_threshold_chars as usize);
            }
        }
    }

    let id = agent_id.clone();
    let desc = request.task_description.clone();
    let app_clone = app.app_handle().clone();

    tokio::spawn(async move {
        let result = engine.run(&id, &desc, &model, 20).await;
        match &result {
            Ok(status) => {
                tracing::info!("Agent {id} finished with status: {status:?}");
            }
            Err(e) => {
                tracing::error!("Agent {id} error: {e}");
                let db = app_clone.state::<Database>();
                let _ = db.with_conn(|conn| {
                    conn.execute(
                        "UPDATE agents SET status = 'failed', updated_at = datetime('now') WHERE id = ?1",
                        rusqlite::params![id],
                    )?;
                    Ok(())
                });
            }
        }
        let registry = app_clone.state::<AgentRegistry>();
        registry.remove(&id);
    });

    Ok(RunAgentResponse {
        agent_id,
        status: "started".to_string(),
    })
}

#[tauri::command]
pub fn stop_agent(app: tauri::AppHandle, agent_id: String) -> Result<(), String> {
    let registry = app.state::<AgentRegistry>();
    registry.cancel(&agent_id);
    Ok(())
}

/// FM-09 FR-04.2: Kill + Restart —— 取消当前 agent 并把它那条 task 打回待调度。
///
/// 不在这里直接拉起新 agent：mission 的 scheduler 循环每个 tick 都会扫 ready 任务，
/// 由它按并发配额重新 dispatch，才能保持"谁能跑、跑几个"的唯一决策点。
/// 若 mission 的 scheduler 已经停了（mission 处于终态），任务会停在 ready 上，
/// 等用户重启 mission —— 这比这里偷偷起一个游离于调度器之外的 agent 更可预期。
///
/// 顺序上先 cancel 再 reset：反过来的话被取消的 agent 收尾时会调 `fail_task`，
/// 把刚重置好的 task 又写回 failed。
#[tauri::command]
pub fn restart_agent(app: tauri::AppHandle, agent_id: String) -> Result<Option<String>, String> {
    let registry = app.state::<AgentRegistry>();
    registry.cancel(&agent_id);

    let db = app.state::<Database>();
    let task_id = db
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            // agent 标成 cancelled，避免它继续占用 count_running_agents_for_mission 的槽位。
            tx.execute(
                "UPDATE agents SET status = 'cancelled', updated_at = datetime('now')
                 WHERE id = ?1 AND status IN ('idle', 'running')",
                rusqlite::params![agent_id],
            )?;
            let tid = queries::reset_task_for_agent(&tx, &agent_id)?;
            tx.commit()?;
            Ok(tid)
        })
        .map_err(|e| e.to_string())?;

    if let Some(tid) = &task_id {
        let _ = app.emit(
            "task-status-changed",
            crate::agent::scheduler::TaskStatusChangedPayload {
                task_id: tid.clone(),
                from: "running".to_string(),
                to: "ready".to_string(),
            },
        );
    }

    Ok(task_id)
}

#[tauri::command]
pub fn get_agent_events(
    app: tauri::AppHandle,
    agent_id: String,
) -> Result<Vec<AgentEventRecord>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, agent_id, step, kind, content, meta, created_at
             FROM agent_events WHERE agent_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt
            .query_map(rusqlite::params![agent_id], |row| {
                Ok(AgentEventRecord {
                    id: row.get(0)?,
                    agent_id: row.get(1)?,
                    step: row.get(2)?,
                    kind: row.get(3)?,
                    content: row.get(4)?,
                    meta: row.get(5)?,
                    created_at: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_agent_detail(app: tauri::AppHandle, agent_id: String) -> Result<AgentDetail, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| {
        conn.query_row(
            "SELECT id, name, status, current_step, tokens_used, cost_usd, created_at, updated_at
             FROM agents WHERE id = ?1",
            rusqlite::params![agent_id],
            |row| {
                Ok(AgentDetail {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    status: row.get(2)?,
                    current_step: row.get(3)?,
                    tokens_used: row.get(4)?,
                    cost_usd: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                })
            },
        )
        .map_err(|e| anyhow::anyhow!("Agent not found: {e}"))
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_agents(app: tauri::AppHandle) -> Result<Vec<AgentDetail>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, name, status, current_step, tokens_used, cost_usd, created_at, updated_at
             FROM agents ORDER BY created_at DESC LIMIT 50",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(AgentDetail {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    status: row.get(2)?,
                    current_step: row.get(3)?,
                    tokens_used: row.get(4)?,
                    cost_usd: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .map_err(|e| e.to_string())
}

// ---- FM-04: Activity stream & cost tracking commands ----

#[derive(Debug, Deserialize)]
pub struct ListAgentEventsRequest {
    pub mission_id: Option<String>,
    pub agent_id: Option<String>,
}

#[derive(Debug, Serialize, Clone)]
pub struct MissionCostSummary {
    pub total_cost: f64,
    pub total_input_tokens: i64,
    pub total_output_tokens: i64,
}

#[tauri::command]
pub fn list_agent_events(
    app: tauri::AppHandle,
    request: ListAgentEventsRequest,
) -> Result<Vec<AgentEventRecord>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| {
        let rows = queries::list_agent_events(
            conn,
            request.mission_id.as_deref(),
            request.agent_id.as_deref(),
        )?;
        Ok(rows
            .into_iter()
            .map(|r| AgentEventRecord {
                id: r.id,
                agent_id: r.agent_id,
                step: r.step as u32,
                kind: r.kind,
                content: r.content,
                meta: r.meta,
                created_at: r.created_at,
            })
            .collect())
    })
    .map_err(|e| e.to_string())
}

// ---- Single-Agent Uplift Phase 1.2: agent_todos 读接口 ----

#[derive(Debug, Serialize, Clone)]
pub struct AgentTodoRecord {
    pub id: String,
    pub agent_id: String,
    pub order_idx: i64,
    pub content: String,
    pub status: String,
    pub updated_at: String,
}

/// 列出某 agent 的 todo 清单（TodoListPanel 初次 hydrate 用）。
/// 实时更新走 `agent-event` 流的 todo_update 事件，前端不需要轮询。
#[tauri::command]
pub fn list_agent_todos(
    app: tauri::AppHandle,
    agent_id: String,
) -> Result<Vec<AgentTodoRecord>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| {
        let rows = queries::list_agent_todos(conn, &agent_id)?;
        Ok(rows
            .into_iter()
            .map(|r| AgentTodoRecord {
                id: r.id,
                agent_id: r.agent_id,
                order_idx: r.order_idx,
                content: r.content,
                status: r.status,
                updated_at: r.updated_at,
            })
            .collect())
    })
    .map_err(|e| e.to_string())
}

// ---- Single-Agent Uplift B1: ask_user_question 答复通道 ----

/// 用户在前端 AskUserQuestionLine 卡片上选完点 Submit → 调本命令。
/// 后端在 user_questions 全局表里找到等待中的 oneshot::Sender 投递答案；
/// 没找到（session 已 timeout / agent 取消）→ 返回错误，前端 toast 提示。
#[tauri::command]
pub fn submit_user_question_answer(
    session_id: String,
    answers: std::collections::HashMap<String, Vec<String>>,
) -> Result<(), String> {
    let set = crate::agent::user_questions::UserAnswerSet { answers };
    crate::agent::user_questions::deliver(&session_id, set).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_mission_cost_summary(
    app: tauri::AppHandle,
    mission_id: String,
) -> Result<MissionCostSummary, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| {
        let summary = queries::get_mission_cost_summary(conn, &mission_id)?;
        Ok(MissionCostSummary {
            total_cost: summary.total_cost,
            total_input_tokens: summary.total_input_tokens,
            total_output_tokens: summary.total_output_tokens,
        })
    })
    .map_err(|e| e.to_string())
}

// ---- FM-02: Mission execution commands ----

#[tauri::command]
pub async fn start_mission_execution(
    app: tauri::AppHandle,
    request: StartMissionRequest,
) -> Result<(), String> {
    let repo_path = PathBuf::from(&request.repo_path);

    // FM-15 v2.2 (S2): 复用 ensure_git_repo helper（idempotent: dir/init/commit）
    crate::git::ensure_git_repo(&repo_path)
        .map_err(|e| format!("Failed to ensure git repo at '{}': {e}", request.repo_path))?;

    let db = app.state::<Database>();

    let mission_status: String = db
        .with_conn(|conn| {
            conn.query_row(
                "SELECT status FROM missions WHERE id = ?1",
                [&request.mission_id],
                |row| row.get(0),
            )
            .map_err(|_| anyhow::anyhow!("Mission not found"))
        })
        .map_err(|e| e.to_string())?;

    if mission_status != "planned" && mission_status != "running" {
        return Err(format!(
            "Mission must be in 'planned' or 'running' state to start (current: {mission_status})"
        ));
    }

    let old_status = mission_status.clone();

    if mission_status == "planned" {
        db.with_conn(|conn| {
            conn.execute(
                "UPDATE missions SET status = 'running', repo_path = ?1, updated_at = datetime('now') WHERE id = ?2",
                rusqlite::params![request.repo_path, request.mission_id],
            )?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    } else {
        // running state — still record repo_path if not set
        db.with_conn(|conn| {
            conn.execute(
                "UPDATE missions SET repo_path = COALESCE(repo_path, ?1), updated_at = datetime('now') WHERE id = ?2",
                rusqlite::params![request.repo_path, request.mission_id],
            )?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    }

    if mission_status == "running" {
        let reset = db
            .with_conn(|conn| queries::reset_orphaned_running_tasks(conn, &request.mission_id))
            .map_err(|e| e.to_string())?;
        if reset > 0 {
            tracing::info!(
                "Reset {reset} orphaned running tasks for mission {}",
                request.mission_id
            );
        }
    }

    // Ensure root tasks (no unmet dependencies) are promoted to 'ready'
    let promoted = db
        .with_conn(|conn| {
            let rows = conn.execute(
                "UPDATE tasks SET status = 'ready'
                 WHERE mission_id = ?1 AND status = 'pending'
                   AND id NOT IN (SELECT task_id FROM task_dependencies)",
                rusqlite::params![request.mission_id],
            )?;
            Ok(rows as u64)
        })
        .map_err(|e| e.to_string())?;
    if promoted > 0 {
        tracing::info!(
            "Promoted {promoted} root tasks to ready for mission {}",
            request.mission_id
        );
    }

    let worktrees_dir = repo_path.join(".worktrees");
    std::fs::create_dir_all(&worktrees_dir)
        .map_err(|e| format!("Failed to create .worktrees directory: {e}"))?;

    let scheduler = app.state::<Scheduler>();
    scheduler
        .start_mission(&request.mission_id, repo_path, app.clone())
        .map_err(|e| e.to_string())?;

    if old_status == "planned" {
        let _ = app.emit(
            "mission-status-changed",
            MissionStatusChangedPayload {
                mission_id: request.mission_id,
                from: "planned".to_string(),
                to: "running".to_string(),
            },
        );
    }

    Ok(())
}

#[derive(Debug, Serialize, Clone)]
pub struct DefaultWorkspacePath {
    pub path: String,
}

#[tauri::command]
pub fn get_default_workspace_path(
    app: tauri::AppHandle,
    mission_id: String,
) -> Result<DefaultWorkspacePath, String> {
    let db = app.state::<Database>();

    let title: String = db
        .with_conn(|conn| {
            conn.query_row(
                "SELECT title FROM missions WHERE id = ?1",
                [&mission_id],
                |row| row.get(0),
            )
            .map_err(|_| anyhow::anyhow!("Mission not found"))
        })
        .map_err(|e| e.to_string())?;

    let slug = slugify(&title);
    let short_id = &mission_id[..8.min(mission_id.len())];

    let home = dirs::home_dir().ok_or("Cannot determine home directory")?;
    let workspace_path = home
        .join("agent_swarm-workspaces")
        .join(format!("{slug}-{short_id}"));

    Ok(DefaultWorkspacePath {
        path: workspace_path.to_string_lossy().to_string(),
    })
}

pub(crate) fn slugify(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|seg| !seg.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .take(40)
        .collect()
}

#[tauri::command]
pub fn get_scheduler_status(app: tauri::AppHandle) -> Result<SchedulerStatus, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| {
        let active_agents: i64 = conn.query_row(
            "SELECT COUNT(*) FROM agents WHERE status = 'running'",
            [],
            |row| row.get(0),
        )?;
        let ready_tasks: i64 = conn.query_row(
            "SELECT COUNT(*) FROM tasks WHERE status = 'ready'",
            [],
            |row| row.get(0),
        )?;
        let blocked_tasks: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT t.id) FROM tasks t
             JOIN task_dependencies td ON td.task_id = t.id
             JOIN tasks dep ON dep.id = td.depends_on
             WHERE t.status = 'pending' AND dep.status IN ('failed', 'cancelled')",
            [],
            |row| row.get(0),
        )?;
        Ok(SchedulerStatus {
            active_agents,
            ready_tasks,
            blocked_tasks,
        })
    })
    .map_err(|e| e.to_string())
}

// ---- FM-06: Runtime Intervention commands ----

#[derive(Debug, Deserialize)]
pub struct InjectAgentNoteRequest {
    pub agent_id: String,
    pub note: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct InjectAgentNoteResponse {
    pub note_id: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct AgentNoteRecord {
    pub id: String,
    pub agent_id: String,
    pub content: String,
    pub status: String,
    pub created_at: String,
    pub applied_at: Option<String>,
    pub mission_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct InjectMissionNoteRequest {
    pub mission_id: String,
    pub note: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct InjectMissionNoteResponse {
    pub note_ids: Vec<String>,
    pub agent_count: usize,
}

#[tauri::command]
pub fn inject_agent_note(
    app: tauri::AppHandle,
    request: InjectAgentNoteRequest,
) -> Result<InjectAgentNoteResponse, String> {
    let note = request.note.trim().to_string();
    if note.is_empty() {
        return Err("Note content cannot be empty".to_string());
    }
    if note.len() > 2000 {
        return Err("Note content too long (max 2000 characters)".to_string());
    }

    let db = app.state::<Database>();

    let agent_status: String = db
        .with_conn(|conn| {
            conn.query_row(
                "SELECT status FROM agents WHERE id = ?1",
                rusqlite::params![request.agent_id],
                |row| row.get(0),
            )
            .map_err(|_| anyhow::anyhow!("Agent not found"))
        })
        .map_err(|e| e.to_string())?;

    if agent_status != "running" {
        return Err(format!("Agent is not running (status: {agent_status})"));
    }

    let note_id = Uuid::new_v4().to_string();
    db.with_conn(|conn| queries::insert_note(conn, &note_id, &request.agent_id, &note))
        .map_err(|e| format!("Failed to inject note: {e}"))?;

    Ok(InjectAgentNoteResponse { note_id })
}

#[tauri::command]
pub fn list_agent_notes(
    app: tauri::AppHandle,
    agent_id: String,
) -> Result<Vec<AgentNoteRecord>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| {
        let rows = queries::list_notes_for_agent(conn, &agent_id)?;
        Ok(rows.into_iter().map(note_row_to_record).collect())
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn inject_mission_note(
    app: tauri::AppHandle,
    request: InjectMissionNoteRequest,
) -> Result<InjectMissionNoteResponse, String> {
    let note = request.note.trim().to_string();
    if note.is_empty() {
        return Err("Note content cannot be empty".to_string());
    }
    if note.len() > 2000 {
        return Err("Note content too long (max 2000 characters)".to_string());
    }

    let db = app.state::<Database>();

    let running_agents = db
        .with_conn(|conn| queries::get_running_agent_ids_for_mission(conn, &request.mission_id))
        .map_err(|e| e.to_string())?;

    if running_agents.is_empty() {
        return Err("No running agents in this mission".to_string());
    }

    let mut note_ids = Vec::with_capacity(running_agents.len());
    let agent_count = running_agents.len();

    db.with_conn(|conn| {
        queries::append_mission_directive(conn, &request.mission_id, &note)?;

        for agent_id in &running_agents {
            let note_id = Uuid::new_v4().to_string();
            queries::insert_note_for_mission(conn, &note_id, agent_id, &request.mission_id, &note)?;
            note_ids.push(note_id);
        }
        Ok(())
    })
    .map_err(|e| format!("Failed to inject mission note: {e}"))?;

    Ok(InjectMissionNoteResponse {
        note_ids,
        agent_count,
    })
}

#[tauri::command]
pub fn list_mission_notes(
    app: tauri::AppHandle,
    mission_id: String,
) -> Result<Vec<AgentNoteRecord>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| {
        let rows = queries::list_notes_for_mission(conn, &mission_id)?;
        Ok(rows.into_iter().map(note_row_to_record).collect())
    })
    .map_err(|e| e.to_string())
}

fn note_row_to_record(r: queries::NoteRow) -> AgentNoteRecord {
    AgentNoteRecord {
        id: r.id,
        agent_id: r.agent_id,
        content: r.content,
        status: r.status,
        created_at: r.created_at,
        applied_at: r.applied_at,
        mission_id: r.mission_id,
    }
}

#[tauri::command]
pub fn list_agents_by_mission(
    app: tauri::AppHandle,
    mission_id: String,
) -> Result<Vec<MissionAgentInfo>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT a.id, a.name, a.task_id, a.status, a.worktree_path,
                    a.current_step, a.tokens_used, a.cost_usd, a.created_at, a.updated_at
             FROM agents a
             JOIN tasks t ON a.task_id = t.id
             WHERE t.mission_id = ?1
             ORDER BY a.created_at DESC",
        )?;
        let rows = stmt
            .query_map([&mission_id], |row| {
                Ok(MissionAgentInfo {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    task_id: row.get(2)?,
                    status: row.get(3)?,
                    worktree_path: row.get(4)?,
                    current_step: row.get(5)?,
                    tokens_used: row.get(6)?,
                    cost_usd: row.get(7)?,
                    created_at: row.get(8)?,
                    updated_at: row.get(9)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .map_err(|e| e.to_string())
}
