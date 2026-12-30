use anyhow::Result;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{Emitter, Manager};
use tokio::time::{interval, Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent::conflict_resolver::LlmProviderResolver;
use crate::agent::delivery::generate_and_persist_degraded_delivery;
use crate::agent::engine::AgentRunOptions;
use crate::agent::guardrail::{parse_guardrails, Guardrail};
use crate::agent::tick;
use crate::agent::{rework, AgentEngine, AgentRegistry, AgentStatus, EvaluatorAgent};
use crate::commands::{build_provider, ConfigManager};
use crate::db::queries;
use crate::db::Database;
use crate::git::llm_merge::{collect_conflict_blobs, ConflictBlob, LlmConflictResolver};
use crate::git::{MergeLayer, MergeStrategy, WorktreeManager};

const POLL_INTERVAL_MS: u64 = 1000;

// ---- Event payloads ----

#[derive(Debug, Clone, serde::Serialize)]
pub struct AgentStartedPayload {
    pub agent_id: String,
    pub task_id: String,
    pub worktree_path: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TaskStatusChangedPayload {
    pub task_id: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MissionStatusChangedPayload {
    pub mission_id: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MissionMergeProgressPayload {
    pub mission_id: String,
    pub branch: String,
    pub status: String, // "merged" | "conflict" | "skipped"
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MissionMergeCompletedPayload {
    pub mission_id: String,
    pub total_merged: u32,
    pub errors: Vec<String>,
    pub auto_resolved: Vec<String>,
    /// FM-15 FR-08.2 (3): LLM 解决的文件清单
    pub llm_resolved: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskBasePreparedPayload {
    pub mission_id: String,
    pub task_id: String,
    pub base_branch: String,
    pub parent_count: u32,
    pub conflict_count: u32,
    /// 整体最高层："auto" | "heuristic_theirs" | "llm_failed_fallback"
    pub layer_summary: String,
}

/// 一波返工展开后广播给前端：DAG 结构变了，需要整体重取而非增量打补丁。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReworkWaveSpawnedPayload {
    pub mission_id: String,
    pub wave_id: String,
    pub defect_id: String,
    /// 新链头 = 缺陷节点的克隆，前端用它做视图定位。
    pub root_clone_id: String,
    pub cloned_task_ids: Vec<String>,
    pub superseded_task_ids: Vec<String>,
    pub waves_used: i64,
    pub max_waves: i64,
}

/// defect 被准入规则否决。单独发事件而非并入上面那条：拒绝**不**改变 DAG，
/// 前端只需要在 defect 面板上标一行，不该触发整图重取。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefectRejectedPayload {
    pub mission_id: String,
    pub defect_id: String,
    pub target_task_id: String,
    pub reason: String,
}

// ---- Scheduler ----

pub struct Scheduler {
    missions: Mutex<HashMap<String, CancellationToken>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TerminalMissionAction {
    spawn_merge: bool,
}

impl Scheduler {
    pub fn new() -> Self {
        Self {
            missions: Mutex::new(HashMap::new()),
        }
    }

    pub fn start_mission(
        &self,
        mission_id: &str,
        repo_path: PathBuf,
        app: tauri::AppHandle,
    ) -> Result<()> {
        let mut missions = self.missions.lock().unwrap();
        if missions.contains_key(mission_id) {
            anyhow::bail!("Mission {} is already being scheduled", mission_id);
        }
        let cancel = CancellationToken::new();
        missions.insert(mission_id.to_string(), cancel.clone());
        drop(missions);

        // FM-15 Phase 2 (FR-12): 启动时探测主分支并缓存到 mission 行；
        // 探测失败不阻塞启动（落到 fallback "main"，merge 阶段会再尝试），
        // 但记一条 warn 让用户在日志里能看到。
        if let Err(e) = Self::ensure_mission_main_branch(mission_id, &repo_path, &app) {
            tracing::warn!(
                "Scheduler: failed to detect main branch for mission {mission_id}: {e}; falling back to 'main'"
            );
        }

        // 探查缓存（迁移 045）：把"该敲哪条命令构建/测试"这个全 mission 共享的
        // 事实一次性写进缓存，而不是让每个 agent 各自试一遍。纯文件存在性判断，
        // 不执行任何命令，不会拖慢启动。
        {
            let config = app
                .state::<crate::commands::ConfigManager>()
                .get_config_snapshot();
            if config.enable_exploration_cache {
                let db = app.state::<Database>();
                crate::agent::exploration_cache::seed_env_facts(
                    db.inner(),
                    mission_id,
                    &repo_path,
                );
            }
        }

        let mid = mission_id.to_string();
        tokio::spawn(async move {
            Self::mission_loop(mid, repo_path, app, cancel).await;
        });

        Ok(())
    }

    /// FM-15 Phase 2 (FR-12): 若 mission 还没缓存主分支名，跑一次探测并写库。
    /// 已有缓存值则直接复用（避免每次启动都打开 repo 探测）。
    fn ensure_mission_main_branch(
        mission_id: &str,
        repo_path: &PathBuf,
        app: &tauri::AppHandle,
    ) -> Result<String> {
        let db = app.state::<Database>();
        if let Some(existing) =
            db.with_conn(|conn| queries::get_mission_main_branch(conn, mission_id))?
        {
            tracing::debug!("Scheduler: mission {mission_id} main branch from cache = {existing}");
            return Ok(existing);
        }
        let manager = WorktreeManager::new(repo_path.clone());
        let detected = manager.detect_main_branch()?;
        db.with_conn(|conn| queries::set_mission_main_branch(conn, mission_id, &detected))?;
        tracing::info!("Scheduler: detected main branch '{detected}' for mission {mission_id}");
        Ok(detected)
    }

    pub fn is_mission_active(&self, mission_id: &str) -> bool {
        self.missions.lock().unwrap().contains_key(mission_id)
    }

    pub fn stop_mission(&self, mission_id: &str) {
        if let Some(token) = self.missions.lock().unwrap().remove(mission_id) {
            token.cancel();
        }
    }

    pub fn active_count(&self) -> usize {
        self.missions.lock().unwrap().len()
    }

    // ---- Internal: mission polling loop ----

    async fn mission_loop(
        mission_id: String,
        repo_path: PathBuf,
        app: tauri::AppHandle,
        cancel: CancellationToken,
    ) {
        tracing::info!("Scheduler: starting loop for mission {mission_id}");
        let mut tick = interval(Duration::from_millis(POLL_INTERVAL_MS));

        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    tracing::info!("Scheduler: loop cancelled for mission {mission_id}");
                    break;
                }
                _ = tick.tick() => {
                    match Self::poll_and_dispatch(&mission_id, &repo_path, &app) {
                        Ok(true) => {
                            tracing::info!("Scheduler: mission {mission_id} reached terminal state");
                            break;
                        }
                        Err(e) => {
                            tracing::error!("Scheduler tick error for {mission_id}: {e}");
                        }
                        _ => {}
                    }
                }
            }
        }

        // Remove from active missions
        if let Some(scheduler) = app.try_state::<Scheduler>() {
            scheduler.missions.lock().unwrap().remove(&mission_id);
        }
        tracing::info!("Scheduler: loop ended for mission {mission_id}");
    }

    /// 一个 tick。**决策与状态推进全在 [`tick::run_mission_tick`] 里**，这里只做
    /// 两件 `AppHandle` 才能做的事：把 tick 需要的派发能力递进去，把 tick 交回来的
    /// 副作用（发事件、停 agent 进程、起 merge）执行掉。
    ///
    /// 这样切是为了让那段顺序能被测到——见 [`tick`] 的模块文档。
    fn poll_and_dispatch(
        mission_id: &str,
        repo_path: &PathBuf,
        app: &tauri::AppHandle,
    ) -> Result<bool> {
        let db = app.state::<Database>();
        let config = app.state::<ConfigManager>().get_config_snapshot();

        let cfg = tick::TickConfig {
            // FM-15 Phase 2 (FR-13): 槽位按 mission 维度独立计算，多个 mission 不再共享配额。
            max_concurrent_agents: config.max_concurrent_agents as i64,
            enable_rework_loop: config.enable_rework_loop,
            max_total_rework_waves: config.max_total_rework_waves as i64,
            max_iterations_per_task: config.max_iterations_per_task as i64,
        };
        let dispatcher = SchedulerDispatcher {
            mission_id,
            repo_path,
            app,
        };
        let outcome = tick::run_mission_tick(db.inner(), mission_id, cfg, &dispatcher)?;
        Self::apply_tick_effects(mission_id, repo_path, app, &outcome, cfg);
        Ok(outcome.terminal.is_some())
    }

    /// 把 [`tick::TickOutcome`] 里攒下的副作用执行掉。顺序有讲究：
    /// 先停进程再发事件，前端拿到 `task-superseded` 时对应的 agent 已经真的停了。
    fn apply_tick_effects(
        mission_id: &str,
        repo_path: &PathBuf,
        app: &tauri::AppHandle,
        outcome: &tick::TickOutcome,
        cfg: tick::TickConfig,
    ) {
        let db = app.state::<Database>();

        // 被 supersede 时还在跑的 agent：DB 里已经落 cancelled，这里停进程。
        // 顺序不能反——先停进程的话 agent 收尾会调 fail_task 写回旧节点。
        let registry = app.state::<AgentRegistry>();
        for old_task_id in &outcome.cancelled_running {
            if let Ok(Some(agent_id)) =
                db.with_conn(|conn| queries::get_agent_id_for_task(conn, old_task_id))
            {
                registry.cancel(&agent_id);
                let _ = db.with_conn(|conn| {
                    conn.execute(
                        "UPDATE agents SET status = 'cancelled', updated_at = datetime('now')
                         WHERE id = ?1 AND status IN ('idle', 'running')",
                        rusqlite::params![agent_id],
                    )?;
                    Ok(())
                });
            }
        }

        for (defect, reason) in &outcome.rejections {
            Self::emit_defect_rejected(app, mission_id, defect, reason);
        }
        for (defect, wave) in &outcome.expansions {
            Self::emit_rework_events(app, mission_id, defect, wave, cfg.max_total_rework_waves);
            // Phase 4: Thread 时间线追加摘要级 mission_event（不打断主对话流）。
            let content = format!(
                "Rework wave {} spawned for task {}: {} replacement task(s).",
                wave.waves_used,
                defect.target_task_id,
                wave.cloned.len()
            );
            let meta = serde_json::json!({
                "event": "rework_wave_spawned",
                "wave": wave.waves_used,
                "wave_id": wave.wave_id,
                "defect_id": defect.id,
                "target_task_id": defect.target_task_id,
            })
            .to_string();
            let emitted = db
                .with_conn(|conn| {
                    crate::db::threads::append_mission_event_for_mission(
                        conn,
                        mission_id,
                        "rework_wave_spawned",
                        &content,
                        Some(&meta),
                    )
                })
                .ok()
                .flatten();
            if let Some(message) = emitted {
                let thread_id = message.thread_id.clone();
                let _ = app.emit(
                    "thread-message-created",
                    crate::agent::thread_session::ThreadMessageCreatedPayload {
                        thread_id,
                        message,
                    },
                );
            }
        }

        if let Some(new_status) = outcome.terminal.as_deref() {
            let action = Self::run_terminal_delivery_side_effects(&db, mission_id, new_status);
            let _ = app.emit(
                "mission-status-changed",
                MissionStatusChangedPayload {
                    mission_id: mission_id.to_string(),
                    from: "running".to_string(),
                    to: new_status.to_string(),
                },
            );
            if action.spawn_merge {
                // FM-15 FR-08.2 (3): merge 路径含 async LLM 解冲突，必须在 tokio task 里跑。
                // 这里 spawn 不阻塞 poll loop 的退出；delivery snapshot 已在 spawn 前 best-effort 落库。
                // Handoff 在 merge 结束后再生成，以便 `changes.merge_status` / conflict 信息
                // 反映最终合并结果。
                let mid = mission_id.to_string();
                let rp = repo_path.clone();
                let app_clone = app.clone();
                let waves = cfg.max_total_rework_waves as u32;
                tokio::spawn(async move {
                    Self::merge_completed_mission(mid.clone(), rp, app_clone.clone()).await;
                    Self::generate_terminal_handoff_best_effort(&app_clone, &mid, waves);
                });
            } else {
                Self::generate_terminal_handoff_best_effort(
                    app,
                    mission_id,
                    cfg.max_total_rework_waves as u32,
                );
            }
        }
    }
}

/// [`tick::TaskDispatcher`] 的生产实现：起 worktree + 拉 agent 进程。
struct SchedulerDispatcher<'a> {
    mission_id: &'a str,
    repo_path: &'a PathBuf,
    app: &'a tauri::AppHandle,
}

impl tick::TaskDispatcher for SchedulerDispatcher<'_> {
    fn dispatch(&self, task: &queries::ReadyTask) -> Result<()> {
        Scheduler::dispatch_task(
            self.mission_id,
            &task.id,
            &task.title,
            &task.description,
            &task.kind,
            task.merge_parents_json.as_deref(),
            self.repo_path,
            self.app,
        )
    }
}

impl Scheduler {
    fn emit_defect_rejected(
        app: &tauri::AppHandle,
        mission_id: &str,
        defect: &queries::DefectReport,
        reason: &str,
    ) {
        tracing::info!(
            mission_id = %mission_id,
            defect_id = %defect.id,
            target = %defect.target_task_id,
            reason = %reason,
            "defect rejected"
        );
        let _ = app.emit(
            "defect-rejected",
            DefectRejectedPayload {
                mission_id: mission_id.to_string(),
                defect_id: defect.id.clone(),
                target_task_id: defect.target_task_id.clone(),
                reason: reason.to_string(),
            },
        );
    }

    fn emit_rework_events(
        app: &tauri::AppHandle,
        mission_id: &str,
        defect: &queries::DefectReport,
        outcome: &rework::ReworkWaveOutcome,
        max_waves: i64,
    ) {
        tracing::info!(
            mission_id = %mission_id,
            defect_id = %defect.id,
            wave_id = %outcome.wave_id,
            cloned = outcome.cloned.len(),
            waves_used = outcome.waves_used,
            "rework wave expanded"
        );

        let _ = app.emit(
            "rework-wave-spawned",
            ReworkWaveSpawnedPayload {
                mission_id: mission_id.to_string(),
                wave_id: outcome.wave_id.clone(),
                defect_id: defect.id.clone(),
                root_clone_id: outcome.root_clone_id.clone(),
                cloned_task_ids: outcome.cloned.iter().map(|(_, n)| n.clone()).collect(),
                superseded_task_ids: outcome.superseded.clone(),
                waves_used: outcome.waves_used,
                max_waves,
            },
        );

        // 旧节点置灰 + 新节点入图：都走既有的 task-status-changed 通道，
        // 前端不需要为返工单独写一条增量更新路径。
        for old_id in &outcome.superseded {
            let _ = app.emit(
                "task-superseded",
                TaskStatusChangedPayload {
                    task_id: old_id.clone(),
                    from: "active".to_string(),
                    to: "superseded".to_string(),
                },
            );
        }
        for promoted_id in &outcome.promoted {
            let _ = app.emit(
                "task-status-changed",
                TaskStatusChangedPayload {
                    task_id: promoted_id.clone(),
                    from: "pending".to_string(),
                    to: "ready".to_string(),
                },
            );
        }
        // 退回 pending 的下游同样要发：它在前端已经是"可派发"的样子，不发的话
        // 用户会看到一个永远不动的 ready 节点。
        for demoted_id in &outcome.demoted {
            let _ = app.emit(
                "task-status-changed",
                TaskStatusChangedPayload {
                    task_id: demoted_id.clone(),
                    from: "ready".to_string(),
                    to: "pending".to_string(),
                },
            );
        }
    }

    fn run_terminal_delivery_side_effects(
        db: &Database,
        mission_id: &str,
        new_status: &str,
    ) -> TerminalMissionAction {
        if matches!(new_status, "completed" | "failed") {
            Self::generate_terminal_delivery_best_effort(db, mission_id);
        }
        TerminalMissionAction {
            spawn_merge: new_status == "completed",
        }
    }

    fn generate_terminal_delivery_best_effort(db: &Database, mission_id: &str) {
        if let Err(err) = generate_and_persist_degraded_delivery(db, mission_id) {
            tracing::warn!(
                mission_id = %mission_id,
                error = %err,
                "failed to generate terminal mission delivery snapshot"
            );
        }
    }

    /// Phase 1: mission 进入终态后生成 Handoff Artifact 并通知 origin Thread 回到 idle。
    /// best-effort：失败只记日志，不影响 mission 终态本身。
    fn generate_terminal_handoff_best_effort(
        app: &tauri::AppHandle,
        mission_id: &str,
        max_rework_waves: u32,
    ) {
        use crate::agent::handoff::generate_and_persist_handoff_on_conn;
        use crate::agent::thread_session::{
            ThreadHandoffReadyPayload, ThreadMessageCreatedPayload, ThreadStatusChangedPayload,
        };
        use crate::db::threads as thread_queries;

        let db = app.state::<Database>();
        let persisted = match db.with_conn(|conn| {
            generate_and_persist_handoff_on_conn(conn, mission_id, max_rework_waves, false)
        }) {
            Ok(persisted) => persisted,
            Err(err) => {
                tracing::warn!(
                    mission_id = %mission_id,
                    error = %err,
                    "failed to generate terminal handoff artifact"
                );
                return;
            }
        };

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
        let _ = app.emit(
            "thread-message-created",
            ThreadMessageCreatedPayload {
                thread_id: thread_id.clone(),
                message: persisted.message.clone(),
            },
        );
        let _ = app.emit(
            "thread-handoff-ready",
            ThreadHandoffReadyPayload {
                thread_id: thread_id.clone(),
                project_id,
                mission_id: mission_id.to_string(),
                handoff_id: persisted.handoff.id.clone(),
                artifact: persisted.artifact.clone(),
                message: persisted.message.clone(),
            },
        );
        let _ = app.emit(
            "thread-status-changed",
            ThreadStatusChangedPayload {
                thread_id,
                status: "idle".to_string(),
                session_id,
                active_mission_id: None,
            },
        );
    }

    /// FM-15 Phase 2 (FR-08): mission 终态合并 —— frontier merge。
    ///
    /// 因为 dispatch 阶段每个 task 已经从 task-base/<id>（含全部上游产物）派生 worktree，
    /// frontier task（无已完成 successor 的叶子）的 commit 已累计包含所有上游产物。
    /// 因此只需 merge frontier，不需要再逐 agent 拓扑序合并。
    ///
    /// 每次 merge 走 L1 → L2 → Fallback 三层策略，并把记录写入 `merge_records`。
    /// FM-15 FR-08.2 (3): 当 mission.merge_strategy = `llm_resolve` 时，对 FallbackTheirs 文件
    /// 调用 LLM 解冲突，落一个 follow-up commit；LLM 失败的文件保留 theirs 兜底。
    ///
    /// 返工闭环（迁移 044）：冲突发生时自动开 defect 归责上游。归因规则见
    /// [`attribute_merge_conflicts`](Self::attribute_merge_conflicts)。
    async fn merge_completed_mission(
        mission_id: String,
        repo_path: PathBuf,
        app: tauri::AppHandle,
    ) {
        let mission_id = mission_id.as_str();
        let repo_path = &repo_path;
        let app = &app;
        tracing::info!("Starting frontier merge for completed mission {mission_id}");
        let db = app.state::<Database>();

        // FM-15 Phase 2 (FR-08.1): 只 merge frontier 任务，避免重复合并。
        let frontier =
            match db.with_conn(|conn| queries::get_frontier_completed_tasks(conn, mission_id)) {
                Ok(rows) => rows,
                Err(e) => {
                    tracing::error!("Failed to query frontier tasks for merge: {e}");
                    return;
                }
            };

        if frontier.is_empty() {
            tracing::info!("No frontier tasks to merge for mission {mission_id}");
            return;
        }

        let main_branch_cached = db
            .with_conn(|conn| queries::get_mission_main_branch(conn, mission_id))
            .unwrap_or(None);
        let _wt_manager = match main_branch_cached {
            Some(name) => WorktreeManager::with_main_branch(repo_path.clone(), name),
            None => WorktreeManager::new(repo_path.clone()),
        };

        // 读取 mission 的合并策略（用户可在 mission 级显式指定，否则默认 'theirs' 与历史一致）
        let strategy_str: String = db
            .with_conn(|conn| {
                let s: Option<String> = conn
                    .query_row(
                        "SELECT merge_strategy FROM missions WHERE id = ?1",
                        rusqlite::params![mission_id],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .ok()
                    .flatten();
                Ok(s.unwrap_or_else(|| "theirs".to_string()))
            })
            .unwrap_or_else(|_| "theirs".to_string());
        let strategy = MergeStrategy::from_str(&strategy_str);

        // 当前 mission 的 main_branch 名（用于 merge_records.target_branch）
        let target_branch = db
            .with_conn(|conn| queries::get_mission_main_branch(conn, mission_id))
            .ok()
            .flatten()
            .unwrap_or_else(|| "main".to_string());

        // FM-15 FR-08.2 (3): 仅在 LlmResolve 模式下尝试构造 LLM resolver；
        // 构造失败（无 API key 等）→ 后续 fallback 到 ref-only theirs。
        let llm_resolver: Option<std::sync::Arc<dyn LlmConflictResolver>> = if matches!(
            strategy,
            MergeStrategy::LlmResolve
        ) {
            match build_provider(app) {
                Ok((provider, model)) => Some(std::sync::Arc::new(LlmProviderResolver::new(
                    provider, model,
                ))
                    as std::sync::Arc<dyn LlmConflictResolver>),
                Err(e) => {
                    tracing::warn!(
                            "LLM resolver unavailable ({e}); falling back to ref-only theirs for FallbackTheirs files"
                        );
                    None
                }
            }
        } else {
            None
        };

        let mut total_merged: u32 = 0;
        let mut all_auto_resolved: Vec<String> = Vec::new();
        let mut all_llm_resolved: Vec<String> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        // 返工归因（迁移 044）：本轮所有冲突路径 + 硬失败分支，merge 全部走完后
        // 统一开 defect。逐条开会在 LLM 解冲突之前就下结论——解成功的不该记账。
        let mut conflicts_to_attribute: Vec<String> = Vec::new();
        let mut failed_merge_tasks: Vec<String> = Vec::new();

        for (task_id, agent_id, _completed_at) in &frontier {
            let branch_name = format!("agent/{agent_id}");

            // (a) merge 之前先抓取潜在冲突的三方内容（merge 之后会 up-to-date 抓不到）
            let pre_conflicts: Vec<ConflictBlob> = if llm_resolver.is_some() {
                let target = target_branch.clone();
                let source = branch_name.clone();
                let rp = repo_path.clone();
                tokio::task::spawn_blocking(move || {
                    let repo = git2::Repository::open(&rp).ok()?;
                    collect_conflict_blobs(&repo, &target, &source).ok()
                })
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
            } else {
                Vec::new()
            };

            // (b) 同步 ref-only merge（落 theirs 兜底 commit）
            let merge_result = {
                let agent_id = agent_id.clone();
                let wt =
                    WorktreeManager::with_main_branch(repo_path.clone(), target_branch.clone());
                tokio::task::spawn_blocking(move || {
                    wt.merge_agent_branch_with_strategy(&agent_id, strategy)
                })
                .await
            };

            match merge_result {
                Ok(Ok(outcome)) => {
                    let conflicted_paths: Vec<String> =
                        outcome.conflicts.iter().map(|c| c.path.clone()).collect();
                    let mut llm_resolved_paths: Vec<String> = Vec::new();
                    let mut final_strategy = outcome.layer_summary.as_resolution_str().to_string();

                    if conflicted_paths.is_empty() {
                        tracing::info!(
                            "Merged {branch_name} → {target_branch} ({})",
                            outcome.commit_hash
                        );
                    } else {
                        tracing::info!(
                            "Merged {branch_name} → {target_branch} ({}), conflicts: {} ({})",
                            outcome.commit_hash,
                            conflicted_paths.len(),
                            final_strategy,
                        );
                        all_auto_resolved.extend(conflicted_paths.clone());
                        // 冲突自动解掉不等于解对了——'theirs' 兜底会静默丢掉一方的
                        // 改动。归责到先落地该文件的任务，让它带着冲突证据重跑。
                        conflicts_to_attribute.extend(conflicted_paths.clone());
                    }
                    total_merged += 1;

                    // (c) FR-08.2 (3): 对 FallbackTheirs 文件调用 LLM resolver，写一个 follow-up commit
                    let fallback_paths: std::collections::HashSet<String> = outcome
                        .conflicts
                        .iter()
                        .filter(|c| c.layer == MergeLayer::FallbackTheirs)
                        .map(|c| c.path.clone())
                        .collect();
                    let llm_blobs: Vec<ConflictBlob> = pre_conflicts
                        .iter()
                        .filter(|b| fallback_paths.contains(&b.path))
                        .cloned()
                        .collect();

                    if let Some(resolver) = llm_resolver.as_ref() {
                        if !llm_blobs.is_empty() {
                            let mut resolutions: std::collections::HashMap<String, String> =
                                std::collections::HashMap::new();
                            for blob in &llm_blobs {
                                match resolver.resolve(blob).await {
                                    Ok(content) => {
                                        resolutions.insert(blob.path.clone(), content);
                                    }
                                    Err(e) => {
                                        tracing::warn!(
                                            "LLM resolve failed for `{}`: {e}; keeping theirs",
                                            blob.path
                                        );
                                    }
                                }
                            }
                            if !resolutions.is_empty() {
                                let resolved_files: Vec<String> =
                                    resolutions.keys().cloned().collect();
                                let wt = WorktreeManager::with_main_branch(
                                    repo_path.clone(),
                                    target_branch.clone(),
                                );
                                let msg = format!(
                                    "fix: LLM-resolved merge conflicts on {} (from {})",
                                    resolved_files.join(", "),
                                    branch_name
                                );
                                let res = tokio::task::spawn_blocking(move || {
                                    wt.apply_llm_resolutions(&resolutions, &msg)
                                })
                                .await;
                                match res {
                                    Ok(Ok(commit_hash)) => {
                                        tracing::info!(
                                            "Applied LLM resolutions for {} files on {target_branch} (commit {commit_hash})",
                                            resolved_files.len()
                                        );
                                        llm_resolved_paths.extend(resolved_files.clone());
                                        all_llm_resolved.extend(resolved_files);
                                        final_strategy = "llm_resolved".to_string();
                                    }
                                    Ok(Err(e)) => {
                                        tracing::warn!(
                                            "Failed to apply LLM resolutions on {target_branch}: {e}"
                                        );
                                    }
                                    Err(e) => {
                                        tracing::warn!(
                                            "spawn_blocking apply_llm_resolutions panicked: {e}"
                                        );
                                    }
                                }
                            }
                        }
                    }

                    // 落库 merge_records
                    let conflicted_json = serde_json::to_string(&conflicted_paths)
                        .unwrap_or_else(|_| "[]".to_string());
                    let record_id = Uuid::new_v4().to_string();
                    // FM-15 FR-08.2 (3): llm_resolution_succeeded 三态：
                    //   - 没有真冲突 / 没启用 LLM → None
                    //   - 启用且至少解决 1 个文件 → Some(true)
                    //   - 启用但全部失败回退 → Some(false)
                    let llm_succeeded: Option<bool> =
                        if llm_resolver.is_some() && !fallback_paths.is_empty() {
                            Some(!llm_resolved_paths.is_empty())
                        } else {
                            None
                        };
                    let _ = db.with_conn(|conn| {
                        queries::record_merge_attempt(
                            conn,
                            &record_id,
                            mission_id,
                            &branch_name,
                            &target_branch,
                            &strategy_str,
                            &final_strategy,
                            &conflicted_json,
                            llm_succeeded,
                            None,
                            None,
                        )
                    });

                    let _ = app.emit(
                        "mission-merge-progress",
                        MissionMergeProgressPayload {
                            mission_id: mission_id.to_string(),
                            branch: branch_name.clone(),
                            status: "merged".to_string(),
                        },
                    );

                    // 清理 agent worktree（task-base 分支保留——它是产物溯源的快照）
                    {
                        let aid = agent_id.clone();
                        let wt = WorktreeManager::with_main_branch(
                            repo_path.clone(),
                            target_branch.clone(),
                        );
                        let res =
                            tokio::task::spawn_blocking(move || wt.remove_worktree(&aid)).await;
                        if let Err(e) = res {
                            tracing::warn!("spawn_blocking remove_worktree panicked: {e}");
                        } else if let Ok(Err(e)) = res {
                            tracing::warn!("Failed to clean up worktree for {agent_id}: {e}");
                        }
                    }
                    let _ = task_id;
                }
                Ok(Err(e)) => {
                    tracing::error!("Failed to merge {branch_name}: {e}");
                    errors.push(branch_name.clone());
                    failed_merge_tasks.push(task_id.clone());
                    let _ = app.emit(
                        "mission-merge-progress",
                        MissionMergeProgressPayload {
                            mission_id: mission_id.to_string(),
                            branch: branch_name,
                            status: "error".to_string(),
                        },
                    );
                }
                Err(e) => {
                    tracing::error!("merge spawn_blocking panicked for {branch_name}: {e}");
                    errors.push(branch_name.clone());
                    failed_merge_tasks.push(task_id.clone());
                }
            }
        }

        // 返工归因（迁移 044）：LLM 真正解掉的文件不算欠账——它们的语义已被修正。
        conflicts_to_attribute.retain(|p| !all_llm_resolved.contains(p));
        Self::attribute_merge_conflicts(
            mission_id,
            &frontier,
            &conflicts_to_attribute,
            &failed_merge_tasks,
            app,
        );

        tracing::info!(
            "Mission {mission_id} frontier merge complete: {total_merged} merged, {} errors, {} auto-resolved, {} llm-resolved",
            errors.len(),
            all_auto_resolved.len(),
            all_llm_resolved.len(),
        );

        let final_errors = errors.clone();
        let final_auto = all_auto_resolved.clone();
        let final_llm = all_llm_resolved.clone();
        let _ = app.emit(
            "mission-merge-completed",
            MissionMergeCompletedPayload {
                mission_id: mission_id.to_string(),
                total_merged,
                errors,
                auto_resolved: all_auto_resolved,
                llm_resolved: all_llm_resolved,
            },
        );

        // FM-15 v2.2 P4-S4: 仅当真的有 task 合入 main 才发 mission-delivered.
        // The terminal degraded snapshot is generated by scheduler terminal handling before
        // merge is spawned, so consumers can fetch delivery synchronously when this event fires.
        if total_merged > 0 && final_errors.is_empty() {
            Self::emit_mission_delivered(
                mission_id,
                repo_path,
                &target_branch,
                &final_auto,
                &final_llm,
                app,
            )
            .await;
        }
    }

    /// 把 merge 冲突 / merge 硬失败归责到具体任务，开 defect 让它返工。
    ///
    /// 归因规则（不明确就投诉不到人，defect 也就没有意义）：
    ///
    /// - **冲突文件 `f`**：归给 `actual_files_modified` 含 `f` 的 frontier 任务中
    ///   `completed_at` **较早**者。先落地方是基线，后来者应当在它之上改——
    ///   反过来归责晚到者会让先写的人反复被拖回来重做。
    ///   一个 target 的多个冲突文件聚成一条 defect。
    /// - **无法归因**（没有任务声明改过这个文件，通常是 `actual_files_modified`
    ///   没落上）：归给最晚完成的 frontier 任务，`severity='major'` 而非
    ///   `blocking`——证据弱，不该独占一整个 wave 预算。
    /// - **merge 硬失败**：直接归给那个分支自己的任务，`blocking`。
    ///
    /// 全程 best-effort：任何一步失败只记日志。归因失败不能影响 merge 结果本身。
    fn attribute_merge_conflicts(
        mission_id: &str,
        frontier: &[(String, String, String)],
        conflicted_paths: &[String],
        failed_merge_tasks: &[String],
        app: &tauri::AppHandle,
    ) {
        if conflicted_paths.is_empty() && failed_merge_tasks.is_empty() {
            return;
        }

        let config = app.state::<ConfigManager>().get_config_snapshot();
        if !config.enable_rework_loop {
            return;
        }

        let db = app.state::<Database>();

        // frontier 已按 completed_at ASC 排序（见 get_frontier_completed_tasks），
        // 所以第一个匹配到的就是"较早者"，最后一个就是"最晚者"。
        let owners: Vec<(String, Vec<String>)> = frontier
            .iter()
            .map(|(task_id, _, _)| {
                let files = db
                    .with_conn(|conn| queries::get_task_modified_files(conn, task_id))
                    .unwrap_or_default();
                (task_id.clone(), files)
            })
            .collect();

        let grouped =
            Self::group_conflict_attributions(&owners, conflicted_paths, failed_merge_tasks);

        for (target_task_id, (severity, paths)) in grouped {
            let hard_failure = failed_merge_tasks.contains(&target_task_id);
            let (source, description, evidence) = if hard_failure {
                (
                    "verify_failure",
                    "This task's branch could not be merged into the mission's main branch."
                        .to_string(),
                    format!(
                        "git merge of the branch for task {target_task_id} failed outright. \
                         Rebase onto the current main branch and resolve the divergence."
                    ),
                )
            } else {
                (
                    "merge_conflict",
                    format!(
                        "Merging this task's branch produced conflicts in {} file(s): {}. \
                         Conflicts were auto-resolved by the merge strategy, which may have \
                         silently discarded one side's changes.",
                        paths.len(),
                        paths.join(", ")
                    ),
                    format!(
                        "Conflicting paths: {}. Another frontier task had already established \
                         these files. Rework should build on the existing content rather than \
                         replacing it.",
                        paths.join(", ")
                    ),
                )
            };

            let existing = db.with_conn(|conn| {
                queries::find_duplicate_open_defect(conn, &target_task_id, None, &description)
            });
            if matches!(existing, Ok(Some(_))) {
                continue;
            }

            let defect_id = format!("dfct-{}", Uuid::new_v4());
            let insert = db.with_conn(|conn| {
                queries::insert_defect_report(
                    conn,
                    &queries::NewDefectReport {
                        id: &defect_id,
                        mission_id,
                        target_task_id: &target_task_id,
                        reporter_task_id: None,
                        source,
                        severity,
                        artifact_ref: None,
                        evidence: &evidence,
                        description: &description,
                    },
                )
            });

            match insert {
                Ok(()) => {
                    tracing::info!(
                        "Merge attribution: filed {source} defect {defect_id} against task \
                         {target_task_id} ({severity})"
                    );
                    let _ = app.emit(
                        "defect-reported",
                        serde_json::json!({
                            "missionId": mission_id,
                            "defectId": defect_id,
                            "targetTaskId": target_task_id,
                            "reporterTaskId": serde_json::Value::Null,
                            "source": source,
                            "severity": severity,
                        }),
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        "Merge attribution: failed to file defect against {target_task_id}: {e}"
                    );
                }
            }
        }
    }

    /// [`attribute_merge_conflicts`](Self::attribute_merge_conflicts) 的纯逻辑部分：
    /// 把冲突路径与失败分支归并成 `target -> (severity, paths)`。
    ///
    /// `owners` 必须按 `completed_at` 升序——归因规则依赖"第一个匹配 = 较早者"。
    fn group_conflict_attributions(
        owners: &[(String, Vec<String>)],
        conflicted_paths: &[String],
        failed_merge_tasks: &[String],
    ) -> std::collections::BTreeMap<String, (&'static str, Vec<String>)> {
        let mut grouped: std::collections::BTreeMap<String, (&'static str, Vec<String>)> =
            std::collections::BTreeMap::new();

        for path in conflicted_paths {
            let (target, severity) = match owners.iter().find(|(_, files)| files.contains(path)) {
                Some((task_id, _)) => (task_id.clone(), "blocking"),
                // 归不到人时落在最晚完成者身上，但降级为 major——证据只有
                // "有个文件冲突了"，不值得独占一整个 wave 预算。
                None => match owners.last() {
                    Some((task_id, _)) => (task_id.clone(), "major"),
                    None => continue,
                },
            };
            let entry = grouped.entry(target).or_insert((severity, Vec::new()));
            // blocking 覆盖 major：同一 target 只要有一条证据确凿就按 blocking 算。
            if severity == "blocking" {
                entry.0 = "blocking";
            }
            entry.1.push(path.clone());
        }

        for task_id in failed_merge_tasks {
            let entry = grouped
                .entry(task_id.clone())
                .or_insert(("blocking", Vec::new()));
            entry.0 = "blocking";
        }

        grouped
    }

    /// FM-15 v2.2 P4-S4: 聚合 deliverables 并广播 mission-delivered 事件。
    async fn emit_mission_delivered(
        mission_id: &str,
        repo_path: &PathBuf,
        main_branch: &str,
        auto_resolved: &[String],
        llm_resolved: &[String],
        app: &tauri::AppHandle,
    ) {
        let db = app.state::<Database>();

        // 已完成 task 数
        let total_tasks = db
            .with_conn(|conn| {
                let n: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM tasks WHERE mission_id = ?1 AND status = 'completed'",
                    rusqlite::params![mission_id],
                    |row| row.get(0),
                )?;
                Ok(n)
            })
            .unwrap_or(0) as u32;

        // 主分支当前 commit hash（用于诊断显示）
        let total_commits = {
            let rp = repo_path.clone();
            let main = main_branch.to_string();
            tokio::task::spawn_blocking(move || -> u32 {
                let repo = match git2::Repository::open(&rp) {
                    Ok(r) => r,
                    Err(_) => return 0,
                };
                let branch = match repo.find_branch(&main, git2::BranchType::Local) {
                    Ok(b) => b,
                    Err(_) => return 0,
                };
                let head = match branch.get().peel_to_commit() {
                    Ok(c) => c,
                    Err(_) => return 0,
                };
                let mut walk = match repo.revwalk() {
                    Ok(w) => w,
                    Err(_) => return 0,
                };
                if walk.push(head.id()).is_err() {
                    return 0;
                }
                walk.count() as u32
            })
            .await
            .unwrap_or(0)
        };

        // 所有已发布 artifact + 关联 task title
        #[derive(Debug, Clone, serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct ArtifactSummary {
            task_id: String,
            task_title: String,
            local_name: String,
            artifact_type: String,
            file_paths: Vec<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            summary: Option<String>,
        }

        let artifacts: Vec<ArtifactSummary> = db
            .with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT a.producer_task_id, t.title, a.local_name, a.type, a.file_paths, a.summary
                     FROM artifacts a
                     JOIN tasks t ON t.id = a.producer_task_id
                     WHERE a.mission_id = ?1 AND a.published = 1
                     ORDER BY t.created_at, a.local_name",
                )?;
                let rows = stmt
                    .query_map(rusqlite::params![mission_id], |row| {
                        let file_paths_json: String = row.get(4)?;
                        let summary: Option<String> = row.get(5)?;
                        let summary = summary.filter(|s| !s.is_empty());
                        let file_paths: Vec<String> =
                            serde_json::from_str(&file_paths_json).unwrap_or_default();
                        Ok(ArtifactSummary {
                            task_id: row.get(0)?,
                            task_title: row.get(1)?,
                            local_name: row.get(2)?,
                            artifact_type: row.get(3)?,
                            file_paths,
                            summary,
                        })
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .unwrap_or_default();

        #[derive(Debug, Clone, serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct MissionDeliveredPayload {
            mission_id: String,
            repo_path: String,
            main_branch: String,
            total_tasks: u32,
            total_commits: u32,
            artifacts: Vec<ArtifactSummary>,
            llm_resolved_files: Vec<String>,
            auto_resolved_files: Vec<String>,
        }

        let payload = MissionDeliveredPayload {
            mission_id: mission_id.to_string(),
            repo_path: repo_path.to_string_lossy().to_string(),
            main_branch: main_branch.to_string(),
            total_tasks,
            total_commits,
            artifacts,
            llm_resolved_files: llm_resolved.to_vec(),
            auto_resolved_files: auto_resolved.to_vec(),
        };
        if let Err(e) = app.emit("mission-delivered", payload) {
            tracing::warn!("Failed to emit mission-delivered for {mission_id}: {e}");
        } else {
            tracing::info!("Emitted mission-delivered for {mission_id}");
        }
    }

    fn dispatch_task(
        mission_id: &str,
        task_id: &str,
        task_title: &str,
        task_description: &str,
        task_kind: &str,
        merge_parents_json: Option<&str>,
        repo_path: &PathBuf,
        app: &tauri::AppHandle,
    ) -> Result<()> {
        let db = app.state::<Database>();

        let claimed = db.with_conn(|conn| queries::claim_task(conn, task_id))?;
        if !claimed {
            return Ok(());
        }

        let _ = app.emit(
            "task-status-changed",
            TaskStatusChangedPayload {
                task_id: task_id.to_string(),
                from: "ready".to_string(),
                to: "running".to_string(),
            },
        );

        let agent_id = Uuid::new_v4().to_string();
        let agent_name = format!("Agent {}", &agent_id[..8]);

        // FM-15 Phase 2 (FR-12): 用 mission 缓存的主分支构造 manager，避免每次 dispatch 重新探测。
        let main_branch_cached = db
            .with_conn(|conn| queries::get_mission_main_branch(conn, mission_id))
            .unwrap_or(None);
        let wt_manager = match main_branch_cached.clone() {
            Some(name) => WorktreeManager::with_main_branch(repo_path.clone(), name),
            None => WorktreeManager::new(repo_path.clone()),
        };

        // FM-15 Phase 2 (FR-07): 增量 worktree 主路径：
        //   - 查询当前 task 的已完成直接父任务（拓扑后序）
        //   - 调用 prepare_task_base 在主仓库 ref-only 合并产生 task-base/<task_id> 分支
        //   - 把每个冲突写入 task_base_conflicts 表
        //   - emit task-base-prepared 事件让前端可观测
        //   - 之后 agent worktree 从 task-base/<task_id> 派生
        // 任一步骤失败时降级为旧路径（直接从 main 派生），并记 warn 日志便于观察。
        //
        // mission.use_incremental_worktree = 0 时跳过整段，走旧逻辑——保留 escape hatch。
        let use_incremental = db
            .with_conn(|conn| queries::get_mission_use_incremental_worktree(conn, mission_id))
            .unwrap_or(true);

        let worktree_base_branch: Option<String> = if use_incremental {
            match Self::build_task_base(mission_id, task_id, &wt_manager, &db, app) {
                Ok(Some(branch)) => Some(branch),
                Ok(None) => None, // 没有已完成父任务（根任务）→ 从 main 派生即可
                Err(e) => {
                    tracing::warn!(
                        "Task base preparation failed for task {task_id}, falling back to main: {e}"
                    );
                    None
                }
            }
        } else {
            None
        };

        let create_result = match worktree_base_branch.as_deref() {
            Some(branch) => wt_manager.create_worktree_from_branch(&agent_id, branch),
            None => wt_manager.create_worktree(&agent_id),
        };

        let worktree_path = match create_result {
            Ok(p) => p,
            Err(e) => {
                tracing::error!("Worktree creation failed for agent {agent_id}: {e}");
                let reason = format!("worktree_error: {e}");
                let _ =
                    db.with_conn(|conn| queries::fail_task(conn, task_id, "failed", Some(&reason)));
                let _ = app.emit(
                    "task-status-changed",
                    TaskStatusChangedPayload {
                        task_id: task_id.to_string(),
                        from: "running".to_string(),
                        to: "failed".to_string(),
                    },
                );
                return Ok(());
            }
        };

        let wt_str = worktree_path.to_string_lossy().to_string();
        db.with_conn(|conn| {
            queries::insert_agent_for_task(conn, &agent_id, &agent_name, task_id, &wt_str)
        })?;

        // Capture base commit hash for post-merge code review
        if let Ok(repo) = git2::Repository::open(repo_path) {
            if let Ok(base_hash) = repo
                .head()
                .and_then(|h| h.peel_to_commit().map(|c| c.id().to_string()))
            {
                let _ = db
                    .with_conn(|conn| queries::save_agent_base_commit(conn, &agent_id, &base_hash));
            }
        }

        let (provider, model) = build_provider(app).map_err(|e| anyhow::anyhow!(e))?;

        let registry = app.state::<AgentRegistry>();
        let cancel_token = registry.register(&agent_id);

        let mut engine = AgentEngine::new(provider, worktree_path, app.clone(), cancel_token);
        // Single-Agent Uplift B2: tool_summary 小模型挂载（与 commands::agent::run_agent 同逻辑）。
        {
            let cfg_mgr = app.state::<crate::commands::ConfigManager>();
            let cfg = cfg_mgr.get_config_snapshot();
            if !cfg.tool_summary_model.trim().is_empty() {
                let key = cfg_mgr
                    .get_api_key("deepseek")
                    .or_else(|| cfg_mgr.get_api_key(&cfg.tool_summary_provider))
                    .or_else(|| cfg_mgr.get_api_key("default"));
                if let Some(k) = key {
                    if let Some(s) =
                        crate::agent::tool_summarizer::ToolSummarizer::try_openai_compat(
                            k,
                            cfg.tool_summary_base_url.clone(),
                            cfg.tool_summary_model.clone(),
                        )
                    {
                        engine = engine
                            .with_tool_summarizer(s, cfg.tool_summary_threshold_chars as usize);
                    }
                }
            }
            // P2-1 Phase C: 按 `allow_command_hooks` 加载 workspace 的
            // `.agent_swarm/hooks.json`。flag 为 false 时 loader 立即返回空 outcome，
            // **不读任何文件**——见 [`crate::agent::hooks::config`] 安全 doc。
            let mut hook_registry = crate::agent::hooks::HookRegistry::new();
            let outcome = crate::agent::hooks::config::load_workspace_hooks(
                repo_path.as_path(),
                cfg.allow_command_hooks,
                &mut hook_registry,
            );
            if outcome.loaded > 0 || outcome.skipped > 0 || outcome.error.is_some() {
                tracing::info!(
                    workspace = %repo_path.display(),
                    loaded = outcome.loaded,
                    skipped = outcome.skipped,
                    error = ?outcome.error,
                    "workspace hooks.json load result"
                );
            }
            if hook_registry.hook_count() > 0 {
                engine = engine.with_hooks(hook_registry);
            }
        }

        let _ = app.emit(
            "agent-started",
            AgentStartedPayload {
                agent_id: agent_id.clone(),
                task_id: task_id.to_string(),
                worktree_path: wt_str,
            },
        );

        let aid = agent_id;
        let tid = task_id.to_string();
        let task_title_owned = task_title.to_string();

        let directives = db
            .with_conn(|conn| queries::get_mission_directives(conn, mission_id))
            .unwrap_or_default();

        // Explicit Merge Node v1：merge 节点用专用 task_desc 模板，注入两个 parent
        // 的上下文（title/description/agent_id/分支名）、`prepare_task_base` 已写入
        // 的冲突文件清单、以及"成功标准 = verify 通过 + task_complete"。
        //
        // 与 Work 节点的差异**只在 task_desc**——AgentEngine、tools、hooks、recovery、
        // fallback、token budget 全部复用，符合用户原话"和通用 agent 相当的能力，
        // 复用同一套 agent harness"。
        let merge_context = if task_kind == "merge" {
            crate::agent::merge_prompt::build_merge_task_desc(
                mission_id,
                task_id,
                merge_parents_json,
                &db,
            )
            .unwrap_or_else(|e| {
                tracing::warn!(
                    "Failed to build merge task desc for {task_id}: {e}; falling back to generic"
                );
                String::new()
            })
        } else {
            String::new()
        };

        let base_desc = if merge_context.is_empty() {
            format!("{task_title}\n\n{task_description}")
        } else {
            format!("{task_title}\n\n{task_description}\n\n{merge_context}")
        };
        let task_desc = if directives.is_empty() {
            base_desc
        } else {
            format!(
                "{base_desc}\n\n\
                 [Standing Mission Directives — you MUST follow these]\n{directives}"
            )
        };

        // FM-15 Phase 3 (FR-09 / FR-11): 装载 task 上的 guardrails / produces / expected_output
        // + 全局 max_agent_steps / agent_timeout_seconds 配置，组装 AgentRunOptions。
        let agent_options = Self::build_agent_run_options(task_id, model.clone(), &db, app)
            .unwrap_or_else(|e| {
                tracing::warn!(
                    "build_agent_run_options failed for {task_id}: {e}; falling back to defaults"
                );
                AgentRunOptions {
                    model: model.clone(),
                    ..AgentRunOptions::default()
                }
            });

        let repo_path_owned = repo_path.clone();
        let app_clone = app.clone();

        tokio::spawn(async move {
            let result = engine
                .run_with_options(&aid, &task_desc, &agent_options)
                .await;

            // engine 内部已在 last_error 写好分类原因；scheduler 只在 Err（panic / 提前 bail）
            // 时补一条兜底原因，正常 AgentStatus::Failed 不覆盖。
            let mut scheduler_failure_reason: Option<String> = None;
            let task_status = match &result {
                Ok(AgentStatus::Completed) => "completed",
                Ok(AgentStatus::Cancelled) => "cancelled",
                Ok(_) | Err(_) => {
                    if let Err(e) = &result {
                        tracing::error!("Agent {aid} error: {e}");
                        let msg = format!("agent_error: {e}");
                        let db = app_clone.state::<Database>();
                        let _ = db.with_conn(|conn| {
                            conn.execute(
                                "UPDATE agents SET status = 'failed', \
                                 error_message = COALESCE(error_message, ?2), \
                                 updated_at = datetime('now') WHERE id = ?1",
                                rusqlite::params![aid, &msg],
                            )?;
                            Ok(())
                        });
                        scheduler_failure_reason = Some(msg);
                    } else {
                        let db = app_clone.state::<Database>();
                        let _ = db.with_conn(|conn| {
                            conn.execute(
                                "UPDATE agents SET status = 'failed', updated_at = datetime('now') WHERE id = ?1",
                                rusqlite::params![aid],
                            )?;
                            Ok(())
                        });
                    }
                    "failed"
                }
            };

            let db = app_clone.state::<Database>();

            let _ = db.with_conn(|conn| {
                if task_status == "completed" {
                    queries::complete_task(conn, &tid)
                } else {
                    queries::fail_task(conn, &tid, task_status, scheduler_failure_reason.as_deref())
                }
            });

            let _ = app_clone.emit(
                "task-status-changed",
                TaskStatusChangedPayload {
                    task_id: tid.clone(),
                    from: "running".to_string(),
                    to: task_status.to_string(),
                },
            );

            if task_status == "completed" {
                let wt_manager = WorktreeManager::new(repo_path_owned.clone());
                let commit_msg = format!("[Task] {task_title_owned}");
                match wt_manager.commit_worktree(&aid, &commit_msg) {
                    Ok(Some(hash)) => {
                        tracing::info!("Agent {aid} work committed: {hash}");
                        let _ =
                            db.with_conn(|conn| queries::save_agent_head_commit(conn, &aid, &hash));
                    }
                    Ok(None) => {
                        tracing::info!("Agent {aid} produced no file changes to commit");
                    }
                    Err(e) => {
                        tracing::error!("Failed to commit agent {aid} work: {e}");
                    }
                }

                // 落 actual_files_modified：merge 冲突归因要靠它判断"谁先动了这个
                // 文件"，返工 prompt 也要靠它告诉新一代上一轮碰过哪里。
                // 拿不到 diff 不是错误（分支可能已被清理），跳过即可。
                match wt_manager.get_structured_diff(&aid) {
                    Ok(files) => {
                        let paths: Vec<String> = files.into_iter().map(|f| f.path).collect();
                        let _ = db.with_conn(|conn| {
                            queries::save_task_modified_files(conn, &tid, &paths)
                        });
                    }
                    Err(e) => {
                        tracing::debug!("Cannot capture modified files for task {tid}: {e}");
                    }
                }

                // 评分门禁（返工闭环的另一半）。
                //
                // 老顺序是"先放行下游、再后台打分"：等 evaluator 判定不合格开出
                // defect 时，下游往往已经跑起来了。它们的状态是 `running`，
                // cascade 会把它们连同产出一起作废重跑——白烧一整轮 token。
                //
                // 签了 quality threshold 且开着返工时改成"先打分、再放行"：defect
                // 在下游还是 `pending` 时就落库，cascade 只需重连依赖边，
                // 一个下游节点都不用重跑。
                if Self::evaluator_gate_applies(&tid, &app_clone) {
                    Self::run_evaluator_gate(&aid, &repo_path_owned, &app_clone).await;
                } else {
                    // FM-11: Trigger Evaluator Agent (runs in background, doesn't block)
                    Self::spawn_evaluator(&aid, &repo_path_owned, &app_clone);
                }

                if let Ok(promoted) = db.with_conn(|conn| queries::advance_dependencies(conn, &tid))
                {
                    for promoted_id in promoted {
                        let _ = app_clone.emit(
                            "task-status-changed",
                            TaskStatusChangedPayload {
                                task_id: promoted_id,
                                from: "pending".to_string(),
                                to: "ready".to_string(),
                            },
                        );
                    }
                }
            }

            // Terminal detection + merge is handled exclusively by poll_and_dispatch
            // to avoid race conditions with duplicate merge calls.

            let registry = app_clone.state::<AgentRegistry>();
            registry.remove(&aid);
        });

        Ok(())
    }

    /// FM-15 Phase 3 (FR-09 / FR-11): 从 DB + 配置组装 AgentRunOptions。
    ///
    /// 读取顺序：
    /// 1. tasks.guardrails / guardrail_retry_budget / produces_artifacts / expected_output
    /// 2. config.max_agent_steps / config.agent_timeout_seconds
    fn build_agent_run_options(
        task_id: &str,
        model: String,
        db: &Database,
        app: &tauri::AppHandle,
    ) -> Result<AgentRunOptions> {
        let cfg = app.state::<ConfigManager>().get_config_snapshot();
        // Explicit Merge Node v1：把 kind 一起捞出来，merge 节点要额外注入
        // `CommandPasses { cmd: verify_command }` 作为硬 quality gate。
        let row: (String, i64, String, Option<String>, String) = db.with_conn(|conn| {
            let row = conn
                .query_row(
                    "SELECT guardrails, guardrail_retry_budget, produces_artifacts, expected_output, kind \
                     FROM tasks WHERE id = ?1",
                    rusqlite::params![task_id],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?.unwrap_or_else(|| "[]".to_string()),
                            row.get::<_, i64>(1)?,
                            row.get::<_, Option<String>>(2)?.unwrap_or_else(|| "[]".to_string()),
                            row.get::<_, Option<String>>(3)?,
                            row.get::<_, Option<String>>(4)?.unwrap_or_else(|| "work".to_string()),
                        ))
                    },
                )?;
            Ok(row)
        })?;
        let (guardrails_json, retry_budget, produces_json, expected_output, kind) = row;
        let mut guardrails: Vec<Guardrail> = parse_guardrails(&guardrails_json);

        // Explicit Merge Node v1 Phase B（v1 内联）：merge 节点的 verify gate。
        //
        // 设计：只在 mission 显式配置了 verify_command 时注入 CommandPasses
        // guardrail；否则 merge agent 仍可跑（用 shell_exec 自评，prompt 已经告
        // 知此情形）。**不**为 work 节点注入——避免无意中给所有 task 加 build gate
        // 破坏现有行为。
        if kind == "merge" {
            // 优先级：mission 级 verify_command > AppConfig 全局 merge_verify_command > None。
            // mission 级支持 per-mission 覆盖（v1 还没暴露 UI，预留接口）；全局默认
            // 让用户在 Settings 设一次即可适用所有 mission。
            let mission_id = db
                .with_conn(|conn| queries::get_mission_id_for_task(conn, task_id))
                .ok()
                .flatten();
            let mission_verify = mission_id.as_ref().and_then(|mid| {
                db.with_conn(|conn| queries::get_mission_verify_command(conn, mid))
                    .ok()
                    .flatten()
            });
            let resolved_verify = mission_verify.or_else(|| {
                let s = cfg.merge_verify_command.trim();
                if s.is_empty() {
                    None
                } else {
                    Some(s.to_string())
                }
            });
            if let Some(verify_cmd) = resolved_verify {
                // 300s timeout（merge 场景常涉及 build + test，60s 默认太紧）；
                // working_dir = None 用 agent worktree。
                guardrails.push(Guardrail::CommandPasses {
                    cmd: verify_cmd.clone(),
                    timeout_sec: 300,
                    working_dir: None,
                });
                tracing::info!(
                    task_id = %task_id,
                    verify_len = verify_cmd.len(),
                    "merge task: injected CommandPasses guardrail for verify_command"
                );
            }
        }

        // produces_artifacts JSON → Vec<(local_name, type)>
        let produces: Vec<(String, String)> =
            serde_json::from_str::<serde_json::Value>(&produces_json)
                .ok()
                .and_then(|v| {
                    v.as_array().map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                let name = item.get("local_name").and_then(|v| v.as_str())?;
                                let ty = item.get("type").and_then(|v| v.as_str())?;
                                Some((name.to_string(), ty.to_string()))
                            })
                            .collect()
                    })
                })
                .unwrap_or_default();

        Ok(AgentRunOptions {
            model,
            max_steps: cfg.max_agent_steps,
            timeout_secs: cfg.agent_timeout_seconds,
            guardrails,
            task_contract: None,
            guardrail_retry_budget: retry_budget.max(0) as u32,
            produces,
            expected_output: expected_output.filter(|s| !s.trim().is_empty()),
            // Issue 3: 复用 Default 的 idle_retry_budget。未来如需用户级配置，
            // 这里读 cfg.idle_retry_budget 替换即可。
            idle_retry_budget: crate::agent::engine::AgentRunOptions::default().idle_retry_budget,
            max_output_tokens: cfg.agent_max_output_tokens,
            stream_network_retries: cfg.stream_network_retries,
            stream_initial_retry_delay_ms: cfg.stream_initial_retry_delay_ms,
            // Single-Agent Uplift P0-2 (Phase B): 从 AppConfig plumb 预算。
            // 0 视为 None 关闭，保持向后兼容；非 0 启用 BudgetTracker。
            output_token_budget: if cfg.agent_output_token_budget == 0 {
                None
            } else {
                Some(cfg.agent_output_token_budget)
            },
            // Single-Agent Uplift P1-2 (Phase B): 从 AppConfig plumb fallback 模型。
            // 空字符串视为 None 关闭。**不做**等同主模型校验——用户故意把 fallback
            // 设成主模型本身在错误注入测试场景有用（强制重试当前模型）。engine 里有
            // `fallback_model.as_deref() != Some(current_model)` 守卫避免无意义切换。
            fallback_model: {
                let s = cfg.agent_fallback_model.trim();
                if s.is_empty() {
                    None
                } else {
                    Some(s.to_string())
                }
            },
            fallback_sticky: cfg.agent_fallback_sticky,
            extra_tools: Vec::new(),
        })
    }

    /// FM-15 Phase 2 (FR-07.1): 为 task 准备增量 base 分支并写入冲突记录。
    ///
    /// 返回值含义：
    /// - `Ok(Some(branch))`：成功，agent worktree 应基于该 task-base 分支派生
    /// - `Ok(None)`：该 task 没有已完成的父任务（根任务），无需 base 准备，agent 直接从 main 派生
    /// - `Err(_)`：准备失败（git 操作出错），调用方降级为从 main 派生
    fn build_task_base(
        mission_id: &str,
        task_id: &str,
        wt_manager: &WorktreeManager,
        db: &Database,
        app: &tauri::AppHandle,
    ) -> Result<Option<String>> {
        let parents =
            db.with_conn(|conn| queries::get_completed_parent_tasks_for(conn, task_id))?;
        if parents.is_empty() {
            return Ok(None);
        }

        // 读取 mission 的合并策略（默认 'theirs'，与历史行为一致；'llm_resolve' 在 Phase 3 接 LLM）
        let strategy_str: String = db.with_conn(|conn| {
            let s: Option<String> = conn
                .query_row(
                    "SELECT merge_strategy FROM missions WHERE id = ?1",
                    rusqlite::params![mission_id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .ok()
                .flatten();
            Ok(s.unwrap_or_else(|| "theirs".to_string()))
        })?;
        let strategy = MergeStrategy::from_str(&strategy_str);

        let outcome = wt_manager.prepare_task_base(task_id, &parents, strategy)?;

        // 把每条冲突落库（resolution 字段直接来自 MergeLayer）
        if !outcome.conflicts.is_empty() {
            db.with_conn(|conn| {
                for c in outcome.conflicts.iter() {
                    queries::record_task_base_conflict(
                        conn,
                        task_id,
                        &c.parent_task_id,
                        &c.file_path,
                        c.layer.as_resolution_str(),
                    )?;
                }
                Ok(())
            })?;
        }

        let _ = app.emit(
            "task-base-prepared",
            TaskBasePreparedPayload {
                mission_id: mission_id.to_string(),
                task_id: task_id.to_string(),
                base_branch: outcome.base_branch.clone(),
                parent_count: outcome.parent_summaries.len() as u32,
                conflict_count: outcome.conflicts.len() as u32,
                layer_summary: outcome.layer_summary.as_resolution_str().to_string(),
            },
        );

        tracing::info!(
            "Task {task_id} base ready on '{}' ({} parents, {} conflicts, layer={})",
            outcome.base_branch,
            outcome.parent_summaries.len(),
            outcome.conflicts.len(),
            outcome.layer_summary.as_resolution_str(),
        );

        Ok(Some(outcome.base_branch))
    }

    /// Spawn an Evaluator Agent in the background for a completed coding agent.
    /// Evaluators don't count against max_concurrent_agents (NFR).
    /// Timeout: 30s (BT-05). Duplicate prevention: BT-07.
    fn spawn_evaluator(agent_id: &str, repo_path: &PathBuf, app: &tauri::AppHandle) {
        let aid = agent_id.to_string();
        let rp = repo_path.clone();
        let app_clone = app.clone();
        tokio::spawn(async move {
            Self::run_evaluator(&aid, &rp, &app_clone).await;
        });
    }

    /// [`spawn_evaluator`](Self::spawn_evaluator) 的可 await 版本。
    ///
    /// 拆出来是给评分门禁用的——门禁必须等分数落库才能放行下游，
    /// 而 `spawn_evaluator` 的 `tokio::spawn` 把完成信号丢掉了。
    async fn run_evaluator(agent_id: &str, repo_path: &PathBuf, app: &tauri::AppHandle) {
        let (provider, model) = match build_provider(app) {
            Ok(pm) => pm,
            Err(e) => {
                tracing::error!("Evaluator: cannot build provider for agent {agent_id}: {e}");
                return;
            }
        };

        let db = app.state::<Database>();
        let mission_id =
            match db.with_conn(|conn| queries::get_mission_id_for_agent(conn, agent_id)) {
                Ok(Some(mid)) => mid,
                _ => {
                    tracing::warn!("Evaluator: cannot find mission for agent {agent_id}, skipping");
                    return;
                }
            };

        // 从 config 读 evaluator timeout，默认 600s。
        // 老版本写死 30s，对 reasoning model + 大 diff 输入根本不够（dd68c400 案例）。
        let timeout_secs = app
            .state::<ConfigManager>()
            .get_config_snapshot()
            .evaluator_timeout_seconds;

        let evaluator = EvaluatorAgent::new(provider, model, app.clone());
        let result = tokio::time::timeout(
            tokio::time::Duration::from_secs(timeout_secs),
            evaluator.evaluate(agent_id, &mission_id, repo_path),
        )
        .await;

        match result {
            Ok(Ok(())) => {
                tracing::info!("Evaluator: finished for agent {agent_id}");
            }
            Ok(Err(e)) => {
                tracing::error!("Evaluator: failed for agent {agent_id}: {e}");
            }
            Err(_) => {
                tracing::warn!(
                    "Evaluator: timed out after {timeout_secs}s for agent {agent_id} (BT-05)"
                );
            }
        }
    }

    /// 这个任务的下游是否要等 evaluator 打完分再放行。
    ///
    /// 三个条件缺一不可：mission 签了 quality threshold（否则根本没有"不合格"
    /// 这回事）、返工闭环开着、evaluator 自动触发开着。任何一条不满足就退回
    /// "先放行、后台打分"的老路径——门禁只在它真能省下重跑时才值得付那点延迟。
    fn evaluator_gate_applies(task_id: &str, app: &tauri::AppHandle) -> bool {
        let config = app.state::<ConfigManager>().get_config_snapshot();
        if !(config.enable_rework_loop && config.rework_auto_trigger_evaluator) {
            return false;
        }
        Self::mission_has_quality_contract(app.state::<Database>().inner(), task_id)
    }

    /// 门禁三条件里唯一需要查库的那条：这个任务的 mission 签了 quality threshold 吗。
    ///
    /// 从 [`evaluator_gate_applies`](Self::evaluator_gate_applies) 里拆出来是为了能
    /// 直接测——另外两条是配置开关，读一次快照就完了，真正会出错的是"任务→mission
    /// →合同"这一串查找：任务不存在、mission 没合同、合同还没签，三种情况都必须
    /// 退回不设门禁，而不是把下游卡住等一个永远不会来的分数。
    fn mission_has_quality_contract(db: &Database, task_id: &str) -> bool {
        db.with_conn(|conn| {
            let Some(mission_id) = queries::get_mission_id_for_task(conn, task_id)? else {
                return Ok(false);
            };
            Ok(queries::get_contract_quality_threshold(conn, &mission_id)?.is_some())
        })
        .unwrap_or(false)
    }

    /// 阻塞式跑一遍 evaluator，外层再套一道硬超时。
    ///
    /// [`run_evaluator`](Self::run_evaluator) 内部已经给 `evaluate` 套了超时，
    /// 这层是防它之外的环节（provider 构造、DB、事件 emit）意外挂住。
    /// **超时必须无条件返回**——评分挂掉最多是漏一次返工，卡死 mission 是灾难。
    async fn run_evaluator_gate(agent_id: &str, repo_path: &PathBuf, app: &tauri::AppHandle) {
        let inner_secs = app
            .state::<ConfigManager>()
            .get_config_snapshot()
            .evaluator_timeout_seconds;
        // 比内层多给 60s 收尾余量：正常情况下永远是内层先超时。
        let gate_secs = inner_secs.saturating_add(60);

        let db = app.state::<Database>();
        if Self::gate_scoring_with_timeout(
            db.inner(),
            agent_id,
            gate_secs,
            Self::run_evaluator(agent_id, repo_path, app),
        )
        .await
        {
            tracing::warn!(
                "Evaluator gate: hard timeout after {gate_secs}s for agent {agent_id}; \
                 releasing downstream unconditionally"
            );
        }
    }

    /// 门禁的超时骨架：跑 `scoring`，超时就无条件放行，并留一条 `system_hint`
    /// 说明这次放行没有分数背书。返回是否超时。
    ///
    /// 只要 `&Database` 而不是 `&AppHandle`，是为了这条分支能被真的测到——
    /// "评分挂住把整个 mission 拖死"是返工闭环里最贵的失败模式（用户看到的是
    /// 一个永远停在 99% 的 mission，没有任何报错），却也最难在真机上复现。
    /// 拿不到测试覆盖的兜底逻辑等于没有兜底。
    async fn gate_scoring_with_timeout<F>(
        db: &Database,
        agent_id: &str,
        gate_secs: u64,
        scoring: F,
    ) -> bool
    where
        F: std::future::Future<Output = ()>,
    {
        if tokio::time::timeout(tokio::time::Duration::from_secs(gate_secs), scoring)
            .await
            .is_ok()
        {
            return false;
        }

        let _ = db.with_conn(|conn| {
            queries::insert_event_with_meta(
                conn,
                &format!("evt-{}", uuid::Uuid::new_v4()),
                agent_id,
                0,
                "system_hint",
                "Quality gate timed out; downstream tasks were released without an evaluator score.",
                Some(
                    &serde_json::json!({
                        "kind": "evaluator_gate_timeout",
                        "timeoutSeconds": gate_secs,
                    })
                    .to_string(),
                ),
            )
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::delivery::{DeliveryStatus, MissionDeliverySnapshot};
    use rusqlite::params;

    fn insert_terminal_mission(db: &Database, mission_id: &str, status: &str) {
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO missions (id, title, description, status) VALUES (?1, 'Terminal Mission', 'Build delivery', ?2)",
                params![mission_id, status],
            )?;
            conn.execute(
                "INSERT INTO tasks (id, mission_id, title, description, status) VALUES (?1, ?2, 'Terminal Task', 'Produce output', ?3)",
                params![format!("{mission_id}-task"), mission_id, status],
            )?;
            Ok(())
        })
        .expect("seed terminal mission");
    }

    #[test]
    fn terminal_delivery_side_effect_persists_failed_snapshot_before_status_emit() {
        let db = Database::open_in_memory().expect("open in-memory db");
        insert_terminal_mission(&db, "mission-failed", "failed");

        let action = Scheduler::run_terminal_delivery_side_effects(&db, "mission-failed", "failed");

        assert!(!action.spawn_merge);
        let row = db
            .with_conn(|conn| queries::get_mission_delivery(conn, "mission-failed"))
            .expect("read mission delivery")
            .expect("failed terminal delivery is persisted synchronously");
        assert_eq!(row.generation_status, "degraded");
        let snapshot: MissionDeliverySnapshot =
            serde_json::from_str(&row.snapshot_json).expect("snapshot parses");
        assert_eq!(snapshot.status, DeliveryStatus::Failed);
    }

    #[test]
    fn terminal_delivery_side_effect_persists_completed_snapshot_and_requests_merge() {
        let db = Database::open_in_memory().expect("open in-memory db");
        insert_terminal_mission(&db, "mission-completed", "completed");

        let action =
            Scheduler::run_terminal_delivery_side_effects(&db, "mission-completed", "completed");

        assert!(action.spawn_merge);
        let row = db
            .with_conn(|conn| queries::get_mission_delivery(conn, "mission-completed"))
            .expect("read mission delivery")
            .expect("completed terminal delivery is persisted before merge spawn");
        assert_eq!(row.generation_status, "degraded");
        let snapshot: MissionDeliverySnapshot =
            serde_json::from_str(&row.snapshot_json).expect("snapshot parses");
        assert_eq!(snapshot.status, DeliveryStatus::CompletedWithWarnings);
    }

    // ---- 返工归因（迁移 044）----

    fn owner(task_id: &str, files: &[&str]) -> (String, Vec<String>) {
        (
            task_id.to_string(),
            files.iter().map(|f| f.to_string()).collect(),
        )
    }

    fn paths(list: &[&str]) -> Vec<String> {
        list.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn conflict_is_attributed_to_the_earliest_task_that_touched_the_file() {
        // owners 按 completed_at 升序：A 先落地 lib.rs，B 后来也改了它。
        // 规则要求归给 A——先落地方是基线，后来者才该在它之上重做。
        let owners = vec![
            owner("A", &["src/lib.rs", "src/util.rs"]),
            owner("B", &["src/lib.rs"]),
        ];

        let grouped =
            Scheduler::group_conflict_attributions(&owners, &paths(&["src/lib.rs"]), &[]);

        assert_eq!(grouped.len(), 1);
        let (severity, files) = grouped.get("A").expect("attributed to earliest writer");
        assert_eq!(*severity, "blocking");
        assert_eq!(files, &paths(&["src/lib.rs"]));
    }

    #[test]
    fn unattributable_conflict_falls_back_to_latest_task_as_major() {
        // 没人声明改过 mystery.rs（actual_files_modified 没落上是常态），
        // 归给最晚完成者兜底，但降级 major——证据不足以独占一个 wave。
        let owners = vec![owner("A", &["src/a.rs"]), owner("B", &["src/b.rs"])];

        let grouped =
            Scheduler::group_conflict_attributions(&owners, &paths(&["src/mystery.rs"]), &[]);

        let (severity, files) = grouped.get("B").expect("falls back to latest");
        assert_eq!(*severity, "major");
        assert_eq!(files, &paths(&["src/mystery.rs"]));
    }

    #[test]
    fn multiple_conflicts_on_one_target_collapse_into_a_single_entry() {
        // 一个 target 多个冲突文件只开一条 defect——否则一次 merge 就能
        // 把 5 个 wave 预算烧光。
        let owners = vec![owner("A", &["src/a.rs", "src/b.rs", "src/c.rs"])];

        let grouped = Scheduler::group_conflict_attributions(
            &owners,
            &paths(&["src/a.rs", "src/b.rs", "src/c.rs"]),
            &[],
        );

        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped["A"].1.len(), 3);
    }

    #[test]
    fn blocking_evidence_upgrades_a_target_already_marked_major() {
        // B 先因为无法归因的 mystery.rs 被记 major，随后 own.rs 确凿归到它头上。
        // 最终必须是 blocking——只要有一条硬证据就按硬证据算。
        let owners = vec![owner("A", &["src/a.rs"]), owner("B", &["src/own.rs"])];

        let grouped = Scheduler::group_conflict_attributions(
            &owners,
            &paths(&["src/mystery.rs", "src/own.rs"]),
            &[],
        );

        assert_eq!(grouped["B"].0, "blocking");
        assert_eq!(grouped["B"].1.len(), 2);
    }

    #[test]
    fn merge_hard_failure_is_always_blocking_on_its_own_task() {
        let owners = vec![owner("A", &["src/a.rs"])];

        let grouped =
            Scheduler::group_conflict_attributions(&owners, &[], &["C".to_string()]);

        assert_eq!(grouped["C"].0, "blocking");
        assert!(grouped["C"].1.is_empty());
    }

    #[test]
    fn no_conflicts_and_no_failures_produce_no_attributions() {
        let owners = vec![owner("A", &["src/a.rs"])];
        assert!(Scheduler::group_conflict_attributions(&owners, &[], &[]).is_empty());
    }

    #[test]
    fn empty_frontier_drops_unattributable_conflicts_instead_of_panicking() {
        // owners 为空时 `last()` 是 None——必须跳过而不是 unwrap。
        assert!(
            Scheduler::group_conflict_attributions(&[], &paths(&["src/x.rs"]), &[]).is_empty()
        );
    }

    // =================================================================
    // AC-5：评分门禁
    // =================================================================

    /// mission + task + agent 一条龙。`agent_events` 有指向 `agents` 的外键，
    /// 门禁超时要写 `system_hint`，少了 agent 行插入会静默失败（`with_conn`
    /// 的错被 `let _ =` 吃掉），测试就会变成"什么都没断言"。
    fn seed_gate_fixture(db: &Database, mission_id: &str, threshold: Option<f64>) {
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO missions (id, title, description, status)
                 VALUES (?1, 'Gate Mission', 'Ship it', 'running')",
                params![mission_id],
            )?;
            conn.execute(
                "INSERT INTO tasks (id, mission_id, title, description, status)
                 VALUES (?1, ?2, 'Gate Task', 'Do work', 'completed')",
                params![format!("{mission_id}-task"), mission_id],
            )?;
            conn.execute(
                "INSERT INTO agents (id, name, task_id, status)
                 VALUES (?1, 'gate-agent', ?2, 'completed')",
                params![format!("{mission_id}-agent"), format!("{mission_id}-task")],
            )?;
            if let Some(t) = threshold {
                conn.execute(
                    "INSERT INTO mission_contracts (id, mission_id, status, quality_threshold)
                     VALUES (?1, ?2, 'signed', ?3)",
                    params![format!("{mission_id}-contract"), mission_id, t],
                )?;
            }
            Ok(())
        })
        .expect("seed gate fixture");
    }

    fn gate_timeout_hints(db: &Database, agent_id: &str) -> Vec<String> {
        db.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT COALESCE(meta, '') FROM agent_events
                 WHERE agent_id = ?1 AND kind = 'system_hint' ORDER BY created_at",
            )?;
            let rows = stmt
                .query_map(params![agent_id], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .expect("read hints")
    }

    /// AC-5 后半：评分挂住时门禁必须无条件放行，并留下痕迹。
    ///
    /// 这条比"打低分要开 defect"重要得多。漏一次返工只是少修一个 bug；门禁不放行
    /// 则整个 mission 永远停在最后一个节点上，没有报错、没有超时提示，用户唯一
    /// 能做的是杀进程。所以超时路径必须（a）真的返回（b）留下一条能解释"为什么
    /// 这次合并没有评分"的 hint。
    #[tokio::test]
    async fn evaluator_gate_releases_downstream_when_scoring_hangs() {
        let db = Database::open_in_memory().expect("open in-memory db");
        seed_gate_fixture(&db, "m-hang", Some(7.0));

        // 永不完成的评分 + 0 秒预算 = 立刻走超时分支。
        let timed_out = Scheduler::gate_scoring_with_timeout(
            &db,
            "m-hang-agent",
            0,
            std::future::pending::<()>(),
        )
        .await;

        assert!(timed_out, "a hung evaluator must not hold the gate");
        let hints = gate_timeout_hints(&db, "m-hang-agent");
        assert_eq!(hints.len(), 1, "timeout must leave exactly one hint");
        assert!(
            hints[0].contains("evaluator_gate_timeout"),
            "hint must be machine-identifiable, got {}",
            hints[0]
        );
    }

    /// 正常路径不能留超时痕迹——否则 UI 上每个任务都挂一条"未评分"的警告，
    /// 真的超时那次就淹没在噪声里了。
    #[tokio::test]
    async fn evaluator_gate_is_silent_when_scoring_finishes_in_time() {
        let db = Database::open_in_memory().expect("open in-memory db");
        seed_gate_fixture(&db, "m-ok", Some(7.0));

        let timed_out =
            Scheduler::gate_scoring_with_timeout(&db, "m-ok-agent", 60, async {}).await;

        assert!(!timed_out);
        assert!(gate_timeout_hints(&db, "m-ok-agent").is_empty());
    }

    /// AC-5 前半的可测部分：门禁只对签了 quality threshold 的 mission 生效。
    ///
    /// 三种"没有门禁"的情况都得退回后台打分，而不是卡住下游：任务不存在、
    /// mission 没合同、合同没签。最后一种最容易写错——`get_contract_quality_threshold`
    /// 带 `status = 'signed'` 过滤，草稿合同上的阈值不算数。
    #[test]
    fn gate_engages_only_for_missions_with_a_signed_quality_threshold() {
        let db = Database::open_in_memory().expect("open in-memory db");

        seed_gate_fixture(&db, "m-signed", Some(7.0));
        assert!(Scheduler::mission_has_quality_contract(&db, "m-signed-task"));

        seed_gate_fixture(&db, "m-nocontract", None);
        assert!(!Scheduler::mission_has_quality_contract(
            &db,
            "m-nocontract-task"
        ));

        seed_gate_fixture(&db, "m-draft", None);
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO mission_contracts (id, mission_id, status, quality_threshold)
                 VALUES ('c-draft', 'm-draft', 'drafting', 9.0)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(
            !Scheduler::mission_has_quality_contract(&db, "m-draft-task"),
            "an unsigned contract must not arm the gate"
        );

        assert!(!Scheduler::mission_has_quality_contract(&db, "no-such-task"));
    }
}
