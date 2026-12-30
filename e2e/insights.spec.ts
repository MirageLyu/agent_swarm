import { expect, test, type Page } from "@playwright/test";
import { installTauriMock, makeFixtures, type TauriMockFixtures } from "./support/mock-tauri";
import { e2eCalls } from "./support/harness";
import { checkLayout } from "./support/layout";
import { setResponses } from "./support/mission";

/**
 * Insights view（FM-13 Lite）：成本走势 + 异常两个面板。
 * 覆盖：加载/空态/错误/数据态、指标聚合、SVG sparkline、模型拆分表、
 * 异常严重级别计数与跳转到 Report、刷新按钮（含加载中禁用）。
 */

const INSIGHTS = '[data-component="InsightsView"]';

const TREND = [
  {
    mission_id: "m1",
    mission_title: "添加 OAuth 登录",
    status: "completed",
    created_at: "2026-12-01T10:00:00Z",
    total_cost: 1.25,
    total_input_tokens: 1000,
    total_output_tokens: 500,
    model_breakdown: [
      { model: "deepseek-v4", cost: 0.75, tokens: 1000 },
      { model: "claude-sonnet", cost: 0.5, tokens: 500 },
    ],
  },
  {
    mission_id: "m2",
    mission_title: "重构 DAG 布局",
    status: "completed",
    created_at: "2026-12-02T10:00:00Z",
    total_cost: 2.75,
    total_input_tokens: 2000,
    total_output_tokens: 1000,
    model_breakdown: [{ model: "claude-sonnet", cost: 2.75, tokens: 3000 }],
  },
];

const ANOMALIES = [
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
  {
    kind: "long_running",
    severity: "warn",
    mission_id: "m2",
    mission_title: "重构 DAG 布局",
    agent_id: "a2",
    task_title: null,
    message: "Agent 已运行 45 分钟",
    occurred_at: "2026-12-04T11:22:33Z",
  },
  {
    kind: "failed_agent",
    severity: "info",
    mission_id: "m1",
    mission_title: "添加 OAuth 登录",
    agent_id: null,
    task_title: null,
    message: "Agent 以非零退出码结束",
    occurred_at: "2026-12-05T12:00:00Z",
  },
];

function makeInsightsFixtures(responses: Record<string, unknown> = {}): TauriMockFixtures {
  return { ...makeFixtures(), responses };
}

async function openInsights(page: Page) {
  await page.goto("/");
  const sidebar = page.locator('[data-component="Sidebar"]');
  await sidebar.getByRole("button", { name: "洞察" }).click();
  await expect(page.locator(INSIGHTS)).toBeVisible();
}

test.describe("Insights view", () => {
  test("shows empty state and requests trend + anomalies on mount", async ({ page }, testInfo) => {
    await installTauriMock(page, makeInsightsFixtures());
    await openInsights(page);

    const root = page.locator(INSIGHTS);
    await expect(root.getByRole("heading", { name: "洞察", exact: true })).toBeVisible();
    await expect(root.getByText("成本走势与运行异常的轻量仪表盘。按需从本地 SQLite 刷新。")).toBeVisible();
    await expect(root.getByRole("button", { name: "刷新" })).toBeEnabled();

    const panels = root.locator("section");
    await expect(panels.nth(0).getByRole("heading", { name: "成本走势" })).toBeVisible();
    await expect(panels.nth(0).getByText("暂无成本数据。运行一个任务以开始追踪。")).toBeVisible();
    await expect(panels.nth(1).getByText("一切正常")).toBeVisible();
    await expect(panels.nth(1).getByText("未检测到成本尖峰、长时间运行的 Agent 或近期失败。")).toBeVisible();
    await expect(root.locator("svg")).toHaveCount(0);

    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "get_cost_trend" && c.args.limit === 50)).toBe(true);
    expect(calls.some((c) => c.cmd === "get_anomalies" && c.args.missionId === null)).toBe(true);

    await checkLayout(page, INSIGHTS, testInfo, "insights-empty");
  });

  test("shows loading placeholders and disables refresh until both requests resolve", async ({
    page,
  }, testInfo) => {
    const fx = makeInsightsFixtures({
      get_cost_trend: { __delayMs: 400, value: TREND },
      get_anomalies: { __delayMs: 400, value: ANOMALIES },
    });
    await installTauriMock(page, fx);
    await page.goto("/");
    await page.locator('[data-component="Sidebar"]').getByRole("button", { name: "洞察" }).click();
    const root = page.locator(INSIGHTS);
    await expect(root).toBeVisible();

    // While pending: refresh button shows loading label and is disabled; both panels show loading.
    const refresh = root.getByRole("button", { name: "加载中…" });
    await expect(refresh).toBeDisabled();
    await expect(root.locator("section").nth(0).getByText("加载中…", { exact: true })).toBeVisible();
    await expect(root.locator("section").nth(1).getByText("加载中…", { exact: true })).toBeVisible();

    // Once resolved, data renders and the button returns to its idle label.
    await expect(root.getByRole("button", { name: "刷新" })).toBeEnabled();
    await expect(root.locator("section").nth(0).getByText("$4.0000")).toBeVisible();
    await expect(root.locator("section").nth(1).getByText("任务成本 $3.20 超出阈值")).toBeVisible();

    await checkLayout(page, INSIGHTS, testInfo, "insights-loaded");
  });

  test("renders aggregated cost metrics, sparkline and model table sorted by cost", async ({
    page,
  }, testInfo) => {
    await installTauriMock(
      page,
      makeInsightsFixtures({ get_cost_trend: TREND, get_anomalies: [] }),
    );
    await openInsights(page);

    const cost = page.locator(INSIGHTS).locator("section").nth(0);
    // Metrics: 2 missions, $4.0000 total, 4500 tokens -> 4.5k.
    await expect(cost.getByText("2", { exact: true })).toBeVisible();
    await expect(cost.getByText("$4.0000", { exact: true })).toBeVisible();
    await expect(cost.getByText("4.5k", { exact: true })).toBeVisible();

    // Sparkline SVG.
    const svg = cost.locator('svg[role="img"]');
    await expect(svg).toHaveAttribute("aria-label", "Cost per mission sparkline");
    await expect(svg.locator("path")).toHaveCount(1);
    await expect(svg.locator("circle")).toHaveCount(2);
    await expect(svg.locator("title").nth(0)).toHaveText("添加 OAuth 登录 — $1.2500 (2026-12-01)");
    await expect(svg.locator("title").nth(1)).toHaveText("重构 DAG 布局 — $2.7500 (2026-12-02)");

    // Model breakdown: claude-sonnet (3.25) before deepseek-v4 (0.75).
    const table = cost.locator("table");
    await expect(table.locator("thead th")).toHaveText(["模型", "成本", "Tokens", "占比"]);
    const rows = table.locator("tbody tr");
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(0).locator("td")).toHaveText(["claude-sonnet", "$3.2500", "3.5k", "81.3%"]);
    await expect(rows.nth(1).locator("td")).toHaveText(["deepseek-v4", "$0.7500", "1.0k", "18.8%"]);

    // No anomalies -> all clear.
    const anomalies = page.locator(INSIGHTS).locator("section").nth(1);
    await expect(anomalies.getByText("一切正常")).toBeVisible();

    await checkLayout(page, INSIGHTS, testInfo, "insights-cost");
  });

  test("renders anomalies with severity counts, formatted time and report navigation", async ({
    page,
  }, testInfo) => {
    const fx = makeInsightsFixtures({
      get_cost_trend: TREND,
      get_anomalies: ANOMALIES,
    });
    // Report title for the mission we navigate to.
    fx.reports = {};
    await installTauriMock(page, fx);
    await openInsights(page);

    const anomalies = page.locator(INSIGHTS).locator("section").nth(1);
    await expect(anomalies.getByText("1 严重")).toBeVisible();
    await expect(anomalies.getByText("1 警告")).toBeVisible();
    await expect(anomalies.getByText("1 提示")).toBeVisible();
    await expect(anomalies.getByText("一切正常")).toHaveCount(0);

    const items = anomalies.locator("li");
    await expect(items).toHaveCount(3);

    // Item 0: critical cost spike with task title and truncated time (ms stripped).
    await expect(items.nth(0).getByText("成本尖峰")).toBeVisible();
    await expect(items.nth(0).getByText("严重", { exact: true })).toBeVisible();
    await expect(items.nth(0).getByText("2026-12-03 09:05:07")).toBeVisible();
    await expect(items.nth(0).getByText("任务成本 $3.20 超出阈值")).toBeVisible();
    await expect(items.nth(0).getByRole("button", { name: "添加 OAuth 登录" })).toHaveAttribute(
      "title",
      "任务报告",
    );
    await expect(items.nth(0).getByText("· 实现 OAuth provider")).toBeVisible();

    // Item 1: warn long running, no task title suffix.
    await expect(items.nth(1).getByText("长时间运行")).toBeVisible();
    await expect(items.nth(1).getByText("警告", { exact: true })).toBeVisible();
    await expect(items.nth(1).getByText("Agent 已运行 45 分钟")).toBeVisible();

    // Item 2: info failed agent.
    await expect(items.nth(2).getByText("Agent 失败")).toBeVisible();
    await expect(items.nth(2).getByText("提示", { exact: true })).toBeVisible();

    await checkLayout(page, INSIGHTS, testInfo, "insights-anomalies");

    // Clicking the mission link opens the MissionWorkspace report stage for that mission.
    await items.nth(0).getByRole("button", { name: "添加 OAuth 登录" }).click();
    await expect(page.locator('[data-component="MissionWorkspace"]')).toBeVisible();
    await expect(page.locator('[data-component="ReportView"]')).toBeVisible();
    const calls = await e2eCalls(page);
    expect(
      calls.some((c) => c.cmd === "get_mission_report" && (c.args.missionId ?? c.args.mission_id) === "m1"),
    ).toBe(true);
  });

  test("surfaces load errors and recovers on refresh", async ({ page }, testInfo) => {
    await installTauriMock(
      page,
      makeInsightsFixtures({
        get_cost_trend: { __reject: "db locked" },
        get_anomalies: { __reject: "db locked" },
      }),
    );
    await openInsights(page);

    const root = page.locator(INSIGHTS);
    await expect(root.getByText("加载洞察失败：db locked")).toBeVisible();
    // Panels fall back to their empty placeholders when data is null.
    await expect(root.locator("section").nth(0).getByText("暂无成本数据。运行一个任务以开始追踪。")).toBeVisible();
    await expect(root.locator("section").nth(1).getByText("一切正常")).toBeVisible();

    await checkLayout(page, INSIGHTS, testInfo, "insights-error");

    // Fix the backend and refresh -> error clears, data appears, commands called again.
    await setResponses(page, { get_cost_trend: TREND, get_anomalies: ANOMALIES });
    await root.getByRole("button", { name: "刷新" }).click();
    await expect(root.getByText("加载洞察失败：db locked")).toHaveCount(0);
    await expect(root.locator("section").nth(0).getByText("$4.0000")).toBeVisible();
    await expect(root.locator("section").nth(1).getByText("任务成本 $3.20 超出阈值")).toBeVisible();

    const calls = await e2eCalls(page);
    // setResponses resets the call log, so exactly one fresh pair after refresh.
    expect(calls.filter((c) => c.cmd === "get_cost_trend")).toHaveLength(1);
    expect(calls.filter((c) => c.cmd === "get_anomalies")).toHaveLength(1);
  });

  test("refresh replaces previous data and keeps the old panels visible while loading", async ({
    page,
  }) => {
    await installTauriMock(page, makeInsightsFixtures({ get_cost_trend: TREND, get_anomalies: ANOMALIES }));
    await openInsights(page);

    const root = page.locator(INSIGHTS);
    await expect(root.locator("section").nth(0).getByText("$4.0000")).toBeVisible();

    // Next refresh is slow: previous data stays visible (no loading placeholder) and button disables.
    await setResponses(page, {
      get_cost_trend: { __delayMs: 400, value: [TREND[0]] },
      get_anomalies: { __delayMs: 400, value: [] },
    });
    await expect(root.getByRole("button", { name: "刷新" })).toBeEnabled();
    await root.getByRole("button", { name: "刷新" }).click();
    await expect(root.getByRole("button", { name: "加载中…" })).toBeDisabled();
    await expect(root.locator("section").nth(0).getByText("$4.0000")).toBeVisible();
    await expect(root.locator("section").nth(1).getByText("任务成本 $3.20 超出阈值")).toBeVisible();

    // Settles on the single-point trend; the sparkline still renders one dot.
    await expect(root.locator("section").nth(0).getByText("$1.2500", { exact: true })).toBeVisible();
    await expect(root.locator("section").nth(0).locator("svg circle")).toHaveCount(1);
    await expect(root.locator("section").nth(1).getByText("一切正常")).toBeVisible();
    await expect(root.locator("section").nth(1).getByText("任务成本 $3.20 超出阈值")).toHaveCount(0);
  });
});
