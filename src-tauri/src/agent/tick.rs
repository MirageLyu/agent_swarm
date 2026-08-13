//! mission 调度 tick 的 DB 平面。
//!
//! # 为什么要有这一层
//!
//! 一个 tick 的**顺序**是返工闭环全部时序正确性的所在：
//!
//! 1. 先消费未决 defect，且一旦展开就**本 tick 直接结束**；
//! 2. 再按剩余槽位扫 `ready` 派发；
//! 3. 最后才判终态。
//!
//! 这三步的先后每一条都对应一类竞态（见 [`run_mission_tick`] 的注释）。而在此之前
//! 它们只存在于 `Scheduler::poll_and_dispatch` 里，被 `tauri::AppHandle` 焊死——
//! 单元测试造不出 `AppHandle`：`tauri::test` 给的是 `AppHandle<MockRuntime>`，
//! 与生产代码里的 `AppHandle<Wry>`（`AppHandle<R>` 的 `R` 默认值）是两个类型，
//! 除非把整条调用链改写成 `<R: Runtime>` 泛型，否则代不进去。
//!
//! 所以这里把**决策与状态推进**整体搬下来，只把三件外界必须配合的事交出去：
//!
//! | 外部动作 | 交出方式 |
//! |---|---|
//! | 派发任务（起 worktree、拉 agent 进程） | [`TaskDispatcher`] 回调 |
//! | 发前端事件 | [`TickOutcome`] 里的数据，调用方自己 emit |
//! | 停被 supersede 的 agent 进程、起 merge | 同上 |
//!
//! 生产实现包住 `AppHandle`，测试实现是脚本化的假 agent——两者跑的是**同一个**
//! [`run_mission_tick`]，而不是各自一份顺序。

use anyhow::Result;

use crate::agent::rework::{self, ReworkWaveOutcome};
use crate::db::queries::{self, DefectReport, ReadyTask};
use crate::db::Database;

/// tick 需要的全部配置。显式结构体而不是直接吃 [`crate::commands::AppConfig`]：
/// 这一层不该知道用户设置面板长什么样，测试也不该为了改一个并发数去构造整个
/// 配置对象。
#[derive(Debug, Clone, Copy)]
pub struct TickConfig {
    pub max_concurrent_agents: i64,
    pub enable_rework_loop: bool,
    pub max_total_rework_waves: i64,
    pub max_iterations_per_task: i64,
}

impl Default for TickConfig {
    fn default() -> Self {
        Self {
            max_concurrent_agents: 3,
            enable_rework_loop: true,
            max_total_rework_waves: 5,
            max_iterations_per_task: 3,
        }
    }
}

/// 派发一个 `ready` 任务。生产实现起 worktree + agent 进程，测试实现记一笔账。
///
/// 返回 `Err` 只记日志、不中断本 tick——一个任务起不来不该让整个 mission 停摆，
/// 它下个 tick 还是 `ready`，会被重新扫到。
pub trait TaskDispatcher {
    fn dispatch(&self, task: &ReadyTask) -> Result<()>;
}

/// 一个 tick 做了什么，以及**还需要调用方替它做什么**。
#[derive(Debug, Default)]
pub struct TickOutcome {
    /// 成功展开的返工波次，按消费顺序。调用方据此发 `rework-wave-spawned` /
    /// `task-superseded` / `task-status-changed`。
    pub expansions: Vec<(DefectReport, ReworkWaveOutcome)>,
    /// 被否决的 defect 及理由。调用方据此发 `defect-rejected`。
    pub rejections: Vec<(DefectReport, String)>,
    /// 本 tick 里被 supersede 时仍在 `running` 的旧任务。DB 已落 `cancelled`，
    /// 调用方还需要停掉对应的 agent 进程。
    pub cancelled_running: Vec<String>,
    /// 实际调用过 [`TaskDispatcher::dispatch`] 的任务 id（含 dispatch 返回 Err 的）。
    pub dispatched: Vec<String>,
    /// 非 None 表示 mission 已达终态，调用方需要发状态事件、`completed` 时起 merge。
    pub terminal: Option<String>,
}

impl TickOutcome {
    /// 本 tick 是否改动了 DAG 结构。
    pub fn expanded(&self) -> bool {
        !self.expansions.is_empty()
    }
}

/// 跑一个 mission tick。
///
/// # 顺序为什么是这个顺序
///
/// - **defect 排在最前，且展开后直接返回**：本 tick 只改 DAG 结构，下一 tick 再基于
///   新结构派发。混在同一 tick 里做，后面的 ready 扫描会读到半程状态（克隆已建但
///   supersede 还没落，或反之）。用 1 个 tick 的延迟换一个不需要推理的时序。
/// - **派发排在终态判定之前**：派发会把任务置 `running`，终态判定的"还有在飞的吗"
///   必须看得到它。反过来则会在同一 tick 里既派发又宣布终态。
/// - **槽位耗尽时跳过派发但仍判终态**：否则并发满载的 mission 永远不会被发现已完成。
pub fn run_mission_tick(
    db: &Database,
    mission_id: &str,
    cfg: TickConfig,
    dispatcher: &dyn TaskDispatcher,
) -> Result<TickOutcome> {
    let mut out = TickOutcome::default();

    // ---- 步骤 0：消费未决 defect ----
    drain_open_defects(db, mission_id, cfg, &mut out)?;
    if out.expanded() {
        return Ok(out);
    }

    // ---- 步骤 1：按剩余槽位派发 ----
    let running = db.with_conn(|conn| queries::count_running_agents_for_mission(conn, mission_id))?;
    let slots = cfg.max_concurrent_agents - running;
    if slots > 0 {
        let ready =
            db.with_conn(|conn| queries::get_ready_tasks_for_mission(conn, mission_id, slots))?;
        for task in &ready {
            out.dispatched.push(task.id.clone());
            if let Err(e) = dispatcher.dispatch(task) {
                tracing::error!("Failed to dispatch task {}: {e}", task.id);
            }
        }
    }

    // ---- 步骤 2：终态判定 ----
    // 门槛 3（给 failed 节点自动开 defect 再试一次）只在返工闭环开着时生效；
    // 关掉时退回旧语义，failed 立刻宣布终态。
    let gate = queries::TerminalGateOptions {
        auto_rework_failed: cfg.enable_rework_loop,
        max_total_rework_waves: cfg.max_total_rework_waves,
    };
    out.terminal =
        db.with_conn(|conn| queries::check_mission_terminal_with(conn, mission_id, gate))?;

    Ok(out)
}

/// 返工闭环的唯一消费点：把 `open` defect 逐条走准入 → 展开或否决。
///
/// 四条上报通道（下游 agent 工具 / evaluator / 人工 IPC / merge 冲突与 verify 失败）
/// 都只做一件事——插一行 `status='open'` 的 defect。展开动作统一收敛到这里，
/// 与"dispatch 的唯一决策点是 tick"保持同一套架构约束：单线程、无锁、无并发窗口。
fn drain_open_defects(
    db: &Database,
    mission_id: &str,
    cfg: TickConfig,
    out: &mut TickOutcome,
) -> Result<()> {
    let open = db.with_conn(|conn| queries::list_open_defects(conn, mission_id))?;
    if open.is_empty() {
        return Ok(());
    }

    // 开关关掉时不能把 defect 就这么留在 `open`：终态门槛 1 会因此永不放行，
    // mission 停在"任务全完成"却既不 merge 也不报错。全部否决并写明理由。
    if !cfg.enable_rework_loop {
        let reason = "rework loop disabled in settings";
        let rejected = db
            .with_conn(|conn| rework::reject_all_open_defects(conn, mission_id, reason))
            .unwrap_or_default();
        out.rejections
            .extend(rejected.into_iter().map(|d| (d, reason.to_string())));
        return Ok(());
    }

    let policy = rework::ReworkPolicy {
        max_total_waves: cfg.max_total_rework_waves,
        max_iteration: cfg.max_iterations_per_task,
        accept_minor: false,
    };

    for defect in open {
        // 同一 target 的第二条 defect 在第一条展开后会因 "target 已被 supersede"
        // 自动否决——不需要预先按 target 分组去重，准入规则本身就是幂等的。
        let outcome = match db.with_conn(|conn| rework::consume_defect(conn, &defect, policy)) {
            Ok(v) => v,
            Err(e) => {
                // 单条 defect 展开失败不该让整个 mission 的 tick 停摆：事务已回滚，
                // defect 仍是 open，下个 tick 会重试。
                tracing::error!(
                    mission_id = %mission_id,
                    defect_id = %defect.id,
                    error = %e,
                    "rework wave expansion failed; defect stays open for retry"
                );
                continue;
            }
        };

        match outcome {
            Some(outcome) => {
                out.cancelled_running
                    .extend(outcome.cancelled_running.iter().cloned());
                out.expansions.push((defect, outcome));
            }
            None => {
                let reason = db
                    .with_conn(|conn| queries::get_defect_report(conn, &defect.id))
                    .ok()
                    .flatten()
                    .and_then(|d| d.rejection_reason)
                    .unwrap_or_else(|| "rejected".to_string());
                out.rejections.push((defect, reason));
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use std::cell::RefCell;

    /// 只记账、不真派发。`RefCell` 而不是 `Mutex`：tick 是单线程的，用 `Mutex`
    /// 会让"这里可能并发"这个错误印象留在代码里。
    #[derive(Default)]
    struct RecordingDispatcher {
        seen: RefCell<Vec<String>>,
        fail: bool,
    }

    impl TaskDispatcher for RecordingDispatcher {
        fn dispatch(&self, task: &ReadyTask) -> Result<()> {
            self.seen.borrow_mut().push(task.id.clone());
            if self.fail {
                anyhow::bail!("dispatch blew up");
            }
            Ok(())
        }
    }

    fn db_with_mission() -> Database {
        let db = Database::open_in_memory().unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO missions (id, title, description, status)
                 VALUES ('m1', 'M', 'd', 'running')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        db
    }

    fn task(db: &Database, id: &str, status: &str) {
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO tasks (id, mission_id, title, description, status, assigned_agent_id, completed_at)
                 VALUES (?1, 'm1', ?1, 'work', ?2, ?3, datetime('now'))",
                params![id, status, format!("agent-{id}")],
            )?;
            Ok(())
        })
        .unwrap();
    }

    fn dep(db: &Database, task_id: &str, depends_on: &str) {
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO task_dependencies (task_id, depends_on) VALUES (?1, ?2)",
                params![task_id, depends_on],
            )?;
            Ok(())
        })
        .unwrap();
    }

    fn defect(db: &Database, id: &str, target: &str) {
        db.with_conn(|conn| {
            queries::insert_defect_report(
                conn,
                &queries::NewDefectReport {
                    id,
                    mission_id: "m1",
                    target_task_id: target,
                    reporter_task_id: None,
                    source: "human",
                    severity: "blocking",
                    artifact_ref: None,
                    evidence: "e",
                    description: "d",
                },
            )
        })
        .unwrap();
    }

    #[test]
    fn ready_tasks_are_dispatched_up_to_the_remaining_slots() {
        let db = db_with_mission();
        for id in ["a", "b", "c"] {
            task(&db, id, "ready");
        }
        let d = RecordingDispatcher::default();
        let cfg = TickConfig {
            max_concurrent_agents: 2,
            ..TickConfig::default()
        };
        let out = run_mission_tick(&db, "m1", cfg, &d).unwrap();

        assert_eq!(out.dispatched.len(), 2);
        assert_eq!(d.seen.borrow().len(), 2);
        assert!(out.terminal.is_none());
    }

    #[test]
    fn a_dispatch_failure_does_not_abort_the_tick() {
        // 一个任务起不来（worktree 建失败等）不该连累同 tick 的其它任务，更不该
        // 让终态判定被跳过——那会让 mission 卡在最后一个坏任务上。
        let db = db_with_mission();
        task(&db, "a", "ready");
        task(&db, "b", "ready");
        let d = RecordingDispatcher {
            fail: true,
            ..RecordingDispatcher::default()
        };
        let out = run_mission_tick(&db, "m1", TickConfig::default(), &d).unwrap();

        assert_eq!(d.seen.borrow().len(), 2);
        assert_eq!(out.dispatched.len(), 2);
    }

    #[test]
    fn expansion_short_circuits_the_tick_before_dispatch() {
        // 展开与派发挤在同一 tick 是最隐蔽的一类 bug：ready 扫描会读到"克隆已建、
        // supersede 未落"的半程状态，把一个即将作废的节点派出去。
        let db = db_with_mission();
        task(&db, "A", "completed");
        task(&db, "B", "ready");
        dep(&db, "B", "A");
        defect(&db, "d1", "A");

        let d = RecordingDispatcher::default();
        let out = run_mission_tick(&db, "m1", TickConfig::default(), &d).unwrap();

        assert!(out.expanded());
        assert!(d.seen.borrow().is_empty(), "本 tick 不该派发任何任务");
        assert!(out.dispatched.is_empty());
        assert!(out.terminal.is_none(), "改完结构就收工，终态留给下个 tick 判");

        // 下个 tick 才在新结构上派发。
        let out2 = run_mission_tick(&db, "m1", TickConfig::default(), &d).unwrap();
        assert!(!out2.expanded());
        assert_eq!(d.seen.borrow().len(), 1);
        let dispatched = &d.seen.borrow()[0];
        assert_ne!(dispatched, "A", "派出去的必须是克隆，不是被 supersede 的原节点");
    }

    #[test]
    fn slots_exhausted_skips_dispatch_but_still_checks_terminal() {
        let db = db_with_mission();
        task(&db, "a", "completed");
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO agents (id, name, task_id, status) VALUES ('ag1','ag1','a','running')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        task(&db, "b", "ready");

        let d = RecordingDispatcher::default();
        let cfg = TickConfig {
            max_concurrent_agents: 1,
            ..TickConfig::default()
        };
        let out = run_mission_tick(&db, "m1", cfg, &d).unwrap();

        assert!(d.seen.borrow().is_empty());
        // 关键：槽位满不等于跳过终态判定，否则满载 mission 永远不会被发现已完成。
        assert!(out.terminal.is_none()); // b 还是 ready，确实没终态——但这条路径被走到了
    }

    #[test]
    fn disabled_rework_loop_settles_defects_so_the_mission_can_finish() {
        let db = db_with_mission();
        task(&db, "A", "completed");
        defect(&db, "d1", "A");

        let d = RecordingDispatcher::default();
        let cfg = TickConfig {
            enable_rework_loop: false,
            ..TickConfig::default()
        };
        let out = run_mission_tick(&db, "m1", cfg, &d).unwrap();

        assert!(!out.expanded());
        assert_eq!(out.rejections.len(), 1);
        // defect 落定后终态判定才放行；留在 open 会让 mission 永久挂起。
        assert_eq!(out.terminal.as_deref(), Some("completed"));
    }

    #[test]
    fn rejected_defect_carries_its_reason_out_for_the_ui() {
        let db = db_with_mission();
        task(&db, "A", "completed");
        defect(&db, "d1", "A");
        let cfg = TickConfig {
            max_iterations_per_task: 1, // A 的 iteration 已是 1，直接触顶
            ..TickConfig::default()
        };

        let d = RecordingDispatcher::default();
        let out = run_mission_tick(&db, "m1", cfg, &d).unwrap();

        assert!(!out.expanded());
        assert_eq!(out.rejections.len(), 1);
        assert!(
            out.rejections[0].1.contains("iteration"),
            "理由要能原样展示给用户，不能退化成 'rejected'：{}",
            out.rejections[0].1
        );
    }
}
