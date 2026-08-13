/// Reusable query helpers for agent_events, agents, and scheduler tables.
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

pub fn insert_agent(conn: &Connection, id: &str, name: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO agents (id, name, status) VALUES (?1, ?2, 'idle')",
        params![id, name],
    )?;
    Ok(())
}

pub fn insert_event(
    conn: &Connection,
    id: &str,
    agent_id: &str,
    step: i64,
    kind: &str,
    content: &str,
) -> Result<()> {
    insert_event_with_meta(conn, id, agent_id, step, kind, content, None)
}

/// Single-Agent Uplift Phase 0.2: 持久化结构化 event meta。
/// `meta` 为 JSON 字符串（已序列化），调用方负责保证可解析。
pub fn insert_event_with_meta(
    conn: &Connection,
    id: &str,
    agent_id: &str,
    step: i64,
    kind: &str,
    content: &str,
    meta: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO agent_events (id, agent_id, step, kind, content, meta) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, agent_id, step, kind, content, meta],
    )?;
    Ok(())
}

pub struct EventRow {
    pub id: String,
    pub agent_id: String,
    pub step: i64,
    pub kind: String,
    pub content: String,
    pub meta: Option<String>,
    pub created_at: String,
}

pub fn get_events_for_agent(conn: &Connection, agent_id: &str) -> Result<Vec<EventRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, agent_id, step, kind, content, meta, created_at
         FROM agent_events WHERE agent_id = ?1 ORDER BY created_at ASC",
    )?;
    let rows = stmt
        .query_map(params![agent_id], |row| {
            Ok(EventRow {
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
}

// ---- Single-Agent Uplift Phase 1.2: agent_todos helpers ----

#[derive(Debug, Clone, serde::Serialize)]
pub struct TodoRow {
    pub id: String,
    pub agent_id: String,
    pub order_idx: i64,
    pub content: String,
    pub status: String,
    pub updated_at: String,
}

/// 列出某 agent 的 todo 清单，按 order_idx 升序。
pub fn list_agent_todos(conn: &Connection, agent_id: &str) -> Result<Vec<TodoRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, agent_id, order_idx, content, status, updated_at \
         FROM agent_todos WHERE agent_id = ?1 ORDER BY order_idx ASC",
    )?;
    let rows = stmt
        .query_map(params![agent_id], |row| {
            Ok(TodoRow {
                id: row.get(0)?,
                agent_id: row.get(1)?,
                order_idx: row.get(2)?,
                content: row.get(3)?,
                status: row.get(4)?,
                updated_at: row.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub struct TodoInput<'a> {
    pub id: &'a str,
    pub content: &'a str,
    pub status: &'a str,
}

/// 全量替换某 agent 的 todo 清单。一次事务里清空 + 重写，避免半状态。
/// 语义对齐 Cursor / Claude Code 的 TodoWrite：每次调用都是"我现在的清单是这样"。
pub fn replace_agent_todos(
    conn: &Connection,
    agent_id: &str,
    todos: &[TodoInput<'_>],
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "DELETE FROM agent_todos WHERE agent_id = ?1",
        params![agent_id],
    )?;
    for (idx, td) in todos.iter().enumerate() {
        tx.execute(
            "INSERT INTO agent_todos (agent_id, id, order_idx, content, status, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, datetime('now'))",
            params![agent_id, td.id, idx as i64, td.content, td.status],
        )?;
    }
    tx.commit()?;
    Ok(())
}

// ---- Scheduler query helpers ----

pub struct ReadyTask {
    pub id: String,
    pub title: String,
    pub description: String,
    /// Explicit Merge Node v1：`"work"` 或 `"merge"`；scheduler 据此分支构造 prompt。
    /// 兼容旧 mission：迁移 029 给 NULL 兜底 `'work'`，所以这里永远拿到非空值。
    pub kind: String,
    /// 仅 `kind == "merge"` 时填充：merge 节点的 2 个 parent task DB id（JSON）。
    pub merge_parents_json: Option<String>,
}

pub fn get_ready_tasks_for_mission(
    conn: &Connection,
    mission_id: &str,
    limit: i64,
) -> Result<Vec<ReadyTask>> {
    let mut stmt = conn.prepare(
        // 返工平面：被 supersede 的节点即使残留 `ready` 状态也永不再派发。
        // （克隆发生时 running 节点会被取消落 `cancelled`，但 ready 节点保持
        //  原状态不变——`superseded_by` 是正交轴，见迁移 044 的设计说明。）
        "SELECT id, title, description, kind, merge_parents FROM tasks
         WHERE mission_id = ?1 AND status = 'ready' AND superseded_by IS NULL
         LIMIT ?2",
    )?;
    let tasks = stmt
        .query_map(params![mission_id, limit], |row| {
            Ok(ReadyTask {
                id: row.get(0)?,
                title: row.get(1)?,
                description: row.get(2)?,
                kind: row
                    .get::<_, Option<String>>(3)?
                    .unwrap_or_else(|| "work".into()),
                merge_parents_json: row.get(4)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(tasks)
}

/// Atomically claim a task: set ready → running. Returns true if this call won the claim.
pub fn claim_task(conn: &Connection, task_id: &str) -> Result<bool> {
    let rows = conn.execute(
        "UPDATE tasks SET status = 'running' WHERE id = ?1 AND status = 'ready'",
        [task_id],
    )?;
    Ok(rows > 0)
}

pub fn complete_task(conn: &Connection, task_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE tasks SET status = 'completed', completed_at = datetime('now') WHERE id = ?1",
        [task_id],
    )?;
    Ok(())
}

/// 通过 agent_id 反查 task_id 后落库失败原因。
/// 找不到 task（agent 已 detach 等极端情况）时静默返回 Ok(false)。
pub fn fail_task_for_agent(
    conn: &Connection,
    agent_id: &str,
    status: &str,
    reason: &str,
) -> Result<bool> {
    let task_id: Option<String> = conn
        .query_row(
            "SELECT task_id FROM agents WHERE id = ?1",
            params![agent_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    if let Some(tid) = task_id {
        fail_task(conn, &tid, status, Some(reason))?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// 标记任务失败/取消，并落库失败原因。
///
/// `reason` 推荐带分类前缀，便于 UI 着色：
/// - `"timeout: stream idle 65s"`
/// - `"timeout: wall_clock 1800s"`
/// - `"max_steps: agent did not call task_complete in time"`
/// - `"guardrail: retry budget exhausted"`
/// - `"cancelled: user stop"`
/// - `"llm_error: ..."` / `"agent_error: ..."`
///
/// 传入 `None` 表示不更新错误信息（兼容老调用点；新代码请显式传 reason）。
pub fn fail_task(
    conn: &Connection,
    task_id: &str,
    status: &str,
    reason: Option<&str>,
) -> Result<()> {
    if let Some(r) = reason {
        conn.execute(
            "UPDATE tasks SET status = ?1, last_error = ?2, last_failed_at = datetime('now') \
             WHERE id = ?3",
            params![status, r, task_id],
        )?;
    } else {
        conn.execute(
            "UPDATE tasks SET status = ?1 WHERE id = ?2",
            params![status, task_id],
        )?;
    }
    Ok(())
}

/// After a task completes, promote any downstream tasks whose deps are now fully met.
/// Returns IDs of tasks promoted from pending → ready.
pub fn advance_dependencies(conn: &Connection, completed_task_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT task_id FROM task_dependencies WHERE depends_on = ?1")?;
    let downstream: Vec<String> = stmt
        .query_map([completed_task_id], |row| row.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let mut promoted = Vec::new();
    for downstream_id in downstream {
        let unmet: i64 = conn.query_row(
            "SELECT COUNT(*) FROM task_dependencies td
             JOIN tasks t ON t.id = td.depends_on
             WHERE td.task_id = ?1 AND t.status != 'completed'",
            [&downstream_id],
            |row| row.get(0),
        )?;

        if unmet == 0 {
            let rows = conn.execute(
                "UPDATE tasks SET status = 'ready' WHERE id = ?1 AND status = 'pending'",
                [&downstream_id],
            )?;
            if rows > 0 {
                promoted.push(downstream_id);
            }
        }
    }
    Ok(promoted)
}

/// 返工平面：`check_mission_terminal` 的门禁策略。
///
/// 拆成显式参数而非读全局 config，是因为 `queries` 层不依赖 `ConfigManager`；
/// scheduler 在唯一调用点把 `AppConfig` 折算成本结构传进来。
#[derive(Debug, Clone, Copy)]
pub struct TerminalGateOptions {
    /// 门槛 3：有 `failed` 节点且返工预算未耗尽时，是否自动为其开 defect 走返工，
    /// 而不是直接把 mission 判 `failed`。
    ///
    /// **`Default` 取 false**：门槛 1/2 是纯正确性修复（旧数据下逐行等价），
    /// 门槛 3 是策略变更，必须由调用方显式打开，避免"默认行为悄悄改了"。
    pub auto_rework_failed: bool,
    /// 返工波次预算上限；`waves_used >= budget` 视为耗尽，门槛 3 直接放行判 failed。
    pub max_total_rework_waves: i64,
}

impl Default for TerminalGateOptions {
    fn default() -> Self {
        Self {
            auto_rework_failed: false,
            max_total_rework_waves: 5,
        }
    }
}

/// Check if a mission has reached terminal state.
/// Returns Some("completed") or Some("failed") if terminal, None otherwise.
/// Side effect: updates missions.status when terminal.
///
/// 默认门禁（见 [`TerminalGateOptions`]）。返工闭环下 scheduler 走
/// [`check_mission_terminal_with`]。
pub fn check_mission_terminal(conn: &Connection, mission_id: &str) -> Result<Option<String>> {
    check_mission_terminal_with(conn, mission_id, TerminalGateOptions::default())
}

/// 带门禁参数的终态判定。返工平面引入三道门槛，逐条对应一类竞态：
///
/// - **门槛 1**：任何 `open` defect 未决 → 绝不宣布终态。原实现只要
///   `completed == total` 就立刻锁 mission 并触发 frontier merge，defect 还在
///   路上 mission 已经 merge 完了。
/// - **门槛 2**：分子分母都只数活跃节点（`superseded_by IS NULL`）。否则被废弃的
///   旧节点会永久占着分母，`completed == total` 再也不成立，mission 永挂。
/// - **门槛 3**：有失败节点但返工预算还在 → 先自动开 defect，本 tick 返回 None，
///   下 tick 由 scheduler 消费展开。预算耗尽或开不出 defect 才判 `failed`，
///   保证不会无限循环、也不会永久挂起（AC-3）。
pub fn check_mission_terminal_with(
    conn: &Connection,
    mission_id: &str,
    opts: TerminalGateOptions,
) -> Result<Option<String>> {
    let mission_status: String = conn.query_row(
        "SELECT status FROM missions WHERE id = ?1",
        [mission_id],
        |row| row.get(0),
    )?;

    if mission_status == "completed" || mission_status == "failed" {
        return Ok(Some(mission_status));
    }

    // ---- 门槛 1：未决 defect 一票否决 ----
    if count_open_defects(conn, mission_id)? > 0 {
        return Ok(None);
    }

    // ---- 门槛 2：只统计活跃节点 ----
    let counts = count_active_tasks_by_status(conn, mission_id)?;
    if counts.total == 0 {
        return Ok(None);
    }

    if counts.completed == counts.total {
        conn.execute(
            "UPDATE missions SET status = 'completed', updated_at = datetime('now') WHERE id = ?1 AND status != 'completed'",
            [mission_id],
        )?;
        return Ok(Some("completed".to_string()));
    }

    // 注意条件是 `running == 0 && ready == 0`，**不含 pending**：失败节点的下游
    // 会永远停在 pending（依赖永不 completed），把 pending 计进来会让 mission
    // 永挂。这与改造前的判定完全一致，只是分母换成了活跃节点。
    if counts.failed_or_cancelled > 0 && counts.running == 0 && counts.ready == 0 {
        // ---- 门槛 3：失败节点先给一次返工机会 ----
        if opts.auto_rework_failed
            && !is_rework_budget_exhausted(conn, mission_id, opts.max_total_rework_waves)?
            && ensure_auto_defects_for_failed(conn, mission_id)? > 0
        {
            return Ok(None);
        }
        conn.execute(
            "UPDATE missions SET status = 'failed', updated_at = datetime('now') WHERE id = ?1 AND status != 'failed'",
            [mission_id],
        )?;
        return Ok(Some("failed".to_string()));
    }

    Ok(None)
}

/// 活跃任务（`superseded_by IS NULL`）的状态分布。一次扫表算齐，
/// 替代原来 4 条独立 COUNT —— 顺带消除了"4 次查询之间状态漂移"的窗口。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActiveTaskCounts {
    pub total: i64,
    pub completed: i64,
    pub failed_or_cancelled: i64,
    pub running: i64,
    pub ready: i64,
    pub pending: i64,
}

pub fn count_active_tasks_by_status(
    conn: &Connection,
    mission_id: &str,
) -> Result<ActiveTaskCounts> {
    let counts = conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(status = 'completed'), 0),
                COALESCE(SUM(status IN ('failed', 'cancelled')), 0),
                COALESCE(SUM(status = 'running'), 0),
                COALESCE(SUM(status = 'ready'), 0),
                COALESCE(SUM(status = 'pending'), 0)
         FROM tasks WHERE mission_id = ?1 AND superseded_by IS NULL",
        [mission_id],
        |row| {
            Ok(ActiveTaskCounts {
                total: row.get(0)?,
                completed: row.get(1)?,
                failed_or_cancelled: row.get(2)?,
                running: row.get(3)?,
                ready: row.get(4)?,
                pending: row.get(5)?,
            })
        },
    )?;
    Ok(counts)
}

/// 全局口径：当前所有 mission 下处于 `running` 状态的 agent 总数（监控 / dashboard 用）。
pub fn count_running_agents(conn: &Connection) -> Result<i64> {
    let count = conn.query_row(
        "SELECT COUNT(*) FROM agents WHERE status = 'running'",
        [],
        |row| row.get(0),
    )?;
    Ok(count)
}

/// FM-15 Phase 2 (FR-13): 按 mission 隔离的 running agent 计数。
/// Scheduler 用这个口径计算每个 mission 自己的并发槽位，
/// 避免多个 mission 共享同一份 `max_concurrent_agents` 配额。
pub fn count_running_agents_for_mission(conn: &Connection, mission_id: &str) -> Result<i64> {
    let count = conn.query_row(
        "SELECT COUNT(*) FROM agents a
         JOIN tasks t ON t.id = a.task_id
         WHERE a.status = 'running' AND t.mission_id = ?1",
        params![mission_id],
        |row| row.get(0),
    )?;
    Ok(count)
}

/// 列出指定 mission 下所有 running agents 的 ID。
///
/// 用于 `stop_mission_execution`：scheduler 暂停 mission 调度循环后，必须把已
/// spawn 的 agent task 主动 cancel 掉——否则它们会跑完当前 step（含 LLM stream，
/// 最坏 180s）才检查 cancel_token，造成"点了停止毫无反应"的体验。
pub fn list_running_agent_ids_for_mission(
    conn: &Connection,
    mission_id: &str,
) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT a.id FROM agents a
         JOIN tasks t ON t.id = a.task_id
         WHERE a.status = 'running' AND t.mission_id = ?1",
    )?;
    let rows = stmt.query_map(params![mission_id], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// FM-15 Phase 2 (FR-12): 读取 mission 已缓存的主分支名（NULL 表示未探测）。
pub fn get_mission_main_branch(conn: &Connection, mission_id: &str) -> Result<Option<String>> {
    let value: Option<String> = conn.query_row(
        "SELECT main_branch FROM missions WHERE id = ?1",
        params![mission_id],
        |row| row.get::<_, Option<String>>(0),
    )?;
    Ok(value)
}

/// FM-15 Phase 2 (FR-12): 把探测到的主分支名缓存回 mission 行。
pub fn set_mission_main_branch(
    conn: &Connection,
    mission_id: &str,
    main_branch: &str,
) -> Result<()> {
    conn.execute(
        "UPDATE missions SET main_branch = ?1, updated_at = datetime('now') WHERE id = ?2",
        params![main_branch, mission_id],
    )?;
    Ok(())
}

/// FM-15 Phase 2 (FR-07.6): 读取 mission 是否启用增量 worktree（默认 true）。
pub fn get_mission_use_incremental_worktree(conn: &Connection, mission_id: &str) -> Result<bool> {
    let v: i64 = conn.query_row(
        "SELECT COALESCE(use_incremental_worktree, 1) FROM missions WHERE id = ?1",
        params![mission_id],
        |row| row.get(0),
    )?;
    Ok(v != 0)
}

pub fn insert_agent_for_task(
    conn: &Connection,
    agent_id: &str,
    name: &str,
    task_id: &str,
    worktree_path: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO agents (id, name, task_id, status, worktree_path) VALUES (?1, ?2, ?3, 'idle', ?4)",
        params![agent_id, name, task_id, worktree_path],
    )?;
    conn.execute(
        "UPDATE tasks SET assigned_agent_id = ?1 WHERE id = ?2",
        params![agent_id, task_id],
    )?;
    Ok(())
}

/// Returns agent IDs for completed tasks in a mission, ordered by DAG topology
/// (dependencies first, then by completion time).
pub fn get_completed_agents_topo_order(conn: &Connection, mission_id: &str) -> Result<Vec<String>> {
    // Kahn's algorithm: tasks with fewer unmet deps come first, ties broken by completed_at.
    // Since all tasks are completed, we sort by depth-in-DAG then completed_at.
    let mut stmt = conn.prepare(
        "WITH RECURSIVE topo AS (
            -- Seed: tasks with no dependencies (depth 0)
            SELECT t.id, t.assigned_agent_id, t.completed_at, 0 AS depth
            FROM tasks t
            WHERE t.mission_id = ?1 AND t.status = 'completed'
              AND NOT EXISTS (SELECT 1 FROM task_dependencies td WHERE td.task_id = t.id)

            UNION ALL

            -- Recursive: tasks whose all deps are already in topo
            SELECT t.id, t.assigned_agent_id, t.completed_at, topo.depth + 1
            FROM tasks t
            JOIN task_dependencies td ON td.task_id = t.id
            JOIN topo ON topo.id = td.depends_on
            WHERE t.mission_id = ?1 AND t.status = 'completed'
        )
        SELECT DISTINCT assigned_agent_id
        FROM topo
        WHERE assigned_agent_id IS NOT NULL
        ORDER BY depth ASC, completed_at ASC",
    )?;

    let agents: Vec<String> = stmt
        .query_map(params![mission_id], |row| row.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    Ok(agents)
}

/// FM-15 Phase 2 (FR-07): 单个 task 的已完成直接父任务 + 其 agent 信息，
/// 按拓扑深度升序（即父辈 task 间也维持 DAG 顺序），同深度按 completed_at 升序。
///
/// 返回 `(parent_task_id, parent_agent_id)`。`parent_agent_id` 缺失（理论上不该发生）
/// 的行会被过滤，因为 `prepare_task_base` 需要从 `agent/<id>` 分支取内容。
pub fn get_completed_parent_tasks_for(
    conn: &Connection,
    task_id: &str,
) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "WITH RECURSIVE ancestors AS (
            SELECT t.id, t.assigned_agent_id, t.completed_at, 0 AS depth
            FROM task_dependencies td
            JOIN tasks t ON t.id = td.depends_on
            WHERE td.task_id = ?1 AND t.status = 'completed'

            UNION ALL

            SELECT t.id, t.assigned_agent_id, t.completed_at, ancestors.depth + 1
            FROM task_dependencies td
            JOIN tasks t ON t.id = td.depends_on
            JOIN ancestors ON ancestors.id = td.task_id
            WHERE t.status = 'completed'
        )
        SELECT DISTINCT id, assigned_agent_id, depth, completed_at
        FROM ancestors
        WHERE id IN (
            SELECT depends_on FROM task_dependencies WHERE task_id = ?1
        )
        ORDER BY depth ASC, completed_at ASC",
    )?;

    let rows: Vec<(String, Option<String>)> = stmt
        .query_map(params![task_id], |row| {
            let id: String = row.get(0)?;
            let agent_id: Option<String> = row.get(1)?;
            Ok((id, agent_id))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    Ok(rows
        .into_iter()
        .filter_map(|(t, a)| a.map(|a| (t, a)))
        .collect())
}

/// FM-15 Phase 2 (FR-08.1): mission 内"frontier"已完成任务列表 —— 即"自身已完成
/// 且没有任何已完成 successor"的任务。配合增量 worktree（FR-07）的语义：
/// frontier 任务的 commit 已经累计包含了它所有上游的产物，因此 mission 终态
/// 合并时只需 merge frontier，不必再逐 agent 拓扑序合并。
///
/// 返回 `(task_id, agent_id, completed_at)`。`agent_id` 缺失的 task 会被过滤。
pub fn get_frontier_completed_tasks(
    conn: &Connection,
    mission_id: &str,
) -> Result<Vec<(String, String, String)>> {
    let mut stmt = conn.prepare(
        // 返工平面（迁移 044）：两条 `superseded_by IS NULL` 必须成对出现，否则不自洽。
        //   1. `t.superseded_by IS NULL` —— 被废弃版本的 commit 永不进入 main。
        //   2. `ts.superseded_by IS NULL` —— 被废弃的 successor 不算"有已完成后继"，
        //      否则整条旧链被 supersede 后，链尾旧节点会把链首旧节点挡在 frontier 外，
        //      而链首自己也因条件 1 被排除，导致该分支整体从 frontier 消失。
        // 旧 mission 所有行 `superseded_by` 恒为 NULL，结果逐行等价（见 AC-8）。
        "SELECT t.id, t.assigned_agent_id, COALESCE(t.completed_at, datetime('now'))
         FROM tasks t
         WHERE t.mission_id = ?1
           AND t.status = 'completed'
           AND t.superseded_by IS NULL
           AND NOT EXISTS (
             SELECT 1 FROM task_dependencies td
             JOIN tasks ts ON ts.id = td.task_id
             WHERE td.depends_on = t.id
               AND ts.status = 'completed'
               AND ts.superseded_by IS NULL
           )
         ORDER BY t.completed_at ASC, t.id ASC",
    )?;

    let rows = stmt
        .query_map(params![mission_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    Ok(rows
        .into_iter()
        .filter_map(|(t, a, c)| a.map(|a| (t, a, c)))
        .collect())
}

/// FM-15 Phase 2 (FR-08.3): 写入一条 merge 记录到 `merge_records`。
/// `conflicted_files` 通常是 JSON-serialized `Vec<String>`，由调用方负责序列化。
#[allow(clippy::too_many_arguments)]
pub fn record_merge_attempt(
    conn: &Connection,
    id: &str,
    mission_id: &str,
    source_branch: &str,
    target_branch: &str,
    strategy_attempted: &str,
    final_strategy: &str,
    conflicted_files_json: &str,
    llm_resolution_succeeded: Option<bool>,
    build_passed_after_llm: Option<bool>,
    fallback_reason: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO merge_records
         (id, mission_id, source_branch, target_branch,
          strategy_attempted, final_strategy, conflicted_files,
          llm_resolution_succeeded, build_passed_after_llm, fallback_reason)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            id,
            mission_id,
            source_branch,
            target_branch,
            strategy_attempted,
            final_strategy,
            conflicted_files_json,
            llm_resolution_succeeded.map(|b| if b { 1i64 } else { 0i64 }),
            build_passed_after_llm.map(|b| if b { 1i64 } else { 0i64 }),
            fallback_reason,
        ],
    )?;
    Ok(())
}

/// FM-15 Phase 2 (FR-08.3): 读取某 mission 的全部 merge 记录，按时间升序。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeRecord {
    pub id: String,
    pub mission_id: String,
    pub source_branch: String,
    pub target_branch: String,
    pub strategy_attempted: String,
    pub final_strategy: String,
    pub conflicted_files_json: String,
    pub llm_resolution_succeeded: Option<bool>,
    pub build_passed_after_llm: Option<bool>,
    pub fallback_reason: Option<String>,
    pub created_at: String,
}

pub fn get_merge_records_for_mission(
    conn: &Connection,
    mission_id: &str,
) -> Result<Vec<MergeRecord>> {
    let mut stmt = conn.prepare(
        "SELECT id, mission_id, source_branch, target_branch,
                strategy_attempted, final_strategy, conflicted_files,
                llm_resolution_succeeded, build_passed_after_llm,
                fallback_reason, created_at
         FROM merge_records
         WHERE mission_id = ?1
         ORDER BY created_at ASC, id ASC",
    )?;

    let rows = stmt
        .query_map(params![mission_id], |row| {
            Ok(MergeRecord {
                id: row.get(0)?,
                mission_id: row.get(1)?,
                source_branch: row.get(2)?,
                target_branch: row.get(3)?,
                strategy_attempted: row.get(4)?,
                final_strategy: row.get(5)?,
                conflicted_files_json: row.get(6)?,
                llm_resolution_succeeded: row.get::<_, Option<i64>>(7)?.map(|v| v != 0),
                build_passed_after_llm: row.get::<_, Option<i64>>(8)?.map(|v| v != 0),
                fallback_reason: row.get(9)?,
                created_at: row.get(10)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    Ok(rows)
}

/// FM-15 Phase 2 (FR-07.1): 把 base 构建过程中识别到的冲突写入 `task_base_conflicts`。
/// `resolution` 取自 `MergeLayer::as_resolution_str()`。
/// 用 INSERT OR REPLACE，重试场景下覆盖旧记录。
pub fn record_task_base_conflict(
    conn: &Connection,
    task_id: &str,
    parent_task_id: &str,
    file_path: &str,
    resolution: &str,
) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO task_base_conflicts
         (task_id, parent_task_id, file_path, resolution)
         VALUES (?1, ?2, ?3, ?4)",
        params![task_id, parent_task_id, file_path, resolution],
    )?;
    Ok(())
}

/// FM-15 Phase 2: 读取某 task 的所有 base 冲突记录（按 parent_task_id, file_path 排序）。
pub fn get_task_base_conflicts(
    conn: &Connection,
    task_id: &str,
) -> Result<Vec<(String, String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT parent_task_id, file_path, resolution
         FROM task_base_conflicts
         WHERE task_id = ?1
         ORDER BY parent_task_id, file_path",
    )?;

    let rows = stmt
        .query_map(params![task_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    Ok(rows)
}

// ---- FM-04: Activity stream & cost tracking ----

pub struct CostSummary {
    pub total_cost: f64,
    pub total_input_tokens: i64,
    pub total_output_tokens: i64,
}

pub fn get_mission_cost_summary(conn: &Connection, mission_id: &str) -> Result<CostSummary> {
    let summary = conn.query_row(
        "SELECT COALESCE(SUM(cr.cost_usd), 0.0),
                COALESCE(SUM(cr.input_tokens), 0),
                COALESCE(SUM(cr.output_tokens), 0)
         FROM cost_records cr
         JOIN agents a ON a.id = cr.agent_id
         JOIN tasks t ON t.id = a.task_id
         WHERE t.mission_id = ?1",
        params![mission_id],
        |row| {
            Ok(CostSummary {
                total_cost: row.get(0)?,
                total_input_tokens: row.get(1)?,
                total_output_tokens: row.get(2)?,
            })
        },
    )?;
    Ok(summary)
}

pub fn list_agent_events(
    conn: &Connection,
    mission_id: Option<&str>,
    agent_id: Option<&str>,
) -> Result<Vec<EventRow>> {
    match (mission_id, agent_id) {
        (_, Some(aid)) => get_events_for_agent(conn, aid),
        (Some(mid), None) => {
            let mut stmt = conn.prepare(
                "SELECT ae.id, ae.agent_id, ae.step, ae.kind, ae.content, ae.meta, ae.created_at
                 FROM agent_events ae
                 JOIN agents a ON a.id = ae.agent_id
                 JOIN tasks t ON t.id = a.task_id
                 WHERE t.mission_id = ?1
                 ORDER BY ae.created_at ASC",
            )?;
            let rows = stmt
                .query_map(params![mid], |row| {
                    Ok(EventRow {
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
        }
        (None, None) => {
            let mut stmt = conn.prepare(
                "SELECT id, agent_id, step, kind, content, meta, created_at
                 FROM agent_events ORDER BY created_at ASC LIMIT 500",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(EventRow {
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
        }
    }
}

pub fn save_agent_base_commit(conn: &Connection, agent_id: &str, hash: &str) -> Result<()> {
    conn.execute(
        "UPDATE agents SET base_commit_hash = ?1 WHERE id = ?2",
        params![hash, agent_id],
    )?;
    Ok(())
}

pub fn save_agent_head_commit(conn: &Connection, agent_id: &str, hash: &str) -> Result<()> {
    conn.execute(
        "UPDATE agents SET head_commit_hash = ?1 WHERE id = ?2",
        params![hash, agent_id],
    )?;
    Ok(())
}

pub struct AgentCommitHashes {
    pub base_commit_hash: Option<String>,
    pub head_commit_hash: Option<String>,
}

pub fn get_agent_commit_hashes(conn: &Connection, agent_id: &str) -> Result<AgentCommitHashes> {
    conn.query_row(
        "SELECT base_commit_hash, head_commit_hash FROM agents WHERE id = ?1",
        params![agent_id],
        |row| {
            Ok(AgentCommitHashes {
                base_commit_hash: row.get(0)?,
                head_commit_hash: row.get(1)?,
            })
        },
    )
    .map_err(|e| anyhow::anyhow!("Agent not found: {e}"))
}

/// Returns the latest review action for an agent, or None if never reviewed.
pub fn get_latest_review_status(conn: &Connection, agent_id: &str) -> Result<Option<String>> {
    let result: Option<String> = conn
        .query_row(
            "SELECT content FROM agent_events
             WHERE agent_id = ?1 AND kind = 'review'
             ORDER BY created_at DESC LIMIT 1",
            params![agent_id],
            |row| row.get(0),
        )
        .ok();

    match result {
        Some(content) => {
            let v: serde_json::Value =
                serde_json::from_str(&content).unwrap_or(serde_json::Value::Null);
            Ok(v.get("action").and_then(|a| a.as_str()).map(String::from))
        }
        None => Ok(None),
    }
}

// ---- FM-06: Agent notes (runtime intervention) ----

pub struct NoteRow {
    pub id: String,
    pub agent_id: String,
    pub content: String,
    pub status: String,
    pub created_at: String,
    pub applied_at: Option<String>,
    pub mission_id: Option<String>,
}

pub fn insert_note(conn: &Connection, id: &str, agent_id: &str, content: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO agent_notes (id, agent_id, content) VALUES (?1, ?2, ?3)",
        params![id, agent_id, content],
    )?;
    Ok(())
}

pub fn insert_note_for_mission(
    conn: &Connection,
    id: &str,
    agent_id: &str,
    mission_id: &str,
    content: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO agent_notes (id, agent_id, mission_id, content) VALUES (?1, ?2, ?3, ?4)",
        params![id, agent_id, mission_id, content],
    )?;
    Ok(())
}

pub fn get_running_agent_ids_for_mission(
    conn: &Connection,
    mission_id: &str,
) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT a.id FROM agents a
         JOIN tasks t ON a.task_id = t.id
         WHERE t.mission_id = ?1 AND a.status = 'running'",
    )?;
    let ids = stmt
        .query_map(params![mission_id], |row| row.get(0))?
        .collect::<std::result::Result<Vec<String>, _>>()?;
    Ok(ids)
}

pub fn list_notes_for_mission(conn: &Connection, mission_id: &str) -> Result<Vec<NoteRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, agent_id, content, status, created_at, applied_at, mission_id
         FROM agent_notes
         WHERE mission_id = ?1
         ORDER BY created_at DESC
         LIMIT 20",
    )?;
    let rows = stmt
        .query_map(params![mission_id], |row| {
            Ok(NoteRow {
                id: row.get(0)?,
                agent_id: row.get(1)?,
                content: row.get(2)?,
                status: row.get(3)?,
                created_at: row.get(4)?,
                applied_at: row.get(5)?,
                mission_id: row.get(6)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn poll_queued_notes(conn: &Connection, agent_id: &str) -> Result<Vec<NoteRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, agent_id, content, status, created_at, applied_at, mission_id
         FROM agent_notes
         WHERE agent_id = ?1 AND status = 'queued'
         ORDER BY created_at ASC",
    )?;
    let rows = stmt
        .query_map(params![agent_id], |row| {
            Ok(NoteRow {
                id: row.get(0)?,
                agent_id: row.get(1)?,
                content: row.get(2)?,
                status: row.get(3)?,
                created_at: row.get(4)?,
                applied_at: row.get(5)?,
                mission_id: row.get(6)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn mark_notes_applied(conn: &Connection, note_ids: &[String]) -> Result<()> {
    for id in note_ids {
        conn.execute(
            "UPDATE agent_notes SET status = 'applied', applied_at = datetime('now') WHERE id = ?1",
            params![id],
        )?;
    }
    Ok(())
}

pub fn expire_notes_for_agent(conn: &Connection, agent_id: &str) -> Result<u64> {
    let rows = conn.execute(
        "UPDATE agent_notes SET status = 'expired' WHERE agent_id = ?1 AND status = 'queued'",
        params![agent_id],
    )?;
    Ok(rows as u64)
}

pub fn list_notes_for_agent(conn: &Connection, agent_id: &str) -> Result<Vec<NoteRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, agent_id, content, status, created_at, applied_at, mission_id
         FROM agent_notes
         WHERE agent_id = ?1
         ORDER BY created_at DESC
         LIMIT 10",
    )?;
    let rows = stmt
        .query_map(params![agent_id], |row| {
            Ok(NoteRow {
                id: row.get(0)?,
                agent_id: row.get(1)?,
                content: row.get(2)?,
                status: row.get(3)?,
                created_at: row.get(4)?,
                applied_at: row.get(5)?,
                mission_id: row.get(6)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

// ---- FM-06: Mission directives (persistent notes for future agents) ----

pub fn append_mission_directive(
    conn: &Connection,
    mission_id: &str,
    directive: &str,
) -> Result<()> {
    conn.execute(
        "UPDATE missions SET directives = CASE
            WHEN directives = '' THEN ?1
            ELSE directives || char(10) || ?1
         END,
         updated_at = datetime('now')
         WHERE id = ?2",
        params![directive, mission_id],
    )?;
    Ok(())
}

pub fn get_mission_directives(conn: &Connection, mission_id: &str) -> Result<String> {
    let directives: String = conn.query_row(
        "SELECT directives FROM missions WHERE id = ?1",
        params![mission_id],
        |row| row.get(0),
    )?;
    Ok(directives)
}

/// Explicit Merge Node v1：按 task id 查所属 mission id（许多场景需要 mission
/// 级配置但只有 task id 在手）。
pub fn get_mission_id_for_task(conn: &Connection, task_id: &str) -> Result<Option<String>> {
    let v: Option<String> = conn
        .query_row(
            "SELECT mission_id FROM tasks WHERE id = ?1",
            params![task_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(v)
}

/// Explicit Merge Node v1：读 mission 级 verify_command（migration 029 引入）。
/// 返回 `None` 表示用户未配置；scheduler 据此决定是否在 merge guardrails 写入
/// `CommandPasses { cmd: verify }`。无配 + 无 repo 默认推断时 merge agent 仍能跑，
/// 只是没有"必须 build 通过"的硬约束（fallback 到 LLM 自评 + Stop hook）。
pub fn get_mission_verify_command(conn: &Connection, mission_id: &str) -> Result<Option<String>> {
    let v: Option<String> = conn.query_row(
        "SELECT verify_command FROM missions WHERE id = ?1",
        params![mission_id],
        |row| row.get::<_, Option<String>>(0),
    )?;
    Ok(v.filter(|s| !s.trim().is_empty()))
}

/// Explicit Merge Node v1：按 task id 取 (title, description) —— merge prompt
/// 在拼 parent 上下文时需要展示 parent 的"做了什么"。
pub fn get_task_title_and_description(
    conn: &Connection,
    task_id: &str,
) -> Result<Option<(String, String)>> {
    let row = conn
        .query_row(
            "SELECT title, description FROM tasks WHERE id = ?1",
            params![task_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    Ok(row)
}

/// Explicit Merge Node v1：按 task id 查 agent id（用 merge prompt 里指 `agent/<id>`
/// 分支名让 merge agent 能 `git diff` parent 产物）。
pub fn get_agent_id_for_task(conn: &Connection, task_id: &str) -> Result<Option<String>> {
    let v: Option<String> = conn
        .query_row(
            "SELECT id FROM agents WHERE task_id = ?1
             ORDER BY created_at DESC LIMIT 1",
            params![task_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(v)
}

pub fn get_mission_id_for_agent(conn: &Connection, agent_id: &str) -> Result<Option<String>> {
    let result: Option<String> = conn
        .query_row(
            "SELECT t.mission_id FROM agents a
             JOIN tasks t ON a.task_id = t.id
             WHERE a.id = ?1",
            params![agent_id],
            |row| row.get(0),
        )
        .ok();
    Ok(result)
}

// ---- FM-08: Mission lifecycle queries ----

pub fn get_mission_repo_path(conn: &Connection, mission_id: &str) -> Result<Option<String>> {
    let path: Option<String> = conn.query_row(
        "SELECT repo_path FROM missions WHERE id = ?1",
        params![mission_id],
        |row| row.get(0),
    )?;
    Ok(path)
}

pub fn delete_agents_for_mission(conn: &Connection, mission_id: &str) -> Result<u64> {
    let rows = conn.execute(
        "DELETE FROM agents WHERE task_id IN (SELECT id FROM tasks WHERE mission_id = ?1)",
        params![mission_id],
    )?;
    Ok(rows as u64)
}

pub fn delete_agents_for_tasks(conn: &Connection, task_ids: &[String]) -> Result<u64> {
    if task_ids.is_empty() {
        return Ok(0);
    }
    let placeholders = task_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!("DELETE FROM agents WHERE task_id IN ({placeholders})");
    let param_refs: Vec<&dyn rusqlite::types::ToSql> = task_ids
        .iter()
        .map(|id| id as &dyn rusqlite::types::ToSql)
        .collect();
    let rows = conn.execute(&sql, param_refs.as_slice())?;
    Ok(rows as u64)
}

/// Reset all tasks in a mission to initial state.
/// Tasks with no dependencies → ready, tasks with dependencies → pending.
/// Returns the number of tasks reset.
pub fn reset_all_tasks(conn: &Connection, mission_id: &str) -> Result<u32> {
    // Reset all tasks to pending first
    let rows = conn.execute(
        "UPDATE tasks SET status = 'pending', assigned_agent_id = NULL, completed_at = NULL,
                          last_error = NULL, last_failed_at = NULL
         WHERE mission_id = ?1",
        params![mission_id],
    )? as u32;

    // Promote tasks with no dependencies to ready
    conn.execute(
        "UPDATE tasks SET status = 'ready'
         WHERE mission_id = ?1 AND status = 'pending'
           AND id NOT IN (SELECT task_id FROM task_dependencies)",
        params![mission_id],
    )?;

    Ok(rows)
}

/// Reset only failed/cancelled tasks in a mission.
/// Returns the number of tasks reset.
pub fn reset_failed_tasks(conn: &Connection, mission_id: &str) -> Result<u32> {
    // Get failed/cancelled task ids
    let mut stmt = conn.prepare(
        "SELECT id FROM tasks WHERE mission_id = ?1 AND status IN ('failed', 'cancelled')",
    )?;
    let failed_ids: Vec<String> = stmt
        .query_map(params![mission_id], |row| row.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    if failed_ids.is_empty() {
        return Ok(0);
    }

    let count = failed_ids.len() as u32;

    // Reset these tasks
    let placeholders = failed_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "UPDATE tasks SET status = 'pending', assigned_agent_id = NULL, completed_at = NULL,
                          last_error = NULL, last_failed_at = NULL
         WHERE id IN ({placeholders})"
    );
    let param_refs: Vec<&dyn rusqlite::types::ToSql> = failed_ids
        .iter()
        .map(|id| id as &dyn rusqlite::types::ToSql)
        .collect();
    conn.execute(&sql, param_refs.as_slice())?;

    // Promote to ready if all upstream deps are completed
    for tid in &failed_ids {
        let unmet: i64 = conn.query_row(
            "SELECT COUNT(*) FROM task_dependencies td
             JOIN tasks t ON t.id = td.depends_on
             WHERE td.task_id = ?1 AND t.status != 'completed'",
            params![tid],
            |row| row.get(0),
        )?;

        if unmet == 0 {
            conn.execute(
                "UPDATE tasks SET status = 'ready' WHERE id = ?1 AND status = 'pending'",
                params![tid],
            )?;
        }
    }

    Ok(count)
}

pub fn count_failed_tasks(conn: &Connection, mission_id: &str) -> Result<u32> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM tasks WHERE mission_id = ?1 AND status IN ('failed', 'cancelled')",
        params![mission_id],
        |row| row.get(0),
    )?;
    Ok(count as u32)
}

pub fn reset_orphaned_running_tasks(conn: &Connection, mission_id: &str) -> Result<u64> {
    let rows = conn.execute(
        "UPDATE tasks SET status = 'ready', assigned_agent_id = NULL
         WHERE mission_id = ?1 AND status = 'running'",
        [mission_id],
    )?;
    Ok(rows as u64)
}

/// FM-09 FR-04.2 (Kill + Restart)：把单个 agent 的任务打回可重新调度状态。
///
/// 与 `reset_failed_tasks` 的差别是作用域——这里只动一个 agent 对应的那条 task，
/// 且不要求 task 当前处于 failed/cancelled（用户是在 agent **还在跑** 的时候点的
/// Kill + Restart，此刻 task 通常是 running）。
///
/// 依赖没满足时留在 `pending`，由 scheduler 在上游完成后照常提升为 ready；
/// 直接写 ready 会绕过依赖门禁。
///
/// 返回被重置的 task_id；agent 没有关联 task 时返回 None。
pub fn reset_task_for_agent(conn: &Connection, agent_id: &str) -> Result<Option<String>> {
    let task_id: Option<String> = conn
        .query_row(
            "SELECT task_id FROM agents WHERE id = ?1",
            params![agent_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();

    let Some(tid) = task_id else {
        return Ok(None);
    };

    conn.execute(
        "UPDATE tasks SET status = 'pending', assigned_agent_id = NULL, completed_at = NULL,
                          last_error = NULL, last_failed_at = NULL
         WHERE id = ?1",
        params![tid],
    )?;

    let unmet: i64 = conn.query_row(
        "SELECT COUNT(*) FROM task_dependencies td
         JOIN tasks t ON t.id = td.depends_on
         WHERE td.task_id = ?1 AND t.status != 'completed'",
        params![tid],
        |row| row.get(0),
    )?;

    if unmet == 0 {
        conn.execute(
            "UPDATE tasks SET status = 'ready' WHERE id = ?1 AND status = 'pending'",
            params![tid],
        )?;
    }

    Ok(Some(tid))
}

// ---- FM-11: Evaluator reviews & annotations ----

pub fn insert_evaluator_review(
    conn: &Connection,
    id: &str,
    agent_id: &str,
    mission_id: &str,
    overall_score: f64,
    summary: &str,
    contract_compliance: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO evaluator_reviews (id, agent_id, mission_id, overall_score, summary, contract_compliance)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, agent_id, mission_id, overall_score, summary, contract_compliance],
    )?;
    Ok(())
}

pub fn insert_evaluator_annotation(
    conn: &Connection,
    id: &str,
    review_id: &str,
    agent_id: &str,
    file_path: &str,
    line_number: i64,
    ann_type: &str,
    severity: &str,
    message: &str,
    suggestion: Option<&str>,
    auto_fixable: bool,
    original_code: Option<&str>,
    fixed_code: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO evaluator_annotations
         (id, review_id, agent_id, file_path, line_number, type, severity, message,
          suggestion, auto_fixable, original_code, fixed_code)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            id,
            review_id,
            agent_id,
            file_path,
            line_number,
            ann_type,
            severity,
            message,
            suggestion,
            auto_fixable as i32,
            original_code,
            fixed_code
        ],
    )?;
    Ok(())
}

pub fn update_annotation_status(
    conn: &Connection,
    annotation_id: &str,
    status: &str,
) -> Result<bool> {
    let rows = conn.execute(
        "UPDATE evaluator_annotations SET status = ?1 WHERE id = ?2",
        params![status, annotation_id],
    )?;
    Ok(rows > 0)
}

pub struct EvaluatorReviewRow {
    pub id: String,
    pub agent_id: String,
    pub mission_id: String,
    pub overall_score: f64,
    pub summary: String,
    pub contract_compliance: Option<String>,
    pub created_at: String,
}

pub fn get_evaluator_review_for_agent(
    conn: &Connection,
    agent_id: &str,
) -> Result<Option<EvaluatorReviewRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, agent_id, mission_id, overall_score, summary, contract_compliance, created_at
         FROM evaluator_reviews WHERE agent_id = ?1
         ORDER BY created_at DESC LIMIT 1",
    )?;
    let row = stmt
        .query_row(params![agent_id], |row| {
            Ok(EvaluatorReviewRow {
                id: row.get(0)?,
                agent_id: row.get(1)?,
                mission_id: row.get(2)?,
                overall_score: row.get(3)?,
                summary: row.get(4)?,
                contract_compliance: row.get(5)?,
                created_at: row.get(6)?,
            })
        })
        .ok();
    Ok(row)
}

pub struct AnnotationRow {
    pub id: String,
    pub review_id: String,
    pub agent_id: String,
    pub file_path: String,
    pub line_number: i64,
    pub ann_type: String,
    pub severity: String,
    pub status: String,
    pub message: String,
    pub suggestion: Option<String>,
    pub auto_fixable: bool,
    pub original_code: Option<String>,
    pub fixed_code: Option<String>,
    pub created_at: String,
}

pub fn get_annotations_for_agent(
    conn: &Connection,
    agent_id: &str,
    file_path: Option<&str>,
) -> Result<Vec<AnnotationRow>> {
    let (sql, param_values): (&str, Vec<Box<dyn rusqlite::types::ToSql>>) =
        if let Some(fp) = file_path {
            (
                "SELECT id, review_id, agent_id, file_path, line_number, type, severity, status,
                    message, suggestion, auto_fixable, original_code, fixed_code, created_at
             FROM evaluator_annotations
             WHERE agent_id = ?1 AND file_path = ?2
             ORDER BY file_path, line_number",
                vec![Box::new(agent_id.to_string()), Box::new(fp.to_string())],
            )
        } else {
            (
                "SELECT id, review_id, agent_id, file_path, line_number, type, severity, status,
                    message, suggestion, auto_fixable, original_code, fixed_code, created_at
             FROM evaluator_annotations
             WHERE agent_id = ?1
             ORDER BY file_path, line_number",
                vec![Box::new(agent_id.to_string())],
            )
        };
    let mut stmt = conn.prepare(sql)?;
    let param_refs: Vec<&dyn rusqlite::types::ToSql> =
        param_values.iter().map(|b| b.as_ref()).collect();
    let rows = stmt
        .query_map(param_refs.as_slice(), |row| {
            Ok(AnnotationRow {
                id: row.get(0)?,
                review_id: row.get(1)?,
                agent_id: row.get(2)?,
                file_path: row.get(3)?,
                line_number: row.get(4)?,
                ann_type: row.get(5)?,
                severity: row.get(6)?,
                status: row.get(7)?,
                message: row.get(8)?,
                suggestion: row.get(9)?,
                auto_fixable: row.get::<_, i32>(10)? != 0,
                original_code: row.get(11)?,
                fixed_code: row.get(12)?,
                created_at: row.get(13)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn has_evaluator_review(conn: &Connection, agent_id: &str) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM evaluator_reviews WHERE agent_id = ?1",
        params![agent_id],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

pub fn get_contract_quality_threshold(conn: &Connection, mission_id: &str) -> Result<Option<f64>> {
    let result: Option<f64> = conn
        .query_row(
            "SELECT quality_threshold FROM mission_contracts
             WHERE mission_id = ?1 AND status = 'signed'",
            params![mission_id],
            |row| row.get(0),
        )
        .ok();
    Ok(result)
}

pub fn get_task_id_for_agent(conn: &Connection, agent_id: &str) -> Result<Option<String>> {
    let result: Option<String> = conn
        .query_row(
            "SELECT task_id FROM agents WHERE id = ?1",
            params![agent_id],
            |row| row.get(0),
        )
        .ok();
    Ok(result)
}

pub fn mark_task_needs_revision(conn: &Connection, task_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE tasks SET status = 'failed' WHERE id = ?1",
        params![task_id],
    )?;
    Ok(())
}

/// 记录任务实际改动的文件清单（JSON 数组）。
///
/// `tasks.actual_files_modified` 从迁移 018 起就存在，但一直没有写入方——
/// 返工闭环需要它做两件事：merge 冲突归因（谁先落地了这个文件），以及
/// 给返工 agent 的 `[Rework Context]` 列出上一轮碰过哪些文件。
pub fn save_task_modified_files(conn: &Connection, task_id: &str, files: &[String]) -> Result<()> {
    let json = serde_json::to_string(files).unwrap_or_else(|_| "[]".to_string());
    conn.execute(
        "UPDATE tasks SET actual_files_modified = ?2 WHERE id = ?1",
        params![task_id, json],
    )?;
    Ok(())
}

/// 读回 [`save_task_modified_files`] 写入的清单。解析失败按空处理——
/// 归因是尽力而为的启发，坏数据不该让 merge 流程报错。
pub fn get_task_modified_files(conn: &Connection, task_id: &str) -> Result<Vec<String>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT actual_files_modified FROM tasks WHERE id = ?1",
            params![task_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(json
        .and_then(|j| serde_json::from_str::<Vec<String>>(&j).ok())
        .unwrap_or_default())
}

// =====================================================================
// FM-15 v2.2 Slice 1: planner_sessions / planner_steps helpers
// =====================================================================

pub fn create_planner_session(
    conn: &Connection,
    id: &str,
    mission_id: Option<&str>,
    kind: &str,
    repo_path: &str,
    description: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO planner_sessions (id, mission_id, kind, repo_path, description)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, mission_id, kind, repo_path, description],
    )?;
    Ok(())
}

pub fn complete_planner_session(
    conn: &Connection,
    id: &str,
    total_steps: i64,
    total_tokens: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE planner_sessions
         SET status = 'completed',
             total_steps = ?2,
             total_tokens = ?3,
             completed_at = datetime('now')
         WHERE id = ?1",
        params![id, total_steps, total_tokens],
    )?;
    Ok(())
}

pub fn fail_planner_session(
    conn: &Connection,
    id: &str,
    total_steps: i64,
    total_tokens: i64,
    error_message: &str,
) -> Result<()> {
    conn.execute(
        "UPDATE planner_sessions
         SET status = 'failed',
             total_steps = ?2,
             total_tokens = ?3,
             error_message = ?4,
             completed_at = datetime('now')
         WHERE id = ?1",
        params![id, total_steps, total_tokens, error_message],
    )?;
    Ok(())
}

pub fn link_planner_session_to_mission(
    conn: &Connection,
    session_id: &str,
    mission_id: &str,
) -> Result<()> {
    conn.execute(
        "UPDATE planner_sessions SET mission_id = ?2 WHERE id = ?1",
        params![session_id, mission_id],
    )?;
    Ok(())
}

pub fn insert_planner_step(
    conn: &Connection,
    id: &str,
    session_id: &str,
    step_no: i64,
    kind: &str,
    tool_name: Option<&str>,
    tool_args: Option<&str>,
    tool_result: Option<&str>,
    text_content: Option<&str>,
    tokens_used: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO planner_steps
            (id, session_id, step_no, kind, tool_name, tool_args, tool_result, text_content, tokens_used)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            id,
            session_id,
            step_no,
            kind,
            tool_name,
            tool_args,
            tool_result,
            text_content,
            tokens_used,
        ],
    )?;
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PlannerStepRow {
    pub id: String,
    pub session_id: String,
    pub step_no: i64,
    pub kind: String,
    pub tool_name: Option<String>,
    pub tool_args: Option<String>,
    pub tool_result: Option<String>,
    pub text_content: Option<String>,
    pub tokens_used: i64,
    pub created_at: String,
}

pub fn list_planner_steps(conn: &Connection, session_id: &str) -> Result<Vec<PlannerStepRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, session_id, step_no, kind, tool_name, tool_args, tool_result, text_content, tokens_used, created_at
         FROM planner_steps
         WHERE session_id = ?1
         ORDER BY step_no ASC",
    )?;
    let rows = stmt
        .query_map([session_id], |row| {
            Ok(PlannerStepRow {
                id: row.get(0)?,
                session_id: row.get(1)?,
                step_no: row.get(2)?,
                kind: row.get(3)?,
                tool_name: row.get(4)?,
                tool_args: row.get(5)?,
                tool_result: row.get(6)?,
                text_content: row.get(7)?,
                tokens_used: row.get(8)?,
                created_at: row.get(9)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PlannerSessionRow {
    pub id: String,
    pub mission_id: Option<String>,
    pub kind: String,
    pub contract_id: Option<String>,
    pub repo_path: String,
    pub description: String,
    pub status: String,
    pub total_steps: i64,
    pub total_tokens: i64,
    pub error_message: Option<String>,
    pub created_at: String,
    pub completed_at: Option<String>,
}

pub fn get_planner_session(conn: &Connection, id: &str) -> Result<Option<PlannerSessionRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, mission_id, kind, contract_id, repo_path, description, status,
                total_steps, total_tokens, error_message, created_at, completed_at
         FROM planner_sessions WHERE id = ?1",
    )?;
    let row = stmt
        .query_row([id], |row| {
            Ok(PlannerSessionRow {
                id: row.get(0)?,
                mission_id: row.get(1)?,
                kind: row.get(2)?,
                contract_id: row.get(3)?,
                repo_path: row.get(4)?,
                description: row.get(5)?,
                status: row.get(6)?,
                total_steps: row.get(7)?,
                total_tokens: row.get(8)?,
                error_message: row.get(9)?,
                created_at: row.get(10)?,
                completed_at: row.get(11)?,
            })
        })
        .ok();
    Ok(row)
}

// ---- FM-15 FR-03: Artifact 查询 ----

#[derive(Debug, Clone, serde::Serialize)]
pub struct ArtifactRow {
    pub id: String,
    pub mission_id: String,
    pub producer_task_id: String,
    #[serde(rename = "type")]
    pub artifact_type: String,
    pub local_name: String,
    pub summary: String,
    /// JSON 数组的字符串形式，调用方按需 parse
    pub file_paths: String,
    pub published: bool,
    pub created_at: String,
}

fn map_artifact_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArtifactRow> {
    Ok(ArtifactRow {
        id: row.get(0)?,
        mission_id: row.get(1)?,
        producer_task_id: row.get(2)?,
        artifact_type: row.get(3)?,
        local_name: row.get(4)?,
        summary: row.get(5)?,
        file_paths: row.get(6)?,
        published: row.get::<_, i64>(7)? != 0,
        created_at: row.get(8)?,
    })
}

pub fn list_artifacts_for_mission(conn: &Connection, mission_id: &str) -> Result<Vec<ArtifactRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, mission_id, producer_task_id, type, local_name, summary, file_paths, published, created_at
         FROM artifacts WHERE mission_id = ?1 ORDER BY created_at ASC",
    )?;
    let rows = stmt
        .query_map([mission_id], map_artifact_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

// ---- FM-15 FR-05.x: Planner fetch_url 持久化 (grant + 计数) ----

/// 写入"该 session 下同 host 一直允许"的授权（FetchDecision::AllowSession 触发）。
/// 主键是 (session_id, host)，重复写入是 no-op。
pub fn record_planner_fetch_grant(conn: &Connection, session_id: &str, host: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO planner_session_fetch_grants (session_id, domain) VALUES (?1, ?2)",
        params![session_id, host],
    )?;
    Ok(())
}

pub fn is_planner_fetch_granted(conn: &Connection, session_id: &str, host: &str) -> Result<bool> {
    let cnt: i64 = conn.query_row(
        "SELECT COUNT(*) FROM planner_session_fetch_grants
         WHERE session_id = ?1 AND domain = ?2",
        params![session_id, host],
        |row| row.get(0),
    )?;
    Ok(cnt > 0)
}

/// session 内已发起的 fetch_url 调用数（含失败/拒绝），用于配额计数。
pub fn count_planner_fetch_calls(conn: &Connection, session_id: &str) -> Result<i64> {
    let cnt: i64 = conn.query_row(
        "SELECT COUNT(*) FROM planner_steps
         WHERE session_id = ?1 AND kind = 'tool_call' AND tool_name = 'fetch_url'",
        params![session_id],
        |row| row.get(0),
    )?;
    Ok(cnt)
}

pub fn list_artifacts_for_task(conn: &Connection, task_id: &str) -> Result<Vec<ArtifactRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, mission_id, producer_task_id, type, local_name, summary, file_paths, published, created_at
         FROM artifacts WHERE producer_task_id = ?1 ORDER BY created_at ASC",
    )?;
    let rows = stmt
        .query_map([task_id], map_artifact_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

// ---- FM-15 v2.2 P4-S5: mission_chats / parent_mission_id ----

#[derive(Debug, Clone, serde::Serialize)]
pub struct MissionChatRow {
    pub id: String,
    pub mission_id: String,
    pub role: String,
    pub content: String,
    pub tool_calls: Option<String>,
    pub artifact_refs: Option<String>,
    pub proposed_followup_mission_id: Option<String>,
    pub created_at: String,
}

fn map_chat_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MissionChatRow> {
    Ok(MissionChatRow {
        id: row.get(0)?,
        mission_id: row.get(1)?,
        role: row.get(2)?,
        content: row.get(3)?,
        tool_calls: row.get(4)?,
        artifact_refs: row.get(5)?,
        proposed_followup_mission_id: row.get(6)?,
        created_at: row.get(7)?,
    })
}

pub fn insert_mission_chat(
    conn: &Connection,
    id: &str,
    mission_id: &str,
    role: &str,
    content: &str,
    tool_calls: Option<&str>,
    artifact_refs: Option<&str>,
    proposed_followup_mission_id: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO mission_chats
            (id, mission_id, role, content, tool_calls, artifact_refs, proposed_followup_mission_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            id,
            mission_id,
            role,
            content,
            tool_calls,
            artifact_refs,
            proposed_followup_mission_id,
        ],
    )?;
    Ok(())
}

pub fn list_mission_chats(conn: &Connection, mission_id: &str) -> Result<Vec<MissionChatRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, mission_id, role, content, tool_calls, artifact_refs,
                proposed_followup_mission_id, created_at
         FROM mission_chats
         WHERE mission_id = ?1
         ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([mission_id], map_chat_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// FR-15.4: 子 mission 通过 parent_mission_id 与父 mission 关联。
pub fn set_mission_parent(
    conn: &Connection,
    child_mission_id: &str,
    parent_mission_id: &str,
) -> Result<()> {
    conn.execute(
        "UPDATE missions SET parent_mission_id = ?2 WHERE id = ?1",
        params![child_mission_id, parent_mission_id],
    )?;
    Ok(())
}

pub fn get_mission_parent(conn: &Connection, mission_id: &str) -> Result<Option<String>> {
    let row = conn
        .query_row(
            "SELECT parent_mission_id FROM missions WHERE id = ?1",
            [mission_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?;
    Ok(row.flatten())
}

pub fn list_followup_mission_ids(
    conn: &Connection,
    parent_mission_id: &str,
) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare("SELECT id FROM missions WHERE parent_mission_id = ?1 ORDER BY created_at ASC")?;
    let rows = stmt
        .query_map([parent_mission_id], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

// ---- FM-14: Approval Queue ----
//
// 一个统一的审批请求表，覆盖 5 种 kind：
// - tool        : ToolExecutor 拦截 protected_paths / destructive_commands
// - fetch       : Planner fetch_url 域名首次确认（接管旧 PlannerFetchCoordinator）
// - escalation  : Chat agent propose_followup_mission（接管旧 followup propose channel）
// - budget      : 累计成本超 contract budget 阈值
// - chat_commit : Chat agent commit_main_workdir 软阈值（10-30 行进队列，>30 直接 reject）

#[derive(Debug, Clone, serde::Serialize)]
pub struct ApprovalRow {
    pub id: String,
    pub mission_id: String,
    pub kind: String,
    pub agent_id: Option<String>,
    pub planner_session_id: Option<String>,
    pub chat_message_id: Option<String>,
    pub title: String,
    pub payload: String,
    pub reason: String,
    pub context_summary: String,
    pub status: String,
    pub decision_note: Option<String>,
    pub decided_by: Option<String>,
    pub resolved_at: Option<String>,
    pub expires_at: String,
    pub created_at: String,
}

fn map_approval_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApprovalRow> {
    Ok(ApprovalRow {
        id: row.get(0)?,
        mission_id: row.get(1)?,
        kind: row.get(2)?,
        agent_id: row.get(3)?,
        planner_session_id: row.get(4)?,
        chat_message_id: row.get(5)?,
        title: row.get(6)?,
        payload: row.get(7)?,
        reason: row.get(8)?,
        context_summary: row.get(9)?,
        status: row.get(10)?,
        decision_note: row.get(11)?,
        decided_by: row.get(12)?,
        resolved_at: row.get(13)?,
        expires_at: row.get(14)?,
        created_at: row.get(15)?,
    })
}

const APPROVAL_COLUMNS: &str = "id, mission_id, kind, agent_id, planner_session_id, \
     chat_message_id, title, payload, reason, context_summary, status, decision_note, \
     decided_by, resolved_at, expires_at, created_at";

pub struct NewApproval<'a> {
    pub id: &'a str,
    pub mission_id: &'a str,
    pub kind: &'a str,
    pub agent_id: Option<&'a str>,
    pub planner_session_id: Option<&'a str>,
    pub chat_message_id: Option<&'a str>,
    pub title: &'a str,
    pub payload: &'a str,
    pub reason: &'a str,
    pub context_summary: &'a str,
    /// Seconds from now until the request auto-expires.
    pub timeout_seconds: i64,
}

pub fn insert_approval(conn: &Connection, req: &NewApproval<'_>) -> Result<()> {
    // SQLite datetime modifier 必须是 "+N seconds" 或 "-N seconds"，不能是 "+-N"。
    let modifier = if req.timeout_seconds >= 0 {
        format!("+{} seconds", req.timeout_seconds)
    } else {
        format!("{} seconds", req.timeout_seconds)
    };
    conn.execute(
        "INSERT INTO approval_requests
            (id, mission_id, kind, agent_id, planner_session_id, chat_message_id,
             title, payload, reason, context_summary, status, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'pending',
                 datetime('now', ?11))",
        params![
            req.id,
            req.mission_id,
            req.kind,
            req.agent_id,
            req.planner_session_id,
            req.chat_message_id,
            req.title,
            req.payload,
            req.reason,
            req.context_summary,
            modifier,
        ],
    )?;
    Ok(())
}

pub fn get_approval(conn: &Connection, id: &str) -> Result<Option<ApprovalRow>> {
    let sql = format!("SELECT {APPROVAL_COLUMNS} FROM approval_requests WHERE id = ?1");
    let row = conn.query_row(&sql, [id], map_approval_row).optional()?;
    Ok(row)
}

pub fn list_pending_approvals(
    conn: &Connection,
    mission_id: Option<&str>,
) -> Result<Vec<ApprovalRow>> {
    let (sql, rows) = match mission_id {
        Some(mid) => {
            let sql = format!(
                "SELECT {APPROVAL_COLUMNS} FROM approval_requests
                 WHERE status = 'pending' AND mission_id = ?1
                 ORDER BY created_at ASC"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt
                .query_map([mid], map_approval_row)?
                .collect::<Result<Vec<_>, _>>()?;
            (sql, rows)
        }
        None => {
            let sql = format!(
                "SELECT {APPROVAL_COLUMNS} FROM approval_requests
                 WHERE status = 'pending'
                 ORDER BY created_at ASC"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt
                .query_map([], map_approval_row)?
                .collect::<Result<Vec<_>, _>>()?;
            (sql, rows)
        }
    };
    let _ = sql;
    Ok(rows)
}

pub fn count_pending_approvals(conn: &Connection, mission_id: Option<&str>) -> Result<i64> {
    let count: i64 = match mission_id {
        Some(mid) => conn.query_row(
            "SELECT COUNT(*) FROM approval_requests WHERE status = 'pending' AND mission_id = ?1",
            [mid],
            |r| r.get(0),
        )?,
        None => conn.query_row(
            "SELECT COUNT(*) FROM approval_requests WHERE status = 'pending'",
            [],
            |r| r.get(0),
        )?,
    };
    Ok(count)
}

/// Atomically resolve an approval. Returns true if the row transitioned from
/// pending → status (i.e. caller won the race). Idempotent for already-resolved
/// rows in the sense that they return false rather than error.
pub fn resolve_approval(
    conn: &Connection,
    id: &str,
    new_status: &str,
    decided_by: &str,
    note: Option<&str>,
) -> Result<bool> {
    debug_assert!(matches!(
        new_status,
        "approved" | "rejected" | "expired" | "cancelled"
    ));
    let rows = conn.execute(
        "UPDATE approval_requests
         SET status = ?1, decided_by = ?2, decision_note = ?3,
             resolved_at = datetime('now')
         WHERE id = ?4 AND status = 'pending'",
        params![new_status, decided_by, note, id],
    )?;
    Ok(rows > 0)
}

/// Sweep all pending approvals whose expires_at < now → status='expired'.
/// Returns the IDs that were transitioned (for caller to notify subscribers).
pub fn expire_overdue_approvals(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM approval_requests
         WHERE status = 'pending' AND expires_at < datetime('now')",
    )?;
    let ids: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    if ids.is_empty() {
        return Ok(ids);
    }
    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "UPDATE approval_requests SET status = 'expired', decided_by = 'auto_expire',
            resolved_at = datetime('now')
         WHERE id IN ({placeholders})"
    );
    let params_vec: Vec<&dyn rusqlite::ToSql> =
        ids.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
    conn.execute(&sql, params_vec.as_slice())?;
    Ok(ids)
}

/// Cancel all pending approvals tied to a mission (used when mission is stopped/restarted).
pub fn cancel_pending_approvals_for_mission(conn: &Connection, mission_id: &str) -> Result<u64> {
    let n = conn.execute(
        "UPDATE approval_requests
         SET status = 'cancelled', decided_by = 'auto_expire',
             resolved_at = datetime('now')
         WHERE status = 'pending' AND mission_id = ?1",
        [mission_id],
    )?;
    Ok(n as u64)
}

/// Set agents.status = 'waiting_approval'. Caller must update back to 'running' on resolve.
pub fn set_agent_waiting_approval(conn: &Connection, agent_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE agents SET status = 'waiting_approval', updated_at = datetime('now') WHERE id = ?1",
        [agent_id],
    )?;
    Ok(())
}

pub fn set_agent_running(conn: &Connection, agent_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE agents SET status = 'running', updated_at = datetime('now') WHERE id = ?1",
        [agent_id],
    )?;
    Ok(())
}

// ──────────────────────────────────────────────────────────────────────────
// FM-12 Mission Report
//
// 设计说明：
// - upsert_mission_report：mission_id UNIQUE，重复生成走 ON CONFLICT 覆盖。
//   schema_version 预留未来报告结构升级；当前固定为 1。
// - get_mission_report_by_mission：按 mission_id 取最新一份（语义上唯一）。
// - upsert_report_vote：UNIQUE(report_id, decision_id) 保证幂等；
//   用户切换 agree↔disagree 通过 ON CONFLICT 更新而非新增行。
// - aggregate_decision_votes：返回某 report 下每个 decision 的 agree/disagree 计数，
//   供前端 DecisionCard 展示投票总数（这是单用户应用，但保持聚合接口便于后续多人）。
// ──────────────────────────────────────────────────────────────────────────

pub struct MissionReportRow {
    pub id: String,
    pub mission_id: String,
    pub schema_version: i64,
    pub report_data: String,
    pub generated_at: String,
}

pub fn upsert_mission_report(
    conn: &Connection,
    id: &str,
    mission_id: &str,
    report_data_json: &str,
) -> Result<String> {
    // INSERT ... ON CONFLICT(mission_id) DO UPDATE：覆盖式重新生成。
    // RETURNING id 让调用方拿到稳定的 report_id（首次插入用入参 id；冲突时返回老 id）。
    let report_id: String = conn.query_row(
        "INSERT INTO mission_reports (id, mission_id, schema_version, report_data, generated_at)
         VALUES (?1, ?2, 1, ?3, datetime('now'))
         ON CONFLICT(mission_id) DO UPDATE SET
           report_data = excluded.report_data,
           generated_at = datetime('now')
         RETURNING id",
        params![id, mission_id, report_data_json],
        |row| row.get(0),
    )?;
    Ok(report_id)
}

pub fn get_mission_report_by_mission(
    conn: &Connection,
    mission_id: &str,
) -> Result<Option<MissionReportRow>> {
    let row = conn
        .query_row(
            "SELECT id, mission_id, schema_version, report_data, generated_at
             FROM mission_reports
             WHERE mission_id = ?1",
            [mission_id],
            |r| {
                Ok(MissionReportRow {
                    id: r.get(0)?,
                    mission_id: r.get(1)?,
                    schema_version: r.get(2)?,
                    report_data: r.get(3)?,
                    generated_at: r.get(4)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

pub fn get_mission_report_by_id(
    conn: &Connection,
    report_id: &str,
) -> Result<Option<MissionReportRow>> {
    let row = conn
        .query_row(
            "SELECT id, mission_id, schema_version, report_data, generated_at
             FROM mission_reports
             WHERE id = ?1",
            [report_id],
            |r| {
                Ok(MissionReportRow {
                    id: r.get(0)?,
                    mission_id: r.get(1)?,
                    schema_version: r.get(2)?,
                    report_data: r.get(3)?,
                    generated_at: r.get(4)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

pub struct ReportVoteRow {
    pub id: String,
    pub report_id: String,
    pub decision_id: String,
    pub vote: String,
    pub created_at: String,
    pub updated_at: String,
}

pub fn upsert_report_vote(
    conn: &Connection,
    id: &str,
    report_id: &str,
    decision_id: &str,
    vote: &str,
) -> Result<()> {
    if vote != "agree" && vote != "disagree" {
        anyhow::bail!(
            "invalid vote value: {} (expected 'agree' or 'disagree')",
            vote
        );
    }
    conn.execute(
        "INSERT INTO report_votes (id, report_id, decision_id, vote)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(report_id, decision_id) DO UPDATE SET
           vote = excluded.vote,
           updated_at = datetime('now')",
        params![id, report_id, decision_id, vote],
    )?;
    Ok(())
}

pub fn list_report_votes(conn: &Connection, report_id: &str) -> Result<Vec<ReportVoteRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, report_id, decision_id, vote, created_at, updated_at
         FROM report_votes
         WHERE report_id = ?1
         ORDER BY decision_id ASC",
    )?;
    let rows = stmt
        .query_map([report_id], |r| {
            Ok(ReportVoteRow {
                id: r.get(0)?,
                report_id: r.get(1)?,
                decision_id: r.get(2)?,
                vote: r.get(3)?,
                created_at: r.get(4)?,
                updated_at: r.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub struct DecisionVoteAggregate {
    pub decision_id: String,
    pub agree_count: i64,
    pub disagree_count: i64,
}

pub fn aggregate_decision_votes(
    conn: &Connection,
    report_id: &str,
) -> Result<Vec<DecisionVoteAggregate>> {
    let mut stmt = conn.prepare(
        "SELECT decision_id,
                SUM(CASE WHEN vote = 'agree' THEN 1 ELSE 0 END) AS agree_count,
                SUM(CASE WHEN vote = 'disagree' THEN 1 ELSE 0 END) AS disagree_count
         FROM report_votes
         WHERE report_id = ?1
         GROUP BY decision_id
         ORDER BY decision_id ASC",
    )?;
    let rows = stmt
        .query_map([report_id], |r| {
            Ok(DecisionVoteAggregate {
                decision_id: r.get(0)?,
                agree_count: r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                disagree_count: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

// ---- Benchmark Evaluation Harness ----

#[derive(Debug, Clone)]
pub struct BenchmarkSuiteRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source_kind: String,
    pub source_path: String,
    pub source_ref: Option<String>,
    pub manifest_json: String,
    pub case_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct BenchmarkCaseRow {
    pub id: String,
    pub suite_id: String,
    pub task_id: String,
    pub task_type: String,
    pub source_suite: String,
    pub target_tool_or_capability: String,
    pub prompt: String,
    pub assets_json: String,
    pub expected_outputs_json: String,
    pub grader_json: Option<String>,
    pub expected_output: Option<String>,
    pub raw_json: String,
    pub case_hash: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct BenchmarkRunRow {
    pub id: String,
    pub suite_id: String,
    pub name: String,
    pub status: String,
    pub agent_kind: String,
    pub provider: String,
    pub model: String,
    pub base_url_hash: Option<String>,
    pub agent_config_json: String,
    pub git_commit: Option<String>,
    pub git_dirty: bool,
    pub benchmark_source_path: String,
    pub case_ids_json: String,
    pub timeout_seconds: Option<i64>,
    pub max_steps: Option<i64>,
    pub token_budget: Option<i64>,
    pub cost_budget_usd: Option<f64>,
    pub workspace_root: Option<String>,
    pub metadata_json: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct BenchmarkResultRow {
    pub id: String,
    pub run_id: String,
    pub case_id: String,
    pub agent_id: Option<String>,
    pub workspace_path: Option<String>,
    pub status: String,
    pub success: Option<bool>,
    pub grading_status: String,
    pub final_response: Option<String>,
    pub artifact_refs_json: String,
    pub error_message: Option<String>,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct BenchmarkMetricSnapshotRow {
    pub id: String,
    pub run_id: String,
    pub result_id: Option<String>,
    pub scope: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub cost_usd: f64,
    pub llm_request_count: i64,
    pub tool_call_count: i64,
    pub tool_result_count: i64,
    pub tool_error_count: i64,
    pub tool_call_count_by_name_json: String,
    pub runtime_ms: Option<i64>,
    pub successful_case_count: Option<i64>,
    pub graded_case_count: Option<i64>,
    pub total_case_count: Option<i64>,
    pub all_cases_tsr: Option<f64>,
    pub graded_cases_tsr: Option<f64>,
    pub token_per_success: Option<f64>,
    pub tool_calls_per_success: Option<f64>,
    pub requests_per_success: Option<f64>,
    pub tool_error_rate: Option<f64>,
    pub guardrail_retry_count: i64,
    pub recovery_attempt_count: i64,
    pub read_only_loop_hint_count: i64,
    pub context_saved_chars: i64,
    pub tool_result_ref_count: i64,
    pub tool_result_repeat_count: i64,
    pub evidence_read_ref_count: i64,
    pub shell_content_command_count: i64,
    pub persisted_tool_result_count: i64,
    pub per_message_budget_replacement_count: i64,
    pub contract_validation_attempt_count: i64,
    pub contract_violation_count: i64,
    pub contract_repair_retry_count: i64,
    pub raw_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct BenchmarkGraderArtifactRow {
    pub id: String,
    pub result_id: String,
    pub grader_kind: String,
    pub command_json: String,
    pub exit_code: Option<i32>,
    pub stdout_json: Option<String>,
    pub stderr: String,
    pub duration_ms: i64,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct CostRecordRow {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
}

pub fn upsert_benchmark_suite_with_cases(
    conn: &Connection,
    draft: &crate::benchmark::ImportedSuiteDraft,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO benchmark_suites
            (id, name, description, source_kind, source_path, source_ref, manifest_json, case_count, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, datetime('now'))
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            description = excluded.description,
            source_kind = excluded.source_kind,
            source_path = excluded.source_path,
            source_ref = excluded.source_ref,
            manifest_json = excluded.manifest_json,
            case_count = excluded.case_count,
            updated_at = datetime('now')",
        params![
            draft.suite_id,
            draft.name,
            draft.description,
            draft.source_kind.as_str(),
            draft.source_path,
            draft.source_ref,
            serde_json::to_string(&draft.manifest_json)?,
            draft.cases.len() as i64,
        ],
    )?;
    tx.execute(
        "DELETE FROM benchmark_cases WHERE suite_id = ?1",
        [&draft.suite_id],
    )?;
    for case in &draft.cases {
        tx.execute(
            "INSERT INTO benchmark_cases
                (id, suite_id, task_id, task_type, source_suite, target_tool_or_capability,
                 prompt, assets_json, expected_outputs_json, grader_json, expected_output,
                 raw_json, case_hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                case.id,
                draft.suite_id,
                case.task_id,
                case.task_type,
                case.source_suite,
                case.target_tool_or_capability,
                case.prompt,
                serde_json::to_string(&case.assets)?,
                serde_json::to_string(&case.expected_outputs)?,
                case.grader
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                case.expected_output,
                serde_json::to_string(&case.raw_json)?,
                case.case_hash,
            ],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn map_benchmark_suite_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BenchmarkSuiteRow> {
    Ok(BenchmarkSuiteRow {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        source_kind: row.get(3)?,
        source_path: row.get(4)?,
        source_ref: row.get(5)?,
        manifest_json: row.get(6)?,
        case_count: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

fn map_benchmark_case_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BenchmarkCaseRow> {
    Ok(BenchmarkCaseRow {
        id: row.get(0)?,
        suite_id: row.get(1)?,
        task_id: row.get(2)?,
        task_type: row.get(3)?,
        source_suite: row.get(4)?,
        target_tool_or_capability: row.get(5)?,
        prompt: row.get(6)?,
        assets_json: row.get(7)?,
        expected_outputs_json: row.get(8)?,
        grader_json: row.get(9)?,
        expected_output: row.get(10)?,
        raw_json: row.get(11)?,
        case_hash: row.get(12)?,
        created_at: row.get(13)?,
    })
}

fn map_benchmark_run_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BenchmarkRunRow> {
    Ok(BenchmarkRunRow {
        id: row.get(0)?,
        suite_id: row.get(1)?,
        name: row.get(2)?,
        status: row.get(3)?,
        agent_kind: row.get(4)?,
        provider: row.get(5)?,
        model: row.get(6)?,
        base_url_hash: row.get(7)?,
        agent_config_json: row.get(8)?,
        git_commit: row.get(9)?,
        git_dirty: row.get::<_, i64>(10)? != 0,
        benchmark_source_path: row.get(11)?,
        case_ids_json: row.get(12)?,
        timeout_seconds: row.get(13)?,
        max_steps: row.get(14)?,
        token_budget: row.get(15)?,
        cost_budget_usd: row.get(16)?,
        workspace_root: row.get(17)?,
        metadata_json: row.get(18)?,
        started_at: row.get(19)?,
        completed_at: row.get(20)?,
        created_at: row.get(21)?,
        updated_at: row.get(22)?,
    })
}

fn map_benchmark_result_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BenchmarkResultRow> {
    Ok(BenchmarkResultRow {
        id: row.get(0)?,
        run_id: row.get(1)?,
        case_id: row.get(2)?,
        agent_id: row.get(3)?,
        workspace_path: row.get(4)?,
        status: row.get(5)?,
        success: row.get::<_, Option<i64>>(6)?.map(|v| v != 0),
        grading_status: row.get(7)?,
        final_response: row.get(8)?,
        artifact_refs_json: row.get(9)?,
        error_message: row.get(10)?,
        started_at: row.get(11)?,
        completed_at: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
    })
}

fn map_benchmark_metric_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<BenchmarkMetricSnapshotRow> {
    Ok(BenchmarkMetricSnapshotRow {
        id: row.get(0)?,
        run_id: row.get(1)?,
        result_id: row.get(2)?,
        scope: row.get(3)?,
        input_tokens: row.get(4)?,
        output_tokens: row.get(5)?,
        total_tokens: row.get(6)?,
        cost_usd: row.get(7)?,
        llm_request_count: row.get(8)?,
        tool_call_count: row.get(9)?,
        tool_result_count: row.get(10)?,
        tool_error_count: row.get(11)?,
        tool_call_count_by_name_json: row.get(12)?,
        runtime_ms: row.get(13)?,
        successful_case_count: row.get(14)?,
        graded_case_count: row.get(15)?,
        total_case_count: row.get(16)?,
        all_cases_tsr: row.get(17)?,
        graded_cases_tsr: row.get(18)?,
        token_per_success: row.get(19)?,
        tool_calls_per_success: row.get(20)?,
        requests_per_success: row.get(21)?,
        tool_error_rate: row.get(22)?,
        guardrail_retry_count: row.get(23)?,
        recovery_attempt_count: row.get(24)?,
        read_only_loop_hint_count: row.get(25)?,
        context_saved_chars: row.get(26)?,
        tool_result_ref_count: row.get(27)?,
        tool_result_repeat_count: row.get(28)?,
        evidence_read_ref_count: row.get(29)?,
        shell_content_command_count: row.get(30)?,
        persisted_tool_result_count: row.get(31)?,
        per_message_budget_replacement_count: row.get(32)?,
        contract_validation_attempt_count: row.get(33)?,
        contract_violation_count: row.get(34)?,
        contract_repair_retry_count: row.get(35)?,
        raw_json: row.get(36)?,
        created_at: row.get(37)?,
    })
}

fn map_benchmark_grader_artifact_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<BenchmarkGraderArtifactRow> {
    Ok(BenchmarkGraderArtifactRow {
        id: row.get(0)?,
        result_id: row.get(1)?,
        grader_kind: row.get(2)?,
        command_json: row.get(3)?,
        exit_code: row.get(4)?,
        stdout_json: row.get(5)?,
        stderr: row.get(6)?,
        duration_ms: row.get(7)?,
        created_at: row.get(8)?,
    })
}

const BENCHMARK_SUITE_COLUMNS: &str = "id, name, description, source_kind, source_path, source_ref, manifest_json, case_count, created_at, updated_at";
const BENCHMARK_CASE_COLUMNS: &str = "id, suite_id, task_id, task_type, source_suite, target_tool_or_capability, prompt, assets_json, expected_outputs_json, grader_json, expected_output, raw_json, case_hash, created_at";
const BENCHMARK_RUN_COLUMNS: &str = "id, suite_id, name, status, agent_kind, provider, model, base_url_hash, agent_config_json, git_commit, git_dirty, benchmark_source_path, case_ids_json, timeout_seconds, max_steps, token_budget, cost_budget_usd, workspace_root, metadata_json, started_at, completed_at, created_at, updated_at";
const BENCHMARK_RESULT_COLUMNS: &str = "id, run_id, case_id, agent_id, workspace_path, status, success, grading_status, final_response, artifact_refs_json, error_message, started_at, completed_at, created_at, updated_at";
const BENCHMARK_METRIC_COLUMNS: &str = "id, run_id, result_id, scope, input_tokens, output_tokens, total_tokens, cost_usd, llm_request_count, tool_call_count, tool_result_count, tool_error_count, tool_call_count_by_name_json, runtime_ms, successful_case_count, graded_case_count, total_case_count, all_cases_tsr, graded_cases_tsr, token_per_success, tool_calls_per_success, requests_per_success, tool_error_rate, guardrail_retry_count, recovery_attempt_count, read_only_loop_hint_count, context_saved_chars, tool_result_ref_count, tool_result_repeat_count, evidence_read_ref_count, shell_content_command_count, persisted_tool_result_count, per_message_budget_replacement_count, contract_validation_attempt_count, contract_violation_count, contract_repair_retry_count, raw_json, created_at";
const BENCHMARK_GRADER_ARTIFACT_COLUMNS: &str = "id, result_id, grader_kind, command_json, exit_code, stdout_json, stderr, duration_ms, created_at";

pub fn list_benchmark_suites(conn: &Connection) -> Result<Vec<BenchmarkSuiteRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {BENCHMARK_SUITE_COLUMNS} FROM benchmark_suites ORDER BY updated_at DESC"
    ))?;
    let rows = stmt
        .query_map([], map_benchmark_suite_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn get_benchmark_suite(conn: &Connection, suite_id: &str) -> Result<Option<BenchmarkSuiteRow>> {
    conn.query_row(
        &format!("SELECT {BENCHMARK_SUITE_COLUMNS} FROM benchmark_suites WHERE id = ?1"),
        [suite_id],
        map_benchmark_suite_row,
    )
    .optional()
    .map_err(Into::into)
}

pub fn list_benchmark_cases(conn: &Connection, suite_id: &str) -> Result<Vec<BenchmarkCaseRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {BENCHMARK_CASE_COLUMNS} FROM benchmark_cases WHERE suite_id = ?1 ORDER BY task_id ASC"
    ))?;
    let rows = stmt
        .query_map([suite_id], map_benchmark_case_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn get_benchmark_case(conn: &Connection, case_id: &str) -> Result<Option<BenchmarkCaseRow>> {
    conn.query_row(
        &format!("SELECT {BENCHMARK_CASE_COLUMNS} FROM benchmark_cases WHERE id = ?1"),
        [case_id],
        map_benchmark_case_row,
    )
    .optional()
    .map_err(Into::into)
}

#[allow(clippy::too_many_arguments)]
pub fn insert_benchmark_run(
    conn: &Connection,
    id: &str,
    suite_id: &str,
    name: &str,
    agent_kind: &str,
    provider: &str,
    model: &str,
    base_url_hash: Option<&str>,
    agent_config_json: &str,
    git_commit: Option<&str>,
    git_dirty: bool,
    benchmark_source_path: &str,
    case_ids_json: &str,
    timeout_seconds: Option<i64>,
    max_steps: Option<i64>,
    token_budget: Option<i64>,
    cost_budget_usd: Option<f64>,
    workspace_root: Option<&str>,
    metadata_json: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO benchmark_runs
            (id, suite_id, name, agent_kind, provider, model, base_url_hash, agent_config_json,
             git_commit, git_dirty, benchmark_source_path, case_ids_json, timeout_seconds, max_steps,
             token_budget, cost_budget_usd, workspace_root, metadata_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        params![
            id,
            suite_id,
            name,
            agent_kind,
            provider,
            model,
            base_url_hash,
            agent_config_json,
            git_commit,
            if git_dirty { 1 } else { 0 },
            benchmark_source_path,
            case_ids_json,
            timeout_seconds,
            max_steps,
            token_budget,
            cost_budget_usd,
            workspace_root,
            metadata_json,
        ],
    )?;
    Ok(())
}

pub fn update_benchmark_run_status(conn: &Connection, run_id: &str, status: &str) -> Result<()> {
    let timestamp_fields = match status {
        "running" => ", started_at = COALESCE(started_at, datetime('now'))",
        "completed" | "completed_with_failures" | "failed" | "cancelled" | "timeout" => {
            ", completed_at = COALESCE(completed_at, datetime('now'))"
        }
        _ => "",
    };
    let sql = format!(
        "UPDATE benchmark_runs SET status = ?1, updated_at = datetime('now') {timestamp_fields} WHERE id = ?2"
    );
    conn.execute(&sql, params![status, run_id])?;
    Ok(())
}

pub fn get_benchmark_run(conn: &Connection, run_id: &str) -> Result<Option<BenchmarkRunRow>> {
    conn.query_row(
        &format!("SELECT {BENCHMARK_RUN_COLUMNS} FROM benchmark_runs WHERE id = ?1"),
        [run_id],
        map_benchmark_run_row,
    )
    .optional()
    .map_err(Into::into)
}

pub fn list_benchmark_runs(
    conn: &Connection,
    suite_id: Option<&str>,
) -> Result<Vec<BenchmarkRunRow>> {
    match suite_id {
        Some(sid) => {
            let mut stmt = conn.prepare(&format!(
                "SELECT {BENCHMARK_RUN_COLUMNS} FROM benchmark_runs WHERE suite_id = ?1 ORDER BY created_at DESC"
            ))?;
            let rows = stmt
                .query_map([sid], map_benchmark_run_row)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        }
        None => {
            let mut stmt = conn.prepare(&format!(
                "SELECT {BENCHMARK_RUN_COLUMNS} FROM benchmark_runs ORDER BY created_at DESC LIMIT 100"
            ))?;
            let rows = stmt
                .query_map([], map_benchmark_run_row)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        }
    }
}

pub fn insert_benchmark_result(
    conn: &Connection,
    id: &str,
    run_id: &str,
    case_id: &str,
    agent_id: Option<&str>,
    workspace_path: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO benchmark_results (id, run_id, case_id, agent_id, workspace_path)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, run_id, case_id, agent_id, workspace_path],
    )?;
    Ok(())
}

pub fn mark_benchmark_result_running(conn: &Connection, result_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE benchmark_results SET status = 'running', started_at = COALESCE(started_at, datetime('now')), updated_at = datetime('now') WHERE id = ?1",
        [result_id],
    )?;
    Ok(())
}

pub fn complete_benchmark_result(
    conn: &Connection,
    result_id: &str,
    status: &str,
    success: Option<bool>,
    grading_status: &str,
    final_response: Option<&str>,
    error_message: Option<&str>,
) -> Result<()> {
    conn.execute(
        "UPDATE benchmark_results
         SET status = ?1,
             success = ?2,
             grading_status = ?3,
             final_response = ?4,
             error_message = ?5,
             completed_at = COALESCE(completed_at, datetime('now')),
             updated_at = datetime('now')
         WHERE id = ?6",
        params![
            status,
            success.map(|v| if v { 1i64 } else { 0i64 }),
            grading_status,
            final_response,
            error_message,
            result_id,
        ],
    )?;
    Ok(())
}

pub fn list_benchmark_results(conn: &Connection, run_id: &str) -> Result<Vec<BenchmarkResultRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {BENCHMARK_RESULT_COLUMNS} FROM benchmark_results WHERE run_id = ?1 ORDER BY created_at ASC"
    ))?;
    let rows = stmt
        .query_map([run_id], map_benchmark_result_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn get_benchmark_result(
    conn: &Connection,
    result_id: &str,
) -> Result<Option<BenchmarkResultRow>> {
    conn.query_row(
        &format!("SELECT {BENCHMARK_RESULT_COLUMNS} FROM benchmark_results WHERE id = ?1"),
        [result_id],
        map_benchmark_result_row,
    )
    .optional()
    .map_err(Into::into)
}

pub fn insert_benchmark_agent(
    conn: &Connection,
    agent_id: &str,
    name: &str,
    worktree_path: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO agents (id, name, status, worktree_path) VALUES (?1, ?2, 'idle', ?3)",
        params![agent_id, name, worktree_path],
    )?;
    Ok(())
}

pub fn latest_assistant_text(conn: &Connection, agent_id: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT content FROM agent_events WHERE agent_id = ?1 AND kind = 'assistant_text' ORDER BY created_at DESC LIMIT 1",
        [agent_id],
        |row| row.get(0),
    )
    .optional()
    .map_err(Into::into)
}

pub fn latest_agent_message(conn: &Connection, agent_id: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT content FROM agent_events WHERE agent_id = ?1 AND kind = 'message' ORDER BY created_at DESC LIMIT 1",
        [agent_id],
        |row| row.get(0),
    )
    .optional()
    .map_err(Into::into)
}

pub fn list_cost_records_for_agent(
    conn: &Connection,
    agent_id: &str,
) -> Result<Vec<CostRecordRow>> {
    let mut stmt = conn.prepare(
        "SELECT input_tokens, output_tokens, cost_usd FROM cost_records WHERE agent_id = ?1 ORDER BY created_at ASC",
    )?;
    let rows = stmt
        .query_map([agent_id], |row| {
            Ok(CostRecordRow {
                input_tokens: row.get(0)?,
                output_tokens: row.get(1)?,
                cost_usd: row.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn insert_benchmark_metric_snapshot(
    conn: &Connection,
    id: &str,
    run_id: &str,
    result_id: Option<&str>,
    scope: &str,
    metrics: &crate::benchmark::BenchmarkMetrics,
    raw_json: &serde_json::Value,
) -> Result<()> {
    conn.execute(
        "INSERT INTO benchmark_metric_snapshots
            (id, run_id, result_id, scope, input_tokens, output_tokens, total_tokens, cost_usd,
             llm_request_count, tool_call_count, tool_result_count, tool_error_count,
             tool_call_count_by_name_json, runtime_ms, successful_case_count, graded_case_count,
             total_case_count, all_cases_tsr, graded_cases_tsr, token_per_success,
             tool_calls_per_success, requests_per_success, tool_error_rate, guardrail_retry_count,
             recovery_attempt_count, read_only_loop_hint_count, context_saved_chars,
             tool_result_ref_count, tool_result_repeat_count, evidence_read_ref_count,
             shell_content_command_count, persisted_tool_result_count,
             per_message_budget_replacement_count, contract_validation_attempt_count,
             contract_violation_count, contract_repair_retry_count, raw_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32,
                 ?33, ?34, ?35, ?36, ?37)",
        params![
            id,
            run_id,
            result_id,
            scope,
            metrics.input_tokens,
            metrics.output_tokens,
            metrics.total_tokens,
            metrics.cost_usd,
            metrics.llm_request_count,
            metrics.tool_call_count,
            metrics.tool_result_count,
            metrics.tool_error_count,
            serde_json::to_string(&metrics.tool_call_count_by_name)?,
            metrics.runtime_ms,
            metrics.successful_case_count,
            metrics.graded_case_count,
            metrics.total_case_count,
            metrics.all_cases_tsr,
            metrics.graded_cases_tsr,
            metrics.token_per_success,
            metrics.tool_calls_per_success,
            metrics.requests_per_success,
            metrics.tool_error_rate,
            metrics.guardrail_retry_count,
            metrics.recovery_attempt_count,
            metrics.read_only_loop_hint_count,
            metrics.context_saved_chars,
            metrics.tool_result_ref_count,
            metrics.tool_result_repeat_count,
            metrics.evidence_read_ref_count,
            metrics.shell_content_command_count,
            metrics.persisted_tool_result_count,
            metrics.per_message_budget_replacement_count,
            metrics.contract_validation_attempt_count,
            metrics.contract_violation_count,
            metrics.contract_repair_retry_count,
            serde_json::to_string(raw_json)?,
        ],
    )?;
    Ok(())
}

pub fn latest_benchmark_metric_snapshot(
    conn: &Connection,
    run_id: &str,
    scope: &str,
) -> Result<Option<BenchmarkMetricSnapshotRow>> {
    conn.query_row(
        &format!(
            "SELECT {BENCHMARK_METRIC_COLUMNS} FROM benchmark_metric_snapshots WHERE run_id = ?1 AND scope = ?2 ORDER BY created_at DESC LIMIT 1"
        ),
        params![run_id, scope],
        map_benchmark_metric_row,
    )
    .optional()
    .map_err(Into::into)
}

pub fn list_case_metric_snapshots(
    conn: &Connection,
    run_id: &str,
) -> Result<Vec<BenchmarkMetricSnapshotRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {BENCHMARK_METRIC_COLUMNS} FROM benchmark_metric_snapshots WHERE run_id = ?1 AND scope = 'case' ORDER BY created_at ASC"
    ))?;
    let rows = stmt
        .query_map([run_id], map_benchmark_metric_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn get_case_metric_snapshot_for_result(
    conn: &Connection,
    result_id: &str,
) -> Result<Option<BenchmarkMetricSnapshotRow>> {
    conn.query_row(
        &format!(
            "SELECT {BENCHMARK_METRIC_COLUMNS} FROM benchmark_metric_snapshots WHERE result_id = ?1 AND scope = 'case' ORDER BY created_at DESC LIMIT 1"
        ),
        [result_id],
        map_benchmark_metric_row,
    )
    .optional()
    .map_err(Into::into)
}

pub fn list_benchmark_grader_artifacts(
    conn: &Connection,
    result_id: &str,
) -> Result<Vec<BenchmarkGraderArtifactRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {BENCHMARK_GRADER_ARTIFACT_COLUMNS} FROM benchmark_grader_artifacts WHERE result_id = ?1 ORDER BY created_at ASC"
    ))?;
    let rows = stmt
        .query_map([result_id], map_benchmark_grader_artifact_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[allow(clippy::too_many_arguments)]
pub fn insert_benchmark_grader_artifact(
    conn: &Connection,
    id: &str,
    result_id: &str,
    grader_kind: &str,
    command_json: &str,
    exit_code: Option<i32>,
    stdout_json: Option<&str>,
    stderr: &str,
    duration_ms: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO benchmark_grader_artifacts
            (id, result_id, grader_kind, command_json, exit_code, stdout_json, stderr, duration_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            id,
            result_id,
            grader_kind,
            command_json,
            exit_code,
            stdout_json,
            stderr,
            duration_ms
        ],
    )?;
    Ok(())
}

// ---- Mission Delivery Plane persistence helpers ----

#[derive(Debug, Clone, serde::Serialize)]
pub struct TaskHandoffPacketRow {
    pub task_id: String,
    pub mission_id: String,
    pub packet_json: String,
    pub generation_status: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MissionDeliveryRow {
    pub mission_id: String,
    pub version: i64,
    pub snapshot_json: String,
    pub generation_status: String,
    pub curator_model: Option<String>,
    pub source_task_ids: String,
    pub source_event_ids: String,
    pub stale: bool,
    pub created_at: String,
    pub updated_at: String,
}

fn map_task_handoff_packet_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskHandoffPacketRow> {
    Ok(TaskHandoffPacketRow {
        task_id: row.get(0)?,
        mission_id: row.get(1)?,
        packet_json: row.get(2)?,
        generation_status: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

fn map_mission_delivery_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MissionDeliveryRow> {
    Ok(MissionDeliveryRow {
        mission_id: row.get(0)?,
        version: row.get(1)?,
        snapshot_json: row.get(2)?,
        generation_status: row.get(3)?,
        curator_model: row.get(4)?,
        source_task_ids: row.get(5)?,
        source_event_ids: row.get(6)?,
        stale: row.get::<_, i64>(7)? != 0,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

pub fn upsert_task_handoff_packet(
    conn: &Connection,
    task_id: &str,
    mission_id: &str,
    packet_json: &str,
    generation_status: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO task_handoff_packets (task_id, mission_id, packet_json, generation_status)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(task_id) DO UPDATE SET
           mission_id = excluded.mission_id,
           packet_json = excluded.packet_json,
           generation_status = excluded.generation_status,
           updated_at = datetime('now')",
        params![task_id, mission_id, packet_json, generation_status],
    )?;
    Ok(())
}

pub fn get_task_handoff_packet(
    conn: &Connection,
    task_id: &str,
) -> Result<Option<TaskHandoffPacketRow>> {
    conn.query_row(
        "SELECT task_id, mission_id, packet_json, generation_status, created_at, updated_at
         FROM task_handoff_packets
         WHERE task_id = ?1",
        [task_id],
        map_task_handoff_packet_row,
    )
    .optional()
    .map_err(Into::into)
}

pub fn list_parent_handoff_packets(
    conn: &Connection,
    task_id: &str,
) -> Result<Vec<TaskHandoffPacketRow>> {
    let mut stmt = conn.prepare(
        "SELECT hp.task_id, hp.mission_id, hp.packet_json, hp.generation_status, hp.created_at, hp.updated_at
         FROM task_dependencies td
         JOIN tasks child ON child.id = td.task_id
         JOIN tasks parent ON parent.id = td.depends_on
            AND parent.mission_id = child.mission_id
            AND parent.status = 'completed'
         JOIN task_handoff_packets hp ON hp.task_id = parent.id
            AND hp.mission_id = parent.mission_id
         WHERE child.id = ?1
         ORDER BY hp.updated_at ASC, hp.task_id ASC",
    )?;
    let rows = stmt
        .query_map([task_id], map_task_handoff_packet_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn list_task_handoff_packets_for_mission(
    conn: &Connection,
    mission_id: &str,
) -> Result<Vec<TaskHandoffPacketRow>> {
    let mut stmt = conn.prepare(
        "SELECT hp.task_id, hp.mission_id, hp.packet_json, hp.generation_status, hp.created_at, hp.updated_at
         FROM task_handoff_packets hp
         JOIN tasks t ON t.id = hp.task_id
            AND t.mission_id = hp.mission_id
         WHERE t.mission_id = ?1
         ORDER BY hp.updated_at ASC, hp.task_id ASC",
    )?;
    let rows = stmt
        .query_map([mission_id], map_task_handoff_packet_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[allow(clippy::too_many_arguments)]
pub fn upsert_mission_delivery(
    conn: &Connection,
    mission_id: &str,
    version: i64,
    snapshot_json: &str,
    generation_status: &str,
    curator_model: Option<&str>,
    source_task_ids: &str,
    source_event_ids: &str,
    stale: bool,
) -> Result<()> {
    conn.execute(
        "INSERT INTO mission_deliveries
           (mission_id, version, snapshot_json, generation_status, curator_model,
            source_task_ids, source_event_ids, stale)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(mission_id) DO UPDATE SET
           version = excluded.version,
           snapshot_json = excluded.snapshot_json,
           generation_status = excluded.generation_status,
           curator_model = excluded.curator_model,
           source_task_ids = excluded.source_task_ids,
           source_event_ids = excluded.source_event_ids,
           stale = excluded.stale,
           updated_at = datetime('now')
         WHERE excluded.version >= mission_deliveries.version",
        params![
            mission_id,
            version,
            snapshot_json,
            generation_status,
            curator_model,
            source_task_ids,
            source_event_ids,
            if stale { 1i64 } else { 0i64 },
        ],
    )?;
    Ok(())
}

pub fn get_mission_delivery(
    conn: &Connection,
    mission_id: &str,
) -> Result<Option<MissionDeliveryRow>> {
    conn.query_row(
        "SELECT mission_id, version, snapshot_json, generation_status, curator_model,
                source_task_ids, source_event_ids, stale, created_at, updated_at
         FROM mission_deliveries
         WHERE mission_id = ?1",
        [mission_id],
        map_mission_delivery_row,
    )
    .optional()
    .map_err(Into::into)
}

pub fn mark_mission_delivery_stale(conn: &Connection, mission_id: &str) -> Result<bool> {
    let rows = conn.execute(
        "UPDATE mission_deliveries
         SET stale = 1, updated_at = datetime('now')
         WHERE mission_id = ?1",
        [mission_id],
    )?;
    Ok(rows > 0)
}

// ============================================================================
// 返工平面（迁移 044）—— defect 上报 / rework wave 记账 / DAG 不变式校验
//
// 设计要点见 `migrations.rs::044_rework_plane`。这一层只提供原语，
// 展开算法本身在 `agent/rework.rs`，四路触发的分派在 `agent/scheduler.rs`。
// ============================================================================

/// 一条缺陷上报。四路触发（下游 agent / evaluator / 人工 UI / merge 冲突与
/// verify 失败）产出的都是同一种行，由 scheduler poll 统一消费。
///
/// `Serialize` 是给 IPC 直接下发前端的 defect 面板用的，字段名走 camelCase
/// 与项目内其它 IPC 载荷一致。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefectReport {
    pub id: String,
    pub mission_id: String,
    pub target_task_id: String,
    pub reporter_task_id: Option<String>,
    pub source: String,
    pub severity: String,
    pub artifact_ref: Option<String>,
    pub evidence: String,
    pub description: String,
    pub status: String,
    pub rejection_reason: Option<String>,
    pub resolution_task_id: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

/// 插入参数。字段多且同为字符串，用具名结构体而非 10 个位置参数，
/// 避免调用方把 `target` 和 `reporter` 写反这种编译期抓不到的错。
#[derive(Debug, Clone)]
pub struct NewDefectReport<'a> {
    pub id: &'a str,
    pub mission_id: &'a str,
    pub target_task_id: &'a str,
    pub reporter_task_id: Option<&'a str>,
    pub source: &'a str,
    pub severity: &'a str,
    pub artifact_ref: Option<&'a str>,
    pub evidence: &'a str,
    pub description: &'a str,
}

const DEFECT_COLUMNS: &str = "id, mission_id, target_task_id, reporter_task_id, source, severity, \
     artifact_ref, evidence, description, status, rejection_reason, \
     resolution_task_id, created_at, resolved_at";

fn map_defect_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DefectReport> {
    Ok(DefectReport {
        id: row.get(0)?,
        mission_id: row.get(1)?,
        target_task_id: row.get(2)?,
        reporter_task_id: row.get(3)?,
        source: row.get(4)?,
        severity: row.get(5)?,
        artifact_ref: row.get(6)?,
        evidence: row.get(7)?,
        description: row.get(8)?,
        status: row.get(9)?,
        rejection_reason: row.get(10)?,
        resolution_task_id: row.get(11)?,
        created_at: row.get(12)?,
        resolved_at: row.get(13)?,
    })
}

pub fn insert_defect_report(conn: &Connection, new: &NewDefectReport<'_>) -> Result<()> {
    conn.execute(
        "INSERT INTO task_defect_reports
         (id, mission_id, target_task_id, reporter_task_id, source, severity,
          artifact_ref, evidence, description)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            new.id,
            new.mission_id,
            new.target_task_id,
            new.reporter_task_id,
            new.source,
            new.severity,
            new.artifact_ref,
            new.evidence,
            new.description,
        ],
    )?;
    Ok(())
}

/// 描述归一化：小写 + 折叠空白。用于 `report_upstream_defect` 的去重判断 ——
/// 同一个 agent 反复抱怨同一件事不应该反复消耗返工预算。
pub fn normalize_defect_description(description: &str) -> String {
    description
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ")
}

/// 查找语义重复的未决 defect。匹配口径：同 target + 同 reporter + 归一化描述相同。
/// 归一化在 Rust 侧做（SQL 的 `lower()` 不折叠空白），未决集通常只有个位数行。
pub fn find_duplicate_open_defect(
    conn: &Connection,
    target_task_id: &str,
    reporter_task_id: Option<&str>,
    description: &str,
) -> Result<Option<DefectReport>> {
    let wanted = normalize_defect_description(description);
    let mut stmt = conn.prepare(&format!(
        "SELECT {DEFECT_COLUMNS} FROM task_defect_reports
         WHERE target_task_id = ?1 AND status = 'open'
         ORDER BY created_at ASC"
    ))?;
    let rows = stmt
        .query_map(params![target_task_id], map_defect_row)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows.into_iter().find(|d| {
        d.reporter_task_id.as_deref() == reporter_task_id
            && normalize_defect_description(&d.description) == wanted
    }))
}

/// scheduler poll 第 0 步消费的队列：按 `created_at` 升序，保证展开顺序确定。
pub fn list_open_defects(conn: &Connection, mission_id: &str) -> Result<Vec<DefectReport>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {DEFECT_COLUMNS} FROM task_defect_reports
         WHERE mission_id = ?1 AND status = 'open'
         ORDER BY created_at ASC, id ASC"
    ))?;
    let rows = stmt
        .query_map(params![mission_id], map_defect_row)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// UI 用：mission 下全部 defect（含已决），新的在前。
pub fn list_defects_for_mission(conn: &Connection, mission_id: &str) -> Result<Vec<DefectReport>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {DEFECT_COLUMNS} FROM task_defect_reports
         WHERE mission_id = ?1
         ORDER BY created_at DESC, id DESC"
    ))?;
    let rows = stmt
        .query_map(params![mission_id], map_defect_row)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// UI 用：某个任务身上的全部 defect（含已决），新的在前。
pub fn list_defects_for_task(conn: &Connection, task_id: &str) -> Result<Vec<DefectReport>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {DEFECT_COLUMNS} FROM task_defect_reports
         WHERE target_task_id = ?1
         ORDER BY created_at DESC, id DESC"
    ))?;
    let rows = stmt
        .query_map(params![task_id], map_defect_row)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 促成某个克隆节点诞生的那条 defect。
///
/// 只有**根克隆**能查到——级联下来的后代没有各自的 defect，它们被重跑纯粹是
/// 因为上游换了版本。给返工 prompt 注入原始 evidence 时要靠它。
pub fn get_defect_resolved_by_task(
    conn: &Connection,
    task_id: &str,
) -> Result<Option<DefectReport>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {DEFECT_COLUMNS} FROM task_defect_reports
         WHERE resolution_task_id = ?1
         ORDER BY created_at ASC, id ASC
         LIMIT 1"
    ))?;
    stmt.query_row(params![task_id], map_defect_row)
        .optional()
        .map_err(Into::into)
}

pub fn get_defect_report(conn: &Connection, defect_id: &str) -> Result<Option<DefectReport>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {DEFECT_COLUMNS} FROM task_defect_reports WHERE id = ?1"
    ))?;
    stmt.query_row(params![defect_id], map_defect_row)
        .optional()
        .map_err(Into::into)
}

pub fn count_open_defects(conn: &Connection, mission_id: &str) -> Result<i64> {
    let count = conn.query_row(
        "SELECT COUNT(*) FROM task_defect_reports WHERE mission_id = ?1 AND status = 'open'",
        [mission_id],
        |row| row.get(0),
    )?;
    Ok(count)
}

/// 展开成功：defect 转 `accepted`，指向本波的根克隆节点。
/// 只对 `open` 行生效（`AND status = 'open'`），重复调用是空操作。
pub fn accept_defect(conn: &Connection, defect_id: &str, resolution_task_id: &str) -> Result<bool> {
    let rows = conn.execute(
        "UPDATE task_defect_reports
         SET status = 'accepted', resolution_task_id = ?2, resolved_at = datetime('now')
         WHERE id = ?1 AND status = 'open'",
        params![defect_id, resolution_task_id],
    )?;
    Ok(rows > 0)
}

/// 否决：准入不通过（minor / target 已被 supersede / 预算耗尽）或人工 dismiss。
/// **不消耗返工预算**（AC-7）。
pub fn reject_defect(conn: &Connection, defect_id: &str, reason: &str) -> Result<bool> {
    let rows = conn.execute(
        "UPDATE task_defect_reports
         SET status = 'rejected', rejection_reason = ?2, resolved_at = datetime('now')
         WHERE id = ?1 AND status = 'open'",
        params![defect_id, reason],
    )?;
    Ok(rows > 0)
}

/// 返工节点跑完后把对应 defect 收尾。
pub fn resolve_defect(conn: &Connection, defect_id: &str) -> Result<bool> {
    let rows = conn.execute(
        "UPDATE task_defect_reports
         SET status = 'resolved', resolved_at = datetime('now')
         WHERE id = ?1 AND status IN ('open', 'accepted')",
        params![defect_id],
    )?;
    Ok(rows > 0)
}

/// 门槛 3 的实现：给每个"活跃且 failed、且没有未决 defect"的任务自动开一条
/// `verify_failure` defect。返回新开的条数。
///
/// 幂等靠"该 target 已有 open defect 就跳过"保证；`accepted` 的不算——那一波
/// 已经展开过了，旧节点此时应已被 supersede，不会再被这里扫到。
pub fn ensure_auto_defects_for_failed(conn: &Connection, mission_id: &str) -> Result<usize> {
    let mut stmt = conn.prepare(
        "SELECT id, COALESCE(last_error, '') FROM tasks
         WHERE mission_id = ?1
           AND superseded_by IS NULL
           AND status IN ('failed', 'cancelled')
           AND NOT EXISTS (
             SELECT 1 FROM task_defect_reports d
             WHERE d.target_task_id = tasks.id AND d.status = 'open'
           )
         ORDER BY id ASC",
    )?;
    let failed: Vec<(String, String)> = stmt
        .query_map(params![mission_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut created = 0usize;
    for (task_id, last_error) in failed {
        let evidence = if last_error.is_empty() {
            "Task terminated without a recorded error.".to_string()
        } else {
            last_error
        };
        insert_defect_report(
            conn,
            &NewDefectReport {
                id: &format!("dfct-{task_id}-auto"),
                mission_id,
                target_task_id: &task_id,
                reporter_task_id: None,
                source: "verify_failure",
                severity: "blocking",
                artifact_ref: None,
                evidence: &evidence,
                description: "Task failed; scheduled for rework.",
            },
        )?;
        created += 1;
    }
    Ok(created)
}

// ---------------------------------------------------------------------------
// rework wave 记账与预算
// ---------------------------------------------------------------------------

/// 一次展开 = 一个 wave = 一个预算单位。
#[derive(Debug, Clone)]
pub struct ReworkWaveRow {
    pub id: String,
    pub mission_id: String,
    pub defect_id: String,
    pub root_task_id: String,
    pub cloned_task_ids: Vec<String>,
    pub superseded_task_ids: Vec<String>,
    pub created_at: String,
}

#[allow(clippy::too_many_arguments)]
pub fn insert_rework_wave(
    conn: &Connection,
    id: &str,
    mission_id: &str,
    defect_id: &str,
    root_task_id: &str,
    cloned_task_ids: &[String],
    superseded_task_ids: &[String],
) -> Result<()> {
    conn.execute(
        "INSERT INTO rework_waves
         (id, mission_id, defect_id, root_task_id, cloned_task_ids, superseded_task_ids)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            id,
            mission_id,
            defect_id,
            root_task_id,
            serde_json::to_string(cloned_task_ids)?,
            serde_json::to_string(superseded_task_ids)?,
        ],
    )?;
    Ok(())
}

pub fn list_rework_waves(conn: &Connection, mission_id: &str) -> Result<Vec<ReworkWaveRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, mission_id, defect_id, root_task_id, cloned_task_ids,
                superseded_task_ids, created_at
         FROM rework_waves WHERE mission_id = ?1 ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map(params![mission_id], |row| {
            let cloned: String = row.get(4)?;
            let superseded: String = row.get(5)?;
            Ok(ReworkWaveRow {
                id: row.get(0)?,
                mission_id: row.get(1)?,
                defect_id: row.get(2)?,
                root_task_id: row.get(3)?,
                cloned_task_ids: serde_json::from_str(&cloned).unwrap_or_default(),
                superseded_task_ids: serde_json::from_str(&superseded).unwrap_or_default(),
                created_at: row.get(6)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn get_mission_rework_waves_used(conn: &Connection, mission_id: &str) -> Result<i64> {
    let used = conn.query_row(
        "SELECT rework_waves_used FROM missions WHERE id = ?1",
        [mission_id],
        |row| row.get(0),
    )?;
    Ok(used)
}

/// 预算 +1，返回递增后的值。与展开在同一事务内，保证记账与建节点原子。
pub fn increment_mission_rework_waves(conn: &Connection, mission_id: &str) -> Result<i64> {
    conn.execute(
        "UPDATE missions SET rework_waves_used = rework_waves_used + 1,
                             updated_at = datetime('now')
         WHERE id = ?1",
        [mission_id],
    )?;
    get_mission_rework_waves_used(conn, mission_id)
}

/// 断路器：预算耗尽则打时间戳（幂等，只打第一次）。
pub fn mark_rework_budget_exhausted(conn: &Connection, mission_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE missions SET rework_budget_exhausted_at = datetime('now')
         WHERE id = ?1 AND rework_budget_exhausted_at IS NULL",
        [mission_id],
    )?;
    Ok(())
}

pub fn is_rework_budget_exhausted(
    conn: &Connection,
    mission_id: &str,
    max_total_waves: i64,
) -> Result<bool> {
    let (used, exhausted_at): (i64, Option<String>) = conn.query_row(
        "SELECT rework_waves_used, rework_budget_exhausted_at FROM missions WHERE id = ?1",
        [mission_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(exhausted_at.is_some() || used >= max_total_waves)
}

/// UI / IPC 用的返工概览。
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReworkSummary {
    pub waves_used: i64,
    pub budget_exhausted_at: Option<String>,
    pub open_defects: i64,
    pub total_defects: i64,
    pub superseded_tasks: i64,
    /// 活跃节点里最大的 `iteration`，供前端提示"已经返工到第 N 代"。
    pub max_iteration: i64,
}

pub fn get_rework_summary(conn: &Connection, mission_id: &str) -> Result<ReworkSummary> {
    let (waves_used, budget_exhausted_at): (i64, Option<String>) = conn.query_row(
        "SELECT rework_waves_used, rework_budget_exhausted_at FROM missions WHERE id = ?1",
        [mission_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let (open_defects, total_defects): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(status = 'open'), 0), COUNT(*)
         FROM task_defect_reports WHERE mission_id = ?1",
        [mission_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let (superseded_tasks, max_iteration): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(superseded_by IS NOT NULL), 0),
                COALESCE(MAX(CASE WHEN superseded_by IS NULL THEN iteration END), 1)
         FROM tasks WHERE mission_id = ?1",
        [mission_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(ReworkSummary {
        waves_used,
        budget_exhausted_at,
        open_defects,
        total_defects,
        superseded_tasks,
        max_iteration,
    })
}

// ---------------------------------------------------------------------------
// 任务返工元数据
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct TaskReworkMeta {
    pub task_id: String,
    /// NULL = 原始节点；否则指向返工链的链根（**不随代数变化**）。
    pub original_task_id: Option<String>,
    pub iteration: i64,
    pub superseded_by: Option<String>,
    pub rework_reason: Option<String>,
    /// 准入需要它来守 I5（`pending` 节点不该被 supersede）。放在这里而不是让
    /// 调用方再查一次：准入是单事务里的热路径，两次 query_row 拿同一行没有意义。
    pub status: String,
}

pub fn get_task_rework_meta(conn: &Connection, task_id: &str) -> Result<Option<TaskReworkMeta>> {
    conn.query_row(
        "SELECT id, original_task_id, iteration, superseded_by, rework_reason, status
         FROM tasks WHERE id = ?1",
        [task_id],
        |row| {
            Ok(TaskReworkMeta {
                task_id: row.get(0)?,
                original_task_id: row.get(1)?,
                iteration: row.get(2)?,
                superseded_by: row.get(3)?,
                rework_reason: row.get(4)?,
                status: row.get(5)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

/// 上一代节点的执行痕迹：被 `task_id` 取代的那个节点做了什么、改了哪些文件。
///
/// 返工 prompt 靠它回答"上一轮已经试过什么"。postmortem §6.4 记的正是反面：
/// 每次 retry 都从零重学，于是同一条死路被走三遍。
pub struct PreviousAttempt {
    pub task_id: String,
    pub status: String,
    pub completion_summary: Option<String>,
    pub last_error: Option<String>,
    pub files_modified: Vec<String>,
}

pub fn get_previous_attempt(conn: &Connection, task_id: &str) -> Result<Option<PreviousAttempt>> {
    let row = conn
        .query_row(
            "SELECT id, status, completion_summary, last_error, actual_files_modified
             FROM tasks WHERE superseded_by = ?1",
            [task_id],
            |row| {
                let files_json: Option<String> = row.get(4)?;
                Ok(PreviousAttempt {
                    task_id: row.get(0)?,
                    status: row.get(1)?,
                    completion_summary: row.get(2)?,
                    last_error: row.get(3)?,
                    // 解析失败按空处理：prompt 少一行远好过整段上下文构建失败。
                    files_modified: files_json
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .unwrap_or_default(),
                })
            },
        )
        .optional()?;
    Ok(row)
}

/// I1：`superseded_by` 单向不可逆。SQL 里用 `AND superseded_by IS NULL` 把它变成
/// 结构性保证 —— 重复调用或试图改指返回 `false`，而不是静默覆盖。
pub fn mark_task_superseded(conn: &Connection, task_id: &str, superseded_by: &str) -> Result<bool> {
    let rows = conn.execute(
        "UPDATE tasks SET superseded_by = ?2 WHERE id = ?1 AND superseded_by IS NULL",
        params![task_id, superseded_by],
    )?;
    Ok(rows > 0)
}

/// 沿 `task_dependencies` 取活跃直接下游（`depends_on = task_id`）。
/// cascade BFS 只走活跃节点：被 supersede 的旧下游已经不在权威链上。
pub fn get_active_downstream_task_ids(conn: &Connection, task_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT td.task_id FROM task_dependencies td
         JOIN tasks t ON t.id = td.task_id
         WHERE td.depends_on = ?1 AND t.superseded_by IS NULL
         ORDER BY td.task_id ASC",
    )?;
    let rows = stmt
        .query_map(params![task_id], |row| row.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// `task_id` 的全部祖先（传递闭包，不含自身），用于校验"只能投诉真正的上游"。
///
/// 递归 CTE 在这里是安全的：DAG 无环由 [`assert_acyclic`] 在每个写入点守住。
/// 但工具层的输入来自 LLM，不能假定 DB 一定干净——`depth < 256` 是防御性上限，
/// 万一有环也只是返回一个截断的集合，而不是让 SQLite 无限展开把内存吃光。
pub fn get_ancestor_task_ids(conn: &Connection, task_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "WITH RECURSIVE ancestors(id, depth) AS (
            SELECT td.depends_on, 1 FROM task_dependencies td WHERE td.task_id = ?1
            UNION
            SELECT td.depends_on, a.depth + 1
            FROM task_dependencies td
            JOIN ancestors a ON a.id = td.task_id
            WHERE a.depth < 256
        )
        SELECT DISTINCT id FROM ancestors ORDER BY id ASC",
    )?;
    let rows = stmt
        .query_map(params![task_id], |row| row.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// DAG 不变式
// ---------------------------------------------------------------------------

/// I2 / 既有隐患：mission 的依赖图必须无环。
///
/// Kahn 拓扑排序，纯内存（mission 通常 <200 节点，开销可忽略）。
/// 被 `set_task_dependencies`（补上原先缺失的环检测）和 `expand_rework_wave`
/// 共用：事务内先写后校验，失败回滚。
///
/// 覆盖 mission 下**全部**任务（含已废弃的）—— 废弃节点的边仍在表里，
/// 而 `dag-layout.ts` 与多处递归 CTE 都会遍历它们，检查口径必须一致。
pub fn find_dependency_cycle(conn: &Connection, mission_id: &str) -> Result<Option<Vec<String>>> {
    let mut stmt = conn.prepare("SELECT id FROM tasks WHERE mission_id = ?1")?;
    let nodes: Vec<String> = stmt
        .query_map(params![mission_id], |row| row.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    let node_set: std::collections::HashSet<&str> = nodes.iter().map(String::as_str).collect();

    // 只取两端都在本 mission 内的边（跨 mission 边不应存在，但真有也不该在这里炸）。
    let mut stmt = conn.prepare(
        "SELECT td.depends_on, td.task_id FROM task_dependencies td
         JOIN tasks t ON t.id = td.task_id
         WHERE t.mission_id = ?1",
    )?;
    let edges: Vec<(String, String)> = stmt
        .query_map(params![mission_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut adj: std::collections::HashMap<&str, Vec<&str>> = std::collections::HashMap::new();
    let mut indegree: std::collections::HashMap<&str, usize> =
        nodes.iter().map(|n| (n.as_str(), 0usize)).collect();
    for (from, to) in &edges {
        if !node_set.contains(from.as_str()) || !node_set.contains(to.as_str()) {
            continue;
        }
        adj.entry(from.as_str()).or_default().push(to.as_str());
        *indegree.entry(to.as_str()).or_insert(0) += 1;
    }

    let mut queue: std::collections::VecDeque<&str> = indegree
        .iter()
        .filter(|(_, &d)| d == 0)
        .map(|(&n, _)| n)
        .collect();
    let mut visited = 0usize;
    while let Some(n) = queue.pop_front() {
        visited += 1;
        for &next in adj.get(n).map(Vec::as_slice).unwrap_or(&[]) {
            let d = indegree.get_mut(next).expect("edge target is a known node");
            *d -= 1;
            if *d == 0 {
                queue.push_back(next);
            }
        }
    }

    if visited == nodes.len() {
        return Ok(None);
    }
    // 剩下 indegree > 0 的节点全部处在环上或环的下游，返回它们供报错定位。
    let mut remaining: Vec<String> = indegree
        .iter()
        .filter(|(_, &d)| d > 0)
        .map(|(&n, _)| n.to_string())
        .collect();
    remaining.sort();
    Ok(Some(remaining))
}

pub fn assert_acyclic(conn: &Connection, mission_id: &str) -> Result<()> {
    if let Some(cycle) = find_dependency_cycle(conn, mission_id)? {
        anyhow::bail!(
            "task dependency cycle detected in mission {mission_id}: {}",
            cycle.join(" -> ")
        );
    }
    Ok(())
}

/// I4：不存在"活跃节点依赖已废弃节点"。返回违规边 `(task_id, depends_on)`。
///
/// 这条不变式是 `advance_dependencies` 保持不动的前提：若一个活跃的 `pending`
/// 节点还指着被 supersede 的旧父，而旧父 `status = 'completed'`，它会被立刻
/// 提升并消费过期产物。所以 `expand_rework_wave` 必须把**未克隆的活跃下游**的
/// 边也一并 remap 到克隆节点。
pub fn find_stale_dependency_edges(
    conn: &Connection,
    mission_id: &str,
) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT td.task_id, td.depends_on
         FROM task_dependencies td
         JOIN tasks t ON t.id = td.task_id
         JOIN tasks dep ON dep.id = td.depends_on
         WHERE t.mission_id = ?1
           AND t.superseded_by IS NULL
           AND dep.superseded_by IS NOT NULL
         ORDER BY td.task_id ASC, td.depends_on ASC",
    )?;
    let rows = stmt
        .query_map(params![mission_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// I3：每个返工链（按链根分组）内 `superseded_by IS NULL` 的恰好 1 个。
/// 返回违规的链根 id 及其活跃节点数。
pub fn find_rework_chain_violations(
    conn: &Connection,
    mission_id: &str,
) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        // COALESCE(original_task_id, id) = 链根：原始节点自己就是链根。
        "SELECT COALESCE(original_task_id, id) AS chain_root,
                COALESCE(SUM(superseded_by IS NULL), 0) AS active_count
         FROM tasks WHERE mission_id = ?1
         GROUP BY chain_root
         HAVING active_count != 1
         ORDER BY chain_root ASC",
    )?;
    let rows = stmt
        .query_map(params![mission_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 展开事务结束前的总校验（I2 / I3 / I4）。
/// 在 release 构建下也跑 —— 这是数据完整性而非断言调试，代价是三条索引扫描。
pub fn assert_rework_invariants(conn: &Connection, mission_id: &str) -> Result<()> {
    assert_acyclic(conn, mission_id)?;

    let stale = find_stale_dependency_edges(conn, mission_id)?;
    if !stale.is_empty() {
        anyhow::bail!(
            "I4 violated in mission {mission_id}: active tasks depend on superseded ones: {}",
            stale
                .iter()
                .map(|(t, d)| format!("{t}->{d}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    let chains = find_rework_chain_violations(conn, mission_id)?;
    if !chains.is_empty() {
        anyhow::bail!(
            "I3 violated in mission {mission_id}: rework chains without exactly one active node: {}",
            chains
                .iter()
                .map(|(r, c)| format!("{r}({c} active)"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    Ok(())
}

// =====================================================================
// 迁移 045：mission 级共享探查缓存
//
// 解决的是 postmortem §6.4 那个具体现象：tester#1/#2/#3 依次撞同一个
// `internal` 可见性编译错误，每次 retry 从零重学。缓存让第一个撞上的
// agent 把结论沉淀下来，后来者从 prompt 直接看到。
//
// 三种 kind 的失效语义**不同**，这是设计的关键：
//   - `tool_memo`：绑 `base_commit`。主分支一推进，key 里的 commit 就对不上，
//     旧条目自然失配。它缓存的是代码快照，代码变了就必须失效。
//   - `pitfall` / `env_fact`：`base_commit` 恒为空串。它们描述的是**环境**
//     （工具链版本、构建命令、某个命令为什么会失败），不随 commit 变化。
// =====================================================================

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorationCacheEntry {
    pub id: String,
    pub mission_id: String,
    pub kind: String,
    pub cache_key: String,
    pub base_commit: String,
    pub tool_name: Option<String>,
    pub payload: String,
    pub digest: String,
    pub producer_task_id: Option<String>,
    pub hit_count: i64,
    pub bytes_saved: i64,
    pub created_at: String,
    pub last_hit_at: Option<String>,
}

/// LRU 上限。超过后按 `hit_count ASC, created_at ASC` 淘汰——
/// 没人用过的老条目先走，被反复命中的经验留下。
pub const EXPLORATION_CACHE_MAX_ENTRIES: i64 = 2000;

fn row_to_cache_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExplorationCacheEntry> {
    Ok(ExplorationCacheEntry {
        id: row.get(0)?,
        mission_id: row.get(1)?,
        kind: row.get(2)?,
        cache_key: row.get(3)?,
        base_commit: row.get(4)?,
        tool_name: row.get(5)?,
        payload: row.get(6)?,
        digest: row.get(7)?,
        producer_task_id: row.get(8)?,
        hit_count: row.get(9)?,
        bytes_saved: row.get(10)?,
        created_at: row.get(11)?,
        last_hit_at: row.get(12)?,
    })
}

const CACHE_COLUMNS: &str = "id, mission_id, kind, cache_key, base_commit, tool_name, payload, \
     digest, producer_task_id, hit_count, bytes_saved, created_at, last_hit_at";

pub struct NewCacheEntry<'a> {
    pub id: &'a str,
    pub mission_id: &'a str,
    pub kind: &'a str,
    pub cache_key: &'a str,
    pub base_commit: &'a str,
    pub tool_name: Option<&'a str>,
    pub payload: &'a str,
    pub digest: &'a str,
    pub producer_task_id: Option<&'a str>,
}

/// 写入一条缓存。同 key 已存在时**只增计数不覆盖 payload**。
///
/// 不覆盖是有意的：`pitfall` 的第二次命中说明"这个坑不止一个人踩"，
/// 计数就是它的排序权重；覆盖 payload 只会让内容抖动而不带来信息。
/// `tool_memo` 的 key 含输入哈希 + base_commit，同 key 必然同结果。
pub fn upsert_exploration_cache(conn: &Connection, new: &NewCacheEntry<'_>) -> Result<()> {
    let changed = conn.execute(
        "UPDATE mission_exploration_cache
            SET hit_count = hit_count + 1, last_hit_at = datetime('now')
          WHERE mission_id = ?1 AND kind = ?2 AND cache_key = ?3 AND base_commit = ?4",
        params![new.mission_id, new.kind, new.cache_key, new.base_commit],
    )?;
    if changed > 0 {
        return Ok(());
    }

    conn.execute(
        "INSERT INTO mission_exploration_cache
             (id, mission_id, kind, cache_key, base_commit, tool_name, payload, digest,
              producer_task_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            new.id,
            new.mission_id,
            new.kind,
            new.cache_key,
            new.base_commit,
            new.tool_name,
            new.payload,
            new.digest,
            new.producer_task_id,
        ],
    )?;
    evict_exploration_cache_if_needed(conn, new.mission_id)?;
    Ok(())
}

/// 查一条缓存。**不**在这里累加 hit_count——命中方可能因为
/// skip-list 或 mtime 校验最终决定不用它，那种情况不该记成命中。
/// 真正采信时调 [`record_exploration_cache_hit`]。
pub fn lookup_exploration_cache(
    conn: &Connection,
    mission_id: &str,
    kind: &str,
    cache_key: &str,
    base_commit: &str,
) -> Result<Option<ExplorationCacheEntry>> {
    let entry = conn
        .query_row(
            &format!(
                "SELECT {CACHE_COLUMNS} FROM mission_exploration_cache
                  WHERE mission_id = ?1 AND kind = ?2 AND cache_key = ?3 AND base_commit = ?4"
            ),
            params![mission_id, kind, cache_key, base_commit],
            row_to_cache_entry,
        )
        .optional()?;
    Ok(entry)
}

pub fn record_exploration_cache_hit(
    conn: &Connection,
    entry_id: &str,
    bytes_saved: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE mission_exploration_cache
            SET hit_count = hit_count + 1,
                bytes_saved = bytes_saved + ?2,
                last_hit_at = datetime('now')
          WHERE id = ?1",
        params![entry_id, bytes_saved.max(0)],
    )?;
    Ok(())
}

/// 某个签名的命令这次成功了 → 删掉对应 pitfall。
///
/// 坑被填上后还留着会误导后来者："别用这个命令"，可它现在明明能用。
pub fn clear_exploration_cache_key(
    conn: &Connection,
    mission_id: &str,
    kind: &str,
    cache_key: &str,
) -> Result<usize> {
    let n = conn.execute(
        "DELETE FROM mission_exploration_cache
          WHERE mission_id = ?1 AND kind = ?2 AND cache_key = ?3",
        params![mission_id, kind, cache_key],
    )?;
    Ok(n)
}

/// 按 kind 取条目，`hit_count` 降序。`limit <= 0` 表示不限。
pub fn list_exploration_cache_by_kind(
    conn: &Connection,
    mission_id: &str,
    kind: &str,
    limit: i64,
) -> Result<Vec<ExplorationCacheEntry>> {
    let effective_limit = if limit <= 0 { -1 } else { limit };
    let mut stmt = conn.prepare(&format!(
        "SELECT {CACHE_COLUMNS} FROM mission_exploration_cache
          WHERE mission_id = ?1 AND kind = ?2
          ORDER BY hit_count DESC, created_at ASC
          LIMIT ?3"
    ))?;
    let rows = stmt
        .query_map(params![mission_id, kind, effective_limit], |row| {
            row_to_cache_entry(row)
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorationCacheStats {
    pub total_entries: i64,
    pub tool_memos: i64,
    pub pitfalls: i64,
    pub env_facts: i64,
    pub total_hits: i64,
    pub bytes_saved: i64,
}

pub fn get_exploration_cache_stats(
    conn: &Connection,
    mission_id: &str,
) -> Result<ExplorationCacheStats> {
    let stats = conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(kind = 'tool_memo'), 0),
                COALESCE(SUM(kind = 'pitfall'), 0),
                COALESCE(SUM(kind = 'env_fact'), 0),
                COALESCE(SUM(hit_count), 0),
                COALESCE(SUM(bytes_saved), 0)
           FROM mission_exploration_cache WHERE mission_id = ?1",
        params![mission_id],
        |row| {
            Ok(ExplorationCacheStats {
                total_entries: row.get(0)?,
                tool_memos: row.get(1)?,
                pitfalls: row.get(2)?,
                env_facts: row.get(3)?,
                total_hits: row.get(4)?,
                bytes_saved: row.get(5)?,
            })
        },
    )?;
    Ok(stats)
}

pub fn clear_exploration_cache(conn: &Connection, mission_id: &str) -> Result<usize> {
    let n = conn.execute(
        "DELETE FROM mission_exploration_cache WHERE mission_id = ?1",
        params![mission_id],
    )?;
    Ok(n)
}

fn evict_exploration_cache_if_needed(conn: &Connection, mission_id: &str) -> Result<()> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM mission_exploration_cache WHERE mission_id = ?1",
        params![mission_id],
        |row| row.get(0),
    )?;
    if count <= EXPLORATION_CACHE_MAX_ENTRIES {
        return Ok(());
    }
    let excess = count - EXPLORATION_CACHE_MAX_ENTRIES;
    conn.execute(
        "DELETE FROM mission_exploration_cache WHERE id IN (
             SELECT id FROM mission_exploration_cache
              WHERE mission_id = ?1
              ORDER BY hit_count ASC, created_at ASC
              LIMIT ?2
         )",
        params![mission_id, excess],
    )?;
    Ok(())
}

#[cfg(test)]
mod mission_delivery_queries_tests {
    use super::*;
    use crate::db::migrations_run_on;
    use rusqlite::Connection;

    fn setup() -> Connection {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        migrations_run_on(&conn).expect("run migrations");
        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES ('m1', 'Mission', 'Build app', 'completed')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, status) VALUES ('t1', 'm1', 'Task', 'Do work', 'completed')",
            [],
        )
        .unwrap();
        conn
    }

    fn insert_mission(conn: &Connection, id: &str) {
        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES (?1, ?2, 'Build app', 'completed')",
            rusqlite::params![id, id],
        )
        .unwrap();
    }

    fn insert_task(conn: &Connection, id: &str, mission_id: &str, status: &str) {
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, status) VALUES (?1, ?2, ?3, 'Do work', ?4)",
            rusqlite::params![id, mission_id, id, status],
        )
        .unwrap();
    }

    #[test]
    fn cross_mission_handoff_upsert_is_rejected() {
        let conn = setup();
        insert_mission(&conn, "m2");

        let err = upsert_task_handoff_packet(
            &conn,
            "t1",
            "m2",
            "{\"summary\":\"wrong mission\"}",
            "generated",
        )
        .expect_err("task handoff must belong to the task mission");

        assert!(
            err.to_string().contains("FOREIGN KEY")
                || err.to_string().contains("constraint failed"),
            "unexpected error: {err:#}"
        );
        assert!(get_task_handoff_packet(&conn, "t1").unwrap().is_none());
    }

    #[test]
    fn parent_handoff_listing_ignores_cross_mission_dependencies() {
        let conn = setup();
        insert_mission(&conn, "m2");
        insert_task(&conn, "child", "m1", "pending");
        insert_task(&conn, "foreign-parent", "m2", "completed");
        upsert_task_handoff_packet(
            &conn,
            "foreign-parent",
            "m2",
            "{\"summary\":\"foreign parent\"}",
            "generated",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO task_dependencies (task_id, depends_on) VALUES ('child', 'foreign-parent')",
            [],
        )
        .unwrap();

        let rows = list_parent_handoff_packets(&conn, "child").unwrap();

        assert!(
            rows.is_empty(),
            "cross-mission parent handoff leaked: {rows:#?}"
        );
    }

    #[test]
    fn parent_handoff_listing_ignores_non_completed_parent_tasks() {
        let conn = setup();
        insert_task(&conn, "child", "m1", "pending");
        upsert_task_handoff_packet(&conn, "t1", "m1", "{\"summary\":\"parent\"}", "generated")
            .unwrap();
        conn.execute(
            "INSERT INTO task_dependencies (task_id, depends_on) VALUES ('child', 't1')",
            [],
        )
        .unwrap();

        conn.execute("UPDATE tasks SET status = 'failed' WHERE id = 't1'", [])
            .unwrap();
        let failed_rows = list_parent_handoff_packets(&conn, "child").unwrap();
        assert!(
            failed_rows.is_empty(),
            "failed parent handoff leaked: {failed_rows:#?}"
        );

        conn.execute("UPDATE tasks SET status = 'running' WHERE id = 't1'", [])
            .unwrap();
        let running_rows = list_parent_handoff_packets(&conn, "child").unwrap();
        assert!(
            running_rows.is_empty(),
            "running parent handoff leaked: {running_rows:#?}"
        );
    }

    #[test]
    fn list_task_handoff_packets_for_mission_ignores_orphaned_wrong_mission_values() {
        let conn = setup();
        insert_mission(&conn, "m2");
        conn.execute_batch("PRAGMA foreign_keys=OFF;").unwrap();
        conn.execute(
            "INSERT INTO task_handoff_packets (task_id, mission_id, packet_json, generation_status)
             VALUES ('t1', 'm2', '{\"summary\":\"bad legacy row\"}', 'generated')",
            [],
        )
        .unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();

        let m2_rows = list_task_handoff_packets_for_mission(&conn, "m2").unwrap();
        let m1_rows = list_task_handoff_packets_for_mission(&conn, "m1").unwrap();

        assert!(m2_rows.is_empty(), "bad legacy row must not leak into m2");
        assert!(
            m1_rows.is_empty(),
            "bad legacy row must not appear for m1 unless handoff mission also matches"
        );
    }

    #[test]
    fn upserts_and_reads_task_handoff_packet() {
        let conn = setup();
        upsert_task_handoff_packet(&conn, "t1", "m1", "{\"summary\":\"first\"}", "generated")
            .unwrap();
        upsert_task_handoff_packet(
            &conn,
            "t1",
            "m1",
            "{\"summary\":\"second\"}",
            "agent_authored",
        )
        .unwrap();
        let row = get_task_handoff_packet(&conn, "t1")
            .unwrap()
            .expect("handoff exists");
        assert_eq!(row.task_id, "t1");
        assert_eq!(row.mission_id, "m1");
        assert_eq!(row.packet_json, "{\"summary\":\"second\"}");
        assert_eq!(row.generation_status, "agent_authored");
    }

    #[test]
    fn lists_parent_handoff_packets_for_task() {
        let conn = setup();
        conn.execute("INSERT INTO tasks (id, mission_id, title, description, status) VALUES ('t2', 'm1', 'Child', 'Continue', 'pending')", []).unwrap();
        conn.execute(
            "INSERT INTO task_dependencies (task_id, depends_on) VALUES ('t2', 't1')",
            [],
        )
        .unwrap();
        upsert_task_handoff_packet(&conn, "t1", "m1", "{\"summary\":\"parent\"}", "generated")
            .unwrap();
        let rows = list_parent_handoff_packets(&conn, "t2").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].task_id, "t1");
        assert!(rows[0].packet_json.contains("parent"));
    }

    #[test]
    fn upserts_and_reads_mission_delivery() {
        let conn = setup();
        upsert_mission_delivery(
            &conn,
            "m1",
            1,
            "{\"overview\":{\"title\":\"First\"}}",
            "degraded",
            Some("fallback"),
            "[\"t1\"]",
            "[]",
            false,
        )
        .unwrap();
        let row = get_mission_delivery(&conn, "m1")
            .unwrap()
            .expect("delivery exists");
        assert_eq!(row.mission_id, "m1");
        assert_eq!(row.version, 1);
        assert_eq!(row.generation_status, "degraded");
        assert_eq!(row.curator_model.as_deref(), Some("fallback"));
        assert!(!row.stale);
    }

    #[test]
    fn older_mission_delivery_version_does_not_overwrite_newer_snapshot() {
        let conn = setup();
        upsert_mission_delivery(
            &conn,
            "m1",
            2,
            "{\"overview\":{\"title\":\"Newer\"}}",
            "generated",
            Some("curator-v2"),
            "[\"t1\"]",
            "[\"e2\"]",
            false,
        )
        .unwrap();
        upsert_mission_delivery(
            &conn,
            "m1",
            1,
            "{\"overview\":{\"title\":\"Older\"}}",
            "degraded",
            Some("curator-v1"),
            "[]",
            "[]",
            true,
        )
        .unwrap();

        let row = get_mission_delivery(&conn, "m1")
            .unwrap()
            .expect("delivery exists");
        assert_eq!(row.version, 2);
        assert!(row.snapshot_json.contains("Newer"));
        assert_eq!(row.generation_status, "generated");
        assert_eq!(row.curator_model.as_deref(), Some("curator-v2"));
        assert_eq!(row.source_task_ids, "[\"t1\"]");
        assert_eq!(row.source_event_ids, "[\"e2\"]");
        assert!(!row.stale);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::migrations_run_on;
    use rusqlite::Connection;

    fn setup_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        migrations_run_on(&conn).unwrap();
        conn
    }

    #[test]
    fn insert_and_query_llm_call_event() {
        let conn = setup_db();
        insert_agent(&conn, "agent-1", "Test Agent").unwrap();
        insert_event(
            &conn,
            "evt-1",
            "agent-1",
            1,
            "llm_call",
            "Step 1: calling LLM",
        )
        .unwrap();

        let events = get_events_for_agent(&conn, "agent-1").unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "llm_call");
        assert_eq!(events[0].step, 1);
    }

    #[test]
    fn insert_tool_result_event() {
        let conn = setup_db();
        insert_agent(&conn, "agent-1", "Test Agent").unwrap();
        insert_event(
            &conn,
            "evt-1",
            "agent-1",
            2,
            "tool_result",
            "file contents here",
        )
        .unwrap();

        let events = get_events_for_agent(&conn, "agent-1").unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "tool_result");
        assert_eq!(events[0].content, "file contents here");
    }

    #[test]
    fn insert_error_event() {
        let conn = setup_db();
        insert_agent(&conn, "agent-1", "Test Agent").unwrap();
        insert_event(
            &conn,
            "evt-1",
            "agent-1",
            3,
            "error",
            r#"{"error":"shell_error","message":"exit code 1"}"#,
        )
        .unwrap();

        let events = get_events_for_agent(&conn, "agent-1").unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "error");
        assert!(events[0].content.contains("shell_error"));
    }

    #[test]
    fn multiple_events_ordered() {
        let conn = setup_db();
        insert_agent(&conn, "agent-1", "Test Agent").unwrap();
        insert_event(&conn, "evt-1", "agent-1", 1, "llm_call", "step 1").unwrap();
        insert_event(&conn, "evt-2", "agent-1", 1, "tool_use", "tool call").unwrap();
        insert_event(&conn, "evt-3", "agent-1", 1, "tool_result", "tool out").unwrap();
        insert_event(
            &conn,
            "evt-4",
            "agent-1",
            1,
            "checkpoint",
            "tokens: 100in/50out",
        )
        .unwrap();

        let events = get_events_for_agent(&conn, "agent-1").unwrap();
        assert_eq!(events.len(), 4);
        let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(
            kinds,
            vec!["llm_call", "tool_use", "tool_result", "checkpoint"]
        );
    }

    #[test]
    fn status_change_event_accepted() {
        let conn = setup_db();
        insert_agent(&conn, "agent-1", "Test Agent").unwrap();
        insert_event(&conn, "evt-1", "agent-1", 0, "status_change", "running").unwrap();
        insert_event(&conn, "evt-2", "agent-1", 5, "status_change", "cancelled").unwrap();

        let events = get_events_for_agent(&conn, "agent-1").unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, "status_change");
        assert_eq!(events[1].content, "cancelled");
    }

    #[test]
    fn events_isolated_per_agent() {
        let conn = setup_db();
        insert_agent(&conn, "agent-1", "Agent 1").unwrap();
        insert_agent(&conn, "agent-2", "Agent 2").unwrap();
        insert_event(&conn, "evt-1", "agent-1", 1, "llm_call", "a1 step").unwrap();
        insert_event(&conn, "evt-2", "agent-2", 1, "llm_call", "a2 step").unwrap();

        let events1 = get_events_for_agent(&conn, "agent-1").unwrap();
        let events2 = get_events_for_agent(&conn, "agent-2").unwrap();
        assert_eq!(events1.len(), 1);
        assert_eq!(events2.len(), 1);
        assert_eq!(events1[0].content, "a1 step");
        assert_eq!(events2[0].content, "a2 step");
    }

    // ---- FM-02 Scheduler Tests ----

    fn create_mission(conn: &Connection, id: &str) {
        conn.execute(
            "INSERT INTO missions (id, title, status) VALUES (?1, 'Test Mission', 'running')",
            [id],
        )
        .unwrap();
    }

    fn create_task(conn: &Connection, id: &str, mission_id: &str, status: &str) {
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, complexity, status) VALUES (?1, ?2, ?3, 'desc', 'medium', ?4)",
            rusqlite::params![id, mission_id, format!("Task {id}"), status],
        )
        .unwrap();
    }

    fn add_dep(conn: &Connection, task_id: &str, depends_on: &str) {
        conn.execute(
            "INSERT INTO task_dependencies (task_id, depends_on) VALUES (?1, ?2)",
            [task_id, depends_on],
        )
        .unwrap();
    }

    fn task_status(conn: &Connection, id: &str) -> String {
        conn.query_row("SELECT status FROM tasks WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .unwrap()
    }

    fn mission_status(conn: &Connection, id: &str) -> String {
        conn.query_row("SELECT status FROM missions WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .unwrap()
    }

    // UT-01: Scheduler task selection

    #[test]
    fn ut01_1_select_single_ready_task() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "ready");
        let tasks = get_ready_tasks_for_mission(&conn, "m1", 10).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, "t1");
    }

    #[test]
    fn ut01_2_respect_concurrency_limit() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "ready");
        create_task(&conn, "t2", "m1", "ready");
        create_task(&conn, "t3", "m1", "ready");
        let tasks = get_ready_tasks_for_mission(&conn, "m1", 2).unwrap();
        assert_eq!(tasks.len(), 2);
    }

    #[test]
    fn ut01_3_no_ready_tasks() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "pending");
        let tasks = get_ready_tasks_for_mission(&conn, "m1", 10).unwrap();
        assert_eq!(tasks.len(), 0);
    }

    #[test]
    fn ut01_4_atomic_claim() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "ready");

        assert!(claim_task(&conn, "t1").unwrap());
        assert_eq!(task_status(&conn, "t1"), "running");
        assert!(!claim_task(&conn, "t1").unwrap());
    }

    // UT-02: Dependency advancement

    #[test]
    fn ut02_1_single_dep_satisfied() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "completed");
        create_task(&conn, "t2", "m1", "pending");
        add_dep(&conn, "t2", "t1");

        let promoted = advance_dependencies(&conn, "t1").unwrap();
        assert_eq!(promoted, vec!["t2"]);
        assert_eq!(task_status(&conn, "t2"), "ready");
    }

    #[test]
    fn ut02_2_multi_dep_partial() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "completed");
        create_task(&conn, "t2", "m1", "running");
        create_task(&conn, "t3", "m1", "pending");
        add_dep(&conn, "t3", "t1");
        add_dep(&conn, "t3", "t2");

        let promoted = advance_dependencies(&conn, "t1").unwrap();
        assert!(promoted.is_empty());
        assert_eq!(task_status(&conn, "t3"), "pending");
    }

    #[test]
    fn ut02_3_multi_dep_all_satisfied() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "completed");
        create_task(&conn, "t2", "m1", "completed");
        create_task(&conn, "t3", "m1", "pending");
        add_dep(&conn, "t3", "t1");
        add_dep(&conn, "t3", "t2");

        let promoted = advance_dependencies(&conn, "t2").unwrap();
        assert_eq!(promoted, vec!["t3"]);
        assert_eq!(task_status(&conn, "t3"), "ready");
    }

    #[test]
    fn ut02_4_upstream_failed() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "failed");
        create_task(&conn, "t2", "m1", "pending");
        add_dep(&conn, "t2", "t1");

        let promoted = advance_dependencies(&conn, "t1").unwrap();
        assert!(promoted.is_empty());
        assert_eq!(task_status(&conn, "t2"), "pending");
    }

    // UT-04: Mission terminal state

    #[test]
    fn ut04_1_all_completed() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "completed");
        create_task(&conn, "t2", "m1", "completed");

        let result = check_mission_terminal(&conn, "m1").unwrap();
        assert_eq!(result, Some("completed".to_string()));
        assert_eq!(mission_status(&conn, "m1"), "completed");
    }

    #[test]
    fn ut04_2_some_failed_no_running() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "completed");
        create_task(&conn, "t2", "m1", "failed");

        let result = check_mission_terminal(&conn, "m1").unwrap();
        assert_eq!(result, Some("failed".to_string()));
        assert_eq!(mission_status(&conn, "m1"), "failed");
    }

    #[test]
    fn ut04_3_still_running() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "running");
        create_task(&conn, "t2", "m1", "pending");

        let result = check_mission_terminal(&conn, "m1").unwrap();
        assert_eq!(result, None);
        assert_eq!(mission_status(&conn, "m1"), "running");
    }

    // ---- FM-04: Cost summary tests (UT-01) ----

    fn insert_cost_record(
        conn: &Connection,
        id: &str,
        agent_id: &str,
        task_id: &str,
        input_tokens: i64,
        output_tokens: i64,
        cost: f64,
    ) {
        conn.execute(
            "INSERT INTO cost_records (id, agent_id, task_id, model, input_tokens, output_tokens, cost_usd)
             VALUES (?1, ?2, ?3, 'test-model', ?4, ?5, ?6)",
            rusqlite::params![id, agent_id, task_id, input_tokens, output_tokens, cost],
        )
        .unwrap();
    }

    #[test]
    fn ut01_1_single_agent_single_step() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "running");
        insert_agent_for_task(&conn, "a1", "Agent 1", "t1", "/tmp/wt").unwrap();
        insert_cost_record(&conn, "cr1", "a1", "t1", 100, 50, 0.0015);

        let summary = get_mission_cost_summary(&conn, "m1").unwrap();
        assert!((summary.total_cost - 0.0015).abs() < 1e-6);
        assert_eq!(summary.total_input_tokens, 100);
        assert_eq!(summary.total_output_tokens, 50);
    }

    #[test]
    fn ut01_2_multi_agent_summary() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "completed");
        create_task(&conn, "t2", "m1", "completed");
        create_task(&conn, "t3", "m1", "completed");
        insert_agent_for_task(&conn, "a1", "Agent 1", "t1", "/tmp/w1").unwrap();
        insert_agent_for_task(&conn, "a2", "Agent 2", "t2", "/tmp/w2").unwrap();
        insert_agent_for_task(&conn, "a3", "Agent 3", "t3", "/tmp/w3").unwrap();
        insert_cost_record(&conn, "cr1", "a1", "t1", 100, 50, 0.001);
        insert_cost_record(&conn, "cr2", "a1", "t1", 200, 80, 0.002);
        insert_cost_record(&conn, "cr3", "a2", "t2", 150, 60, 0.0015);
        insert_cost_record(&conn, "cr4", "a3", "t3", 300, 100, 0.003);

        let summary = get_mission_cost_summary(&conn, "m1").unwrap();
        assert!((summary.total_cost - 0.0075).abs() < 1e-6);
        assert_eq!(summary.total_input_tokens, 750);
        assert_eq!(summary.total_output_tokens, 290);
    }

    #[test]
    fn ut01_3_empty_records() {
        let conn = setup_db();
        create_mission(&conn, "m1");

        let summary = get_mission_cost_summary(&conn, "m1").unwrap();
        assert!((summary.total_cost).abs() < 1e-6);
        assert_eq!(summary.total_input_tokens, 0);
        assert_eq!(summary.total_output_tokens, 0);
    }

    // ---- FM-04: list_agent_events tests ----

    #[test]
    fn list_events_by_agent_id() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "running");
        insert_agent_for_task(&conn, "a1", "Agent 1", "t1", "/tmp/w1").unwrap();
        insert_event(&conn, "e1", "a1", 1, "llm_call", "step 1").unwrap();
        insert_event(&conn, "e2", "a1", 2, "tool_use", "step 2").unwrap();

        let events = list_agent_events(&conn, None, Some("a1")).unwrap();
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn list_events_by_mission_id() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "running");
        create_task(&conn, "t2", "m1", "running");
        insert_agent_for_task(&conn, "a1", "Agent 1", "t1", "/tmp/w1").unwrap();
        insert_agent_for_task(&conn, "a2", "Agent 2", "t2", "/tmp/w2").unwrap();
        insert_event(&conn, "e1", "a1", 1, "llm_call", "a1 s1").unwrap();
        insert_event(&conn, "e2", "a2", 1, "llm_call", "a2 s1").unwrap();

        let events = list_agent_events(&conn, Some("m1"), None).unwrap();
        assert_eq!(events.len(), 2);
    }

    // ---- FM-05: Review status tests ----

    #[test]
    fn review_status_none_by_default() {
        let conn = setup_db();
        insert_agent(&conn, "agent-1", "Test Agent").unwrap();
        let status = get_latest_review_status(&conn, "agent-1").unwrap();
        assert!(status.is_none());
    }

    #[test]
    fn review_status_approved() {
        let conn = setup_db();
        insert_agent(&conn, "agent-1", "Test Agent").unwrap();
        insert_event(
            &conn,
            "rev-1",
            "agent-1",
            0,
            "review",
            r#"{"action":"approved","comment":""}"#,
        )
        .unwrap();
        let status = get_latest_review_status(&conn, "agent-1").unwrap();
        assert_eq!(status.as_deref(), Some("approved"));
    }

    #[test]
    fn review_status_latest_wins() {
        let conn = setup_db();
        insert_agent(&conn, "agent-1", "Test Agent").unwrap();
        insert_event(
            &conn,
            "rev-1",
            "agent-1",
            0,
            "review",
            r#"{"action":"approved","comment":""}"#,
        )
        .unwrap();
        insert_event(
            &conn,
            "rev-2",
            "agent-1",
            0,
            "review",
            r#"{"action":"revision_requested","comment":"fix tests"}"#,
        )
        .unwrap();
        let status = get_latest_review_status(&conn, "agent-1").unwrap();
        assert_eq!(status.as_deref(), Some("revision_requested"));
    }

    #[test]
    fn ut04_4_all_cancelled() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "cancelled");
        create_task(&conn, "t2", "m1", "cancelled");

        let result = check_mission_terminal(&conn, "m1").unwrap();
        assert_eq!(result, Some("failed".to_string()));
        assert_eq!(mission_status(&conn, "m1"), "failed");
    }

    // ---- FM-06: Agent notes tests ----

    #[test]
    fn ut06_01_1_insert_note_queued() {
        let conn = setup_db();
        insert_agent(&conn, "a1", "Agent 1").unwrap();
        insert_note(&conn, "n1", "a1", "Focus on error handling").unwrap();

        let notes = poll_queued_notes(&conn, "a1").unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, "n1");
        assert_eq!(notes[0].status, "queued");
        assert_eq!(notes[0].content, "Focus on error handling");
    }

    #[test]
    fn ut06_01_2_mark_applied() {
        let conn = setup_db();
        insert_agent(&conn, "a1", "Agent 1").unwrap();
        insert_note(&conn, "n1", "a1", "note 1").unwrap();
        insert_note(&conn, "n2", "a1", "note 2").unwrap();

        mark_notes_applied(&conn, &["n1".to_string()]).unwrap();

        let queued = poll_queued_notes(&conn, "a1").unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].id, "n2");

        let all = list_notes_for_agent(&conn, "a1").unwrap();
        let applied = all.iter().find(|n| n.id == "n1").unwrap();
        assert_eq!(applied.status, "applied");
        assert!(applied.applied_at.is_some());
    }

    #[test]
    fn ut06_01_3_expire_notes() {
        let conn = setup_db();
        insert_agent(&conn, "a1", "Agent 1").unwrap();
        insert_note(&conn, "n1", "a1", "note 1").unwrap();
        insert_note(&conn, "n2", "a1", "note 2").unwrap();

        let expired = expire_notes_for_agent(&conn, "a1").unwrap();
        assert_eq!(expired, 2);

        let queued = poll_queued_notes(&conn, "a1").unwrap();
        assert!(queued.is_empty());

        let all = list_notes_for_agent(&conn, "a1").unwrap();
        assert!(all.iter().all(|n| n.status == "expired"));
    }

    #[test]
    fn ut06_02_1_notes_ordered_by_created_at() {
        let conn = setup_db();
        insert_agent(&conn, "a1", "Agent 1").unwrap();
        insert_note(&conn, "n1", "a1", "first").unwrap();
        insert_note(&conn, "n2", "a1", "second").unwrap();
        insert_note(&conn, "n3", "a1", "third").unwrap();

        let notes = poll_queued_notes(&conn, "a1").unwrap();
        assert_eq!(notes.len(), 3);
        assert_eq!(notes[0].content, "first");
        assert_eq!(notes[1].content, "second");
        assert_eq!(notes[2].content, "third");
    }

    #[test]
    fn ut06_02_2_list_capped_at_10() {
        let conn = setup_db();
        insert_agent(&conn, "a1", "Agent 1").unwrap();
        for i in 0..15 {
            insert_note(&conn, &format!("n{i}"), "a1", &format!("note {i}")).unwrap();
        }

        let listed = list_notes_for_agent(&conn, "a1").unwrap();
        assert_eq!(listed.len(), 10);
    }

    #[test]
    fn ut06_expire_only_queued_not_applied() {
        let conn = setup_db();
        insert_agent(&conn, "a1", "Agent 1").unwrap();
        insert_note(&conn, "n1", "a1", "applied note").unwrap();
        insert_note(&conn, "n2", "a1", "queued note").unwrap();

        mark_notes_applied(&conn, &["n1".to_string()]).unwrap();
        let expired = expire_notes_for_agent(&conn, "a1").unwrap();
        assert_eq!(expired, 1);

        let all = list_notes_for_agent(&conn, "a1").unwrap();
        let n1 = all.iter().find(|n| n.id == "n1").unwrap();
        let n2 = all.iter().find(|n| n.id == "n2").unwrap();
        assert_eq!(n1.status, "applied");
        assert_eq!(n2.status, "expired");
    }

    #[test]
    fn ut06_notes_isolated_per_agent() {
        let conn = setup_db();
        insert_agent(&conn, "a1", "Agent 1").unwrap();
        insert_agent(&conn, "a2", "Agent 2").unwrap();
        insert_note(&conn, "n1", "a1", "for agent 1").unwrap();
        insert_note(&conn, "n2", "a2", "for agent 2").unwrap();

        let notes1 = poll_queued_notes(&conn, "a1").unwrap();
        let notes2 = poll_queued_notes(&conn, "a2").unwrap();
        assert_eq!(notes1.len(), 1);
        assert_eq!(notes2.len(), 1);
        assert_eq!(notes1[0].content, "for agent 1");
        assert_eq!(notes2[0].content, "for agent 2");
    }

    #[test]
    fn ut06_mission_note_fan_out() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "running");
        create_task(&conn, "t2", "m1", "running");
        insert_agent_for_task(&conn, "a1", "Agent 1", "t1", "/tmp/w1").unwrap();
        insert_agent_for_task(&conn, "a2", "Agent 2", "t2", "/tmp/w2").unwrap();
        conn.execute(
            "UPDATE agents SET status = 'running' WHERE id IN ('a1', 'a2')",
            [],
        )
        .unwrap();

        let running = get_running_agent_ids_for_mission(&conn, "m1").unwrap();
        assert_eq!(running.len(), 2);

        for (i, aid) in running.iter().enumerate() {
            insert_note_for_mission(&conn, &format!("n{i}"), aid, "m1", "use strict mode").unwrap();
        }

        let a1_notes = poll_queued_notes(&conn, "a1").unwrap();
        let a2_notes = poll_queued_notes(&conn, "a2").unwrap();
        assert_eq!(a1_notes.len(), 1);
        assert_eq!(a2_notes.len(), 1);
        assert_eq!(a1_notes[0].content, "use strict mode");
        assert_eq!(a1_notes[0].mission_id.as_deref(), Some("m1"));

        let mission_notes = list_notes_for_mission(&conn, "m1").unwrap();
        assert_eq!(mission_notes.len(), 2);
    }

    #[test]
    fn ut06_mission_note_skips_completed_agents() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "running");
        create_task(&conn, "t2", "m1", "completed");
        insert_agent_for_task(&conn, "a1", "Agent 1", "t1", "/tmp/w1").unwrap();
        insert_agent_for_task(&conn, "a2", "Agent 2", "t2", "/tmp/w2").unwrap();
        conn.execute("UPDATE agents SET status = 'running' WHERE id = 'a1'", [])
            .unwrap();
        conn.execute("UPDATE agents SET status = 'completed' WHERE id = 'a2'", [])
            .unwrap();

        let running = get_running_agent_ids_for_mission(&conn, "m1").unwrap();
        assert_eq!(running.len(), 1);
        assert_eq!(running[0], "a1");
    }

    // ---- FM-15 FR-05.x: planner fetch grants + counting ----

    #[test]
    fn ut15_fetch_grant_idempotent_and_scoped() {
        let conn = setup_db();
        create_planner_session(&conn, "ps1", None, "planner", "/tmp/r", "test").unwrap();
        create_planner_session(&conn, "ps2", None, "planner", "/tmp/r", "test").unwrap();

        record_planner_fetch_grant(&conn, "ps1", "example.com").unwrap();
        // 重复授权应当 idempotent
        record_planner_fetch_grant(&conn, "ps1", "example.com").unwrap();

        assert!(is_planner_fetch_granted(&conn, "ps1", "example.com").unwrap());
        // session 隔离
        assert!(!is_planner_fetch_granted(&conn, "ps2", "example.com").unwrap());
        // host 区分
        assert!(!is_planner_fetch_granted(&conn, "ps1", "evil.com").unwrap());
    }

    #[test]
    fn ut15_count_planner_fetch_calls_only_counts_fetch_url_calls() {
        let conn = setup_db();
        create_planner_session(&conn, "ps1", None, "planner", "/tmp/r", "test").unwrap();

        insert_planner_step(
            &conn,
            "s1",
            "ps1",
            1,
            "tool_call",
            Some("read_file"),
            Some("{}"),
            None,
            None,
            0,
        )
        .unwrap();
        insert_planner_step(
            &conn,
            "s2",
            "ps1",
            2,
            "tool_call",
            Some("fetch_url"),
            Some("{}"),
            None,
            None,
            0,
        )
        .unwrap();
        insert_planner_step(
            &conn,
            "s3",
            "ps1",
            3,
            "tool_result",
            Some("fetch_url"),
            None,
            Some("{}"),
            None,
            0,
        )
        .unwrap();
        insert_planner_step(
            &conn,
            "s4",
            "ps1",
            4,
            "tool_call",
            Some("fetch_url"),
            Some("{}"),
            None,
            None,
            0,
        )
        .unwrap();

        let n = count_planner_fetch_calls(&conn, "ps1").unwrap();
        assert_eq!(n, 2, "should count only tool_call rows for fetch_url");
    }

    // ---- FM-15 Phase 2 (FR-12 / FR-13) ----

    /// 主分支名读写应 idempotent；缺省值为 NULL。
    #[test]
    fn fm15_p2_main_branch_round_trip() {
        let conn = setup_db();
        create_mission(&conn, "m-mb");

        assert_eq!(get_mission_main_branch(&conn, "m-mb").unwrap(), None);

        set_mission_main_branch(&conn, "m-mb", "master").unwrap();
        assert_eq!(
            get_mission_main_branch(&conn, "m-mb").unwrap(),
            Some("master".to_string())
        );

        // 覆盖写入
        set_mission_main_branch(&conn, "m-mb", "main").unwrap();
        assert_eq!(
            get_mission_main_branch(&conn, "m-mb").unwrap(),
            Some("main".to_string())
        );
    }

    /// `count_running_agents_for_mission` 只统计本 mission 内的 running agent，
    /// 多 mission 共存时互不污染。
    #[test]
    fn fm15_p2_count_running_agents_isolated_per_mission() {
        let conn = setup_db();
        create_mission(&conn, "m-a");
        create_mission(&conn, "m-b");
        create_task(&conn, "t-a1", "m-a", "running");
        create_task(&conn, "t-a2", "m-a", "running");
        create_task(&conn, "t-b1", "m-b", "running");

        insert_agent_for_task(&conn, "ag-a1", "A1", "t-a1", "/tmp/wa1").unwrap();
        insert_agent_for_task(&conn, "ag-a2", "A2", "t-a2", "/tmp/wa2").unwrap();
        insert_agent_for_task(&conn, "ag-b1", "B1", "t-b1", "/tmp/wb1").unwrap();
        conn.execute(
            "UPDATE agents SET status = 'running' WHERE id IN ('ag-a1', 'ag-a2', 'ag-b1')",
            [],
        )
        .unwrap();

        assert_eq!(count_running_agents_for_mission(&conn, "m-a").unwrap(), 2);
        assert_eq!(count_running_agents_for_mission(&conn, "m-b").unwrap(), 1);
        // 全局口径仍然统计全部
        assert_eq!(count_running_agents(&conn).unwrap(), 3);
    }

    /// 非 running agent 不计入：idle / failed / cancelled 不应被算作占用槽位。
    #[test]
    fn fm15_p2_count_running_agents_ignores_non_running() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "running");
        create_task(&conn, "t2", "m1", "running");
        create_task(&conn, "t3", "m1", "running");

        insert_agent_for_task(&conn, "a1", "A1", "t1", "/tmp/w1").unwrap();
        insert_agent_for_task(&conn, "a2", "A2", "t2", "/tmp/w2").unwrap();
        insert_agent_for_task(&conn, "a3", "A3", "t3", "/tmp/w3").unwrap();

        conn.execute("UPDATE agents SET status = 'running' WHERE id = 'a1'", [])
            .unwrap();
        conn.execute("UPDATE agents SET status = 'failed' WHERE id = 'a2'", [])
            .unwrap();
        // a3 保持 'idle'

        assert_eq!(count_running_agents_for_mission(&conn, "m1").unwrap(), 1);
    }

    /// `use_incremental_worktree` 默认开启（schema DEFAULT 1），可被显式关闭。
    #[test]
    fn fm15_p2_use_incremental_worktree_defaults_on() {
        let conn = setup_db();
        create_mission(&conn, "m-on");
        assert!(get_mission_use_incremental_worktree(&conn, "m-on").unwrap());

        conn.execute(
            "UPDATE missions SET use_incremental_worktree = 0 WHERE id = 'm-on'",
            [],
        )
        .unwrap();
        assert!(!get_mission_use_incremental_worktree(&conn, "m-on").unwrap());
    }

    /// 辅助：把 task 标 completed + 关联 agent。
    fn complete_task(conn: &Connection, task_id: &str, agent_id: &str, ts: &str) {
        conn.execute(
            "INSERT INTO agents (id, name, task_id, status) VALUES (?1, ?1, ?2, 'completed')",
            rusqlite::params![agent_id, task_id],
        )
        .unwrap();
        conn.execute(
            "UPDATE tasks SET status = 'completed', assigned_agent_id = ?1, completed_at = ?2 WHERE id = ?3",
            rusqlite::params![agent_id, ts, task_id],
        )
        .unwrap();
    }

    /// FR-07: 拓扑后序父任务查询。菱形 A→{B,C}→D：D 的父应为 [B,C]，A 不算（不是直接父）。
    #[test]
    fn fm15_p2_completed_parents_excludes_indirect_ancestors() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "A", "m1", "pending");
        create_task(&conn, "B", "m1", "pending");
        create_task(&conn, "C", "m1", "pending");
        create_task(&conn, "D", "m1", "pending");
        add_dep(&conn, "B", "A");
        add_dep(&conn, "C", "A");
        add_dep(&conn, "D", "B");
        add_dep(&conn, "D", "C");

        complete_task(&conn, "A", "ag-A", "2026-04-01 00:00:00");
        complete_task(&conn, "B", "ag-B", "2026-04-01 00:00:01");
        complete_task(&conn, "C", "ag-C", "2026-04-01 00:00:02");

        let parents = get_completed_parent_tasks_for(&conn, "D").unwrap();
        let parent_ids: Vec<&str> = parents.iter().map(|(t, _)| t.as_str()).collect();
        assert!(parent_ids.contains(&"B"));
        assert!(parent_ids.contains(&"C"));
        assert!(
            !parent_ids.contains(&"A"),
            "A is indirect — must not appear"
        );
        assert_eq!(parents.len(), 2);
    }

    /// FR-08.1: frontier merge —— 菱形 A→{B,C}→D 全部完成时，frontier 应只是 {D}。
    #[test]
    fn fm15_p2_frontier_picks_only_leaves() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        for t in ["A", "B", "C", "D"] {
            create_task(&conn, t, "m1", "pending");
        }
        add_dep(&conn, "B", "A");
        add_dep(&conn, "C", "A");
        add_dep(&conn, "D", "B");
        add_dep(&conn, "D", "C");

        complete_task(&conn, "A", "ag-A", "2026-04-01 00:00:00");
        complete_task(&conn, "B", "ag-B", "2026-04-01 00:00:01");
        complete_task(&conn, "C", "ag-C", "2026-04-01 00:00:02");
        complete_task(&conn, "D", "ag-D", "2026-04-01 00:00:03");

        let frontier = get_frontier_completed_tasks(&conn, "m1").unwrap();
        let ids: Vec<&str> = frontier.iter().map(|(t, _, _)| t.as_str()).collect();
        assert_eq!(ids, vec!["D"], "only D has no completed successors");
    }

    /// FR-08.1: 多 frontier —— 线性 A→B + 独立 C 全完成时，frontier 应为 {B, C}。
    #[test]
    fn fm15_p2_frontier_handles_multiple_leaves() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        for t in ["A", "B", "C"] {
            create_task(&conn, t, "m1", "pending");
        }
        add_dep(&conn, "B", "A");

        complete_task(&conn, "A", "ag-A", "2026-04-01 00:00:00");
        complete_task(&conn, "B", "ag-B", "2026-04-01 00:00:01");
        complete_task(&conn, "C", "ag-C", "2026-04-01 00:00:02");

        let frontier = get_frontier_completed_tasks(&conn, "m1").unwrap();
        let mut ids: Vec<&str> = frontier.iter().map(|(t, _, _)| t.as_str()).collect();
        ids.sort();
        assert_eq!(ids, vec!["B", "C"]);
    }

    /// FR-08.3: merge_records 写入与读取。
    #[test]
    fn fm15_p2_merge_records_round_trip() {
        let conn = setup_db();
        create_mission(&conn, "m1");

        record_merge_attempt(
            &conn, "rec-1", "m1", "agent/A", "main", "theirs", "auto", "[]", None, None, None,
        )
        .unwrap();
        record_merge_attempt(
            &conn,
            "rec-2",
            "m1",
            "agent/B",
            "main",
            "llm_resolve",
            "heuristic_theirs",
            "[\"shared.txt\"]",
            None,
            None,
            None,
        )
        .unwrap();

        let recs = get_merge_records_for_mission(&conn, "m1").unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].id, "rec-1");
        assert_eq!(recs[0].final_strategy, "auto");
        assert_eq!(recs[1].id, "rec-2");
        assert_eq!(recs[1].final_strategy, "heuristic_theirs");
        assert_eq!(recs[1].conflicted_files_json, "[\"shared.txt\"]");
    }

    /// FR-07.1: task_base_conflicts 写入与读取（INSERT OR REPLACE 幂等）。
    #[test]
    fn fm15_p2_task_base_conflicts_round_trip_and_idempotent() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "T-D", "m1", "pending");
        create_task(&conn, "T-B", "m1", "pending");
        create_task(&conn, "T-C", "m1", "pending");

        record_task_base_conflict(&conn, "T-D", "T-B", "shared.txt", "heuristic_theirs").unwrap();
        record_task_base_conflict(&conn, "T-D", "T-C", "shared.txt", "llm_failed_fallback")
            .unwrap();
        // 重复写入：覆盖上一条 resolution
        record_task_base_conflict(&conn, "T-D", "T-B", "shared.txt", "auto").unwrap();

        let conflicts = get_task_base_conflicts(&conn, "T-D").unwrap();
        assert_eq!(conflicts.len(), 2);

        // 排序：parent_task_id 升序
        assert_eq!(conflicts[0].0, "T-B");
        assert_eq!(conflicts[0].2, "auto", "later write should override");
        assert_eq!(conflicts[1].0, "T-C");
        assert_eq!(conflicts[1].2, "llm_failed_fallback");
    }

    // ---- FM-14: Approval Queue ----

    fn make_approval_with_kind<'a>(
        id: &'a str,
        mission_id: &'a str,
        kind: &'a str,
        timeout: i64,
    ) -> NewApproval<'a> {
        NewApproval {
            id,
            mission_id,
            kind,
            agent_id: None,
            planner_session_id: None,
            chat_message_id: None,
            title: "Test approval",
            payload: "{}",
            reason: "unit test",
            context_summary: "",
            timeout_seconds: timeout,
        }
    }

    #[test]
    fn fm14_approval_insert_and_get_round_trip() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        let req = make_approval_with_kind("ar-1", "m1", "tool", 600);
        insert_approval(&conn, &req).unwrap();

        let row = get_approval(&conn, "ar-1").unwrap().expect("row exists");
        assert_eq!(row.id, "ar-1");
        assert_eq!(row.kind, "tool");
        assert_eq!(row.status, "pending");
        assert!(
            row.expires_at > row.created_at,
            "expires_at should be in the future"
        );
        assert!(row.resolved_at.is_none());
    }

    #[test]
    fn fm14_approval_list_pending_filters_resolved() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        insert_approval(&conn, &make_approval_with_kind("ar-1", "m1", "tool", 600)).unwrap();
        insert_approval(&conn, &make_approval_with_kind("ar-2", "m1", "fetch", 600)).unwrap();
        insert_approval(&conn, &make_approval_with_kind("ar-3", "m1", "budget", 600)).unwrap();

        let won = resolve_approval(&conn, "ar-2", "approved", "user", None).unwrap();
        assert!(won);

        let pending = list_pending_approvals(&conn, Some("m1")).unwrap();
        assert_eq!(pending.len(), 2);
        let ids: Vec<&str> = pending.iter().map(|r| r.id.as_str()).collect();
        assert!(ids.contains(&"ar-1"));
        assert!(ids.contains(&"ar-3"));

        assert_eq!(count_pending_approvals(&conn, Some("m1")).unwrap(), 2);
        assert_eq!(count_pending_approvals(&conn, None).unwrap(), 2);
    }

    #[test]
    fn fm14_approval_list_pending_scoped_by_mission() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_mission(&conn, "m2");
        insert_approval(&conn, &make_approval_with_kind("ar-1", "m1", "tool", 600)).unwrap();
        insert_approval(&conn, &make_approval_with_kind("ar-2", "m2", "tool", 600)).unwrap();

        let m1_pending = list_pending_approvals(&conn, Some("m1")).unwrap();
        assert_eq!(m1_pending.len(), 1);
        assert_eq!(m1_pending[0].id, "ar-1");

        let all = list_pending_approvals(&conn, None).unwrap();
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn fm14_resolve_is_atomic_idempotent() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        insert_approval(&conn, &make_approval_with_kind("ar-1", "m1", "tool", 600)).unwrap();

        let first = resolve_approval(&conn, "ar-1", "approved", "user", Some("ok")).unwrap();
        let second = resolve_approval(&conn, "ar-1", "rejected", "user", Some("changed")).unwrap();
        assert!(first, "first resolve should win");
        assert!(!second, "second resolve must be a no-op");

        let row = get_approval(&conn, "ar-1").unwrap().unwrap();
        assert_eq!(row.status, "approved");
        assert_eq!(row.decided_by.as_deref(), Some("user"));
        assert_eq!(row.decision_note.as_deref(), Some("ok"));
        assert!(row.resolved_at.is_some());
    }

    #[test]
    fn fm14_expire_overdue_only_touches_due_rows() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        // ar-old: 已过期 (timeout=-10s)；ar-fresh: 还有 600s
        insert_approval(&conn, &make_approval_with_kind("ar-old", "m1", "tool", -10)).unwrap();
        insert_approval(
            &conn,
            &make_approval_with_kind("ar-fresh", "m1", "tool", 600),
        )
        .unwrap();

        let expired = expire_overdue_approvals(&conn).unwrap();
        assert_eq!(expired, vec!["ar-old".to_string()]);

        let old = get_approval(&conn, "ar-old").unwrap().unwrap();
        assert_eq!(old.status, "expired");
        assert_eq!(old.decided_by.as_deref(), Some("auto_expire"));

        let fresh = get_approval(&conn, "ar-fresh").unwrap().unwrap();
        assert_eq!(fresh.status, "pending");

        // 再跑一次 expire：没有新过期的
        let again = expire_overdue_approvals(&conn).unwrap();
        assert!(again.is_empty());
    }

    #[test]
    fn fm14_cancel_pending_for_mission() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_mission(&conn, "m2");
        insert_approval(&conn, &make_approval_with_kind("a1", "m1", "tool", 600)).unwrap();
        insert_approval(&conn, &make_approval_with_kind("a2", "m1", "fetch", 600)).unwrap();
        insert_approval(&conn, &make_approval_with_kind("a3", "m2", "tool", 600)).unwrap();

        let n = cancel_pending_approvals_for_mission(&conn, "m1").unwrap();
        assert_eq!(n, 2);

        assert_eq!(count_pending_approvals(&conn, Some("m1")).unwrap(), 0);
        assert_eq!(count_pending_approvals(&conn, Some("m2")).unwrap(), 1);
        let r = get_approval(&conn, "a1").unwrap().unwrap();
        assert_eq!(r.status, "cancelled");
    }

    #[test]
    fn fm14_agent_status_waiting_approval_round_trip() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        create_task(&conn, "t1", "m1", "running");
        insert_agent_for_task(&conn, "ag-1", "Test Agent", "t1", "/tmp/wt").unwrap();

        // 默认 idle
        let status: String = conn
            .query_row("SELECT status FROM agents WHERE id = 'ag-1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "idle");

        set_agent_waiting_approval(&conn, "ag-1").unwrap();
        let status: String = conn
            .query_row("SELECT status FROM agents WHERE id = 'ag-1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "waiting_approval");

        set_agent_running(&conn, "ag-1").unwrap();
        let status: String = conn
            .query_row("SELECT status FROM agents WHERE id = 'ag-1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "running");
    }

    #[test]
    fn fm14_approval_kind_check_constraint() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        let bad = make_approval_with_kind("ar-x", "m1", "garbage", 600);
        let res = insert_approval(&conn, &bad);
        assert!(res.is_err(), "kind check constraint must reject 'garbage'");
    }

    // ──────────────────────────────────────────────────────────────────
    // FM-12 Mission Report tests
    // ──────────────────────────────────────────────────────────────────

    #[test]
    fn fm12_upsert_mission_report_inserts_then_overwrites() {
        let conn = setup_db();
        create_mission(&conn, "m1");

        let id1 = upsert_mission_report(&conn, "rep-1", "m1", r#"{"version":"a"}"#).unwrap();
        assert_eq!(id1, "rep-1");

        // 重复生成：mission_id UNIQUE 触发覆盖，返回的还是老 id
        let id2 = upsert_mission_report(&conn, "rep-2", "m1", r#"{"version":"b"}"#).unwrap();
        assert_eq!(id2, "rep-1", "second upsert should keep old id");

        let row = get_mission_report_by_mission(&conn, "m1").unwrap().unwrap();
        assert_eq!(row.id, "rep-1");
        assert!(
            row.report_data.contains("\"version\":\"b\""),
            "data should be overwritten"
        );
        assert_eq!(row.schema_version, 1);
    }

    #[test]
    fn fm12_get_mission_report_by_id_works() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        upsert_mission_report(&conn, "rep-1", "m1", "{}").unwrap();

        let row = get_mission_report_by_id(&conn, "rep-1").unwrap().unwrap();
        assert_eq!(row.mission_id, "m1");

        let none = get_mission_report_by_id(&conn, "missing").unwrap();
        assert!(none.is_none());
    }

    #[test]
    fn fm12_upsert_report_vote_idempotent_and_switchable() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        upsert_mission_report(&conn, "rep-1", "m1", "{}").unwrap();

        // 首次投票
        upsert_report_vote(&conn, "v-1", "rep-1", "D-1", "agree").unwrap();
        let votes = list_report_votes(&conn, "rep-1").unwrap();
        assert_eq!(votes.len(), 1);
        assert_eq!(votes[0].vote, "agree");

        // 重复投同一 decision → UPSERT 路径，不应新增
        upsert_report_vote(&conn, "v-2", "rep-1", "D-1", "disagree").unwrap();
        let votes = list_report_votes(&conn, "rep-1").unwrap();
        assert_eq!(
            votes.len(),
            1,
            "UNIQUE(report_id, decision_id) should prevent duplicates"
        );
        assert_eq!(votes[0].vote, "disagree", "vote should switch to disagree");
        // updated_at 应当被更新（与 created_at 不同；这里只断言字段存在）
        assert!(!votes[0].updated_at.is_empty());

        // 多个 decision
        upsert_report_vote(&conn, "v-3", "rep-1", "D-2", "agree").unwrap();
        let votes = list_report_votes(&conn, "rep-1").unwrap();
        assert_eq!(votes.len(), 2);
    }

    #[test]
    fn fm12_upsert_report_vote_rejects_invalid_value() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        upsert_mission_report(&conn, "rep-1", "m1", "{}").unwrap();

        let res = upsert_report_vote(&conn, "v-1", "rep-1", "D-1", "maybe");
        assert!(
            res.is_err(),
            "invalid vote value should fail before SQL hits CHECK"
        );
    }

    #[test]
    fn fm12_aggregate_decision_votes_counts_correctly() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        upsert_mission_report(&conn, "rep-1", "m1", "{}").unwrap();

        upsert_report_vote(&conn, "v-1", "rep-1", "D-1", "agree").unwrap();
        upsert_report_vote(&conn, "v-2", "rep-1", "D-2", "disagree").unwrap();
        // 切换 D-1 投票
        upsert_report_vote(&conn, "v-3", "rep-1", "D-1", "disagree").unwrap();

        let agg = aggregate_decision_votes(&conn, "rep-1").unwrap();
        assert_eq!(agg.len(), 2);
        let d1 = agg.iter().find(|a| a.decision_id == "D-1").unwrap();
        assert_eq!(d1.agree_count, 0);
        assert_eq!(
            d1.disagree_count, 1,
            "switched vote should be counted as disagree"
        );
        let d2 = agg.iter().find(|a| a.decision_id == "D-2").unwrap();
        assert_eq!(d2.disagree_count, 1);
    }

    #[test]
    fn fm12_mission_report_cascades_on_mission_delete() {
        let conn = setup_db();
        create_mission(&conn, "m1");
        upsert_mission_report(&conn, "rep-1", "m1", "{}").unwrap();
        upsert_report_vote(&conn, "v-1", "rep-1", "D-1", "agree").unwrap();

        conn.execute("DELETE FROM missions WHERE id = 'm1'", [])
            .unwrap();

        let report = get_mission_report_by_mission(&conn, "m1").unwrap();
        assert!(
            report.is_none(),
            "report should cascade-delete with mission"
        );

        let votes_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM report_votes WHERE report_id = 'rep-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(votes_count, 0, "votes should cascade-delete with report");
    }
}

#[cfg(test)]
mod rework_plane_queries_tests {
    use super::*;
    use crate::db::migrations_run_on;
    use rusqlite::Connection;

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

    fn supersede(conn: &Connection, old: &str, new: &str) {
        assert!(mark_task_superseded(conn, old, new).unwrap());
    }

    fn defect<'a>(target: &'a str, source: &'a str) -> NewDefectReport<'a> {
        NewDefectReport {
            id: "d1",
            mission_id: "m1",
            target_task_id: target,
            reporter_task_id: None,
            source,
            severity: "blocking",
            artifact_ref: None,
            evidence: "stack trace",
            description: "factorial breaks for n < 2",
        }
    }

    // ---- frontier ----

    #[test]
    fn frontier_excludes_superseded_and_their_successors() {
        let conn = setup();
        // 旧链 a -> b 整条被新链 a2 -> b2 取代。
        for id in ["a", "b", "a2", "b2"] {
            task(&conn, id, "completed");
        }
        dep(&conn, "b", "a");
        dep(&conn, "b2", "a2");
        supersede(&conn, "a", "a2");
        supersede(&conn, "b", "b2");

        let frontier: Vec<String> = get_frontier_completed_tasks(&conn, "m1")
            .unwrap()
            .into_iter()
            .map(|(t, _, _)| t)
            .collect();

        // 两条 `superseded_by IS NULL` 必须成对：只加第一条会让 a2 被 b2 正确挡住，
        // 但只加第二条则 a/b 仍会进 frontier，旧 commit 被 merge 进 main。
        assert_eq!(frontier, vec!["b2".to_string()]);
    }

    #[test]
    fn frontier_superseded_successor_does_not_shadow_active_parent() {
        let conn = setup();
        // a 仍活跃；它唯一的已完成后继 b 被 supersede 掉了（b2 还没跑完）。
        // 此时 a 必须重新成为 frontier，否则整条分支从 merge 集合里消失。
        for id in ["a", "b", "b2"] {
            task(&conn, id, "completed");
        }
        conn.execute("UPDATE tasks SET status = 'pending' WHERE id = 'b2'", [])
            .unwrap();
        dep(&conn, "b", "a");
        dep(&conn, "b2", "a");
        supersede(&conn, "b", "b2");

        let frontier: Vec<String> = get_frontier_completed_tasks(&conn, "m1")
            .unwrap()
            .into_iter()
            .map(|(t, _, _)| t)
            .collect();
        assert_eq!(frontier, vec!["a".to_string()]);
    }

    #[test]
    fn frontier_unchanged_for_legacy_data() {
        // AC-8：无任何 superseded 行时，结果与改造前逐行一致。
        let conn = setup();
        task(&conn, "a", "completed");
        task(&conn, "b", "completed");
        task(&conn, "c", "completed");
        dep(&conn, "b", "a");

        let frontier: Vec<String> = get_frontier_completed_tasks(&conn, "m1")
            .unwrap()
            .into_iter()
            .map(|(t, _, _)| t)
            .collect();
        assert_eq!(frontier, vec!["b".to_string(), "c".to_string()]);
    }

    // ---- ready ----

    #[test]
    fn ready_tasks_exclude_superseded() {
        let conn = setup();
        task(&conn, "t1", "ready");
        task(&conn, "t1b", "ready");
        supersede(&conn, "t1", "t1b");

        let ready: Vec<String> = get_ready_tasks_for_mission(&conn, "m1", 10)
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ready, vec!["t1b".to_string()]);
    }

    // ---- terminal 门槛 ----

    #[test]
    fn terminal_gate1_open_defect_blocks_completion() {
        let conn = setup();
        task(&conn, "a", "completed");
        assert_eq!(
            check_mission_terminal(&conn, "m1").unwrap(),
            Some("completed".into())
        );

        // 换一个 mission 重来，这次带未决 defect。
        let conn = setup();
        task(&conn, "a", "completed");
        insert_defect_report(&conn, &defect("a", "downstream_agent")).unwrap();

        // AC-2：所有任务已完成，但 defect 未决 → 不宣布终态、不触发 merge。
        assert_eq!(check_mission_terminal(&conn, "m1").unwrap(), None);
        let status: String = conn
            .query_row("SELECT status FROM missions WHERE id = 'm1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "running");

        // defect 决了之后才放行。
        assert!(reject_defect(&conn, "d1", "false positive").unwrap());
        assert_eq!(
            check_mission_terminal(&conn, "m1").unwrap(),
            Some("completed".into())
        );
    }

    #[test]
    fn terminal_gate2_superseded_tasks_leave_the_denominator() {
        let conn = setup();
        // a 被 a2 取代：a 仍是 completed，但只有 a2 该计入分母。
        // 若把 a 也计进去，`completed == total` 依然成立（都 completed）——
        // 真正的风险是 a 停在 cancelled：那时旧口径下 mission 会被误判 failed。
        task(&conn, "a", "cancelled");
        task(&conn, "a2", "completed");
        supersede(&conn, "a", "a2");

        assert_eq!(
            check_mission_terminal(&conn, "m1").unwrap(),
            Some("completed".into())
        );
    }

    #[test]
    fn terminal_default_options_keep_legacy_failed_semantics() {
        // 回归守卫：失败节点 + 永远无法被提升的 pending 下游，
        // 必须判 failed 而不是永挂。
        let conn = setup();
        task(&conn, "a", "failed");
        task(&conn, "b", "pending");
        dep(&conn, "b", "a");

        assert_eq!(
            check_mission_terminal(&conn, "m1").unwrap(),
            Some("failed".into())
        );
    }

    #[test]
    fn terminal_gate3_opens_auto_defect_for_failed_then_gives_up() {
        let conn = setup();
        task(&conn, "a", "failed");
        let opts = TerminalGateOptions {
            auto_rework_failed: true,
            max_total_rework_waves: 2,
        };

        // 第一次：自动开 defect，返回 None 等下 tick 展开。
        assert_eq!(
            check_mission_terminal_with(&conn, "m1", opts).unwrap(),
            None
        );
        assert_eq!(count_open_defects(&conn, "m1").unwrap(), 1);

        // 第二次：defect 还未决 → 门槛 1 挡住，且不会重复开（幂等）。
        assert_eq!(
            check_mission_terminal_with(&conn, "m1", opts).unwrap(),
            None
        );
        assert_eq!(count_open_defects(&conn, "m1").unwrap(), 1);

        // 预算耗尽后：不再开新 defect，直接判 failed —— 不无限循环、不永久挂起。
        let defects = list_open_defects(&conn, "m1").unwrap();
        reject_defect(&conn, &defects[0].id, "budget_exhausted").unwrap();
        increment_mission_rework_waves(&conn, "m1").unwrap();
        increment_mission_rework_waves(&conn, "m1").unwrap();
        assert!(is_rework_budget_exhausted(&conn, "m1", 2).unwrap());
        assert_eq!(
            check_mission_terminal_with(&conn, "m1", opts).unwrap(),
            Some("failed".into())
        );
    }

    #[test]
    fn terminal_gate3_is_off_by_default() {
        // 门槛 3 是策略变更，默认必须关闭，旧行为字节对等。
        let conn = setup();
        task(&conn, "a", "failed");
        assert_eq!(
            check_mission_terminal(&conn, "m1").unwrap(),
            Some("failed".into())
        );
        assert_eq!(count_open_defects(&conn, "m1").unwrap(), 0);
    }

    #[test]
    fn active_task_counts_ignore_superseded_rows() {
        let conn = setup();
        task(&conn, "a", "completed");
        task(&conn, "b", "running");
        task(&conn, "c", "failed");
        task(&conn, "d", "pending");
        task(&conn, "e", "ready");
        task(&conn, "old", "cancelled");
        supersede(&conn, "old", "a");

        let counts = count_active_tasks_by_status(&conn, "m1").unwrap();
        assert_eq!(
            counts,
            ActiveTaskCounts {
                total: 5,
                completed: 1,
                failed_or_cancelled: 1,
                running: 1,
                ready: 1,
                pending: 1,
            }
        );
    }

    // ---- defect CRUD ----

    #[test]
    fn defect_lifecycle_open_accept_and_reject() {
        let conn = setup();
        task(&conn, "a", "completed");
        task(&conn, "a2", "pending");
        insert_defect_report(&conn, &defect("a", "downstream_agent")).unwrap();

        let open = list_open_defects(&conn, "m1").unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].severity, "blocking");
        assert_eq!(open[0].status, "open");

        assert!(accept_defect(&conn, "d1", "a2").unwrap());
        let row = get_defect_report(&conn, "d1").unwrap().unwrap();
        assert_eq!(row.status, "accepted");
        assert_eq!(row.resolution_task_id.as_deref(), Some("a2"));
        assert!(row.resolved_at.is_some());
        assert_eq!(count_open_defects(&conn, "m1").unwrap(), 0);

        // 已决的 defect 不能被再次 accept/reject —— 状态转移单向。
        assert!(!accept_defect(&conn, "d1", "a2").unwrap());
        assert!(!reject_defect(&conn, "d1", "nope").unwrap());
        assert!(resolve_defect(&conn, "d1").unwrap());
        assert_eq!(
            get_defect_report(&conn, "d1").unwrap().unwrap().status,
            "resolved"
        );
    }

    #[test]
    fn duplicate_open_defect_matches_modulo_case_and_whitespace() {
        let conn = setup();
        task(&conn, "a", "completed");
        task(&conn, "b", "running");
        let mut d = defect("a", "downstream_agent");
        d.reporter_task_id = Some("b");
        insert_defect_report(&conn, &d).unwrap();

        let hit =
            find_duplicate_open_defect(&conn, "a", Some("b"), "  Factorial   BREAKS for   n < 2 ")
                .unwrap();
        assert_eq!(hit.map(|d| d.id).as_deref(), Some("d1"));

        // 换 reporter / 换措辞 / 已决 —— 都不算重复。
        assert!(
            find_duplicate_open_defect(&conn, "a", None, "factorial breaks for n < 2")
                .unwrap()
                .is_none()
        );
        assert!(
            find_duplicate_open_defect(&conn, "a", Some("b"), "something else")
                .unwrap()
                .is_none()
        );
        reject_defect(&conn, "d1", "dismissed").unwrap();
        assert!(
            find_duplicate_open_defect(&conn, "a", Some("b"), "factorial breaks for n < 2")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn defect_rows_cascade_with_mission_delete() {
        let conn = setup();
        task(&conn, "a", "completed");
        insert_defect_report(&conn, &defect("a", "human")).unwrap();
        insert_rework_wave(&conn, "w1", "m1", "d1", "a", &["a2".into()], &["a".into()]).unwrap();

        conn.execute("DELETE FROM missions WHERE id = 'm1'", [])
            .unwrap();
        let defects: i64 = conn
            .query_row("SELECT COUNT(*) FROM task_defect_reports", [], |r| r.get(0))
            .unwrap();
        let waves: i64 = conn
            .query_row("SELECT COUNT(*) FROM rework_waves", [], |r| r.get(0))
            .unwrap();
        assert_eq!((defects, waves), (0, 0));
    }

    // ---- 预算记账 ----

    #[test]
    fn rework_budget_accounting_and_summary() {
        let conn = setup();
        task(&conn, "a", "completed");
        task(&conn, "a2", "running");
        supersede(&conn, "a", "a2");
        conn.execute(
            "UPDATE tasks SET original_task_id = 'a', iteration = 2 WHERE id = 'a2'",
            [],
        )
        .unwrap();
        insert_defect_report(&conn, &defect("a", "evaluator")).unwrap();
        accept_defect(&conn, "d1", "a2").unwrap();
        insert_rework_wave(&conn, "w1", "m1", "d1", "a", &["a2".into()], &["a".into()]).unwrap();

        assert!(!is_rework_budget_exhausted(&conn, "m1", 5).unwrap());
        assert_eq!(increment_mission_rework_waves(&conn, "m1").unwrap(), 1);

        let summary = get_rework_summary(&conn, "m1").unwrap();
        assert_eq!(summary.waves_used, 1);
        assert_eq!(summary.open_defects, 0);
        assert_eq!(summary.total_defects, 1);
        assert_eq!(summary.superseded_tasks, 1);
        assert_eq!(summary.max_iteration, 2);
        assert!(summary.budget_exhausted_at.is_none());

        let waves = list_rework_waves(&conn, "m1").unwrap();
        assert_eq!(waves.len(), 1);
        assert_eq!(waves[0].cloned_task_ids, vec!["a2".to_string()]);
        assert_eq!(waves[0].superseded_task_ids, vec!["a".to_string()]);

        // 断路器：打了时间戳后即使 used < max 也算耗尽。
        mark_rework_budget_exhausted(&conn, "m1").unwrap();
        assert!(is_rework_budget_exhausted(&conn, "m1", 5).unwrap());
        let first = get_rework_summary(&conn, "m1").unwrap().budget_exhausted_at;
        mark_rework_budget_exhausted(&conn, "m1").unwrap();
        assert_eq!(
            get_rework_summary(&conn, "m1").unwrap().budget_exhausted_at,
            first,
            "exhausted_at 应只记第一次"
        );
    }

    // ---- 不变式 ----

    #[test]
    fn i1_superseded_by_is_write_once() {
        let conn = setup();
        task(&conn, "a", "completed");
        task(&conn, "a2", "pending");
        task(&conn, "a3", "pending");
        assert!(mark_task_superseded(&conn, "a", "a2").unwrap());
        // 改指与重复调用都必须失败，且不改动已有值。
        assert!(!mark_task_superseded(&conn, "a", "a3").unwrap());
        assert!(!mark_task_superseded(&conn, "a", "a2").unwrap());
        let meta = get_task_rework_meta(&conn, "a").unwrap().unwrap();
        assert_eq!(meta.superseded_by.as_deref(), Some("a2"));
        assert_eq!(meta.iteration, 1);
    }

    #[test]
    fn i2_cycle_detection() {
        let conn = setup();
        for id in ["a", "b", "c"] {
            task(&conn, id, "pending");
        }
        dep(&conn, "b", "a");
        dep(&conn, "c", "b");
        assert!(find_dependency_cycle(&conn, "m1").unwrap().is_none());
        assert!(assert_acyclic(&conn, "m1").is_ok());

        dep(&conn, "a", "c");
        let cycle = find_dependency_cycle(&conn, "m1").unwrap().unwrap();
        assert_eq!(cycle, vec!["a".to_string(), "b".into(), "c".into()]);
        let err = assert_acyclic(&conn, "m1").unwrap_err().to_string();
        assert!(err.contains("cycle detected"), "{err}");
    }

    #[test]
    fn i2_self_loop_is_a_cycle() {
        let conn = setup();
        task(&conn, "a", "pending");
        dep(&conn, "a", "a");
        assert!(find_dependency_cycle(&conn, "m1").unwrap().is_some());
    }

    #[test]
    fn i4_detects_active_task_depending_on_superseded_one() {
        let conn = setup();
        task(&conn, "a", "completed");
        task(&conn, "a2", "completed");
        task(&conn, "d", "pending");
        dep(&conn, "d", "a");
        supersede(&conn, "a", "a2");

        // d 还指着被废弃的 a，且 a 是 completed —— advance_dependencies 会立刻
        // 提升 d 去消费过期产物。展开算法必须 remap 这条边。
        assert_eq!(
            find_stale_dependency_edges(&conn, "m1").unwrap(),
            vec![("d".to_string(), "a".to_string())]
        );
        let err = assert_rework_invariants(&conn, "m1")
            .unwrap_err()
            .to_string();
        assert!(err.contains("I4 violated"), "{err}");

        // remap 之后干净。
        conn.execute(
            "UPDATE task_dependencies SET depends_on = 'a2' WHERE task_id = 'd' AND depends_on = 'a'",
            [],
        )
        .unwrap();
        assert!(find_stale_dependency_edges(&conn, "m1").unwrap().is_empty());
    }

    #[test]
    fn i3_detects_chain_without_exactly_one_active_node() {
        let conn = setup();
        task(&conn, "a", "completed");
        task(&conn, "a2", "pending");
        task(&conn, "a3", "pending");
        conn.execute(
            "UPDATE tasks SET original_task_id = 'a', iteration = 2 WHERE id IN ('a2', 'a3')",
            [],
        )
        .unwrap();
        supersede(&conn, "a", "a2");
        // a2 和 a3 同属链 'a' 却都活跃 → 违反 I3。
        assert_eq!(
            find_rework_chain_violations(&conn, "m1").unwrap(),
            vec![("a".to_string(), 2i64)]
        );

        supersede(&conn, "a3", "a2");
        assert!(find_rework_chain_violations(&conn, "m1")
            .unwrap()
            .is_empty());
        assert!(assert_rework_invariants(&conn, "m1").is_ok());
    }

    #[test]
    fn invariants_hold_on_legacy_untouched_mission() {
        let conn = setup();
        for id in ["a", "b", "c"] {
            task(&conn, id, "completed");
        }
        dep(&conn, "b", "a");
        dep(&conn, "c", "b");
        assert!(assert_rework_invariants(&conn, "m1").is_ok());
    }

    // ---- cascade 辅助 ----

    #[test]
    fn active_downstream_skips_superseded_children() {
        let conn = setup();
        task(&conn, "a", "completed");
        task(&conn, "b", "completed");
        task(&conn, "b2", "pending");
        task(&conn, "c", "pending");
        dep(&conn, "b", "a");
        dep(&conn, "b2", "a");
        dep(&conn, "c", "a");
        supersede(&conn, "b", "b2");

        assert_eq!(
            get_active_downstream_task_ids(&conn, "a").unwrap(),
            vec!["b2".to_string(), "c".to_string()]
        );
    }
}
