/** Report fixture builders for the surface-inventory guard. */
const NOW = "2026-12-30T10:00:00Z";
type Row = Record<string, unknown>;

export function makeReportView(overrides: Row = {}): Row {
  return {
    report_id: "rep-1",
    mission_id: "m1",
    generated_at: NOW,
    schema_version: 1,
    votes: [{ decision_id: "d-1", vote: "agree" }],
    report: makeReportData(),
    ...overrides,
  };
}

export function makeReportData(): Row {
  return {
    schema_version: 1,
    mission: {
      id: "m1",
      title: "添加 OAuth 登录",
      description: "为桌面端增加 OAuth 登录并补充测试",
      status: "completed",
      started_at: NOW,
      completed_at: NOW,
      duration_seconds: 90,
      total_cost_usd: 1.25,
      main_branch: "main",
    },
    summary: {
      executive: "整体完成度很高。",
      metrics: {
        tasks_total: 2,
        tasks_completed: 2,
        tasks_failed: 0,
        duration_seconds: 90,
        total_cost_usd: 1.25,
        avg_quality_score: 8.25,
        auto_fixes: 2,
        review_reduction_rate: 0.65,
        fallback_switches_total: 0,
      },
    },
    decisions: [
      {
        id: "d-1",
        title: "使用 Sqlite 存会话",
        rationale: "零运维",
        trade_off: "并发受限",
        risk: "迁移风险",
      },
      {
        id: "d-2",
        title: "使用 ACP 内核",
        rationale: "统一协议",
        trade_off: "",
        risk: "",
      },
    ],
    evaluator_review: {
      rounds: [
        {
          agent_id: "a1",
          agent_name: "Worker a1",
          task_title: "实现 OAuth provider",
          score: 8.5,
          issues: 5,
          auto_fixed: 2,
          summary: "整体不错",
          created_at: "2026-12-30T10:01:00Z",
        },
        {
          agent_id: "a2",
          agent_name: "Worker a2",
          task_title: "补充登录测试",
          score: 5.0,
          issues: 0,
          auto_fixed: 0,
          summary: "",
          created_at: "2026-12-30T10:02:00Z",
        },
      ],
      total_issues: 5,
      auto_fixed: 2,
    },
    task_matrix: [
      {
        task_id: "task-1",
        title: "实现 OAuth provider",
        agent_id: "a1",
        agent_name: "Worker a1",
        score: 8.0,
        cost_usd: 0.75,
        duration_seconds: 90,
        status: "completed",
      },
      {
        task_id: "task-2",
        title: "补充登录测试",
        agent_id: "a2",
        agent_name: "Worker a2",
        score: 4.5,
        cost_usd: 0.5,
        duration_seconds: 30,
        status: "failed",
      },
      {
        task_id: "task-3",
        title: "更新文档",
        agent_id: null,
        agent_name: null,
        score: null,
        cost_usd: 0.0,
        duration_seconds: null,
        status: "running",
      },
    ],
    cost_breakdown: {
      total_usd: 1.25,
      total_input_tokens: 1000,
      total_output_tokens: 500,
      by_model: [{ model: "default", input_tokens: 1000, output_tokens: 500, cost_usd: 1.25 }],
      by_task: [{ task_id: "task-1", title: "实现 OAuth provider", cost_usd: 1.25 }],
      by_agent: [],
      budget_usd: 5,
      budget_used_ratio: 0.25,
    },
    limitations: ["未做速率限制", "仅支持 GitHub OAuth"],
    contract: {
      status: "signed",
      budget_usd: 5,
      quality_threshold: 0.8,
      max_duration_hours: 2,
      items: [
        { section: "scope", text: "实现 OAuth 登录", achieved: true },
        { section: "constraints", text: "不引入新依赖", achieved: false },
        { section: "exclusions", text: "不做 SSO", achieved: true },
        { section: "assumptions", text: "本地可跑测试", achieved: false },
      ],
    },
    artifacts: [],
    delivery: {
      schema_version: 1,
      mission_id: "m1",
      status: "completed",
      confidence: "high",
      overview: {
        title: "添加 OAuth 登录",
        summary: "交付摘要文字",
        status: "completed",
        confidence: "high",
      },
      items: [
        {
          id: "d1",
          source: "artifact",
          title: "OAuth provider",
          summary: "支持登录",
          file_paths: ["src/auth/oauth.rs"],
          confidence: "high",
        },
        {
          id: "d2",
          source: "manifest",
          title: "发布说明",
          summary: "变更列表",
          file_paths: ["CHANGELOG.md"],
          confidence: "medium",
        },
      ],
      how_to_use: [{ title: "启动应用", detail: "运行 pnpm tauri dev" }],
      validation: [{ status: "passed", summary: "all tests passed", command: "cargo test" }],
      changes: [],
      caveats: ["已知限制：仅支持 GitHub"],
      next_steps: [],
    },
    learning_flywheel: {
      insight: "可以复用登录模板",
      past_decision_patterns: ["偏好零运维方案"],
    },
  };
}
