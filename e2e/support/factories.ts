const NOW = "2026-12-30T10:00:00Z";
const EXPIRES = "2099-12-30T10:00:00Z";

export function makeApproval(overrides: Record<string, unknown> = {}) {
  const kind = String(overrides.kind ?? "escalation");
  const payload =
    overrides.payload ??
    (kind === "escalation"
      ? JSON.stringify({
          title: "升级为后续 Mission？",
          rationale: "改动涉及多个模块，建议拆成子任务",
          estimated_tasks: 3,
          request_summary: "增加 refresh token 与登出流程",
        })
      : kind === "fetch"
        ? JSON.stringify({ url: "https://docs.example.com/oauth", host: "docs.example.com" })
        : JSON.stringify({ tool_name: "bash", summary: "rm -rf dist" }));
  return {
    id: `ap-${kind}-1`,
    mission_id: "m1",
    kind,
    agent_id: "a1",
    planner_session_id: null,
    chat_message_id: null,
    title: kind === "escalation" ? "升级为后续 Mission？" : "需要审批",
    payload,
    reason: "该操作会影响仓库状态",
    context_summary: "OAuth 登录任务",
    status: "pending",
    decision_note: null,
    decided_by: null,
    resolved_at: null,
    expires_at: EXPIRES,
    created_at: NOW,
    ...overrides,
  };
}

export function makeHandoff(overrides: Record<string, unknown> = {}) {
  return {
    schema_version: 1,
    artifact_id: "artifact-1",
    created_at: NOW,
    mission: {
      id: "m1",
      title: "添加 OAuth 登录",
      status: "completed",
      description: "为桌面端增加 OAuth 登录并补充测试",
    },
    origin_thread_id: "t1",
    parent_mission_id: null,
    summary: "已完成 OAuth 登录实现并通过全部测试。",
    outcome: "success",
    error_summary: null,
    contract: {
      signed: true,
      signed_at: NOW,
      budget_usd: 5,
      quality_threshold: 0.8,
      max_duration_hours: 2,
      scope_summary: ["OAuth 登录"],
      constraints_summary: [],
      exclusions_summary: [],
      assumptions_summary: [],
    },
    deliverables: [
      {
        id: "d1",
        title: "OAuth provider",
        summary: "支持 GitHub OAuth 登录",
        kind: "code",
        path: "src/auth/oauth.rs",
        source: "task-1",
        primary: true,
      },
    ],
    how_to_use: [{ title: "启动应用", detail: "运行 pnpm tauri dev" }],
    changes: {
      repo_path: "/tmp/agent_swarm",
      base_branch: "main",
      target_branch: "mission/m1",
      merge_status: "merged",
      merged_at: NOW,
      conflict_files: [],
      files: [{ path: "src/auth/oauth.rs", change_type: "added", additions: 42, deletions: 0 }],
      commits: [{ sha: "abc1234", message: "feat: add oauth login" }],
    },
    verification: [
      { name: "cargo test", command: "cargo test", status: "passed", output_excerpt: "ok" },
    ],
    known_limitations: [],
    open_defects: [
      {
        id: "def-1",
        severity: "minor",
        summary: "未处理 refresh token 过期",
        task_id: "task-1",
        status: "open",
      },
    ],
    artifacts: {
      delivery_id: "d1",
      report_id: "rep-1",
      contract_id: "c1",
      diff_ref: null,
      task_graph: { mission_id: "m1" },
    },
    cost: {
      total_cost_usd: 1.25,
      total_tokens: 1500,
      duration_seconds: 120,
      agents_count: 2,
      tasks_total: 2,
      tasks_completed: 2,
      tasks_failed: 0,
      rework_waves_used: 0,
      rework_waves_max: 5,
    },
    context_digest: "已完成 OAuth 登录，开放缺陷 1 个：refresh token 过期。",
    suggested_next_actions: ["补充 refresh token"],
    injection: { mode: "auto", message_id: null, char_count: null, injected_at: null },
    ...overrides,
  };
}
