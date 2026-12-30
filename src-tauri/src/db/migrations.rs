use anyhow::Result;
use rusqlite::Connection;

const MIGRATIONS: &[(&str, &str)] = &[
    (
        "001_initial",
        r#"
        CREATE TABLE IF NOT EXISTS missions (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'draft'
                CHECK (status IN ('draft', 'planned', 'running', 'completed', 'failed')),
            total_cost_usd REAL NOT NULL DEFAULT 0.0,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE TABLE IF NOT EXISTS tasks (
            id TEXT PRIMARY KEY,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            title TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'pending'
                CHECK (status IN ('pending', 'ready', 'running', 'completed', 'failed', 'cancelled')),
            complexity TEXT NOT NULL DEFAULT 'medium'
                CHECK (complexity IN ('low', 'medium', 'high')),
            assigned_agent_id TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            completed_at TEXT
        );

        CREATE TABLE IF NOT EXISTS task_dependencies (
            task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            depends_on TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            PRIMARY KEY (task_id, depends_on)
        );

        CREATE TABLE IF NOT EXISTS agents (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            task_id TEXT REFERENCES tasks(id),
            status TEXT NOT NULL DEFAULT 'idle'
                CHECK (status IN ('idle', 'running', 'completed', 'failed', 'cancelled')),
            worktree_path TEXT,
            current_step INTEGER NOT NULL DEFAULT 0,
            total_steps INTEGER,
            tokens_used INTEGER NOT NULL DEFAULT 0,
            cost_usd REAL NOT NULL DEFAULT 0.0,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE TABLE IF NOT EXISTS agent_events (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            kind TEXT NOT NULL
                CHECK (kind IN ('llm_call', 'tool_use', 'tool_result', 'checkpoint', 'error', 'message')),
            content TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_agent_events_agent ON agent_events(agent_id, created_at);

        CREATE TABLE IF NOT EXISTS cost_records (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            task_id TEXT REFERENCES tasks(id),
            model TEXT NOT NULL,
            input_tokens INTEGER NOT NULL DEFAULT 0,
            output_tokens INTEGER NOT NULL DEFAULT 0,
            cost_usd REAL NOT NULL DEFAULT 0.0,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_cost_records_agent ON cost_records(agent_id);
        "#,
    ),
    (
        "002_engine_hardening",
        r#"
        PRAGMA foreign_keys=OFF;

        CREATE TABLE agent_events_new (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            step INTEGER NOT NULL DEFAULT 0,
            kind TEXT NOT NULL
                CHECK (kind IN ('llm_call', 'tool_use', 'tool_result', 'checkpoint', 'error', 'message', 'status_change')),
            content TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        INSERT INTO agent_events_new (id, agent_id, kind, content, created_at)
            SELECT id, agent_id, kind, content, created_at FROM agent_events;

        DROP TABLE agent_events;
        ALTER TABLE agent_events_new RENAME TO agent_events;

        CREATE INDEX IF NOT EXISTS idx_agent_events_agent ON agent_events(agent_id, created_at);

        PRAGMA foreign_keys=ON;
        "#,
    ),
    (
        "003_review_event_kind",
        r#"
        PRAGMA foreign_keys=OFF;

        CREATE TABLE agent_events_new (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            step INTEGER NOT NULL DEFAULT 0,
            kind TEXT NOT NULL
                CHECK (kind IN ('llm_call', 'tool_use', 'tool_result', 'checkpoint', 'error', 'message', 'status_change', 'review')),
            content TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        INSERT INTO agent_events_new (id, agent_id, step, kind, content, created_at)
            SELECT id, agent_id, step, kind, content, created_at FROM agent_events;

        DROP TABLE agent_events;
        ALTER TABLE agent_events_new RENAME TO agent_events;

        CREATE INDEX IF NOT EXISTS idx_agent_events_agent ON agent_events(agent_id, created_at);

        PRAGMA foreign_keys=ON;
        "#,
    ),
    (
        "004_agent_commit_hashes",
        r#"
        ALTER TABLE agents ADD COLUMN base_commit_hash TEXT;
        ALTER TABLE agents ADD COLUMN head_commit_hash TEXT;
        "#,
    ),
    (
        "005_agent_notes",
        r#"
        CREATE TABLE IF NOT EXISTS agent_notes (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            content TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'queued'
                CHECK (status IN ('queued', 'applied', 'expired')),
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            applied_at TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_agent_notes_agent ON agent_notes(agent_id, status);
        "#,
    ),
    (
        "006_agent_notes_mission_scope",
        r#"
        ALTER TABLE agent_notes ADD COLUMN mission_id TEXT;
        "#,
    ),
    (
        "007_mission_directives",
        r#"
        ALTER TABLE missions ADD COLUMN directives TEXT NOT NULL DEFAULT '';
        "#,
    ),
    (
        "008_mission_repo_path",
        r#"
        ALTER TABLE missions ADD COLUMN repo_path TEXT;
        "#,
    ),
    (
        "009_preflight_contract",
        r#"
        PRAGMA foreign_keys=OFF;

        CREATE TABLE missions_new (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'draft'
                CHECK (status IN ('draft', 'preflight', 'planned', 'running', 'completed', 'failed')),
            total_cost_usd REAL NOT NULL DEFAULT 0.0,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now')),
            directives TEXT NOT NULL DEFAULT '',
            repo_path TEXT
        );

        INSERT INTO missions_new (id, title, description, status, total_cost_usd, created_at, updated_at, directives, repo_path)
            SELECT id, title, description, status, total_cost_usd, created_at, updated_at, directives, repo_path FROM missions;

        DROP TABLE missions;
        ALTER TABLE missions_new RENAME TO missions;

        CREATE TABLE IF NOT EXISTS mission_contracts (
            id TEXT PRIMARY KEY,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            status TEXT NOT NULL DEFAULT 'drafting'
                CHECK (status IN ('drafting', 'signed')),
            budget_usd REAL,
            quality_threshold REAL,
            max_duration_hours REAL,
            signed_at TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE TABLE IF NOT EXISTS contract_items (
            id TEXT PRIMARY KEY,
            contract_id TEXT NOT NULL REFERENCES mission_contracts(id) ON DELETE CASCADE,
            section TEXT NOT NULL
                CHECK (section IN ('scope', 'constraints', 'exclusions', 'assumptions')),
            text TEXT NOT NULL,
            source TEXT NOT NULL DEFAULT 'user'
                CHECK (source IN ('user', 'agent')),
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE TABLE IF NOT EXISTS preflight_sessions (
            id TEXT PRIMARY KEY,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            mode TEXT NOT NULL DEFAULT 'scenario_walk'
                CHECK (mode IN ('scenario_walk', 'devils_advocate', 'risk_highlighter')),
            messages TEXT NOT NULL DEFAULT '[]',
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        PRAGMA foreign_keys=ON;
        "#,
    ),
    (
        "010_belief_state",
        r#"
        ALTER TABLE preflight_sessions ADD COLUMN belief_state TEXT NOT NULL DEFAULT '{}';
        ALTER TABLE preflight_sessions ADD COLUMN convergence_score REAL NOT NULL DEFAULT 0.0;
        ALTER TABLE preflight_sessions ADD COLUMN phase TEXT NOT NULL DEFAULT 'exploring'
            CHECK (phase IN ('exploring', 'narrowing', 'confirming', 'ready_to_sign'));
        "#,
    ),
    (
        "011_decision_log",
        r#"
        CREATE TABLE IF NOT EXISTS decision_log (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL REFERENCES preflight_sessions(id) ON DELETE CASCADE,
            round INTEGER NOT NULL,
            decision_type TEXT NOT NULL CHECK (decision_type IN ('confirmed', 'rejected', 'inferred', 'revised', 'skipped')),
            description TEXT NOT NULL,
            rationale TEXT NOT NULL DEFAULT '',
            alternatives TEXT NOT NULL DEFAULT '[]',
            contract_item_id TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_decision_log_session ON decision_log(session_id);
        "#,
    ),
    (
        "012_compaction",
        r#"
        ALTER TABLE preflight_sessions ADD COLUMN compacted_at INTEGER;
        ALTER TABLE preflight_sessions ADD COLUMN compaction_summary TEXT;
        ALTER TABLE preflight_sessions ADD COLUMN last_input_tokens INTEGER;
        ALTER TABLE preflight_sessions ADD COLUMN last_output_tokens INTEGER;
        ALTER TABLE preflight_sessions ADD COLUMN cumulative_input_tokens INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE preflight_sessions ADD COLUMN cumulative_output_tokens INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE preflight_sessions ADD COLUMN compaction_failures INTEGER NOT NULL DEFAULT 0;
        "#,
    ),
    (
        "013_evaluator",
        r#"
        CREATE TABLE IF NOT EXISTS evaluator_reviews (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            overall_score REAL NOT NULL DEFAULT 0.0,
            summary TEXT NOT NULL DEFAULT '',
            contract_compliance TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE TABLE IF NOT EXISTS evaluator_annotations (
            id TEXT PRIMARY KEY,
            review_id TEXT NOT NULL REFERENCES evaluator_reviews(id) ON DELETE CASCADE,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            file_path TEXT NOT NULL,
            line_number INTEGER NOT NULL,
            type TEXT NOT NULL
                CHECK (type IN ('bug', 'style', 'performance', 'security', 'suggestion')),
            severity TEXT NOT NULL DEFAULT 'info'
                CHECK (severity IN ('error', 'warning', 'info')),
            status TEXT NOT NULL DEFAULT 'open'
                CHECK (status IN ('open', 'auto_fixed', 'revision_requested', 'dismissed')),
            message TEXT NOT NULL,
            suggestion TEXT,
            auto_fixable INTEGER NOT NULL DEFAULT 0,
            original_code TEXT,
            fixed_code TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_evaluator_reviews_agent ON evaluator_reviews(agent_id);
        CREATE INDEX IF NOT EXISTS idx_evaluator_annotations_review ON evaluator_annotations(review_id);
        CREATE INDEX IF NOT EXISTS idx_evaluator_annotations_agent ON evaluator_annotations(agent_id);
        CREATE INDEX IF NOT EXISTS idx_evaluator_annotations_file ON evaluator_annotations(agent_id, file_path);
        "#,
    ),
    // FM-15 v2.2 Slice 1: tasks 新字段（S1 范围内只加 Planner Loop 必需字段；
    // artifact/file_hints/guardrail/incremental-worktree 等列在 S3/S4 通过后续迁移补齐）
    // 注：missions.repo_path 已由 008_mission_repo_path 添加，此处不重复
    (
        "014_fm15_s1_tasks_role",
        r#"
        ALTER TABLE tasks ADD COLUMN role TEXT NOT NULL DEFAULT 'implementer';
        ALTER TABLE tasks ADD COLUMN expected_output TEXT NOT NULL DEFAULT '';
        "#,
    ),
    // FM-15 v2.2 Slice 1: planner_sessions / planner_steps （Pre-flight 共用预留 kind/contract_id 列）
    (
        "015_fm15_s1_planner_loop",
        r#"
        CREATE TABLE IF NOT EXISTS planner_sessions (
            id TEXT PRIMARY KEY,
            mission_id TEXT REFERENCES missions(id) ON DELETE CASCADE,
            kind TEXT NOT NULL DEFAULT 'planner'
                CHECK (kind IN ('planner', 'preflight')),
            contract_id TEXT,
            repo_path TEXT NOT NULL,
            description TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'running'
                CHECK (status IN ('running', 'completed', 'failed', 'cancelled')),
            total_steps INTEGER NOT NULL DEFAULT 0,
            total_tokens INTEGER NOT NULL DEFAULT 0,
            error_message TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            completed_at TEXT
        );

        CREATE INDEX IF NOT EXISTS idx_planner_sessions_mission ON planner_sessions(mission_id);
        CREATE INDEX IF NOT EXISTS idx_planner_sessions_kind ON planner_sessions(kind);

        CREATE TABLE IF NOT EXISTS planner_steps (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL REFERENCES planner_sessions(id) ON DELETE CASCADE,
            step_no INTEGER NOT NULL,
            kind TEXT NOT NULL
                CHECK (kind IN ('tool_call', 'tool_result', 'thinking', 'text')),
            tool_name TEXT,
            tool_args TEXT,
            tool_result TEXT,
            text_content TEXT,
            tokens_used INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_planner_steps_session ON planner_steps(session_id, step_no);
        "#,
    ),
    // FM-15 v2.2 Slice 2 (FR-18): Mission 创建必须声明 repo_origin（from_scratch / from_existing）。
    // 旧 mission 没有该字段 → 允许 NULL，作为「legacy」兜底；新建 mission 必填，
    // create_mission 命令负责拒绝缺失值。
    (
        "016_fm15_s2_mission_repo_origin",
        r#"
        ALTER TABLE missions ADD COLUMN repo_origin TEXT
            CHECK (repo_origin IS NULL OR repo_origin IN ('from_scratch', 'from_existing'));
        "#,
    ),
    // FM-15 v2.2 Slice 3 (S3-1):
    // - tasks 扩展 FR-04 字段（additional_skills / file_scope_hints / consumes_artifacts /
    //   produces_artifacts / guardrails / *_branch / completion_summary 等），全部 NOT NULL DEFAULT
    //   以保持向后兼容。
    // - task_dependencies 增加 artifact_refs（FR-04 边语义）。
    // - 新增 artifacts 表（FR-03）；S3 阶段只用「declare-only」即 `publish_artifact` 工具，
    //   实际 file 校验留待 Phase 3 guardrail。
    // - 新增 planner_session_fetch_grants 表（FR-05.6 single-session 临时白名单）。
    (
        "017_fm15_s3_artifacts_skills_fetch",
        r#"
        ALTER TABLE tasks ADD COLUMN additional_skills TEXT NOT NULL DEFAULT '[]';
        ALTER TABLE tasks ADD COLUMN file_scope_hints TEXT NOT NULL DEFAULT '{"definite":[],"possible":[]}';
        ALTER TABLE tasks ADD COLUMN consumes_artifacts TEXT NOT NULL DEFAULT '[]';
        ALTER TABLE tasks ADD COLUMN produces_artifacts TEXT NOT NULL DEFAULT '[]';
        ALTER TABLE tasks ADD COLUMN guardrails TEXT NOT NULL DEFAULT '[]';
        ALTER TABLE tasks ADD COLUMN guardrail_retry_budget INTEGER NOT NULL DEFAULT 3;
        ALTER TABLE tasks ADD COLUMN guardrail_retry_count INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE tasks ADD COLUMN actual_files_modified TEXT NOT NULL DEFAULT '[]';
        ALTER TABLE tasks ADD COLUMN completion_summary TEXT;
        ALTER TABLE tasks ADD COLUMN merge_strategy_hint TEXT;
        ALTER TABLE tasks ADD COLUMN agent_branch TEXT;

        ALTER TABLE task_dependencies ADD COLUMN artifact_refs TEXT NOT NULL DEFAULT '[]';

        CREATE TABLE IF NOT EXISTS artifacts (
            id TEXT PRIMARY KEY,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            producer_task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            type TEXT NOT NULL
                CHECK (type IN ('design_doc','api_spec','schema','code_module','test_module','config','docs','report')),
            local_name TEXT NOT NULL,
            summary TEXT NOT NULL DEFAULT '',
            file_paths TEXT NOT NULL DEFAULT '[]',
            published INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        CREATE INDEX IF NOT EXISTS idx_artifacts_mission ON artifacts(mission_id);
        CREATE INDEX IF NOT EXISTS idx_artifacts_producer ON artifacts(producer_task_id);

        CREATE TABLE IF NOT EXISTS planner_session_fetch_grants (
            session_id TEXT NOT NULL REFERENCES planner_sessions(id) ON DELETE CASCADE,
            domain TEXT NOT NULL,
            granted_at TEXT NOT NULL DEFAULT (datetime('now')),
            PRIMARY KEY (session_id, domain)
        );
        "#,
    ),
    // FM-15 Phase 2 (FR-07 / FR-08 / FR-12 / FR-13): 增量 worktree + 三层合并 + 主分支检测。
    //
    // 一次性把 Phase 2 全部 schema 落地（避免 S1/S2/S3 各自 migration 颗粒度过细）：
    // - missions.main_branch         : 主分支名（NULL = 启动时探测后回填）— FR-12
    // - missions.use_incremental_worktree : 兼容性开关，默认 1（开启），可在创建时关闭走旧逻辑 — FR-07.6
    // - missions.merge_strategy      : 合并策略默认值，'theirs' | 'ours' | 'llm_resolve'；
    //                                  Phase 2 只实现 L1+L2，'llm_resolve' 在 Phase 3 接 LLM 解冲突
    // - task_base_conflicts          : 增量 worktree 构建 base 时的冲突记录 — FR-07.1
    // - merge_records                : 三层合并最终决策与降级原因 — FR-08.3
    (
        "018_fm15_p2_incremental_worktree",
        r#"
        ALTER TABLE missions ADD COLUMN main_branch TEXT;
        ALTER TABLE missions ADD COLUMN use_incremental_worktree INTEGER NOT NULL DEFAULT 1;
        ALTER TABLE missions ADD COLUMN merge_strategy TEXT NOT NULL DEFAULT 'theirs'
            CHECK (merge_strategy IN ('theirs','ours','llm_resolve'));

        CREATE TABLE IF NOT EXISTS task_base_conflicts (
            task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            parent_task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            file_path TEXT NOT NULL,
            resolution TEXT NOT NULL
                CHECK (resolution IN ('auto','heuristic_theirs','llm_resolved','llm_failed_fallback')),
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            PRIMARY KEY (task_id, parent_task_id, file_path)
        );
        CREATE INDEX IF NOT EXISTS idx_task_base_conflicts_task ON task_base_conflicts(task_id);

        CREATE TABLE IF NOT EXISTS merge_records (
            id TEXT PRIMARY KEY,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            source_branch TEXT NOT NULL,
            target_branch TEXT NOT NULL,
            strategy_attempted TEXT NOT NULL,
            final_strategy TEXT NOT NULL,
            conflicted_files TEXT NOT NULL DEFAULT '[]',
            llm_resolution_succeeded INTEGER,
            build_passed_after_llm INTEGER,
            fallback_reason TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        CREATE INDEX IF NOT EXISTS idx_merge_records_mission ON merge_records(mission_id);
        "#,
    ),
    // FM-15 v2.2 P4-S5 — Follow-up Chat & follow-up missions：
    // - missions.parent_mission_id : 子 mission 关联（FR-15.4）
    // - mission_chats              : Chat 会话持久化（FR-15.1, FR-15.6）
    (
        "019_fm15_p4_chat_followup",
        r#"
        ALTER TABLE missions ADD COLUMN parent_mission_id TEXT
            REFERENCES missions(id) ON DELETE SET NULL;
        CREATE INDEX IF NOT EXISTS idx_missions_parent ON missions(parent_mission_id);

        CREATE TABLE IF NOT EXISTS mission_chats (
            id TEXT PRIMARY KEY,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            role TEXT NOT NULL CHECK (role IN ('user','assistant','system')),
            content TEXT NOT NULL,
            tool_calls TEXT,
            artifact_refs TEXT,
            proposed_followup_mission_id TEXT REFERENCES missions(id) ON DELETE SET NULL,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        CREATE INDEX IF NOT EXISTS idx_mission_chats_mission
            ON mission_chats(mission_id, created_at);
        "#,
    ),
    // FM-15 follow-up — 失败诊断可视化：让 task 自带最近一次失败原因 + 时间，
    // 前端 DAG / TaskDetailPanel 可直接 hover 看失败信息，避免再去翻 agent_events。
    // - tasks.last_error    : 最近一次失败原因（含分类前缀，如 "timeout: …" / "guardrail: …"）
    // - tasks.last_failed_at: 最近一次失败时间（UTC ISO8601）
    (
        "020_fm15_followup_task_last_error",
        r#"
        ALTER TABLE tasks ADD COLUMN last_error TEXT;
        ALTER TABLE tasks ADD COLUMN last_failed_at TEXT;
        "#,
    ),
    // FM-14 Approval Queue — 统一审批队列。
    //
    // 收编三类已存在的「审批语义」（fetch_url 域名确认 / followup mission 升级 /
    // chat agent commit 阈值），并新增两类（tool 拦截 / budget 超限）。所有审批请求
    // 走同一张表，前端用同一个 ApprovalQueue UI 展示。
    //
    // - agents.status 加 'waiting_approval'：SQLite 不支持 ALTER CHECK，必须重建表
    //   （仿 009_preflight_contract 模式）。
    // - approval_requests 通用化：kind 区分类别，payload 是各自结构化 JSON。
    //   - source 关联：agent_id / planner_session_id / chat_message_id 三选一非空
    //   - decision_note: 用户 reject 时填的解释，会自动 inject 到 agent 上下文
    //   - decided_by: 'user' | 'auto_threshold' | 'auto_expire' 用于审计与 FM-13 异常检测
    //   - expires_at: 写入时计算 = created_at + approval_timeout_seconds（默认 600s）
    (
        "021_fm14_approval_queue",
        r#"
        PRAGMA foreign_keys=OFF;

        CREATE TABLE agents_new (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            task_id TEXT REFERENCES tasks(id),
            status TEXT NOT NULL DEFAULT 'idle'
                CHECK (status IN ('idle', 'running', 'completed', 'failed', 'cancelled', 'waiting_approval')),
            worktree_path TEXT,
            current_step INTEGER NOT NULL DEFAULT 0,
            total_steps INTEGER,
            tokens_used INTEGER NOT NULL DEFAULT 0,
            cost_usd REAL NOT NULL DEFAULT 0.0,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now')),
            base_commit_hash TEXT,
            head_commit_hash TEXT
        );

        INSERT INTO agents_new (
            id, name, task_id, status, worktree_path, current_step, total_steps,
            tokens_used, cost_usd, created_at, updated_at, base_commit_hash, head_commit_hash
        )
        SELECT
            id, name, task_id, status, worktree_path, current_step, total_steps,
            tokens_used, cost_usd, created_at, updated_at, base_commit_hash, head_commit_hash
        FROM agents;

        DROP TABLE agents;
        ALTER TABLE agents_new RENAME TO agents;

        PRAGMA foreign_keys=ON;

        CREATE TABLE IF NOT EXISTS approval_requests (
            id TEXT PRIMARY KEY,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            kind TEXT NOT NULL
                CHECK (kind IN ('tool', 'fetch', 'escalation', 'budget', 'chat_commit')),
            agent_id TEXT REFERENCES agents(id) ON DELETE CASCADE,
            planner_session_id TEXT REFERENCES planner_sessions(id) ON DELETE CASCADE,
            chat_message_id TEXT REFERENCES mission_chats(id) ON DELETE CASCADE,
            title TEXT NOT NULL,
            payload TEXT NOT NULL DEFAULT '{}',
            reason TEXT NOT NULL DEFAULT '',
            context_summary TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'pending'
                CHECK (status IN ('pending', 'approved', 'rejected', 'expired', 'cancelled')),
            decision_note TEXT,
            decided_by TEXT
                CHECK (decided_by IS NULL OR decided_by IN ('user', 'auto_threshold', 'auto_expire')),
            resolved_at TEXT,
            expires_at TEXT NOT NULL,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_approval_pending
            ON approval_requests(status, expires_at)
            WHERE status = 'pending';
        CREATE INDEX IF NOT EXISTS idx_approval_mission
            ON approval_requests(mission_id, created_at);
        CREATE INDEX IF NOT EXISTS idx_approval_agent
            ON approval_requests(agent_id)
            WHERE agent_id IS NOT NULL;
        "#,
    ),
    // FM-12 Mission Report
    //
    // 设计要点：
    // - mission_reports 一对一存储完整报告 JSON（report_data），重新生成则覆盖。
    //   - generated_at 用于乐观刷新；前端 stale 时可触发后台再生成
    //   - schema_version 预留：未来报告结构升级时按版本号迁移而非破坏性覆盖
    // - report_votes 记录用户对 Architecture Decision 的投票，UNIQUE(report_id, decision_id)
    //   保证幂等：同一 decision 的多次投票直接 UPSERT。
    //   - decision_id 来源是 report_data.decisions[].id（如 D-1），故为 TEXT 而非 FK
    //   - 切换投票（agree↔disagree）通过 ON CONFLICT DO UPDATE 实现
    (
        "022_fm12_mission_report",
        r#"
        CREATE TABLE IF NOT EXISTS mission_reports (
            id TEXT PRIMARY KEY,
            mission_id TEXT NOT NULL UNIQUE REFERENCES missions(id) ON DELETE CASCADE,
            schema_version INTEGER NOT NULL DEFAULT 1,
            report_data TEXT NOT NULL DEFAULT '{}',
            generated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_mission_reports_mission
            ON mission_reports(mission_id);

        CREATE TABLE IF NOT EXISTS report_votes (
            id TEXT PRIMARY KEY,
            report_id TEXT NOT NULL REFERENCES mission_reports(id) ON DELETE CASCADE,
            decision_id TEXT NOT NULL,
            vote TEXT NOT NULL CHECK (vote IN ('agree', 'disagree')),
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now')),
            UNIQUE(report_id, decision_id)
        );

        CREATE INDEX IF NOT EXISTS idx_report_votes_report
            ON report_votes(report_id);
        "#,
    ),
    // retryable-flow rule 1 的历史脏数据回收（一次性）。
    //
    // 背景：早期 `sign_contract` 把 `UPDATE mission_contracts SET status='signed'`
    // 放在 PlannerEngine 之前。Planner 超时 / LLM 失败时，contract 永久卡在 'signed'
    // 而 tasks 表为空，前端 ContractPanel 的 `readOnly = status === 'signed'` 把整个
    // 签约区块隐藏 → 用户进入"签约按钮消失"的死锁。
    //
    // 新版 `sign_contract` 已经把 `signed` 放进与 tasks 同一个事务（见
    // commands/preflight.rs::sign_contract 与 retryable-flow.mdc rule 1/2），未来不会
    // 再产生这种状态。但已发布版本留在用户机器上的脏数据无法自愈，本 migration
    // 用一条 UPDATE 一次性回收：
    //
    //   - 仅命中 `status='signed'` **且** mission 仍处 draft/preflight **且** 该 mission
    //     下确实没有 tasks 的 contract —— 严格表达"signed 必然伴随 tasks"不变量；
    //   - 回退到 'drafting' + 清 signed_at，**保留 contract_items**（用户写的 scope/
    //     constraints 等条目不丢）；
    //   - 成功签约的 mission（mission.status >= 'planned' 且有 tasks）永远不会被命中。
    //
    // 同时保留 idx_mission_contracts_mission 索引，让未来按 mission_id 反查 contract
    // （sign_contract 第 1 步 + 自愈逻辑）更快。
    (
        "023_retryable_flow_recover_stuck_signed_contracts",
        r#"
        CREATE INDEX IF NOT EXISTS idx_mission_contracts_mission
            ON mission_contracts(mission_id);

        UPDATE mission_contracts
        SET status = 'drafting',
            signed_at = NULL,
            updated_at = datetime('now')
        WHERE status = 'signed'
          AND mission_id IN (
              SELECT id FROM missions WHERE status IN ('draft', 'preflight')
          )
          AND NOT EXISTS (
              SELECT 1 FROM tasks WHERE tasks.mission_id = mission_contracts.mission_id
          );
        "#,
    ),
    // FM-15 v2.3：task_dependencies 增加 `kind` 列区分 producer / reference 边。
    //
    // 背景：sign_contract 把 task.consumes_artifacts 反向映射成 task_dependencies 时，
    // 每条边都被等权画到 DAG 上。但实际上有的边携带的是 **文档型 artifact**
    //（design_doc / api_spec / schema / docs / report）——上游 task 是 architect/
    // researcher/spec writer，下游消费的只是"参考资料"。这类边在长 DAG 里指数膨胀
    //（一份架构文档扇出 N 条），把视觉糊成蜘蛛网。
    //
    //   - kind='producer'：携带 code_module / test_module / config 等"实物 artifact"
    //     的边，下游真的依赖上游的代码产出。
    //   - kind='reference'：携带文档型 artifact 的边，对调度而言**当前**与 producer
    //     等价（仍要等上游 completed 才能拿到 artifact），但 UI 默认弱化/隐藏。
    //
    // 历史行存量推导：通过 task_dependencies.artifact_refs 反向解析每条 ref
    //（"upstream_task_id.local_name"）到 tasks.produces_artifacts 的 type 字段，
    // 全部命中 doc-set 则标 reference，否则 producer。无 artifact_refs 的纯拓扑
    // 边保守标 producer（不会改变默认行为）。
    //
    // 不影响调度：advance_dependencies / get_completed_parent_tasks_for / 等查询
    // 不区分 kind，新代码继续把 producer/reference 一视同仁。kind 只对 IPC 输出
    // 和前端渲染生效。
    (
        "024_task_dependencies_kind",
        r#"
        ALTER TABLE task_dependencies ADD COLUMN kind TEXT NOT NULL DEFAULT 'producer'
            CHECK (kind IN ('producer', 'reference'));

        -- 历史数据 backfill：解析 artifact_refs，每条 ref 形如 "<upstream_task_id>.<local_name>"，
        -- 到 upstream task.produces_artifacts JSON 中找 matching local_name 的 type。
        -- 所有 ref 的 type 都属于 doc-set 才算 reference。
        WITH ref_types AS (
            SELECT
                td.task_id,
                td.depends_on,
                json_extract(
                    t_up.produces_artifacts,
                    '$[' || (
                        SELECT key FROM json_each(t_up.produces_artifacts)
                        WHERE json_extract(value, '$.local_name') = substr(
                            json_each_refs.value,
                            instr(json_each_refs.value, '.') + 1
                        )
                        LIMIT 1
                    ) || '].type'
                ) AS artifact_type
            FROM task_dependencies td
            JOIN tasks t_up ON t_up.id = td.depends_on
            JOIN json_each(td.artifact_refs) AS json_each_refs
        ),
        edge_classification AS (
            SELECT
                task_id,
                depends_on,
                COUNT(*) AS total_refs,
                SUM(CASE WHEN artifact_type IN
                    ('design_doc', 'api_spec', 'schema', 'docs', 'report')
                    THEN 1 ELSE 0 END) AS doc_refs
            FROM ref_types
            GROUP BY task_id, depends_on
        )
        UPDATE task_dependencies
        SET kind = 'reference'
        WHERE (task_id, depends_on) IN (
            SELECT task_id, depends_on
            FROM edge_classification
            WHERE total_refs > 0 AND doc_refs = total_refs
        );
        "#,
    ),
    (
        // Single-Agent Uplift Phase 0.1–0.2:
        // - 扩 agent_events.kind CHECK 约束，把 engine.rs 已经在 emit 的 system_hint /
        //   guardrail_pass / guardrail_fail / guardrail_summary / note_applied 真正落库；
        //   并提前给 Phase 1/2 预留 tool_progress / tool_summary / compact / todo_update。
        //   之前这些 INSERT 全部因 CHECK 失败而被 tracing::warn! 一行吞掉，刷新就丢，
        //   是用户感知"卡住但其实在跑"的最大来源。
        // - 加 meta TEXT NULL 列：tool_use / tool_result 之类不再只能存裸字符串，
        //   后端可塞 {tool, input, output_summary, is_error, duration_ms, tool_use_id} JSON。
        // - 新增 agent_todos 表：FM-15 uplift Phase 1.2 用，让 Agent 自己维护待办清单。
        "025_single_agent_uplift_events_and_todos",
        r#"
        PRAGMA foreign_keys=OFF;

        CREATE TABLE agent_events_new (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            step INTEGER NOT NULL DEFAULT 0,
            kind TEXT NOT NULL
                CHECK (kind IN (
                    'llm_call', 'tool_use', 'tool_result', 'checkpoint',
                    'error', 'message', 'status_change', 'review',
                    'system_hint', 'guardrail_pass', 'guardrail_fail',
                    'guardrail_summary', 'note_applied',
                    'tool_progress', 'tool_summary', 'compact', 'todo_update'
                )),
            content TEXT NOT NULL DEFAULT '',
            meta TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        INSERT INTO agent_events_new (id, agent_id, step, kind, content, created_at)
            SELECT id, agent_id, step, kind, content, created_at FROM agent_events;

        DROP TABLE agent_events;
        ALTER TABLE agent_events_new RENAME TO agent_events;

        CREATE INDEX IF NOT EXISTS idx_agent_events_agent ON agent_events(agent_id, created_at);

        PRAGMA foreign_keys=ON;

        -- agent_todos: 持久化 TodoWriteTool 写出的清单。
        -- 一个 agent 一组 todo；Agent 每次写都全量替换（语义和 Cursor / Claude Code 一致）。
        -- order_idx 决定渲染顺序；id 由 agent 端生成（uuid 或自增整数都可），同一 agent 内唯一。
        CREATE TABLE IF NOT EXISTS agent_todos (
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            id TEXT NOT NULL,
            order_idx INTEGER NOT NULL DEFAULT 0,
            content TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending'
                CHECK (status IN ('pending', 'in_progress', 'completed', 'cancelled')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now')),
            PRIMARY KEY (agent_id, id)
        );

        CREATE INDEX IF NOT EXISTS idx_agent_todos_agent ON agent_todos(agent_id, order_idx);
        "#,
    ),
    (
        // Single-Agent Uplift P0-3: Withhold-then-Recover 引入两个新 event kind。
        //
        // - `recovery_attempt`：可恢复错误（prompt_too_long / max_output_tokens / idle）
        //   触发后，agent 启动恢复流程时发的事件。meta.silent=true → 前端默认隐藏。
        // - `recovery_succeeded`：恢复路径走通后发的"什么都没发生"通知。同 silent。
        //
        // 为什么必须新增 kind 而非复用 system_hint：system_hint 默认前端可见——把
        // 静默恢复事件塞进 system_hint 会让用户看到一堆"你不需要关心"的噪音。新 kind
        // 让前端能按 kind 决策是否渲染（详见 `agent/recovery_log.rs` 文档）。
        "026_p03_recovery_event_kinds",
        r#"
        PRAGMA foreign_keys=OFF;

        CREATE TABLE agent_events_new (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            step INTEGER NOT NULL DEFAULT 0,
            kind TEXT NOT NULL
                CHECK (kind IN (
                    'llm_call', 'tool_use', 'tool_result', 'checkpoint',
                    'error', 'message', 'status_change', 'review',
                    'system_hint', 'guardrail_pass', 'guardrail_fail',
                    'guardrail_summary', 'note_applied',
                    'tool_progress', 'tool_summary', 'compact', 'todo_update',
                    'recovery_attempt', 'recovery_succeeded'
                )),
            content TEXT NOT NULL DEFAULT '',
            meta TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        INSERT INTO agent_events_new (id, agent_id, step, kind, content, meta, created_at)
            SELECT id, agent_id, step, kind, content, meta, created_at FROM agent_events;

        DROP TABLE agent_events;
        ALTER TABLE agent_events_new RENAME TO agent_events;

        CREATE INDEX IF NOT EXISTS idx_agent_events_agent ON agent_events(agent_id, created_at);

        PRAGMA foreign_keys=ON;
        "#,
    ),
    (
        // Single-Agent Uplift P1-2 (Phase B): agents 表加 `fallback_switches_total`
        // 累计 cross-model fallback 切换次数，给 mission report 渲染 + 长期统计用。
        //
        // 为什么持久化而非只在 events 表里查：events 可能因日志保留策略被清理；
        // 这一列是 agent 的"质量指标"，应该跟随 agent 行本身永久存活。
        // 0 = 没触发过 fallback（绝大多数情况），>0 时 report 渲染 chip。
        "027_p12_fallback_switches",
        r#"
        ALTER TABLE agents ADD COLUMN fallback_switches_total INTEGER NOT NULL DEFAULT 0;
        "#,
    ),
    (
        // Single-Agent Uplift P2-1 Phase B：通用 Stop Hook 体系。
        // 加 3 个新 event kind：
        //   - `hook_executed`：hook Pass 时记录（meta 含 hook_name / phase / duration_ms）
        //   - `hook_inject`：hook InjectMessage 时（meta 含 content / severity）
        //   - `hook_prevented`：hook PreventContinuation 时（meta 含 reason / terminal）
        //
        // 为什么单独的 kind 而非塞 system_hint：hook 事件需要前端按 phase 分组渲染
        // （未来 dashboard "show me all hook activity per agent"），独立 kind 让查询
        // 简单一倍 + 不污染 system_hint 的可读语义。
        "028_p21_hook_event_kinds",
        r#"
        PRAGMA foreign_keys=OFF;

        CREATE TABLE agent_events_new (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            step INTEGER NOT NULL DEFAULT 0,
            kind TEXT NOT NULL
                CHECK (kind IN (
                    'llm_call', 'tool_use', 'tool_result', 'checkpoint',
                    'error', 'message', 'status_change', 'review',
                    'system_hint', 'guardrail_pass', 'guardrail_fail',
                    'guardrail_summary', 'note_applied',
                    'tool_progress', 'tool_summary', 'compact', 'todo_update',
                    'recovery_attempt', 'recovery_succeeded',
                    'hook_executed', 'hook_inject', 'hook_prevented'
                )),
            content TEXT NOT NULL DEFAULT '',
            meta TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        INSERT INTO agent_events_new (id, agent_id, step, kind, content, meta, created_at)
            SELECT id, agent_id, step, kind, content, meta, created_at FROM agent_events;

        DROP TABLE agent_events;
        ALTER TABLE agent_events_new RENAME TO agent_events;

        CREATE INDEX IF NOT EXISTS idx_agent_events_agent ON agent_events(agent_id, created_at);

        PRAGMA foreign_keys=ON;
        "#,
    ),
    (
        // Explicit Merge Node v1：把"多 parent worktree 合并"从隐式基础设施步骤
        // 升级为 DAG 一等公民节点。设计文档：
        // docs/research/explicit-merge-node/proposal.md
        //
        // 数据模型只加 3 列：
        //   - tasks.kind：'work'（普通任务，默认）| 'merge'（合并节点）
        //   - tasks.merge_parents：merge 节点的 2 个 parent task id（JSON 数组）；
        //     work 节点为 NULL。**只存 2 个**——分层 reduction tree 算法把 N parents
        //     拆成 N-1 个二元 merge node，每个 merge agent 上下文小、可调试。
        //   - missions.verify_command：可选，mission 级 build/lint/test 命令。
        //     merge 节点 task_complete 时通过 Guardrail::CommandPasses 强制跑过且
        //     exit=0 才放行。未配时 scheduler 按 codebase_intel 推断的 repo type
        //     兜底（Rust→`cargo check`，Node→`npm run build`，其他→空 = 不强校验）。
        //
        // 默认所有现有 mission 不受影响：tasks.kind='work'、verify_command=NULL；
        // 是否启用显式 merge 由 AppConfig.enable_explicit_merge_node 顶层开关
        // （加在 commands/config.rs，非 schema 层）。这一 migration 只准备能力，
        // 不改变行为。
        "029_explicit_merge_node",
        r#"
        ALTER TABLE tasks ADD COLUMN kind TEXT NOT NULL DEFAULT 'work'
            CHECK (kind IN ('work', 'merge'));
        ALTER TABLE tasks ADD COLUMN merge_parents TEXT;
        ALTER TABLE missions ADD COLUMN verify_command TEXT;
        "#,
    ),
    (
        // Coding Agent Benchmark Evaluation Harness:
        // - suite/case registry for imported GA-style datasets
        // - run/result tables for reproducible benchmark execution
        // - metric snapshots and grader artifacts for task completion, token efficiency,
        //   and tool-use efficiency analysis
        "030_benchmark_evaluation",
        r#"
        CREATE TABLE IF NOT EXISTS benchmark_suites (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            source_kind TEXT NOT NULL
                CHECK (source_kind IN ('ga_tool_efficiency', 'ga_sop_bench', 'ga_lifelong_agentbench', 'ga_realfin_benchmark', 'custom')),
            source_path TEXT NOT NULL,
            source_ref TEXT,
            manifest_json TEXT NOT NULL DEFAULT '{}',
            case_count INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        CREATE INDEX IF NOT EXISTS idx_benchmark_suites_source_kind
            ON benchmark_suites(source_kind);

        CREATE TABLE IF NOT EXISTS benchmark_cases (
            id TEXT PRIMARY KEY,
            suite_id TEXT NOT NULL REFERENCES benchmark_suites(id) ON DELETE CASCADE,
            task_id TEXT NOT NULL,
            task_type TEXT NOT NULL DEFAULT '',
            source_suite TEXT NOT NULL DEFAULT '',
            target_tool_or_capability TEXT NOT NULL DEFAULT '',
            prompt TEXT NOT NULL,
            assets_json TEXT NOT NULL DEFAULT '[]',
            expected_outputs_json TEXT NOT NULL DEFAULT '[]',
            grader_json TEXT,
            expected_output TEXT,
            raw_json TEXT NOT NULL DEFAULT '{}',
            case_hash TEXT NOT NULL,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            UNIQUE(suite_id, task_id)
        );
        CREATE INDEX IF NOT EXISTS idx_benchmark_cases_suite
            ON benchmark_cases(suite_id, task_id);
        CREATE INDEX IF NOT EXISTS idx_benchmark_cases_type
            ON benchmark_cases(task_type);

        CREATE TABLE IF NOT EXISTS benchmark_runs (
            id TEXT PRIMARY KEY,
            suite_id TEXT NOT NULL REFERENCES benchmark_suites(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'created'
                CHECK (status IN ('created', 'running', 'completed', 'completed_with_failures', 'failed', 'cancelled', 'timeout')),
            agent_kind TEXT NOT NULL DEFAULT 'coding'
                CHECK (agent_kind IN ('coding', 'planner', 'evaluator', 'chat')),
            provider TEXT NOT NULL DEFAULT '',
            model TEXT NOT NULL DEFAULT '',
            base_url_hash TEXT,
            agent_config_json TEXT NOT NULL DEFAULT '{}',
            git_commit TEXT,
            git_dirty INTEGER NOT NULL DEFAULT 0,
            benchmark_source_path TEXT NOT NULL DEFAULT '',
            case_ids_json TEXT NOT NULL DEFAULT '[]',
            timeout_seconds INTEGER,
            max_steps INTEGER,
            token_budget INTEGER,
            cost_budget_usd REAL,
            workspace_root TEXT,
            metadata_json TEXT NOT NULL DEFAULT '{}',
            started_at TEXT,
            completed_at TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        CREATE INDEX IF NOT EXISTS idx_benchmark_runs_suite
            ON benchmark_runs(suite_id, created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_benchmark_runs_status
            ON benchmark_runs(status);

        CREATE TABLE IF NOT EXISTS benchmark_results (
            id TEXT PRIMARY KEY,
            run_id TEXT NOT NULL REFERENCES benchmark_runs(id) ON DELETE CASCADE,
            case_id TEXT NOT NULL REFERENCES benchmark_cases(id) ON DELETE CASCADE,
            agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL,
            workspace_path TEXT,
            status TEXT NOT NULL DEFAULT 'pending'
                CHECK (status IN ('pending', 'running', 'completed', 'failed', 'cancelled', 'timeout', 'unsupported')),
            success INTEGER,
            grading_status TEXT NOT NULL DEFAULT 'not_started'
                CHECK (grading_status IN ('not_started', 'passed', 'failed', 'ungraded')),
            final_response TEXT,
            artifact_refs_json TEXT NOT NULL DEFAULT '[]',
            error_message TEXT,
            started_at TEXT,
            completed_at TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now')),
            UNIQUE(run_id, case_id)
        );
        CREATE INDEX IF NOT EXISTS idx_benchmark_results_run
            ON benchmark_results(run_id, status);
        CREATE INDEX IF NOT EXISTS idx_benchmark_results_case
            ON benchmark_results(case_id);
        CREATE INDEX IF NOT EXISTS idx_benchmark_results_agent
            ON benchmark_results(agent_id);

        CREATE TABLE IF NOT EXISTS benchmark_metric_snapshots (
            id TEXT PRIMARY KEY,
            run_id TEXT NOT NULL REFERENCES benchmark_runs(id) ON DELETE CASCADE,
            result_id TEXT REFERENCES benchmark_results(id) ON DELETE CASCADE,
            scope TEXT NOT NULL
                CHECK (scope IN ('case', 'run')),
            input_tokens INTEGER NOT NULL DEFAULT 0,
            output_tokens INTEGER NOT NULL DEFAULT 0,
            total_tokens INTEGER NOT NULL DEFAULT 0,
            cost_usd REAL NOT NULL DEFAULT 0.0,
            llm_request_count INTEGER NOT NULL DEFAULT 0,
            tool_call_count INTEGER NOT NULL DEFAULT 0,
            tool_result_count INTEGER NOT NULL DEFAULT 0,
            tool_error_count INTEGER NOT NULL DEFAULT 0,
            tool_call_count_by_name_json TEXT NOT NULL DEFAULT '{}',
            runtime_ms INTEGER,
            successful_case_count INTEGER,
            graded_case_count INTEGER,
            total_case_count INTEGER,
            all_cases_tsr REAL,
            graded_cases_tsr REAL,
            token_per_success REAL,
            tool_calls_per_success REAL,
            requests_per_success REAL,
            tool_error_rate REAL,
            guardrail_retry_count INTEGER NOT NULL DEFAULT 0,
            recovery_attempt_count INTEGER NOT NULL DEFAULT 0,
            read_only_loop_hint_count INTEGER NOT NULL DEFAULT 0,
            raw_json TEXT NOT NULL DEFAULT '{}',
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        CREATE INDEX IF NOT EXISTS idx_benchmark_metrics_run
            ON benchmark_metric_snapshots(run_id, scope, created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_benchmark_metrics_result
            ON benchmark_metric_snapshots(result_id, created_at DESC);

        CREATE TABLE IF NOT EXISTS benchmark_grader_artifacts (
            id TEXT PRIMARY KEY,
            result_id TEXT NOT NULL REFERENCES benchmark_results(id) ON DELETE CASCADE,
            grader_kind TEXT NOT NULL DEFAULT 'python',
            command_json TEXT NOT NULL DEFAULT '[]',
            exit_code INTEGER,
            stdout_json TEXT,
            stderr TEXT NOT NULL DEFAULT '',
            duration_ms INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        CREATE INDEX IF NOT EXISTS idx_benchmark_grader_result
            ON benchmark_grader_artifacts(result_id, created_at DESC);
        "#,
    ),
    (
        "036_benchmark_context_policy_metrics",
        r#"
        ALTER TABLE benchmark_metric_snapshots ADD COLUMN context_saved_chars INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE benchmark_metric_snapshots ADD COLUMN tool_result_ref_count INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE benchmark_metric_snapshots ADD COLUMN tool_result_repeat_count INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE benchmark_metric_snapshots ADD COLUMN evidence_read_ref_count INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE benchmark_metric_snapshots ADD COLUMN shell_content_command_count INTEGER NOT NULL DEFAULT 0;
        "#,
    ),
    (
        "037_tool_result_policy_event_kind",
        r#"
        PRAGMA foreign_keys=OFF;

        CREATE TABLE agent_events_new (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            step INTEGER NOT NULL DEFAULT 0,
            kind TEXT NOT NULL
                CHECK (kind IN (
                    'llm_call', 'tool_use', 'tool_result', 'checkpoint',
                    'error', 'message', 'status_change', 'review',
                    'system_hint', 'guardrail_pass', 'guardrail_fail',
                    'guardrail_summary', 'note_applied',
                    'tool_progress', 'tool_summary', 'compact', 'todo_update',
                    'recovery_attempt', 'recovery_succeeded',
                    'hook_executed', 'hook_inject', 'hook_prevented',
                    'tool_result_policy'
                )),
            content TEXT NOT NULL DEFAULT '',
            meta TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        INSERT INTO agent_events_new (id, agent_id, step, kind, content, meta, created_at)
            SELECT id, agent_id, step, kind, content, meta, created_at FROM agent_events;

        DROP TABLE agent_events;
        ALTER TABLE agent_events_new RENAME TO agent_events;

        CREATE INDEX IF NOT EXISTS idx_agent_events_agent ON agent_events(agent_id, created_at);

        PRAGMA foreign_keys=ON;
        "#,
    ),
    (
        "038_benchmark_tool_result_budget_metrics",
        r#"
        ALTER TABLE benchmark_metric_snapshots ADD COLUMN persisted_tool_result_count INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE benchmark_metric_snapshots ADD COLUMN per_message_budget_replacement_count INTEGER NOT NULL DEFAULT 0;
        "#,
    ),
    (
        "039_benchmark_contract_validation_metrics",
        r#"
        ALTER TABLE benchmark_metric_snapshots ADD COLUMN contract_validation_attempt_count INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE benchmark_metric_snapshots ADD COLUMN contract_violation_count INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE benchmark_metric_snapshots ADD COLUMN contract_repair_retry_count INTEGER NOT NULL DEFAULT 0;
        "#,
    ),
    (
        "040_contract_validation_event_kinds",
        r#"
        PRAGMA foreign_keys=OFF;

        CREATE TABLE agent_events_new (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            step INTEGER NOT NULL DEFAULT 0,
            kind TEXT NOT NULL
                CHECK (kind IN (
                    'llm_call', 'tool_use', 'tool_result', 'checkpoint',
                    'error', 'message', 'status_change', 'review',
                    'system_hint', 'guardrail_pass', 'guardrail_fail',
                    'guardrail_summary', 'note_applied',
                    'tool_progress', 'tool_summary', 'compact', 'todo_update',
                    'recovery_attempt', 'recovery_succeeded',
                    'hook_executed', 'hook_inject', 'hook_prevented',
                    'tool_result_policy', 'contract_pass', 'contract_fail'
                )),
            content TEXT NOT NULL DEFAULT '',
            meta TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        INSERT INTO agent_events_new (id, agent_id, step, kind, content, meta, created_at)
            SELECT id, agent_id, step, kind, content, meta, created_at FROM agent_events;

        DROP TABLE agent_events;
        ALTER TABLE agent_events_new RENAME TO agent_events;

        CREATE INDEX IF NOT EXISTS idx_agent_events_agent ON agent_events(agent_id, created_at);

        PRAGMA foreign_keys=ON;
        "#,
    ),
    (
        "041_add_context_stats_assistant_text_event_kinds",
        r#"
        PRAGMA foreign_keys=OFF;

        CREATE TABLE agent_events_new (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            step INTEGER NOT NULL DEFAULT 0,
            kind TEXT NOT NULL
                CHECK (kind IN (
                    'llm_call', 'tool_use', 'tool_result', 'checkpoint',
                    'error', 'message', 'status_change', 'review',
                    'system_hint', 'guardrail_pass', 'guardrail_fail',
                    'guardrail_summary', 'note_applied',
                    'tool_progress', 'tool_summary', 'compact', 'todo_update',
                    'recovery_attempt', 'recovery_succeeded',
                    'hook_executed', 'hook_inject', 'hook_prevented',
                    'tool_result_policy', 'contract_pass', 'contract_fail',
                    'context_stats', 'assistant_text'
                )),
            content TEXT NOT NULL DEFAULT '',
            meta TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        INSERT INTO agent_events_new (id, agent_id, step, kind, content, meta, created_at)
            SELECT id, agent_id, step, kind, content, meta, created_at FROM agent_events;
        DROP TABLE agent_events;
        ALTER TABLE agent_events_new RENAME TO agent_events;

        CREATE INDEX IF NOT EXISTS idx_agent_events_agent ON agent_events(agent_id, created_at);

        PRAGMA foreign_keys=ON;
        "#,
    ),
    (
        "042_mission_delivery_plane",
        r#"
        CREATE UNIQUE INDEX IF NOT EXISTS idx_tasks_id_mission
            ON tasks(id, mission_id);

        CREATE TABLE IF NOT EXISTS task_handoff_packets (
            task_id TEXT PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            packet_json TEXT NOT NULL,
            generation_status TEXT NOT NULL DEFAULT 'generated'
                CHECK (generation_status IN ('agent_authored', 'generated', 'fallback')),
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now')),
            FOREIGN KEY (task_id, mission_id) REFERENCES tasks(id, mission_id) ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_task_handoffs_mission
            ON task_handoff_packets(mission_id, updated_at);

        CREATE TABLE IF NOT EXISTS mission_deliveries (
            mission_id TEXT PRIMARY KEY REFERENCES missions(id) ON DELETE CASCADE,
            version INTEGER NOT NULL DEFAULT 1,
            snapshot_json TEXT NOT NULL,
            generation_status TEXT NOT NULL DEFAULT 'generated'
                CHECK (generation_status IN ('generated', 'degraded', 'failed')),
            curator_model TEXT,
            source_task_ids TEXT NOT NULL DEFAULT '[]',
            source_event_ids TEXT NOT NULL DEFAULT '[]',
            stale INTEGER NOT NULL DEFAULT 0 CHECK (stale IN (0, 1)),
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_mission_deliveries_status
            ON mission_deliveries(generation_status, updated_at);
        "#,
    ),
    (
        "043_harden_mission_delivery_plane",
        r#"
        PRAGMA foreign_keys=OFF;

        CREATE UNIQUE INDEX IF NOT EXISTS idx_tasks_id_mission
            ON tasks(id, mission_id);

        DROP INDEX IF EXISTS idx_task_handoffs_mission;
        CREATE TABLE task_handoff_packets_new (
            task_id TEXT PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            packet_json TEXT NOT NULL,
            generation_status TEXT NOT NULL DEFAULT 'generated'
                CHECK (generation_status IN ('agent_authored', 'generated', 'fallback')),
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now')),
            FOREIGN KEY (task_id, mission_id) REFERENCES tasks(id, mission_id) ON DELETE CASCADE
        );

        INSERT INTO task_handoff_packets_new (
            task_id, mission_id, packet_json, generation_status, created_at, updated_at
        )
        SELECT
            hp.task_id,
            hp.mission_id,
            hp.packet_json,
            hp.generation_status,
            hp.created_at,
            hp.updated_at
        FROM task_handoff_packets hp
        JOIN tasks t
            ON t.id = hp.task_id
           AND t.mission_id = hp.mission_id;

        DROP TABLE task_handoff_packets;
        ALTER TABLE task_handoff_packets_new RENAME TO task_handoff_packets;

        CREATE INDEX IF NOT EXISTS idx_task_handoffs_mission
            ON task_handoff_packets(mission_id, updated_at);

        DROP INDEX IF EXISTS idx_mission_deliveries_status;
        CREATE TABLE mission_deliveries_new (
            mission_id TEXT PRIMARY KEY REFERENCES missions(id) ON DELETE CASCADE,
            version INTEGER NOT NULL DEFAULT 1,
            snapshot_json TEXT NOT NULL,
            generation_status TEXT NOT NULL DEFAULT 'generated'
                CHECK (generation_status IN ('generated', 'degraded', 'failed')),
            curator_model TEXT,
            source_task_ids TEXT NOT NULL DEFAULT '[]',
            source_event_ids TEXT NOT NULL DEFAULT '[]',
            stale INTEGER NOT NULL DEFAULT 0 CHECK (stale IN (0, 1)),
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        INSERT INTO mission_deliveries_new (
            mission_id,
            version,
            snapshot_json,
            generation_status,
            curator_model,
            source_task_ids,
            source_event_ids,
            stale,
            created_at,
            updated_at
        )
        SELECT
            mission_id,
            version,
            snapshot_json,
            generation_status,
            curator_model,
            source_task_ids,
            source_event_ids,
            CASE WHEN stale = 0 THEN 0 ELSE 1 END,
            created_at,
            updated_at
        FROM mission_deliveries;

        DROP TABLE mission_deliveries;
        ALTER TABLE mission_deliveries_new RENAME TO mission_deliveries;

        CREATE INDEX IF NOT EXISTS idx_mission_deliveries_status
            ON mission_deliveries(generation_status, updated_at);

        PRAGMA foreign_keys=ON;
        "#,
    ),
    // 返工闭环 —— 让「下游发现上游有问题」这件事有一条落地通道。
    //
    // 拓扑选择：逻辑有环、物理无环。返工不画反向边，而是把被投诉的节点连同它
    // 所有已经跑过的下游一起 **克隆** 成新节点（T → T#2），旧节点打上
    // `superseded_by` 退居审计位。DAG 因此始终无环，布局算法、三处 plan-time
    // 环检测、5 处 root 查询、2 处递归 CTE 全都不用改。
    //
    // 为什么 `superseded` 不做成 task status：它是正交维度而非状态。T#1 确实是
    // completed 的（跑完了、有 commit、有 artifact），只是不再被采信。做成状态会让
    // 所有「这任务跑完没有」的查询失真，而且 tasks 表有 16 个 ALTER 加的列 +
    // task_handoff_packets 的复合外键依赖 042 建的唯一索引，重建代价高、收益为零。
    //
    // defect 溯源边只存在 task_defect_reports 里，**不进 task_dependencies** ——
    // 前端把它渲染成 overlay 虚线，永不参与布局计算。这是「物理无环」的构造性保证。
    (
        "044_rework_plane",
        r#"
        ALTER TABLE tasks ADD COLUMN original_task_id TEXT;
        ALTER TABLE tasks ADD COLUMN iteration INTEGER NOT NULL DEFAULT 1;
        ALTER TABLE tasks ADD COLUMN superseded_by TEXT;
        ALTER TABLE tasks ADD COLUMN rework_reason TEXT;

        CREATE INDEX IF NOT EXISTS idx_tasks_original
            ON tasks(original_task_id, iteration);
        CREATE INDEX IF NOT EXISTS idx_tasks_active
            ON tasks(mission_id, superseded_by, status);

        CREATE TABLE IF NOT EXISTS task_defect_reports (
            id TEXT PRIMARY KEY,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            target_task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            reporter_task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
            source TEXT NOT NULL
                CHECK (source IN ('downstream_agent', 'evaluator', 'human',
                                  'merge_conflict', 'verify_failure')),
            severity TEXT NOT NULL DEFAULT 'blocking'
                CHECK (severity IN ('blocking', 'major', 'minor')),
            artifact_ref TEXT,
            evidence TEXT NOT NULL DEFAULT '',
            description TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'open'
                CHECK (status IN ('open', 'accepted', 'rejected', 'resolved')),
            rejection_reason TEXT,
            resolution_task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            resolved_at TEXT
        );

        CREATE INDEX IF NOT EXISTS idx_defects_open
            ON task_defect_reports(mission_id, status, created_at);
        CREATE INDEX IF NOT EXISTS idx_defects_target
            ON task_defect_reports(target_task_id, status);

        CREATE TABLE IF NOT EXISTS rework_waves (
            id TEXT PRIMARY KEY,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            defect_id TEXT NOT NULL REFERENCES task_defect_reports(id) ON DELETE CASCADE,
            root_task_id TEXT NOT NULL,
            cloned_task_ids TEXT NOT NULL DEFAULT '[]',
            superseded_task_ids TEXT NOT NULL DEFAULT '[]',
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_rework_waves_mission
            ON rework_waves(mission_id, created_at);

        ALTER TABLE missions ADD COLUMN rework_waves_used INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE missions ADD COLUMN rework_budget_exhausted_at TEXT;
        "#,
    ),
    // 并行 agent 的共享探查缓存 —— 同一个 mission 里多个 agent 各自扫同一个代码库、
    // 各自踩同一个环境坑，是实测中最大的一块重复开销。
    //
    // 三种 kind：
    // - tool_memo: 只读工具（list_files/glob/grep/read_file）的结果记忆化。
    //   失效靠 base_commit —— merge 推进主分支后旧条目自然失配，宁可 miss 也不返回过期内容。
    // - pitfall:   shell_exec 非零退出时自动沉淀，让后来的 agent 不用重撞同一个坑。
    // - env_fact:  mission 启动时从既有 preflight 探测结果 seed 一次（build/test 命令等）。
    (
        "045_exploration_cache",
        r#"
        CREATE TABLE IF NOT EXISTS mission_exploration_cache (
            id TEXT PRIMARY KEY,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            kind TEXT NOT NULL
                CHECK (kind IN ('tool_memo', 'pitfall', 'env_fact')),
            cache_key TEXT NOT NULL,
            base_commit TEXT NOT NULL DEFAULT '',
            tool_name TEXT,
            payload TEXT NOT NULL,
            digest TEXT NOT NULL DEFAULT '',
            producer_task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
            hit_count INTEGER NOT NULL DEFAULT 0,
            bytes_saved INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            last_hit_at TEXT
        );

        CREATE UNIQUE INDEX IF NOT EXISTS idx_exploration_cache_key
            ON mission_exploration_cache(mission_id, kind, cache_key, base_commit);
        CREATE INDEX IF NOT EXISTS idx_exploration_cache_digest
            ON mission_exploration_cache(mission_id, kind, hit_count DESC);
        "#,
    ),
    // agent_events.kind 加 5 个返工/缓存相关取值。SQLite 不支持 ALTER CHECK，必须重建表。
    //
    // 模板取自 041（最近一次重建），**不是** 040 —— 041 补了 context_stats /
    // assistant_text 两个 kind，照抄 040 会把它们丢掉。
    (
        "046_rework_event_kinds",
        r#"
        PRAGMA foreign_keys=OFF;

        CREATE TABLE agent_events_new (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            step INTEGER NOT NULL DEFAULT 0,
            kind TEXT NOT NULL
                CHECK (kind IN (
                    'llm_call', 'tool_use', 'tool_result', 'checkpoint',
                    'error', 'message', 'status_change', 'review',
                    'system_hint', 'guardrail_pass', 'guardrail_fail',
                    'guardrail_summary', 'note_applied',
                    'tool_progress', 'tool_summary', 'compact', 'todo_update',
                    'recovery_attempt', 'recovery_succeeded',
                    'hook_executed', 'hook_inject', 'hook_prevented',
                    'tool_result_policy', 'contract_pass', 'contract_fail',
                    'context_stats', 'assistant_text',
                    'defect_reported', 'defect_received', 'rework_spawned',
                    'cache_hit', 'cache_seeded'
                )),
            content TEXT NOT NULL DEFAULT '',
            meta TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        INSERT INTO agent_events_new (id, agent_id, step, kind, content, meta, created_at)
            SELECT id, agent_id, step, kind, content, meta, created_at FROM agent_events;

        DROP TABLE agent_events;
        ALTER TABLE agent_events_new RENAME TO agent_events;

        CREATE INDEX IF NOT EXISTS idx_agent_events_agent ON agent_events(agent_id, created_at);

        PRAGMA foreign_keys=ON;
        "#,
    ),
    // 历史库里 planner 经常同时声明直接前驱和其祖先（A→B→C 又直连 A→C），
    // 产生跨层长边把 DAG 糊乱。这里按传递约简清理存量 producer 边：若同一
    // task 的另一个直接 producer 前驱已经能沿 producer 边到达该 depends_on，
    // 则删除这条冗余直连。reference 边是 provenance 注解，原样保留。
    (
        "047_prune_transitive_task_dependencies",
        r#"
        DELETE FROM task_dependencies
        WHERE kind = 'producer'
          AND EXISTS (
            SELECT 1
            FROM task_dependencies AS direct
            WHERE direct.task_id = task_dependencies.task_id
              AND direct.kind = 'producer'
              AND direct.depends_on <> task_dependencies.depends_on
              AND EXISTS (
                WITH RECURSIVE ancestors(id) AS (
                  SELECT direct.depends_on
                  UNION
                  SELECT td.depends_on
                  FROM task_dependencies td
                  JOIN ancestors a ON td.task_id = a.id
                  WHERE td.kind = 'producer'
                )
                SELECT 1 FROM ancestors WHERE id = task_dependencies.depends_on
              )
          );
        "#,
    ),
    // CodeAgentCLI Desktop 底座：Project → Thread → Mission 的对象模型。
    //
    // - `projects`        : 一个仓库工作区（missions.repo_path 去重归一）
    // - `threads`         : 常驻 ACP session 主线；`kind='mission'` 为 Mission 专属线程
    // - `thread_messages` : Thread 对话/事件（含迁移进来的 mission_chats 与 handoff）
    // - `thread_handoffs` : Mission 终态回交 Thread 的结构化产物
    //
    // 迁移策略（幂等）：已有 mission 按 repo_path 归并 Project；每个 mission 生成一条
    // `kind='mission'` Thread 并回填 `origin_thread_id`；`mission_chats` 按原 created_at
    // 顺序迁入 `thread_messages`，原 tool_calls/artifact_refs 等信息写入 metadata。
    (
        "048_thread_layer",
        r#"
        CREATE TABLE IF NOT EXISTS projects (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            repo_path TEXT NOT NULL UNIQUE,
            main_branch TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE TABLE IF NOT EXISTS threads (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            title TEXT NOT NULL,
            kind TEXT NOT NULL DEFAULT 'user'
                CHECK (kind IN ('user', 'mission')),
            mission_id TEXT REFERENCES missions(id) ON DELETE SET NULL,
            acp_session_id TEXT,
            profile TEXT,
            model TEXT,
            permission_policy TEXT,
            status TEXT NOT NULL DEFAULT 'idle'
                CHECK (status IN ('idle', 'running', 'awaiting_approval', 'mission_active', 'error')),
            active_mission_id TEXT REFERENCES missions(id) ON DELETE SET NULL,
            last_activity_at TEXT,
            archived INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        CREATE INDEX IF NOT EXISTS idx_threads_project ON threads(project_id, updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_threads_mission ON threads(mission_id);

        CREATE TABLE IF NOT EXISTS thread_messages (
            id TEXT PRIMARY KEY,
            thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            role TEXT NOT NULL CHECK (role IN ('user', 'assistant', 'system')),
            kind TEXT NOT NULL DEFAULT 'text'
                CHECK (kind IN ('text', 'reasoning', 'tool_use', 'tool_result', 'checkpoint',
                                'approval', 'handoff', 'mission_event', 'error')),
            content TEXT NOT NULL DEFAULT '',
            metadata TEXT NOT NULL DEFAULT '{}',
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        CREATE INDEX IF NOT EXISTS idx_thread_messages_thread
            ON thread_messages(thread_id, created_at, id);

        CREATE TABLE IF NOT EXISTS thread_handoffs (
            id TEXT PRIMARY KEY,
            thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
            schema_version INTEGER NOT NULL DEFAULT 1,
            artifact_json TEXT NOT NULL,
            injected_message_id TEXT REFERENCES thread_messages(id) ON DELETE SET NULL,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        CREATE INDEX IF NOT EXISTS idx_thread_handoffs_thread
            ON thread_handoffs(thread_id, created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_thread_handoffs_mission
            ON thread_handoffs(mission_id);

        ALTER TABLE missions ADD COLUMN project_id TEXT REFERENCES projects(id);
        ALTER TABLE missions ADD COLUMN origin_thread_id TEXT REFERENCES threads(id);
        CREATE INDEX IF NOT EXISTS idx_missions_project ON missions(project_id);
        CREATE INDEX IF NOT EXISTS idx_missions_origin_thread ON missions(origin_thread_id);

        -- 1) 已有 repo_path 去重生成 Project
        INSERT INTO projects (id, name, repo_path, main_branch)
        SELECT lower(hex(randomblob(16))),
               COALESCE(NULLIF(TRIM(MAX(m.title)), ''), 'Untitled Project'),
               m.repo_path,
               MAX(m.main_branch)
        FROM missions m
        WHERE m.repo_path IS NOT NULL
          AND TRIM(m.repo_path) <> ''
          AND NOT EXISTS (SELECT 1 FROM projects p WHERE p.repo_path = m.repo_path)
        GROUP BY m.repo_path;

        -- 2) repo_path 为空的历史 mission 归入 legacy Project
        INSERT INTO projects (id, name, repo_path)
        SELECT 'legacy', 'Legacy', ''
        WHERE NOT EXISTS (SELECT 1 FROM projects WHERE id = 'legacy')
          AND EXISTS (
            SELECT 1 FROM missions
            WHERE repo_path IS NULL OR TRIM(repo_path) = ''
          );

        -- 3) missions.project_id 回填
        UPDATE missions
        SET project_id = (
            SELECT p.id FROM projects p
            WHERE (missions.repo_path IS NOT NULL
                   AND TRIM(missions.repo_path) <> ''
                   AND p.repo_path = missions.repo_path)
               OR ((missions.repo_path IS NULL OR TRIM(missions.repo_path) = '')
                   AND p.id = 'legacy')
            LIMIT 1
        )
        WHERE project_id IS NULL;

        -- 4) 每个已有 mission 生成 Mission Thread
        INSERT INTO threads (
            id, project_id, title, kind, mission_id, active_mission_id,
            status, last_activity_at, created_at, updated_at
        )
        SELECT lower(hex(randomblob(16))),
               m.project_id,
               COALESCE(NULLIF(TRIM(m.title), ''), 'Untitled Mission'),
               'mission',
               m.id,
               CASE WHEN m.status IN ('draft', 'preflight', 'planned', 'running')
                    THEN m.id ELSE NULL END,
               CASE WHEN m.status IN ('draft', 'preflight', 'planned', 'running')
                    THEN 'mission_active' ELSE 'idle' END,
               m.updated_at,
               m.created_at,
               m.updated_at
        FROM missions m
        WHERE m.project_id IS NOT NULL
          AND NOT EXISTS (
            SELECT 1 FROM threads t WHERE t.kind = 'mission' AND t.mission_id = m.id
          );

        -- 5) missions.origin_thread_id 回填
        UPDATE missions
        SET origin_thread_id = (
            SELECT t.id FROM threads t
            WHERE t.kind = 'mission' AND t.mission_id = missions.id
            ORDER BY t.created_at ASC
            LIMIT 1
        )
        WHERE origin_thread_id IS NULL;

        -- 6) mission_chats → thread_messages
        INSERT INTO thread_messages (id, thread_id, role, kind, content, metadata, created_at)
        SELECT mc.id,
               m.origin_thread_id,
               mc.role,
               'text',
               mc.content,
               json_object(
                   'migrated_from', 'mission_chats',
                   'mission_id', mc.mission_id,
                   'tool_calls', mc.tool_calls,
                   'artifact_refs', mc.artifact_refs,
                   'proposed_followup_mission_id', mc.proposed_followup_mission_id
               ),
               mc.created_at
        FROM mission_chats mc
        JOIN missions m ON m.id = mc.mission_id
        WHERE m.origin_thread_id IS NOT NULL
          AND NOT EXISTS (SELECT 1 FROM thread_messages tm WHERE tm.id = mc.id);
        "#,
    ),
];

pub fn run(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            name TEXT PRIMARY KEY,
            applied_at TEXT NOT NULL DEFAULT (datetime('now'))
        );",
    )?;

    rename_legacy_migration_records(conn)?;

    for (name, sql) in MIGRATIONS {
        let applied: bool = conn.query_row(
            "SELECT COUNT(*) > 0 FROM schema_migrations WHERE name = ?",
            [name],
            |row| row.get(0),
        )?;
        if !applied {
            conn.execute_batch(sql)?;
            conn.execute("INSERT INTO schema_migrations (name) VALUES (?)", [name])?;
            tracing::info!("Applied migration: {name}");
        }
    }

    Ok(())
}

/// 历史上有两个迁移共用了 `042_` 前缀（`042_mission_delivery_plane` 和
/// `042_harden_mission_delivery_plane`）。迁移以全名为 key，所以功能上没出错，
/// 但重复前缀会让后续加迁移时接错号，因此把后者重命名为 `043_`。
///
/// 迁移的判重依据是 `schema_migrations.name`，直接改名会让**已经**跑过该迁移的
/// 老库认不出记录、把这个破坏性迁移（DROP + 重建两张表）重跑一遍。所以这里先把
/// 旧记录改名成新名字：老库看到新名字已存在 → 跳过；新库没有旧记录 → 无操作。
fn rename_legacy_migration_records(conn: &Connection) -> Result<()> {
    const RENAMES: &[(&str, &str)] = &[(
        "042_harden_mission_delivery_plane",
        "043_harden_mission_delivery_plane",
    )];

    for (old_name, new_name) in RENAMES {
        // 只在旧名存在、且新名尚未存在时改名，保证幂等。
        conn.execute(
            "UPDATE schema_migrations SET name = ?1 WHERE name = ?2 \
             AND NOT EXISTS (SELECT 1 FROM schema_migrations WHERE name = ?1)",
            [new_name, old_name],
        )?;
        // 若两个名字都在（例如手工修过库），删掉旧的那条，避免留下孤儿记录。
        conn.execute("DELETE FROM schema_migrations WHERE name = ?1", [old_name])?;
    }

    Ok(())
}

#[cfg(test)]
mod migration_023_tests {
    //! 回归测试：023 一次性回收 `signed` 但 mission 下无 tasks 的脏 contract。
    //!
    //! 见 retryable-flow.mdc rule 1。此 migration 表达的不变量：
    //!   contract.status = 'signed'  ==>  EXISTS tasks WHERE mission_id = …
    //!
    //! 测试覆盖：① 真脏数据被回退；② 成功签约的 mission 不被误伤；③ 幂等。
    use super::run;
    use rusqlite::Connection;

    /// 跑除了 023 之外的所有 migration，再插入脏数据，再跑 023。
    /// 这样能精确观察 023 单独的效果，避免被其他 migration 覆盖。
    fn setup_db_pre_023() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        // 跑全套 migration；023 此时会扫描，但表里啥都没有，等价于 no-op
        run(&conn).unwrap();
        // 删 023 的记录，让我们后面手动 setup 脏数据后能再跑一次 023
        conn.execute(
            "DELETE FROM schema_migrations WHERE name = '023_retryable_flow_recover_stuck_signed_contracts'",
            [],
        ).unwrap();
        conn
    }

    fn read_contract_status(conn: &Connection, contract_id: &str) -> (String, Option<String>) {
        conn.query_row(
            "SELECT status, signed_at FROM mission_contracts WHERE id = ?",
            [contract_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .unwrap()
    }

    fn insert_mission(conn: &Connection, id: &str, status: &str) {
        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES (?, ?, ?, ?)",
            rusqlite::params![id, "T", "D", status],
        )
        .unwrap();
    }

    fn insert_contract(
        conn: &Connection,
        id: &str,
        mission_id: &str,
        status: &str,
        signed_at: Option<&str>,
    ) {
        conn.execute(
            "INSERT INTO mission_contracts (id, mission_id, status, signed_at) VALUES (?, ?, ?, ?)",
            rusqlite::params![id, mission_id, status, signed_at],
        )
        .unwrap();
    }

    fn insert_task(conn: &Connection, id: &str, mission_id: &str) {
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, complexity, status) VALUES (?, ?, ?, ?, ?, 'pending')",
            rusqlite::params![id, mission_id, "task title", "desc", "low"],
        ).unwrap();
    }

    /// 真脏数据：mission='preflight' + contract='signed' + 0 tasks → 必须回退。
    /// 这正是用户机器上 26d64c5d 的形态。
    #[test]
    fn rolls_back_stuck_signed_contract_with_no_tasks() {
        let conn = setup_db_pre_023();
        insert_mission(&conn, "m-stuck", "preflight");
        insert_contract(
            &conn,
            "c-stuck",
            "m-stuck",
            "signed",
            Some("2025-05-12 00:00:00"),
        );
        // 也插入若干 contract_items，断言回退后不丢
        conn.execute(
            "INSERT INTO contract_items (id, contract_id, section, text) VALUES (?, ?, 'scope', ?)",
            rusqlite::params!["ci-1", "c-stuck", "build calculator"],
        )
        .unwrap();

        run(&conn).unwrap();

        let (status, signed_at) = read_contract_status(&conn, "c-stuck");
        assert_eq!(
            status, "drafting",
            "脏 contract 必须回退到 drafting，否则签约按钮永久消失"
        );
        assert!(signed_at.is_none(), "回退后 signed_at 必须清空");

        let item_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM contract_items WHERE contract_id = 'c-stuck'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            item_count, 1,
            "contract_items 必须保留 —— 用户写的 scope 不能丢"
        );
    }

    /// 成功签约的 mission（mission.status='planned' + 有 tasks）→ 必须保持 signed。
    /// 守住"不误伤"的边界。
    #[test]
    fn does_not_touch_legitimately_signed_mission() {
        let conn = setup_db_pre_023();
        insert_mission(&conn, "m-ok", "planned");
        insert_contract(&conn, "c-ok", "m-ok", "signed", Some("2025-05-12 00:00:00"));
        insert_task(&conn, "t-ok", "m-ok");

        run(&conn).unwrap();

        let (status, signed_at) = read_contract_status(&conn, "c-ok");
        assert_eq!(
            status, "signed",
            "已成功签约 + 有 tasks 的 contract 不能被回退"
        );
        assert!(signed_at.is_some(), "signed_at 必须保留");
    }

    /// 边界 case：mission='preflight' + contract='signed' + 居然有 tasks。
    /// 实际不会发生，但 migration 谨慎一些 —— 既然有 tasks，就当 sign 已完成，不动。
    #[test]
    fn does_not_touch_signed_preflight_with_tasks_present() {
        let conn = setup_db_pre_023();
        insert_mission(&conn, "m-weird", "preflight");
        insert_contract(
            &conn,
            "c-weird",
            "m-weird",
            "signed",
            Some("2025-05-12 00:00:00"),
        );
        insert_task(&conn, "t-weird", "m-weird");

        run(&conn).unwrap();

        let (status, _) = read_contract_status(&conn, "c-weird");
        assert_eq!(status, "signed", "有 tasks 时不视为脏数据");
    }

    /// 幂等：连续跑两次 migration（人为复位 schema_migrations）效果相同。
    #[test]
    fn is_idempotent() {
        let conn = setup_db_pre_023();
        insert_mission(&conn, "m-idem", "preflight");
        insert_contract(
            &conn,
            "c-idem",
            "m-idem",
            "signed",
            Some("2025-05-12 00:00:00"),
        );

        run(&conn).unwrap();
        let (status1, _) = read_contract_status(&conn, "c-idem");

        // 让 023 再跑一次
        conn.execute(
            "DELETE FROM schema_migrations WHERE name = '023_retryable_flow_recover_stuck_signed_contracts'",
            [],
        ).unwrap();
        run(&conn).unwrap();
        let (status2, _) = read_contract_status(&conn, "c-idem");

        assert_eq!(status1, "drafting");
        assert_eq!(status2, "drafting");
    }
}

#[cfg(test)]
mod migration_024_tests {
    //! 回归测试：024 给 task_dependencies 加 kind 列 + backfill。
    //!
    //! 表达的不变量：
    //!   "边上 artifact_refs 解析到的 artifact_type 全部 ∈ doc-set"  ==>  kind='reference'
    //!   否则  ==>  kind='producer'
    //!
    //! 覆盖：① doc-only 边被标 reference；② 含 code 的边保持 producer；
    //! ③ 空 artifact_refs 的纯拓扑边保持 producer；④ ALTER 不破坏旧索引。
    use super::run;
    use rusqlite::Connection;

    fn setup_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        run(&conn).unwrap();
        conn
    }

    fn insert_mission(conn: &Connection, id: &str) {
        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES (?, ?, ?, 'planned')",
            rusqlite::params![id, "T", "D"],
        )
        .unwrap();
    }

    fn insert_task_with_produces(
        conn: &Connection,
        id: &str,
        mission_id: &str,
        produces_json: &str,
    ) {
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, complexity, status, produces_artifacts)
             VALUES (?, ?, ?, ?, ?, 'pending', ?)",
            rusqlite::params![id, mission_id, "title", "desc", "low", produces_json],
        )
        .unwrap();
    }

    fn insert_dep(conn: &Connection, task_id: &str, depends_on: &str, refs_json: &str) {
        // 注意：迁移已经跑过，所以这里必须显式不写 kind（让 DEFAULT 生效），
        // 但 backfill 已在 migration 内完成 —— 我们要的是 backfill 完之后再插，
        // 故手动复跑 backfill 的核心 UPDATE 来验证逻辑（migration 不会重跑）。
        conn.execute(
            "INSERT INTO task_dependencies (task_id, depends_on, artifact_refs) VALUES (?, ?, ?)",
            rusqlite::params![task_id, depends_on, refs_json],
        )
        .unwrap();
    }

    /// 把 migration 024 的 backfill 子句单独再跑一次，覆盖手动 insert 的行。
    /// 与 migration 内的 UPDATE 语句保持一致，否则就是测试在演戏。
    fn rerun_backfill(conn: &Connection) {
        conn.execute_batch(
            r#"
            WITH ref_types AS (
                SELECT
                    td.task_id,
                    td.depends_on,
                    json_extract(
                        t_up.produces_artifacts,
                        '$[' || (
                            SELECT key FROM json_each(t_up.produces_artifacts)
                            WHERE json_extract(value, '$.local_name') = substr(
                                json_each_refs.value,
                                instr(json_each_refs.value, '.') + 1
                            )
                            LIMIT 1
                        ) || '].type'
                    ) AS artifact_type
                FROM task_dependencies td
                JOIN tasks t_up ON t_up.id = td.depends_on
                JOIN json_each(td.artifact_refs) AS json_each_refs
            ),
            edge_classification AS (
                SELECT
                    task_id,
                    depends_on,
                    COUNT(*) AS total_refs,
                    SUM(CASE WHEN artifact_type IN
                        ('design_doc', 'api_spec', 'schema', 'docs', 'report')
                        THEN 1 ELSE 0 END) AS doc_refs
                FROM ref_types
                GROUP BY task_id, depends_on
            )
            UPDATE task_dependencies
            SET kind = 'reference'
            WHERE (task_id, depends_on) IN (
                SELECT task_id, depends_on
                FROM edge_classification
                WHERE total_refs > 0 AND doc_refs = total_refs
            );
            "#,
        )
        .unwrap();
    }

    fn read_kind(conn: &Connection, task_id: &str, depends_on: &str) -> String {
        conn.query_row(
            "SELECT kind FROM task_dependencies WHERE task_id = ? AND depends_on = ?",
            rusqlite::params![task_id, depends_on],
            |row| row.get(0),
        )
        .unwrap()
    }

    /// 上游产 design_doc，边只携带这一个 doc → reference。
    #[test]
    fn classifies_doc_only_edge_as_reference() {
        let conn = setup_db();
        insert_mission(&conn, "m1");
        insert_task_with_produces(
            &conn,
            "architect",
            "m1",
            r#"[{"local_name":"architecture_doc","type":"design_doc","summary":"x"}]"#,
        );
        insert_task_with_produces(&conn, "impl", "m1", "[]");
        insert_dep(
            &conn,
            "impl",
            "architect",
            r#"["architect.architecture_doc"]"#,
        );

        rerun_backfill(&conn);

        assert_eq!(read_kind(&conn, "impl", "architect"), "reference");
    }

    /// 边携带 code_module → producer（实物依赖必须保持 producer 默认）。
    #[test]
    fn classifies_code_module_edge_as_producer() {
        let conn = setup_db();
        insert_mission(&conn, "m1");
        insert_task_with_produces(
            &conn,
            "engine",
            "m1",
            r#"[{"local_name":"engine_module","type":"code_module","summary":"x"}]"#,
        );
        insert_task_with_produces(&conn, "ui", "m1", "[]");
        insert_dep(&conn, "ui", "engine", r#"["engine.engine_module"]"#);

        rerun_backfill(&conn);

        assert_eq!(read_kind(&conn, "ui", "engine"), "producer");
    }

    /// 混合边：一个 doc + 一个 code 同时被消费 → producer（保守，任一非 doc 即视为实物依赖）。
    #[test]
    fn classifies_mixed_edge_as_producer() {
        let conn = setup_db();
        insert_mission(&conn, "m1");
        insert_task_with_produces(
            &conn,
            "src",
            "m1",
            r#"[{"local_name":"doc1","type":"design_doc","summary":""},
                {"local_name":"code1","type":"code_module","summary":""}]"#,
        );
        insert_task_with_produces(&conn, "dst", "m1", "[]");
        insert_dep(&conn, "dst", "src", r#"["src.doc1","src.code1"]"#);

        rerun_backfill(&conn);

        assert_eq!(read_kind(&conn, "dst", "src"), "producer");
    }

    /// 空 artifact_refs（老/纯拓扑边）→ producer。绝对不能误标 reference 而被 UI 隐藏。
    #[test]
    fn classifies_empty_refs_edge_as_producer() {
        let conn = setup_db();
        insert_mission(&conn, "m1");
        insert_task_with_produces(&conn, "a", "m1", "[]");
        insert_task_with_produces(&conn, "b", "m1", "[]");
        insert_dep(&conn, "b", "a", "[]");

        rerun_backfill(&conn);

        assert_eq!(read_kind(&conn, "b", "a"), "producer");
    }

    /// api_spec / schema / docs / report 同样属于 doc-set。
    #[test]
    fn classifies_all_doc_like_types_as_reference() {
        let conn = setup_db();
        insert_mission(&conn, "m1");
        for (i, ty) in ["api_spec", "schema", "docs", "report"].iter().enumerate() {
            let up = format!("up{i}");
            let down = format!("dn{i}");
            insert_task_with_produces(
                &conn,
                &up,
                "m1",
                &format!(
                    r#"[{{"local_name":"a","type":"{ty}","summary":""}}]"#,
                    ty = ty
                ),
            );
            insert_task_with_produces(&conn, &down, "m1", "[]");
            insert_dep(&conn, &down, &up, &format!(r#"["{up}.a"]"#));
        }

        rerun_backfill(&conn);

        for i in 0..4 {
            assert_eq!(
                read_kind(&conn, &format!("dn{i}"), &format!("up{i}")),
                "reference"
            );
        }
    }
}

#[cfg(test)]
mod migration_041_tests {
    //! 回归测试：041 扩展 agent_events CHECK 约束，新增 context_stats 和 assistant_text。
    //!
    //! 测试覆盖：① 旧数据迁移后仍保留；② 新 kind 可插入；③ 旧 kind 仍可插入；④ 无效 kind 被拒绝。
    use super::{run, MIGRATIONS};
    use crate::db::queries::{get_events_for_agent, insert_agent, insert_event_with_meta};
    use rusqlite::Connection;

    /// 跑到 040 为止，插入旧数据，再跑 041。
    fn setup_db_pre_041() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS schema_migrations (
                 name TEXT PRIMARY KEY,
                 applied_at TEXT NOT NULL DEFAULT (datetime('now'))
             );",
        )
        .unwrap();
        for (name, sql) in MIGRATIONS {
            if *name == "041_add_context_stats_assistant_text_event_kinds" {
                break;
            }
            conn.execute_batch(sql).unwrap();
            conn.execute("INSERT INTO schema_migrations (name) VALUES (?)", [*name])
                .unwrap();
        }
        conn
    }

    fn event_created_at(index: usize) -> String {
        format!("2026-01-01 00:00:{index:02}")
    }

    /// 真实 pre-041 fixture 在跑 041 之前必须还不允许新 kind。
    #[test]
    fn pre_041_fixture_rejects_new_kinds_before_migration() {
        let conn = setup_db_pre_041();
        insert_agent(&conn, "agent-pre", "test").unwrap();

        let err =
            insert_event_with_meta(&conn, "ev-pre", "agent-pre", 1, "context_stats", "x", None)
                .unwrap_err();

        assert!(
            err.to_string().contains("CHECK constraint failed"),
            "pre-041 schema must reject context_stats via CHECK, got {err}"
        );
    }

    fn count_events(conn: &Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM agent_events", [], |row| row.get(0))
            .unwrap()
    }

    /// 旧 agent_events 数据迁移后仍保留，包括 040 新增 kind 与所有复制列。
    #[test]
    fn preserves_old_data_after_migration() {
        const OLD_KINDS: &[&str] = &[
            "llm_call",
            "tool_use",
            "tool_result",
            "checkpoint",
            "error",
            "message",
            "status_change",
            "review",
            "system_hint",
            "guardrail_pass",
            "guardrail_fail",
            "guardrail_summary",
            "note_applied",
            "tool_progress",
            "tool_summary",
            "compact",
            "todo_update",
            "recovery_attempt",
            "recovery_succeeded",
            "hook_executed",
            "hook_inject",
            "hook_prevented",
            "tool_result_policy",
            "contract_pass",
            "contract_fail",
        ];

        let conn = setup_db_pre_041();
        insert_agent(&conn, "agent-1", "test").unwrap();
        for (idx, kind) in OLD_KINDS.iter().enumerate() {
            let id = format!("ev-old-{idx}");
            let content = format!("content-{kind}");
            let meta = format!(r#"{{"kind":"{kind}","idx":{idx}}}"#);
            insert_event_with_meta(
                &conn,
                &id,
                "agent-1",
                idx as i64 + 10,
                kind,
                &content,
                Some(&meta),
            )
            .unwrap();
            conn.execute(
                "UPDATE agent_events SET created_at = ? WHERE id = ?",
                rusqlite::params![event_created_at(idx), id],
            )
            .unwrap();
        }

        assert_eq!(
            count_events(&conn),
            OLD_KINDS.len() as i64,
            "events before migration"
        );

        run(&conn).unwrap();

        let events = get_events_for_agent(&conn, "agent-1").unwrap();
        assert_eq!(
            events.len(),
            OLD_KINDS.len(),
            "all events survive migration"
        );
        for (idx, kind) in OLD_KINDS.iter().enumerate() {
            let event = events
                .iter()
                .find(|event| event.id == format!("ev-old-{idx}"))
                .unwrap_or_else(|| panic!("missing ev-old-{idx}"));
            assert_eq!(event.agent_id, "agent-1");
            assert_eq!(event.step, idx as i64 + 10);
            assert_eq!(event.kind, *kind);
            assert_eq!(event.content, format!("content-{kind}"));
            assert_eq!(
                event.meta.as_deref(),
                Some(format!(r#"{{"kind":"{kind}","idx":{idx}}}"#).as_str())
            );
            assert_eq!(event.created_at, event_created_at(idx));
        }
    }

    /// 新 kind context_stats 和 assistant_text 可以通过真实 query helper 插入读取。
    #[test]
    fn allows_new_kinds_context_stats_and_assistant_text() {
        let conn = setup_db_pre_041();
        run(&conn).unwrap();
        insert_agent(&conn, "agent-2", "test").unwrap();

        insert_event_with_meta(
            &conn,
            "ev-cs",
            "agent-2",
            1,
            "context_stats",
            r#"{"tokens":100}"#,
            Some(r#"{"source":"test"}"#),
        )
        .unwrap();
        insert_event_with_meta(
            &conn,
            "ev-at",
            "agent-2",
            2,
            "assistant_text",
            "hello",
            None,
        )
        .unwrap();

        let events = get_events_for_agent(&conn, "agent-2").unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, "context_stats");
        assert_eq!(events[0].content, r#"{"tokens":100}"#);
        assert_eq!(events[0].meta.as_deref(), Some(r#"{"source":"test"}"#));
        assert_eq!(events[1].kind, "assistant_text");
        assert_eq!(events[1].content, "hello");
    }

    /// 040 新增 kind 迁移后仍可插入。
    #[test]
    fn allows_contract_validation_kinds_after_migration() {
        let conn = setup_db_pre_041();
        run(&conn).unwrap();
        insert_agent(&conn, "agent-3", "test").unwrap();

        insert_event_with_meta(&conn, "ev-pass", "agent-3", 1, "contract_pass", "ok", None)
            .unwrap();
        insert_event_with_meta(&conn, "ev-fail", "agent-3", 2, "contract_fail", "bad", None)
            .unwrap();

        let events = get_events_for_agent(&conn, "agent-3").unwrap();
        assert_eq!(events[0].kind, "contract_pass");
        assert_eq!(events[1].kind, "contract_fail");
    }

    /// 无效 kind 被 CHECK 约束拒绝。
    #[test]
    fn rejects_invalid_kind() {
        let conn = setup_db_pre_041();
        run(&conn).unwrap();
        insert_agent(&conn, "agent-4", "test").unwrap();

        let err = insert_event_with_meta(&conn, "ev-bad", "agent-4", 1, "invalid_kind", "x", None)
            .unwrap_err();
        assert!(
            err.to_string().contains("CHECK constraint failed"),
            "invalid kind must be rejected by CHECK constraint, got {err}"
        );
    }
}

#[cfg(test)]
mod mission_delivery_plane_migration_tests {
    use super::run;
    use rusqlite::Connection;

    fn recreate_weak_041_tables(conn: &Connection) {
        conn.execute_batch(
            r#"
            PRAGMA foreign_keys=OFF;

            DROP TABLE IF EXISTS task_handoff_packets;
            DROP TABLE IF EXISTS mission_deliveries;
            DROP INDEX IF EXISTS idx_task_handoffs_mission;
            DROP INDEX IF EXISTS idx_mission_deliveries_status;

            CREATE TABLE task_handoff_packets (
                task_id TEXT PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
                mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
                packet_json TEXT NOT NULL,
                generation_status TEXT NOT NULL DEFAULT 'generated'
                    CHECK (generation_status IN ('agent_authored', 'generated', 'fallback')),
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at TEXT NOT NULL DEFAULT (datetime('now'))
            );

            CREATE INDEX idx_task_handoffs_mission
                ON task_handoff_packets(mission_id, updated_at);

            CREATE TABLE mission_deliveries (
                mission_id TEXT PRIMARY KEY REFERENCES missions(id) ON DELETE CASCADE,
                version INTEGER NOT NULL DEFAULT 1,
                snapshot_json TEXT NOT NULL,
                generation_status TEXT NOT NULL DEFAULT 'generated'
                    CHECK (generation_status IN ('generated', 'degraded', 'failed')),
                curator_model TEXT,
                source_task_ids TEXT NOT NULL DEFAULT '[]',
                source_event_ids TEXT NOT NULL DEFAULT '[]',
                stale INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at TEXT NOT NULL DEFAULT (datetime('now'))
            );

            CREATE INDEX idx_mission_deliveries_status
                ON mission_deliveries(generation_status, updated_at);

            INSERT OR IGNORE INTO schema_migrations (name)
                VALUES ('041_mission_delivery_plane');
            DELETE FROM schema_migrations
                WHERE name = '043_harden_mission_delivery_plane';

            PRAGMA foreign_keys=ON;
            "#,
        )
        .unwrap();
    }

    #[test]
    fn hardening_migration_repairs_already_applied_weak_041() {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        run(&conn).expect("base migrations run");
        recreate_weak_041_tables(&conn);

        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES ('m1', 'Mission 1', 'Build app', 'completed')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES ('m2', 'Mission 2', 'Build app', 'completed')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, status) VALUES ('t1', 'm1', 'Task', 'Do work', 'completed')",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, status) VALUES ('t2', 'm1', 'Task 2', 'Do more work', 'completed')",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO task_handoff_packets (task_id, mission_id, packet_json, generation_status)
             VALUES ('t1', 'm1', '{\"summary\":\"valid\"}', 'generated')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO task_handoff_packets (task_id, mission_id, packet_json, generation_status)
             VALUES ('t2', 'm2', '{\"summary\":\"wrong mission\"}', 'generated')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mission_deliveries (mission_id, version, snapshot_json, generation_status, stale)
             VALUES ('m1', 1, '{}', 'generated', 2)",
            [],
        )
        .unwrap();

        run(&conn).expect("hardening migration runs");

        let hardening_applied: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM schema_migrations WHERE name = '043_harden_mission_delivery_plane'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(hardening_applied, 1);

        let stale: i64 = conn
            .query_row(
                "SELECT stale FROM mission_deliveries WHERE mission_id = 'm1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stale, 1);

        let invalid_stale = conn.execute(
            "INSERT INTO mission_deliveries (mission_id, version, snapshot_json, generation_status, stale)
             VALUES ('m2', 1, '{}', 'generated', 2)",
            [],
        );
        assert!(
            invalid_stale.is_err(),
            "hardened mission_deliveries.stale must reject non-boolean values"
        );

        let cross_mission = conn.execute(
            "INSERT INTO task_handoff_packets (task_id, mission_id, packet_json, generation_status)
             VALUES ('t1', 'm2', '{\"summary\":\"wrong mission\"}', 'generated')",
            [],
        );
        assert!(
            cross_mission.is_err(),
            "hardened handoff table must reject task/mission mismatches"
        );

        let copied_handoffs: i64 = conn
            .query_row("SELECT COUNT(*) FROM task_handoff_packets", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(copied_handoffs, 1);
    }

    /// 老库里这个迁移是以 `042_harden_mission_delivery_plane` 记录的。改名成 `043_`
    /// 后必须认出旧记录并跳过——它是破坏性迁移（DROP + 重建两张表），重跑会清空
    /// 已有的 handoff / delivery 数据。
    #[test]
    fn legacy_042_hardening_record_is_renamed_not_rerun() {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        run(&conn).expect("migrations run");

        // 把库倒回“老库”形态：迁移记录用旧名字。
        conn.execute(
            "UPDATE schema_migrations SET name = '042_harden_mission_delivery_plane' \
             WHERE name = '043_harden_mission_delivery_plane'",
            [],
        )
        .unwrap();

        // 塞一行数据；若迁移被重跑，这行会随 DROP TABLE 一起消失。
        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES ('m1', 'Mission', 'Build', 'completed')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, status) VALUES ('t1', 'm1', 'Task', 'Work', 'completed')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO task_handoff_packets (task_id, mission_id, packet_json, generation_status) \
             VALUES ('t1', 'm1', '{\"summary\":\"survives\"}', 'generated')",
            [],
        )
        .unwrap();

        run(&conn).expect("second run must be a no-op for this migration");

        let survived: String = conn
            .query_row(
                "SELECT packet_json FROM task_handoff_packets WHERE task_id = 't1'",
                [],
                |row| row.get(0),
            )
            .expect("handoff row must survive the rename");
        assert!(
            survived.contains("survives"),
            "破坏性迁移被重跑了，已有 handoff 数据被清空"
        );

        // 旧记录改名到新名字，且不留孤儿。
        let old_name: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM schema_migrations WHERE name = '042_harden_mission_delivery_plane'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_name, 0, "旧迁移名必须被清理");

        let new_name: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM schema_migrations WHERE name = '043_harden_mission_delivery_plane'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(new_name, 1, "改名后必须恰好有一条记录");
    }

    /// 迁移前缀必须唯一，否则后续加迁移容易接错号。
    #[test]
    fn migration_prefixes_are_unique_and_ordered() {
        let mut prefixes: Vec<&str> = super::MIGRATIONS
            .iter()
            .map(|(name, _)| name.split('_').next().expect("migration name has a prefix"))
            .collect();
        let total = prefixes.len();
        prefixes.sort_unstable();
        prefixes.dedup();
        assert_eq!(
            prefixes.len(),
            total,
            "存在重复的迁移编号前缀，请给新迁移用下一个未占用的编号"
        );

        let names: Vec<&str> = super::MIGRATIONS.iter().map(|(name, _)| *name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted, "MIGRATIONS 必须按编号升序排列");
    }

    #[test]
    fn migration_creates_handoff_and_delivery_tables() {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        run(&conn).expect("migrations run");

        let handoff_sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'task_handoff_packets'",
                [],
                |row| row.get(0),
            )
            .expect("task_handoff_packets table exists");
        assert!(handoff_sql.contains("packet_json"));
        assert!(handoff_sql.contains("generation_status"));

        let delivery_sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'mission_deliveries'",
                [],
                |row| row.get(0),
            )
            .expect("mission_deliveries table exists");
        assert!(delivery_sql.contains("snapshot_json"));
        assert!(delivery_sql.contains("curator_model"));

        let handoff_indexes: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_task_handoffs_mission'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(handoff_indexes, 1);

        let tasks_mission_index_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_tasks_id_mission'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tasks_mission_index_count, 1);
        assert!(
            handoff_sql.contains("FOREIGN KEY (task_id, mission_id)")
                && handoff_sql.contains("REFERENCES tasks(id, mission_id)"),
            "task_handoff_packets must enforce task_id/mission_id consistency: {handoff_sql}"
        );
        assert!(
            delivery_sql.contains("CHECK (stale IN (0, 1))"),
            "mission_deliveries.stale must be constrained to booleans: {delivery_sql}"
        );
    }

    #[test]
    fn migration_rejects_cross_mission_handoff_and_invalid_stale() {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        run(&conn).expect("migrations run");
        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES ('m1', 'Mission 1', 'Build app', 'completed')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES ('m2', 'Mission 2', 'Build app', 'completed')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, status) VALUES ('t1', 'm1', 'Task', 'Do work', 'completed')",
            [],
        )
        .unwrap();

        let cross_mission = conn.execute(
            "INSERT INTO task_handoff_packets (task_id, mission_id, packet_json, generation_status)
             VALUES ('t1', 'm2', '{\"summary\":\"wrong mission\"}', 'generated')",
            [],
        );
        assert!(
            cross_mission.is_err(),
            "handoff for a task must not be attachable to a different mission"
        );

        let invalid_stale = conn.execute(
            "INSERT INTO mission_deliveries (mission_id, version, snapshot_json, generation_status, stale)
             VALUES ('m1', 1, '{}', 'generated', 2)",
            [],
        );
        assert!(
            invalid_stale.is_err(),
            "mission_deliveries.stale must reject non-boolean values"
        );
    }
}

#[cfg(test)]
mod rework_plane_migration_tests {
    //! 回归测试：044-046 引入返工闭环 + 并行去重的 schema。
    //!
    //! 覆盖：
    //! - 044: tasks 新增 4 列（original_task_id/iteration/superseded_by/rework_reason）
    //!        + 3 张表（task_defect_reports/rework_waves）+ missions 2 列
    //! - 045: mission_exploration_cache
    //! - 046: agent_events.kind 扩展（5 个新 kind，保留 041 的 context_stats/assistant_text）
    //! - 既有数据完整性：旧 mission/task 在迁移后 iteration=1 / superseded_by=NULL
    use super::run;
    use rusqlite::Connection;

    #[test]
    fn migration_044_adds_rework_columns_and_tables() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        run(&conn).unwrap();

        // tasks 新增 4 列（默认值验证）
        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES ('m1', 'Test', '', 'draft')",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, status)
             VALUES ('t1', 'm1', 'Original task', 'Do work', 'completed')",
            [],
        )
        .unwrap();
        let (original_task_id, iteration, superseded_by): (Option<String>, i64, Option<String>) =
            conn.query_row(
                "SELECT original_task_id, iteration, superseded_by FROM tasks WHERE id = 't1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(original_task_id, None);
        assert_eq!(iteration, 1);
        assert_eq!(superseded_by, None);

        // task_defect_reports 表存在且 CHECK 约束生效
        let valid_defect = conn.execute(
            "INSERT INTO task_defect_reports
               (id, mission_id, target_task_id, source, severity, description, status)
             VALUES ('d1', 'm1', 't1', 'downstream_agent', 'blocking', 'Test defect', 'open')",
            [],
        );
        assert!(valid_defect.is_ok());

        let invalid_source = conn.execute(
            "INSERT INTO task_defect_reports
               (id, mission_id, target_task_id, source, severity, description, status)
             VALUES ('d2', 'm1', 't1', 'invalid_source', 'blocking', 'Test', 'open')",
            [],
        );
        assert!(
            invalid_source.is_err(),
            "defect.source must respect CHECK constraint"
        );

        // rework_waves 表存在
        let wave = conn.execute(
            "INSERT INTO rework_waves (id, mission_id, defect_id, root_task_id)
             VALUES ('w1', 'm1', 'd1', 't1')",
            [],
        );
        assert!(wave.is_ok());

        // missions 新增 2 列
        let (waves_used, exhausted_at): (i64, Option<String>) = conn.query_row(
            "SELECT rework_waves_used, rework_budget_exhausted_at FROM missions WHERE id = 'm1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(waves_used, 0);
        assert_eq!(exhausted_at, None);
    }

    #[test]
    fn migration_045_adds_exploration_cache() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        run(&conn).unwrap();

        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES ('m1', 'Test', '', 'draft')",
            [],
        ).unwrap();

        // tool_memo 类型可插入
        let memo = conn.execute(
            "INSERT INTO mission_exploration_cache
               (id, mission_id, kind, cache_key, base_commit, payload, digest)
             VALUES ('c1', 'm1', 'tool_memo', 'abc123', 'abcdef0', 'result', 'short')",
            [],
        );
        assert!(memo.is_ok());

        // pitfall 类型可插入
        let pitfall = conn.execute(
            "INSERT INTO mission_exploration_cache
               (id, mission_id, kind, cache_key, base_commit, payload, digest)
             VALUES ('c2', 'm1', 'pitfall', 'build_fail', '', 'stderr...', 'build failed')",
            [],
        );
        assert!(pitfall.is_ok());

        // env_fact 类型可插入
        let env_fact = conn.execute(
            "INSERT INTO mission_exploration_cache
               (id, mission_id, kind, cache_key, base_commit, payload, digest)
             VALUES ('c3', 'm1', 'env_fact', 'test_command', '', 'npm test', 'npm test')",
            [],
        );
        assert!(env_fact.is_ok());

        // 无效 kind 被拒
        let invalid = conn.execute(
            "INSERT INTO mission_exploration_cache
               (id, mission_id, kind, cache_key, base_commit, payload, digest)
             VALUES ('c4', 'm1', 'invalid_kind', 'key', '', 'data', 'digest')",
            [],
        );
        assert!(invalid.is_err(), "cache.kind must respect CHECK constraint");

        // 唯一索引生效
        let dup = conn.execute(
            "INSERT INTO mission_exploration_cache
               (id, mission_id, kind, cache_key, base_commit, payload, digest)
             VALUES ('c1x', 'm1', 'tool_memo', 'abc123', 'abcdef0', 'result', 'short')",
            [],
        );
        assert!(
            dup.is_err(),
            "idx_exploration_cache_key must enforce uniqueness"
        );
    }

    #[test]
    fn migration_046_extends_agent_events_kinds() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        run(&conn).unwrap();

        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES ('m1', 'Test', '', 'draft')",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, status)
             VALUES ('t1', 'm1', 'Task', 'Work', 'running')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agents (id, name, task_id, status)
             VALUES ('a1', 'agent-1', 't1', 'running')",
            [],
        )
        .unwrap();

        // 041 引入的 context_stats / assistant_text 仍然可用（证明用的是 041 而非 040 模板）
        let context_stats = conn.execute(
            "INSERT INTO agent_events (id, agent_id, step, kind, content)
             VALUES ('e1', 'a1', 1, 'context_stats', '{}')",
            [],
        );
        assert!(
            context_stats.is_ok(),
            "context_stats from 041 must still be valid"
        );

        let assistant_text = conn.execute(
            "INSERT INTO agent_events (id, agent_id, step, kind, content)
             VALUES ('e2', 'a1', 2, 'assistant_text', 'text')",
            [],
        );
        assert!(
            assistant_text.is_ok(),
            "assistant_text from 041 must still be valid"
        );

        // 046 新增的 5 个 kind
        for (i, kind) in [
            "defect_reported",
            "defect_received",
            "rework_spawned",
            "cache_hit",
            "cache_seeded",
        ]
        .iter()
        .enumerate()
        {
            let res = conn.execute(
                "INSERT INTO agent_events (id, agent_id, step, kind, content)
                 VALUES (?1, 'a1', ?2, ?3, 'data')",
                &[
                    &format!("e_new_{i}"),
                    &(i as i64 + 10).to_string(),
                    &kind.to_string(),
                ],
            );
            assert!(res.is_ok(), "046 kind '{kind}' must be insertable");
        }

        // 无效 kind 被拒
        let invalid = conn.execute(
            "INSERT INTO agent_events (id, agent_id, step, kind, content)
             VALUES ('e99', 'a1', 99, 'invalid_kind', 'data')",
            [],
        );
        assert!(
            invalid.is_err(),
            "agent_events.kind must reject unknown values"
        );
    }

    #[test]
    fn old_data_compatibility() {
        // 模拟一个已有数据的 043 库升级到 044-046
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        run(&conn).unwrap();

        conn.execute(
            "INSERT INTO missions (id, title, description, status) VALUES ('m_old', 'Old Mission', '', 'completed')",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO tasks (id, mission_id, title, description, status)
             VALUES ('t_old', 'm_old', 'Old Task', 'Work', 'completed')",
            [],
        )
        .unwrap();

        // 既有 task 默认值验证
        let (iteration, superseded_by): (i64, Option<String>) = conn
            .query_row(
                "SELECT iteration, superseded_by FROM tasks WHERE id = 't_old'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(iteration, 1, "existing tasks must default to iteration=1");
        assert_eq!(
            superseded_by, None,
            "existing tasks must have superseded_by=NULL"
        );

        // 既有 mission 预算默认为 0
        let waves_used: i64 = conn
            .query_row(
                "SELECT rework_waves_used FROM missions WHERE id = 'm_old'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(waves_used, 0);
    }

    /// AC-8：真·迁移兼容。
    ///
    /// 上面那个 `old_data_compatibility` 先跑完全部迁移再插数据，测的是"新库里
    /// 的默认值"，**不是**"旧数据被迁移之后还对不对"——044 如果写成
    /// `ADD COLUMN iteration INTEGER NOT NULL DEFAULT 1` 之外的任何形式，
    /// 它照样能过。这里按 `setup_db_pre_041` 的老办法造一个真正的 043 库：
    /// 先只跑到 043，把数据插进去，再跑 044-046。
    ///
    /// 断言的重点是 frontier 逐行一致。frontier 决定"哪些分支合进 main"，
    /// 是这次改动里唯一一个既被返工平面重写、又被每个旧 mission 依赖的查询；
    /// 它要是对旧数据变了行为，交付结果就会静默改变，而没有任何测试会红。
    fn setup_db_pre_044() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS schema_migrations (
                 name TEXT PRIMARY KEY,
                 applied_at TEXT NOT NULL DEFAULT (datetime('now'))
             );",
        )
        .unwrap();
        for (name, sql) in super::MIGRATIONS {
            if *name == "044_rework_plane" {
                break;
            }
            conn.execute_batch(sql).unwrap();
            conn.execute("INSERT INTO schema_migrations (name) VALUES (?)", [*name])
                .unwrap();
        }
        conn
    }

    /// 043 时代的 frontier 查询，逐字保留。
    ///
    /// 故意抄一份而不是调用 `queries::get_frontier_completed_tasks`——后者已经
    /// 被改成带 `superseded_by IS NULL` 的新版，用它算"迁移前的期望值"就是拿
    /// 新实现证明新实现，这个测试会变成一句空话。
    fn frontier_pre_044(conn: &Connection, mission_id: &str) -> Vec<String> {
        let mut stmt = conn
            .prepare(
                "SELECT t.id
                 FROM tasks t
                 WHERE t.mission_id = ?1
                   AND t.status = 'completed'
                   AND NOT EXISTS (
                     SELECT 1 FROM task_dependencies td
                     JOIN tasks ts ON ts.id = td.task_id
                     WHERE td.depends_on = t.id
                       AND ts.status = 'completed'
                   )
                 ORDER BY t.completed_at ASC, t.id ASC",
            )
            .unwrap();
        let rows = stmt
            .query_map([mission_id], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        rows
    }

    #[test]
    fn ac8_legacy_mission_survives_044_to_046_with_identical_frontier() {
        let conn = setup_db_pre_044();

        // 043 时代的库里不该有返工列——否则下面的"迁移前"根本不是迁移前。
        assert!(
            conn.query_row("SELECT superseded_by FROM tasks LIMIT 1", [], |_| Ok(()))
                .is_err(),
            "pre-044 fixture must not already have the rework columns"
        );

        conn.execute(
            "INSERT INTO missions (id, title, description, status)
             VALUES ('m_legacy', 'Legacy', 'Shipped before rework existed', 'completed')",
            [],
        )
        .unwrap();

        // 菱形 + 一个未完成的旁支，把 frontier 的两条规则都压到：
        //   A→B, A→C, B→D, C→D 全 completed  → 只有 D 在 frontier
        //   A→E 且 E 仍是 pending             → E 不算"已完成后继"，但也不进 frontier
        for (id, status, done_at) in [
            ("A", "completed", Some("2026-04-01 00:00:00")),
            ("B", "completed", Some("2026-04-01 00:00:01")),
            ("C", "completed", Some("2026-04-01 00:00:02")),
            ("D", "completed", Some("2026-04-01 00:00:03")),
            ("E", "pending", None),
        ] {
            conn.execute(
                "INSERT INTO tasks (id, mission_id, title, description, status, assigned_agent_id, completed_at)
                 VALUES (?1, 'm_legacy', ?1, 'legacy work', ?2, ?3, ?4)",
                rusqlite::params![id, status, format!("ag-{id}"), done_at],
            )
            .unwrap();
        }
        for (child, parent) in [("B", "A"), ("C", "A"), ("D", "B"), ("D", "C"), ("E", "A")] {
            conn.execute(
                "INSERT INTO task_dependencies (task_id, depends_on) VALUES (?1, ?2)",
                rusqlite::params![child, parent],
            )
            .unwrap();
        }

        // 046 重建 agent_events：旧事件必须原样活下来，包括 041 那两个 kind。
        conn.execute(
            "INSERT INTO agents (id, name, task_id, status) VALUES ('ag-A', 'agent-A', 'A', 'completed')",
            [],
        )
        .unwrap();
        for (i, kind) in ["tool_use", "context_stats", "assistant_text"]
            .iter()
            .enumerate()
        {
            conn.execute(
                "INSERT INTO agent_events (id, agent_id, step, kind, content)
                 VALUES (?1, 'ag-A', ?2, ?3, ?4)",
                rusqlite::params![format!("e{i}"), i as i64, kind, format!("payload-{i}")],
            )
            .unwrap();
        }

        let frontier_before = frontier_pre_044(&conn, "m_legacy");
        assert_eq!(frontier_before, vec!["D".to_string()]);

        // ---- 迁移 ----
        run(&conn).unwrap();

        // 1. 既有行拿到正确的默认值（而不是 NULL iteration 之类）
        let mut stmt = conn
            .prepare(
                "SELECT id, iteration, original_task_id, superseded_by, rework_reason
                 FROM tasks WHERE mission_id = 'm_legacy' ORDER BY id",
            )
            .unwrap();
        let rows: Vec<(String, i64, Option<String>, Option<String>, Option<String>)> = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(rows.len(), 5);
        for (id, iteration, original, superseded, reason) in &rows {
            assert_eq!(*iteration, 1, "{id}: legacy tasks are the first attempt");
            assert_eq!(*original, None, "{id}: legacy tasks head their own chain");
            assert_eq!(*superseded, None, "{id}: nothing supersedes legacy tasks");
            assert_eq!(*reason, None, "{id}: legacy tasks were never reworked");
        }

        // 2. 046 的表重建没吃掉历史事件
        let events: Vec<(String, String)> = conn
            .prepare("SELECT kind, content FROM agent_events ORDER BY step")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            events,
            vec![
                ("tool_use".to_string(), "payload-0".to_string()),
                ("context_stats".to_string(), "payload-1".to_string()),
                ("assistant_text".to_string(), "payload-2".to_string()),
            ],
            "046 rebuilds agent_events; existing rows must come through untouched"
        );

        // 3. 主断言：新 frontier 查询在旧数据上逐行等于旧查询的结果
        let frontier_after = crate::db::queries::get_frontier_completed_tasks(&conn, "m_legacy")
            .unwrap()
            .into_iter()
            .map(|(id, _, _)| id)
            .collect::<Vec<_>>();
        assert_eq!(
            frontier_after, frontier_before,
            "AC-8: the rework-aware frontier must be row-for-row identical on legacy data"
        );
    }
}

#[cfg(test)]
mod migration_047_tests {
    use rusqlite::Connection;

    #[test]
    fn prunes_transitive_producer_edges_and_keeps_reference_edges() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE task_dependencies (
                task_id TEXT NOT NULL,
                depends_on TEXT NOT NULL,
                kind TEXT NOT NULL DEFAULT 'producer',
                PRIMARY KEY (task_id, depends_on)
            );",
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO task_dependencies (task_id, depends_on) VALUES
                ('A', 'B'), ('B', 'C'), ('C', 'D'),
                ('A', 'C'), ('A', 'D'), ('B', 'D');
             INSERT INTO task_dependencies (task_id, depends_on, kind) VALUES
                ('C', 'A', 'reference');",
        )
        .unwrap();

        let (_, sql) = super::MIGRATIONS
            .iter()
            .find(|(name, _)| *name == "047_prune_transitive_task_dependencies")
            .expect("migration 047 must be registered");
        conn.execute_batch(sql).unwrap();

        let mut stmt = conn
            .prepare(
                "SELECT task_id, depends_on, kind FROM task_dependencies
                 ORDER BY task_id, depends_on",
            )
            .unwrap();
        let rows: Vec<(String, String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                ("A".into(), "B".into(), "producer".into()),
                ("B".into(), "C".into(), "producer".into()),
                ("C".into(), "A".into(), "reference".into()),
                ("C".into(), "D".into(), "producer".into()),
            ]
        );

        // Idempotent: running again removes nothing further.
        conn.execute_batch(sql).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM task_dependencies", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 4);
    }
}

#[cfg(test)]
mod migration_048_tests {
    use rusqlite::Connection;

    fn setup_pre_048() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS schema_migrations (
                 name TEXT PRIMARY KEY,
                 applied_at TEXT NOT NULL DEFAULT (datetime('now'))
             );",
        )
        .unwrap();
        for (name, sql) in super::MIGRATIONS {
            if *name == "048_thread_layer" {
                break;
            }
            conn.execute_batch(sql).unwrap();
            conn.execute("INSERT INTO schema_migrations (name) VALUES (?)", [*name])
                .unwrap();
        }
        conn
    }

    fn sql_048() -> &'static str {
        super::MIGRATIONS
            .iter()
            .find(|(name, _)| *name == "048_thread_layer")
            .map(|(_, sql)| *sql)
            .expect("migration 048 must be registered")
    }

    #[test]
    fn fresh_db_has_thread_tables_and_mission_columns() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        super::run(&conn).unwrap();

        for table in ["projects", "threads", "thread_messages", "thread_handoffs"] {
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [table],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(exists, 1, "缺少表 {table}");
        }

        let mut stmt = conn.prepare("PRAGMA table_info(missions)").unwrap();
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(cols.contains(&"project_id".to_string()));
        assert!(cols.contains(&"origin_thread_id".to_string()));

        // run() 幂等：再跑一遍不报错
        super::run(&conn).unwrap();
        let applied: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM schema_migrations WHERE name='048_thread_layer'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(applied, 1);
    }

    #[test]
    fn backfills_projects_mission_threads_and_chats() {
        let conn = setup_pre_048();
        conn.execute_batch(
            "INSERT INTO missions (id, title, status, repo_path, main_branch) VALUES
                ('m1', 'Mission One', 'completed', '/tmp/repo-a', 'main'),
                ('m2', 'Mission Two', 'running', '/tmp/repo-a', 'main'),
                ('m3', 'Legacy Mission', 'completed', NULL, NULL);
             INSERT INTO mission_chats (id, mission_id, role, content, created_at) VALUES
                ('c1', 'm1', 'user', 'hello', '2026-01-01 00:00:01'),
                ('c2', 'm1', 'assistant', 'world', '2026-01-01 00:00:02'),
                ('c3', 'm3', 'system', 'legacy note', '2026-01-01 00:00:03');",
        )
        .unwrap();

        conn.execute_batch(sql_048()).unwrap();

        // 去重后的 repo 生成 1 个 Project，再加 1 个 legacy Project
        let project_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0))
            .unwrap();
        assert_eq!(project_count, 2);
        let repo_project: String = conn
            .query_row(
                "SELECT id FROM projects WHERE repo_path = '/tmp/repo-a'",
                [],
                |r| r.get(0),
            )
            .unwrap();

        // 每个 mission 一条 mission thread，project_id 与 origin_thread_id 正确
        let thread_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM threads WHERE kind = 'mission'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(thread_count, 3);

        let (m1_project, m1_origin, m1_kind): (String, Option<String>, String) = conn
            .query_row(
                "SELECT m.project_id, m.origin_thread_id, t.kind
                 FROM missions m JOIN threads t ON t.id = m.origin_thread_id
                 WHERE m.id = 'm1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(m1_project, repo_project);
        assert!(m1_origin.is_some());
        assert_eq!(m1_kind, "mission");

        let (legacy_project, legacy_thread_mission): (String, String) = conn
            .query_row(
                "SELECT m.project_id, t.mission_id
                 FROM missions m JOIN threads t ON t.id = m.origin_thread_id
                 WHERE m.id = 'm3'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(legacy_project, "legacy");
        assert_eq!(legacy_thread_mission, "m3");

        // mission_chats 按 created_at 迁入对应线程
        let rows: Vec<(String, String, String)> = {
            let mut stmt = conn
                .prepare(
                    "SELECT tm.id, tm.role, tm.content
                     FROM thread_messages tm
                     JOIN missions m ON m.origin_thread_id = tm.thread_id
                     WHERE m.id = 'm1'
                     ORDER BY tm.created_at ASC",
                )
                .unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        assert_eq!(
            rows,
            vec![
                ("c1".into(), "user".into(), "hello".into()),
                ("c2".into(), "assistant".into(), "world".into()),
            ]
        );

        let metadata: String = conn
            .query_row(
                "SELECT metadata FROM thread_messages WHERE id = 'c1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let meta: serde_json::Value = serde_json::from_str(&metadata).unwrap();
        assert_eq!(meta["migrated_from"], "mission_chats");
        assert_eq!(meta["mission_id"], "m1");

        // 历史 completed mission 的 thread 为 idle，running 的为 mission_active
        let m2_status: String = conn
            .query_row(
                "SELECT t.status FROM missions m JOIN threads t ON t.id = m.origin_thread_id
                 WHERE m.id = 'm2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(m2_status, "mission_active");
        let m1_status: String = conn
            .query_row(
                "SELECT t.status FROM missions m JOIN threads t ON t.id = m.origin_thread_id
                 WHERE m.id = 'm1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(m1_status, "idle");
    }
}
