//! 返工平面：级联克隆展开（cascade-clone rework expansion）。
//!
//! # 为什么是"克隆"而不是"重置"
//!
//! 直觉方案是把有缺陷的节点 `status` 打回 `pending` 让它重跑。这条路在本代码库
//! 里撞三堵墙，而且每堵都要改动核心调度逻辑：
//!
//! 1. `advance_dependencies` 的提升语句带 `AND status = 'pending'`，是**一次性**门禁。
//!    重置后的节点想再次被提升，得放宽这条约束——而它同时是"同一节点不会被重复
//!    dispatch"的唯一保证。
//! 2. `artifacts::record_publish` 对已 published 的 id 硬报 `AlreadyPublished`。
//!    artifact id = `<task_id>.<local_name>`，重跑同一个 task_id 必然撞上。
//! 3. 历史无从追溯：第一版做了什么、为什么被判缺陷，会被就地覆盖掉。
//!
//! 克隆方案让这三堵墙**自动消失**：克隆节点是全新 UUID，天生 `pending`（第一次
//! 提升就是唯一一次），artifact id 前缀不同（不撞 published），旧节点原样留存
//! 供审计。代价只有一个——DAG 会长大；而这正是"逻辑有环、物理无环"的价值：
//! 拓扑上永远是 DAG，`dag-layout.ts`、递归 CTE、frontier merge 全都不需要理解环。
//!
//! # 级联范围
//!
//! 返工不能只重跑缺陷节点本身：它的下游已经基于错误的产物工作过了。所以
//! 展开 = 克隆缺陷节点 **+ 它所有已经跑过的活跃后代**（[`RUN_STATUSES`]）。
//! 尚未跑过的后代（`pending` / `ready`）不克隆——它们还没消费任何东西，
//! 只需把依赖边改指到克隆节点（否则违反 I4，见
//! [`queries::find_stale_dependency_edges`]）。
//!
//! # 不变式
//!
//! 展开在单个事务内完成，提交前跑
//! [`queries::assert_rework_invariants`]（I2 无环 / I3 每链恰一个活跃节点 /
//! I4 无活跃节点依赖废弃节点）。任一条不成立就整体回滚——宁可这一波返工失败，
//! 也不能把 DAG 写成不自洽状态。

use anyhow::{bail, Result};
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

use crate::db::queries::{self, DefectReport};

/// "已经跑过"的状态集合——这些节点的下游可能已经消费过它们的产物，必须级联克隆。
///
/// `cancelled` 也在内：被取消的节点可能已经产生过部分 commit。
const RUN_STATUSES: &[&str] = &["running", "completed", "failed", "cancelled"];

/// 一次展开的结果，供调用方发事件、取消 agent、写日志。
#[derive(Debug, Clone, Default)]
pub struct ReworkWaveOutcome {
    pub wave_id: String,
    pub defect_id: String,
    /// 缺陷节点的克隆——返工链的新链头，也是 defect 的 `resolution_task_id`。
    pub root_clone_id: String,
    /// `(旧 id, 新 id)`，按克隆顺序（BFS 序，根在前）。
    pub cloned: Vec<(String, String)>,
    /// 被打上 `superseded_by` 的旧节点 id。
    pub superseded: Vec<String>,
    /// 被 supersede 时仍在 `running` 的旧节点——调用方需要停掉它们的 agent。
    pub cancelled_running: Vec<String>,
    /// 本次展开后立即变 `ready` 的克隆（上游依赖已全部满足）。
    pub promoted: Vec<String>,
    /// 被退回 `pending` 的活跃节点：返工前它们的依赖是满足的，改边之后不再满足。
    /// 见 [`demote_stale_ready`]。
    pub demoted: Vec<String>,
    /// 展开后的累计波次数。
    pub waves_used: i64,
}

/// 准入判定结果。拒绝是一等公民：拒绝不消耗返工预算，且必须给出可读理由，
/// 因为它会原样写进 `task_defect_reports.rejection_reason` 展示给用户。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    Accept,
    Reject(String),
}

/// 展开的调节参数。与 [`queries::TerminalGateOptions`] 一样走显式传参，
/// 让 `agent::rework` 不依赖 `ConfigManager`，测试可以直接构造。
#[derive(Debug, Clone, Copy)]
pub struct ReworkPolicy {
    /// mission 级波次预算。耗尽后 `blocking` defect 也一律拒绝。
    pub max_total_waves: i64,
    /// 单条返工链的最大代数。`iteration > max_iteration` 时拒绝，
    /// 防止 A 判 B 有错、B 修完 A 又判有错的两节点死循环。
    pub max_iteration: i64,
    /// 是否接受 `minor` severity。默认否——minor 记录在案供人看，不值得
    /// 重跑整条下游。
    pub accept_minor: bool,
}

impl Default for ReworkPolicy {
    fn default() -> Self {
        Self {
            max_total_waves: 5,
            max_iteration: 3,
            accept_minor: false,
        }
    }
}

/// 一次下游 agent 上报的入参。用具名结构体而不是 7 个位置参数：
/// `severity`/`description`/`evidence` 全是 `&str`，位置传参写反了编译器不会吭声。
pub struct AgentDefectRequest<'a> {
    /// 被投诉的上游 task id。必须落在 reporter 的祖先闭包内。
    pub target_task_id: &'a str,
    pub severity: &'a str,
    pub description: &'a str,
    pub evidence: &'a str,
    pub artifact_ref: Option<&'a str>,
}

/// [`file_agent_defect_report`] 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiledDefect {
    pub mission_id: String,
    pub reporter_task_id: String,
    /// 命中去重时指向**已存在**的那条，而不是新 id。
    pub defect_id: String,
    pub was_duplicate: bool,
}

/// `report_upstream_defect` 工具的纯 DB 部分：反查 reporter → 校验上游闭包 →
/// 去重 → 插入 `open` defect。
///
/// 从 `engine::execute_report_upstream_defect` 里拆出来，只吃 `&Connection`。
/// 理由是这一段承载了这个工具**全部**的正确性责任（闭包校验挡住 LLM 瞎编 id
/// 和投诉下游，去重挡住同一个 agent 反复上报同一件事烧光波次预算），而外层那
/// 一半全是 `AppHandle` 上的事件 emit。绑在一起的结果就是这段逻辑一条测试都
/// 写不了——而它恰恰是 postmortem §6.3 那条"agent 发现上游 bug 却只能绕开"
/// 的唯一修复路径。
pub fn file_agent_defect_report(
    conn: &Connection,
    agent_id: &str,
    req: &AgentDefectRequest<'_>,
) -> Result<FiledDefect> {
    let Some(reporter_task_id) = queries::get_task_id_for_agent(conn, agent_id)? else {
        bail!("agent {agent_id} has no task binding (dev-only agent?)");
    };
    let Some(mission_id) = queries::get_mission_id_for_agent(conn, agent_id)? else {
        bail!("agent {agent_id} has no mission binding");
    };

    // 校验 target 在当前 task 的上游闭包内——防止 LLM 瞎编 task id、或投诉下游。
    // 报错里列出合法 id 是刻意的：工具错误会回到模型的上下文，给了清单它下一
    // 轮就能自纠，不给就只能瞎猜第二次。
    let ancestors = queries::get_ancestor_task_ids(conn, &reporter_task_id)?;
    if !ancestors.iter().any(|a| a == req.target_task_id) {
        let hint = if ancestors.is_empty() {
            "This task has no upstream dependencies.".to_string()
        } else {
            format!(
                "Valid upstream task IDs for this task: [{}]",
                ancestors.join(", ")
            )
        };
        bail!(
            "target_task_id `{}` is not an upstream dependency. {}",
            req.target_task_id,
            hint
        );
    }

    // 去重：同 target + 同 reporter + 同规范化描述 → 只记第一条。
    if let Some(dup) = queries::find_duplicate_open_defect(
        conn,
        req.target_task_id,
        Some(&reporter_task_id),
        req.description,
    )? {
        // 重复上报视为工具成功——agent 想表达的诉求已经在案了。
        return Ok(FiledDefect {
            mission_id,
            reporter_task_id,
            defect_id: dup.id,
            was_duplicate: true,
        });
    }

    let defect_id = format!("dfct-{}", Uuid::new_v4());
    queries::insert_defect_report(
        conn,
        &queries::NewDefectReport {
            id: &defect_id,
            mission_id: &mission_id,
            target_task_id: req.target_task_id,
            reporter_task_id: Some(&reporter_task_id),
            source: "downstream_agent",
            severity: req.severity,
            artifact_ref: req.artifact_ref,
            evidence: req.evidence,
            description: req.description,
        },
    )?;

    Ok(FiledDefect {
        mission_id,
        reporter_task_id,
        defect_id,
        was_duplicate: false,
    })
}

/// 一次性否决 mission 下全部 `open` defect，返回被否决的那些（供调用方发事件）。
///
/// 存在的唯一理由是 `enable_rework_loop` 被关掉时的**不挂死**保证：defect 一旦
/// 留在 `open`，终态判定门槛 1 就永远不放行，mission 会停在"全部任务完成"却
/// 既不 merge 也不报错的状态——用户看到的是一个卡在 99% 的进度条，没有任何报错。
/// 所以关开关必须同时把在案的 defect 全部落定，理由写进 `rejection_reason` 留痕。
pub fn reject_all_open_defects(
    conn: &Connection,
    mission_id: &str,
    reason: &str,
) -> Result<Vec<DefectReport>> {
    let open = queries::list_open_defects(conn, mission_id)?;
    let mut rejected = Vec::with_capacity(open.len());
    for defect in open {
        if queries::reject_defect(conn, &defect.id, reason)? {
            rejected.push(defect);
        }
    }
    Ok(rejected)
}

/// 准入检查。**纯读**，不写任何表——调用方可以先问再决定是否开事务。
pub fn admit(conn: &Connection, defect: &DefectReport, policy: ReworkPolicy) -> Result<Admission> {
    if defect.status != "open" {
        return Ok(Admission::Reject(format!(
            "defect already {} (not open)",
            defect.status
        )));
    }

    if defect.severity == "minor" && !policy.accept_minor {
        return Ok(Admission::Reject(
            "severity `minor` does not justify reworking downstream tasks".to_string(),
        ));
    }

    let Some(meta) = queries::get_task_rework_meta(conn, &defect.target_task_id)? else {
        return Ok(Admission::Reject(format!(
            "target task `{}` no longer exists",
            defect.target_task_id
        )));
    };

    // 目标已被 supersede：说明它已经在更早的一波里被替换掉了。此时该 defect
    // 指向的是历史版本，重开一波毫无意义——新版本可能已经修好了。
    if let Some(newer) = meta.superseded_by {
        return Ok(Admission::Reject(format!(
            "target task was already superseded by `{newer}`; re-report against the new task if the defect persists"
        )));
    }

    // I5：没跑过的节点不克隆。
    //
    // 这道门也在 `commands::rework` 里挡了一次（那边给用户更长的解释），但必须
    // 在这里再挡一次——另外三条通道（下游 agent / evaluator / merge 冲突）不经过
    // 那个命令。少了它，`collect_cascade_set` 会把一个 `pending` 的根照样克隆并
    // supersede，留下一个从未跑过却已废弃的节点：I5 破了，而且那个克隆和原节点
    // 完全等价，纯属凭空多一个节点烧一格预算。
    if !RUN_STATUSES.contains(&meta.status.as_str()) {
        return Ok(Admission::Reject(format!(
            "target task has not run yet (status `{}`); adjust its inputs instead of reworking it",
            meta.status
        )));
    }

    if meta.iteration >= policy.max_iteration {
        return Ok(Admission::Reject(format!(
            "rework chain already at iteration {} (max {})",
            meta.iteration, policy.max_iteration
        )));
    }

    if queries::is_rework_budget_exhausted(conn, &defect.mission_id, policy.max_total_waves)? {
        return Ok(Admission::Reject(format!(
            "mission rework budget exhausted ({} waves)",
            policy.max_total_waves
        )));
    }

    Ok(Admission::Accept)
}

/// 消费一条 `open` defect：准入通过则展开一波返工，否则把 defect 置 `rejected`。
///
/// 两条路径都会让 defect 离开 `open` 状态——这是终态判定门槛 1 不会永久挂起
/// mission 的前提。
pub fn consume_defect(
    conn: &Connection,
    defect: &DefectReport,
    policy: ReworkPolicy,
) -> Result<Option<ReworkWaveOutcome>> {
    match admit(conn, defect, policy)? {
        Admission::Reject(reason) => {
            // 预算耗尽额外打断路器时间戳，让 UI 能区分"这次不合格"和"以后都不行"。
            if reason.starts_with("mission rework budget exhausted") {
                queries::mark_rework_budget_exhausted(conn, &defect.mission_id)?;
            }
            queries::reject_defect(conn, &defect.id, &reason)?;
            Ok(None)
        }
        Admission::Accept => Ok(Some(expand_rework_wave(conn, defect)?)),
    }
}

/// 级联克隆展开的本体。**假定准入已通过**，调用方通常走 [`consume_defect`]。
///
/// 全程单事务：要么整波节点+边+记账一起落库，要么什么都没发生。
pub fn expand_rework_wave(conn: &Connection, defect: &DefectReport) -> Result<ReworkWaveOutcome> {
    let tx = conn.unchecked_transaction()?;
    let mission_id = defect.mission_id.as_str();
    let root_id = defect.target_task_id.as_str();

    // ---- 1. 确定级联集合：根 + 所有"已跑过"的活跃后代 ----
    let cascade = collect_cascade_set(&tx, root_id)?;

    // ---- 2. 逐个克隆（BFS 序，保证根先建）----
    let mut id_map: HashMap<String, String> = HashMap::new();
    let mut cloned: Vec<(String, String)> = Vec::new();
    for old_id in &cascade {
        let new_id = Uuid::new_v4().to_string();
        let reason = if old_id == root_id {
            Some(format_root_reason(defect))
        } else {
            Some(format!("cascaded from rework of `{root_id}`"))
        };
        clone_task_row(&tx, old_id, &new_id, reason.as_deref())?;
        id_map.insert(old_id.clone(), new_id.clone());
        cloned.push((old_id.clone(), new_id));
    }

    // ---- 3. 边重接 ----
    remap_dependency_edges(&tx, mission_id, &id_map)?;
    // 级联克隆改写边后可能出现新的跨层捷径边（例如未克隆的活跃下游
    // X 同时连接了被克隆的 Y 和 Y 克隆的上游），再做一次传递约简。
    crate::dag::normalize_mission_dependencies(&tx, mission_id)?;

    // ---- 4. 克隆内部字段里的 task id 引用（consumes_artifacts / merge_parents）----
    remap_task_id_references(&tx, mission_id, &id_map)?;

    // ---- 5. 复制 artifact 声明（published=0），让克隆节点能 publish 同名产物 ----
    clone_artifact_declarations(&tx, mission_id, &id_map)?;

    // ---- 6. 旧节点退役 ----
    let mut superseded = Vec::new();
    let mut cancelled_running = Vec::new();
    for (old_id, new_id) in &cloned {
        if !queries::mark_task_superseded(&tx, old_id, new_id)? {
            // I1 是写一次语义；走到这里说明并发下另一波已经处理过这个节点。
            bail!("task `{old_id}` was concurrently superseded; aborting rework wave");
        }
        superseded.push(old_id.clone());

        let status: String =
            tx.query_row("SELECT status FROM tasks WHERE id = ?1", [old_id], |r| {
                r.get(0)
            })?;
        if status == "running" {
            // 旧 agent 还在跑：先落库 cancelled，agent 进程由调用方停。
            tx.execute(
                "UPDATE tasks SET status = 'cancelled', last_error = ?2 WHERE id = ?1",
                params![old_id, "superseded by rework"],
            )?;
            cancelled_running.push(old_id.clone());
        }
    }

    // ---- 7. 克隆节点就绪判定 ----
    // 根克隆的上游全是早已 completed 的老节点，不会再触发 advance_dependencies，
    // 所以必须在这里显式算一次，否则整波节点永远停在 pending。
    let promoted = promote_ready_clones(&tx, &cloned)?;
    let demoted = demote_stale_ready(&tx, mission_id)?;

    // ---- 8. 记账 ----
    let wave_id = Uuid::new_v4().to_string();
    let cloned_ids: Vec<String> = cloned.iter().map(|(_, n)| n.clone()).collect();
    queries::insert_rework_wave(
        &tx,
        &wave_id,
        mission_id,
        &defect.id,
        root_id,
        &cloned_ids,
        &superseded,
    )?;
    let waves_used = queries::increment_mission_rework_waves(&tx, mission_id)?;

    let root_clone_id = id_map
        .get(root_id)
        .cloned()
        .expect("root is always in the cascade set");
    queries::accept_defect(&tx, &defect.id, &root_clone_id)?;

    // ---- 9. 不变式校验（提交前，失败即回滚）----
    queries::assert_rework_invariants(&tx, mission_id)?;

    tx.commit()?;

    Ok(ReworkWaveOutcome {
        wave_id,
        defect_id: defect.id.clone(),
        root_clone_id,
        cloned,
        superseded,
        cancelled_running,
        promoted,
        demoted,
        waves_used,
    })
}

/// 根 + 所有"已跑过"的活跃后代，BFS 序（根在 `[0]`）。
///
/// 只沿活跃边走：被 supersede 的旧下游不在权威链上，重克隆它们只会制造垃圾。
fn collect_cascade_set(conn: &Connection, root_id: &str) -> Result<Vec<String>> {
    let mut out = vec![root_id.to_string()];
    let mut seen: HashSet<String> = HashSet::from([root_id.to_string()]);
    let mut queue = VecDeque::from([root_id.to_string()]);

    while let Some(cur) = queue.pop_front() {
        for child in queries::get_active_downstream_task_ids(conn, &cur)? {
            if seen.contains(&child) {
                continue;
            }
            let status: String =
                conn.query_row("SELECT status FROM tasks WHERE id = ?1", [&child], |r| {
                    r.get(0)
                })?;
            // 没跑过的后代不克隆，但**仍要继续向下遍历**吗？不要：它没跑过，
            // 它的下游更不可能跑过（DAG 保证下游不早于上游）。这里剪枝。
            if !RUN_STATUSES.contains(&status.as_str()) {
                continue;
            }
            seen.insert(child.clone());
            queue.push_back(child.clone());
            out.push(child);
        }
    }
    Ok(out)
}

fn format_root_reason(defect: &DefectReport) -> String {
    let reporter = defect
        .reporter_task_id
        .as_deref()
        .unwrap_or("(no reporter task)");
    format!(
        "[{}] reported by {reporter}: {}",
        defect.source, defect.description
    )
}

/// 复制一行 task，重置全部运行时字段。
///
/// 列显式列举而非 `SELECT *`：`tasks` 已经被 16 次 `ALTER TABLE ADD COLUMN`
/// 扩过，用通配符会让"新加的列该复制还是该重置"变成隐式决定。加列时这里编译
/// 不报错，但 `clone_preserves_planning_fields` 测试会盯着关键字段。
fn clone_task_row(
    conn: &Connection,
    old_id: &str,
    new_id: &str,
    rework_reason: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO tasks (
            id, mission_id, title, description, complexity, status,
            role, expected_output, additional_skills, file_scope_hints,
            consumes_artifacts, produces_artifacts, guardrails, guardrail_retry_budget,
            merge_strategy_hint, kind, merge_parents,
            original_task_id, iteration, rework_reason,
            -- 显式重置的运行时字段
            assigned_agent_id, completed_at, guardrail_retry_count,
            actual_files_modified, completion_summary, agent_branch,
            last_error, last_failed_at, superseded_by
         )
         SELECT
            ?2, mission_id, title, description, complexity, 'pending',
            role, expected_output, additional_skills, file_scope_hints,
            consumes_artifacts, produces_artifacts, guardrails, guardrail_retry_budget,
            merge_strategy_hint, kind, merge_parents,
            COALESCE(original_task_id, id), iteration + 1, ?3,
            NULL, NULL, 0,
            '[]', NULL, NULL,
            NULL, NULL, NULL
         FROM tasks WHERE id = ?1",
        params![old_id, new_id, rework_reason],
    )?;
    Ok(())
}

/// 边重接。三类边分别处理（第四类"两端都不在集合内"原样不动）：
///
/// | 边 `X -> Y`（X 依赖 Y） | 处理 |
/// |---|---|
/// | X、Y 都被克隆 | 新增 `X' -> Y'`，旧边留给废弃节点 |
/// | 只有 X 被克隆 | 新增 `X' -> Y`（上游没问题，继续复用其产物）|
/// | 只有 Y 被克隆 | **改写**成 `X -> Y'`（X 是没跑过的活跃下游；不改则违反 I4）|
///
/// 第三类必须是**改写**而不是新增：留着旧边的话，`advance_dependencies` 会
/// 看到旧父仍是 `completed` 而把 X 提前提升，让它消费过期产物。
fn remap_dependency_edges(
    conn: &Connection,
    mission_id: &str,
    id_map: &HashMap<String, String>,
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT td.task_id, td.depends_on, td.kind, td.artifact_refs
         FROM task_dependencies td
         JOIN tasks t ON t.id = td.task_id
         WHERE t.mission_id = ?1",
    )?;
    let edges: Vec<(String, String, String, String)> = stmt
        .query_map(params![mission_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    for (x, y, kind, refs) in edges {
        let x_new = id_map.get(&x);
        let y_new = id_map.get(&y);
        // artifact_refs 里是 `<task_id>.<local>` 形式的 id，指向克隆节点时要跟着换。
        let refs_remapped = remap_artifact_ref_json(&refs, id_map);

        match (x_new, y_new) {
            (Some(xn), Some(yn)) => insert_edge(conn, xn, yn, &kind, &refs_remapped)?,
            (Some(xn), None) => insert_edge(conn, xn, &y, &kind, &refs_remapped)?,
            (None, Some(yn)) => {
                // 只重接活跃的未克隆下游；已废弃的下游保持原样（审计快照）。
                let active: bool = conn.query_row(
                    "SELECT superseded_by IS NULL FROM tasks WHERE id = ?1",
                    [&x],
                    |r| r.get(0),
                )?;
                if active {
                    conn.execute(
                        "DELETE FROM task_dependencies WHERE task_id = ?1 AND depends_on = ?2",
                        params![&x, &y],
                    )?;
                    insert_edge(conn, &x, yn, &kind, &refs_remapped)?;
                }
            }
            (None, None) => {}
        }
    }
    Ok(())
}

fn insert_edge(
    conn: &Connection,
    task_id: &str,
    depends_on: &str,
    kind: &str,
    artifact_refs: &str,
) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO task_dependencies (task_id, depends_on, kind, artifact_refs)
         VALUES (?1, ?2, ?3, ?4)",
        params![task_id, depends_on, kind, artifact_refs],
    )?;
    Ok(())
}

/// 把 JSON 字符串数组里形如 `<old_task_id>.<local_name>` 的 artifact id 换成
/// 克隆节点的 id。解析失败时原样返回——宁可漏 remap 也不要写坏 JSON。
fn remap_artifact_ref_json(json: &str, id_map: &HashMap<String, String>) -> String {
    let Ok(refs) = serde_json::from_str::<Vec<String>>(json) else {
        return json.to_string();
    };
    let remapped: Vec<String> = refs.iter().map(|r| remap_artifact_id(r, id_map)).collect();
    serde_json::to_string(&remapped).unwrap_or_else(|_| json.to_string())
}

/// `<task_id>.<local_name>` → 换掉 task_id 部分。
///
/// 用 `split_once('.')`：task_id 是 UUID（不含 `.`），local_name 是 snake_case
/// （`validate_local_name` 只放行 `[a-z0-9_]`），所以第一个 `.` 就是分隔点。
fn remap_artifact_id(artifact_id: &str, id_map: &HashMap<String, String>) -> String {
    match artifact_id.split_once('.') {
        Some((task_id, local)) => match id_map.get(task_id) {
            Some(new_id) => format!("{new_id}.{local}"),
            None => artifact_id.to_string(),
        },
        None => artifact_id.to_string(),
    }
}

/// 克隆行内部还嵌着两处 task id：
/// - `consumes_artifacts`：`["<task_id>.<local>", ...]`
/// - `merge_parents`：`["<task_id>", ...]`（merge 节点专用）
///
/// 克隆时是整列复制的，此刻仍指向旧节点，必须逐行改写。
fn remap_task_id_references(
    conn: &Connection,
    mission_id: &str,
    id_map: &HashMap<String, String>,
) -> Result<()> {
    let new_ids: Vec<&String> = id_map.values().collect();
    for new_id in new_ids {
        let (consumes, merge_parents): (String, Option<String>) = conn.query_row(
            "SELECT consumes_artifacts, merge_parents FROM tasks WHERE id = ?1",
            [new_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;

        let consumes_new = remap_artifact_ref_json(&consumes, id_map);
        let merge_new = merge_parents.as_deref().map(|mp| {
            serde_json::from_str::<Vec<String>>(mp)
                .map(|parents| {
                    let mapped: Vec<String> = parents
                        .iter()
                        .map(|p| id_map.get(p).cloned().unwrap_or_else(|| p.clone()))
                        .collect();
                    serde_json::to_string(&mapped).unwrap_or_else(|_| mp.to_string())
                })
                .unwrap_or_else(|_| mp.to_string())
        });

        conn.execute(
            "UPDATE tasks SET consumes_artifacts = ?2, merge_parents = ?3 WHERE id = ?1",
            params![new_id, consumes_new, merge_new],
        )?;
    }

    // 未被克隆的活跃下游也可能 consume 被克隆节点的产物——它们的边刚被重接到
    // 克隆节点，`consumes_artifacts` 必须同步，否则运行时按旧 id 找产物会落空。
    let mut stmt = conn.prepare(
        "SELECT id, consumes_artifacts FROM tasks
         WHERE mission_id = ?1 AND superseded_by IS NULL",
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map(params![mission_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    for (task_id, consumes) in rows {
        let remapped = remap_artifact_ref_json(&consumes, id_map);
        if remapped != consumes {
            conn.execute(
                "UPDATE tasks SET consumes_artifacts = ?2 WHERE id = ?1",
                params![task_id, remapped],
            )?;
        }
    }
    Ok(())
}

/// 把旧节点的 artifact 声明复制给克隆节点（`published = 0`）。
///
/// 不复制 `file_paths` / `published`：克隆节点必须自己重新产出并 publish，
/// 否则"返工"就成了把旧产物换个 id 重新挂一遍。
fn clone_artifact_declarations(
    conn: &Connection,
    mission_id: &str,
    id_map: &HashMap<String, String>,
) -> Result<()> {
    for (old_id, new_id) in id_map {
        conn.execute(
            "INSERT OR IGNORE INTO artifacts
                (id, mission_id, producer_task_id, type, local_name, summary, file_paths, published)
             SELECT ?2 || '.' || local_name, ?3, ?2, type, local_name, summary, '[]', 0
             FROM artifacts WHERE producer_task_id = ?1",
            params![old_id, new_id, mission_id],
        )?;
    }
    Ok(())
}

/// 依赖已全部满足的克隆节点直接置 `ready`。
///
/// 与 `advance_dependencies` 用同一口径（"所有 depends_on 都 completed"），
/// 但这里是主动扫描：根克隆的上游早在上一波就 completed 了，不会再有
/// "父任务完成"事件来触发被动提升。
fn promote_ready_clones(conn: &Connection, cloned: &[(String, String)]) -> Result<Vec<String>> {
    let mut promoted = Vec::new();
    for (_, new_id) in cloned {
        let unmet: i64 = conn.query_row(
            "SELECT COUNT(*) FROM task_dependencies td
             JOIN tasks t ON t.id = td.depends_on
             WHERE td.task_id = ?1 AND t.status != 'completed'",
            [new_id],
            |r| r.get(0),
        )?;
        if unmet == 0 {
            let rows = conn.execute(
                "UPDATE tasks SET status = 'ready' WHERE id = ?1 AND status = 'pending'",
                [new_id],
            )?;
            if rows > 0 {
                promoted.push(new_id.clone());
            }
        }
    }
    Ok(promoted)
}

/// [`promote_ready_clones`] 的反向操作：把依赖已不再满足的 `ready` 节点退回 `pending`。
///
/// 一个还没跑过的下游在返工发生**之前**就可能已经被提升成 `ready`（它的老父亲那时
/// 确实 completed）。返工把它的边改指到克隆之后，这个 `ready` 就成了过期结论——
/// 新父亲还没跑，它却仍会被下一个 tick 扫到并派发出去，拿着一个不含修复的 base
/// 开工，产出注定作废。`remap_dependency_edges` 只改边不改状态，堵不住这一格。
///
/// 只动 `ready`：`pending` 本来就没被提升，`running` 及以上已经在级联克隆的范围里。
fn demote_stale_ready(conn: &Connection, mission_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT t.id FROM tasks t
         WHERE t.mission_id = ?1 AND t.status = 'ready' AND t.superseded_by IS NULL
           AND EXISTS (
               SELECT 1 FROM task_dependencies td
               JOIN tasks p ON p.id = td.depends_on
               WHERE td.task_id = t.id AND p.status != 'completed'
           )",
    )?;
    let stale: Vec<String> = stmt
        .query_map(params![mission_id], |r| r.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    for id in &stale {
        conn.execute(
            "UPDATE tasks SET status = 'pending' WHERE id = ?1 AND status = 'ready'",
            [id],
        )?;
    }
    Ok(stale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::migrations_run_on;
    use crate::db::queries::NewDefectReport;

    fn setup() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        migrations_run_on(&conn).unwrap();
        conn.execute(
            "INSERT INTO missions (id, title, description, status)
             VALUES ('m1', 'Mission', 'Build app', 'running')",
            [],
        )
        .unwrap();
        conn
    }

    fn task(conn: &Connection, id: &str, status: &str) {
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, status, assigned_agent_id, completed_at)
             VALUES (?1, 'm1', ?1, 'work', ?2, ?3, datetime('now'))",
            params![id, status, format!("agent-{id}")],
        )
        .unwrap();
    }

    fn dep(conn: &Connection, task_id: &str, depends_on: &str) {
        conn.execute(
            "INSERT INTO task_dependencies (task_id, depends_on) VALUES (?1, ?2)",
            params![task_id, depends_on],
        )
        .unwrap();
    }

    fn file_defect(conn: &Connection, id: &str, target: &str, reporter: Option<&str>) -> DefectReport {
        queries::insert_defect_report(
            conn,
            &NewDefectReport {
                id,
                mission_id: "m1",
                target_task_id: target,
                reporter_task_id: reporter,
                source: "downstream_agent",
                severity: "blocking",
                artifact_ref: None,
                evidence: "range check missing",
                description: "factorial breaks for n < 2",
            },
        )
        .unwrap();
        queries::get_defect_report(conn, id).unwrap().unwrap()
    }

    fn status_of(conn: &Connection, id: &str) -> String {
        conn.query_row("SELECT status FROM tasks WHERE id = ?1", [id], |r| r.get(0))
            .unwrap()
    }

    fn deps_of(conn: &Connection, id: &str) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT depends_on FROM task_dependencies WHERE task_id = ?1 ORDER BY depends_on")
            .unwrap();
        stmt.query_map([id], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
    }

    /// A -> B -> C 链，B 有缺陷（C 已跑完，D 还没跑）。
    fn linear_mission(conn: &Connection) {
        task(conn, "A", "completed");
        task(conn, "B", "completed");
        task(conn, "C", "completed");
        task(conn, "D", "pending");
        dep(conn, "B", "A");
        dep(conn, "C", "B");
        dep(conn, "D", "C");
    }

    // ---- 级联范围 ----

    #[test]
    fn expand_clones_defective_node_and_its_run_descendants() {
        let conn = setup();
        linear_mission(&conn);
        let defect = file_defect(&conn, "d1", "B", Some("C"));

        let out = expand_rework_wave(&conn, &defect).unwrap();

        // B 和 C 跑过 → 克隆；D 没跑过 → 不克隆。A 是上游 → 不动。
        let old_ids: Vec<&str> = out.cloned.iter().map(|(o, _)| o.as_str()).collect();
        assert_eq!(old_ids, vec!["B", "C"]);
        assert_eq!(out.superseded, vec!["B".to_string(), "C".to_string()]);
        assert_eq!(out.waves_used, 1);

        let b2 = &out.cloned[0].1;
        let c2 = &out.cloned[1].1;
        assert_eq!(&out.root_clone_id, b2);

        // 新链拓扑：A -> B' -> C' -> D，且 D 不再指向旧 C。
        assert_eq!(deps_of(&conn, b2), vec!["A".to_string()]);
        assert_eq!(deps_of(&conn, c2), vec![b2.clone()]);
        assert_eq!(deps_of(&conn, "D"), vec![c2.clone()]);

        // 旧链原样留存供审计。
        assert_eq!(deps_of(&conn, "C"), vec!["B".to_string()]);
        assert_eq!(status_of(&conn, "B"), "completed");

        // B' 的上游 A 已完成 → 立即 ready；C' 等 B' → 仍 pending。
        assert_eq!(out.promoted, vec![b2.clone()]);
        assert_eq!(status_of(&conn, b2), "ready");
        assert_eq!(status_of(&conn, c2), "pending");
        assert_eq!(status_of(&conn, "D"), "pending");

        assert!(queries::assert_rework_invariants(&conn, "m1").is_ok());
    }

    #[test]
    fn a_downstream_already_promoted_to_ready_is_pushed_back_to_pending() {
        // 返工发生**之前**，D 的父亲 C 确实 completed，D 已被提升成 ready。
        // 改边之后它的新父亲 C' 还没跑，D 却仍是 ready——不退回去，下个 tick
        // 就会把它派出去，拿一个不含修复的 base 开工，产出注定作废。
        let conn = setup();
        linear_mission(&conn);
        conn.execute("UPDATE tasks SET status = 'ready' WHERE id = 'D'", [])
            .unwrap();
        let defect = file_defect(&conn, "d1", "B", Some("C"));

        let out = expand_rework_wave(&conn, &defect).unwrap();

        assert_eq!(out.demoted, vec!["D".to_string()]);
        assert_eq!(status_of(&conn, "D"), "pending");
    }

    #[test]
    fn a_downstream_whose_parents_are_untouched_keeps_its_ready_status() {
        // 反向守卫：demote 只能命中被改边的那些，不能把无关的 ready 一起打回去，
        // 否则每次返工都会误伤整个 mission 的待派发队列。
        let conn = setup();
        task(&conn, "A", "completed");
        task(&conn, "B", "completed");
        task(&conn, "X", "completed");
        task(&conn, "Y", "ready"); // Y 依赖 X，与返工链无交集
        dep(&conn, "B", "A");
        dep(&conn, "Y", "X");
        let defect = file_defect(&conn, "d1", "B", None);

        let out = expand_rework_wave(&conn, &defect).unwrap();

        assert!(out.demoted.is_empty());
        assert_eq!(status_of(&conn, "Y"), "ready");
    }

    #[test]
    fn cascade_stops_at_tasks_that_never_ran() {
        // B(completed) -> C(pending) -> E(completed) 这种形态在 DAG 下不可能出现
        // （下游不会早于上游完成），但即使数据被写坏，剪枝也不应无限扩散。
        let conn = setup();
        task(&conn, "B", "completed");
        task(&conn, "C", "pending");
        task(&conn, "E", "completed");
        dep(&conn, "C", "B");
        dep(&conn, "E", "C");
        let defect = file_defect(&conn, "d1", "B", None);

        let out = expand_rework_wave(&conn, &defect).unwrap();
        assert_eq!(out.cloned.len(), 1, "只克隆 B，C 未跑过即剪枝");
    }

    #[test]
    fn cascade_follows_diamond_without_duplicating_the_join_node() {
        //   B
        //  / \
        // C   D
        //  \ /
        //   E
        let conn = setup();
        for id in ["B", "C", "D", "E"] {
            task(&conn, id, "completed");
        }
        dep(&conn, "C", "B");
        dep(&conn, "D", "B");
        dep(&conn, "E", "C");
        dep(&conn, "E", "D");
        let defect = file_defect(&conn, "d1", "B", None);

        let out = expand_rework_wave(&conn, &defect).unwrap();
        assert_eq!(out.cloned.len(), 4, "汇合点 E 只克隆一次");
        let map: HashMap<&str, &str> = out
            .cloned
            .iter()
            .map(|(o, n)| (o.as_str(), n.as_str()))
            .collect();
        let e2 = map["E"];
        let mut expected = vec![map["C"].to_string(), map["D"].to_string()];
        expected.sort();
        assert_eq!(deps_of(&conn, e2), expected);
        assert!(queries::assert_rework_invariants(&conn, "m1").is_ok());
    }

    #[test]
    fn running_descendant_is_cancelled_and_reported() {
        let conn = setup();
        task(&conn, "B", "completed");
        task(&conn, "C", "running");
        dep(&conn, "C", "B");
        let defect = file_defect(&conn, "d1", "B", None);

        let out = expand_rework_wave(&conn, &defect).unwrap();
        assert_eq!(out.cancelled_running, vec!["C".to_string()]);
        assert_eq!(status_of(&conn, "C"), "cancelled");
        // 调用方靠这个列表去停 agent 进程。
        assert!(out.cloned.iter().any(|(o, _)| o == "C"));
    }

    // ---- 字段与引用重映射 ----

    #[test]
    fn clone_preserves_planning_fields_and_resets_runtime_fields() {
        let conn = setup();
        task(&conn, "B", "completed");
        conn.execute(
            "UPDATE tasks SET role = 'tester', expected_output = 'a report',
                              complexity = 'high', guardrail_retry_budget = 7,
                              guardrail_retry_count = 3, actual_files_modified = '[\"a.rs\"]',
                              completion_summary = 'done', agent_branch = 'agent/B',
                              last_error = 'boom', last_failed_at = datetime('now'),
                              kind = 'work'
             WHERE id = 'B'",
            [],
        )
        .unwrap();
        let defect = file_defect(&conn, "d1", "B", None);

        let out = expand_rework_wave(&conn, &defect).unwrap();
        let b2 = &out.root_clone_id;

        let (role, expected, complexity, budget): (String, String, String, i64) = conn
            .query_row(
                "SELECT role, expected_output, complexity, guardrail_retry_budget FROM tasks WHERE id = ?1",
                [b2],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            (role.as_str(), expected.as_str(), complexity.as_str(), budget),
            ("tester", "a report", "high", 7),
            "计划字段必须原样继承"
        );

        let (agent, completed_at, retry, files, summary, branch, err): (
            Option<String>,
            Option<String>,
            i64,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
        ) = conn
            .query_row(
                "SELECT assigned_agent_id, completed_at, guardrail_retry_count,
                        actual_files_modified, completion_summary, agent_branch, last_error
                 FROM tasks WHERE id = ?1",
                [b2],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            (agent, completed_at, retry, files.as_str(), summary, branch, err),
            (None, None, 0, "[]", None, None, None),
            "运行时字段必须全部重置——继承任何一个都会让克隆节点被误判为已跑过"
        );

        let meta = queries::get_task_rework_meta(&conn, b2).unwrap().unwrap();
        assert_eq!(meta.original_task_id.as_deref(), Some("B"));
        assert_eq!(meta.iteration, 2);
        assert!(meta.superseded_by.is_none());
        assert!(meta.rework_reason.unwrap().contains("factorial breaks"));
    }

    #[test]
    fn chain_root_stays_the_original_across_generations() {
        let conn = setup();
        task(&conn, "B", "completed");
        let d1 = file_defect(&conn, "d1", "B", None);
        let out1 = expand_rework_wave(&conn, &d1).unwrap();
        let b2 = out1.root_clone_id.clone();

        conn.execute(
            "UPDATE tasks SET status = 'completed' WHERE id = ?1",
            [&b2],
        )
        .unwrap();
        let d2 = file_defect(&conn, "d2", &b2, None);
        let out2 = expand_rework_wave(&conn, &d2).unwrap();

        let meta = queries::get_task_rework_meta(&conn, &out2.root_clone_id)
            .unwrap()
            .unwrap();
        // 第三代的链根仍是 B，不是 B'——否则 I3 的分组会把每一代拆成独立链。
        assert_eq!(meta.original_task_id.as_deref(), Some("B"));
        assert_eq!(meta.iteration, 3);
        assert!(queries::find_rework_chain_violations(&conn, "m1")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn consumes_artifacts_are_remapped_for_clones_and_active_downstream() {
        let conn = setup();
        task(&conn, "B", "completed");
        task(&conn, "C", "completed");
        task(&conn, "D", "pending");
        dep(&conn, "C", "B");
        dep(&conn, "D", "C");
        conn.execute(
            "UPDATE tasks SET consumes_artifacts = '[\"B.parser\"]' WHERE id = 'C'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE tasks SET consumes_artifacts = '[\"C.report\",\"B.parser\"]' WHERE id = 'D'",
            [],
        )
        .unwrap();
        let defect = file_defect(&conn, "d1", "B", None);

        let out = expand_rework_wave(&conn, &defect).unwrap();
        let map: HashMap<&str, &str> = out
            .cloned
            .iter()
            .map(|(o, n)| (o.as_str(), n.as_str()))
            .collect();

        let c2_consumes: String = conn
            .query_row(
                "SELECT consumes_artifacts FROM tasks WHERE id = ?1",
                [map["C"]],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(c2_consumes, format!("[\"{}.parser\"]", map["B"]));

        // D 没被克隆，但它的边已改指 C'，consumes 必须同步到新 id。
        let d_consumes: String = conn
            .query_row("SELECT consumes_artifacts FROM tasks WHERE id = 'D'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            d_consumes,
            format!("[\"{}.report\",\"{}.parser\"]", map["C"], map["B"])
        );
    }

    #[test]
    fn merge_parents_are_remapped() {
        let conn = setup();
        task(&conn, "B", "completed");
        task(&conn, "X", "completed");
        task(&conn, "M", "completed");
        dep(&conn, "M", "B");
        dep(&conn, "M", "X");
        conn.execute(
            "UPDATE tasks SET kind = 'merge', merge_parents = '[\"B\",\"X\"]' WHERE id = 'M'",
            [],
        )
        .unwrap();
        let defect = file_defect(&conn, "d1", "B", None);

        let out = expand_rework_wave(&conn, &defect).unwrap();
        let map: HashMap<&str, &str> = out
            .cloned
            .iter()
            .map(|(o, n)| (o.as_str(), n.as_str()))
            .collect();
        let m2_parents: String = conn
            .query_row(
                "SELECT merge_parents FROM tasks WHERE id = ?1",
                [map["M"]],
                |r| r.get(0),
            )
            .unwrap();
        // B 被克隆 → 换成 B'；X 没被克隆 → 保持不变。
        assert_eq!(m2_parents, format!("[\"{}\",\"X\"]", map["B"]));
    }

    #[test]
    fn artifact_declarations_are_cloned_unpublished() {
        let conn = setup();
        task(&conn, "B", "completed");
        conn.execute(
            "INSERT INTO artifacts (id, mission_id, producer_task_id, type, local_name, summary, file_paths, published)
             VALUES ('B.parser', 'm1', 'B', 'code_module', 'parser', 'the parser', '[\"src/p.rs\"]', 1)",
            [],
        )
        .unwrap();
        let defect = file_defect(&conn, "d1", "B", None);

        let out = expand_rework_wave(&conn, &defect).unwrap();
        let b2 = &out.root_clone_id;

        let (typ, summary, paths, published): (String, String, String, i64) = conn
            .query_row(
                "SELECT type, summary, file_paths, published FROM artifacts WHERE id = ?1",
                [format!("{b2}.parser")],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!((typ.as_str(), summary.as_str()), ("code_module", "the parser"));
        assert_eq!(
            (paths.as_str(), published),
            ("[]", 0),
            "克隆继承声明但不继承产物——必须自己重新 publish"
        );

        // 旧 artifact 原样保留，publish 不会撞 AlreadyPublished（id 前缀不同）。
        let old_published: i64 = conn
            .query_row("SELECT published FROM artifacts WHERE id = 'B.parser'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(old_published, 1);
    }

    #[test]
    fn edge_artifact_refs_are_remapped() {
        let conn = setup();
        task(&conn, "B", "completed");
        task(&conn, "D", "pending");
        conn.execute(
            "INSERT INTO task_dependencies (task_id, depends_on, kind, artifact_refs)
             VALUES ('D', 'B', 'producer', '[\"B.parser\"]')",
            [],
        )
        .unwrap();
        let defect = file_defect(&conn, "d1", "B", None);

        let out = expand_rework_wave(&conn, &defect).unwrap();
        let b2 = &out.root_clone_id;
        let (depends_on, kind, refs): (String, String, String) = conn
            .query_row(
                "SELECT depends_on, kind, artifact_refs FROM task_dependencies WHERE task_id = 'D'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(&depends_on, b2);
        assert_eq!(kind, "producer", "边的 kind 必须保留");
        assert_eq!(refs, format!("[\"{b2}.parser\"]"));
    }

    #[test]
    fn remap_artifact_id_leaves_unknown_and_dotless_ids_alone() {
        let map = HashMap::from([("B".to_string(), "B2".to_string())]);
        assert_eq!(remap_artifact_id("B.parser", &map), "B2.parser");
        assert_eq!(remap_artifact_id("X.parser", &map), "X.parser");
        assert_eq!(remap_artifact_id("nodot", &map), "nodot");
        // 畸形 JSON 原样返回，不写坏列。
        assert_eq!(remap_artifact_ref_json("not json", &map), "not json");
    }

    // ---- 准入 ----

    #[test]
    fn admit_rejects_minor_by_default_and_accepts_when_enabled() {
        let conn = setup();
        task(&conn, "B", "completed");
        queries::insert_defect_report(
            &conn,
            &NewDefectReport {
                id: "d1",
                mission_id: "m1",
                target_task_id: "B",
                reporter_task_id: None,
                source: "evaluator",
                severity: "minor",
                artifact_ref: None,
                evidence: "",
                description: "naming nit",
            },
        )
        .unwrap();
        let defect = queries::get_defect_report(&conn, "d1").unwrap().unwrap();

        assert!(matches!(
            admit(&conn, &defect, ReworkPolicy::default()).unwrap(),
            Admission::Reject(_)
        ));
        let lenient = ReworkPolicy {
            accept_minor: true,
            ..ReworkPolicy::default()
        };
        assert_eq!(admit(&conn, &defect, lenient).unwrap(), Admission::Accept);
    }

    #[test]
    fn admit_rejects_defect_against_already_superseded_target() {
        let conn = setup();
        task(&conn, "B", "completed");
        let d1 = file_defect(&conn, "d1", "B", None);
        expand_rework_wave(&conn, &d1).unwrap();

        // 另一个下游此刻才对旧 B 提缺陷——新版本可能已经修好了，不该再开一波。
        let d2 = file_defect(&conn, "d2", "B", None);
        match admit(&conn, &d2, ReworkPolicy::default()).unwrap() {
            Admission::Reject(r) => assert!(r.contains("already superseded"), "{r}"),
            other => panic!("expected reject, got {other:?}"),
        }
    }

    #[test]
    fn admit_rejects_when_chain_hits_max_iteration() {
        let conn = setup();
        task(&conn, "B", "completed");
        conn.execute("UPDATE tasks SET iteration = 3 WHERE id = 'B'", [])
            .unwrap();
        let defect = file_defect(&conn, "d1", "B", None);
        match admit(&conn, &defect, ReworkPolicy::default()).unwrap() {
            Admission::Reject(r) => assert!(r.contains("iteration"), "{r}"),
            other => panic!("expected reject, got {other:?}"),
        }
    }

    #[test]
    fn consume_defect_rejects_and_trips_breaker_when_budget_exhausted() {
        let conn = setup();
        task(&conn, "B", "completed");
        let policy = ReworkPolicy {
            max_total_waves: 1,
            ..ReworkPolicy::default()
        };
        queries::increment_mission_rework_waves(&conn, "m1").unwrap();
        let defect = file_defect(&conn, "d1", "B", None);

        assert!(consume_defect(&conn, &defect, policy).unwrap().is_none());
        let row = queries::get_defect_report(&conn, "d1").unwrap().unwrap();
        assert_eq!(row.status, "rejected");
        assert!(row.rejection_reason.unwrap().contains("budget exhausted"));
        // AC-7：拒绝不消耗预算。
        assert_eq!(queries::get_mission_rework_waves_used(&conn, "m1").unwrap(), 1);
        assert!(queries::get_rework_summary(&conn, "m1")
            .unwrap()
            .budget_exhausted_at
            .is_some());
    }

    #[test]
    fn consume_defect_accepts_and_links_resolution_task() {
        let conn = setup();
        linear_mission(&conn);
        let defect = file_defect(&conn, "d1", "B", Some("C"));

        let out = consume_defect(&conn, &defect, ReworkPolicy::default())
            .unwrap()
            .unwrap();
        let row = queries::get_defect_report(&conn, "d1").unwrap().unwrap();
        assert_eq!(row.status, "accepted");
        assert_eq!(row.resolution_task_id.as_deref(), Some(out.root_clone_id.as_str()));
        // 门槛 1 现在放行了：open defect 归零。
        assert_eq!(queries::count_open_defects(&conn, "m1").unwrap(), 0);
    }

    // ---- 与终态 / frontier 的联动 ----

    #[test]
    fn mission_completes_on_the_new_chain_and_merges_only_new_commits() {
        let conn = setup();
        linear_mission(&conn);
        let defect = file_defect(&conn, "d1", "B", Some("C"));
        let out = expand_rework_wave(&conn, &defect).unwrap();

        // 返工链跑完。
        for (_, new_id) in &out.cloned {
            conn.execute(
                "UPDATE tasks SET status = 'completed', assigned_agent_id = 'agent-' || id,
                                  completed_at = datetime('now') WHERE id = ?1",
                [new_id],
            )
            .unwrap();
        }
        conn.execute(
            "UPDATE tasks SET status = 'completed', completed_at = datetime('now') WHERE id = 'D'",
            [],
        )
        .unwrap();

        assert_eq!(
            queries::check_mission_terminal(&conn, "m1").unwrap(),
            Some("completed".into())
        );

        // frontier 只有 D —— 旧 B/C 的 commit 绝不能进 main。
        let frontier: Vec<String> = queries::get_frontier_completed_tasks(&conn, "m1")
            .unwrap()
            .into_iter()
            .map(|(t, _, _)| t)
            .collect();
        assert_eq!(frontier, vec!["D".to_string()]);
    }

    #[test]
    fn expansion_leaves_dag_acyclic() {
        let conn = setup();
        linear_mission(&conn);
        let defect = file_defect(&conn, "d1", "B", Some("C"));
        expand_rework_wave(&conn, &defect).unwrap();
        // 逻辑上是"回到 B 重做"的环，物理上仍是 DAG。
        assert!(queries::find_dependency_cycle(&conn, "m1").unwrap().is_none());
    }

    #[test]
    fn expansion_is_atomic_on_invariant_failure() {
        let conn = setup();
        linear_mission(&conn);
        // 预先制造一个环，让提交前的 I2 校验必然失败。
        dep(&conn, "A", "D");
        let defect = file_defect(&conn, "d1", "B", Some("C"));

        assert!(expand_rework_wave(&conn, &defect).is_err());

        // 回滚干净：没有新任务、没有新 wave、预算没动、defect 仍 open。
        let task_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM tasks WHERE mission_id = 'm1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(task_count, 4);
        assert!(queries::list_rework_waves(&conn, "m1").unwrap().is_empty());
        assert_eq!(queries::get_mission_rework_waves_used(&conn, "m1").unwrap(), 0);
        assert_eq!(queries::count_open_defects(&conn, "m1").unwrap(), 1);
        assert!(queries::get_task_rework_meta(&conn, "B")
            .unwrap()
            .unwrap()
            .superseded_by
            .is_none());
    }

    // =================================================================
    // AC-4：随机 DAG × 随机展开的属性测试
    // =================================================================

    /// xorshift64\* —— 手搓 PRNG 而不是引 `rand`。
    ///
    /// `rand` 不在依赖里，为一个测试加一条依赖不划算；更要紧的是属性测试必须
    /// **可复现**——断言炸了得能拿失败的种子原地重跑，随机源就不能是进程级的
    /// 全局熵。
    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            // 0 是 xorshift 的不动点，会把整个序列退化成常量。
            Self(seed | 1)
        }

        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        /// `[0, n)`。取模偏置在 n ≤ 32 时可忽略，这里的 n 全是小常数。
        fn below(&mut self, n: usize) -> usize {
            (self.next_u64() % n as u64) as usize
        }

        /// `[lo, hi]`，闭区间。
        fn range(&mut self, lo: usize, hi: usize) -> usize {
            lo + self.below(hi - lo + 1)
        }
    }

    #[derive(Clone, Debug)]
    struct Row {
        id: String,
        status: String,
        superseded_by: Option<String>,
        iteration: i64,
        original: Option<String>,
    }

    fn task_rows(conn: &Connection) -> Vec<Row> {
        let mut stmt = conn
            .prepare(
                "SELECT id, status, superseded_by, iteration, original_task_id
                 FROM tasks WHERE mission_id = 'm1' ORDER BY id",
            )
            .unwrap();
        let rows = stmt
            .query_map([], |r| {
                Ok(Row {
                    id: r.get(0)?,
                    status: r.get(1)?,
                    superseded_by: r.get(2)?,
                    iteration: r.get(3)?,
                    original: r.get(4)?,
                })
            })
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        rows
    }

    /// 随机生成一个 5-30 节点的 DAG，附一组**语义合法**的状态。
    ///
    /// "语义合法"这条约束不能省：真实调度器绝不会让一个节点在上游没跑完时变成
    /// `completed`。放任状态乱掷会造出 DAG 里根本不可能出现的形态，然后测出一堆
    /// 永远不会发生的"失败"，把真信号淹掉。
    fn gen_random_dag(conn: &Connection, rng: &mut Rng) {
        let n = rng.range(5, 30);
        let ids: Vec<String> = (0..n).map(|i| format!("n{i:02}")).collect();
        let mut status: Vec<&str> = Vec::with_capacity(n);

        for i in 0..n {
            // 父节点只从更小的下标里挑 —— 无环是构造性的，不靠事后检测。
            let mut parents: Vec<usize> = Vec::new();
            if i > 0 {
                for _ in 0..rng.below(3) {
                    let p = rng.below(i);
                    if !parents.contains(&p) {
                        parents.push(p);
                    }
                }
            }
            let ready_to_run = parents.iter().all(|&p| status[p] == "completed");
            let s = if !ready_to_run {
                "pending"
            } else {
                match rng.below(10) {
                    0..=5 => "completed",
                    6 => "failed",
                    7 => "running",
                    8 => "cancelled",
                    _ => "ready",
                }
            };
            status.push(s);
            task(conn, &ids[i], s);
            for p in parents {
                dep(conn, &ids[i], &ids[p]);
            }
        }
    }

    /// 把当前可跑的活跃节点随机推进到 `completed`，模拟 scheduler 跑完一轮。
    ///
    /// 没有这一步，克隆节点会一直停在 `pending`/`ready`，后续几波就只能打在
    /// 那些还没被返工过的老节点上，`iteration` 永远停在 2 —— 单节点迭代上限
    /// 那条准入分支一次也走不到。属性测试得让链真的长起来。
    fn advance_random(conn: &Connection, rng: &mut Rng) {
        for _ in 0..3 {
            let mut stmt = conn
                .prepare(
                    "SELECT t.id FROM tasks t
                     WHERE t.mission_id = 'm1' AND t.superseded_by IS NULL
                       AND t.status IN ('pending', 'ready')
                       AND NOT EXISTS (
                           SELECT 1 FROM task_dependencies td
                           JOIN tasks p ON p.id = td.depends_on
                           WHERE td.task_id = t.id AND p.status <> 'completed')
                     ORDER BY t.id",
                )
                .unwrap();
            let runnable: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap();
            drop(stmt);
            if runnable.is_empty() {
                return;
            }
            for id in runnable {
                if rng.below(4) > 0 {
                    conn.execute("UPDATE tasks SET status = 'completed' WHERE id = ?1", [&id])
                        .unwrap();
                }
            }
        }
    }

    /// I1 与 I5。
    ///
    /// `assert_rework_invariants` 覆盖 I2/I3/I4，这两条它管不到：I1（`superseded_by`
    /// 写一次）是**跨时刻**的性质，单看一个快照看不出来，必须拿前后两个快照对；
    /// I5（没跑过的节点不被 supersede）是准入的责任，而准入在展开事务之外，
    /// 事务尾部那次校验够不着。
    fn assert_i1_i5(before: &[Row], after: &[Row], ctx: &str) {
        let prior: HashMap<&str, &Option<String>> =
            before.iter().map(|r| (r.id.as_str(), &r.superseded_by)).collect();

        for row in after {
            if let Some(Some(old_ptr)) = prior.get(row.id.as_str()) {
                assert_eq!(
                    row.superseded_by.as_deref(),
                    Some(old_ptr.as_str()),
                    "{ctx}: I1 violated — `{}`.superseded_by changed after it was set",
                    row.id
                );
            }
            if row.superseded_by.is_some() {
                assert!(
                    RUN_STATUSES.contains(&row.status.as_str()),
                    "{ctx}: I5 violated — `{}` was superseded while still `{}`",
                    row.id,
                    row.status
                );
            }
        }
    }

    /// AC-4：随机 20 个 DAG（5-30 节点）× 随机 1-8 次展开，每波之后断言 I1-I5。
    ///
    /// 前面那些用例每个都盯着一种手写形态（链、菱形、剪枝……）。它们证明的是
    /// "我想到的情况是对的"，而这次改动最贵的失败模式恰恰是**没想到的形态**：
    /// 一个已经返工过两代的节点，其下游又被另一波 cascade 波及，边该指哪一代。
    /// 随机生成 + 每波全量校验是唯一能覆盖这类交叉的手段。
    ///
    /// 预算和迭代上限故意随机取小值，让"拒绝"分支也被真正走到 —— 拒绝会写
    /// `rejection_reason`、可能打断路器，不是空操作，同样得守住不变式。
    #[test]
    fn random_dags_survive_random_rework_waves() {
        for case in 0..20u64 {
            let seed = 0x5EED_0000 + case;
            let mut rng = Rng::new(seed);
            let conn = setup();
            gen_random_dag(&conn, &mut rng);

            let policy = ReworkPolicy {
                max_total_waves: rng.range(1, 6) as i64,
                max_iteration: rng.range(2, 5) as i64,
                accept_minor: false,
            };

            let rounds = rng.range(1, 8);
            for round in 0..rounds {
                let ctx = format!("seed={seed:#x} round={round} policy={policy:?}");
                let before = task_rows(&conn);

                // 1/4 概率故意投一个非法目标（已废弃 / 还没跑过），验证准入挡得住。
                let want_invalid = rng.below(4) == 0;
                let pool: Vec<&Row> = before
                    .iter()
                    .filter(|r| {
                        let eligible =
                            r.superseded_by.is_none() && RUN_STATUSES.contains(&r.status.as_str());
                        eligible != want_invalid
                    })
                    .collect();
                if pool.is_empty() {
                    continue;
                }
                // 1/3 概率专挑代数最高的节点下手。
                //
                // 纯均匀抽样几乎打不到多代链：一个 30 节点的 mission 里克隆只占
                // 个位数，随机挑中的基本都是从没返工过的原始节点，`iteration`
                // 永远停在 2。而"返工过两代的节点，其下游又被另一波 cascade 波及"
                // 恰恰是最容易写错边的形态——不偏一下，这个测试就测不到它。
                let target = if !want_invalid && rng.below(3) == 0 {
                    let top = pool.iter().map(|r| r.iteration).max().unwrap();
                    let deepest: Vec<&&Row> = pool.iter().filter(|r| r.iteration == top).collect();
                    deepest[rng.below(deepest.len())].id.clone()
                } else {
                    pool[rng.below(pool.len())].id.clone()
                };

                let defect = file_defect(&conn, &format!("d{case}-{round}"), &target, None);
                let outcome = consume_defect(&conn, &defect, policy).unwrap();
                let after = task_rows(&conn);

                queries::assert_rework_invariants(&conn, "m1")
                    .unwrap_or_else(|e| panic!("{ctx}: {e}"));
                assert!(
                    queries::find_dependency_cycle(&conn, "m1").unwrap().is_none(),
                    "{ctx}: I2 violated — expansion introduced a cycle"
                );
                assert_i1_i5(&before, &after, &ctx);

                match outcome {
                    None => {
                        // 拒绝必须是纯记账。
                        assert_eq!(
                            after.len(),
                            before.len(),
                            "{ctx}: a rejected defect still created tasks"
                        );
                        let d = queries::get_defect_report(&conn, &defect.id).unwrap().unwrap();
                        assert_eq!(d.status, "rejected", "{ctx}");
                        assert!(
                            d.rejection_reason.is_some(),
                            "{ctx}: rejection must carry a reason (it is shown to the user verbatim)"
                        );
                    }
                    Some(out) => {
                        assert!(!want_invalid, "{ctx}: admission let an invalid target through");
                        assert_eq!(after.len(), before.len() + out.cloned.len(), "{ctx}");
                        assert_eq!(out.superseded.len(), out.cloned.len(), "{ctx}");
                        assert!(
                            out.waves_used <= policy.max_total_waves,
                            "{ctx}: wave budget overrun ({} used)",
                            out.waves_used
                        );

                        let by_id: HashMap<&str, &Row> =
                            after.iter().map(|r| (r.id.as_str(), r)).collect();
                        for (old, new) in &out.cloned {
                            let o = by_id[old.as_str()];
                            let c = by_id[new.as_str()];
                            assert_eq!(c.iteration, o.iteration + 1, "{ctx}: iteration must advance");
                            let root = o.original.clone().unwrap_or_else(|| o.id.clone());
                            assert_eq!(
                                c.original.as_deref(),
                                Some(root.as_str()),
                                "{ctx}: chain root drifted on clone of `{old}`"
                            );
                        }

                        // 迭代上限只约束**被投诉的**节点。级联下来的后代可能自带更高
                        // 代数（它们各自被单独返工过），拿同一把尺子量它们会误报——
                        // 兜住整体规模的是波次预算，不是这条。
                        let root = by_id[out.root_clone_id.as_str()];
                        assert!(
                            root.iteration <= policy.max_iteration,
                            "{ctx}: root clone reached iteration {} above the cap",
                            root.iteration
                        );
                    }
                }

                advance_random(&conn, &mut rng);
            }
        }
    }

    // =================================================================
    // 下游 agent 上报通道（`report_upstream_defect` 的 DB 半边）
    // =================================================================

    /// 把 agent 绑到 task 上。`tasks` 里的 `assigned_agent_id` 只是反向指针，
    /// `get_task_id_for_agent` 查的是 `agents.task_id`，两边都得有才连得通。
    fn agent(conn: &Connection, agent_id: &str, task_id: Option<&str>) {
        conn.execute(
            "INSERT INTO agents (id, name, task_id, status) VALUES (?1, ?1, ?2, 'running')",
            params![agent_id, task_id],
        )
        .unwrap();
    }

    fn req<'a>(target: &'a str, description: &'a str) -> AgentDefectRequest<'a> {
        AgentDefectRequest {
            target_task_id: target,
            severity: "blocking",
            description,
            evidence: "cargo test -p core fails at engine.rs:12",
            artifact_ref: None,
        }
    }

    fn open_defects(conn: &Connection) -> Vec<DefectReport> {
        queries::list_open_defects(conn, "m1").unwrap()
    }

    #[test]
    fn agent_report_files_an_open_defect_against_an_upstream_task() {
        let conn = setup();
        task(&conn, "A", "completed");
        task(&conn, "B", "running");
        dep(&conn, "B", "A");
        agent(&conn, "ag-b", Some("B"));

        let filed =
            file_agent_defect_report(&conn, "ag-b", &req("A", "factorial is wrong for n < 2"))
                .unwrap();

        assert_eq!(filed.mission_id, "m1");
        assert_eq!(filed.reporter_task_id, "B");
        assert!(!filed.was_duplicate);

        let open = open_defects(&conn);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, filed.defect_id);
        assert_eq!(open[0].target_task_id, "A");
        assert_eq!(open[0].reporter_task_id.as_deref(), Some("B"));
        // `source` 是四路分派里唯一的来源标签，UI 靠它区分"agent 说的"和"人说的"。
        assert_eq!(open[0].source, "downstream_agent");
        assert_eq!(open[0].severity, "blocking");
        assert_eq!(open[0].status, "open");
    }

    #[test]
    fn transitive_ancestors_are_valid_targets_but_siblings_and_descendants_are_not() {
        // A -> B -> C 一条链，外加一个与 C 无因果关系的旁支 S。
        let conn = setup();
        for id in ["A", "B", "C", "S"] {
            task(&conn, id, "completed");
        }
        dep(&conn, "B", "A");
        dep(&conn, "C", "B");
        agent(&conn, "ag-c", Some("C"));

        // 隔代祖先合法：C 消费的是 B 的产物，但 B 的产物由 A 决定，
        // 根子在 A 上的缺陷只能投诉 A——挡掉隔代等于把这类缺陷永久关在门外。
        file_agent_defect_report(&conn, "ag-c", &req("A", "root cause in A")).unwrap();

        // 旁支不合法，且报错要列出合法 id 供模型自纠。
        let err = file_agent_defect_report(&conn, "ag-c", &req("S", "unrelated"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("not an upstream dependency"), "{err}");
        assert!(err.contains('A') && err.contains('B'), "{err}");
        assert!(!err.contains(", S") && !err.contains("[S"), "{err}");

        // 自己也不合法：投诉自己不会触发返工语义，只会白占一条记录。
        assert!(file_agent_defect_report(&conn, "ag-c", &req("C", "myself")).is_err());
    }

    #[test]
    fn root_task_report_explains_that_there_is_no_upstream() {
        let conn = setup();
        task(&conn, "A", "running");
        agent(&conn, "ag-a", Some("A"));

        let err = file_agent_defect_report(&conn, "ag-a", &req("A", "anything"))
            .unwrap_err()
            .to_string();
        // 空祖先集给的是另一句话：列一个空清单会让模型以为是自己抄错了 id。
        assert!(err.contains("This task has no upstream dependencies."), "{err}");
        assert!(open_defects(&conn).is_empty());
    }

    #[test]
    fn repeated_report_of_the_same_complaint_is_deduplicated() {
        let conn = setup();
        task(&conn, "A", "completed");
        task(&conn, "B", "running");
        dep(&conn, "B", "A");
        agent(&conn, "ag-b", Some("B"));

        let first =
            file_agent_defect_report(&conn, "ag-b", &req("A", "Factorial   is WRONG for n<2"))
                .unwrap();
        // 大小写与空白折叠后同一句话 —— 模型复述自己上一轮的话时几乎不会逐字相同。
        let second =
            file_agent_defect_report(&conn, "ag-b", &req("A", "factorial is wrong for n<2"))
                .unwrap();

        assert!(!first.was_duplicate);
        assert!(second.was_duplicate);
        // 返回既有 id 而不是新 id：这条要是错了，工具会告诉 agent 一个查不到的 defect。
        assert_eq!(second.defect_id, first.defect_id);
        assert_eq!(open_defects(&conn).len(), 1);

        // 换个说法就是另一件事，不该被折叠掉。
        let third = file_agent_defect_report(&conn, "ag-b", &req("A", "off-by-one in the loop bound"))
            .unwrap();
        assert!(!third.was_duplicate);
        assert_eq!(open_defects(&conn).len(), 2);
    }

    #[test]
    fn unbound_agent_cannot_file_a_report() {
        let conn = setup();
        task(&conn, "A", "completed");
        // dev-only agent：没有 task 绑定，反查不出 reporter，也就无从校验闭包。
        agent(&conn, "ag-dev", None);

        let err = file_agent_defect_report(&conn, "ag-dev", &req("A", "x"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("no task binding"), "{err}");
        assert!(open_defects(&conn).is_empty());
    }

    #[test]
    fn agent_report_flows_into_a_rework_wave() {
        // 整条通道的接缝测试：上报进来的 defect 必须能被 `consume_defect` 原样消费。
        // 分开测两半都过、接起来不通，是这次拆函数最想避免的失败模式。
        let conn = setup();
        task(&conn, "A", "completed");
        task(&conn, "B", "completed");
        dep(&conn, "B", "A");
        agent(&conn, "ag-b", Some("B"));

        let filed = file_agent_defect_report(&conn, "ag-b", &req("A", "wrong for n < 2")).unwrap();
        let defect = queries::get_defect_report(&conn, &filed.defect_id)
            .unwrap()
            .unwrap();
        let out = consume_defect(&conn, &defect, ReworkPolicy::default())
            .unwrap()
            .expect("a blocking defect from a downstream agent must be admitted");

        // A 被克隆，B 作为"已跑过的活跃后代"一并克隆——上报者自己也要重跑，
        // 因为它这一轮的产出是基于坏产物做出来的。
        assert_eq!(out.cloned.len(), 2);
        assert_eq!(out.cloned[0].0, "A");
        assert!(out.cloned.iter().any(|(old, _)| old == "B"));
        assert!(open_defects(&conn).is_empty());
        queries::assert_rework_invariants(&conn, "m1").unwrap();
    }

    #[test]
    fn disabling_the_rework_loop_settles_open_defects_instead_of_hanging_the_mission() {
        let conn = setup();
        task(&conn, "A", "completed");
        task(&conn, "B", "completed");
        dep(&conn, "B", "A");
        agent(&conn, "ag-b", Some("B"));
        file_agent_defect_report(&conn, "ag-b", &req("A", "wrong for n < 2")).unwrap();

        // 门槛 1：defect 未决时不宣布终态。这是对的——但如果 defect 永远不会被
        // 消费（开关关着），它就变成了永久挂起。
        assert_eq!(queries::check_mission_terminal(&conn, "m1").unwrap(), None);

        let reason = "rework loop disabled in settings";
        let rejected = reject_all_open_defects(&conn, "m1", reason).unwrap();
        assert_eq!(rejected.len(), 1);

        // 落定之后 mission 恢复可终结，且理由留在案上而不是被静默丢弃。
        assert_eq!(
            queries::check_mission_terminal(&conn, "m1").unwrap().as_deref(),
            Some("completed")
        );
        let all = queries::list_defects_for_mission(&conn, "m1").unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].status, "rejected");
        assert_eq!(all[0].rejection_reason.as_deref(), Some(reason));

        // 幂等：再关一次不该报错、也不该重复发事件（返回空表示没有新落定的）。
        assert!(reject_all_open_defects(&conn, "m1", reason).unwrap().is_empty());
    }
}
