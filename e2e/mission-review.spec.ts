import { expect, test, type Locator, type Page } from "@playwright/test";
import { installTauriMock, makeFixtures, type TauriMockFixtures } from "./support/mock-tauri";
import { e2eCalls, emitEvent } from "./support/harness";
import { checkLayout } from "./support/layout";
import { WORKSPACE, openMission, setFixtureKey, setMissionStatus, setResponses } from "./support/mission";

/**
 * Review stage：代码审查视图的差异树 / 查看器 / 标注 / 过滤器 / 审查动作 /
 * 评估器触发与事件回填 / 返工闭环 / 空态与错误态。
 */

const NOW = "2026-12-30T10:00:00Z";
type Row = Record<string, unknown>;

function makeAgent(id: string, overrides: Row = {}): Row {
  return {
    id,
    name: `Worker ${id}`,
    task_id: "task-1",
    status: "completed",
    worktree_path: "/tmp/wt",
    current_step: 2,
    tokens_used: 1500,
    cost_usd: 0.42,
    created_at: NOW,
    updated_at: NOW,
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
    suggestion: null,
    auto_fixable: false,
    original_code: null,
    fixed_code: null,
    created_at: NOW,
    ...overrides,
  };
}

function makeEvaluation(agentId: string, overrides: Row = {}): Row {
  return {
    agent_id: agentId,
    overall_score: 7.5,
    summary: "ok",
    contract_compliance: null,
    annotation_count: 4,
    auto_fixed_count: 1,
    needs_review_count: 2,
    created_at: NOW,
    ...overrides,
  };
}

interface ReviewFixtureOptions {
  status?: string;
  agents?: Row[];
  evaluations?: Record<string, unknown>;
  annotations?: Record<string, unknown[]>;
  agentDiffs?: Record<string, unknown>;
  dependencies?: Row[];
  responses?: Record<string, unknown>;
}

function makeReviewFixtures(options: ReviewFixtureOptions = {}): TauriMockFixtures {
  const fx = makeFixtures();
  setMissionStatus(fx, options.status ?? "running");
  const agents = options.agents ?? [makeAgent("a1", { name: "OAuth Worker", task_id: "task-1" })];
  fx.agentsByMission = { m1: agents };
  if (options.evaluations) fx.evaluations = options.evaluations;
  if (options.annotations) fx.annotations = options.annotations;
  if (options.agentDiffs) fx.agentDiffs = options.agentDiffs;
  if (options.dependencies) {
    const detail = fx.missionDetails.m1 as Record<string, unknown>;
    detail.dependencies = options.dependencies;
  }
  if (options.responses) fx.responses = options.responses;
  return fx;
}

function diffFile(path: string, status: string, oldContent: string | null, newContent: string | null): Row {
  return { path, status, old_content: oldContent, new_content: newContent };
}

async function openReview(page: Page, fx: TauriMockFixtures): Promise<Locator> {
  await installTauriMock(page, fx);
  await openMission(page);
  await page
    .locator('[data-component="MissionWorkspace"]')
    .getByRole("button", { name: /评审/ })
    .click();
  const review = page.locator('[data-component="ReviewView"]');
  await expect(review).toBeVisible();
  return review;
}

function annotationsFixture() {
  return {
    a1: [
      makeAnnotation("ann1", {
        message: "session 校验竞态",
        suggestion: "使用 checked 比较",
      }),
      makeAnnotation("ann2", {
        line_number: 3,
        type: "security",
        severity: "warning",
        message: "token 明文写入",
      }),
      makeAnnotation("ann3", {
        line_number: 1,
        type: "style",
        severity: "info",
        status: "auto_fixed",
        message: "命名不一致",
        original_code: "fn login() {\n    validate();\n}\n",
        fixed_code: "fn login() {\n    validate_session();\n}\n",
      }),
      makeAnnotation("ann4", {
        line_number: 4,
        status: "dismissed",
        message: "已忽略问题",
      }),
    ],
  };
}

const fourFilesDiff = {
  agent_id: "a1",
  review_status: null,
  files: [
    diffFile("src/auth/oauth.rs", "modified", "fn login() {\n    validate();\n}\n", "fn login() {\n    validate_session();\n}\n"),
    diffFile("src/auth/logout.rs", "added", null, "pub fn logout() {}\n"),
    diffFile("docs/old.md", "deleted", "# old\n", null),
    diffFile("assets/logo.png", "added", null, null),
  ],
};

test.describe("Review stage", () => {
  test("renders review view with eval summary, filters, diff tree, viewer and annotations", async ({
    page,
  }, testInfo) => {
    const fx = makeReviewFixtures({
      agents: [
        makeAgent("a1", { name: "OAuth Worker", task_id: "task-1" }),
        makeAgent("a2", { name: "测试 Worker", task_id: "task-2", status: "running" }),
      ],
      evaluations: { a1: makeEvaluation("a1"), a2: null },
      annotations: annotationsFixture(),
      agentDiffs: { a1: fourFilesDiff },
    });
    const review = await openReview(page, fx);

    await expect(review.getByText("代码审查")).toBeVisible();
    await expect(review.locator("select")).toHaveValue("m1");
    await expect(review.locator("option")).toHaveText("添加 OAuth 登录 (running)");

    // Eval summary bar.
    const evalBar = review.locator('[data-component="EvalSummaryBar"]');
    await expect(evalBar).toBeVisible();
    await expect(evalBar.getByText("评估器")).toBeVisible();
    await expect(evalBar.getByText("7.5/10")).toBeVisible();
    await expect(evalBar.getByText("4 个问题")).toBeVisible();
    await expect(evalBar.getByText("1 自动修复")).toBeVisible();
    await expect(evalBar.getByText("2 待审查")).toBeVisible();

    // Filter bar.
    const filterBar = review.locator('[data-component="ReviewFilterBar"]');
    await expect(filterBar.getByRole("button", { name: /^全部 \d+$/ })).toContainText("2");
    await expect(filterBar.getByRole("button", { name: /待审查/ })).toContainText("2");
    await expect(filterBar.getByRole("button", { name: /已通过/ })).toContainText("0");
    await expect(filterBar.getByText("4 个文件变更 · 0 已通过 · 2 待审查")).toBeVisible();
    await expect(filterBar.getByRole("button", { name: "全部通过" })).toBeEnabled();

    // Agent tabs with eval score badge on the first agent.
    const tabs = review.locator('[data-component="AgentReviewTabs"]');
    const tab1 = tabs.getByRole("button", { name: /OAuth Worker/ });
    await expect(tab1).toContainText("7.5");
    await expect(tab1.getByTitle("评估分数：7.5/10")).toBeVisible();
    await expect(tabs.getByRole("button", { name: /测试 Worker/ })).toBeVisible();

    // Diff file tree with status markers, group header and computed file score.
    const tree = review.locator('[data-component="DiffFileTree"]');
    await expect(tree.getByText("变更文件（4）")).toBeVisible();
    await expect(tree.getByText("OAuth Worker")).toBeVisible();
    const fileOauth = tree.getByRole("button", { name: /src\/auth\/oauth\.rs/ });
    await expect(fileOauth).toContainText("M");
    await expect(fileOauth).toContainText("3/10");
    await expect(tree.getByRole("button", { name: /src\/auth\/logout\.rs/ })).toContainText("A");
    await expect(tree.getByRole("button", { name: /docs\/old\.md/ })).toContainText("D");

    // Diff viewer shows header + annotations panel.
    const viewer = review.locator('[data-component="DiffViewer"]');
    await expect(viewer.getByText("src/auth/oauth.rs")).toBeVisible();
    await expect(viewer.getByText("3/10")).toBeVisible();
    const ann1 = viewer.locator('[data-component="EvaluatorAnnotation"][data-annotation-id="ann1"]');
    await expect(ann1).toContainText("缺陷");
    await expect(ann1).toContainText("L2");
    await expect(ann1).toContainText("session 校验竞态");
    await expect(ann1).toContainText("使用 checked 比较");
    await expect(ann1.getByRole("button", { name: "请求修改" })).toBeVisible();
    await expect(ann1.getByRole("button", { name: "请求返工" })).toBeVisible();
    await expect(ann1.getByRole("button", { name: "忽略" })).toBeVisible();

    const ann2 = viewer.locator('[data-component="EvaluatorAnnotation"][data-annotation-id="ann2"]');
    await expect(ann2).toContainText("安全");
    await expect(ann2).toContainText("L3");

    // Auto-fixed annotation toggles original code.
    const ann3 = viewer.locator('[data-component="EvaluatorAnnotation"][data-annotation-id="ann3"]');
    await expect(ann3).toContainText("风格");
    await expect(ann3).toContainText("已自动修复");
    await ann3.getByRole("button", { name: "查看原始代码" }).click();
    await expect(ann3.locator("pre")).toContainText("validate();");
    await ann3.getByRole("button", { name: "隐藏原始代码" }).click();
    await expect(ann3.locator("pre")).toHaveCount(0);
    await expect(ann3.getByRole("button", { name: "查看原始代码" })).toBeVisible();
    // Dismissed annotations are hidden.
    await expect(viewer.getByText("已忽略问题")).toHaveCount(0);

    // Switching files updates the viewer; a binary file shows its notice.
    await tree.getByRole("button", { name: /src\/auth\/logout\.rs/ }).click();
    await expect(viewer.getByText("src/auth/logout.rs")).toBeVisible();
    await tree.getByRole("button", { name: /assets\/logo\.png/ }).click();
    await expect(viewer.getByText("二进制文件 — 无法显示差异")).toBeVisible();

    await checkLayout(page, WORKSPACE, testInfo, "review-main");
  });

  test("long diff paths stay ellipsized inside the viewer header", async ({
    page,
  }, testInfo) => {
    const longPath =
      "src/features/authentication/providers/enterprise/sso/github/very/deep/nested/directory/with/extremely/long/file/name/oauth_callback_handler.rs";
    const fx = makeReviewFixtures({
      evaluations: { a1: makeEvaluation("a1", { overall_score: 8 }) },
      annotations: {
        a1: [makeAnnotation("long1", { file_path: longPath, line_number: 1, message: "长路径问题" })],
      },
      agentDiffs: {
        a1: {
          agent_id: "a1",
          review_status: null,
          files: [diffFile(longPath, "modified", "fn a() {}\n", "fn b() {}\n")],
        },
      },
    });
    await page.setViewportSize({ width: 1000, height: 700 });
    const review = await openReview(page, fx);

    const viewer = review.locator('[data-component="DiffViewer"]');
    await expect(viewer).toBeVisible();
    await expect(viewer.getByText(longPath)).toBeVisible();
    const score = viewer.locator('[class*="score"]').first();
    await expect(score).toBeVisible();
    await expect(score).toHaveText("6/10");
    const viewerBox = await viewer.boundingBox();
    const scoreBox = await score.boundingBox();
    expect(viewerBox).not.toBeNull();
    expect(scoreBox).not.toBeNull();
    expect(scoreBox!.x + scoreBox!.width).toBeLessThanOrEqual(viewerBox!.x + viewerBox!.width + 1);
    const headerOverflow = await viewer
      .locator('[class*="fileHeader"]')
      .evaluate((el) => el.scrollWidth - el.clientWidth);
    expect(headerOverflow).toBeLessThanOrEqual(1);
    await checkLayout(page, WORKSPACE, testInfo, "review-long-path");
  });

  test("handles review actions, filters, approve all and annotation status updates", async ({
    page,
  }, testInfo) => {
    const fx = makeReviewFixtures({
      agents: [
        makeAgent("a1", { name: "OAuth Worker", task_id: "task-1" }),
        makeAgent("a2", { name: "测试 Worker", task_id: "task-2" }),
      ],
      evaluations: { a1: makeEvaluation("a1"), a2: null },
      annotations: annotationsFixture(),
      agentDiffs: { a1: fourFilesDiff },
    });
    const review = await openReview(page, fx);
    const filterBar = review.locator('[data-component="ReviewFilterBar"]');
    const tabs = review.locator('[data-component="AgentReviewTabs"]');
    const actionBar = review.locator('[data-component="ReviewActionBar"]');
    const viewer = review.locator('[data-component="DiffViewer"]');

    await expect(actionBar).toBeVisible();
    await expect(actionBar.getByText(/状态：/)).toHaveCount(0);

    // Approve the selected agent.
    await actionBar.getByRole("button", { name: "通过" }).click();
    await expect(actionBar.getByText("状态：已通过")).toBeVisible();
    await expect(tabs.getByRole("button", { name: /OAuth Worker/ })).toContainText("已通过");
    await expect(filterBar.getByRole("button", { name: /已通过/ })).toContainText("1");
    await expect(filterBar.getByRole("button", { name: /待审查/ })).toContainText("1");
    await expect(filterBar.getByText("4 个文件变更 · 1 已通过 · 1 待审查")).toBeVisible();
    let calls = await e2eCalls(page);
    expect(calls.find((c) => c.cmd === "submit_review_action")?.args.request).toMatchObject({
      agent_id: "a1",
      action: "approved",
    });

    // Filters narrow the agent tabs.
    await filterBar.getByRole("button", { name: /已通过/ }).click();
    await expect(tabs.getByRole("button", { name: /OAuth Worker/ })).toBeVisible();
    await expect(tabs.getByRole("button", { name: /测试 Worker/ })).toHaveCount(0);
    await filterBar.getByRole("button", { name: /待审查/ }).click();
    await expect(tabs.getByRole("button", { name: /OAuth Worker/ })).toHaveCount(0);
    await expect(tabs.getByRole("button", { name: /测试 Worker/ })).toBeVisible();
    await filterBar.getByRole("button", { name: /^全部 \d+$/ }).click();
    await expect(tabs.getByRole("button", { name: /OAuth Worker/ })).toBeVisible();
    await expect(tabs.getByRole("button", { name: /测试 Worker/ })).toBeVisible();

    // Request revision dialog: cancel and submit paths.
    await actionBar.getByRole("button", { name: "请求修改" }).click();
    const revDialog = review.locator('[data-component="RevisionDialog"]');
    await expect(revDialog.getByText("请求修改")).toBeVisible();
    await expect(revDialog.getByRole("button", { name: "提交" })).toBeDisabled();
    await revDialog.getByRole("button", { name: "取消" }).click();
    await expect(revDialog).toHaveCount(0);

    await actionBar.getByRole("button", { name: "请求修改" }).click();
    await revDialog.getByPlaceholder("说明需要做哪些修改…").fill("请补测试");
    await revDialog.getByRole("button", { name: "提交" }).click();
    await expect(revDialog).toHaveCount(0);
    await expect(actionBar.getByText("状态：待修改")).toBeVisible();
    await expect(tabs.getByRole("button", { name: /OAuth Worker/ })).toContainText("待修改");
    calls = await e2eCalls(page);
    const revisionCall = calls
      .filter((c) => c.cmd === "submit_review_action")
      .find((c) => (c.args.request as Row)?.action === "revision_requested");
    expect(revisionCall?.args.request).toMatchObject({
      agent_id: "a1",
      action: "revision_requested",
      comment: "请补测试",
    });

    // Reject.
    await actionBar.getByRole("button", { name: "拒绝" }).click();
    await expect(actionBar.getByText("状态：已拒绝")).toBeVisible();
    await expect(tabs.getByRole("button", { name: /OAuth Worker/ })).toContainText("已拒绝");

    // Approve all approves every non-approved agent.
    await filterBar.getByRole("button", { name: "全部通过" }).click();
    await expect(filterBar.getByRole("button", { name: "全部通过" })).toBeDisabled();
    await expect(filterBar.getByRole("button", { name: /已通过/ })).toContainText("2");
    await expect(actionBar.getByText("状态：已通过")).toBeVisible();
    calls = await e2eCalls(page);
    const approvedIds = calls
      .filter((c) => c.cmd === "submit_review_action" && (c.args.request as Row)?.action === "approved")
      .map((c) => (c.args.request as Row)?.agent_id);
    expect(approvedIds).toContain("a1");
    expect(approvedIds).toContain("a2");

    // Annotation actions: request revision then dismiss.
    const ann1 = viewer.locator('[data-component="EvaluatorAnnotation"][data-annotation-id="ann1"]');
    await ann1.getByRole("button", { name: "请求修改" }).click();
    await expect(ann1).toContainText("已请求修改");
    await expect(ann1.getByRole("button", { name: "请求修改" })).toHaveCount(0);
    calls = await e2eCalls(page);
    expect(calls.find((c) => c.cmd === "update_annotation_status")?.args.request).toMatchObject({
      annotation_id: "ann1",
      status: "revision_requested",
    });

    const ann2 = viewer.locator('[data-component="EvaluatorAnnotation"][data-annotation-id="ann2"]');
    await ann2.getByRole("button", { name: "忽略" }).click();
    await expect(viewer.getByText("token 明文写入")).toHaveCount(0);
    calls = await e2eCalls(page);
    const dismissCall = calls
      .filter((c) => c.cmd === "update_annotation_status")
      .find((c) => (c.args.request as Row)?.status === "dismissed");
    expect(dismissCall?.args.request).toMatchObject({
      annotation_id: "ann2",
      status: "dismissed",
    });

    await checkLayout(page, WORKSPACE, testInfo, "review-actions");
  });

  test("runs evaluation from the eval bar and reacts to evaluation-complete events", async ({
    page,
  }, testInfo) => {
    const fx = makeReviewFixtures({
      agents: [makeAgent("a1", { name: "OAuth Worker", task_id: "task-1" })],
      evaluations: { a1: null },
      agentDiffs: { a1: fourFilesDiff },
      responses: { trigger_evaluation: { __reject: "eval boom" } },
    });
    const review = await openReview(page, fx);
    const evalBar = review.locator('[data-component="EvalSummaryBar"]');
    const tabs = review.locator('[data-component="AgentReviewTabs"]');

    await expect(evalBar.getByText("尚未评估")).toBeVisible();

    // Trigger failure surfaces the error and restores the trigger button.
    await evalBar.getByRole("button", { name: "运行评估" }).click();
    await expect(review.getByText("Error: eval boom")).toBeVisible();
    await expect(evalBar.getByText("尚未评估")).toBeVisible();
    await expect(evalBar.getByRole("button", { name: "运行评估" })).toBeEnabled();

    // Retry with a working trigger.
    await setResponses(page, {});
    await evalBar.getByRole("button", { name: "运行评估" }).click();
    await expect(evalBar.getByText("评估中…")).toBeVisible();
    const calls = await e2eCalls(page);
    // setResponses resets the call log, so only the retry is recorded.
    expect(
      calls.filter((c) => c.cmd === "trigger_evaluation").map((c) => c.args.agentId),
    ).toEqual(["a1"]);

    // Evaluation result arrives via fixture + event refresh.
    await setFixtureKey(page, "evaluations", {
      a1: makeEvaluation("a1", {
        overall_score: 8.2,
        annotation_count: 1,
        auto_fixed_count: 0,
        needs_review_count: 1,
      }),
    });
    await emitEvent(page, "evaluation-complete", {
      agent_id: "a1",
      overall_score: 8.2,
      annotation_count: 1,
    });
    await expect(evalBar.getByText("8.2/10")).toBeVisible();
    await expect(evalBar.getByText("1 个问题")).toBeVisible();
    // auto_fixed_count 0 hides that stat; needs_review_count 1 shows it.
    await expect(evalBar.getByText(/自动修复/)).toHaveCount(0);
    await expect(evalBar.getByText("1 待审查")).toBeVisible();
    await expect(tabs.getByRole("button", { name: /OAuth Worker/ })).toContainText("8.2");

    // A later evaluation-complete for another agent only updates its badge.
    await emitEvent(page, "evaluation-complete", {
      agent_id: "a-other",
      overall_score: 6.4,
      annotation_count: 0,
    });
    await expect(evalBar.getByText("8.2/10")).toBeVisible();
    await checkLayout(page, WORKSPACE, testInfo, "review-eval");
  });

  test("annotation rework dialog prefills evidence, picks ancestor target and files defect", async ({
    page,
  }, testInfo) => {
    const fx = makeReviewFixtures({
      agents: [makeAgent("a1", { name: "OAuth Worker", task_id: "task-2" })],
      evaluations: { a1: makeEvaluation("a1") },
      annotations: annotationsFixture(),
      agentDiffs: { a1: fourFilesDiff },
      dependencies: [{ task_id: "task-2", depends_on: "task-1" }],
    });
    const review = await openReview(page, fx);
    const viewer = review.locator('[data-component="DiffViewer"]');
    const ann1 = viewer.locator('[data-component="EvaluatorAnnotation"][data-annotation-id="ann1"]');

    await ann1.getByRole("button", { name: "请求返工" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText("请求返工")).toBeVisible();
    // Selected agent is on task-2, whose ancestor task-1 is also a candidate.
    await expect(dialog).toContainText("「补充登录测试」");
    const targetSelect = dialog.locator("#rework-target");
    await expect(targetSelect).toBeVisible();
    const options = targetSelect.locator("option");
    await expect(options).toHaveCount(2);
    await expect(options.nth(0)).toHaveText("补充登录测试（当前任务）");
    await expect(options.nth(1)).toHaveText("实现 OAuth provider");
    await expect(dialog).toContainText("返工哪个任务？");

    // Evidence is prefilled from the annotation (file:line + message + suggestion).
    const evidence = dialog.locator("#rework-evidence");
    await expect(evidence).toHaveValue(
      "src/auth/oauth.rs:2\nsession 校验竞态\n\n使用 checked 比较",
    );
    const reason = dialog.locator("#rework-reason");
    const submit = dialog.getByRole("button", { name: "提交返工请求" });
    await expect(submit).toBeDisabled();

    // Minor severity shows the explanatory note.
    await dialog.getByRole("radio", { name: "轻微" }).check();
    await expect(dialog.getByText(/轻微问题只记录/)).toBeVisible();
    await dialog.getByRole("radio", { name: "阻塞" }).check();

    await targetSelect.selectOption("task-1");
    await expect(dialog).toContainText("「实现 OAuth provider」");
    await reason.fill("session 比对未使用 checked 加法");
    await expect(submit).toBeEnabled();
    await submit.click();
    await expect(dialog).toHaveCount(0);

    const calls = await e2eCalls(page);
    expect(calls.find((c) => c.cmd === "request_task_rework")?.args.payload).toMatchObject({
      taskId: "task-1",
      description: "session 比对未使用 checked 加法",
      severity: "blocking",
      evidence: "src/auth/oauth.rs:2\nsession 校验竞态\n\n使用 checked 比较",
    });

    // Success toast appears and dismisses on click.
    const toast = page.getByRole("status");
    await expect(toast).toContainText("已提交返工请求");
    await toast.click();
    await expect(toast).toHaveCount(0);

    // Cancel button closes the dialog without submitting.
    await ann1.getByRole("button", { name: "请求返工" }).click();
    await expect(page.getByRole("dialog")).toBeVisible();
    await page.getByRole("dialog").getByRole("button", { name: "取消" }).click();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await checkLayout(page, WORKSPACE, testInfo, "review-rework");
  });

  test("shows empty, no-changes, diff error and failed-mission states", async ({ page }, testInfo) => {
    // 1) No agents.
    const fxEmpty = makeReviewFixtures({ agents: [] });
    let review = await openReview(page, fxEmpty);
    const filterEmpty = review.locator('[data-component="ReviewFilterBar"]');
    await expect(filterEmpty.getByText("0 个文件变更 · 0 已通过 · 0 待审查")).toBeVisible();
    await expect(filterEmpty.getByRole("button", { name: "全部通过" })).toBeDisabled();
    await expect(review.getByText("此任务暂无 Agent")).toBeVisible();
    await expect(review.locator('[data-component="AgentReviewTabs"]')).toHaveCount(0);
    await expect(review.locator('[data-component="ReviewActionBar"]')).toHaveCount(0);
    await expect(review.locator('[data-component="DiffViewer"]')).toHaveCount(0);
    await checkLayout(page, WORKSPACE, testInfo, "review-empty");

    // 2) Completed mission with no diff changes and an existing approval status.
    const fxNoChanges = makeReviewFixtures({
      status: "completed",
      agents: [makeAgent("a1", { name: "OAuth Worker", task_id: "task-1" })],
      evaluations: { a1: makeEvaluation("a1", { overall_score: 9 }) },
      agentDiffs: { a1: { agent_id: "a1", files: [], review_status: "approved" } },
    });
    const page2 = await page.context().newPage();
    try {
      review = await openReview(page2, fxNoChanges);
      await expect(review.locator("option")).toHaveText("添加 OAuth 登录 (completed)");
      const tree = review.locator('[data-component="DiffFileTree"]');
      await expect(tree.getByText("变更文件（0）")).toBeVisible();
      await expect(tree.getByText("无变更")).toBeVisible();
      await expect(review.getByText("选择一个文件查看差异")).toBeVisible();
      const actionBar = review.locator('[data-component="ReviewActionBar"]');
      await expect(actionBar.getByText("状态：已通过")).toBeVisible();
      await expect(actionBar.getByRole("button", { name: "通过" })).toBeDisabled();
      await expect(actionBar.getByRole("button", { name: "拒绝" })).toBeDisabled();
      await expect(actionBar.getByRole("button", { name: "请求修改" })).toBeDisabled();
      await expect(
        review.locator('[data-component="AgentReviewTabs"]').getByRole("button", { name: /OAuth Worker/ }),
      ).toContainText("9");
      await checkLayout(page2, WORKSPACE, testInfo, "review-no-changes");
    } finally {
      await page2.close();
    }

    // 3) Failed mission + diff load error; switching agent recovers.
    const fxFailed = makeReviewFixtures({
      status: "failed",
      agents: [
        makeAgent("a1", { name: "OAuth Worker", task_id: "task-1", status: "failed" }),
        makeAgent("a2", { name: "测试 Worker", task_id: "task-2", status: "completed" }),
      ],
      evaluations: { a1: null, a2: null },
      responses: { get_agent_diff: { __reject: "diff boom" } },
    });
    const page3 = await page.context().newPage();
    try {
      review = await openReview(page3, fxFailed);
      await expect(review.locator("option")).toHaveText("添加 OAuth 登录 (failed)");
      await expect(review.getByText("Error: diff boom")).toBeVisible();
      const tree = review.locator('[data-component="DiffFileTree"]');
      await expect(tree.getByText("无变更")).toBeVisible();
      await expect(review.getByText("选择一个文件查看差异")).toBeVisible();
      await expect(
        review.locator('[data-component="ReviewActionBar"]').getByRole("button", { name: "通过" }),
      ).toBeDisabled();

      // Clear the rejected response and switch agents: diff loads fine.
      await setResponses(page3, {});
      await review
        .locator('[data-component="AgentReviewTabs"]')
        .getByRole("button", { name: /测试 Worker/ })
        .click();
      await expect(review.locator('[data-component="DiffViewer"]').getByText("src/auth/oauth.rs")).toBeVisible();
      await expect(review.locator('[data-component="DiffFileTree"]').getByRole("button", { name: /src\/auth\/oauth\.rs/ })).toBeVisible();
      await expect(
        review.locator('[data-component="ReviewActionBar"]').getByRole("button", { name: "通过" }),
      ).toBeEnabled();
      await checkLayout(page3, WORKSPACE, testInfo, "review-failed-recovered");
    } finally {
      await page3.close();
    }
  });
});
