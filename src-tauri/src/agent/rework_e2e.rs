//! 返工闭环的端到端 harness：真 git 仓库 + 真 DB + 脚本化 agent。
//!
//! # 它替代的是什么
//!
//! 单元测试证明的是"每个零件单独拿出来是对的"。返工闭环的失败模式恰恰不在零件里，
//! 而在零件的**接缝**上：
//!
//! - `expand_rework_wave` 改完依赖边，但下游的 `ready` 状态是改边**之前**算出来的；
//! - 克隆节点复用了同一个 `local_name`，`record_publish` 会不会撞 `AlreadyPublished`；
//! - frontier 的两条 `superseded_by IS NULL` 少一条，旧链的 commit 就会混进 main；
//! - task-base 分支从哪个父分支派生，决定了返工节点拿到的 base 含不含修复。
//!
//! 这些都要求**真的建 worktree、真的落 commit、真的走一遍 merge**才看得见。所以这里
//! 不 mock git，也不 mock DB——唯一被替换掉的是 LLM：agent 的行为由一个纯函数脚本
//! 给出（[`Harness::script`]），"这一代写什么文件、发什么 artifact、投诉哪个上游"
//! 全部确定，测试才能断言。
//!
//! # 与生产路径的差异（只有一处，且是刻意的）
//!
//! 生产里 agent 是 `tokio::spawn` 出去异步跑的；这里拆成 [`Harness::tick`]（派发，
//! 任务停在 `running`）和 [`Harness::settle`]（跑完 in-flight 的 agent）两步。这不是
//! 简化——是为了让测试能停在"agent 正在跑"这一帧上断言，比如返工取消一个 `running`
//! 的下游。调度决策本身跑的是生产同一个 [`tick::run_mission_tick`]。

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use git2::{Repository, RepositoryInitOptions, Signature};
use rusqlite::{params, OptionalExtension};
use tempfile::TempDir;
use uuid::Uuid;

use crate::agent::artifacts::{self, PublishArtifactInput};
use crate::agent::rework::{self, AgentDefectRequest};
use crate::agent::tick::{self, TaskDispatcher, TickConfig, TickOutcome};
use crate::db::queries::{self, ReadyTask};
use crate::db::Database;
use crate::git::{MergeStrategy, WorktreeManager};

/// 脚本看到的"我是谁、我这是第几次跑"。
///
/// `chain` 是关键：返工克隆会换 UUID，脚本不可能预知新 id，但同一条返工链的
/// `original_task_id` 恒定。脚本按 `(chain, iteration)` 分支，正好对应"这个角色
/// 第 N 次尝试"。
pub struct RunContext {
    pub task_id: String,
    /// 返工链标识：原始节点是它自己的 id，克隆是 `original_task_id`。
    pub chain: String,
    pub iteration: i64,
    pub agent_id: String,
    pub worktree: PathBuf,
    /// 克隆节点带的返工理由（原始节点为 `None`）。
    pub rework_reason: Option<String>,
}

/// 一个上游投诉。`target_chain` 用链标识而不是 task id——脚本写的时候克隆还不存在。
pub struct PlannedDefect {
    pub target_chain: String,
    pub severity: String,
    pub description: String,
    pub evidence: String,
}

/// 脚本化 agent 这一次运行做了什么。
#[derive(Default)]
pub struct Behavior {
    files: Vec<(String, String)>,
    publishes: Vec<PublishArtifactInput>,
    defects: Vec<PlannedDefect>,
    failure: Option<String>,
}

impl Behavior {
    pub fn new() -> Self {
        Self::default()
    }

    /// 往 worktree 里写一个文件（相对路径）。
    pub fn write(mut self, path: &str, content: &str) -> Self {
        self.files.push((path.to_string(), content.to_string()));
        self
    }

    /// 发布 artifact。`file_paths` 必须是本次（或本代）真实写过的文件——
    /// `record_publish` 会校验存在且非空，和生产完全一致。
    pub fn publish(mut self, local_name: &str, artifact_type: &str, files: &[&str]) -> Self {
        self.publishes.push(PublishArtifactInput {
            local_name: local_name.to_string(),
            artifact_type: artifact_type.to_string(),
            summary: format!("{local_name} produced by scripted agent"),
            file_paths: files.iter().map(|s| s.to_string()).collect(),
        });
        self
    }

    /// 调 `report_upstream_defect`。走的是生产同一个
    /// [`rework::file_agent_defect_report`]，含祖先闭包校验与去重。
    pub fn report(mut self, target_chain: &str, description: &str, evidence: &str) -> Self {
        self.defects.push(PlannedDefect {
            target_chain: target_chain.to_string(),
            severity: "blocking".to_string(),
            description: description.to_string(),
            evidence: evidence.to_string(),
        });
        self
    }

    /// 这一代跑挂了。
    pub fn fail(mut self, reason: &str) -> Self {
        self.failure = Some(reason.to_string());
        self
    }
}

/// 已派发、尚未跑完的 agent。
struct InFlight {
    task_id: String,
    agent_id: String,
    worktree: PathBuf,
}

type Script = Box<dyn Fn(&RunContext) -> Behavior>;

pub struct Harness {
    pub db: Database,
    pub mission_id: String,
    pub cfg: TickConfig,
    /// 必须留着：drop 掉临时目录就没了。
    _tmp: TempDir,
    repo_path: PathBuf,
    script: Script,
    inflight: RefCell<Vec<InFlight>>,
    /// `record_publish` 的失败记录。AC-1 要断言它是空的——克隆节点复用同一个
    /// `local_name` 时**不该**撞 `AlreadyPublished`。
    publish_errors: RefCell<Vec<String>>,
}

impl Harness {
    /// 建一个只有一个 `main` 分支和一次初始 commit 的真仓库 + 跑完全部迁移的 DB。
    pub fn new(script: Script) -> Result<Self> {
        let tmp = TempDir::new()?;
        let repo_path = tmp.path().to_path_buf();

        let mut opts = RepositoryInitOptions::new();
        opts.initial_head("main");
        let repo = Repository::init_opts(&repo_path, &opts)?;
        std::fs::write(repo_path.join("README.md"), "seed\n")?;
        {
            let mut index = repo.index()?;
            index.add_path(Path::new("README.md"))?;
            index.write()?;
            let tree = repo.find_tree(index.write_tree()?)?;
            let sig = Signature::now("Harness", "harness@agentswarm.test")?;
            repo.commit(Some("HEAD"), &sig, &sig, "seed", &tree, &[])?;
        }
        drop(repo);

        let db = Database::open_in_memory()?;
        let mission_id = "m-e2e".to_string();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO missions (id, title, description, status, main_branch, merge_strategy)
                 VALUES (?1, 'e2e', 'rework loop e2e', 'running', 'main', 'theirs')",
                params![mission_id],
            )?;
            Ok(())
        })?;

        Ok(Self {
            db,
            mission_id,
            cfg: TickConfig::default(),
            _tmp: tmp,
            repo_path,
            script,
            inflight: RefCell::new(Vec::new()),
            publish_errors: RefCell::new(Vec::new()),
        })
    }

    fn wt(&self) -> WorktreeManager {
        WorktreeManager::with_main_branch(self.repo_path.clone(), "main")
    }

    // ---- 播种 ----

    pub fn add_task(&self, id: &str, title: &str) -> &Self {
        self.db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO tasks (id, mission_id, title, description, status)
                     VALUES (?1, ?2, ?3, ?3, 'pending')",
                    params![id, self.mission_id, title],
                )?;
                Ok(())
            })
            .unwrap();
        self
    }

    pub fn add_dep(&self, task_id: &str, depends_on: &str) -> &Self {
        self.db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO task_dependencies (task_id, depends_on) VALUES (?1, ?2)",
                    params![task_id, depends_on],
                )?;
                Ok(())
            })
            .unwrap();
        self
    }

    /// 无依赖的任务提升为 `ready`，与 `reset_mission` 的起步逻辑一致。
    pub fn start(&self) -> &Self {
        self.db
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE tasks SET status = 'ready'
                     WHERE mission_id = ?1 AND status = 'pending'
                       AND id NOT IN (SELECT task_id FROM task_dependencies)",
                    params![self.mission_id],
                )?;
                Ok(())
            })
            .unwrap();
        self
    }

    // ---- 驱动 ----

    /// 跑一个调度 tick（生产同一份 [`tick::run_mission_tick`]），并把
    /// `cancelled_running` 的副作用落地：被 supersede 的 agent 不再有机会收尾。
    pub fn tick(&self) -> TickOutcome {
        let out = tick::run_mission_tick(&self.db, &self.mission_id, self.cfg, self).unwrap();

        // 对应 `Scheduler::apply_tick_effects` 里的 registry.cancel：进程被杀掉的
        // agent 不会再走完成路径。不模拟这一步的话，被作废的旧节点还会把 completed
        // 写回去，测试就看不到真实行为了。
        if !out.cancelled_running.is_empty() {
            self.inflight
                .borrow_mut()
                .retain(|f| !out.cancelled_running.contains(&f.task_id));
            for task_id in &out.cancelled_running {
                self.db
                    .with_conn(|conn| {
                        conn.execute(
                            "UPDATE agents SET status = 'cancelled'
                             WHERE task_id = ?1 AND status IN ('idle', 'running')",
                            params![task_id],
                        )?;
                        Ok(())
                    })
                    .unwrap();
            }
        }
        out
    }

    /// 把当前 in-flight 的 agent 全部跑完，返回它们的 task id。
    pub fn settle(&self) -> Vec<String> {
        let runs: Vec<InFlight> = self.inflight.borrow_mut().drain(..).collect();
        let mut done = Vec::with_capacity(runs.len());
        for run in &runs {
            self.run_agent(run).unwrap();
            done.push(run.task_id.clone());
        }
        done
    }

    /// tick + settle，直到 mission 到终态或步数用尽。返回终态。
    ///
    /// 步数上限是死循环的保险丝：返工闭环最坏的失败模式就是"永远在展开"，
    /// 没有上限的话测试会挂而不是失败。
    pub fn run_to_terminal(&self, max_steps: usize) -> Option<String> {
        for _ in 0..max_steps {
            let out = self.tick();
            if let Some(status) = out.terminal.clone() {
                return Some(status);
            }
            self.settle();
        }
        None
    }

    /// 生产 `merge_completed_mission` 的同构版本：按 frontier 逐个 merge 进 main。
    /// 用的是同一个 [`WorktreeManager::merge_agent_branch_with_strategy`]。
    pub fn merge_frontier(&self) -> Vec<String> {
        let frontier = self
            .db
            .with_conn(|conn| queries::get_frontier_completed_tasks(conn, &self.mission_id))
            .unwrap();
        let wt = self.wt();
        let mut merged = Vec::new();
        for (task_id, agent_id, _) in &frontier {
            wt.merge_agent_branch_with_strategy(agent_id, MergeStrategy::Theirs)
                .unwrap_or_else(|e| panic!("merge of {task_id} (agent {agent_id}) failed: {e}"));
            merged.push(task_id.clone());
        }
        merged
    }

    // ---- 脚本化 agent 的一次运行 ----

    fn run_agent(&self, run: &InFlight) -> Result<()> {
        let ctx = self.context_for(run)?;
        let behavior = (self.script)(&ctx);

        for (rel, content) in &behavior.files {
            let full = run.worktree.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&full, content)?;
        }

        for input in &behavior.publishes {
            let outcome = self.db.with_conn(|conn| {
                Ok(artifacts::record_publish(
                    conn,
                    &run.worktree,
                    &self.mission_id,
                    &run.task_id,
                    input,
                    None,
                ))
            })?;
            if let Err(e) = outcome {
                self.publish_errors
                    .borrow_mut()
                    .push(format!("{}/{}: {e}", run.task_id, input.local_name));
            }
        }

        for defect in &behavior.defects {
            let target = self
                .active_task_of_chain(&defect.target_chain)
                .with_context(|| format!("no active task in chain `{}`", defect.target_chain))?;
            self.db.with_conn(|conn| {
                rework::file_agent_defect_report(
                    conn,
                    &run.agent_id,
                    &AgentDefectRequest {
                        target_task_id: &target,
                        severity: &defect.severity,
                        description: &defect.description,
                        evidence: &defect.evidence,
                        artifact_ref: None,
                    },
                )
            })?;
        }

        if let Some(reason) = &behavior.failure {
            self.db.with_conn(|conn| {
                queries::fail_task(conn, &run.task_id, "failed", Some(reason))?;
                conn.execute(
                    "UPDATE agents SET status = 'failed' WHERE id = ?1",
                    params![run.agent_id],
                )?;
                Ok(())
            })?;
            return Ok(());
        }

        // 以下顺序照抄 `Scheduler::dispatch_task` 的完成分支。
        self.db
            .with_conn(|conn| queries::complete_task(conn, &run.task_id))?;

        let wt = self.wt();
        let msg = format!("[Task] {}", run.task_id);
        if let Some(hash) = wt.commit_worktree(&run.agent_id, &msg)? {
            self.db
                .with_conn(|conn| queries::save_agent_head_commit(conn, &run.agent_id, &hash))?;
        }
        if let Ok(files) = wt.get_structured_diff(&run.agent_id) {
            let paths: Vec<String> = files.into_iter().map(|f| f.path).collect();
            self.db
                .with_conn(|conn| queries::save_task_modified_files(conn, &run.task_id, &paths))?;
        }
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE agents SET status = 'completed' WHERE id = ?1",
                params![run.agent_id],
            )?;
            Ok(())
        })?;
        self.db
            .with_conn(|conn| queries::advance_dependencies(conn, &run.task_id))?;

        Ok(())
    }

    fn context_for(&self, run: &InFlight) -> Result<RunContext> {
        let (chain, iteration, rework_reason) = self.db.with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COALESCE(original_task_id, id), iteration, rework_reason
                 FROM tasks WHERE id = ?1",
                params![run.task_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )?)
        })?;
        Ok(RunContext {
            task_id: run.task_id.clone(),
            chain,
            iteration,
            agent_id: run.agent_id.clone(),
            worktree: run.worktree.clone(),
            rework_reason,
        })
    }

    // ---- 查询辅助 ----

    /// 一条返工链上当前的权威节点。链不变式 I3 保证它至多一个。
    pub fn active_task_of_chain(&self, chain: &str) -> Option<String> {
        self.db
            .with_conn(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT id FROM tasks
                         WHERE mission_id = ?1 AND COALESCE(original_task_id, id) = ?2
                           AND superseded_by IS NULL",
                        params![self.mission_id, chain],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?)
            })
            .unwrap()
    }

    /// 一条链上的全部节点，按 `iteration` 升序。
    pub fn chain(&self, chain: &str) -> Vec<TaskRow> {
        self.db
            .with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, status, iteration, original_task_id, superseded_by, rework_reason
                     FROM tasks
                     WHERE mission_id = ?1 AND COALESCE(original_task_id, id) = ?2
                     ORDER BY iteration ASC",
                )?;
                let rows = stmt
                    .query_map(params![self.mission_id, chain], |row| {
                        Ok(TaskRow {
                            id: row.get(0)?,
                            status: row.get(1)?,
                            iteration: row.get(2)?,
                            original_task_id: row.get(3)?,
                            superseded_by: row.get(4)?,
                            rework_reason: row.get(5)?,
                        })
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .unwrap()
    }

    pub fn deps_of(&self, task_id: &str) -> Vec<String> {
        self.db
            .with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT depends_on FROM task_dependencies WHERE task_id = ?1 ORDER BY depends_on",
                )?;
                let rows = stmt
                    .query_map(params![task_id], |row| row.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .unwrap()
    }

    pub fn frontier(&self) -> Vec<String> {
        self.db
            .with_conn(|conn| queries::get_frontier_completed_tasks(conn, &self.mission_id))
            .unwrap()
            .into_iter()
            .map(|(t, _, _)| t)
            .collect()
    }

    pub fn open_defects(&self) -> Vec<queries::DefectReport> {
        self.db
            .with_conn(|conn| queries::list_open_defects(conn, &self.mission_id))
            .unwrap()
    }

    pub fn defect_status(&self, defect_id: &str) -> String {
        self.db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT status FROM task_defect_reports WHERE id = ?1",
                    params![defect_id],
                    |row| row.get::<_, String>(0),
                )?)
            })
            .unwrap()
    }

    pub fn waves_used(&self) -> i64 {
        self.db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT rework_waves_used FROM missions WHERE id = ?1",
                    params![self.mission_id],
                    |row| row.get::<_, i64>(0),
                )?)
            })
            .unwrap()
    }

    pub fn publish_errors(&self) -> Vec<String> {
        self.publish_errors.borrow().clone()
    }

    /// main 分支上全部 commit 的 message，新到旧。
    pub fn main_log(&self) -> Vec<String> {
        let repo = Repository::open(&self.repo_path).unwrap();
        let head = repo
            .find_branch("main", git2::BranchType::Local)
            .unwrap()
            .get()
            .peel_to_commit()
            .unwrap();
        let mut walk = repo.revwalk().unwrap();
        walk.push(head.id()).unwrap();
        walk.filter_map(|oid| {
            let commit = repo.find_commit(oid.ok()?).ok()?;
            Some(commit.message().unwrap_or_default().trim().to_string())
        })
        .collect()
    }

    /// main 工作区上某个文件的内容（不存在返回 None）。
    pub fn main_file(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.repo_path.join(rel)).ok()
    }
}

#[derive(Debug, Clone)]
pub struct TaskRow {
    pub id: String,
    pub status: String,
    pub iteration: i64,
    pub original_task_id: Option<String>,
    pub superseded_by: Option<String>,
    pub rework_reason: Option<String>,
}

impl TaskDispatcher for Harness {
    /// [`crate::agent::scheduler::Scheduler::dispatch_task`] 的同构实现：
    /// claim → 备 task-base → 建 worktree → 落 agent 行。到此为止——agent 本体
    /// 由 [`Harness::settle`] 驱动，对应生产里的 `tokio::spawn`。
    fn dispatch(&self, task: &ReadyTask) -> Result<()> {
        if !self
            .db
            .with_conn(|conn| queries::claim_task(conn, &task.id))?
        {
            return Ok(());
        }

        let agent_id = format!("ag-{}", Uuid::new_v4());
        let wt = self.wt();

        let parents = self
            .db
            .with_conn(|conn| queries::get_completed_parent_tasks_for(conn, &task.id))?;
        let base_branch = if parents.is_empty() {
            None
        } else {
            Some(
                wt.prepare_task_base(&task.id, &parents, MergeStrategy::Theirs)?
                    .base_branch,
            )
        };

        let worktree = match base_branch.as_deref() {
            Some(branch) => wt.create_worktree_from_branch(&agent_id, branch)?,
            None => wt.create_worktree(&agent_id)?,
        };

        self.db.with_conn(|conn| {
            queries::insert_agent_for_task(
                conn,
                &agent_id,
                &agent_id,
                &task.id,
                &worktree.to_string_lossy(),
            )?;
            conn.execute(
                "UPDATE agents SET status = 'running' WHERE id = ?1",
                params![agent_id],
            )?;
            Ok(())
        })?;

        self.inflight.borrow_mut().push(InFlight {
            task_id: task.id.clone(),
            agent_id,
            worktree,
        });
        Ok(())
    }
}

// ============================ AC-1 ============================

#[cfg(test)]
mod tests {
    use super::*;

    /// postmortem §6.3 的最小复刻。
    ///
    /// A(implementer) 写的 factorial 对 `n < 2` 返回错误结果；B(tester) 发现后，
    /// **不改测试绕开**，而是调 `report_upstream_defect`。真实案例里 agent 只能写下
    /// `// Factorial 1! and 0! are skipped — engine has range bug for n < 2` 然后
    /// 把用例删掉——那次 mission 最终 0 commits merged。
    const BUGGY: &str = "pub fn factorial(n: u32) -> u32 {\n    if n < 2 { return 0; }\n    (1..=n).product()\n}\n";
    const FIXED: &str = "pub fn factorial(n: u32) -> u32 {\n    if n < 2 { return 1; }\n    (1..=n).product()\n}\n";

    fn ac1_script(ctx: &RunContext) -> Behavior {
        match (ctx.chain.as_str(), ctx.iteration) {
            // A 第一代：埋 n<2 的边界 bug。
            ("A", 1) => Behavior::new()
                .write("src/engine.rs", BUGGY)
                .publish("engine", "code_module", &["src/engine.rs"]),

            // A 第二代：拿着返工理由修好，**复用同一个 local_name 重新发布**。
            ("A", _) => {
                let reason = ctx
                    .rework_reason
                    .as_deref()
                    .expect("克隆节点必须带 rework_reason");
                assert!(
                    reason.contains("factorial"),
                    "返工理由要能让新一代知道修什么：{reason}"
                );
                Behavior::new()
                    .write("src/engine.rs", FIXED)
                    .publish("engine", "code_module", &["src/engine.rs"])
            }

            // B 第一代：读到上游产物是坏的 → 投诉，然后照常跑完。
            ("B", 1) => {
                let src = std::fs::read_to_string(ctx.worktree.join("src/engine.rs"))
                    .expect("task-base 必须把 A 的产出带过来");
                assert!(src.contains("return 0"), "第一代读到的应该是带 bug 的版本");
                Behavior::new()
                    .write("tests/engine_test.rs", "assert_eq!(factorial(1), 1);\n")
                    .report(
                        "A",
                        "factorial(0) and factorial(1) return 0, expected 1",
                        "src/engine.rs:2 `if n < 2 { return 0; }`",
                    )
            }

            // B 第二代：base 里必须已经是修好的版本，否则整条链白跑。
            ("B", _) => {
                let src = std::fs::read_to_string(ctx.worktree.join("src/engine.rs"))
                    .expect("克隆的 task-base 必须从 A#2 派生");
                assert!(
                    src.contains("return 1"),
                    "返工后的下游拿到的 base 必须含修复，实际读到：{src}"
                );
                Behavior::new().write("tests/engine_test.rs", "assert_eq!(factorial(0), 1);\n")
            }

            other => panic!("脚本没有覆盖 {other:?}"),
        }
    }

    fn ac1_harness() -> Harness {
        let h = Harness::new(Box::new(ac1_script)).unwrap();
        h.add_task("A", "Implement factorial engine");
        h.add_task("B", "Write tests for the engine");
        h.add_dep("B", "A");
        h.start();
        h
    }

    #[test]
    fn downstream_defect_reworks_the_upstream_and_delivers_the_fixed_chain() {
        let h = ac1_harness();

        // --- tick 1: 派 A，跑完 ---
        h.tick();
        assert_eq!(h.settle(), vec!["A".to_string()]);

        // --- tick 2: 派 B，B 跑完时投诉 A ---
        h.tick();
        assert_eq!(h.settle(), vec!["B".to_string()]);
        let open = h.open_defects();
        assert_eq!(open.len(), 1, "B 的投诉必须落成一条 open defect");
        let defect_id = open[0].id.clone();
        assert_eq!(open[0].source, "downstream_agent");
        assert_eq!(open[0].target_task_id, "A");

        // --- tick 3: 展开返工波，且本 tick 不派发任何东西 ---
        let out = h.tick();
        assert!(out.expanded(), "open defect 必须在下一个 tick 被消费");
        assert!(out.dispatched.is_empty(), "展开的 tick 不该同时派发");
        assert!(out.terminal.is_none(), "改完结构就收工");
        assert!(h.settle().is_empty());

        // ---- DAG 断言 ----
        let chain_a = h.chain("A");
        let chain_b = h.chain("B");
        assert_eq!(chain_a.len(), 2, "A 被克隆一次");
        assert_eq!(chain_b.len(), 2, "B 跑过，必须跟着级联克隆");

        let (a1, a2) = (&chain_a[0], &chain_a[1]);
        let (b1, b2) = (&chain_b[0], &chain_b[1]);

        // 旧节点：status 原样保留（它确实跑完了），只多一个 superseded_by。
        assert_eq!(a1.status, "completed");
        assert_eq!(b1.status, "completed");
        assert_eq!(a1.superseded_by.as_deref(), Some(a2.id.as_str()));
        assert_eq!(b1.superseded_by.as_deref(), Some(b2.id.as_str()));

        // 新节点：iteration+1、挂在同一条链上、带返工理由。
        assert_eq!(a2.iteration, 2);
        assert_eq!(b2.iteration, 2);
        assert_eq!(a2.original_task_id.as_deref(), Some("A"));
        assert_eq!(b2.original_task_id.as_deref(), Some("B"));
        assert!(a2.superseded_by.is_none());
        assert!(a2
            .rework_reason
            .as_deref()
            .unwrap_or_default()
            .contains("factorial"));

        // 边：B#2 指向 A#2，且**不再**指向被作废的 A。
        assert_eq!(h.deps_of(&b2.id), vec![a2.id.clone()]);
        assert!(!h.deps_of(&b2.id).contains(&"A".to_string()));

        // 就绪：A#2 的上游全完成 → ready；B#2 等 A#2 → pending。
        assert_eq!(a2.status, "ready");
        assert_eq!(b2.status, "pending");

        assert_eq!(h.defect_status(&defect_id), "accepted");
        assert_eq!(h.waves_used(), 1);
        h.db.with_conn(|conn| queries::assert_rework_invariants(conn, &h.mission_id))
            .expect("展开后 DAG 必须仍满足 I1-I5");

        // --- tick 4/5: 新链跑完 ---
        h.tick();
        assert_eq!(h.settle(), vec![a2.id.clone()]);
        h.tick();
        assert_eq!(h.settle(), vec![b2.id.clone()]);

        // 克隆复用了同一个 local_name——artifact_id 含 task_id，所以不该撞
        // AlreadyPublished。这是 cascade-clone 模型"不用改 artifacts.rs"的验证点。
        assert!(
            h.publish_errors().is_empty(),
            "克隆节点重新发布同名 artifact 不该报错：{:?}",
            h.publish_errors()
        );

        // --- 终态 + frontier ---
        let out = h.tick();
        assert_eq!(out.terminal.as_deref(), Some("completed"));
        assert_eq!(
            h.frontier(),
            vec![b2.id.clone()],
            "frontier 只能是新链链尾；旧链整条被 supersede"
        );

        // --- 真 merge ---
        h.merge_frontier();
        assert_eq!(
            h.main_file("src/engine.rs").as_deref(),
            Some(FIXED),
            "main 上必须是修好的版本，不是 A 第一代的 bug 版本"
        );
        assert!(h.main_file("tests/engine_test.rs").is_some());

        // 内容对了还不够——旧链的 commit 本身也不能混进 main 的历史。
        // 一旦 frontier 的两条 `superseded_by IS NULL` 少写一条，这里就会看到
        // `[Task] A`：内容被 theirs 覆盖看不出来，历史里却留着作废那一版。
        let log = h.main_log();
        assert!(
            log.iter().any(|m| m == &format!("[Task] {}", a2.id)),
            "A#2 的 commit 必须进 main：{log:?}"
        );
        assert!(
            log.iter().any(|m| m == &format!("[Task] {}", b2.id)),
            "B#2 的 commit 必须进 main：{log:?}"
        );
        assert!(
            !log.iter().any(|m| m == "[Task] A" || m == "[Task] B"),
            "被 supersede 的旧链 commit 不该出现在 main 的历史里：{log:?}"
        );
    }

    #[test]
    fn a_defect_filed_while_a_task_is_still_running_stops_the_mission_from_finishing() {
        // AC-2 的端到端形态：B 完成的同一刻插入 defect，terminal 必须返回 None，
        // 否则 merge 会在返工发生之前就把旧链推进 main——那正是 postmortem 里
        // "0 commits merged" 的镜像失败（合了不该合的）。
        let h = ac1_harness();
        h.tick();
        h.settle(); // A
        h.tick();
        h.settle(); // B，同时开 defect

        assert_eq!(h.open_defects().len(), 1);
        let out = h.tick();
        assert!(
            out.terminal.is_none(),
            "还有未决 defect 时绝不能宣布终态，实际：{:?}",
            out.terminal
        );
    }

    #[test]
    fn the_rework_budget_stops_an_endless_complaint_loop() {
        // AC-3：B 每一代都投诉 A。没有断路器就是无限展开——测试会挂而不是失败，
        // 所以 run_to_terminal 带步数上限。
        fn always_complains(ctx: &RunContext) -> Behavior {
            match ctx.chain.as_str() {
                "A" => Behavior::new()
                    .write("src/engine.rs", BUGGY)
                    .publish("engine", "code_module", &["src/engine.rs"]),
                _ => Behavior::new()
                    .write("tests/t.rs", "// still broken\n")
                    .report("A", "factorial still wrong", "src/engine.rs:2"),
            }
        }

        let mut h = Harness::new(Box::new(always_complains)).unwrap();
        h.cfg.max_total_rework_waves = 2;
        h.cfg.max_iterations_per_task = 99; // 只测总预算这一道闸
        h.add_task("A", "Implement");
        h.add_task("B", "Test");
        h.add_dep("B", "A");
        h.start();

        let terminal = h.run_to_terminal(40);
        assert_eq!(
            terminal.as_deref(),
            Some("completed"),
            "预算耗尽后必须落到终态，既不能无限循环也不能永久挂起"
        );
        assert_eq!(h.waves_used(), 2, "展开次数被总预算卡住");
        assert!(
            h.open_defects().is_empty(),
            "预算耗尽后剩余 defect 必须被否决，否则终态门槛 1 永不放行"
        );
    }

    #[test]
    fn a_failed_task_is_reworked_once_and_the_second_attempt_delivers() {
        // 第四条触发通道：没有任何 agent 上报，是终态门槛 3 自己给 failed 节点
        // 开的 defect。老行为是"有 failed 就直接宣布 mission failed"——一次瞬时
        // 失败（编译环境没就绪、命令超时）就断送整个 mission。
        fn flaky_then_ok(ctx: &RunContext) -> Behavior {
            // 顺带证明脚本能拿到自己的身份：agent 写的东西通常带执行痕迹。
            let stamp = format!("{} / {}\n", ctx.task_id, ctx.agent_id);
            match ctx.iteration {
                1 => Behavior::new().write("build.log", &stamp).fail("toolchain not ready"),
                _ => Behavior::new()
                    .write("build.log", &stamp)
                    .write("src/engine.rs", FIXED)
                    .publish("engine", "code_module", &["src/engine.rs"]),
            }
        }

        let h = Harness::new(Box::new(flaky_then_ok)).unwrap();
        h.add_task("A", "Implement");
        h.start();

        assert_eq!(h.run_to_terminal(20).as_deref(), Some("completed"));

        let chain = h.chain("A");
        assert_eq!(chain.len(), 2, "failed 节点应被自动返工一次");
        assert_eq!(chain[0].status, "failed", "旧节点的失败事实原样留存");
        assert_eq!(chain[1].status, "completed");
        assert_eq!(h.waves_used(), 1);

        h.merge_frontier();
        assert_eq!(h.main_file("src/engine.rs").as_deref(), Some(FIXED));
    }
}
