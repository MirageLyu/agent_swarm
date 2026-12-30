import { expect, test, type Page } from "@playwright/test";
import { installTauriMock, makeFixtures, type TauriMockFixtures } from "./support/mock-tauri";
import { e2eCalls } from "./support/harness";
import { checkLayout } from "./support/layout";
import { WORKSPACE, openMission, setMissionStatus } from "./support/mission";

/**
 * DAG stage：节点渲染 / 选中 / 详情面板 / hover tooltip、编辑 / 添加 / 删除任务、
 * 启动任务对话框、缺陷面板与返工请求、参考 / 冗余依赖开关与自动布局。
 */

const NOW = "2026-12-30T10:00:00Z";

type Row = Record<string, unknown>;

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

interface DagFixtureOptions {
  status?: string;
  tasks?: Row[];
  dependencies?: Row[];
  defects?: Row[];
  rework?: Row;
  agents?: Row[];
}

function makeDagFixtures(options: DagFixtureOptions = {}): TauriMockFixtures {
  const fx = makeFixtures();
  setMissionStatus(fx, options.status ?? "planned");
  const tasks = options.tasks ?? [
    makeTask("task-1", "实现 OAuth provider"),
    makeTask("task-2", "补充登录测试", { complexity: "low" }),
  ];
  const dependencies = options.dependencies ?? [
    { task_id: "task-2", depends_on: "task-1", kind: "producer" },
  ];
  const detail = fx.missionDetails.m1 as Row;
  detail.tasks = tasks;
  detail.dependencies = dependencies;
  if (options.defects) fx.defects = { m1: options.defects };
  if (options.rework) {
    fx.reworkSummary = {
      wavesUsed: 0,
      budgetExhaustedAt: null,
      openDefects: 0,
      totalDefects: 0,
      supersededTasks: 0,
      maxIteration: 1,
      maxWaves: 5,
      maxIterationsPerTask: 3,
      enabled: true,
      ...options.rework,
    };
  }
  if (options.agents) fx.agentsByMission = { m1: options.agents };
  return fx;
}

function node(page: Page, title: string) {
  return page.locator("[data-dag-node]").filter({ hasText: title });
}

function nodeBody(page: Page, title: string) {
  return node(page, title).locator("div").first();
}

async function openNodeMenu(page: Page, title: string) {
  await node(page, title).getByRole("button", { name: "⋯" }).click();
}

test.describe("Mission DAG stage", () => {
  test("renders nodes, summary, cost/agent tags, hover tooltip, detail panel and selection", async ({
    page,
  }, testInfo) => {
    const fx = makeDagFixtures({
      tasks: [
        makeTask("task-1", "实现 OAuth provider", {
          status: "completed",
          assigned_agent_id: "a1",
          role: "architect",
          expected_output: "可运行的 OAuth provider",
          produces_artifacts_json: JSON.stringify([
            { local_name: "oauth_provider", artifact_type: "code_module" },
          ]),
          consumes_artifacts_json: JSON.stringify(["t0.result"]),
          additional_skills_json: JSON.stringify(["rust"]),
          completed_at: NOW,
        }),
        makeTask("task-2", "补充登录测试", { complexity: "low" }),
      ],
      agents: [
        {
          id: "a1",
          mission_id: "m1",
          task_id: "task-1",
          name: "Agent a1",
          status: "completed",
          cost_usd: 1.25,
        },
      ],
    });
    await installTauriMock(page, fx);
    await openMission(page);

    await expect(page.locator('[data-component="MissionDagStage"]')).toBeVisible();
    await expect(page.locator("[data-dag-node]")).toHaveCount(2);
    await expect(node(page, "实现 OAuth provider")).toBeVisible();
    await expect(node(page, "补充登录测试")).toBeVisible();
    await expect(page.getByRole("button", { name: "+ 添加任务" })).toBeVisible();

    // Summary bar: task counts, cost progress, agent/cost tags on the node.
    await expect(page.getByText("2 个任务：")).toBeVisible();
    await expect(page.getByText("1 已完成")).toBeVisible();
    await expect(page.getByText("1 等待")).toBeVisible();
    const costBar = page.getByRole("progressbar", { name: "Mission 花费 / 预算" });
    await expect(costBar).toBeVisible();
    await expect(page.getByText("$1.25 / $30")).toBeVisible();
    await expect(page.getByTitle("累计花费：$1.2500")).toBeVisible();
    await expect(page.getByTitle("Agent a1")).toBeVisible();
    await expect(page.getByTitle("oauth_provider · code_module")).toBeVisible();

    // Detail panel is empty until a node is selected.
    await expect(page.getByText("点击节点查看详情")).toBeVisible();
    await expect(page.getByTitle("在 DAG 中定位")).toHaveCount(0);

    // Hover opens the rich tooltip portal, leaving closes it via hit-test.
    await nodeBody(page, "实现 OAuth provider").hover();
    await expect(page.getByText("可运行的 OAuth provider")).toBeVisible();
    await expect(page.getByText(/状态：\s*completed/)).toBeVisible();
    await expect(page.getByText("oauth_provider")).toBeVisible();
    await expect(page.getByText("result")).toBeVisible();
    await expect(page.getByText("rust")).toBeVisible();
    await page.mouse.move(2, 2);
    await expect(page.getByText("可运行的 OAuth provider")).toHaveCount(0);
    await expect(page.getByText("点击节点查看详情")).toBeVisible();

    await checkLayout(page, WORKSPACE, testInfo, "dag-loaded");

    // Select task-1 → detail panel shows task info, cost, downstream link.
    await nodeBody(page, "实现 OAuth provider").click();
    const detail = page.locator('[data-component="TaskDetailPanel"]');
    await expect(page.getByTitle("在 DAG 中定位")).toBeVisible();
    await expect(detail.getByText("实现 OAuth provider 的详细描述")).toBeVisible();
    await expect(detail.getByText("$1.2500")).toBeVisible();
    await expect(detail.getByText("已完成", { exact: true })).toBeVisible();
    const downstream = page.getByRole("button", { name: "补充登录测试" });
    await expect(downstream).toBeVisible();
    await checkLayout(page, WORKSPACE, testInfo, "dag-task-selected");

    // Collapse and re-expand the detail panel.
    await page.getByTitle("折叠").click();
    const handle = page.getByRole("button", { name: "任务详情" });
    await expect(handle).toBeVisible();
    await expect(page.getByTitle("在 DAG 中定位")).toHaveCount(0);
    await handle.click();
    await expect(page.getByTitle("在 DAG 中定位")).toBeVisible();

    // Downstream link switches the selected task.
    await downstream.click();
    await expect(detail.getByText("补充登录测试 的详细描述")).toBeVisible();
    await expect(detail.getByText("$0.0000")).toBeVisible();
    const upstream = page.getByRole("button", { name: "实现 OAuth provider" });
    await expect(upstream).toBeVisible();
    await page.getByTitle("在 DAG 中定位").click();
    await expect(detail.getByText("补充登录测试 的详细描述")).toBeVisible();

    // Clicking the empty canvas clears the selection.
    await page.locator("[data-dag-canvas]").dispatchEvent("click");
    await expect(page.getByText("点击节点查看详情")).toBeVisible();
    await expect(page.getByTitle("在 DAG 中定位")).toHaveCount(0);

    // Re-select and close via the panel's close button.
    await nodeBody(page, "补充登录测试").click();
    await expect(detail.getByText("补充登录测试 的详细描述")).toBeVisible();
    await page.getByTitle("关闭").click();
    await expect(page.getByText("点击节点查看详情")).toBeVisible();
  });

  test("edit task dialog saves title/description/dependencies and supports cancel", async ({
    page,
  }) => {
    const fx = makeDagFixtures();
    await installTauriMock(page, fx);
    await openMission(page);

    await openNodeMenu(page, "补充登录测试");
    await expect(page.getByRole("button", { name: "编辑" })).toBeVisible();
    // Pending tasks have never run, so rework is offered only on non-pending nodes.
    await expect(page.getByRole("button", { name: "请求返工…" })).toHaveCount(0);
    await expect(node(page, "补充登录测试").getByRole("button", { name: "删除" })).toBeVisible();
    await page.getByRole("button", { name: "编辑" }).click();

    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText("编辑任务")).toBeVisible();
    const titleInput = dialog.locator('input:not([type="checkbox"])');
    const description = dialog.locator("textarea");
    await expect(titleInput).toHaveValue("补充登录测试");
    await expect(description).toHaveValue("补充登录测试 的详细描述");
    const depCheckbox = dialog.getByRole("checkbox", { name: "实现 OAuth provider" });
    await expect(depCheckbox).toBeChecked();

    // Blank title cannot be saved.
    await titleInput.fill("   ");
    await expect(dialog.getByRole("button", { name: "保存" })).toBeDisabled();
    await titleInput.fill("补充 OAuth 登录测试");
    await description.fill("更新后的测试描述");
    await depCheckbox.uncheck();
    await dialog.getByRole("button", { name: "保存" }).click();

    await expect(dialog).toHaveCount(0);
    await expect(node(page, "补充 OAuth 登录测试")).toBeVisible();
    let calls = await e2eCalls(page);
    const update = calls.find((c) => c.cmd === "update_task");
    expect(update?.args.request).toMatchObject({
      task_id: "task-2",
      title: "补充 OAuth 登录测试",
      description: "更新后的测试描述",
    });
    const setDeps = calls.find((c) => c.cmd === "set_task_dependencies");
    expect(setDeps?.args.request).toMatchObject({ task_id: "task-2", depends_on: [] });
    const detailCalls = calls.filter((c) => c.cmd === "get_mission_detail");
    expect(detailCalls.length).toBeGreaterThanOrEqual(2);

    // Cancel path leaves the task untouched.
    await openNodeMenu(page, "补充 OAuth 登录测试");
    await page.getByRole("button", { name: "编辑" }).click();
    await expect(dialog).toBeVisible();
    await titleInput.fill("不应保存的标题");
    await dialog.getByRole("button", { name: "取消" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(node(page, "补充 OAuth 登录测试")).toBeVisible();
    calls = await e2eCalls(page);
    expect(calls.filter((c) => c.cmd === "update_task")).toHaveLength(1);
  });

  test("add task dialog creates a node with complexity and dependency, then delete removes it", async ({
    page,
  }, testInfo) => {
    const fx = makeDagFixtures();
    await installTauriMock(page, fx);
    await openMission(page);

    await page.getByRole("button", { name: "+ 添加任务" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText("添加任务")).toBeVisible();
    const addButton = dialog.getByRole("button", { name: "添加", exact: true });
    await expect(addButton).toBeDisabled();

    const titleInput = dialog.locator('input:not([type="checkbox"])');
    await titleInput.fill("编写发布说明");
    await dialog.locator("textarea").fill("整理变更日志");
    await dialog.getByRole("button", { name: "高", exact: true }).click();
    await dialog.getByRole("checkbox", { name: "实现 OAuth provider" }).check();
    await addButton.click();

    await expect(dialog).toHaveCount(0);
    await expect(page.locator("[data-dag-node]")).toHaveCount(3);
    await expect(node(page, "编写发布说明")).toBeVisible();

    let calls = await e2eCalls(page);
    const addCall = calls.find((c) => c.cmd === "add_task");
    expect(addCall?.args.request).toMatchObject({
      mission_id: "m1",
      title: "编写发布说明",
      description: "整理变更日志",
      complexity: "high",
      depends_on: ["task-1"],
    });

    await openNodeMenu(page, "编写发布说明");
    await node(page, "编写发布说明").getByRole("button", { name: "删除" }).click();
    await expect(page.locator("[data-dag-node]")).toHaveCount(2);
    await expect(node(page, "编写发布说明")).toHaveCount(0);
    calls = await e2eCalls(page);
    const delCall = calls.find((c) => c.cmd === "delete_task");
    expect(delCall?.args.taskId).toBe("task-3");
    await checkLayout(page, WORKSPACE, testInfo, "dag-after-add-delete");
  });

  test("empty DAG state offers the add-task action", async ({ page }, testInfo) => {
    const fx = makeDagFixtures({ tasks: [], dependencies: [] });
    await installTauriMock(page, fx);
    await openMission(page);

    await expect(page.getByText("暂无任务")).toBeVisible();
    await expect(page.getByRole("button", { name: "+ 添加任务" })).toBeVisible();
    await expect(page.getByText("点击节点查看详情")).toHaveCount(0);
    await checkLayout(page, WORKSPACE, testInfo, "dag-empty");

    await page.getByRole("button", { name: "+ 添加任务" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText("添加任务")).toBeVisible();
    await dialog.getByRole("button", { name: "取消" }).click();
    await expect(dialog).toHaveCount(0);
  });

  test("start dialog gets default path, browses, cancels, then starts into running", async ({
    page,
  }) => {
    const fx = makeDagFixtures();
    await installTauriMock(page, fx);
    await openMission(page);

    const startBtn = page.getByRole("button", { name: "启动任务" });
    await startBtn.click();
    let dialog = page.getByRole("dialog");
    await expect(dialog.getByText("启动任务")).toBeVisible();
    const pathInput = dialog.locator("input");
    await expect(pathInput).toHaveValue("/tmp/agent_swarm-workspaces/m1");
    await expect(dialog.getByText("为 Agent 执行选择一个工作区目录。")).toBeVisible();

    // Cancel closes without starting.
    await dialog.getByRole("button", { name: "取消" }).click();
    await expect(dialog).toHaveCount(0);
    let calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "start_mission_execution")).toBe(false);

    // Browse fills the chosen directory; start launches execution.
    await startBtn.click();
    dialog = page.getByRole("dialog");
    await expect(pathInput).toHaveValue("/tmp/agent_swarm-workspaces/m1");
    await dialog.getByRole("button", { name: "浏览" }).click();
    await expect(pathInput).toHaveValue("/tmp/agent_swarm");
    calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "plugin:dialog|open")).toBe(true);

    await pathInput.fill("/tmp/custom-ws");
    await dialog.getByRole("button", { name: "启动", exact: true }).click();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(
      page.getByRole("navigation", { name: "Mission 阶段" }).getByRole("button", { name: /执行/ }),
    ).toHaveAttribute("aria-current", "step");
    await expect(
      page.getByText("此任务暂无 Agent。启动任务后即可在此看到活动。"),
    ).toBeVisible();

    calls = await e2eCalls(page);
    const startCall = calls.find((c) => c.cmd === "start_mission_execution");
    expect(startCall?.args.request).toMatchObject({
      mission_id: "m1",
      repo_path: "/tmp/custom-ws",
    });
  });

  test("draft mission confirms before opening the start dialog", async ({
    page,
  }) => {
    const fx = makeDagFixtures({ status: "draft" });
    await installTauriMock(page, fx);
    await openMission(page);

    await expect(page.locator('[data-component="MissionDraftStage"]')).toBeVisible();
    const nav = page.getByRole("navigation", { name: "Mission 阶段" });
    await nav.getByRole("button", { name: /DAG/ }).click();
    await expect(page.locator('[data-component="MissionDagStage"]')).toBeVisible();

    await page.getByRole("button", { name: "确认并启动" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText("启动任务")).toBeVisible();
    const calls = await e2eCalls(page);
    const confirm = calls.find((c) => c.cmd === "confirm_mission");
    expect(confirm?.args.missionId).toBe("m1");

    await dialog.getByRole("button", { name: "取消" }).click();
    await expect(dialog).toHaveCount(0);
    // Mission is now planned → the action bar switches to "启动任务".
    await expect(page.getByRole("button", { name: "启动任务" })).toBeVisible();
    await expect(page.getByText("planned", { exact: true })).toBeVisible();
  });

  test("reference and redundant edge toggles and auto-layout after dragging", async ({
    page,
  }, testInfo) => {
    const tasks = [
      makeTask("t1", "任务一"),
      makeTask("t2", "任务二"),
      makeTask("t3", "任务三"),
    ];
    const dependencies = [
      { task_id: "t2", depends_on: "t1", kind: "producer" },
      { task_id: "t3", depends_on: "t2", kind: "producer" },
      { task_id: "t3", depends_on: "t1", kind: "producer" },
      { task_id: "t1", depends_on: "t2", kind: "reference" },
    ];
    const fx = makeDagFixtures({ tasks, dependencies });
    await installTauriMock(page, fx);
    await openMission(page);

    await expect(page.locator("[data-dag-node]")).toHaveCount(3);
    const refToggle = page.getByRole("button", { name: "显示参考依赖 (1)" });
    const redundantToggle = page.getByRole("button", { name: "显示冗余依赖 (1)" });
    await expect(refToggle).toBeVisible();
    await expect(redundantToggle).toBeVisible();
    await expect(
      page.getByTitle(
        "参考依赖：携带文档型 artifact 的边（架构文档 / 接口契约 / 报告等）。默认折叠以避免视觉拥挤；展开可查看完整 artifact 流向。",
      ),
    ).toBeVisible();
    await expect(
      page.getByTitle(
        "冗余依赖：某任务直连了一个它已通过其他上游间接依赖的任务。默认隐藏；展开可查看原始依赖边集。",
      ),
    ).toBeVisible();

    await refToggle.click();
    await expect(page.getByRole("button", { name: "隐藏参考依赖 (1)" })).toBeVisible();
    await page.getByRole("button", { name: "隐藏参考依赖 (1)" }).click();
    await expect(page.getByRole("button", { name: "显示参考依赖 (1)" })).toBeVisible();

    await redundantToggle.click();
    await expect(page.getByRole("button", { name: "隐藏冗余依赖 (1)" })).toBeVisible();
    await page.getByRole("button", { name: "隐藏冗余依赖 (1)" }).click();
    await expect(page.getByRole("button", { name: "显示冗余依赖 (1)" })).toBeVisible();

    // Drag a node → overrides exist → auto layout button appears; clicking it resets.
    const body = nodeBody(page, "任务一");
    const box = await body.boundingBox();
    expect(box).toBeTruthy();
    await page.mouse.move(box!.x + box!.width / 2, box!.y + box!.height / 2);
    await page.mouse.down();
    await page.mouse.move(box!.x + box!.width / 2 + 50, box!.y + box!.height / 2 + 30, {
      steps: 6,
    });
    await page.mouse.up();

    const autoLayout = page.getByRole("button", { name: "自动布局" });
    await expect(autoLayout).toBeVisible();
    await autoLayout.click();
    await expect(autoLayout).toHaveCount(0, { timeout: 3000 });
    await checkLayout(page, WORKSPACE, testInfo, "dag-edges-layout");
  });

  test("defect panel expands evidence, focuses a task, dismisses, and shows resolved rows", async ({
    page,
  }, testInfo) => {
    const defects = [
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
        createdAt: "2026-12-30T11:00:00Z",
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
        createdAt: "2026-12-30T10:00:00Z",
        resolvedAt: null,
      },
    ];
    const fx = makeDagFixtures({
      defects,
      rework: { wavesUsed: 1, openDefects: 1, totalDefects: 2 },
    });
    await installTauriMock(page, fx);
    await openMission(page);

    const defectPanel = page.locator('[data-component="DefectPanel"]');
    await expect(defectPanel.getByRole("button", { name: /返工投诉/ })).toBeVisible();
    await expect(defectPanel.getByText("1 条未决 / 共 2 条")).toBeVisible();
    await expect(defectPanel.getByText("OAuth 回调未校验 state")).toBeVisible();
    await expect(defectPanel.getByText("评审", { exact: true })).toBeVisible();
    await expect(defectPanel.getByText("由 补充登录测试 上报")).toBeVisible();
    await expect(defectPanel.getByText("未决", { exact: true })).toBeVisible();
    await expect(
      defectPanel.getByTitle("把这条投诉判为误报。不消耗返工额度，也不改变 DAG。"),
    ).toBeVisible();

    // Summary chip + defect badge on the node + defect edge title.
    await expect(page.getByText(/返工 1\/5/)).toBeVisible();
    await expect(page.getByText(/返工 1\/5/)).toContainText("1 条未决");
    await expect(
      page.getByTitle("有 1 条未决投诉指向本节点。调度器展开下一波返工时它会被重跑。"),
    ).toBeVisible();
    await expect(
      page.locator("svg title").filter({ hasText: "返工投诉（blocking）" }),
    ).toHaveCount(1);

    // Evidence expand/collapse.
    await defectPanel.getByRole("button", { name: "查看证据" }).click();
    await expect(defectPanel.getByText("line 42: state ignored")).toBeVisible();
    await defectPanel.getByRole("button", { name: "收起证据" }).click();
    await expect(defectPanel.getByText("line 42: state ignored")).toHaveCount(0);

    // Focus task link selects the target task.
    await defectPanel.getByRole("button", { name: "实现 OAuth provider" }).click();
    await expect(page.getByTitle("在 DAG 中定位")).toBeVisible();
    await expect(
      page.locator('[data-component="TaskDetailPanel"]').getByText("实现 OAuth provider 的详细描述"),
    ).toBeVisible();

    // Dismiss the open defect.
    await defectPanel.getByRole("button", { name: "否决" }).click();
    await expect(defectPanel.getByText("0 条未决 / 共 2 条")).toBeVisible();
    await expect(defectPanel.getByText("没有未决的投诉。")).toBeVisible();
    await expect(defectPanel.getByText("OAuth 回调未校验 state")).toHaveCount(0);
    const calls = await e2eCalls(page);
    const dismiss = calls.find((c) => c.cmd === "dismiss_task_defect");
    expect(dismiss?.args.payload).toMatchObject({ defectId: "d1" });

    // Show resolved rows and hide them again.
    await defectPanel.getByRole("button", { name: "显示已处理" }).click();
    await expect(defectPanel.getByText("OAuth 回调未校验 state")).toBeVisible();
    await expect(defectPanel.getByText("重复测试用例")).toBeVisible();
    await expect(defectPanel.getByText("否决原因：已由用户否决")).toBeVisible();
    await expect(defectPanel.getByText("否决原因：不成立")).toBeVisible();
    await expect(defectPanel.getByRole("button", { name: "否决" })).toHaveCount(0);
    await defectPanel.getByRole("button", { name: "隐藏已处理" }).click();
    await expect(defectPanel.getByText("没有未决的投诉。")).toBeVisible();
    await checkLayout(page, WORKSPACE, testInfo, "dag-defects");
  });

  test("rework request dialog submits reason, evidence and severity", async ({
    page,
  }, testInfo) => {
    const fx = makeDagFixtures({
      tasks: [
        makeTask("task-1", "实现 OAuth provider", { status: "completed" }),
        makeTask("task-2", "补充登录测试", { complexity: "low" }),
      ],
    });
    await installTauriMock(page, fx);
    await openMission(page);

    await openNodeMenu(page, "实现 OAuth provider");
    await page.getByRole("button", { name: "请求返工…" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText("请求返工")).toBeVisible();
    await expect(dialog).toContainText("带上你的反馈重跑「实现 OAuth provider」。");
    await expect(dialog).toContainText("这不是原地重试。");
    const submit = dialog.getByRole("button", { name: "提交返工请求" });
    await expect(submit).toBeDisabled();

    await dialog.locator("textarea").first().fill("state 参数未校验");
    await expect(submit).toBeEnabled();
    await dialog.locator("textarea").nth(1).fill("src/auth.rs:42");
    const minor = dialog.getByRole("radio", { name: "轻微" });
    await minor.check();
    await expect(
      dialog.getByText("轻微问题只记录，不会触发返工。想让这个任务真的重跑，请选「严重」或「阻塞」。"),
    ).toBeVisible();
    await dialog.getByRole("radio", { name: "严重" }).check();
    await expect(minor).not.toBeChecked();
    await expect(dialog.getByText("这将消耗第 1/5 次返工额度。")).toBeVisible();

    await submit.click();
    await expect(dialog).toHaveCount(0);

    const calls = await e2eCalls(page);
    const rework = calls.find((c) => c.cmd === "request_task_rework");
    expect(rework?.args.payload).toMatchObject({
      taskId: "task-1",
      description: "state 参数未校验",
      severity: "major",
      evidence: "src/auth.rs:42",
    });
    expect(calls.filter((c) => c.cmd === "list_task_defects").length).toBeGreaterThanOrEqual(2);
    await checkLayout(page, WORKSPACE, testInfo, "dag-after-rework");
  });

  test("rework dialog shows exhausted budget and submission failure", async ({
    page,
  }) => {
    const fx = makeDagFixtures({
      tasks: [makeTask("task-1", "实现 OAuth provider", { status: "completed" })],
      dependencies: [],
      rework: { wavesUsed: 5, maxWaves: 5, enabled: true },
    });
    fx.responses = { request_task_rework: { __reject: "返工服务不可用" } };
    await installTauriMock(page, fx);
    await openMission(page);

    await expect(
      page.getByTitle("返工额度已用尽——不会再自动返工，任务将以当前结果收尾。"),
    ).toBeVisible();

    await openNodeMenu(page, "实现 OAuth provider");
    await page.getByRole("button", { name: "请求返工…" }).click();
    const dialog = page.getByRole("dialog");
    await expect(
      dialog.getByText("5 次返工额度已全部用完。这条投诉会被记录，但不会展开返工。"),
    ).toBeVisible();
    await dialog.locator("textarea").first().fill("仍然失败");
    await dialog.getByRole("button", { name: "提交返工请求" }).click();

    await expect(dialog.getByText(/返工服务不可用/)).toBeVisible();
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("button", { name: "提交返工请求" })).toBeEnabled();
  });
});
