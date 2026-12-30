//! CodeAgentCLI Desktop Phase 1：Mission 终态 Handoff Artifact 构建与回交 Thread 持久化。
//!
//! 对应 `docs/design/desktop/handoff-artifact.schema.json`（schema_version = 1）。
//! 数据来源全部是现有持久化表：`missions`、`mission_deliveries`、`mission_contracts`、
//! `contract_items`、`merge_records`、`task_defect_reports`、`cost_records`、`mission_reports`。
//!
//! 回交协议（`docs/design/desktop/phase0-ia-state-machine.md` §6.2）：
//! 1. 构建 `HandoffArtifact`（含压缩后的 `context_digest`）；
//! 2. 以 `role='system', kind='handoff'` 插入 `thread_messages`；
//! 3. `thread_handoffs` 落完整 JSON 并记录 `injected_message_id`；
//! 4. 清空 Thread 的 `active_mission_id`（回到 `idle`）。
//!
//! 这是纯 DB 逻辑（`&Connection`），不依赖 Tauri，方便单元测试与在 scheduler 的
//! DB 回调里直接调用。事件发射由调用方（scheduler / commands）负责。

use anyhow::{anyhow, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::agent::delivery::{
    generate_and_persist_degraded_delivery_on_conn, DeliveryItem, DeliveryStatus,
    MissionDeliverySnapshot, ValidationResultStatus,
};
use crate::db::{queries, threads as thread_queries};

pub const HANDOFF_SCHEMA_VERSION: u32 = 1;
pub const HANDOFF_SUMMARY_MAX_CHARS: usize = 600;
pub const HANDOFF_ERROR_SUMMARY_MAX_CHARS: usize = 400;
pub const HANDOFF_DIGEST_MAX_CHARS: usize = 4096;
pub const HANDOFF_VERIFICATION_EXCERPT_MAX_CHARS: usize = 1000;
pub const HANDOFF_NAME_MAX_CHARS: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffMission {
    pub id: String,
    pub title: String,
    /// `completed` | `failed`
    pub status: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffContract {
    pub signed: bool,
    pub signed_at: Option<String>,
    pub budget_usd: Option<f64>,
    pub quality_threshold: Option<f64>,
    pub max_duration_hours: Option<f64>,
    pub scope_summary: Vec<String>,
    pub constraints_summary: Vec<String>,
    pub exclusions_summary: Vec<String>,
    pub assumptions_summary: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffDeliverable {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub title: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub primary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffHowToUse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffChangedFile {
    pub path: String,
    /// `added` | `modified` | `deleted` | `renamed`
    pub change_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additions: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffCommit {
    pub sha: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffChanges {
    pub repo_path: Option<String>,
    pub base_branch: Option<String>,
    pub target_branch: Option<String>,
    /// `merged` | `partial` | `not_merged` | `conflict` | `not_applicable`
    pub merge_status: String,
    pub merged_at: Option<String>,
    pub conflict_files: Vec<String>,
    pub files: Vec<HandoffChangedFile>,
    pub commits: Vec<HandoffCommit>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffVerification {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// `passed` | `failed` | `skipped` | `unknown`
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_excerpt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffDefect {
    pub id: String,
    /// `blocking` | `major` | `minor`
    pub severity: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffArtifacts {
    pub delivery_id: Option<String>,
    pub report_id: Option<String>,
    pub contract_id: Option<String>,
    pub diff_ref: Option<String>,
    pub task_graph: HandoffTaskGraphRef,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffTaskGraphRef {
    pub mission_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct HandoffCost {
    pub total_cost_usd: f64,
    pub total_tokens: i64,
    pub duration_seconds: i64,
    pub agents_count: i64,
    pub tasks_total: i64,
    pub tasks_completed: i64,
    pub tasks_failed: i64,
    pub rework_waves_used: i64,
    pub rework_waves_max: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffInjection {
    /// `auto` | `resume` | `new_session`
    pub mode: String,
    pub message_id: Option<String>,
    pub char_count: Option<i64>,
    pub injected_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffArtifact {
    pub schema_version: u32,
    pub artifact_id: String,
    pub created_at: String,
    pub mission: HandoffMission,
    pub origin_thread_id: String,
    pub parent_mission_id: Option<String>,
    pub summary: String,
    /// `success` | `partial` | `failed` | `cancelled`
    pub outcome: String,
    pub error_summary: Option<String>,
    pub contract: Option<HandoffContract>,
    pub deliverables: Vec<HandoffDeliverable>,
    pub how_to_use: Vec<HandoffHowToUse>,
    pub changes: HandoffChanges,
    pub verification: Vec<HandoffVerification>,
    pub known_limitations: Vec<String>,
    pub open_defects: Vec<HandoffDefect>,
    pub artifacts: HandoffArtifacts,
    pub cost: HandoffCost,
    pub context_digest: String,
    pub suggested_next_actions: Vec<String>,
    pub injection: HandoffInjection,
}

/// 一次 Handoff 持久化产物（调用方用来 emit 事件 / 组装 IPC 响应）。
#[derive(Debug, Clone)]
pub struct PersistedHandoff {
    pub handoff: thread_queries::ThreadHandoffRow,
    pub message: thread_queries::ThreadMessageRow,
    pub artifact: HandoffArtifact,
    /// true = 本次调用新建了 handoff 行与注入消息；false = 复用已有的新鲜 handoff。
    pub created: bool,
}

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

fn non_empty_trim(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

struct MissionHandoffRow {
    title: String,
    description: String,
    status: String,
    total_cost_usd: f64,
    repo_path: Option<String>,
    main_branch: Option<String>,
    parent_mission_id: Option<String>,
    rework_waves_used: i64,
}

fn query_mission(conn: &Connection, mission_id: &str) -> Result<MissionHandoffRow> {
    let row = conn
        .query_row(
            "SELECT title, description, status, total_cost_usd, repo_path, main_branch,
                    parent_mission_id, rework_waves_used
             FROM missions WHERE id = ?1",
            [mission_id],
            |r| {
                Ok(MissionHandoffRow {
                    title: r.get(0)?,
                    description: r.get(1)?,
                    status: r.get(2)?,
                    total_cost_usd: r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                    repo_path: r.get(4)?,
                    main_branch: r.get(5)?,
                    parent_mission_id: r.get(6)?,
                    rework_waves_used: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                })
            },
        )
        .optional()?
        .ok_or_else(|| anyhow!("mission '{mission_id}' not found"))?;
    Ok(row)
}

/// 返回 (snapshot, generation_status)。
///
/// `generation_status == "degraded"` 表示确定性兜底快照（而非模型 curation）；
/// 此时 `snapshot.status == CompletedWithWarnings` 是兜底快照的固定状态，不代表
/// mission 本身有问题，不参与 outcome 降级判断。
fn load_delivery_snapshot(
    conn: &Connection,
    mission_id: &str,
) -> Option<(MissionDeliverySnapshot, String)> {
    let parse = |json: &str| serde_json::from_str::<MissionDeliverySnapshot>(json).ok();
    if let Ok(Some(row)) = queries::get_mission_delivery(conn, mission_id) {
        if let Some(snapshot) = parse(&row.snapshot_json) {
            return Some((snapshot, row.generation_status));
        }
    }
    // 终态 mission 尚未生成 delivery（例如 scheduler 回调顺序或失败路径）：
    // 确定性降级快照兜底，保证 Handoff 一定有交付摘要。
    if generate_and_persist_degraded_delivery_on_conn(conn, mission_id).is_ok() {
        if let Ok(Some(row)) = queries::get_mission_delivery(conn, mission_id) {
            if let Some(snapshot) = parse(&row.snapshot_json) {
                return Some((snapshot, row.generation_status));
            }
        }
    }
    None
}

fn load_contract(conn: &Connection, mission_id: &str) -> Option<(String, HandoffContract)> {
    let row = conn
        .query_row(
            "SELECT id, status, budget_usd, quality_threshold, max_duration_hours, signed_at
             FROM mission_contracts
             WHERE mission_id = ?1
             ORDER BY created_at DESC, rowid DESC
             LIMIT 1",
            [mission_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<f64>>(2)?,
                    r.get::<_, Option<f64>>(3)?,
                    r.get::<_, Option<f64>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()
        .ok()
        .flatten()?;
    let (id, status, budget_usd, quality_threshold, max_duration_hours, signed_at) = row;

    let mut scope = Vec::new();
    let mut constraints = Vec::new();
    let mut exclusions = Vec::new();
    let mut assumptions = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT section, text FROM contract_items
         WHERE contract_id = ?1
         ORDER BY created_at ASC, rowid ASC",
    ) {
        if let Ok(rows) = stmt.query_map([&id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            for row in rows.flatten() {
                let (section, text) = row;
                let text = text.trim().to_string();
                if text.is_empty() {
                    continue;
                }
                match section.as_str() {
                    "scope" => scope.push(text),
                    "constraints" => constraints.push(text),
                    "exclusions" => exclusions.push(text),
                    "assumptions" => assumptions.push(text),
                    _ => {}
                }
            }
        }
    }

    Some((
        id,
        HandoffContract {
            signed: status == "signed",
            signed_at,
            budget_usd,
            quality_threshold,
            max_duration_hours,
            scope_summary: scope,
            constraints_summary: constraints,
            exclusions_summary: exclusions,
            assumptions_summary: assumptions,
        },
    ))
}

fn load_merge_info(
    conn: &Connection,
    mission_id: &str,
    mission_status: &str,
    main_branch: &Option<String>,
) -> (String, Option<String>, Vec<String>, Option<String>) {
    let mut conflict_files: BTreeSet<String> = BTreeSet::new();
    let mut record_count = 0usize;
    let mut last_created_at: Option<String> = None;
    let mut last_target: Option<String> = None;
    if let Ok(mut stmt) = conn.prepare(
        "SELECT conflicted_files, target_branch, created_at
         FROM merge_records
         WHERE mission_id = ?1
         ORDER BY created_at ASC, rowid ASC",
    ) {
        if let Ok(rows) = stmt.query_map([mission_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) {
            for (raw, target, created_at) in rows.flatten() {
                record_count += 1;
                last_created_at = Some(created_at);
                last_target = non_empty_trim(&target);
                if let Ok(files) = serde_json::from_str::<Vec<String>>(&raw) {
                    for f in files {
                        let f = f.trim().to_string();
                        if !f.is_empty() {
                            conflict_files.insert(f);
                        }
                    }
                }
            }
        }
    }

    let merge_status = if mission_status == "failed" && record_count == 0 {
        "not_applicable".to_string()
    } else if record_count == 0 {
        "not_merged".to_string()
    } else if !conflict_files.is_empty() {
        "conflict".to_string()
    } else {
        "merged".to_string()
    };

    let target_branch = main_branch.clone().or(last_target);
    let merged_at = if merge_status == "merged" {
        last_created_at
    } else {
        None
    };
    (
        merge_status,
        merged_at,
        conflict_files.into_iter().collect(),
        target_branch,
    )
}

fn load_open_defects(conn: &Connection, mission_id: &str) -> Vec<HandoffDefect> {
    let mut defects = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT id, severity, description, target_task_id, status
         FROM task_defect_reports
         WHERE mission_id = ?1
           AND status IN ('open', 'accepted')
         ORDER BY CASE severity
                    WHEN 'blocking' THEN 0
                    WHEN 'major' THEN 1
                    ELSE 2
                  END,
                  created_at ASC, rowid ASC",
    ) {
        if let Ok(rows) = stmt.query_map([mission_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        }) {
            for (id, severity, description, target_task_id, status) in rows.flatten() {
                defects.push(HandoffDefect {
                    id,
                    severity,
                    summary: truncate_chars(description.trim(), 300),
                    task_id: target_task_id,
                    status: Some(status),
                });
            }
        }
    }
    defects
}

fn load_error_summary(conn: &Connection, mission_id: &str, status: &str) -> Option<String> {
    if status != "failed" {
        return None;
    }
    let mut lines: Vec<String> = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT title, COALESCE(last_error, '')
         FROM tasks
         WHERE mission_id = ?1
           AND superseded_by IS NULL
           AND status IN ('failed', 'cancelled')
         ORDER BY COALESCE(completed_at, created_at) DESC, rowid DESC
         LIMIT 5",
    ) {
        if let Ok(rows) = stmt.query_map([mission_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            for (title, error) in rows.flatten() {
                let error = error.trim();
                if error.is_empty() {
                    lines.push(format!("{}: failed", title.trim()));
                } else {
                    lines.push(format!("{}: {}", title.trim(), error));
                }
            }
        }
    }
    let text = if lines.is_empty() {
        "Mission ended in failed status before all tasks completed.".to_string()
    } else {
        lines.join("; ")
    };
    Some(truncate_chars(&text, HANDOFF_ERROR_SUMMARY_MAX_CHARS))
}

fn load_costs(
    conn: &Connection,
    mission_id: &str,
    mission: &MissionHandoffRow,
    counts: &queries::ActiveTaskCounts,
    max_rework_waves: u32,
) -> HandoffCost {
    let agents_count: i64 = conn
        .query_row(
            "SELECT COUNT(*)
             FROM agents a
             JOIN tasks t ON t.id = a.task_id
             WHERE t.mission_id = ?1 AND t.superseded_by IS NULL",
            [mission_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let total_tokens: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(c.input_tokens + c.output_tokens), 0)
             FROM cost_records c
             WHERE c.task_id IN (SELECT id FROM tasks WHERE mission_id = ?1)
                OR c.agent_id IN (
                    SELECT a.id FROM agents a
                    JOIN tasks t ON t.id = a.task_id
                    WHERE t.mission_id = ?1
                )",
            [mission_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let duration_seconds: i64 = conn
        .query_row(
            "SELECT COALESCE(
                CAST(ROUND((julianday(updated_at) - julianday(created_at)) * 86400) AS INTEGER),
                0)
             FROM missions WHERE id = ?1",
            [mission_id],
            |r| r.get(0),
        )
        .unwrap_or(0)
        .max(0);

    HandoffCost {
        total_cost_usd: mission.total_cost_usd.max(0.0),
        total_tokens: total_tokens.max(0),
        duration_seconds,
        agents_count: agents_count.max(0),
        tasks_total: counts.total.max(0),
        tasks_completed: counts.completed.max(0),
        tasks_failed: counts.failed_or_cancelled.max(0),
        rework_waves_used: mission.rework_waves_used.max(0),
        rework_waves_max: max_rework_waves as i64,
    }
}

fn deliverable_from_item(item: &DeliveryItem, index: usize) -> HandoffDeliverable {
    let source = serde_json::to_value(item.source)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string));
    let path = item
        .file_paths
        .iter()
        .map(|p| p.trim())
        .find(|p| !p.is_empty())
        .map(str::to_string);
    HandoffDeliverable {
        id: non_empty_trim(&item.id),
        title: non_empty_trim(&item.title).unwrap_or_else(|| "Deliverable".to_string()),
        summary: item.summary.trim().to_string(),
        kind: None,
        path,
        source,
        primary: index == 0,
    }
}

fn verification_from_snapshot(snapshot: &MissionDeliverySnapshot) -> Vec<HandoffVerification> {
    snapshot
        .validation
        .iter()
        .map(|v| {
            let status = match v.status {
                ValidationResultStatus::Passed => "passed",
                ValidationResultStatus::Failed => "failed",
                ValidationResultStatus::NotRun => "skipped",
                ValidationResultStatus::Unknown => "unknown",
            };
            let command = v
                .command
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_string);
            let name = command
                .clone()
                .unwrap_or_else(|| "mission validation".to_string());
            let output_excerpt = non_empty_trim(&v.summary)
                .map(|s| truncate_chars(&s, HANDOFF_VERIFICATION_EXCERPT_MAX_CHARS));
            HandoffVerification {
                name: truncate_chars(&name, HANDOFF_NAME_MAX_CHARS),
                command,
                status: status.to_string(),
                output_excerpt,
            }
        })
        .collect()
}

fn build_context_digest(
    artifact: &HandoffArtifact,
    repo_path: &Option<String>,
    base_branch: &Option<String>,
    failed_tasks: i64,
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Mission \"{}\" {} — outcome: {} ({}/{} active tasks completed, {} failed; merge: {}).\n",
        artifact.mission.title.trim(),
        artifact.mission.status,
        artifact.outcome,
        artifact.cost.tasks_completed,
        artifact.cost.tasks_total,
        failed_tasks,
        artifact.changes.merge_status,
    ));
    if !artifact.summary.trim().is_empty() {
        out.push_str(&format!("Summary: {}\n", artifact.summary.trim()));
    }
    if let Some(err) = artifact.error_summary.as_deref() {
        out.push_str(&format!("Failure summary: {err}\n"));
    }
    if let Some(repo) = repo_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "Repo: {} (branch {})\n",
            repo,
            base_branch.as_deref().unwrap_or("unknown")
        ));
    }
    if !artifact.deliverables.is_empty() {
        let items: Vec<String> = artifact
            .deliverables
            .iter()
            .take(8)
            .map(|d| {
                let mut s = d.title.clone();
                if let Some(path) = d.path.as_deref() {
                    s.push_str(&format!(" -> {path}"));
                }
                s
            })
            .collect();
        out.push_str(&format!("Deliverables: {}\n", items.join("; ")));
    }
    if !artifact.verification.is_empty() {
        let items: Vec<String> = artifact
            .verification
            .iter()
            .take(6)
            .map(|v| format!("[{}] {}", v.status, v.name))
            .collect();
        out.push_str(&format!("Verification: {}\n", items.join("; ")));
    }
    if !artifact.known_limitations.is_empty() {
        let items: Vec<String> = artifact
            .known_limitations
            .iter()
            .take(5)
            .map(|s| s.trim().to_string())
            .collect();
        out.push_str(&format!("Known limitations: {}\n", items.join("; ")));
    }
    if !artifact.open_defects.is_empty() {
        let items: Vec<String> = artifact
            .open_defects
            .iter()
            .take(5)
            .map(|d| format!("[{}] {}", d.severity, d.summary))
            .collect();
        out.push_str(&format!("Open defects: {}\n", items.join("; ")));
    }
    if !artifact.changes.conflict_files.is_empty() {
        out.push_str(&format!(
            "Merge conflicts: {}\n",
            artifact.changes.conflict_files.join(", ")
        ));
    }
    out.push_str(&format!(
        "Cost: ${:.2}, {} tokens, {}s, {} agents, rework waves {}/{}.\n",
        artifact.cost.total_cost_usd,
        artifact.cost.total_tokens,
        artifact.cost.duration_seconds,
        artifact.cost.agents_count,
        artifact.cost.rework_waves_used,
        artifact.cost.rework_waves_max,
    ));
    if !artifact.suggested_next_actions.is_empty() {
        out.push_str(&format!(
            "Suggested next actions: {}\n",
            artifact.suggested_next_actions.join("; ")
        ));
    }
    out.push_str(
        "Continue from these results in this thread: answer questions or perform follow-up edits \
         directly; escalate to a new mission only when the work is large.\n",
    );
    truncate_chars(&out, HANDOFF_DIGEST_MAX_CHARS)
}

fn suggested_next_actions(
    status: &str,
    outcome: &str,
    has_open_defects: bool,
    failed_tasks: i64,
) -> Vec<String> {
    let mut actions: Vec<String> = Vec::new();
    if status == "failed" {
        actions.push("Inspect failed tasks and error details".to_string());
        actions.push("Restart the mission or resume with a smaller scope".to_string());
    } else if outcome == "partial" || has_open_defects || failed_tasks > 0 {
        actions.push("Review open defects and verification failures".to_string());
        actions.push("Apply follow-up fixes in this thread or start a scoped mission".to_string());
    } else {
        actions.push("Review the delivered changes and ask follow-up questions".to_string());
        actions.push("Request small edits directly in this thread".to_string());
    }
    actions.push("Start a follow-up mission if the next change is large".to_string());
    actions
}

/// 构建 Handoff Artifact（纯读取 + 必要的降级 delivery 生成 + 保证 origin_thread_id）。
///
/// `message_id` 为即将注入 `thread_messages` 的消息 id（可为 None，仅构建不落库时用）。
pub fn build_handoff_artifact_on_conn(
    conn: &Connection,
    mission_id: &str,
    artifact_id: &str,
    message_id: Option<&str>,
    max_rework_waves: u32,
) -> Result<HandoffArtifact> {
    let mission = query_mission(conn, mission_id)?;
    if !matches!(mission.status.as_str(), "completed" | "failed") {
        return Err(anyhow!(
            "Mission '{}' is not terminal (status: {}); handoff requires completed or failed",
            mission_id,
            mission.status
        ));
    }

    let origin_thread_id = thread_queries::ensure_mission_thread(conn, mission_id)?;

    let snapshot_info = load_delivery_snapshot(conn, mission_id);
    let snapshot = snapshot_info.as_ref().map(|(s, _)| s);
    let snapshot_generation_status = snapshot_info.as_ref().map(|(_, g)| g.as_str());
    let contract_row = load_contract(conn, mission_id);
    let contract_id = contract_row.as_ref().map(|(id, _)| id.clone());
    let contract = contract_row.map(|(_, c)| c);
    let counts = queries::count_active_tasks_by_status(conn, mission_id).unwrap_or(
        queries::ActiveTaskCounts {
            total: 0,
            completed: 0,
            failed_or_cancelled: 0,
            running: 0,
            ready: 0,
            pending: 0,
        },
    );
    let open_defects = load_open_defects(conn, mission_id);
    let error_summary = load_error_summary(conn, mission_id, &mission.status);
    let (merge_status, merged_at, conflict_files, target_branch) = load_merge_info(
        conn,
        mission_id,
        &mission.status,
        &mission.main_branch,
    );

    let deliverables: Vec<HandoffDeliverable> = snapshot
        .as_ref()
        .map(|s| {
            s.items
                .iter()
                .enumerate()
                .map(|(i, item)| deliverable_from_item(item, i))
                .collect()
        })
        .unwrap_or_default();
    let how_to_use: Vec<HandoffHowToUse> = snapshot
        .as_ref()
        .map(|s| {
            s.how_to_use
                .iter()
                .map(|step| HandoffHowToUse {
                    title: non_empty_trim(&step.title),
                    detail: step.detail.trim().to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    let verification = snapshot
        .as_ref()
        .map(|s| verification_from_snapshot(s))
        .unwrap_or_default();
    let known_limitations: Vec<String> = snapshot
        .as_ref()
        .map(|s| {
            s.caveats
                .iter()
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let mut summary = snapshot
        .as_ref()
        .map(|s| s.overview.summary.trim().to_string())
        .unwrap_or_default();
    if summary.is_empty() {
        summary = if mission.status == "completed" {
            format!(
                "{} completed ({}/{} active tasks completed; merge: {}).",
                mission.title.trim(),
                counts.completed,
                counts.total,
                merge_status
            )
        } else {
            format!(
                "{} failed ({}/{} active tasks completed).",
                mission.title.trim(),
                counts.completed,
                counts.total
            )
        };
    }
    summary = truncate_chars(&summary, HANDOFF_SUMMARY_MAX_CHARS);

    let has_open_defects = !open_defects.is_empty();
    // 降级（degraded）快照的 CompletedWithWarnings 是固定状态，不参与 outcome 降级。
    let snapshot_warned = snapshot_generation_status != Some("degraded")
        && snapshot
            .as_ref()
            .map(|s| matches!(s.status, DeliveryStatus::CompletedWithWarnings))
            .unwrap_or(false);

    let outcome = if mission.status == "completed" {
        if has_open_defects || snapshot_warned || merge_status == "conflict" || merge_status == "partial" {
            "partial"
        } else {
            "success"
        }
    } else if counts.completed > 0 {
        "partial"
    } else {
        "failed"
    }
    .to_string();

    let report_id = queries::get_mission_report_by_mission(conn, mission_id)
        .ok()
        .flatten()
        .map(|r| r.id);
    let delivery_id = queries::get_mission_delivery(conn, mission_id)
        .ok()
        .flatten()
        .map(|_| mission_id.to_string());

    let cost = load_costs(conn, mission_id, &mission, &counts, max_rework_waves);

    let artifacts = HandoffArtifacts {
        delivery_id,
        report_id,
        contract_id,
        diff_ref: Some(format!("{mission_id}:diff")),
        task_graph: HandoffTaskGraphRef {
            mission_id: mission_id.to_string(),
        },
    };

    let changes = HandoffChanges {
        repo_path: mission.repo_path.clone().and_then(|p| non_empty_trim(&p)),
        base_branch: mission.main_branch.clone().and_then(|b| non_empty_trim(&b)),
        target_branch,
        merge_status,
        merged_at,
        conflict_files,
        files: Vec::new(),
        commits: Vec::new(),
    };

    let next_actions = suggested_next_actions(
        &mission.status,
        &outcome,
        has_open_defects,
        counts.failed_or_cancelled,
    );

    let created_at = chrono::Utc::now().to_rfc3339();
    let mut artifact = HandoffArtifact {
        schema_version: HANDOFF_SCHEMA_VERSION,
        artifact_id: artifact_id.to_string(),
        created_at: created_at.clone(),
        mission: HandoffMission {
            id: mission_id.to_string(),
            title: mission.title.trim().to_string(),
            status: mission.status.clone(),
            description: mission.description.trim().to_string(),
        },
        origin_thread_id,
        parent_mission_id: mission.parent_mission_id.clone(),
        summary,
        outcome,
        error_summary,
        contract,
        deliverables,
        how_to_use,
        changes,
        verification,
        known_limitations,
        open_defects,
        artifacts,
        cost,
        context_digest: String::new(),
        suggested_next_actions: next_actions,
        injection: HandoffInjection {
            mode: "auto".to_string(),
            message_id: message_id.map(str::to_string),
            char_count: None,
            injected_at: Some(created_at),
        },
    };

    let failed_tasks = counts.failed_or_cancelled;
    let digest = build_context_digest(
        &artifact,
        &mission.repo_path,
        &mission.main_branch,
        failed_tasks,
    );
    artifact.injection.char_count = Some(digest.chars().count() as i64);
    artifact.context_digest = digest;
    Ok(artifact)
}

/// 判断某个 mission 的最新 handoff 是否仍然新鲜（其 created_at >= mission.updated_at）。
fn latest_handoff_is_fresh(
    conn: &Connection,
    handoff: &thread_queries::ThreadHandoffRow,
    mission_id: &str,
) -> bool {
    conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM thread_handoffs h
            WHERE h.id = ?1
              AND h.created_at >= COALESCE(
                  (SELECT updated_at FROM missions WHERE id = ?2),
                  h.created_at
              )
        )",
        params![handoff.id, mission_id],
        |r| r.get::<_, i64>(0),
    )
    .map(|v| v != 0)
    .unwrap_or(false)
}

fn existing_persisted_handoff(
    conn: &Connection,
    handoff: thread_queries::ThreadHandoffRow,
) -> Result<PersistedHandoff> {
    let artifact: HandoffArtifact = serde_json::from_str(&handoff.artifact_json)
        .map_err(|e| anyhow!("existing handoff artifact JSON is invalid: {e}"))?;
    let message = match handoff.injected_message_id.as_deref() {
        Some(msg_id) => thread_queries::get_thread_message(conn, msg_id)?
            .ok_or_else(|| anyhow!("existing handoff references missing message '{msg_id}'"))?,
        None => return Err(anyhow!("existing handoff has no injected_message_id")),
    };
    Ok(PersistedHandoff {
        handoff,
        message,
        artifact,
        created: false,
    })
}

/// 生成并持久化 Mission 终态 Handoff（幂等）。
///
/// - 已存在同 mission 且 `created_at >= mission.updated_at` 的最新 handoff 时直接复用
///   （`force = true` 可强制重建）；
/// - 新生成：插入 `thread_messages`（role=system, kind=handoff）+ `thread_handoffs`，
///   并把 Thread 的活动 mission 清空（回到 idle）。
///
/// 注意：若调用方已有事务连接，这里不主动开事务（保持可在既有 `with_conn` 内复用）。
pub fn generate_and_persist_handoff_on_conn(
    conn: &Connection,
    mission_id: &str,
    max_rework_waves: u32,
    force: bool,
) -> Result<PersistedHandoff> {
    let mission = query_mission(conn, mission_id)?;
    if !matches!(mission.status.as_str(), "completed" | "failed") {
        return Err(anyhow!(
            "Mission '{}' is not terminal (status: {}); cannot hand off",
            mission_id,
            mission.status
        ));
    }
    let thread_id = thread_queries::ensure_mission_thread(conn, mission_id)?;

    if !force {
        if let Some(existing) = thread_queries::get_latest_handoff_for_mission(conn, mission_id)? {
            if latest_handoff_is_fresh(conn, &existing, mission_id)
                && existing.thread_id == thread_id
            {
                if let Ok(persisted) = existing_persisted_handoff(conn, existing) {
                    return Ok(persisted);
                }
            }
        }
    }

    let artifact_id = format!("hd_{}", uuid::Uuid::new_v4());
    let message_id = uuid::Uuid::new_v4().to_string();
    let artifact = build_handoff_artifact_on_conn(
        conn,
        mission_id,
        &artifact_id,
        Some(&message_id),
        max_rework_waves,
    )?;

    let metadata = serde_json::json!({
        "artifact_id": artifact.artifact_id,
        "mission_id": mission_id,
        "status": artifact.mission.status,
        "outcome": artifact.outcome,
        "handoff_schema_version": artifact.schema_version,
        "artifact_refs": {
            "delivery_id": artifact.artifacts.delivery_id,
            "report_id": artifact.artifacts.report_id,
            "contract_id": artifact.artifacts.contract_id,
        },
    })
    .to_string();

    let message = thread_queries::insert_thread_message(
        conn,
        &message_id,
        &thread_id,
        "system",
        "handoff",
        &artifact.context_digest,
        Some(&metadata),
    )?;

    let handoff_id = format!("thd_{}", uuid::Uuid::new_v4());
    let artifact_json = serde_json::to_string(&artifact)?;
    let handoff = thread_queries::insert_thread_handoff(
        conn,
        &handoff_id,
        &thread_id,
        mission_id,
        HANDOFF_SCHEMA_VERSION as i64,
        &artifact_json,
        Some(&message_id),
    )?;

    // 终态回交：Thread 不再有活动 mission，状态回到 idle。
    let active_mission_id: Option<String> = thread_queries::get_thread(conn, &thread_id)?
        .and_then(|t| t.active_mission_id);
    if active_mission_id.as_deref() == Some(mission_id) {
        thread_queries::set_thread_active_mission(conn, &thread_id, None)?;
    } else {
        thread_queries::touch_thread(conn, &thread_id)?;
    }

    Ok(PersistedHandoff {
        handoff,
        message,
        artifact,
        created: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::migrations_run_on;

    fn setup() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        migrations_run_on(&conn).unwrap();
        conn
    }

    fn insert_mission(conn: &Connection, id: &str, title: &str, status: &str, repo: Option<&str>) {
        conn.execute(
            "INSERT INTO missions (id, title, description, status, total_cost_usd, repo_path, main_branch)
             VALUES (?1, ?2, 'Ship feature', ?3, 1.25, ?4, 'main')",
            params![id, title, status, repo],
        )
        .unwrap();
    }

    fn seed_contract(conn: &Connection, mission_id: &str) {
        conn.execute(
            "INSERT INTO mission_contracts
                (id, mission_id, status, budget_usd, quality_threshold, max_duration_hours, signed_at)
             VALUES ('c1', ?1, 'signed', 5.0, 0.8, 2.0, '2026-12-29 10:00:00')",
            [mission_id],
        )
        .unwrap();
        for (id, section, text) in [
            ("ci1", "scope", "Add login page"),
            ("ci2", "scope", "Add logout"),
            ("ci3", "constraints", "No new deps"),
            ("ci4", "exclusions", "No mobile"),
            ("ci5", "assumptions", "App runs locally"),
        ] {
            conn.execute(
                "INSERT INTO contract_items (id, contract_id, section, text) VALUES (?1, 'c1', ?2, ?3)",
                params![id, section, text],
            )
            .unwrap();
        }
    }

    fn seed_task_and_agent(conn: &Connection, mission_id: &str, task_id: &str, status: &str) {
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, status) VALUES (?1, ?2, 'Task', ?3)",
            params![task_id, mission_id, status],
        )
        .unwrap();
        let agent_id = format!("a-{task_id}");
        conn.execute(
            "INSERT INTO agents (id, name, task_id, status) VALUES (?1, 'Agent', ?2, 'completed')",
            params![agent_id, task_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cost_records (id, agent_id, task_id, model, input_tokens, output_tokens, cost_usd)
             VALUES (?1, ?2, ?3, 'm', 100, 50, 0.5)",
            params![format!("cr-{task_id}"), agent_id, task_id],
        )
        .unwrap();
    }

    #[test]
    fn builds_success_artifact_with_delivery_contract_cost() {
        let conn = setup();
        insert_mission(&conn, "m1", "Login feature", "completed", Some("/tmp/repo"));
        seed_contract(&conn, "m1");
        seed_task_and_agent(&conn, "m1", "t1", "completed");
        conn.execute(
            "INSERT INTO merge_records
                (id, mission_id, source_branch, target_branch, strategy_attempted, final_strategy, conflicted_files, created_at)
             VALUES ('mr1', 'm1', 'agent/t1', 'main', 'merge', 'merge', '[]', '2026-12-29 10:05:00')",
            [],
        )
        .unwrap();
        // deterministic delivery snapshot
        generate_and_persist_degraded_delivery_on_conn(&conn, "m1").unwrap();

        let artifact = build_handoff_artifact_on_conn(&conn, "m1", "hd_test", Some("tm1"), 2).unwrap();
        assert_eq!(artifact.schema_version, 1);
        assert_eq!(artifact.mission.status, "completed");
        assert_eq!(artifact.outcome, "success");
        assert_eq!(artifact.changes.merge_status, "merged");
        assert_eq!(artifact.changes.merged_at.as_deref(), Some("2026-12-29 10:05:00"));
        assert_eq!(artifact.cost.tasks_total, 1);
        assert_eq!(artifact.cost.tasks_completed, 1);
        assert_eq!(artifact.cost.total_tokens, 150);
        assert_eq!(artifact.cost.agents_count, 1);
        assert_eq!(artifact.cost.total_cost_usd, 1.25);
        assert_eq!(artifact.cost.rework_waves_max, 2);
        let contract = artifact.contract.as_ref().expect("contract present");
        assert!(contract.signed);
        assert_eq!(contract.scope_summary.len(), 2);
        assert_eq!(contract.constraints_summary, vec!["No new deps".to_string()]);
        assert_eq!(contract.exclusions_summary, vec!["No mobile".to_string()]);
        assert_eq!(contract.assumptions_summary, vec!["App runs locally".to_string()]);
        assert_eq!(artifact.artifacts.contract_id.as_deref(), Some("c1"));
        assert!(artifact.artifacts.delivery_id.is_some());
        assert!(artifact.context_digest.chars().count() <= HANDOFF_DIGEST_MAX_CHARS);
        assert_eq!(artifact.injection.mode, "auto");
        assert_eq!(artifact.injection.message_id.as_deref(), Some("tm1"));
        assert!(artifact.origin_thread_id.len() > 0);
        // schema constraints
        assert!(artifact.summary.chars().count() <= HANDOFF_SUMMARY_MAX_CHARS);
    }

    #[test]
    fn failed_mission_has_error_summary_and_outcome_failed() {
        let conn = setup();
        insert_mission(&conn, "m1", "Broken", "failed", Some("/tmp/repo"));
        seed_task_and_agent(&conn, "m1", "t1", "failed");
        conn.execute(
            "UPDATE tasks SET last_error = 'timeout: exceeded 300s' WHERE id = 't1'",
            [],
        )
        .unwrap();

        let artifact = build_handoff_artifact_on_conn(&conn, "m1", "hd_f", None, 0).unwrap();
        assert_eq!(artifact.outcome, "failed");
        assert_eq!(artifact.changes.merge_status, "not_applicable");
        let err = artifact.error_summary.expect("error summary");
        assert!(err.contains("timeout"));
        assert!(artifact.suggested_next_actions.iter().any(|a| a.contains("failed")));
    }

    #[test]
    fn open_defects_degrade_outcome_to_partial() {
        let conn = setup();
        insert_mission(&conn, "m1", "Partial", "completed", Some("/tmp/repo"));
        seed_task_and_agent(&conn, "m1", "t1", "completed");
        conn.execute(
            "INSERT INTO task_defect_reports
                (id, mission_id, target_task_id, source, severity, description, status)
             VALUES ('d1', 'm1', 't1', 'human', 'major', 'Missing edge case', 'open')",
            [],
        )
        .unwrap();

        let artifact = build_handoff_artifact_on_conn(&conn, "m1", "hd_p", None, 1).unwrap();
        assert_eq!(artifact.outcome, "partial");
        assert_eq!(artifact.open_defects.len(), 1);
        assert_eq!(artifact.open_defects[0].severity, "major");
        assert!(artifact.context_digest.contains("Open defects"));
    }

    #[test]
    fn non_terminal_mission_is_rejected() {
        let conn = setup();
        insert_mission(&conn, "m1", "Running", "running", Some("/tmp/repo"));
        let err = build_handoff_artifact_on_conn(&conn, "m1", "hd", None, 0).unwrap_err();
        assert!(err.to_string().contains("not terminal"));
    }

    #[test]
    fn persist_handoff_inserts_message_handoff_and_idles_thread() {
        let conn = setup();
        insert_mission(&conn, "m1", "Login", "completed", Some("/tmp/repo"));
        seed_task_and_agent(&conn, "m1", "t1", "completed");
        let thread_id = thread_queries::ensure_mission_thread(&conn, "m1").unwrap();
        let t = thread_queries::get_thread(&conn, &thread_id).unwrap().unwrap();
        assert_eq!(t.status, "idle");

        // 模拟运行中的 Thread
        conn.execute(
            "UPDATE threads SET status = 'mission_active', active_mission_id = 'm1' WHERE id = ?1",
            [&thread_id],
        )
        .unwrap();

        let persisted = generate_and_persist_handoff_on_conn(&conn, "m1", 2, false).unwrap();
        assert_eq!(persisted.handoff.thread_id, thread_id);
        assert_eq!(persisted.handoff.mission_id, "m1");
        assert_eq!(persisted.handoff.schema_version, 1);
        assert_eq!(
            persisted.handoff.injected_message_id.as_deref(),
            Some(persisted.message.id.as_str())
        );
        assert_eq!(persisted.message.role, "system");
        assert_eq!(persisted.message.kind, "handoff");
        let parsed: HandoffArtifact = serde_json::from_str(&persisted.handoff.artifact_json).unwrap();
        assert_eq!(parsed.artifact_id, persisted.artifact.artifact_id);
        let t = thread_queries::get_thread(&conn, &thread_id).unwrap().unwrap();
        assert_eq!(t.status, "idle");
        assert!(t.active_mission_id.is_none());

        // 幂等：第二次不新建 message/handoff
        let again = generate_and_persist_handoff_on_conn(&conn, "m1", 2, false).unwrap();
        assert_eq!(again.handoff.id, persisted.handoff.id);
        assert_eq!(again.message.id, persisted.message.id);
        let msg_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ?1 AND kind = 'handoff'",
                [&thread_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(msg_count, 1);

        // force 重建生成新行
        let forced = generate_and_persist_handoff_on_conn(&conn, "m1", 2, true).unwrap();
        assert_ne!(forced.handoff.id, persisted.handoff.id);
    }

    #[test]
    fn origin_thread_receives_handoff_and_returns_to_idle() {
        // Phase 1 acceptance: Thread → Mission → back to Thread without UI.
        let conn = setup();
        let project = thread_queries::get_or_create_project(
            &conn,
            "p1",
            "repo",
            "/tmp/repo",
            Some("main"),
        )
        .unwrap();
        insert_mission(&conn, "m1", "Ship login", "completed", Some("/tmp/repo"));
        seed_task_and_agent(&conn, "m1", "t1", "completed");
        thread_queries::create_thread(
            &conn,
            &thread_queries::NewThread {
                id: "t-origin",
                project_id: &project.id,
                title: "Main thread",
                kind: "user",
                mission_id: None,
                active_mission_id: Some("m1"),
                model: None,
                profile: None,
                permission_policy: None,
            },
        )
        .unwrap();
        conn.execute(
            "UPDATE missions SET project_id = 'p1', origin_thread_id = 't-origin' WHERE id = 'm1'",
            [],
        )
        .unwrap();

        let persisted = generate_and_persist_handoff_on_conn(&conn, "m1", 0, false).unwrap();
        assert_eq!(persisted.handoff.thread_id, "t-origin");
        assert_eq!(persisted.message.thread_id, "t-origin");
        assert_eq!(persisted.artifact.origin_thread_id, "t-origin");
        assert_eq!(persisted.artifact.mission.id, "m1");

        let thread = thread_queries::get_thread(&conn, "t-origin")
            .unwrap()
            .unwrap();
        assert_eq!(thread.status, "idle");
        assert!(thread.active_mission_id.is_none());

        // 不额外创建 mission thread；handoff 直接落回 origin Thread。
        let thread_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM threads", [], |r| r.get(0))
            .unwrap();
        assert_eq!(thread_count, 1);
    }

    #[test]
    fn summary_and_digest_are_truncated_to_schema_limits() {
        let conn = setup();
        insert_mission(&conn, "m1", "Login", "completed", Some("/tmp/repo"));
        let long = "x".repeat(2000);
        conn.execute(
            "UPDATE missions SET description = ?1 WHERE id = 'm1'",
            [&long],
        )
        .unwrap();
        // Big delivery snapshot summary
        let snapshot = MissionDeliverySnapshot {
            schema_version: 1,
            mission_id: "m1".to_string(),
            status: DeliveryStatus::Completed,
            confidence: crate::agent::delivery::DeliveryConfidence::High,
            overview: crate::agent::delivery::DeliveryOverview {
                title: "Login".to_string(),
                summary: long.clone(),
                status: DeliveryStatus::Completed,
                confidence: crate::agent::delivery::DeliveryConfidence::High,
            },
            items: vec![],
            how_to_use: vec![],
            validation: vec![],
            changes: vec![],
            caveats: vec!["c".repeat(900)],
            next_steps: vec![],
        };
        let json = serde_json::to_string(&snapshot).unwrap();
        queries::upsert_mission_delivery(
            &conn,
            "m1",
            1,
            &json,
            "generated",
            None,
            "[]",
            "[]",
            false,
        )
        .unwrap();

        let artifact = build_handoff_artifact_on_conn(&conn, "m1", "hd_long", None, 0).unwrap();
        assert_eq!(artifact.summary.chars().count(), HANDOFF_SUMMARY_MAX_CHARS);
        assert!(artifact.context_digest.chars().count() <= HANDOFF_DIGEST_MAX_CHARS);
    }

    #[test]
    fn ensure_mission_thread_is_idempotent() {
        let conn = setup();
        // 没有 repo_path 的旧 mission 走 legacy Project
        conn.execute(
            "INSERT INTO missions (id, title, status) VALUES ('m_legacy', 'Old', 'completed')",
            [],
        )
        .unwrap();
        let t1 = thread_queries::ensure_mission_thread(&conn, "m_legacy").unwrap();
        let t2 = thread_queries::ensure_mission_thread(&conn, "m_legacy").unwrap();
        assert_eq!(t1, t2);
        let thread = thread_queries::get_thread(&conn, &t1).unwrap().unwrap();
        assert_eq!(thread.kind, "mission");
        assert_eq!(thread.mission_id.as_deref(), Some("m_legacy"));
        let project = thread_queries::get_project(&conn, &thread.project_id).unwrap().unwrap();
        assert_eq!(project.id, "legacy");
    }
}
