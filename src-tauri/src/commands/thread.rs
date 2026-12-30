//! CodeAgentCLI Desktop Phase 1：Project / Thread / Mission 边界命令。
//!
//! 对应 `docs/design/desktop/phase0-ia-state-machine.md` §9 的 Phase 1 API 草案：
//! - Project：`create_project` / `list_projects` / `get_or_create_project_for_repo`
//! - Thread：`create_thread` / `list_threads` / `get_thread` / `rename_thread` /
//!   `archive_thread` / `send_thread_message` / `interrupt_thread` / `list_thread_messages` /
//!   `resume_thread_session`
//! - Mission 衔接：`promote_thread_to_mission` / `create_mission_from_composer` /
//!   `handoff_mission_to_thread` / `get_thread_handoff` / `list_thread_handoffs`
//!
//! 事件：`thread-message-created` / `thread-stream` / `thread-status-changed` /
//! `thread-handoff-ready`（后两个前两个在 [`crate::agent::thread_session`] 中发出）。

use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};
use uuid::Uuid;

use crate::agent::handoff::{
    generate_and_persist_handoff_on_conn, HandoffArtifact, PersistedHandoff,
};
use crate::agent::thread_session::{
    cancel_thread_turn, run_thread_turn, ThreadHandoffReadyPayload, ThreadMessageCreatedPayload,
    ThreadStatusChangedPayload, ThreadTurnSummary,
};
use crate::db::{queries, threads as thread_queries, Database};

/// Phase 4: 往 Mission 的 origin Thread 追加一条摘要级 `mission_event` 并广播。
///
/// 没有 origin Thread（legacy mission）时静默跳过；任何失败只记日志，不影响主流程。
pub(crate) fn append_and_emit_mission_event(
    app: &tauri::AppHandle,
    mission_id: &str,
    event: &str,
    content: &str,
    metadata: Option<serde_json::Value>,
) {
    let Some(db) = app.try_state::<Database>() else {
        return;
    };
    let meta_json = metadata.map(|value| value.to_string());
    let emitted = db
        .with_conn(|conn| {
            thread_queries::append_mission_event_for_mission(
                conn,
                mission_id,
                event,
                content,
                meta_json.as_deref(),
            )
        })
        .ok()
        .flatten();
    if let Some(message) = emitted {
        let _ = app.emit(
            "thread-message-created",
            ThreadMessageCreatedPayload {
                thread_id: message.thread_id.clone(),
                message,
            },
        );
    }
}

// ---------------------------------------------------------------------------
// Request / Response types
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct CreateProjectRequest {
    pub name: String,
    pub repo_path: String,
    #[serde(default)]
    pub main_branch: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct GetOrCreateProjectRequest {
    pub repo_path: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub main_branch: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateThreadRequest {
    pub project_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub permission_policy: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RenameThreadRequest {
    pub thread_id: String,
    pub title: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdateThreadSettingsRequest {
    pub thread_id: String,
    /// `None` = 不修改；`Some("")` = 清空（回落到全局默认模型）。
    #[serde(default)]
    pub model: Option<String>,
    /// `None` = 不修改；`Some("")` = 清空（回落 coding）；否则只接受 `coding` / `chat`。
    #[serde(default)]
    pub profile: Option<String>,
    /// `None` = 不修改；`Some("")` = 清空（回落 auto_allow）；否则 `auto_allow` / `auto_deny`。
    #[serde(default)]
    pub permission_policy: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SendThreadMessageRequest {
    pub thread_id: String,
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct PromoteThreadToMissionRequest {
    pub thread_id: String,
    pub prompt: String,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateMissionFromComposerRequest {
    pub project_id: String,
    pub prompt: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub repo_origin: Option<String>,
    #[serde(default)]
    pub repo_path: Option<String>,
    #[serde(default)]
    pub main_branch: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PromoteThreadToMissionResponse {
    pub mission_id: String,
    pub thread_id: String,
    pub stage: String,
    pub title: String,
}

#[derive(Debug, Serialize)]
pub struct CreateMissionFromComposerResponse {
    pub mission_id: String,
    pub thread_id: String,
    pub project_id: String,
    pub stage: String,
    pub title: String,
    pub repo_path: Option<String>,
    pub repo_origin: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct HandoffMissionResponse {
    pub mission_id: String,
    pub thread_id: String,
    pub handoff_id: String,
    pub message: thread_queries::ThreadMessageRow,
    pub artifact: HandoffArtifact,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn normalize_repo_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("repo_path must not be empty".to_string());
    }
    let path = std::path::PathBuf::from(trimmed);
    if !path.exists() {
        return Err(format!("repo_path does not exist: {trimmed}"));
    }
    if !path.is_dir() {
        return Err(format!("repo_path is not a directory: {trimmed}"));
    }
    let normalized = std::fs::canonicalize(&path).unwrap_or(path);
    Ok(normalized.to_string_lossy().into_owned())
}

fn default_project_name(repo_path: &str, fallback: &str) -> String {
    let candidate = std::path::Path::new(repo_path)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(fallback);
    candidate.to_string()
}

fn default_mission_title(prompt: &str) -> String {
    let first_line = prompt
        .trim()
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("New Mission");
    let truncated: String = first_line.chars().take(80).collect();
    if truncated.is_empty() {
        "New Mission".to_string()
    } else {
        truncated
    }
}

fn emit_status_changed(
    app: &tauri::AppHandle,
    thread: &thread_queries::ThreadRow,
    status: &str,
) {
    let _ = app.emit(
        "thread-status-changed",
        ThreadStatusChangedPayload {
            thread_id: thread.id.clone(),
            status: status.to_string(),
            session_id: thread.acp_session_id.clone(),
            active_mission_id: thread.active_mission_id.clone(),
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

fn require_thread(
    db: &Database,
    thread_id: &str,
) -> Result<thread_queries::ThreadRow, String> {
    db.with_conn(|conn| thread_queries::get_thread(conn, thread_id))
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Thread '{thread_id}' not found"))
}

// ---------------------------------------------------------------------------
// Project commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn create_project(
    app: tauri::AppHandle,
    request: CreateProjectRequest,
) -> Result<thread_queries::ProjectRow, String> {
    let repo_path = normalize_repo_path(&request.repo_path)?;
    let name = {
        let trimmed = request.name.trim();
        if trimmed.is_empty() {
            default_project_name(&repo_path, "Project")
        } else {
            trimmed.to_string()
        }
    };
    let main_branch = request
        .main_branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let db = app.state::<Database>();
    let id = Uuid::new_v4().to_string();
    db.with_conn(|conn| {
        if let Some(existing) = thread_queries::get_project_by_repo_path(conn, &repo_path)? {
            return Err(anyhow::anyhow!(
                "A project already exists for repo_path '{}' (id: {})",
                repo_path,
                existing.id
            ));
        }
        thread_queries::create_project(conn, &id, &name, &repo_path, main_branch)
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_projects(
    app: tauri::AppHandle,
) -> Result<Vec<thread_queries::ProjectRow>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| thread_queries::list_projects(conn))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_or_create_project_for_repo(
    app: tauri::AppHandle,
    request: GetOrCreateProjectRequest,
) -> Result<thread_queries::ProjectRow, String> {
    let repo_path = normalize_repo_path(&request.repo_path)?;
    let name = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| default_project_name(&repo_path, "Project"));
    let main_branch = request
        .main_branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let db = app.state::<Database>();
    let id = Uuid::new_v4().to_string();
    db.with_conn(|conn| {
        thread_queries::get_or_create_project(conn, &id, &name, &repo_path, main_branch)
    })
    .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Thread CRUD commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn create_thread(
    app: tauri::AppHandle,
    request: CreateThreadRequest,
) -> Result<thread_queries::ThreadRow, String> {
    let db = app.state::<Database>();
    let title = request
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("New Thread")
        .to_string();
    let model = request
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let profile = request
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| Some("coding".to_string()));
    let permission_policy = request
        .permission_policy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let id = Uuid::new_v4().to_string();

    db.with_conn(|conn| {
        if thread_queries::get_project(conn, &request.project_id)?.is_none() {
            return Err(anyhow::anyhow!(
                "Project '{}' not found",
                request.project_id
            ));
        }
        let new_thread = thread_queries::NewThread {
            id: &id,
            project_id: &request.project_id,
            title: &title,
            kind: "user",
            mission_id: None,
            active_mission_id: None,
            model: model.as_deref(),
            profile: profile.as_deref(),
            permission_policy: permission_policy.as_deref(),
        };
        thread_queries::create_thread(conn, &new_thread)
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_threads(
    app: tauri::AppHandle,
    project_id: String,
) -> Result<Vec<thread_queries::ThreadRow>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| thread_queries::list_threads(conn, &project_id))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_thread(
    app: tauri::AppHandle,
    thread_id: String,
) -> Result<Option<thread_queries::ThreadRow>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| thread_queries::get_thread(conn, &thread_id))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn rename_thread(
    app: tauri::AppHandle,
    request: RenameThreadRequest,
) -> Result<bool, String> {
    let title = request.title.trim();
    if title.is_empty() {
        return Err("Thread title must not be empty".to_string());
    }
    let db = app.state::<Database>();
    db.with_conn(|conn| thread_queries::rename_thread(conn, &request.thread_id, title))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn update_thread_settings(
    app: tauri::AppHandle,
    request: UpdateThreadSettingsRequest,
) -> Result<thread_queries::ThreadRow, String> {
    let model = match request.model.as_deref() {
        None => None,
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.chars().count() > 200 {
                return Err("Thread model name is too long (max 200 chars)".to_string());
            }
            Some(trimmed)
        }
    };
    let profile = match request.profile.as_deref() {
        None => None,
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                Some("")
            } else if matches!(trimmed, "coding" | "chat") {
                Some(trimmed)
            } else {
                return Err(format!(
                    "Unsupported thread profile '{trimmed}' (expected 'coding' or 'chat')"
                ));
            }
        }
    };
    let permission_policy = match request.permission_policy.as_deref() {
        None => None,
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                Some("")
            } else if matches!(trimmed, "auto_allow" | "auto_deny") {
                Some(trimmed)
            } else {
                return Err(format!(
                    "Unsupported permission policy '{trimmed}' (expected 'auto_allow' or 'auto_deny')"
                ));
            }
        }
    };

    let db = app.state::<Database>();
    db.with_conn(|conn| {
        let changed = thread_queries::update_thread_settings(
            conn,
            &request.thread_id,
            model,
            profile,
            permission_policy,
        )?;
        anyhow::ensure!(changed, "Thread '{}' not found", request.thread_id);
        thread_queries::get_thread(conn, &request.thread_id)?
            .ok_or_else(|| anyhow::anyhow!("Thread '{}' not found", request.thread_id))
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn archive_thread(
    app: tauri::AppHandle,
    thread_id: String,
) -> Result<bool, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| {
        // 活动 Mission 期间禁止归档，避免 Mission 终态回交时找不到归属 Thread。
        if let Some(thread) = thread_queries::get_thread(conn, &thread_id)? {
            if thread.active_mission_id.is_some()
                || thread_queries::find_active_mission_for_thread(conn, &thread_id)?.is_some()
            {
                return Err(anyhow::anyhow!(
                    "Thread '{thread_id}' has an active mission; finish or stop it before archiving"
                ));
            }
        }
        thread_queries::archive_thread(conn, &thread_id)
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_thread_messages(
    app: tauri::AppHandle,
    thread_id: String,
) -> Result<Vec<thread_queries::ThreadMessageRow>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| thread_queries::list_thread_messages(conn, &thread_id))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_thread_handoffs(
    app: tauri::AppHandle,
    thread_id: String,
) -> Result<Vec<thread_queries::ThreadHandoffRow>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| thread_queries::list_thread_handoffs(conn, &thread_id))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_thread_handoff(
    app: tauri::AppHandle,
    thread_id: String,
) -> Result<Option<thread_queries::ThreadHandoffRow>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| thread_queries::get_latest_handoff_for_thread(conn, &thread_id))
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Thread message / session control
// ---------------------------------------------------------------------------

fn route_message_to_mission_note(
    app: &tauri::AppHandle,
    thread: &thread_queries::ThreadRow,
    mission_id: &str,
    content: &str,
) -> Result<ThreadTurnSummary, String> {
    let db = app.state::<Database>();
    let message_id = Uuid::new_v4().to_string();
    let metadata = serde_json::json!({
        "routed_to": "mission_note",
        "mission_id": mission_id,
    })
    .to_string();

    let (message, note_ids) = db
        .with_conn(|conn| {
            queries::append_mission_directive(conn, mission_id, content)?;
            let running_agents = queries::get_running_agent_ids_for_mission(conn, mission_id)?;
            let mut note_ids = Vec::with_capacity(running_agents.len());
            for agent_id in &running_agents {
                let note_id = Uuid::new_v4().to_string();
                queries::insert_note_for_mission(conn, &note_id, agent_id, mission_id, content)?;
                note_ids.push(note_id);
            }
            let message = thread_queries::insert_thread_message(
                conn,
                &message_id,
                &thread.id,
                "user",
                "text",
                content,
                Some(&metadata),
            )?;
            thread_queries::touch_thread(conn, &thread.id)?;
            Ok((message, note_ids))
        })
        .map_err(|e| format!("Failed to route message as mission note: {e}"))?;

    emit_message_created(app, &thread.id, &message);

    Ok(ThreadTurnSummary {
        thread_id: thread.id.clone(),
        user_message_id: message_id,
        assistant_message_id: None,
        status: "routed_mission_note".to_string(),
        session_id: thread.acp_session_id.clone(),
        context_mode: None,
        error: None,
        duration_ms: 0,
        total_cost_usd: 0.0,
        num_turns: 0,
        routed_mission_id: Some(mission_id.to_string()),
        note_ids,
    })
}

#[tauri::command]
pub async fn send_thread_message(
    app: tauri::AppHandle,
    request: SendThreadMessageRequest,
) -> Result<ThreadTurnSummary, String> {
    let content = request.content.trim().to_string();
    if content.is_empty() {
        return Err("Message content must not be empty".to_string());
    }
    let db = app.state::<Database>();
    let thread = require_thread(&db, &request.thread_id)?;
    if thread.archived {
        return Err(format!("Thread '{}' is archived", thread.id));
    }

    // Mission 活动期间（draft/preflight/planned/running）：普通消息默认转为 Mission Note
    // （§6.1 Thread 控制面路由）。终态 mission 的陈旧指针顺手清理后走单 agent ACP。
    if let Some(mission_id) = thread.active_mission_id.clone() {
        let status: Option<String> = db
            .with_conn(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT status FROM missions WHERE id = ?1",
                        [&mission_id],
                        |r| r.get::<_, String>(0),
                    )
                    .ok())
            })
            .map_err(|e: anyhow::Error| e.to_string())?;
        let is_active = status
            .as_deref()
            .map(|s| thread_queries::ACTIVE_MISSION_STATUSES.contains(&s))
            .unwrap_or(false);
        if is_active {
            return route_message_to_mission_note(&app, &thread, &mission_id, &content);
        }
        // 陈旧指针：mission 已终态或不存在 → 清空 active_mission_id 恢复 idle。
        db.with_conn(|conn| {
            thread_queries::set_thread_active_mission(conn, &thread.id, None)?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    }

    run_thread_turn(app, &thread.id, &content).await
}

#[tauri::command]
pub fn interrupt_thread(app: tauri::AppHandle, thread_id: String) -> Result<bool, String> {
    if cancel_thread_turn(&thread_id) {
        return Ok(true);
    }
    // 无活动 turn 但 Thread 卡在 running（例如进程重启后残留）：自愈回 idle。
    let db = app.state::<Database>();
    let healed = db
        .with_conn(|conn| {
            let Some(thread) = thread_queries::get_thread(conn, &thread_id)? else {
                return Ok(false);
            };
            if thread.status != "running" {
                return Ok(false);
            }
            thread_queries::set_thread_status(conn, &thread_id, "idle")?;
            Ok(true)
        })
        .map_err(|e| e.to_string())?;
    if healed {
        if let Some(thread) = db
            .with_conn(|conn| thread_queries::get_thread(conn, &thread_id))
            .map_err(|e| e.to_string())?
        {
            emit_status_changed(&app, &thread, "idle");
        }
    }
    Ok(healed)
}

#[tauri::command]
pub fn resume_thread_session(
    app: tauri::AppHandle,
    thread_id: String,
) -> Result<thread_queries::ThreadRow, String> {
    let db = app.state::<Database>();
    let (thread, changed) = db
        .with_conn(|conn| {
            let thread = thread_queries::get_thread(conn, &thread_id)?
                .ok_or_else(|| anyhow::anyhow!("Thread '{thread_id}' not found"))?;
            if thread.status == "error" {
                thread_queries::set_thread_status(conn, &thread_id, "idle")?;
                let updated = thread_queries::get_thread(conn, &thread_id)?
                    .ok_or_else(|| anyhow::anyhow!("Thread '{thread_id}' missing after update"))?;
                Ok((updated, true))
            } else {
                Ok((thread, false))
            }
        })
        .map_err(|e| e.to_string())?;
    if changed {
        emit_status_changed(&app, &thread, &thread.status);
    }
    Ok(thread)
}

// ---------------------------------------------------------------------------
// Mission 衔接命令
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn promote_thread_to_mission(
    app: tauri::AppHandle,
    request: PromoteThreadToMissionRequest,
) -> Result<PromoteThreadToMissionResponse, String> {
    let prompt = request.prompt.trim().to_string();
    if prompt.is_empty() {
        return Err("prompt must not be empty".to_string());
    }
    let title = request
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| default_mission_title(&prompt));

    let db = app.state::<Database>();
    let thread = require_thread(&db, &request.thread_id)?;
    if thread.archived {
        return Err(format!("Thread '{}' is archived", thread.id));
    }

    let (project_repo_path, active_existing) = db
        .with_conn(|conn| {
            let project = thread_queries::get_project(conn, &thread.project_id)?
                .ok_or_else(|| anyhow::anyhow!("Project '{}' not found", thread.project_id))?;
            let active = match thread.active_mission_id.clone() {
                Some(mid) => Some(mid),
                None => thread_queries::find_active_mission_for_thread(conn, &thread.id)?,
            };
            Ok((project.repo_path, active))
        })
        .map_err(|e| e.to_string())?;

    if let Some(active_mission) = active_existing {
        return Err(format!(
            "Thread already has an active mission (id: {active_mission}); finish or stop it before starting another"
        ));
    }
    let repo_path = project_repo_path.trim().to_string();
    if repo_path.is_empty() {
        return Err(
            "Project has no repository path; set a repo for this project before promoting to a mission"
                .to_string(),
        );
    }

    let created = super::mission::create_mission(
        app.clone(),
        super::mission::CreateMissionRequest {
            title: title.clone(),
            description: prompt.clone(),
            repo_origin: Some("from_existing".to_string()),
            repo_path: Some(repo_path),
        },
    )?;
    let mission_id = created.mission.id.clone();

    let event_message_id = Uuid::new_v4().to_string();
    let metadata = serde_json::json!({
        "mission_id": mission_id,
        "event": "mission_created",
        "stage": "draft",
        "source": "thread_promote",
    })
    .to_string();
    let event_content = format!(
        "Mission \"{title}\" created from this thread and is ready in Mission workspace (draft)."
    );

    let (message, updated_thread) = db
        .with_conn(|conn| {
            conn.execute(
                "UPDATE missions SET project_id = ?2, origin_thread_id = ?3 WHERE id = ?1",
                rusqlite::params![mission_id, thread.project_id, thread.id],
            )?;
            thread_queries::set_thread_active_mission(conn, &thread.id, Some(&mission_id))?;
            let message = thread_queries::insert_thread_message(
                conn,
                &event_message_id,
                &thread.id,
                "system",
                "mission_event",
                &event_content,
                Some(&metadata),
            )?;
            let updated = thread_queries::get_thread(conn, &thread.id)?
                .ok_or_else(|| anyhow::anyhow!("Thread '{}' missing after update", thread.id))?;
            Ok((message, updated))
        })
        .map_err(|e| format!("Failed to link mission to thread: {e}"))?;

    emit_message_created(&app, &thread.id, &message);
    emit_status_changed(&app, &updated_thread, &updated_thread.status);

    Ok(PromoteThreadToMissionResponse {
        mission_id,
        thread_id: thread.id,
        stage: "draft".to_string(),
        title,
    })
}

#[tauri::command]
pub fn create_mission_from_composer(
    app: tauri::AppHandle,
    request: CreateMissionFromComposerRequest,
) -> Result<CreateMissionFromComposerResponse, String> {
    let prompt = request.prompt.trim().to_string();
    if prompt.is_empty() {
        return Err("prompt must not be empty".to_string());
    }
    let title = request
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| default_mission_title(&prompt));

    let db = app.state::<Database>();
    let project = db
        .with_conn(|conn| thread_queries::get_project(conn, &request.project_id))
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Project '{}' not found", request.project_id))?;

    let repo_origin = request
        .repo_origin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("from_existing")
        .to_string();
    if repo_origin != "from_existing" && repo_origin != "from_scratch" {
        return Err(format!(
            "Invalid repo_origin '{repo_origin}', must be 'from_existing' or 'from_scratch'"
        ));
    }
    let repo_path_for_create = if repo_origin == "from_existing" {
        let path = request
            .repo_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| project.repo_path.trim().to_string());
        if path.is_empty() {
            return Err(
                "Project has no repository path; pass repo_path or set one on the project"
                    .to_string(),
            );
        }
        Some(path)
    } else {
        None
    };

    let created = super::mission::create_mission(
        app.clone(),
        super::mission::CreateMissionRequest {
            title: title.clone(),
            description: prompt.clone(),
            repo_origin: Some(repo_origin.clone()),
            repo_path: repo_path_for_create,
        },
    )?;
    let mission_id = created.mission.id.clone();

    let thread_id = Uuid::new_v4().to_string();
    let message_id = Uuid::new_v4().to_string();
    let metadata = serde_json::json!({
        "mission_id": mission_id,
        "event": "mission_created",
        "stage": "draft",
        "source": "composer",
    })
    .to_string();

    let (final_project_id, message) = db
        .with_conn(|conn| {
            // Mission 的 repo_path 决定 Project 归属（composer 可能传了另一个 repo_path）。
            let final_project_id = match created.repo_path.as_deref().map(str::trim) {
                Some(rp) if !rp.is_empty() => {
                    if let Some(existing) = thread_queries::get_project_by_repo_path(conn, rp)? {
                        existing.id
                    } else if project.repo_path.trim().is_empty() {
                        conn.execute(
                            "UPDATE projects SET repo_path = ?2, updated_at = datetime('now') WHERE id = ?1",
                            rusqlite::params![project.id, rp],
                        )?;
                        project.id.clone()
                    } else {
                        let new_project_id = Uuid::new_v4().to_string();
                        let name = default_project_name(rp, &title);
                        thread_queries::create_project(
                            conn,
                            &new_project_id,
                            &name,
                            rp,
                            request.main_branch.as_deref(),
                        )?;
                        new_project_id
                    }
                }
                _ => project.id.clone(),
            };

            conn.execute(
                "UPDATE missions SET project_id = ?2, origin_thread_id = ?3 WHERE id = ?1",
                rusqlite::params![mission_id, final_project_id, thread_id],
            )?;

            let new_thread = thread_queries::NewThread {
                id: &thread_id,
                project_id: &final_project_id,
                title: &title,
                kind: "mission",
                mission_id: Some(&mission_id),
                active_mission_id: Some(&mission_id),
                model: None,
                profile: None,
                permission_policy: None,
            };
            thread_queries::create_thread(conn, &new_thread)?;

            let message = thread_queries::insert_thread_message(
                conn,
                &message_id,
                &thread_id,
                "user",
                "text",
                &prompt,
                Some(&metadata),
            )?;
            Ok((final_project_id, message))
        })
        .map_err(|e| format!("Failed to create mission thread: {e}"))?;

    emit_message_created(&app, &thread_id, &message);
    let _ = app.emit(
        "thread-status-changed",
        ThreadStatusChangedPayload {
            thread_id: thread_id.clone(),
            status: "mission_active".to_string(),
            session_id: None,
            active_mission_id: Some(mission_id.clone()),
        },
    );

    Ok(CreateMissionFromComposerResponse {
        mission_id,
        thread_id,
        project_id: final_project_id,
        stage: "draft".to_string(),
        title,
        repo_path: created.repo_path,
        repo_origin: created.repo_origin,
    })
}

#[tauri::command]
pub fn handoff_mission_to_thread(
    app: tauri::AppHandle,
    mission_id: String,
    force: Option<bool>,
) -> Result<HandoffMissionResponse, String> {
    let db = app.state::<Database>();
    let max_rework_waves = app
        .try_state::<crate::commands::ConfigManager>()
        .map(|mgr| mgr.get_config_snapshot().max_total_rework_waves)
        .unwrap_or(2);

    let persisted: PersistedHandoff = db
        .with_conn(|conn| {
            generate_and_persist_handoff_on_conn(
                conn,
                &mission_id,
                max_rework_waves,
                force.unwrap_or(false),
            )
        })
        .map_err(|e| format!("Failed to generate handoff for mission '{mission_id}': {e}"))?;

    let thread_id = persisted.handoff.thread_id.clone();
    let thread_row = db
        .with_conn(|conn| thread_queries::get_thread(conn, &thread_id))
        .ok()
        .flatten();
    let project_id = thread_row
        .as_ref()
        .map(|t| t.project_id.clone())
        .unwrap_or_default();
    let session_id = thread_row.and_then(|t| t.acp_session_id);
    emit_message_created(&app, &thread_id, &persisted.message);
    let _ = app.emit(
        "thread-handoff-ready",
        ThreadHandoffReadyPayload {
            thread_id: thread_id.clone(),
            project_id,
            mission_id: mission_id.clone(),
            handoff_id: persisted.handoff.id.clone(),
            artifact: persisted.artifact.clone(),
            message: persisted.message.clone(),
        },
    );
    let _ = app.emit(
        "thread-status-changed",
        ThreadStatusChangedPayload {
            thread_id: thread_id.clone(),
            status: "idle".to_string(),
            session_id,
            active_mission_id: None,
        },
    );

    Ok(HandoffMissionResponse {
        mission_id,
        thread_id,
        handoff_id: persisted.handoff.id,
        message: persisted.message,
        artifact: persisted.artifact,
    })
}
