import { expect, test, type Page } from "@playwright/test";
import { installTauriMock, makeFixtures, type TauriMockFixtures } from "./support/mock-tauri";
import { e2eCalls, emitEvent } from "./support/harness";
import { checkLayout } from "./support/layout";
import { WORKSPACE, openMission, setMissionStatus } from "./support/mission";

/**
 * Running stage：WorkspaceView 的网格 / 列表 / 聚焦视图、Agent 终端内容、
 * 事件渲染器、流式推理与 shell 输出、ask_user_question 卡片、Agent 菜单、
 * 便签广播、加载历史与独立工作区视图。
 */

const NOW = "2026-12-30T10:00:00Z";
type Row = Record<string, unknown>;

function makeAgent(id: string, overrides: Row = {}): Row {
  return {
    id,
    name: `Worker ${id}`,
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

function makeEvent(
  id: string,
  agentId: string,
  step: number,
  kind: string,
  content: string,
  meta?: unknown,
  at = "2026-12-30T10:00:00Z",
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

interface RunningFixtureOptions {
  agents?: Row[];
  allAgents?: Row[];
  events?: Record<string, Row[]>;
  todos?: Record<string, Row[]>;
  status?: string;
}

function makeRunningFixtures(options: RunningFixtureOptions = {}): TauriMockFixtures {
  const fx = makeFixtures();
  setMissionStatus(fx, options.status ?? "running");
  const agents = options.agents ?? [makeAgent("a1")];
  fx.agentsByMission = { m1: agents };
  if (options.allAgents) fx.agents = options.allAgents;
  if (options.events) fx.agentEvents = options.events;
  if (options.todos) fx.agentTodos = options.todos;
  return fx;
}

function pane(page: Page, title: string) {
  return page.locator('[data-component="AgentTerminalPane"]').filter({ hasText: title });
}

function workspace(page: Page) {
  return page.locator('[data-component="WorkspaceView"]');
}

test.describe("Running workspace", () => {
  test("renders grid panes, cost bar, note bar and layout", async ({ page }, testInfo) => {
    const fx = makeRunningFixtures({
      agents: [
        makeAgent("a1", { name: "OAuth Worker", task_id: "task-1", current_step: 2, tokens_used: 1500, cost_usd: 0.42 }),
        makeAgent("a2", {
          name: "测试 Worker",
          task_id: "task-2",
          status: "completed",
          current_step: 5,
          tokens_used: 2_000_000,
          cost_usd: 1.5,
        }),
      ],
      events: {
        a2: [makeEvent("e-a2-1", "a2", 5, "message", "测试已全部补充")],
      },
    });
    await installTauriMock(page, fx);
    await openMission(page);

    const ws = workspace(page);
    await expect(ws).toBeVisible();
    await expect(ws.getByText("添加 OAuth 登录")).toBeVisible();
    await expect(ws.getByRole("button", { name: "网格", exact: true })).toHaveClass(/Active/);
    await expect(ws.getByText("2 个 Agent")).toBeVisible();
    await expect(ws.getByRole("button", { name: "加载历史" })).toBeVisible();
    await expect(ws.getByRole("button", { name: "返回 DAG" })).toBeVisible();

    // Cost bar uses the mission cost summary fixture.
    await expect(ws.getByText("Agent 数")).toBeVisible();
    await expect(ws.getByText("输入")).toBeVisible();
    await expect(ws.getByText("1.0k")).toBeVisible();
    await expect(ws.getByText("输出", { exact: true })).toBeVisible();
    await expect(ws.getByText("500", { exact: true })).toBeVisible();
    await expect(ws.getByText("$1.2500")).toBeVisible();

    // Mission note bar: enabled because one agent is running.
    const noteInput = ws.getByPlaceholder("向所有运行中的 Agent 广播便签…（⌘↵）");
    await expect(noteInput).toBeEnabled();
    await expect(ws.getByRole("button", { name: "广播", exact: true })).toBeDisabled();

    // Both agent panes render with task titles, ids, status badges and controls.
    const p1 = pane(page, "实现 OAuth provider");
    await expect(p1).toBeVisible();
    await expect(p1.getByText("a1", { exact: true })).toBeVisible();
    await expect(p1.getByText("running", { exact: true })).toBeVisible();
    await expect(p1.getByRole("button", { name: "⌃F" })).toBeVisible();
    await expect(p1.getByTitle("操作")).toBeVisible();
    await expect(p1.getByText("等待输出…")).toBeVisible();

    const p2 = pane(page, "补充登录测试");
    await expect(p2).toBeVisible();
    await expect(p2.getByText("completed", { exact: true })).toBeVisible();
    // Non-running agents auto-hydrate their events.
    await expect(p2.getByText("测试已全部补充")).toBeVisible();

    await checkLayout(page, WORKSPACE, testInfo, "running-grid");
  });

  test("switches grid, list and focus views and focuses an agent", async ({ page }, testInfo) => {
    const fx = makeRunningFixtures({
      agents: [
        makeAgent("a1", { name: "OAuth Worker", task_id: "task-1", current_step: 2, tokens_used: 1500, cost_usd: 0.42 }),
        makeAgent("a2", {
          name: "测试 Worker",
          task_id: "task-2",
          status: "completed",
          current_step: 5,
          tokens_used: 800,
          cost_usd: 0.1,
        }),
      ],
      events: {
        a1: [makeEvent("e-a1-1", "a1", 2, "llm_call", "正在生成 OAuth 流程")],
        a2: [makeEvent("e-a2-1", "a2", 5, "message", "测试已全部补充")],
      },
    });
    await installTauriMock(page, fx);
    await openMission(page);
    const ws = workspace(page);

    // Loading history fetches mission-wide events with the request shape.
    await ws.getByRole("button", { name: "加载历史" }).click();
    await expect(pane(page, "实现 OAuth provider").getByText("正在生成 OAuth 流程")).toBeVisible();
    const calls = await e2eCalls(page);
    const history = calls.find((c) => c.cmd === "list_agent_events");
    expect(history?.args.request).toMatchObject({ mission_id: "m1" });

    // List mode renders cards with metrics and latest events.
    await ws.getByRole("button", { name: "列表", exact: true }).click();
    await expect(ws.getByRole("button", { name: "列表", exact: true })).toHaveClass(/Active/);
    const card1 = ws.getByRole("button", { name: /实现 OAuth provider/ });
    await expect(card1).toBeVisible();
    await expect(card1).toContainText("running");
    await expect(card1).toContainText("步骤");
    await expect(card1).toContainText("2");
    await expect(card1).toContainText("1.5k");
    await expect(card1).toContainText("$0.4200");
    await expect(card1).toContainText("正在生成 OAuth 流程");
    const card2 = ws.getByRole("button", { name: /补充登录测试/ });
    await expect(card2).toContainText("completed");
    await expect(card2).toContainText("800");
    await expect(card2).toContainText("$0.1000");
    await expect(card2).toContainText("测试已全部补充");
    await checkLayout(page, WORKSPACE, testInfo, "running-list");

    // Clicking a card enters focus mode for that agent.
    await card1.click();
    await expect(ws.getByRole("button", { name: "← 返回" })).toBeVisible();
    await expect(page.locator('[data-component="AgentTerminalPane"]')).toHaveCount(1);
    await expect(pane(page, "实现 OAuth provider")).toBeVisible();
    await expect(pane(page, "实现 OAuth provider").getByText("正在生成 OAuth 流程")).toBeVisible();
    await checkLayout(page, WORKSPACE, testInfo, "running-focus");

    await ws.getByRole("button", { name: "← 返回" }).click();
    await expect(ws.getByRole("button", { name: "网格", exact: true })).toBeVisible();

    // In grid mode, the ⌃F button on the pane focuses the agent.
    await pane(page, "补充登录测试").getByRole("button", { name: "⌃F" }).click();
    await expect(page.locator('[data-component="AgentTerminalPane"]')).toHaveCount(1);
    await expect(pane(page, "补充登录测试").getByText("测试已全部补充")).toBeVisible();
    await ws.getByRole("button", { name: "← 返回" }).click();

    // The segmented "聚焦" button shows the active agent in focus mode.
    await ws.getByRole("button", { name: "聚焦", exact: true }).click();
    await expect(ws.getByRole("button", { name: "← 返回" })).toBeVisible();
    await expect(page.locator('[data-component="AgentTerminalPane"]')).toHaveCount(1);
    await expect(pane(page, "补充登录测试")).toBeVisible();
  });

  test("renders event renderers, read groups, tool input/results and plain kinds", async ({
    page,
  }, testInfo) => {
    const lines = Array.from({ length: 12 }, (_, i) => `L${i + 1} line`).join("\n");
    let ts = 0;
    const at = () => new Date(Date.UTC(2026, 11, 30, 10, 0, ts++)).toISOString();
    const events: Row[] = [
      makeEvent("e1", "a1", 1, "llm_call", "调用模型", undefined, at()),
      // Two read-only ops collapse into a single read group.
      makeEvent("e2", "a1", 2, "tool_use", "read_file(...)", { tool: "read_file", input: { path: "src/foo.rs" } }, at()),
      makeEvent("e3", "a1", 2, "tool_result", "fn main() {}", { tool: "read_file" }, at()),
      makeEvent("e4", "a1", 2, "tool_use", "grep(...)", { tool: "grep", input: { pattern: "needle" } }, at()),
      makeEvent("e5", "a1", 2, "tool_result", "src/a.rs:1: needle", { tool: "grep" }, at()),
      // Write tool with expandable input.
      makeEvent(
        "e6",
        "a1",
        3,
        "tool_use",
        "write_file(...)",
        { tool: "write_file", input: { path: "src/auth.rs", content: "pub fn login() {}" } },
        at(),
      ),
      // Long tool result gets a preview plus Show full / Collapse.
      makeEvent("e7", "a1", 3, "tool_result", lines, { tool: "shell_exec" }, at()),
      // Error tool result renders friendly JSON message plus metadata.
      makeEvent(
        "e8",
        "a1",
        3,
        "error",
        JSON.stringify({ error: "ToolFailed", message: "命令退出码 1" }),
        { tool: "shell_exec", is_error: true, duration_ms: 1500, size_chars: 1234 },
        at(),
      ),
      makeEvent(
        "e9",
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
      makeEvent("e10", "a1", 4, "guardrail_pass", "fmt ok", [{ name: "fmt", passed: true }], at()),
      makeEvent("e11", "a1", 4, "tool_progress", "waiting", { idle_secs: 30 }, at()),
      makeEvent(
        "e12",
        "a1",
        5,
        "note_applied",
        "Applied 4 note(s)",
        { applied_count: 4, notes: ["n1", "n2", "n3", "n4"] },
        at(),
      ),
      makeEvent(
        "e13",
        "a1",
        5,
        "tool_summary",
        "summary",
        { from_chars: 2048, to_chars: 512, duration_ms: 120, model: "gpt-x" },
        at(),
      ),
      makeEvent("e14", "a1", 5, "system_hint", "[System] 剩余 5 步", undefined, at()),
      makeEvent("e15", "a1", 5, "recovery_attempt", "重试一次", { silent: true }, at()),
      makeEvent(
        "e16",
        "a1",
        5,
        "recovery_succeeded",
        "已恢复",
        { trigger: "empty_response", strategy: "retry" },
        at(),
      ),
      makeEvent("e17", "a1", 6, "message", "任务完成", undefined, at()),
    ];
    const fx = makeRunningFixtures({
      agents: [makeAgent("a1", { name: "OAuth Worker", status: "completed" })],
      events: { a1: events },
    });
    await installTauriMock(page, fx);
    await openMission(page);

    const p = pane(page, "实现 OAuth provider");
    await expect(p.getByText("调用模型")).toBeVisible();
    await expect(p.getByText("任务完成")).toBeVisible();

    // Read-only search group: collapsed summary, expand and collapse.
    const group = p.getByRole("button", { name: /2 ops/ });
    await expect(group).toContainText('read_file src/foo.rs · grep "needle"');
    await expect(p.getByText("fn main() {}")).toHaveCount(0);
    await group.click();
    await expect(p.getByText("fn main() {}")).toBeVisible();
    await expect(p.getByText("src/a.rs:1: needle")).toBeVisible();
    await group.click();
    await expect(p.getByText("fn main() {}")).toHaveCount(0);

    // Tool input expand/collapse.
    await expect(p.getByText("write_file", { exact: true })).toBeVisible();
    await expect(p.getByText("src/auth.rs", { exact: true })).toBeVisible();
    await p.getByRole("button", { name: "查看入参" }).click();
    await expect(p.locator("pre", { hasText: '"path": "src/auth.rs"' })).toBeVisible();
    await p.getByRole("button", { name: "收起" }).click();
    await expect(p.locator("pre", { hasText: '"path": "src/auth.rs"' })).toHaveCount(0);

    // Long result: 8-line preview, expand to full, collapse.
    await expect(p.getByText("L1 line")).toBeVisible();
    await expect(p.getByText(/L12 line/)).toHaveCount(0);
    await p.getByRole("button", { name: "Show full (12 lines)" }).click();
    await expect(p.getByText(/L12 line/)).toBeVisible();
    await p.getByRole("button", { name: "Collapse" }).click();
    await expect(p.getByText(/L12 line/)).toHaveCount(0);

    // Error result.
    await expect(p.getByText("[ToolFailed] 命令退出码 1")).toBeVisible();
    await expect(p.getByText("1,234 chars")).toBeVisible();
    await expect(p.getByText("1.5s")).toBeVisible();

    // Guardrails.
    await expect(p.getByText("guardrail failed")).toBeVisible();
    await expect(p.getByText("2 checks")).toBeVisible();
    await expect(p.getByText("no_secret")).toBeVisible();
    await expect(p.getByText("lint")).toBeVisible();
    await expect(p.getByText("2 errors")).toBeVisible();
    await expect(p.getByText("guardrail passed")).toBeVisible();
    await expect(p.getByText("1 check")).toBeVisible();
    await expect(p.getByText("fmt")).toBeVisible();

    // Progress, notes, summary, system hint, recovery, plain status.
    await expect(p.getByText("LLM idle for 30s — still waiting…")).toBeVisible();
    await expect(p.getByText("Commander Note · 4")).toBeVisible();
    await expect(p.getByText("1. n1")).toBeVisible();
    await expect(p.getByText("3. n3")).toBeVisible();
    await expect(p.getByText("+ 1 more")).toBeVisible();
    await expect(p.getByText("compressed tool output")).toBeVisible();
    await expect(p.getByText("2.0KB → 512 chars")).toBeVisible();
    await expect(p.getByText("(25%)")).toBeVisible();
    await expect(p.getByText("120 ms")).toBeVisible();
    await expect(p.getByText("via gpt-x")).toBeVisible();
    await expect(p.getByText("System Hint")).toBeVisible();
    await expect(p.getByText("剩余 5 步")).toBeVisible();
    // Silent recovery events stay hidden by default; explicit ones render.
    await expect(p.getByText("重试一次")).toHaveCount(0);
    await expect(p.getByText("Recovered")).toBeVisible();
    await expect(p.getByText("已恢复")).toBeVisible();
    await expect(p.getByText("(empty_response · retry)")).toBeVisible();

    await checkLayout(page, WORKSPACE, testInfo, "running-events");
  });

  test("streams reasoning, text, shell output, checkpoints, todos and status changes", async ({
    page,
  }, testInfo) => {
    const fx = makeRunningFixtures({
      agents: [
        makeAgent("a1", {
          name: "OAuth Worker",
          current_step: 0,
          tokens_used: 0,
          cost_usd: 0,
        }),
      ],
    });
    await installTauriMock(page, fx);
    await openMission(page);
    const ws = workspace(page);
    const p = pane(page, "实现 OAuth provider");
    await expect(p.getByText("等待输出…")).toBeVisible();

    // Reasoning deltas show the thinking indicator with char count.
    await emitEvent(page, "agent-stream", {
      agent_id: "a1",
      step: 1,
      kind: "reasoning_delta",
      content: "正在思考",
    });
    await expect(p.getByText("Thinking")).toBeVisible();
    await expect(p.getByText("4 chars")).toBeVisible();

    // First text delta clears the indicator and shows the streaming buffer.
    await emitEvent(page, "agent-stream", {
      agent_id: "a1",
      step: 1,
      kind: "text_delta",
      content: "你好世界",
    });
    await expect(p.getByText("Thinking")).toHaveCount(0);
    await expect(p.getByText("你好世界")).toBeVisible();

    // Checkpoint clears the stream buffer and adds tokens/cost.
    await emitEvent(page, "agent-event", {
      agent_id: "a1",
      step: 1,
      kind: "checkpoint",
      content: "tokens: 100in/50out | cost: $0.0025 | stop: end_turn",
    });
    await expect(p.getByText("你好世界")).toHaveCount(0);
    await expect(p.getByText(/tokens: 100in\/50out/)).toBeVisible();

    // Shell tool stream buffers stdout, stderr and meta.
    await emitEvent(page, "agent-tool-stream", {
      agent_id: "a1",
      tool: "shell_exec",
      stream: "stdout",
      chunk: "building...\n",
      eof: false,
    });
    await emitEvent(page, "agent-tool-stream", {
      agent_id: "a1",
      tool: "shell_exec",
      stream: "stderr",
      chunk: "warning: unused",
      eof: false,
    });
    await emitEvent(page, "agent-tool-stream", {
      agent_id: "a1",
      tool: "shell_exec",
      stream: "meta",
      chunk: "watchdog kill",
      eof: false,
    });
    await expect(p.getByText("shell", { exact: true })).toBeVisible();
    await expect(p.getByText(/building\.\.\./)).toBeVisible();
    await expect(p.getByText(/\[stderr\] warning: unused/)).toBeVisible();
    await expect(p.getByText(/\[meta\] watchdog kill/)).toBeVisible();

    // status_change updates the badge.
    await emitEvent(page, "agent-event", {
      agent_id: "a1",
      step: 2,
      kind: "status_change",
      content: "waiting",
    });
    await expect(p.locator("span").filter({ hasText: /^waiting$/ })).toBeVisible();
    await expect(p.locator("div").filter({ hasText: /^waiting$/ })).toBeVisible();

    // todo_update replaces the todo list.
    await emitEvent(page, "agent-event", {
      agent_id: "a1",
      step: 2,
      kind: "todo_update",
      content: "",
      meta: {
        todos: [
          { id: "t1", content: "梳理需求", status: "completed" },
          { id: "t2", content: "写测试", status: "in_progress" },
        ],
      },
    });
    await expect(p.getByText("To-dos")).toBeVisible();
    await expect(p.getByText("1 / 2")).toBeVisible();
    const todoItems = p.locator("li");
    await expect(todoItems.nth(0)).toContainText("写测试");
    await expect(todoItems.nth(0)).toContainText("▶");
    await expect(todoItems.nth(1)).toContainText("梳理需求");
    await expect(todoItems.nth(1)).toContainText("✓");

    // A message event finalizes the agent, clears shell and updates metrics.
    await emitEvent(page, "agent-event", {
      agent_id: "a1",
      step: 2,
      kind: "message",
      content: "全部完成",
    });
    await expect(p.getByText("completed", { exact: true })).toBeVisible();
    await expect(p.getByText("全部完成")).toBeVisible();
    // Shell output is retained after completion for inspection.
    await expect(p.getByText(/building\.\.\./)).toBeVisible();

    await ws.getByRole("button", { name: "列表", exact: true }).click();
    const card = ws.getByRole("button", { name: /实现 OAuth provider/ });
    await expect(card).toContainText("150");
    await expect(card).toContainText("$0.0025");
    await expect(card).toContainText("全部完成");

    // "Max steps" errors flip the agent to failed.
    await emitEvent(page, "agent-event", {
      agent_id: "a1",
      step: 3,
      kind: "error",
      content: "Max steps exceeded",
    });
    await expect(card).toContainText("failed");

    // A brand-new agent id auto-registers on its first event.
    await emitEvent(page, "agent-started", {
      agent_id: "a9",
      task_id: "task-2",
      worktree_path: "/tmp/wt-9",
    });
    await expect(ws.getByText("2 个 Agent")).toBeVisible();
    await emitEvent(page, "agent-event", {
      agent_id: "a9",
      step: 1,
      kind: "message",
      content: "新 Agent 启动",
    });
    const startedCard = ws.getByRole("button", { name: /补充登录测试/ });
    await expect(startedCard).toBeVisible();
    await expect(startedCard).toContainText("新 Agent 启动");
    await checkLayout(page, WORKSPACE, testInfo, "running-streamed");
  });

  test("ask-user-question card submits answers and resolves", async ({ page }, testInfo) => {
    const fx = makeRunningFixtures({ agents: [makeAgent("a1")] });
    await installTauriMock(page, fx);
    await openMission(page);
    const p = pane(page, "实现 OAuth provider");

    // Malformed ask_user_question meta falls back to a system hint line.
    await emitEvent(page, "agent-event", {
      agent_id: "a1",
      step: 1,
      kind: "system_hint",
      content: "提示文本",
      meta: { kind: "ask_user_question" },
    });
    await expect(p.getByText("System Hint")).toBeVisible();
    await expect(p.getByText("提示文本")).toBeVisible();

    // Single-question wording.
    await emitEvent(page, "agent-event", {
      agent_id: "a1",
      step: 1,
      kind: "system_hint",
      content: "asking",
      meta: {
        kind: "ask_user_question",
        session_id: "q-0",
        agent_id: "a1",
        questions: [
          {
            id: "q0",
            prompt: "是否继续？",
            options: [
              { id: "y", label: "继续" },
              { id: "n", label: "停止" },
            ],
          },
        ],
      },
    });
    await expect(p.getByText("Agent is asking a question")).toBeVisible();

    // Two questions, the second allows multiple selections.
    await emitEvent(page, "agent-event", {
      agent_id: "a1",
      step: 1,
      kind: "system_hint",
      content: "asking",
      meta: {
        kind: "ask_user_question",
        session_id: "q-1",
        agent_id: "a1",
        questions: [
          {
            id: "q1",
            prompt: "选数据库",
            options: [
              { id: "o1", label: "SQLite" },
              { id: "o2", label: "Postgres" },
            ],
          },
          {
            id: "q2",
            prompt: "附加选项",
            allow_multiple: true,
            options: [
              { id: "x1", label: "启用缓存" },
              { id: "x2", label: "启用日志" },
            ],
          },
        ],
      },
    });
    await expect(p.getByText("Agent is asking 2 questions")).toBeVisible();
    const card = p.locator('[data-component="AskUserQuestionLine"][data-session="q-1"]');
    await expect(card.getByText("multiple selections allowed")).toBeVisible();
    const submit = card.getByRole("button", { name: "Submit answer" });
    await expect(submit).toBeDisabled();

    await card.getByRole("button", { name: /SQLite/ }).click();
    await expect(card.getByRole("button", { name: /SQLite/ })).toContainText("●");
    await expect(submit).toBeDisabled();
    await card.getByRole("button", { name: /启用缓存/ }).click();
    await expect(card.getByRole("button", { name: /启用缓存/ })).toContainText("☑");
    await card.getByRole("button", { name: /启用日志/ }).click();
    await expect(submit).toBeEnabled();
    await submit.click();

    const calls = await e2eCalls(page);
    const answer = calls.find((c) => c.cmd === "submit_user_question_answer");
    expect(answer?.args).toMatchObject({
      sessionId: "q-1",
      answers: { q1: ["o1"], q2: ["x1", "x2"] },
    });

    // Resolved event switches the card to a read-only state.
    await emitEvent(page, "agent-event", {
      agent_id: "a1",
      step: 2,
      kind: "system_hint",
      content: "resolved",
      meta: { kind: "ask_user_question_resolved", session_id: "q-1" },
    });
    await expect(card.getByText("resolved", { exact: true })).toBeVisible();
    await expect(card.getByText("Answer submitted — agent has resumed.")).toBeVisible();
    await expect(card.getByRole("button", { name: "Submit answer" })).toHaveCount(0);
    await expect(card.getByRole("button", { name: /SQLite/ })).toBeDisabled();
    await checkLayout(page, WORKSPACE, testInfo, "running-ask-user");
  });

  test("agent pane menu sends notes, pauses, reworks and restarts with confirmation", async ({
    page,
  }, testInfo) => {
    const fx = makeRunningFixtures({
      agents: [
        makeAgent("a1", { name: "OAuth Worker", task_id: "task-1", status: "running" }),
        makeAgent("a2", { name: "测试 Worker", task_id: "task-2", status: "completed" }),
      ],
    });
    await installTauriMock(page, fx);
    await openMission(page);
    const p1 = pane(page, "实现 OAuth provider");

    // Send a note via the pane menu dialog.
    await p1.getByTitle("操作").click();
    await expect(page.getByRole("menuitem", { name: "发送便签" })).toBeVisible();
    await expect(page.getByRole("menuitem", { name: "暂停" })).not.toHaveAttribute("aria-disabled", "true");
    await page.getByRole("menuitem", { name: "发送便签" }).click();
    await expect(page.getByText("向 OAuth Worker 发送便签")).toBeVisible();
    const noteBox = page.getByPlaceholder("输入一段提示给 Agent…");
    await expect(noteBox).toBeVisible();
    await noteBox.fill("请补充 OAuth 失败路径测试");
    await page.getByRole("button", { name: "发送", exact: true }).click();
    await expect(noteBox).toHaveCount(0);
    let calls = await e2eCalls(page);
    expect(calls.find((c) => c.cmd === "inject_agent_note")?.args.request).toMatchObject({
      agent_id: "a1",
      note: "请补充 OAuth 失败路径测试",
    });

    // Cancel path for the note dialog.
    await p1.getByTitle("操作").click();
    await page.getByRole("menuitem", { name: "发送便签" }).click();
    await expect(page.getByText("向 OAuth Worker 发送便签")).toBeVisible();
    await page.getByRole("button", { name: "取消" }).click();
    await expect(page.getByText("向 OAuth Worker 发送便签")).toHaveCount(0);

    // Escape dismisses the note dialog (parity with Radix dialogs).
    await p1.getByTitle("操作").click();
    await page.getByRole("menuitem", { name: "发送便签" }).click();
    await expect(page.getByText("向 OAuth Worker 发送便签")).toBeVisible();
    await page.getByPlaceholder("输入一段提示给 Agent…").fill("草稿不应被发送");
    await page.keyboard.press("Escape");
    await expect(page.getByText("向 OAuth Worker 发送便签")).toHaveCount(0);
    calls = await e2eCalls(page);
    expect(
      calls.filter(
        (c) =>
          c.cmd === "inject_agent_note" &&
          (c.args.request as Record<string, unknown>)?.note === "草稿不应被发送",
      ),
    ).toHaveLength(0);

    // Pause stops the running agent.
    await p1.getByTitle("操作").click();
    await page.getByRole("menuitem", { name: "暂停" }).click();
    calls = await e2eCalls(page);
    expect(calls.find((c) => c.cmd === "stop_agent")?.args).toMatchObject({ agentId: "a1" });

    // Rework with feedback opens the dialog prefilled with the agent name.
    await p1.getByTitle("操作").click();
    await page.getByRole("menuitem", { name: "带反馈返工…" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText("请求返工")).toBeVisible();
    await expect(dialog).toContainText("「OAuth Worker」");
    const submit = dialog.getByRole("button", { name: "提交返工请求" });
    await expect(submit).toBeDisabled();
    await dialog.locator("textarea").first().fill("state 参数未校验");
    await submit.click();
    await expect(dialog).toHaveCount(0);
    calls = await e2eCalls(page);
    expect(calls.find((c) => c.cmd === "request_task_rework")?.args.payload).toMatchObject({
      taskId: "task-1",
      description: "state 参数未校验",
      severity: "blocking",
    });

    // Kill + restart requires two clicks; the first only arms the confirmation.
    await p1.getByTitle("操作").click();
    await page.getByRole("menuitem", { name: "终止并重启" }).click();
    const confirm = page.getByRole("menuitem", { name: "再次点击确认终止" });
    await expect(confirm).toBeVisible();
    calls = await e2eCalls(page);
    expect(calls.filter((c) => c.cmd === "restart_agent")).toHaveLength(0);
    await confirm.click();
    calls = await e2eCalls(page);
    expect(calls.find((c) => c.cmd === "restart_agent")?.args).toMatchObject({ agentId: "a1" });

    // Non-running agents disable pause and kill+restart.
    const p2 = pane(page, "补充登录测试");
    await p2.getByTitle("操作").click();
    await expect(page.getByRole("menuitem", { name: "暂停" })).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByRole("menuitem", { name: "终止并重启" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    await expect(page.getByRole("menuitem", { name: "发送便签" })).toBeVisible();
    await page.keyboard.press("Escape");
    await checkLayout(page, WORKSPACE, testInfo, "running-menu");
  });

  test("broadcasts mission notes, loads history and returns to DAG", async ({ page }, testInfo) => {
    const fx = makeRunningFixtures({
      agents: [makeAgent("a1")],
      events: { a1: [makeEvent("e1", "a1", 1, "llm_call", "运行时事件")] },
    });
    await installTauriMock(page, fx);
    await openMission(page);
    const ws = workspace(page);
    const noteInput = ws.getByPlaceholder("向所有运行中的 Agent 广播便签…（⌘↵）");

    await noteInput.fill("优先修复登录");
    await ws.getByRole("button", { name: "广播", exact: true }).click();
    await expect(ws.getByText("已发送给 1 个 Agent")).toBeVisible();
    await expect(noteInput).toHaveValue("");
    const calls = await e2eCalls(page);
    expect(calls.find((c) => c.cmd === "inject_mission_note")?.args.request).toMatchObject({
      mission_id: "m1",
      note: "优先修复登录",
    });

    // ⌘+Enter also sends.
    await noteInput.fill("第二条便签");
    await noteInput.press("Meta+Enter");
    await expect
      .poll(async () => (await e2eCalls(page)).filter((c) => c.cmd === "inject_mission_note").length)
      .toBe(2);

    // Running agents do not auto-hydrate events until "加载历史".
    const p = pane(page, "实现 OAuth provider");
    await expect(p.getByText("运行时事件")).toHaveCount(0);
    await ws.getByRole("button", { name: "加载历史" }).click();
    await expect(p.getByText("运行时事件")).toBeVisible();

    // Returning to DAG switches back to the missions view at the dag stage.
    await ws.getByRole("button", { name: "返回 DAG" }).click();
    await expect(page.locator('[data-component="MissionDagStage"]')).toBeVisible();
    await checkLayout(page, WORKSPACE, testInfo, "running-back-to-dag");
  });

  test("shows mission empty state when no agents exist", async ({ page }, testInfo) => {
    const fxEmpty = makeRunningFixtures({ agents: [] });
    await installTauriMock(page, fxEmpty);
    await openMission(page);
    const wsEmpty = workspace(page);
    await expect(wsEmpty.getByText("此任务暂无 Agent。启动任务后即可在此看到活动。")).toBeVisible();
    await expect(wsEmpty.getByText("0 个 Agent")).toBeVisible();
    await expect(wsEmpty.getByPlaceholder("当前没有运行中的 Agent")).toBeDisabled();
    await expect(wsEmpty.getByRole("button", { name: "广播", exact: true })).toBeDisabled();
    // Switching view modes still shows the empty list state.
    await wsEmpty.getByRole("button", { name: "列表", exact: true }).click();
    await expect(wsEmpty.getByText("此任务暂无 Agent。启动任务后即可在此看到活动。")).toBeVisible();
    await checkLayout(page, WORKSPACE, testInfo, "running-empty");
  });
});
