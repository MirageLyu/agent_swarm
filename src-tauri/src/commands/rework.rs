//! 返工闭环与探查缓存的 IPC 层（迁移 044 / 045）。
//!
//! 这里只有第四条触发通道（人工）和若干只读/管理命令。前三条通道分别长在
//! `tools/executor.rs`（下游 agent 上报）、`agent/evaluator.rs`（评分门禁）、
//! `agent/scheduler.rs`（merge 冲突与 verify 失败归因）里。
//!
//! **四条通道共同的纪律：只插一行 `task_defect_reports(status='open')`，
//! 绝不自己展开。** 展开只发生在 scheduler poll 第 0 步——那是全 mission
//! 唯一的单线程决策点，把它交出去就得重新论证并发下的克隆一致性。
//! 所以下面这个 `request_task_rework` 看起来"什么也没做"，这是设计而非偷懒。

use tauri::{Emitter, Manager};
use uuid::Uuid;

use crate::commands::ConfigManager;
use crate::db::{Database, queries};

// ---------------------------------------------------------------------------
// 人工触发
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestReworkPayload {
    pub task_id: String,
    /// 返工理由。会原样进入克隆节点 prompt 的 `[Rework Context]` 段，
    /// 所以它是写给 agent 看的，不是写给日志看的。
    pub description: String,
    /// `blocking` | `major` | `minor`。`minor` 只记录不展开（与自动通道同规则）。
    #[serde(default)]
    pub severity: Option<String>,
    /// 复现步骤 / 报错 / `file:line`。人工通道允许留空——用户在 UI 上看得见
    /// 现场，不该被迫复述一遍；agent 通道则强制必填，防空口投诉。
    #[serde(default)]
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestReworkResponse {
    pub defect_id: String,
    /// 命中去重时为 `true`，`defect_id` 指向已存在的那条。
    pub deduplicated: bool,
    /// 预算提示，用于 UI 上的 "This will use rework wave 3 of 5"。
    pub waves_used: i64,
    pub max_waves: i64,
}

const VALID_SEVERITIES: [&str; 3] = ["blocking", "major", "minor"];

/// 人工返工通道。前端 `ReworkRequestDialog` 的提交入口。
///
/// 前置校验只挡"提交了必然被拒"的四种情况，让用户当场看到原因，而不是提交
/// 成功、几秒后在 defect 面板里看到一条 rejected：
///   - 特性开关关着 —— 插进去也没人消费，会永远躺在 open 里，反而卡住 terminal 判定
///   - 目标已被 supersede —— 该返工的是取代它的那个节点
///   - 目标还是 `pending`（I5）—— 它压根没跑过，改依赖或直接编辑即可
///   - mission 已终态 —— 没有下一个 poll 来展开它，请求会石沉大海
///
/// 预算与迭代上限**不在这里挡**：它们由 `expand_rework_wave` 统一裁决，
/// 两处各判一次迟早会判出分歧。这里只把当前用量回给 UI 做提示。
#[tauri::command]
pub fn request_task_rework(
    app: tauri::AppHandle,
    payload: RequestReworkPayload,
) -> Result<RequestReworkResponse, String> {
    let config = app.state::<ConfigManager>().get_config_snapshot();
    if !config.enable_rework_loop {
        return Err("Rework loop is disabled in settings".to_string());
    }

    let description = payload.description.trim().to_string();
    if description.is_empty() {
        return Err("A rework reason is required".to_string());
    }
    let severity = payload
        .severity
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("blocking")
        .to_string();
    if !VALID_SEVERITIES.contains(&severity.as_str()) {
        return Err(format!(
            "Invalid severity '{severity}' (expected blocking, major or minor)"
        ));
    }
    let evidence = payload
        .evidence
        .unwrap_or_default()
        .trim()
        .chars()
        .take(8000)
        .collect::<String>();

    let db = app.state::<Database>();
    let max_waves = config.max_total_rework_waves as i64;

    let response = db
        .with_conn(|conn| {
            let (mission_id, status, superseded_by, mission_status) = conn.query_row(
                "SELECT t.mission_id, t.status, t.superseded_by, m.status
                 FROM tasks t JOIN missions m ON m.id = t.mission_id
                 WHERE t.id = ?1",
                [&payload.task_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )?;

            if let Some(newer) = superseded_by {
                anyhow::bail!(
                    "This task has already been superseded by {newer}. Request rework on the \
                     current attempt instead."
                );
            }
            if status == "pending" {
                anyhow::bail!(
                    "This task has not run yet — edit it or its dependencies directly instead \
                     of requesting rework."
                );
            }
            // 展开只发生在 scheduler poll 里，而终态 mission 不再被 poll。少了这道
            // 门，交付完成后提交的返工请求会静静躺在 `open` 里永不展开——用户看到
            // "已受理"，然后什么都不会发生。宁可当场拒绝并说清原因。
            if mission_status == "completed" || mission_status == "failed" {
                anyhow::bail!(
                    "This mission has already finished ({mission_status}) — nothing is left to \
                     schedule, so a rework request would never run. Start a new mission for the \
                     follow-up work."
                );
            }

            // 人工通道也去重：用户双击提交按钮不该烧掉两个 wave。
            // reporter 为 None 是人工通道的身份标记，与 agent 上报天然不撞。
            if let Some(existing) =
                queries::find_duplicate_open_defect(conn, &payload.task_id, None, &description)?
            {
                let waves_used = queries::get_mission_rework_waves_used(conn, &mission_id)?;
                return Ok((
                    RequestReworkResponse {
                        defect_id: existing.id,
                        deduplicated: true,
                        waves_used,
                        max_waves,
                    },
                    mission_id,
                ));
            }

            let defect_id = format!("dfct-{}", Uuid::new_v4());
            queries::insert_defect_report(
                conn,
                &queries::NewDefectReport {
                    id: &defect_id,
                    mission_id: &mission_id,
                    target_task_id: &payload.task_id,
                    reporter_task_id: None,
                    source: "human",
                    severity: &severity,
                    artifact_ref: None,
                    evidence: &evidence,
                    description: &description,
                },
            )?;
            let waves_used = queries::get_mission_rework_waves_used(conn, &mission_id)?;
            Ok((
                RequestReworkResponse {
                    defect_id,
                    deduplicated: false,
                    waves_used,
                    max_waves,
                },
                mission_id,
            ))
        })
        .map_err(|e| e.to_string())?;

    let (response, mission_id) = response;
    if !response.deduplicated {
        tracing::info!(
            mission_id = %mission_id,
            task_id = %payload.task_id,
            defect_id = %response.defect_id,
            severity = %severity,
            "human rework request filed"
        );
        let _ = app.emit(
            "defect-reported",
            serde_json::json!({
                "missionId": mission_id,
                "defectId": response.defect_id,
                "targetTaskId": payload.task_id,
                "reporterTaskId": serde_json::Value::Null,
                "source": "human",
                "severity": severity,
            }),
        );
    }
    Ok(response)
}

// ---------------------------------------------------------------------------
// Defect 面板
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListDefectsQuery {
    /// 二选一：给 `taskId` 查单个节点，给 `missionId` 查全 mission。
    /// 两个都给时 `taskId` 优先。
    #[serde(default)]
    pub mission_id: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
}

#[tauri::command]
pub fn list_task_defects(
    app: tauri::AppHandle,
    query: ListDefectsQuery,
) -> Result<Vec<queries::DefectReport>, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| match (&query.task_id, &query.mission_id) {
        (Some(task_id), _) => queries::list_defects_for_task(conn, task_id),
        (None, Some(mission_id)) => queries::list_defects_for_mission(conn, mission_id),
        (None, None) => anyhow::bail!("Either taskId or missionId is required"),
    })
    .map_err(|e| e.to_string())
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DismissDefectPayload {
    pub defect_id: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// 否决一条 defect。**不消耗返工预算**——预算只在真正展开时（`expand_rework_wave`
/// 内部）自增，这里连计数器都不碰。
///
/// 这条命令存在的理由是 evaluator 会误报：一个打了低分但其实没问题的节点，
/// 若没有人工否决通道，就只能眼看它烧掉一个 wave 重跑一遍。
#[tauri::command]
pub fn dismiss_task_defect(
    app: tauri::AppHandle,
    payload: DismissDefectPayload,
) -> Result<bool, String> {
    let db = app.state::<Database>();
    let reason = payload
        .reason
        .unwrap_or_default()
        .trim()
        .chars()
        .take(2000)
        .collect::<String>();
    let reason = if reason.is_empty() {
        "Dismissed by user".to_string()
    } else {
        reason
    };

    let outcome = db
        .with_conn(|conn| {
            let Some(defect) = queries::get_defect_report(conn, &payload.defect_id)? else {
                anyhow::bail!("Defect not found");
            };
            // 已决的 defect 再否决一次是无操作，但要如实告诉前端"没改成"，
            // 否则 UI 会乐观地把一条 accepted 的记录画成 rejected。
            if defect.status != "open" {
                return Ok((false, defect));
            }
            let changed = queries::reject_defect(conn, &payload.defect_id, &reason)?;
            Ok((changed, defect))
        })
        .map_err(|e| e.to_string())?;

    let (changed, defect) = outcome;
    if changed {
        tracing::info!(
            defect_id = %payload.defect_id,
            target_task_id = %defect.target_task_id,
            "defect dismissed by user"
        );
        let _ = app.emit(
            "defect-rejected",
            serde_json::json!({
                "missionId": defect.mission_id,
                "defectId": defect.id,
                "targetTaskId": defect.target_task_id,
                "reason": reason,
            }),
        );
    }
    Ok(changed)
}

// ---------------------------------------------------------------------------
// 概览
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReworkSummaryResponse {
    #[serde(flatten)]
    pub summary: queries::ReworkSummary,
    /// 配置里的上限，跟用量一起下发，省得前端再拉一次 config。
    pub max_waves: i64,
    pub max_iterations_per_task: i64,
    pub enabled: bool,
}

#[tauri::command]
pub fn get_rework_summary(
    app: tauri::AppHandle,
    mission_id: String,
) -> Result<ReworkSummaryResponse, String> {
    let config = app.state::<ConfigManager>().get_config_snapshot();
    let db = app.state::<Database>();
    let summary = db
        .with_conn(|conn| queries::get_rework_summary(conn, &mission_id))
        .map_err(|e| e.to_string())?;
    Ok(ReworkSummaryResponse {
        summary,
        max_waves: config.max_total_rework_waves as i64,
        max_iterations_per_task: config.max_iterations_per_task as i64,
        enabled: config.enable_rework_loop,
    })
}

// ---------------------------------------------------------------------------
// 探查缓存
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn get_exploration_cache_stats(
    app: tauri::AppHandle,
    mission_id: String,
) -> Result<queries::ExplorationCacheStats, String> {
    let db = app.state::<Database>();
    db.with_conn(|conn| queries::get_exploration_cache_stats(conn, &mission_id))
        .map_err(|e| e.to_string())
}

/// 清空某个 mission 的探查缓存，返回删除条数。
///
/// 逃生阀：缓存的正确性建立在"基线代码没被改过"上，一旦这个前提以我们没预料到的
/// 方式破掉（比如用户在 worktree 外手动改了仓库），命中的就是过期内容。给用户
/// 一个不用重开 mission 就能止血的按钮。
#[tauri::command]
pub fn clear_exploration_cache(app: tauri::AppHandle, mission_id: String) -> Result<usize, String> {
    let db = app.state::<Database>();
    let removed = db
        .with_conn(|conn| queries::clear_exploration_cache(conn, &mission_id))
        .map_err(|e| e.to_string())?;
    tracing::info!(mission_id = %mission_id, removed, "exploration cache cleared by user");
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_whitelist_covers_exactly_the_schema_check() {
        // 这个列表要跟迁移 044 里 `CHECK (severity IN (...))` 一致。
        // 不一致的后果是 SQLite 抛约束错误，用户看到的是一句 rusqlite 原文。
        assert_eq!(VALID_SEVERITIES, ["blocking", "major", "minor"]);
    }
}
