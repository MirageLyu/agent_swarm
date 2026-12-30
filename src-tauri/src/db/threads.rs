//! CodeAgentCLI Desktop：Project → Thread → Mission 线程层 DB 原语。
//!
//! 表结构见 `migrations::048_thread_layer`：
//! - `projects`        工作区仓库
//! - `threads`         常驻 ACP session 主线（`kind = 'user' | 'mission'`）
//! - `thread_messages` Thread 对话 / 事件流
//! - `thread_handoffs` Mission 终态回交 Thread 的结构化产物
//!
//! 这里只做 SQL 原语；业务编排在 `commands/thread.rs` 与 `agent/handoff.rs`。

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// 视为「活动 Mission」的状态集合——同一 Thread 至多一个活动 Mission。
pub const ACTIVE_MISSION_STATUSES: &[&str] = &["draft", "preflight", "planned", "running"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRow {
    pub id: String,
    pub name: String,
    pub repo_path: String,
    pub main_branch: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

fn map_project(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectRow> {
    Ok(ProjectRow {
        id: row.get(0)?,
        name: row.get(1)?,
        repo_path: row.get(2)?,
        main_branch: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

const PROJECT_COLS: &str = "id, name, repo_path, main_branch, created_at, updated_at";

pub fn create_project(
    conn: &Connection,
    id: &str,
    name: &str,
    repo_path: &str,
    main_branch: Option<&str>,
) -> Result<ProjectRow> {
    conn.execute(
        "INSERT INTO projects (id, name, repo_path, main_branch) VALUES (?1, ?2, ?3, ?4)",
        params![id, name, repo_path, main_branch],
    )?;
    get_project(conn, id)?
        .ok_or_else(|| anyhow::anyhow!("project '{id}' missing after insert"))
}

pub fn get_project(conn: &Connection, id: &str) -> Result<Option<ProjectRow>> {
    let sql = format!("SELECT {PROJECT_COLS} FROM projects WHERE id = ?1");
    let row = conn.query_row(&sql, [id], map_project).optional()?;
    Ok(row)
}

pub fn get_project_by_repo_path(conn: &Connection, repo_path: &str) -> Result<Option<ProjectRow>> {
    let sql = format!("SELECT {PROJECT_COLS} FROM projects WHERE repo_path = ?1");
    let row = conn.query_row(&sql, [repo_path], map_project).optional()?;
    Ok(row)
}

pub fn list_projects(conn: &Connection) -> Result<Vec<ProjectRow>> {
    let sql = format!("SELECT {PROJECT_COLS} FROM projects ORDER BY created_at ASC, id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([], map_project)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// 按 repo_path 找到或创建 Project（`repo_path` 在库内唯一）。
pub fn get_or_create_project(
    conn: &Connection,
    new_id: &str,
    name: &str,
    repo_path: &str,
    main_branch: Option<&str>,
) -> Result<ProjectRow> {
    if let Some(existing) = get_project_by_repo_path(conn, repo_path)? {
        return Ok(existing);
    }
    create_project(conn, new_id, name, repo_path, main_branch)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadRow {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub kind: String,
    pub mission_id: Option<String>,
    pub acp_session_id: Option<String>,
    pub profile: Option<String>,
    pub model: Option<String>,
    pub permission_policy: Option<String>,
    pub status: String,
    pub active_mission_id: Option<String>,
    pub last_activity_at: Option<String>,
    pub archived: bool,
    pub created_at: String,
    pub updated_at: String,
}

fn map_thread(row: &rusqlite::Row<'_>) -> rusqlite::Result<ThreadRow> {
    Ok(ThreadRow {
        id: row.get(0)?,
        project_id: row.get(1)?,
        title: row.get(2)?,
        kind: row.get(3)?,
        mission_id: row.get(4)?,
        acp_session_id: row.get(5)?,
        profile: row.get(6)?,
        model: row.get(7)?,
        permission_policy: row.get(8)?,
        status: row.get(9)?,
        active_mission_id: row.get(10)?,
        last_activity_at: row.get(11)?,
        archived: row.get::<_, i64>(12)? != 0,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
    })
}

const THREAD_COLS: &str = "id, project_id, title, kind, mission_id, acp_session_id, profile, model, \
     permission_policy, status, active_mission_id, last_activity_at, archived, created_at, updated_at";

pub struct NewThread<'a> {
    pub id: &'a str,
    pub project_id: &'a str,
    pub title: &'a str,
    pub kind: &'a str,
    pub mission_id: Option<&'a str>,
    pub active_mission_id: Option<&'a str>,
    pub model: Option<&'a str>,
    pub profile: Option<&'a str>,
    pub permission_policy: Option<&'a str>,
}

pub fn create_thread(conn: &Connection, new: &NewThread<'_>) -> Result<ThreadRow> {
    let status = if new.active_mission_id.is_some() {
        "mission_active"
    } else {
        "idle"
    };
    conn.execute(
        "INSERT INTO threads (
            id, project_id, title, kind, mission_id, active_mission_id,
            model, profile, permission_policy, status, last_activity_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, datetime('now'))",
        params![
            new.id,
            new.project_id,
            new.title,
            new.kind,
            new.mission_id,
            new.active_mission_id,
            new.model,
            new.profile,
            new.permission_policy,
            status,
        ],
    )?;
    get_thread(conn, new.id)?.ok_or_else(|| anyhow::anyhow!("thread '{}' missing after insert", new.id))
}

pub fn get_thread(conn: &Connection, id: &str) -> Result<Option<ThreadRow>> {
    let sql = format!("SELECT {THREAD_COLS} FROM threads WHERE id = ?1");
    let row = conn.query_row(&sql, [id], map_thread).optional()?;
    Ok(row)
}

pub fn list_threads(conn: &Connection, project_id: &str) -> Result<Vec<ThreadRow>> {
    let sql = format!(
        "SELECT {THREAD_COLS} FROM threads
         WHERE project_id = ?1 AND archived = 0
         ORDER BY COALESCE(last_activity_at, updated_at) DESC, id ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([project_id], map_thread)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn rename_thread(conn: &Connection, id: &str, title: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE threads SET title = ?2, updated_at = datetime('now') WHERE id = ?1",
        params![id, title],
    )?;
    Ok(n > 0)
}

pub fn archive_thread(conn: &Connection, id: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE threads SET archived = 1, updated_at = datetime('now') WHERE id = ?1",
        [id],
    )?;
    Ok(n > 0)
}

/// 更新 Thread 的 model / profile / permission_policy。
///
/// `None` 表示该字段保持不变；`Some("")` 表示显式清空回默认值。
/// 这样 UI 可以只提交用户改动过的字段，不会把其它设置抹掉。
pub fn update_thread_settings(
    conn: &Connection,
    id: &str,
    model: Option<&str>,
    profile: Option<&str>,
    permission_policy: Option<&str>,
) -> Result<bool> {
    let n = conn.execute(
        "UPDATE threads
         SET model = CASE WHEN ?2 IS NULL THEN model ELSE NULLIF(TRIM(?2), '') END,
             profile = CASE WHEN ?3 IS NULL THEN profile ELSE NULLIF(TRIM(?3), '') END,
             permission_policy = CASE WHEN ?4 IS NULL THEN permission_policy
                                      ELSE NULLIF(TRIM(?4), '') END,
             updated_at = datetime('now')
         WHERE id = ?1",
        params![id, model, profile, permission_policy],
    )?;
    Ok(n > 0)
}

pub fn set_thread_session(conn: &Connection, id: &str, session_id: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE threads SET acp_session_id = ?2, updated_at = datetime('now') WHERE id = ?1",
        params![id, session_id],
    )?;
    Ok(n > 0)
}

pub fn set_thread_status(conn: &Connection, id: &str, status: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE threads
         SET status = ?2, updated_at = datetime('now'), last_activity_at = datetime('now')
         WHERE id = ?1",
        params![id, status],
    )?;
    Ok(n > 0)
}

/// 设置 / 清空 Thread 的活动 Mission；空值时状态回到 `idle`。
pub fn set_thread_active_mission(
    conn: &Connection,
    id: &str,
    active_mission_id: Option<&str>,
) -> Result<bool> {
    let status = if active_mission_id.is_some() {
        "mission_active"
    } else {
        "idle"
    };
    let n = conn.execute(
        "UPDATE threads
         SET active_mission_id = ?2, status = ?3, updated_at = datetime('now'),
             last_activity_at = datetime('now')
         WHERE id = ?1",
        params![id, active_mission_id, status],
    )?;
    Ok(n > 0)
}

pub fn touch_thread(conn: &Connection, id: &str) -> Result<()> {
    conn.execute(
        "UPDATE threads
         SET updated_at = datetime('now'), last_activity_at = datetime('now')
         WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

/// 同一 Thread 当前是否已有活动 Mission（draft / preflight / planned / running）。
pub fn find_active_mission_for_thread(
    conn: &Connection,
    thread_id: &str,
) -> Result<Option<String>> {
    let row = conn
        .query_row(
            "SELECT id FROM missions
             WHERE origin_thread_id = ?1
               AND status IN ('draft', 'preflight', 'planned', 'running')
             ORDER BY created_at DESC, id DESC
             LIMIT 1",
            [thread_id],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    Ok(row)
}

pub fn get_mission_origin_thread(conn: &Connection, mission_id: &str) -> Result<Option<String>> {
    let row = conn
        .query_row(
            "SELECT origin_thread_id FROM missions WHERE id = ?1",
            [mission_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    Ok(row)
}

/// 保证 Mission 已归属 Project 且有归属 Thread（`origin_thread_id` 非空）。
///
/// 幂等：已存在 origin_thread_id 且线程行存在时直接返回；否则复用已有的
/// `kind='mission' AND mission_id=...` 线程，再不行就新建一条 Mission Thread。
/// 返回归属 Thread id。
pub fn ensure_mission_thread(conn: &Connection, mission_id: &str) -> Result<String> {
    let row: Option<(
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = conn
        .query_row(
            "SELECT title, status, repo_path, main_branch, project_id, origin_thread_id
             FROM missions WHERE id = ?1",
            [mission_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?;
    let (title, status, repo_path, main_branch, project_id, origin_thread_id) =
        row.ok_or_else(|| anyhow::anyhow!("mission '{mission_id}' not found"))?;

    let project_id = match project_id {
        Some(p) => p,
        None => {
            let repo_path_trim = repo_path.as_deref().map(str::trim).unwrap_or("");
            let p = if repo_path_trim.is_empty() {
                get_or_create_project(conn, "legacy", "Legacy", "", None)?
            } else {
                let name = if title.trim().is_empty() {
                    "Untitled Project".to_string()
                } else {
                    title.trim().to_string()
                };
                let new_id = uuid::Uuid::new_v4().to_string();
                get_or_create_project(
                    conn,
                    &new_id,
                    &name,
                    repo_path_trim,
                    main_branch.as_deref(),
                )?
            };
            conn.execute(
                "UPDATE missions SET project_id = ?2 WHERE id = ?1",
                params![mission_id, p.id],
            )?;
            p.id
        }
    };

    if let Some(tid) = origin_thread_id.as_deref() {
        if get_thread(conn, tid)?.is_some() {
            return Ok(tid.to_string());
        }
    }

    let existing: Option<String> = conn
        .query_row(
            "SELECT id FROM threads
             WHERE kind = 'mission' AND mission_id = ?1
             ORDER BY created_at ASC, id ASC LIMIT 1",
            [mission_id],
            |r| r.get::<_, String>(0),
        )
        .optional()?;

    let thread_id = match existing {
        Some(id) => id,
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            let is_active = ACTIVE_MISSION_STATUSES.contains(&status.as_str());
            create_thread(
                conn,
                &NewThread {
                    id: &id,
                    project_id: &project_id,
                    title: if title.trim().is_empty() { "Untitled Mission" } else { &title },
                    kind: "mission",
                    mission_id: Some(mission_id),
                    active_mission_id: if is_active { Some(mission_id) } else { None },
                    model: None,
                    profile: None,
                    permission_policy: None,
                },
            )?;
            id
        }
    };

    if origin_thread_id.as_deref() != Some(thread_id.as_str()) {
        conn.execute(
            "UPDATE missions SET origin_thread_id = ?2 WHERE id = ?1",
            params![mission_id, thread_id],
        )?;
    }
    Ok(thread_id)
}

/// Mission 归属的 project_id（可能为 NULL——旧数据或未走 Project 的入口）。
pub fn get_mission_project(conn: &Connection, mission_id: &str) -> Result<Option<String>> {
    let row = conn
        .query_row(
            "SELECT project_id FROM missions WHERE id = ?1",
            [mission_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    Ok(row)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadMessageRow {
    pub id: String,
    pub thread_id: String,
    pub role: String,
    pub kind: String,
    pub content: String,
    pub metadata: String,
    pub created_at: String,
}

fn map_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<ThreadMessageRow> {
    Ok(ThreadMessageRow {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        role: row.get(2)?,
        kind: row.get(3)?,
        content: row.get(4)?,
        metadata: row.get(5)?,
        created_at: row.get(6)?,
    })
}

const MESSAGE_COLS: &str = "id, thread_id, role, kind, content, metadata, created_at";

pub fn insert_thread_message(
    conn: &Connection,
    id: &str,
    thread_id: &str,
    role: &str,
    kind: &str,
    content: &str,
    metadata: Option<&str>,
) -> Result<ThreadMessageRow> {
    conn.execute(
        "INSERT INTO thread_messages (id, thread_id, role, kind, content, metadata)
         VALUES (?1, ?2, ?3, ?4, ?5, COALESCE(?6, '{}'))",
        params![id, thread_id, role, kind, content, metadata],
    )?;
    get_thread_message(conn, id)?
        .ok_or_else(|| anyhow::anyhow!("thread message '{id}' missing after insert"))
}

pub fn get_thread_message(conn: &Connection, id: &str) -> Result<Option<ThreadMessageRow>> {
    let sql = format!("SELECT {MESSAGE_COLS} FROM thread_messages WHERE id = ?1");
    let row = conn.query_row(&sql, [id], map_message).optional()?;
    Ok(row)
}

pub fn list_thread_messages(
    conn: &Connection,
    thread_id: &str,
) -> Result<Vec<ThreadMessageRow>> {
    let sql = format!(
        "SELECT {MESSAGE_COLS} FROM thread_messages
         WHERE thread_id = ?1
         ORDER BY created_at ASC, rowid ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([thread_id], map_message)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Phase 4: 往 mission 的 origin Thread 追加一条摘要级 `mission_event`。
///
/// 只在已存在 origin Thread 时写入（不会为了 legacy mission 反向创建 Thread）。
/// 调用方负责在事务外 `emit("thread-message-created", ...)`。
pub fn append_mission_event_for_mission(
    conn: &Connection,
    mission_id: &str,
    event: &str,
    content: &str,
    metadata: Option<&str>,
) -> Result<Option<ThreadMessageRow>> {
    let thread_id: Option<Option<String>> = conn
        .query_row(
            "SELECT origin_thread_id FROM missions WHERE id = ?1",
            [mission_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?;
    let Some(Some(thread_id)) = thread_id else {
        return Ok(None);
    };
    let id = uuid::Uuid::new_v4().to_string();
    let combined_meta = match metadata {
        Some(raw) if !raw.trim().is_empty() => {
            // 尽量把 event 字段并进 metadata，供 UI 过滤/排序。
            match serde_json::from_str::<serde_json::Value>(raw) {
                Ok(mut value) if value.is_object() => {
                    if let Some(obj) = value.as_object_mut() {
                        obj.insert(
                            "event".to_string(),
                            serde_json::Value::String(event.to_string()),
                        );
                        obj.insert(
                            "mission_id".to_string(),
                            serde_json::Value::String(mission_id.to_string()),
                        );
                    }
                    value.to_string()
                }
                _ => serde_json::json!({ "event": event, "mission_id": mission_id }).to_string(),
            }
        }
        _ => serde_json::json!({ "event": event, "mission_id": mission_id }).to_string(),
    };
    let message = insert_thread_message(
        conn,
        &id,
        &thread_id,
        "system",
        "mission_event",
        content,
        Some(&combined_meta),
    )?;
    touch_thread(conn, &thread_id)?;
    Ok(Some(message))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadHandoffRow {
    pub id: String,
    pub thread_id: String,
    pub mission_id: String,
    pub schema_version: i64,
    pub artifact_json: String,
    pub injected_message_id: Option<String>,
    pub created_at: String,
}

fn map_handoff(row: &rusqlite::Row<'_>) -> rusqlite::Result<ThreadHandoffRow> {
    Ok(ThreadHandoffRow {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        mission_id: row.get(2)?,
        schema_version: row.get(3)?,
        artifact_json: row.get(4)?,
        injected_message_id: row.get(5)?,
        created_at: row.get(6)?,
    })
}

const HANDOFF_COLS: &str =
    "id, thread_id, mission_id, schema_version, artifact_json, injected_message_id, created_at";

pub fn insert_thread_handoff(
    conn: &Connection,
    id: &str,
    thread_id: &str,
    mission_id: &str,
    schema_version: i64,
    artifact_json: &str,
    injected_message_id: Option<&str>,
) -> Result<ThreadHandoffRow> {
    conn.execute(
        "INSERT INTO thread_handoffs
            (id, thread_id, mission_id, schema_version, artifact_json, injected_message_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            id,
            thread_id,
            mission_id,
            schema_version,
            artifact_json,
            injected_message_id
        ],
    )?;
    get_thread_handoff(conn, id)?.ok_or_else(|| anyhow::anyhow!("handoff '{id}' missing after insert"))
}

pub fn get_thread_handoff(conn: &Connection, id: &str) -> Result<Option<ThreadHandoffRow>> {
    let sql = format!("SELECT {HANDOFF_COLS} FROM thread_handoffs WHERE id = ?1");
    let row = conn.query_row(&sql, [id], map_handoff).optional()?;
    Ok(row)
}

pub fn get_latest_handoff_for_thread(
    conn: &Connection,
    thread_id: &str,
) -> Result<Option<ThreadHandoffRow>> {
    let sql = format!(
        "SELECT {HANDOFF_COLS} FROM thread_handoffs
         WHERE thread_id = ?1
         ORDER BY created_at DESC, rowid DESC
         LIMIT 1"
    );
    let row = conn.query_row(&sql, [thread_id], map_handoff).optional()?;
    Ok(row)
}

pub fn get_latest_handoff_for_mission(
    conn: &Connection,
    mission_id: &str,
) -> Result<Option<ThreadHandoffRow>> {
    let sql = format!(
        "SELECT {HANDOFF_COLS} FROM thread_handoffs
         WHERE mission_id = ?1
         ORDER BY created_at DESC, rowid DESC
         LIMIT 1"
    );
    let row = conn.query_row(&sql, [mission_id], map_handoff).optional()?;
    Ok(row)
}

pub fn list_thread_handoffs(
    conn: &Connection,
    thread_id: &str,
) -> Result<Vec<ThreadHandoffRow>> {
    let sql = format!(
        "SELECT {HANDOFF_COLS} FROM thread_handoffs
         WHERE thread_id = ?1
         ORDER BY created_at DESC, rowid DESC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([thread_id], map_handoff)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn set_handoff_injected_message(
    conn: &Connection,
    handoff_id: &str,
    message_id: &str,
) -> Result<bool> {
    let n = conn.execute(
        "UPDATE thread_handoffs SET injected_message_id = ?2 WHERE id = ?1",
        params![handoff_id, message_id],
    )?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        crate::db::migrations_run_on(&conn).unwrap();
        conn
    }

    #[test]
    fn project_thread_message_handoff_roundtrip() {
        let conn = setup();
        let project = get_or_create_project(
            &conn,
            "p1",
            "Demo",
            "/tmp/demo-repo",
            Some("main"),
        )
        .unwrap();
        assert_eq!(project.id, "p1");
        // 同一 repo_path 再来一次返回原 project
        let again = get_or_create_project(&conn, "p2", "Other", "/tmp/demo-repo", None).unwrap();
        assert_eq!(again.id, "p1");

        let thread = create_thread(
            &conn,
            &NewThread {
                id: "th1",
                project_id: "p1",
                title: "First thread",
                kind: "user",
                mission_id: None,
                active_mission_id: None,
                model: None,
                profile: None,
                permission_policy: None,
            },
        )
        .unwrap();
        assert_eq!(thread.status, "idle");

        insert_thread_message(&conn, "tm1", "th1", "user", "text", "hi", None).unwrap();
        insert_thread_message(
            &conn,
            "tm2",
            "th1",
            "assistant",
            "text",
            "hello",
            Some(r#"{"session_id":"s1"}"#),
        )
        .unwrap();
        let msgs = list_thread_messages(&conn, "th1").unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].id, "tm1");
        assert_eq!(msgs[1].metadata, r#"{"session_id":"s1"}"#);

        set_thread_session(&conn, "th1", "sess-abc").unwrap();
        assert_eq!(
            get_thread(&conn, "th1").unwrap().unwrap().acp_session_id.as_deref(),
            Some("sess-abc")
        );

        let handoff = insert_thread_handoff(
            &conn,
            "hd1",
            "th1",
            "m1",
            1,
            r#"{"ok":true}"#,
            None,
        );
        // mission_id 外键要求真实 mission 行
        assert!(handoff.is_err());

        conn.execute(
            "INSERT INTO missions (id, title, status) VALUES ('m1', 'M1', 'completed')",
            [],
        )
        .unwrap();
        let handoff = insert_thread_handoff(
            &conn,
            "hd1",
            "th1",
            "m1",
            1,
            r#"{"ok":true}"#,
            Some("tm2"),
        )
        .unwrap();
        assert_eq!(handoff.mission_id, "m1");
        assert_eq!(
            get_latest_handoff_for_thread(&conn, "th1")
                .unwrap()
                .unwrap()
                .id,
            "hd1"
        );
        assert_eq!(
            get_latest_handoff_for_mission(&conn, "m1")
                .unwrap()
                .unwrap()
                .id,
            "hd1"
        );
        assert_eq!(list_thread_handoffs(&conn, "th1").unwrap().len(), 1);

        rename_thread(&conn, "th1", "Renamed").unwrap();
        assert_eq!(get_thread(&conn, "th1").unwrap().unwrap().title, "Renamed");
        archive_thread(&conn, "th1").unwrap();
        assert!(list_threads(&conn, "p1").unwrap().is_empty());
    }

    #[test]
    fn active_mission_is_unique_per_thread() {
        let conn = setup();
        get_or_create_project(&conn, "p1", "Demo", "/tmp/demo", None).unwrap();
        create_thread(
            &conn,
            &NewThread {
                id: "th1",
                project_id: "p1",
                title: "Thread",
                kind: "user",
                mission_id: None,
                active_mission_id: None,
                model: None,
                profile: None,
                permission_policy: None,
            },
        )
        .unwrap();
        conn.execute(
            "INSERT INTO missions (id, title, status, origin_thread_id)
             VALUES ('m-active', 'Active', 'running', 'th1')",
            [],
        )
        .unwrap();
        assert_eq!(
            find_active_mission_for_thread(&conn, "th1").unwrap().as_deref(),
            Some("m-active")
        );

        conn.execute(
            "UPDATE missions SET status = 'completed' WHERE id = 'm-active'",
            [],
        )
        .unwrap();
        assert!(find_active_mission_for_thread(&conn, "th1").unwrap().is_none());

        set_thread_active_mission(&conn, "th1", Some("m-active")).unwrap();
        let t = get_thread(&conn, "th1").unwrap().unwrap();
        assert_eq!(t.status, "mission_active");
        assert_eq!(t.active_mission_id.as_deref(), Some("m-active"));
        set_thread_active_mission(&conn, "th1", None).unwrap();
        let t = get_thread(&conn, "th1").unwrap().unwrap();
        assert_eq!(t.status, "idle");
        assert!(t.active_mission_id.is_none());
    }

    #[test]
    fn followup_child_mission_reuses_parent_thread() {
        let conn = setup();
        get_or_create_project(&conn, "p1", "Demo", "/tmp/demo", None).unwrap();
        create_thread(
            &conn,
            &NewThread {
                id: "th1",
                project_id: "p1",
                title: "Thread",
                kind: "user",
                mission_id: None,
                active_mission_id: None,
                model: None,
                profile: None,
                permission_policy: None,
            },
        )
        .unwrap();
        conn.execute(
            "INSERT INTO missions (id, title, status, project_id, origin_thread_id)
             VALUES ('m-parent', 'Parent', 'completed', 'p1', 'th1')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO missions
                (id, title, status, project_id, origin_thread_id, parent_mission_id)
             VALUES ('m-child', 'Child', 'draft', 'p1', 'th1', 'm-parent')",
            [],
        )
        .unwrap();

        // 子 mission 的 origin_thread_id 已指向父 thread → 不新建 mission thread
        let thread_id = ensure_mission_thread(&conn, "m-child").unwrap();
        assert_eq!(thread_id, "th1");
        let mission_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM threads WHERE kind = 'mission'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(mission_count, 0);

        // 子 mission 成为该 thread 当前活动 mission
        assert_eq!(
            find_active_mission_for_thread(&conn, "th1")
                .unwrap()
                .as_deref(),
            Some("m-child")
        );
        set_thread_active_mission(&conn, "th1", Some("m-child")).unwrap();
        let t = get_thread(&conn, "th1").unwrap().unwrap();
        assert_eq!(t.status, "mission_active");
        assert_eq!(t.active_mission_id.as_deref(), Some("m-child"));
    }

    #[test]
    fn append_mission_event_writes_to_origin_thread_only() {
        let conn = setup();
        get_or_create_project(&conn, "p1", "Demo", "/tmp/demo", None).unwrap();
        create_thread(
            &conn,
            &NewThread {
                id: "th1",
                project_id: "p1",
                title: "Thread",
                kind: "user",
                mission_id: None,
                active_mission_id: None,
                model: None,
                profile: None,
                permission_policy: None,
            },
        )
        .unwrap();
        conn.execute(
            "INSERT INTO missions (id, title, status, project_id, origin_thread_id)
             VALUES ('m-with-thread', 'With thread', 'running', 'p1', 'th1')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO missions (id, title, status)
             VALUES ('m-legacy', 'Legacy', 'running')",
            [],
        )
        .unwrap();

        let msg = append_mission_event_for_mission(
            &conn,
            "m-with-thread",
            "rework_wave_spawned",
            "Rework wave 1 spawned",
            Some(r#"{"wave":1}"#),
        )
        .unwrap()
        .expect("origin thread should receive mission_event");
        assert_eq!(msg.thread_id, "th1");
        assert_eq!(msg.kind, "mission_event");
        let meta: serde_json::Value = serde_json::from_str(&msg.metadata).unwrap();
        assert_eq!(meta["event"], "rework_wave_spawned");
        assert_eq!(meta["mission_id"], "m-with-thread");
        assert_eq!(meta["wave"], 1);

        let messages = list_thread_messages(&conn, "th1").unwrap();
        assert_eq!(messages.len(), 1);

        // legacy mission 没有 origin thread → 不新建 thread，返回 None。
        let none = append_mission_event_for_mission(
            &conn,
            "m-legacy",
            "mission_started",
            "started",
            None,
        )
        .unwrap();
        assert!(none.is_none());
        let thread_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM threads", [], |r| r.get(0))
            .unwrap();
        assert_eq!(thread_count, 1);
    }

    #[test]
    fn update_thread_settings_keeps_unspecified_fields_and_clears_with_empty() {
        let conn = setup();
        get_or_create_project(&conn, "p1", "Demo", "/tmp/demo", None).unwrap();
        create_thread(
            &conn,
            &NewThread {
                id: "th-settings",
                project_id: "p1",
                title: "Settings",
                kind: "user",
                mission_id: None,
                active_mission_id: None,
                model: Some("model-a"),
                profile: Some("coding"),
                permission_policy: Some("auto_allow"),
            },
        )
        .unwrap();

        // 只改 model：profile / permission 保持不变。
        assert!(update_thread_settings(&conn, "th-settings", Some("model-b"), None, None).unwrap());
        let t = get_thread(&conn, "th-settings").unwrap().unwrap();
        assert_eq!(t.model.as_deref(), Some("model-b"));
        assert_eq!(t.profile.as_deref(), Some("coding"));
        assert_eq!(t.permission_policy.as_deref(), Some("auto_allow"));

        // 空字符串显式清空 model；profile 改为 chat；permission 改为 auto_deny。
        assert!(update_thread_settings(
            &conn,
            "th-settings",
            Some("  "),
            Some("chat"),
            Some("auto_deny")
        )
        .unwrap());
        let t = get_thread(&conn, "th-settings").unwrap().unwrap();
        assert!(t.model.is_none());
        assert_eq!(t.profile.as_deref(), Some("chat"));
        assert_eq!(t.permission_policy.as_deref(), Some("auto_deny"));

        assert!(!update_thread_settings(&conn, "missing", Some("x"), None, None).unwrap());
    }
}
