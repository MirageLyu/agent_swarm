import { expect, test, type Page } from "@playwright/test";
import { installTauriMock, makeFixtures, type TauriMockFixtures } from "./support/mock-tauri";
import { e2eCalls } from "./support/harness";
import { checkLayout } from "./support/layout";
import { WORKSPACE, openMission, setFixtureKey, setMissionStatus, setResponses } from "./support/mission";

/**
 * Report stage：FM-12 Mission Report 视图。
 * 覆盖：TOC/scrollspy、节折叠、各节渲染（执行摘要/决策投票/Evaluator/任务矩阵/成本/交付/
 * 限制/Learning）、合同对照 overlay、导出 Markdown（成功/取消/失败）、重新生成、
 * 无报告生成流程、加载/错误/重试、全空报告的占位分支、关闭回到交付阶段。
 */

const NOW = "2026-12-30T10:00:00Z";
type Row = Record<string, unknown>;

function makeReportView(overrides: Row = {}): Row {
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

function makeReportData(): Row {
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

function makeEmptyReportView(): Row {
  const data = makeReportData();
  data.summary = {
    executive: "",
    metrics: {
      tasks_total: 0,
      tasks_completed: 0,
      tasks_failed: 0,
      duration_seconds: 30,
      total_cost_usd: 0,
      avg_quality_score: null,
      auto_fixes: 0,
      review_reduction_rate: null,
      fallback_switches_total: 0,
    },
  };
  data.mission = {
    ...(data.mission as Row),
    status: "failed",
    main_branch: null,
  };
  data.decisions = [];
  data.evaluator_review = { rounds: [], total_issues: 0, auto_fixed: 0 };
  data.task_matrix = [];
  data.cost_breakdown = {
    total_usd: 0,
    total_input_tokens: 0,
    total_output_tokens: 0,
    by_model: [],
    by_task: [],
    by_agent: [],
    budget_usd: null,
    budget_used_ratio: null,
  };
  data.limitations = [];
  data.contract = null;
  data.delivery = null;
  data.learning_flywheel = { insight: "暂无洞察", past_decision_patterns: [] };
  return {
    report_id: "rep-2",
    mission_id: "m1",
    generated_at: NOW,
    schema_version: 1,
    votes: [],
    report: data,
  };
}

async function openReportStage(page: Page, fx: TauriMockFixtures) {
  await installTauriMock(page, fx);
  await openMission(page);
  await page
    .getByRole("navigation", { name: "Mission 阶段" })
    .getByRole("button", { name: /报告/ })
    .click();
  const report = page.locator('[data-component="ReportView"]');
  await expect(report).toBeVisible();
  return report;
}

function reportFixtures(view: Row | null = makeReportView()): TauriMockFixtures {
  const fx = makeFixtures();
  setMissionStatus(fx, "completed");
  fx.reports = view ? { m1: view } : {};
  return fx;
}

test.describe("Report stage", () => {
  test("renders every section, TOC, collapse, export and closes back to delivery", async ({
    page,
  }, testInfo) => {
    const fx = reportFixtures();
    const report = await openReportStage(page, fx);

    // Header: title, subtitle, actions.
    await expect(report.getByText("添加 OAuth 登录", { exact: true })).toBeVisible();
    await expect(report.getByText(`completed · 生成于 ${NOW}`)).toBeVisible();
    await expect(report.getByRole("button", { name: "对比合同" })).toBeVisible();
    await expect(report.getByRole("button", { name: "导出 Markdown" })).toBeVisible();
    await expect(report.getByRole("button", { name: "重新生成" })).toBeVisible();
    await expect(report.getByRole("button", { name: "关闭", exact: true })).toBeVisible();

    // TOC with section badges.
    const toc = report.locator("aside button");
    await expect(toc).toHaveCount(8);
    await expect(toc.filter({ hasText: "架构决策" })).toContainText("2");
    await expect(toc.filter({ hasText: "Evaluator 审查" })).toContainText("2");
    await expect(toc.filter({ hasText: "任务矩阵" })).toContainText("3");
    await expect(toc.filter({ hasText: "Delivery" })).toContainText("2");
    await expect(toc.filter({ hasText: "已知限制" })).toContainText("2");
    await expect(toc.filter({ hasText: "执行摘要" })).toBeVisible();

    // Executive summary.
    const exec = page.locator("#section-exec-summary");
    await expect(exec.getByText("completed", { exact: true })).toBeVisible();
    await expect(exec.getByText("于 main")).toBeVisible();
    await expect(exec.getByText("1m 30s")).toBeVisible();
    await expect(exec.getByText("$1.2500")).toBeVisible();
    await expect(exec.getByText("8.25")).toBeVisible();
    await expect(exec.getByText("2/2")).toBeVisible();
    await expect(exec.getByText("65%")).toBeVisible();
    await expect(exec.getByText("整体完成度很高。")).toBeVisible();

    // Decisions.
    const decisions = page.locator("#section-decisions");
    const card1 = decisions.locator("article").filter({ hasText: "使用 Sqlite 存会话" });
    const card2 = decisions.locator("article").filter({ hasText: "使用 ACP 内核" });
    await expect(card1).toContainText("d-1");
    await expect(card1).toContainText("理由");
    await expect(card1).toContainText("零运维");
    await expect(card1).toContainText("权衡");
    await expect(card1).toContainText("并发受限");
    await expect(card1).toContainText("风险");
    await expect(card1).toContainText("迁移风险");
    await expect(card2).toContainText("d-2");
    await expect(card2).toContainText("统一协议");
    await expect(card2.getByText("权衡", { exact: true })).toHaveCount(0);
    await expect(card2.getByText("风险", { exact: true })).toHaveCount(0);
    // Initial vote from the fixture marks agree as active.
    await expect(card1.getByRole("button", { name: "同意", exact: true })).toHaveClass(/voteActive/);
    await expect(card1.getByRole("button", { name: "不同意", exact: true })).not.toHaveClass(/voteActive/);

    // Evaluator review.
    const evaluator = page.locator("#section-evaluator");
    await expect(evaluator.getByText("审查轮数").locator("..")).toContainText("2");
    await expect(evaluator.getByText("总问题数").locator("..")).toContainText("5");
    await expect(evaluator.getByText("自动修复", { exact: true }).locator("..")).toContainText("2");
    await expect(evaluator.getByText("8.5", { exact: true })).toBeVisible();
    await expect(evaluator.getByText("实现 OAuth provider · Worker a1")).toBeVisible();
    await expect(evaluator.getByText("5 个问题")).toBeVisible();
    await expect(evaluator.getByText("2 个已自动修复")).toBeVisible();
    await expect(evaluator.getByText("整体不错")).toBeVisible();
    await expect(evaluator.getByText("补充登录测试 · Worker a2")).toBeVisible();
    await expect(evaluator.getByText("0 个问题")).toBeVisible();
    await expect(evaluator.getByText("2026-12-30T10:01:00Z")).toBeVisible();

    // Task matrix sorted by score ascending with null last.
    const matrix = page.locator("#section-task-matrix");
    await expect(matrix.locator("thead th")).toHaveText([
      "任务",
      "Agent",
      "评分",
      "成本",
      "耗时",
      "状态",
    ]);
    const rows = matrix.locator("tbody tr");
    await expect(rows).toHaveCount(3);
    await expect(rows.nth(0)).toContainText("补充登录测试");
    await expect(rows.nth(0)).toContainText("Worker a2");
    await expect(rows.nth(0)).toContainText("4.5");
    await expect(rows.nth(0)).toContainText("$0.5000");
    await expect(rows.nth(0)).toContainText("30s");
    await expect(rows.nth(0)).toContainText("failed");
    await expect(rows.nth(1)).toContainText("实现 OAuth provider");
    await expect(rows.nth(1)).toContainText("Worker a1");
    await expect(rows.nth(1)).toContainText("8.0");
    await expect(rows.nth(1)).toContainText("$0.7500");
    await expect(rows.nth(1)).toContainText("1m 30s");
    await expect(rows.nth(1)).toContainText("completed");
    await expect(rows.nth(2)).toContainText("更新文档");
    await expect(rows.nth(2)).toContainText("running");
    await expect(rows.nth(2).locator("td").filter({ hasText: "—" })).toHaveCount(3);

    // Cost breakdown.
    const cost = page.locator("#section-cost");
    await expect(cost.getByText("总计")).toBeVisible();
    await expect(cost.getByText("$1.2500")).toHaveCount(3);
    await expect(cost.getByText("1,000 输入").first()).toBeVisible();
    await expect(cost.getByText("500 输出").first()).toBeVisible();
    await expect(cost.getByText("预算", { exact: true })).toBeVisible();
    await expect(cost.getByText("$1.25 / $5.00 (25%)")).toBeVisible();
    await expect(cost.getByText("按模型")).toBeVisible();
    await expect(cost.getByText("default", { exact: true })).toBeVisible();
    await expect(cost.getByText("按任务")).toBeVisible();
    await expect(cost.getByText("实现 OAuth provider", { exact: true })).toBeVisible();

    // Delivery section.
    const delivery = page.locator("#section-delivery");
    await expect(delivery.getByText("交付摘要文字")).toBeVisible();
    await expect(delivery.getByText("Primary Deliverable")).toBeVisible();
    await expect(delivery).toContainText("OAuth provider (artifact, confidence: high)");
    await expect(delivery.getByText("支持登录")).toBeVisible();
    await expect(delivery.getByText("src/auth/oauth.rs")).toBeVisible();
    await expect(delivery.getByText("Supporting Deliverables")).toBeVisible();
    await expect(delivery).toContainText("发布说明 (manifest, confidence: medium)");
    await expect(delivery.getByText("How to use")).toBeVisible();
    await expect(delivery).toContainText("启动应用");
    await expect(delivery).toContainText("运行 pnpm tauri dev");
    await expect(delivery.getByText("Validation")).toBeVisible();
    await expect(delivery).toContainText("all tests passed");
    await expect(delivery.getByText("cargo test")).toBeVisible();
    await expect(delivery.getByText("Caveats")).toBeVisible();
    await expect(delivery.getByText("已知限制：仅支持 GitHub")).toBeVisible();

    // Limitations.
    const limitations = page.locator("#section-limitations");
    await expect(limitations.getByText("未做速率限制")).toBeVisible();
    await expect(limitations.getByText("仅支持 GitHub OAuth")).toBeVisible();

    // Learning flywheel.
    const learning = page.locator("#section-learning");
    await expect(learning.getByText("可以复用登录模板")).toBeVisible();
    await expect(learning.getByText("历史决策模式")).toBeVisible();
    await expect(learning.getByText("偏好零运维方案")).toBeVisible();

    await checkLayout(page, WORKSPACE, testInfo, "report-full");

    // TOC click scrolls the target section into view.
    await toc.filter({ hasText: "成本明细" }).click();
    await expect(page.locator("#section-cost")).toBeInViewport();

    // Collapse and re-expand the executive summary.
    const execBody = page.locator("#section-exec-summary [class*='sectionBody']");
    await page.locator("#section-exec-summary > button").click();
    await expect(execBody).toHaveCSS("max-height", "0px");
    await page.locator("#section-exec-summary > button").click();
    await expect(execBody).not.toHaveCSS("max-height", "0px");

    // Export markdown (dialog returns /tmp/export.yaml).
    await report.getByRole("button", { name: "导出 Markdown" }).click();
    await expect
      .poll(async () => {
        const cs = await e2eCalls(page);
        return cs.some((c) => c.cmd === "export_report_markdown");
      })
      .toBe(true);
    let calls = await e2eCalls(page);
    const exportCall = calls.find((c) => c.cmd === "export_report_markdown")!;
    expect(exportCall.args.request).toMatchObject({
      mission_id: "m1",
      output_path: "/tmp/export.yaml",
    });
    const saveCall = calls.find((c) => c.cmd === "plugin:dialog|save")!;
    expect((saveCall.args as Row).options).toMatchObject({
      defaultPath: "mission-report-oauth.md",
    });
    await expect(report.getByText("已写入 /tmp/report.md (100 B)")).toBeVisible();
    await report.locator("[class*='exportBanner'] button").click();
    await expect(report.getByText("已写入 /tmp/report.md (100 B)")).toHaveCount(0);

    // Cancel export dialog → no export command.
    await setResponses(page, { "plugin:dialog|save": null });
    await report.getByRole("button", { name: "导出 Markdown" }).click();
    await page.waitForTimeout(150);
    calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "export_report_markdown")).toBe(false);

    // Export failure surfaces an error banner that can be dismissed.
    await setResponses(page, { export_report_markdown: { __reject: "disk full" } });
    await report.getByRole("button", { name: "导出 Markdown" }).click();
    await expect(report.getByText("导出失败：disk full")).toBeVisible();
    await report.locator("[class*='exportBanner'] button").click();
    await expect(report.getByText("导出失败：disk full")).toHaveCount(0);

    // Regenerate calls generate_mission_report and refreshes the view.
    await setResponses(page, {});
    const before = (await e2eCalls(page)).filter((c) => c.cmd === "get_mission_report").length;
    await report.getByRole("button", { name: "重新生成" }).click();
    await expect
      .poll(async () => {
        const cs = await e2eCalls(page);
        return cs.filter((c) => c.cmd === "get_mission_report").length;
      })
      .toBeGreaterThan(before);
    calls = await e2eCalls(page);
    expect(calls.find((c) => c.cmd === "generate_mission_report")?.args).toMatchObject({
      missionId: "m1",
    });

    // Close returns to the delivery stage for the same mission.
    await report.getByRole("button", { name: "关闭", exact: true }).click();
    await expect(page.locator('[data-testid="delivery-workspace"]')).toBeVisible();
    await expect(
      page.getByRole("navigation", { name: "Mission 阶段" }).getByRole("button", { name: /交付/ }),
    ).toHaveAttribute("aria-current", "step");
  });

  test("decision voting posts votes and surfaces backend errors", async ({ page }) => {
    const fx = reportFixtures();
    fx.responses = {};
    await openReportStage(page, fx);
    const card1 = page.locator("#section-decisions article").filter({ hasText: "使用 Sqlite 存会话" });
    const card2 = page.locator("#section-decisions article").filter({ hasText: "使用 ACP 内核" });

    // Flip the first decision to disagree.
    await card1.getByRole("button", { name: "不同意", exact: true }).click();
    await expect
      .poll(async () => {
        const cs = await e2eCalls(page);
        return cs.some((c) => c.cmd === "vote_decision");
      })
      .toBe(true);
    let calls = await e2eCalls(page);
    expect(calls.find((c) => c.cmd === "vote_decision")!.args.request).toMatchObject({
      report_id: "rep-1",
      decision_id: "d-1",
      vote: "disagree",
    });
    await expect(card1.getByRole("button", { name: "不同意", exact: true })).toHaveClass(/voteActive/);
    await expect(card1.getByRole("button", { name: "同意", exact: true })).not.toHaveClass(/voteActive/);

    // Vote agree on the second decision.
    await card2.getByRole("button", { name: "同意", exact: true }).click();
    await expect(card2.getByRole("button", { name: "同意", exact: true })).toHaveClass(/voteActive/);
    calls = await e2eCalls(page);
    expect(
      calls.filter((c) => c.cmd === "vote_decision").map((c) => (c.args.request as Row).decision_id),
    ).toEqual(["d-1", "d-2"]);

    // Backend failure keeps the previous vote and shows the card-level error.
    await setResponses(page, { vote_decision: { __reject: "vote store down" } });
    await card2.getByRole("button", { name: "不同意", exact: true }).click();
    await expect(card2.getByText("vote store down")).toBeVisible();
    await expect(card2.getByRole("button", { name: "不同意", exact: true })).not.toHaveClass(/voteActive/);
    await expect(card2.getByRole("button", { name: "同意", exact: true })).toHaveClass(/voteActive/);
  });

  test("contract compare overlay toggles via header button and closes via its own button", async ({
    page,
  }, testInfo) => {
    const fx = reportFixtures();
    await openReportStage(page, fx);
    const report = page.locator('[data-component="ReportView"]');

    // Initially hidden.
    await expect(report.getByRole("heading", { name: "合同", exact: true })).toHaveCount(0);

    await report.getByRole("button", { name: "对比合同" }).click();
    await expect(report.getByRole("heading", { name: "合同", exact: true })).toBeVisible();
    await expect(report.getByText("signed", { exact: true })).toBeVisible();
    await expect(report.getByText("预算 $5.00")).toBeVisible();
    await expect(report.getByText("质量 ≥0.8")).toBeVisible();
    await expect(report.getByText("时长 ≤2小时")).toBeVisible();
    await expect(report.getByText("范围", { exact: true })).toBeVisible();
    await expect(report.getByText("约束", { exact: true })).toBeVisible();
    await expect(report.getByText("排除", { exact: true })).toBeVisible();
    await expect(report.getByText("假设", { exact: true })).toBeVisible();
    await expect(report.locator("li").filter({ hasText: "实现 OAuth 登录" })).toContainText("✓");
    await expect(report.locator("li").filter({ hasText: "不引入新依赖" })).toContainText("✗");
    await expect(report.locator("li").filter({ hasText: "不做 SSO" })).toContainText("✓");
    await expect(report.locator("li").filter({ hasText: "本地可跑测试" })).toContainText("✗");
    await expect(report.getByRole("button", { name: "隐藏对比" })).toBeVisible();
    await checkLayout(page, WORKSPACE, testInfo, "report-contract-overlay");

    // Close via overlay's own × button.
    await report.getByTitle("关闭合同面板").click();
    await expect(report.getByRole("heading", { name: "合同", exact: true })).toHaveCount(0);
    await expect(report.getByRole("button", { name: "对比合同" })).toBeVisible();

    // Toggle open again and hide via the header button.
    await report.getByRole("button", { name: "对比合同" }).click();
    await expect(report.getByRole("heading", { name: "合同", exact: true })).toBeVisible();
    await report.getByRole("button", { name: "隐藏对比" }).click();
    await expect(report.getByRole("heading", { name: "合同", exact: true })).toHaveCount(0);
    await expect(report.getByRole("button", { name: "对比合同" })).toBeVisible();
  });

  test("no report shows the generate prompt and generate loads the fresh report", async ({
    page,
  }, testInfo) => {
    const fx = reportFixtures(null);
    const report = await openReportStage(page, fx);

    await expect(report.getByText("暂无报告", { exact: true })).toBeVisible();
    await expect(report.getByText("点击「生成报告」来汇总此任务。")).toBeVisible();
    await expect(report.getByRole("button", { name: "对比合同" })).toHaveCount(0);
    await checkLayout(page, WORKSPACE, testInfo, "report-empty-prompt");

    // Once generated, the backend now has a report.
    await setFixtureKey(page, "reports", { m1: makeReportView() });
    await page.evaluate(() => {
      (window as unknown as { __TAURI_E2E__: { resetCalls: () => void } }).__TAURI_E2E__.resetCalls();
    });
    await report.getByRole("button", { name: "生成报告" }).click();
    await expect(report.getByText("执行摘要", { exact: true }).first()).toBeVisible();
    await expect(report.getByText("整体完成度很高。")).toBeVisible();
    const calls = await e2eCalls(page);
    const genIdx = calls.findIndex((c) => c.cmd === "generate_mission_report");
    expect(genIdx).toBeGreaterThanOrEqual(0);
    expect(calls[genIdx]!.args).toMatchObject({ missionId: "m1" });
    expect(calls.slice(genIdx + 1).some((c) => c.cmd === "get_mission_report")).toBe(true);
  });

  test("slow report load shows the loading header before rendering", async ({
    page,
  }, testInfo) => {
    const fx = reportFixtures();
    fx.responses = { get_mission_report: { __delayMs: 400, value: makeReportView() } };
    await installTauriMock(page, fx);
    await openMission(page);
    await page
      .getByRole("navigation", { name: "Mission 阶段" })
      .getByRole("button", { name: /报告/ })
      .click();
    const report = page.locator('[data-component="ReportView"]');
    await expect(report.getByText("加载中…", { exact: true })).toBeVisible();
    await expect(report.getByText("m1", { exact: true })).toBeVisible();
    await expect(report.getByText("整体完成度很高。")).toBeVisible();
    await expect(report.getByText("加载中…", { exact: true })).toHaveCount(0);
    await checkLayout(page, WORKSPACE, testInfo, "report-loaded");
  });

  test("load failure shows the error panel and retry reloads the report", async ({
    page,
  }, testInfo) => {
    const fx = reportFixtures();
    fx.responses = { get_mission_report: { __reject: "report backend down" } };
    const report = await openReportStage(page, fx);

    await expect(report.getByText("加载报告失败：", { exact: true })).toBeVisible();
    await expect(report.getByText("report backend down")).toBeVisible();
    const retry = report.getByRole("button", { name: "重试" });
    await expect(retry).toBeVisible();
    await checkLayout(page, WORKSPACE, testInfo, "report-load-error");

    await setResponses(page, {});
    await setFixtureKey(page, "reports", { m1: makeReportView() });
    await retry.click();
    await expect(report.getByText("整体完成度很高。")).toBeVisible();
  });

  test("empty report renders placeholders, hides badges and omits contract compare", async ({
    page,
  }, testInfo) => {
    const fx = reportFixtures(makeEmptyReportView());
    const report = await openReportStage(page, fx);

    // Header: no compare button; failed status badge; no branch suffix.
    await expect(report.getByRole("button", { name: "对比合同" })).toHaveCount(0);
    const exec = page.locator("#section-exec-summary");
    await expect(exec.getByText("failed", { exact: true })).toBeVisible();
    await expect(exec.getByText("于", { exact: false })).toHaveCount(0);
    await expect(exec.getByText("30s")).toBeVisible();
    await expect(exec.getByText("$0.0000")).toBeVisible();
    await expect(exec.getByText("—")).toHaveCount(2);
    await expect(exec.getByText("0/0")).toBeVisible();

    // Empty decisions / evaluator / task matrix placeholders ("无").
    await expect(page.locator("#section-decisions").getByText("无", { exact: true })).toBeVisible();
    await expect(page.locator("#section-evaluator").getByText("无", { exact: true })).toBeVisible();
    await expect(page.locator("#section-task-matrix").getByText("无", { exact: true })).toBeVisible();
    // No badges on empty sections.
    const toc = report.locator("aside button");
    await expect(toc.filter({ hasText: "架构决策" })).not.toContainText(/\d/);
    await expect(toc.filter({ hasText: "任务矩阵" })).not.toContainText(/\d/);

    // Cost breakdown placeholders and no budget block.
    const cost = page.locator("#section-cost");
    await expect(cost.getByText("暂无成本记录。")).toBeVisible();
    await expect(cost.getByText("暂无任务记录。")).toBeVisible();
    await expect(cost.getByText("预算", { exact: true })).toHaveCount(0);

    // Delivery placeholder.
    await expect(page.locator("#section-delivery")).toContainText(
      "No delivery snapshot is attached to this report.",
    );

    // Limitations placeholder.
    await expect(page.locator("#section-limitations").getByText("未检测到限制。")).toBeVisible();

    // Learning flywheel: insight shown, patterns title hidden when empty.
    const learning = page.locator("#section-learning");
    await expect(learning.getByText("暂无洞察")).toBeVisible();
    await expect(learning.getByText("历史决策模式")).toHaveCount(0);

    await checkLayout(page, WORKSPACE, testInfo, "report-empty");
  });
});
