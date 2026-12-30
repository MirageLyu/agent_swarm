import { expect, type Page } from "@playwright/test";
import { installTauriMock, makeFixtures, type TauriMockFixtures } from "./mock-tauri";
import { makeApproval } from "./factories";
import { openMission, setMissionStatus } from "./mission";
import { emitEvent } from "./harness";
import { makeReportView } from "./report-fixtures";

/**
 * 前端 surface 定义：每个 surface 是一屏可达的主状态（view / stage / 弹层），
 * 供 surface-coverage 守门测试枚举其中的可见交互元素。
 */

const NOW = "2026-12-30T10:00:00Z";
type Row = Record<string, unknown>;

export interface Surface {
  id: string;
  /** 覆盖该 surface 交互的 spec 文件（相对仓库根）。 */
  coveredBy: string[];
  /** 该 surface 的根选择器；收集器只枚举根节点内的交互元素。 */
  root: string;
  setup: (page: Page) => Promise<void>;
}

function makeAgent(id: string, overrides: Row = {}): Row {
  return {
    id,
    name: `Agent ${id}`,
    task_id: "task-1",
    status: "running",
    worktree_path: "/tmp/wt",
    current_step: 2,
    tokens_used: 1500,
    cost_usd: 0.42,
    created_at: NOW,
    updated_at: NOW,
    ...overrides,
  };
}

function makeTask(id: string, title: string, overrides: Row = {}): Row {
  return {
    id,
    mission_id: "m1",
    title,
    description: `${title} 的详细描述`,
    status: "pending",
    complexity: "medium",
    assigned_agent_id: null,
    created_at: NOW,
    completed_at: null,
    ...overrides,
  };
}

function makeAnnotation(id: string, overrides: Row = {}): Row {
  return {
    id,
    review_id: "rev-1",
    agent_id: "a1",
    file_path: "src/auth/oauth.rs",
    line_number: 2,
    type: "bug",
    severity: "error",
    status: "open",
    message: `问题 ${id}`,
    suggestion: "使用 checked 比较",
    auto_fixable: false,
    original_code: null,
    fixed_code: null,
    created_at: NOW,
    ...overrides,
  };
}

function makeEvent(
  id: string,
  agentId: string,
  step: number,
  kind: string,
  content: string,
  meta?: unknown,
  at = NOW,
): Row {
  return {
    id,
    agent_id: agentId,
    step,
    kind,
    content,
    meta: meta === undefined ? null : JSON.stringify(meta),
    created_at: at,
  };
}

async function boot(page: Page, fx: TauriMockFixtures) {
  await installTauriMock(page, fx);
  await page.goto("/");
}

function makeDagFixtures(): TauriMockFixtures {
  const fx = makeFixtures();
  setMissionStatus(fx, "planned");
  const detail = fx.missionDetails.m1 as Row;
  detail.tasks = [
    makeTask("task-1", "实现 OAuth provider"),
    makeTask("task-2", "补充登录测试", { complexity: "low" }),
  ];
  detail.dependencies = [{ task_id: "task-2", depends_on: "task-1", kind: "producer" }];
  fx.defects = {
    m1: [
      {
        id: "d1",
        missionId: "m1",
        targetTaskId: "task-1",
        reporterTaskId: "task-2",
        source: "evaluator",
        severity: "blocking",
        artifactRef: null,
        evidence: "line 42: state ignored",
        description: "OAuth 回调未校验 state",
        status: "open",
        rejectionReason: null,
        resolutionTaskId: null,
        createdAt: NOW,
        resolvedAt: null,
      },
      {
        id: "d2",
        missionId: "m1",
        targetTaskId: "task-2",
        reporterTaskId: null,
        source: "human",
        severity: "minor",
        artifactRef: null,
        evidence: "",
        description: "重复测试用例",
        status: "rejected",
        rejectionReason: "不成立",
        resolutionTaskId: null,
        createdAt: NOW,
        resolvedAt: null,
      },
    ],
  };
  fx.reworkSummary = {
    wavesUsed: 1,
    budgetExhaustedAt: null,
    openDefects: 1,
    totalDefects: 2,
    supersededTasks: 0,
    maxIteration: 1,
    maxWaves: 5,
    maxIterationsPerTask: 3,
    enabled: true,
  };
  return fx;
}

function makePreflightFixtures(): TauriMockFixtures {
  const fx = makeFixtures();
  setMissionStatus(fx, "preflight");
  fx.contracts.m1 = {
    id: "c1",
    mission_id: "m1",
    status: "drafting",
    budget_usd: 5,
    quality_threshold: 8,
    max_duration_hours: 2,
    signed_at: null,
    items: [
      { id: "ci1", section: "scope", text: "支持 GitHub OAuth 登录", source: "user", created_at: NOW },
      { id: "ci2", section: "constraints", text: "不引入新的数据库依赖", source: "agent", created_at: NOW },
    ],
  };
  fx.preflightSessions.m1 = {
    id: "pf-1",
    mode: "scenario_walk",
    convergence_score: 0.6,
    phase: "confirming",
    messages: [
      {
        role: "user",
        content: "我需要给桌面端加 GitHub OAuth 登录。",
        choices: [],
        mode: "scenario_walk",
      },
      {
        role: "assistant",
        content: "好的，先确认几个问题：是否需要 refresh token？",
        choices: [
          { id: "A", label: "需要 refresh token", contract_impact: null },
          { id: "B", label: "暂不需要", contract_impact: null },
        ],
        mode: "devils_advocate",
        reasoning: "先明确范围再讨论实现细节。",
      },
    ],
  };
  fx.decisions = {
    "pf-1": [
      {
        id: "d1",
        session_id: "pf-1",
        round: 1,
        decision_type: "confirmed",
        description: "用户确认使用 GitHub OAuth",
        rationale: "用户明确要求",
        alternatives: [],
        contract_item_id: "ci1",
        created_at: NOW,
      },
    ],
  };
  return fx;
}

function makeRunningFixtures(options: { events?: boolean; todos?: boolean } = {}): TauriMockFixtures {
  const fx = makeFixtures();
  setMissionStatus(fx, "running");
  fx.agentsByMission = {
    m1: [
      makeAgent("a1", { name: "OAuth Worker", task_id: "task-1", status: "running" }),
      makeAgent("a2", {
        name: "测试 Worker",
        task_id: "task-2",
        status: "completed",
        tokens_used: 2000,
        cost_usd: 1.5,
      }),
    ],
  };
  if (options.events) {
    let ts = 0;
    const at = () => new Date(Date.UTC(2026, 11, 30, 10, 0, ts++)).toISOString();
    fx.agentEvents = {
      a1: [
        makeEvent("e1", "a1", 1, "llm_call", "调用模型", undefined, at()),
        makeEvent(
          "e2",
          "a1",
          2,
          "tool_use",
          "read_file(...)",
          { tool: "read_file", input: { path: "src/foo.rs" } },
          at(),
        ),
        makeEvent("e3", "a1", 2, "tool_result", "fn main() {}", { tool: "read_file" }, at()),
        makeEvent("e4", "a1", 2, "tool_use", "grep(...)", { tool: "grep", input: { pattern: "needle" } }, at()),
        makeEvent("e5", "a1", 2, "tool_result", "src/a.rs:1: needle", { tool: "grep" }, at()),
        makeEvent(
          "e6",
          "a1",
          3,
          "tool_use",
          "write_file(...)",
          { tool: "write_file", input: { path: "src/auth.rs", content: "pub fn login() {}" } },
          at(),
        ),
        makeEvent(
          "e7",
          "a1",
          3,
          "error",
          JSON.stringify({ error: "ToolFailed", message: "命令退出码 1" }),
          { tool: "shell_exec", is_error: true, duration_ms: 1500, size_chars: 1234 },
          at(),
        ),
        makeEvent(
          "e8",
          "a1",
          4,
          "guardrail_summary",
          "guardrail checks",
          [
            { name: "no_secret", passed: true },
            { name: "lint", passed: false, detail: "2 errors" },
          ],
          at(),
        ),
        makeEvent("e9", "a1", 4, "tool_progress", "waiting", { idle_secs: 30 }, at()),
        makeEvent(
          "e10",
          "a1",
          5,
          "note_applied",
          "Applied 4 note(s)",
          { applied_count: 4, notes: ["n1", "n2", "n3", "n4"] },
          at(),
        ),
        makeEvent(
          "e11",
          "a1",
          5,
          "tool_summary",
          "summary",
          { from_chars: 2048, to_chars: 512, duration_ms: 120, model: "gpt-x" },
          at(),
        ),
        makeEvent("e12", "a1", 5, "system_hint", "[System] 剩余 5 步", undefined, at()),
        makeEvent("e13", "a1", 5, "recovery_attempt", "重试一次", { silent: true }, at()),
        makeEvent(
          "e14",
          "a1",
          5,
          "recovery_succeeded",
          "已恢复",
          { trigger: "empty_response", strategy: "retry" },
          at(),
        ),
        makeEvent(
          "e15",
          "a1",
          6,
          "system_hint",
          "ask",
          {
            kind: "ask_user_question",
            session_id: "q-1",
            questions: [
              {
                id: "q1",
                prompt: "需要 refresh token 吗？",
                options: [
                  { id: "o1", label: "需要" },
                  { id: "o2", label: "不需要" },
                ],
              },
              {
                id: "q2",
                prompt: "选择环境",
                allow_multiple: true,
                options: [
                  { id: "x1", label: "dev" },
                  { id: "x2", label: "staging" },
                ],
              },
            ],
          },
          at(),
        ),
        makeEvent("e16", "a1", 6, "message", "任务完成", undefined, at()),
      ],
    };
  }
  if (options.todos) {
    fx.agentTodos = {
      a1: [
        { id: "t1", agent_id: "a1", order_idx: 1, content: "梳理需求", status: "completed", updated_at: NOW },
        { id: "t2", agent_id: "a1", order_idx: 2, content: "写测试", status: "in_progress", updated_at: NOW },
        { id: "t3", agent_id: "a1", order_idx: 3, content: "补文档", status: "pending", updated_at: NOW },
        { id: "t4", agent_id: "a1", order_idx: 4, content: "废弃方案", status: "cancelled", updated_at: NOW },
      ],
    };
  }
  return fx;
}

function makeReviewFixtures(): TauriMockFixtures {
  const fx = makeFixtures();
  setMissionStatus(fx, "running");
  fx.agentsByMission = {
    m1: [
      makeAgent("a1", { name: "OAuth Worker", task_id: "task-1", status: "completed" }),
      makeAgent("a2", { name: "测试 Worker", task_id: "task-2", status: "running" }),
    ],
  };
  fx.evaluations = {
    a1: {
      agent_id: "a1",
      overall_score: 7.5,
      summary: "ok",
      contract_compliance: null,
      annotation_count: 2,
      auto_fixed_count: 0,
      needs_review_count: 2,
      created_at: NOW,
    },
    a2: null,
  };
  fx.annotations = {
    a1: [
      makeAnnotation("ann1"),
      makeAnnotation("ann2", {
        line_number: 3,
        type: "security",
        severity: "warning",
        message: "token 明文写入",
        suggestion: null,
      }),
    ],
  };
  fx.agentDiffs = {
    a1: {
      agent_id: "a1",
      review_status: null,
      files: [
        {
          path: "src/auth/oauth.rs",
          status: "modified",
          old_content: "fn login() {\n    validate();\n}\n",
          new_content: "fn login() {\n    validate_session();\n}\n",
        },
        {
          path: "src/auth/logout.rs",
          status: "added",
          old_content: null,
          new_content: "pub fn logout() {}\n",
        },
      ],
    },
  };
  return fx;
}

function makeReportFixtures(): TauriMockFixtures {
  const fx = makeFixtures();
  setMissionStatus(fx, "completed");
  fx.reports = { m1: makeReportView() };
  // A persisted manifest item whose title mentions "report" surfaces the
  // "view full report" CTA in the delivery workspace.
  const delivery = (fx.deliveries as Record<string, Row>).m1!;
  const snapshot = delivery.snapshot as Row;
  const items = snapshot.items as Row[];
  items.push({
    id: "d-report",
    source: "manifest",
    title: "Mission Report",
    summary: "完整报告",
    file_paths: [],
    confidence: "high",
  });
  return fx;
}

function makeThreadApprovalsFixtures(): TauriMockFixtures {
  const fx = makeFixtures();
  const mission = { ...((fx.missions as Row[])[0]!), status: "running", completed_count: 1 };
  fx.missions = [mission];
  fx.missionDetails = { m1: { mission, tasks: [], dependencies: [] } };
  const thread = ((fx.threads as Record<string, Row[]>).p1!)[0]!;
  thread.status = "mission_active";
  thread.active_mission_id = "m1";
  fx.approvals = [
    makeApproval({
      id: "ap-tool-1",
      mission_id: "m1",
      kind: "tool",
      title: "运行 shell: npm test",
      payload: JSON.stringify({ tool_name: "bash", summary: "npm test" }),
    }),
    makeApproval({
      id: "ap-esc-1",
      mission_id: "m1",
      kind: "escalation",
      title: "升级为后续 Mission？",
    }),
  ];
  return fx;
}

function makeInsightsFixtures(): TauriMockFixtures {
  const fx = makeFixtures();
  fx.responses = {
    get_cost_trend: [
      {
        mission_id: "m1",
        mission_title: "添加 OAuth 登录",
        status: "completed",
        created_at: "2026-12-01T10:00:00Z",
        total_cost: 1.25,
        total_input_tokens: 1000,
        total_output_tokens: 500,
        model_breakdown: [{ model: "deepseek-v4", cost: 1.25, tokens: 1500 }],
      },
    ],
    get_anomalies: [
      {
        kind: "cost_spike",
        severity: "critical",
        mission_id: "m1",
        mission_title: "添加 OAuth 登录",
        agent_id: "a1",
        task_title: "实现 OAuth provider",
        message: "任务成本 $3.20 超出阈值",
        occurred_at: "2026-12-03T09:05:07.123Z",
      },
    ],
  };
  return fx;
}

function makeEmptyMissionsFixtures(): TauriMockFixtures {
  const fx = makeFixtures();
  fx.missions = [];
  fx.missionDetails = {};
  return fx;
}

function makeNoApiKeyFixtures(): TauriMockFixtures {
  const fx = makeFixtures();
  fx.config = { ...(fx.config ?? {}), has_api_key: false };
  return fx;
}

const WS = 'nav[aria-label="Mission 阶段"]';

export const SURFACES: Surface[] = [
  {
    id: "shell-thread",
    coveredBy: ["e2e/shell.spec.ts", "e2e/thread.spec.ts"],
    root: '[data-component="Shell"]',
    setup: async (page) => {
      await boot(page, makeFixtures());
      await expect(page.locator('[data-component="ThreadView"]')).toBeVisible();
    },
  },
  {
    id: "thread-apikey-banner",
    coveredBy: ["e2e/thread.spec.ts"],
    root: '[data-component="ApiKeyBanner"]',
    setup: async (page) => {
      await boot(page, makeNoApiKeyFixtures());
      await expect(page.locator('[data-component="ApiKeyBanner"]')).toBeVisible();
    },
  },
  {
    id: "thread-diff-panel",
    coveredBy: ["e2e/thread.spec.ts"],
    root: '[data-component="ThreadDiffPanel"]',
    setup: async (page) => {
      await boot(page, makeFixtures());
      await expect(page.locator('[data-component="ThreadView"]')).toBeVisible();
      await page.getByRole("button", { name: "变更" }).click();
      await expect(page.locator('[data-component="ThreadDiffPanel"]')).toBeVisible();
    },
  },
  {
    id: "thread-inline-approvals",
    coveredBy: ["e2e/thread.spec.ts"],
    root: '[data-component="ThreadApprovals"]',
    setup: async (page) => {
      await boot(page, makeThreadApprovalsFixtures());
      await expect(page.locator('[data-component="ThreadApprovals"]')).toBeVisible();
    },
  },
  {
    id: "command-palette",
    coveredBy: ["e2e/shell.spec.ts", "e2e/workspace-standalone.spec.ts"],
    root: '[data-component="CommandPalette"]',
    setup: async (page) => {
      await boot(page, makeFixtures());
      await page.getByTitle(/命令面板/).click();
      await expect(page.locator('[data-component="CommandPalette"]')).toBeVisible();
    },
  },
  {
    id: "approval-drawer",
    coveredBy: ["e2e/thread.spec.ts"],
    root: '[role="dialog"]',
    setup: async (page) => {
      const fx = makeFixtures();
      fx.approvals = [
        makeApproval(),
        makeApproval({ id: "ap-tool-1", kind: "tool", title: "运行 shell: rm -rf dist" }),
      ];
      await boot(page, fx);
      await page.getByRole("button", { name: /审批/ }).click();
      await expect(page.locator('[role="dialog"]')).toBeVisible();
    },
  },
  {
    id: "approval-reject-dialog",
    coveredBy: ["e2e/thread.spec.ts"],
    root: '[data-component="RejectDialog"]',
    setup: async (page) => {
      const fx = makeFixtures();
      fx.approvals = [makeApproval()];
      await boot(page, fx);
      await page.getByRole("button", { name: /审批/ }).click();
      const drawer = page.locator('[role="dialog"]');
      await drawer.getByRole("button", { name: "拒绝" }).click();
      await expect(page.locator('[data-component="RejectDialog"]')).toBeVisible();
    },
  },
  {
    id: "mission-empty",
    coveredBy: ["e2e/mission-workspace.spec.ts"],
    root: '[data-component="MissionWorkspace"]',
    setup: async (page) => {
      await boot(page, makeEmptyMissionsFixtures());
      await page.getByTitle(/命令面板/).click();
      const palette = page.locator('[data-component="CommandPalette"]');
      await palette.getByRole("option", { name: /切换到 任务/ }).click();
      await expect(page.locator('[data-component="MissionWorkspace"]')).toBeVisible();
    },
  },
  {
    id: "mission-composer",
    coveredBy: ["e2e/shell.spec.ts", "e2e/mission-workspace.spec.ts"],
    root: '[role="dialog"]',
    setup: async (page) => {
      await boot(page, makeFixtures());
      const sidebar = page.locator('[data-component="Sidebar"]');
      await sidebar.getByRole("button", { name: "新建任务" }).click();
      await expect(page.locator('[role="dialog"]')).toBeVisible();
    },
  },
  {
    id: "mission-draft",
    coveredBy: ["e2e/mission-preflight.spec.ts"],
    root: '[data-component="MissionWorkspace"]',
    setup: async (page) => {
      const fx = makeFixtures();
      setMissionStatus(fx, "draft");
      await installTauriMock(page, fx);
      await openMission(page);
      await expect(page.locator('[data-component="MissionDraftStage"]')).toBeVisible();
    },
  },
  {
    id: "mission-preflight",
    coveredBy: ["e2e/mission-preflight.spec.ts"],
    root: '[data-component="MissionWorkspace"]',
    setup: async (page) => {
      await installTauriMock(page, makePreflightFixtures());
      await openMission(page);
      await expect(page.locator(WS)).toBeVisible();
    },
  },
  {
    id: "mission-contract",
    coveredBy: ["e2e/mission-preflight.spec.ts"],
    root: '[data-component="MissionWorkspace"]',
    setup: async (page) => {
      await installTauriMock(page, makePreflightFixtures());
      await openMission(page);
      await page.locator(WS).getByRole("button", { name: "3 合同" }).click();
    },
  },
  {
    id: "planner-running",
    coveredBy: ["e2e/mission-preflight.spec.ts"],
    root: '[data-component="PlannerLoopPanel"]',
    setup: async (page) => {
      const fx = makePreflightFixtures();
      fx.responses = {
        sign_contract: {
          __delayMs: 4000,
          value: { mission_id: "m1", tasks: [], planner_session_id: null },
        },
      };
      await installTauriMock(page, fx);
      await openMission(page);
      await page.getByRole("button", { name: /签署合同并启动 Swarm/ }).click();
      await expect(page.getByText("Pre-flight 规划器")).toBeVisible();
      await emitEvent(page, "planner-step", {
        session_id: "ps-1",
        step_no: 1,
        kind: "tool_call",
        tool_name: "read_file",
        tool_args: '{"path":"README.md"}',
      });
      await expect(page.getByText("read_file")).toBeVisible();
      await expect(page.locator('[data-component="PlannerLoopPanel"]')).toBeVisible();
    },
  },
  {
    id: "planner-completed",
    coveredBy: ["e2e/mission-preflight.spec.ts"],
    root: '[data-component="PlannerSuccessCard"]',
    setup: async (page) => {
      const fx = makePreflightFixtures();
      await installTauriMock(page, fx);
      await openMission(page);
      await page.getByRole("button", { name: /签署合同并启动 Swarm/ }).click();
      await expect(page.locator('[data-component="PlannerSuccessCard"]')).toBeVisible();
      await expect(page.getByRole("button", { name: "查看任务图" })).toBeVisible();
    },
  },
  {
    id: "mission-dag",
    coveredBy: ["e2e/mission-dag.spec.ts"],
    root: '[data-component="MissionDagStage"]',
    setup: async (page) => {
      await installTauriMock(page, makeDagFixtures());
      await openMission(page);
      await expect(page.locator('[data-component="MissionDagStage"]')).toBeVisible();
    },
  },
  {
    id: "mission-dag-task-selected",
    coveredBy: ["e2e/mission-dag.spec.ts"],
    root: '[data-component="MissionWorkspace"]',
    setup: async (page) => {
      await installTauriMock(page, makeDagFixtures());
      await openMission(page);
      const node = page.locator("[data-dag-node]").first();
      await node.locator("div").first().click();
      await expect(page.locator('[data-component="TaskDetailPanel"]')).toBeVisible();
    },
  },
  {
    id: "mission-dag-node-menu",
    coveredBy: ["e2e/mission-dag.spec.ts"],
    root: '[data-component="MissionDagStage"]',
    setup: async (page) => {
      await installTauriMock(page, makeDagFixtures());
      await openMission(page);
      await page.locator("[data-dag-node]").first().getByRole("button", { name: "⋯" }).click();
      await expect(page.getByRole("button", { name: "编辑" })).toBeVisible();
    },
  },
  {
    id: "mission-dag-edit-dialog",
    coveredBy: ["e2e/mission-dag.spec.ts"],
    root: '[role="dialog"]',
    setup: async (page) => {
      await installTauriMock(page, makeDagFixtures());
      await openMission(page);
      await page.locator("[data-dag-node]").first().getByRole("button", { name: "⋯" }).click();
      await page.getByRole("button", { name: "编辑" }).click();
      await expect(page.getByRole("dialog").getByText("编辑任务")).toBeVisible();
    },
  },
  {
    id: "mission-dag-add-dialog",
    coveredBy: ["e2e/mission-dag.spec.ts"],
    root: '[role="dialog"]',
    setup: async (page) => {
      await installTauriMock(page, makeDagFixtures());
      await openMission(page);
      await page.getByRole("button", { name: "+ 添加任务" }).click();
      await expect(page.getByRole("dialog").getByText("添加任务")).toBeVisible();
    },
  },
  {
    id: "mission-dag-start-dialog",
    coveredBy: ["e2e/mission-dag.spec.ts"],
    root: '[role="dialog"]',
    setup: async (page) => {
      await installTauriMock(page, makeDagFixtures());
      await openMission(page);
      await page.getByRole("button", { name: "启动任务" }).click();
      await expect(page.getByRole("dialog").getByText("启动任务")).toBeVisible();
    },
  },
  {
    id: "mission-dag-rework-request-dialog",
    coveredBy: ["e2e/mission-dag.spec.ts"],
    root: '[role="dialog"]',
    setup: async (page) => {
      const fx = makeDagFixtures();
      const detail = fx.missionDetails.m1 as Row;
      const tasks = detail.tasks as Row[];
      tasks[0]!.status = "completed";
      await installTauriMock(page, fx);
      await openMission(page);
      const node = page.locator("[data-dag-node]").filter({ hasText: "实现 OAuth provider" });
      await node.getByRole("button", { name: "⋯" }).click();
      await page.getByRole("button", { name: "请求返工…" }).click();
      await expect(page.getByRole("dialog").getByText("请求返工")).toBeVisible();
    },
  },
  {
    id: "mission-workspace-restart-dialog",
    coveredBy: ["e2e/mission-workspace.spec.ts"],
    root: '[role="dialog"]',
    setup: async (page) => {
      await installTauriMock(page, makeReportFixtures());
      await openMission(page);
      await page.locator('[data-component="MissionWorkspace"] footer').getByRole("button", { name: "重启" }).click();
      await expect(page.getByRole("dialog").getByText("重跑任务（全部）")).toBeVisible();
    },
  },
  {
    id: "mission-workspace-delete-dialog",
    coveredBy: ["e2e/mission-workspace.spec.ts"],
    root: '[role="dialog"]',
    setup: async (page) => {
      await installTauriMock(page, makeReportFixtures());
      await openMission(page);
      await page.locator('[data-component="MissionWorkspace"] footer').getByRole("button", { name: "删除" }).click();
      await expect(page.getByRole("dialog").getByText("删除任务？")).toBeVisible();
    },
  },
  {
    id: "mission-running-grid",
    coveredBy: ["e2e/mission-running.spec.ts"],
    root: '[data-component="WorkspaceView"]',
    setup: async (page) => {
      await installTauriMock(page, makeRunningFixtures());
      await openMission(page);
      await expect(page.locator('[data-component="WorkspaceView"]')).toBeVisible();
    },
  },
  {
    id: "mission-running-list",
    coveredBy: ["e2e/mission-running.spec.ts"],
    root: '[data-component="WorkspaceView"]',
    setup: async (page) => {
      await installTauriMock(page, makeRunningFixtures());
      await openMission(page);
      const ws = page.locator('[data-component="WorkspaceView"]');
      await ws.getByRole("button", { name: "列表" }).click();
    },
  },
  {
    id: "mission-running-focus",
    coveredBy: ["e2e/mission-running.spec.ts"],
    root: '[data-component="WorkspaceView"]',
    setup: async (page) => {
      await installTauriMock(page, makeRunningFixtures());
      await openMission(page);
      const ws = page.locator('[data-component="WorkspaceView"]');
      await ws.getByRole("button", { name: "列表" }).click();
      await ws.locator("button").filter({ hasText: "实现 OAuth provider" }).first().click();
      await expect(ws.getByRole("button", { name: "← 返回" })).toBeVisible();
    },
  },
  {
    id: "mission-running-pane-menu",
    coveredBy: ["e2e/mission-running.spec.ts"],
    root: '[role="menu"]',
    setup: async (page) => {
      await installTauriMock(page, makeRunningFixtures());
      await openMission(page);
      const ws = page.locator('[data-component="WorkspaceView"]');
      await ws.locator('button[title="操作"]').first().click();
      await expect(page.locator('[role="menu"]')).toBeVisible();
    },
  },
  {
    id: "mission-running-pane-note-dialog",
    coveredBy: ["e2e/mission-running.spec.ts"],
    root: '[data-component="WorkspaceView"] [role="dialog"]',
    setup: async (page) => {
      await installTauriMock(page, makeRunningFixtures());
      await openMission(page);
      const ws = page.locator('[data-component="WorkspaceView"]');
      await ws.locator('button[title="操作"]').first().click();
      await page.getByRole("menuitem", { name: "发送便签" }).click();
      await expect(page.locator('[data-component="WorkspaceView"] [role="dialog"]')).toBeVisible();
    },
  },
  {
    id: "mission-running-pane-rework-dialog",
    coveredBy: ["e2e/mission-running.spec.ts"],
    root: '[role="dialog"]',
    setup: async (page) => {
      await installTauriMock(page, makeRunningFixtures());
      await openMission(page);
      const ws = page.locator('[data-component="WorkspaceView"]');
      await ws.locator('button[title="操作"]').first().click();
      await page.getByRole("menuitem", { name: "带反馈返工…" }).click();
      await expect(page.getByRole("dialog").getByText("请求返工")).toBeVisible();
    },
  },
  {
    id: "mission-running-events",
    coveredBy: ["e2e/mission-running.spec.ts"],
    root: '[data-component="WorkspaceView"]',
    setup: async (page) => {
      const fx = makeRunningFixtures({ events: true, todos: true });
      // Events hydrate automatically only for agents that already finished.
      ((fx.agentsByMission.m1 as Row[])[0]!).status = "completed";
      await installTauriMock(page, fx);
      await openMission(page);
      const ws = page.locator('[data-component="WorkspaceView"]');
      await ws.getByRole("button", { name: "列表" }).click();
      await ws.locator("button").filter({ hasText: "实现 OAuth provider" }).first().click();
      await expect(ws.getByText("调用模型")).toBeVisible();
      await expect(ws.getByText("Task completion").or(ws.getByText("任务完成"))).toBeVisible();
    },
  },
  {
    id: "workspace-standalone",
    coveredBy: ["e2e/workspace-standalone.spec.ts"],
    root: '[data-component="WorkspaceView"]',
    setup: async (page) => {
      const fx = makeFixtures();
      const a1 = makeAgent("a1", { name: "OAuth Worker", task_id: "task-1" });
      const a2 = makeAgent("a2", { name: "测试 Worker", task_id: "task-2", status: "completed" });
      fx.agents = [a1, a2];
      fx.agentsByMission = { m1: [a1] };
      await boot(page, fx);
      await page.getByTitle(/命令面板/).click();
      await page.locator('[data-component="CommandPalette"]').getByText("切换到 工作区").click();
      await expect(page.locator('[data-component="WorkspaceView"]')).toBeVisible();
      await expect(page.locator('[data-component="AgentTerminalPane"]')).toHaveCount(2);
    },
  },
  {
    id: "workspace-standalone-filter-open",
    coveredBy: ["e2e/workspace-standalone.spec.ts"],
    root: '[data-component="WorkspaceView"]',
    setup: async (page) => {
      const fx = makeFixtures();
      const a1 = makeAgent("a1", { name: "OAuth Worker", task_id: "task-1" });
      fx.agents = [a1];
      fx.agentsByMission = { m1: [a1] };
      await boot(page, fx);
      await page.getByTitle(/命令面板/).click();
      await page.locator('[data-component="CommandPalette"]').getByText("切换到 工作区").click();
      await expect(page.locator('[data-component="WorkspaceView"]')).toBeVisible();
      await page.locator('[data-component="WorkspaceView"] button[aria-haspopup="listbox"]').click();
      await expect(page.locator('[class*="filterDropdown"]')).toBeVisible();
    },
  },
  {
    id: "workspace-standalone-empty",
    coveredBy: ["e2e/workspace-standalone.spec.ts"],
    root: '[data-component="WorkspaceView"]',
    setup: async (page) => {
      await boot(page, makeFixtures());
      await page.getByTitle(/命令面板/).click();
      await page.locator('[data-component="CommandPalette"]').getByText("切换到 工作区").click();
      const ws = page.locator('[data-component="WorkspaceView"]');
      await expect(ws).toBeVisible();
      await expect(ws.getByText("当前没有 Agent 在运行。启动一个任务后即可在此看到活动。")).toBeVisible();
    },
  },
  {
    id: "mission-review",
    coveredBy: ["e2e/mission-review.spec.ts"],
    root: '[data-component="ReviewView"]',
    setup: async (page) => {
      await installTauriMock(page, makeReviewFixtures());
      await openMission(page);
      await page.locator(WS).getByRole("button", { name: "6 评审" }).click();
      await expect(page.locator('[data-component="ReviewView"]')).toBeVisible();
    },
  },
  {
    id: "mission-review-revision-dialog",
    coveredBy: ["e2e/mission-review.spec.ts"],
    root: '[data-component="RevisionDialog"]',
    setup: async (page) => {
      await installTauriMock(page, makeReviewFixtures());
      await openMission(page);
      await page.locator(WS).getByRole("button", { name: "6 评审" }).click();
      const actionBar = page.locator('[data-component="ReviewActionBar"]');
      await actionBar.getByRole("button", { name: "请求修改" }).click();
      await expect(page.locator('[data-component="RevisionDialog"]')).toBeVisible();
    },
  },
  {
    id: "mission-review-annotation-rework-dialog",
    coveredBy: ["e2e/mission-review.spec.ts"],
    root: '[role="dialog"]',
    setup: async (page) => {
      await installTauriMock(page, makeReviewFixtures());
      await openMission(page);
      await page.locator(WS).getByRole("button", { name: "6 评审" }).click();
      const ann = page.locator('[data-component="EvaluatorAnnotation"]').first();
      await ann.getByRole("button", { name: "请求返工" }).click();
      await expect(page.getByRole("dialog").getByText("请求返工")).toBeVisible();
    },
  },
  {
    id: "mission-delivery",
    coveredBy: ["e2e/mission-delivery.spec.ts"],
    root: '[data-component="MissionWorkspace"]',
    setup: async (page) => {
      await installTauriMock(page, makeReportFixtures());
      await openMission(page);
      await expect(page.getByRole("heading", { name: "交付工作区" })).toBeVisible();
    },
  },
  {
    id: "mission-report",
    coveredBy: ["e2e/mission-report.spec.ts"],
    root: '[data-component="ReportView"]',
    setup: async (page) => {
      await installTauriMock(page, makeReportFixtures());
      await openMission(page);
      await page.locator(WS).getByRole("button", { name: "8 报告" }).click();
      const report = page.locator('[data-component="ReportView"]');
      await expect(report.getByRole("button", { name: "导出 Markdown" })).toBeVisible();
    },
  },
  {
    id: "mission-report-contract-overlay",
    coveredBy: ["e2e/mission-report.spec.ts"],
    root: '[data-component="ContractCompareOverlay"]',
    setup: async (page) => {
      await installTauriMock(page, makeReportFixtures());
      await openMission(page);
      await page.locator(WS).getByRole("button", { name: "8 报告" }).click();
      const report = page.locator('[data-component="ReportView"]');
      await report.getByRole("button", { name: "对比合同" }).click();
      await expect(page.locator('[data-component="ContractCompareOverlay"]')).toBeVisible();
    },
  },
  {
    id: "mission-report-no-report",
    coveredBy: ["e2e/mission-report.spec.ts"],
    root: '[data-component="ReportView"]',
    setup: async (page) => {
      const fx = makeReportFixtures();
      fx.reports = {};
      await installTauriMock(page, fx);
      await openMission(page);
      await page.locator(WS).getByRole("button", { name: "8 报告" }).click();
      const report = page.locator('[data-component="ReportView"]');
      await expect(report.getByText("暂无报告")).toBeVisible();
    },
  },
  {
    id: "insights",
    coveredBy: ["e2e/insights.spec.ts"],
    root: '[data-component="InsightsView"]',
    setup: async (page) => {
      await boot(page, makeInsightsFixtures());
      await page.locator('[data-component="Sidebar"]').getByRole("button", { name: "洞察" }).click();
      const root = page.locator('[data-component="InsightsView"]');
      await expect(root).toBeVisible();
      await expect(root.locator("section").first().getByText("$1.2500", { exact: true }).first()).toBeVisible();
    },
  },
  {
    id: "settings",
    coveredBy: ["e2e/settings.spec.ts"],
    root: '[data-component="SettingsView"]',
    setup: async (page) => {
      await boot(page, makeFixtures());
      await page.locator('[data-component="Sidebar"]').getByRole("button", { name: "设置" }).click();
      await expect(page.locator('[data-component="SettingsView"]')).toBeVisible();
    },
  },
];
