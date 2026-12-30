import { expect, test, type Page } from "@playwright/test";
import { installTauriMock, makeFixtures, type TauriMockFixtures } from "./support/mock-tauri";
import { e2eCalls } from "./support/harness";
import { checkLayout } from "./support/layout";
import { WORKSPACE, openMission, setMissionStatus } from "./support/mission";

/**
 * 独立 WorkspaceView（命令面板「切换到 工作区」，无 missionId prop）：
 * 入口不能继承 Running stage 遗留的 mission 过滤；mission 过滤下拉、严格归属过滤、
 * Escape / aria 状态、emptyAll 空态，以及窄窗格下的工具栏与 Agent 头部自适应。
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

function makeFixturesForAgents(options: {
  missionAgents: Row[];
  allAgents: Row[];
}): TauriMockFixtures {
  const fx = makeFixtures();
  setMissionStatus(fx, "running");
  fx.agentsByMission = { m1: options.missionAgents };
  fx.agents = options.allAgents;
  return fx;
}

function workspace(page: Page) {
  return page.locator('[data-component="WorkspaceView"]');
}

async function openStandalone(page: Page) {
  await page.getByTitle(/命令面板/).click();
  const palette = page.locator('[data-component="CommandPalette"]');
  await palette.getByText("切换到 工作区").click();
  await expect(workspace(page)).toBeVisible();
  await expect(page.locator(WORKSPACE)).toHaveCount(0);
}

test.describe("Standalone workspace", () => {
  test("workspace nav clears the previous mission filter and shows all agents", async ({
    page,
  }, testInfo) => {
    const a1 = makeAgent("a1", { name: "OAuth Worker", task_id: "task-1", status: "running" });
    const a2 = makeAgent("a2", { name: "测试 Worker", task_id: "task-2", status: "completed" });
    const foreign = makeAgent("b1", {
      name: "外部 Agent",
      task_id: "task-9",
      status: "completed",
      current_step: 4,
    });
    const fx = makeFixturesForAgents({ missionAgents: [a1, a2], allAgents: [a1, a2, foreign] });
    await installTauriMock(page, fx);

    // Enter Mission Running stage first, which pins the global filter to m1.
    await openMission(page);
    await expect(page.locator('[data-component="WorkspaceView"]')).toBeVisible();

    await openStandalone(page);
    const ws = workspace(page);
    // Filter must reset to "全部 Agent" instead of inheriting m1 — including foreign b1.
    await expect(ws.getByRole("button", { name: "全部 Agent" })).toBeVisible();
    await expect(ws.getByText("3 个 Agent")).toBeVisible();
    await expect(ws.locator('[data-component="AgentTerminalPane"]')).toHaveCount(3);
    for (const name of ["实现 OAuth provider", "补充登录测试", "外部 Agent"]) {
      await expect(
        ws.locator('[data-component="AgentTerminalPane"]').filter({ hasText: name }),
      ).toHaveCount(1);
    }
    await expect(ws.getByText("添加 OAuth 登录")).toHaveCount(0);
    // Mission-scoped chrome is not rendered in standalone mode.
    await expect(ws.getByRole("button", { name: "加载历史" })).toHaveCount(0);
    await expect(ws.getByRole("button", { name: "返回 DAG" })).toHaveCount(0);
    await expect(ws.getByPlaceholder(/广播便签/)).toHaveCount(0);

    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "list_agents")).toBe(true);
    await checkLayout(page, '[data-component="WorkspaceView"]', testInfo, "standalone-all");
  });

  test("mission filter dropdown is strict, keyboard-dismissable and toggles mission chrome", async ({
    page,
  }, testInfo) => {
    const a1 = makeAgent("a1", { name: "OAuth Worker", task_id: "task-1", status: "running" });
    const foreign = makeAgent("b1", {
      name: "外部 Agent",
      task_id: "task-9",
      status: "completed",
      current_step: 4,
    });
    const fx = makeFixturesForAgents({ missionAgents: [a1], allAgents: [a1, foreign] });
    await installTauriMock(page, fx);
    await page.goto("/");
    await openStandalone(page);
    const ws = workspace(page);

    await expect(ws.getByText("2 个 Agent")).toBeVisible();
    await expect(ws.locator('[data-component="AgentTerminalPane"]')).toHaveCount(2);

    const trigger = ws.locator('button[aria-haspopup="listbox"]');
    await expect(trigger).toContainText("全部 Agent");
    await expect(trigger).toHaveAttribute("aria-expanded", "false");
    await trigger.click();
    await expect(trigger).toHaveAttribute("aria-expanded", "true");
    const option = ws.getByRole("button", { name: /添加 OAuth 登录.*running/ });
    await expect(option).toBeVisible();

    // Escape closes the dropdown without changing the filter.
    await page.keyboard.press("Escape");
    await expect(trigger).toHaveAttribute("aria-expanded", "false");
    await expect(ws.locator('[data-component="AgentTerminalPane"]')).toHaveCount(2);

    // Selecting the mission shows only agents that actually belong to it.
    await trigger.click();
    await option.click();
    await expect(ws.locator('button[aria-haspopup="listbox"]')).toContainText("添加 OAuth 登录");
    await expect(ws.getByText("1 个 Agent")).toBeVisible();
    await expect(ws.locator('[data-component="AgentTerminalPane"]')).toHaveCount(1);
    await expect(ws.locator('[data-component="AgentTerminalPane"]')).toContainText("实现 OAuth provider");
    await expect(ws.getByText("外部 Agent")).toHaveCount(0);
    // Mission-scoped chrome appears only while filtered.
    await expect(ws.getByRole("button", { name: "加载历史" })).toBeVisible();
    await expect(ws.getByRole("button", { name: "返回 DAG" })).toBeVisible();
    await expect(ws.getByPlaceholder(/广播便签/)).toBeVisible();
    await expect(ws.getByText("总费用")).toBeVisible();

    // Switching back to "全部 Agent" restores both agents and hides mission chrome.
    await ws.locator('button[aria-haspopup="listbox"]').click();
    await ws.locator('[class*="filterOption"]').filter({ hasText: /^全部 Agent$/ }).click();
    await expect(ws.getByText("2 个 Agent")).toBeVisible();
    await expect(ws.locator('[data-component="AgentTerminalPane"]')).toHaveCount(2);
    await expect(ws.getByRole("button", { name: "加载历史" })).toHaveCount(0);
    await expect(ws.getByText("总费用")).toHaveCount(0);
    await checkLayout(page, '[data-component="WorkspaceView"]', testInfo, "standalone-all");
  });

  test("standalone empty state when list_agents returns no agents", async ({ page }, testInfo) => {
    const a1 = makeAgent("a1", { name: "OAuth Worker", task_id: "task-1" });
    const fx = makeFixturesForAgents({ missionAgents: [a1], allAgents: [] });
    await installTauriMock(page, fx);
    await page.goto("/");
    await openStandalone(page);

    const ws = workspace(page);
    await expect(ws.getByText("当前没有 Agent 在运行。启动一个任务后即可在此看到活动。")).toBeVisible();
    await expect(ws.getByText("0 个 Agent")).toBeVisible();
    await expect(ws.getByRole("button", { name: "全部 Agent" })).toBeVisible();
    await expect(ws.getByText("总费用")).toHaveCount(0);
    await checkLayout(page, '[data-component="WorkspaceView"]', testInfo, "standalone-empty");
  });

  test("narrow running workspace wraps toolbar and keeps pane header actions in bounds", async ({
    page,
  }, testInfo) => {
    const longTitle =
      "实现一个非常非常长的 OAuth 登录 provider 并且补充完整的端到端回归测试和发布说明文档";
    const longMissionTitle =
      "为桌面端实现完整的 OAuth 登录流程并补充覆盖全部边界条件的端到端回归测试用例与发布说明文档";
    const a1 = makeAgent("a1", { name: "Long Title Worker", task_id: "task-1", status: "running" });
    const a2 = makeAgent("a2", { name: "Second Worker", task_id: "task-2", status: "completed" });
    const fx = makeFixturesForAgents({ missionAgents: [a1, a2], allAgents: [a1, a2] });
    const mission = (fx.missions as Row[])[0]!;
    mission.title = longMissionTitle;
    (fx.missionDetails.m1 as { mission: Row }).mission.title = longMissionTitle;
    const detail = fx.missionDetails.m1 as { tasks: Row[] };
    const task = detail.tasks.find((t) => t.id === "task-1");
    if (task) task.title = longTitle;

    await installTauriMock(page, fx);
    await page.setViewportSize({ width: 900, height: 640 });
    await openMission(page, "为桌面端实现完整的");
    const ws = page.locator('[data-component="WorkspaceView"]');

    // Toolbar wraps inside the viewport; no document-level horizontal overflow.
    await checkLayout(page, WORKSPACE, testInfo, "running-narrow");
    const trigger = ws.getByRole("button", { name: "列表", exact: true });
    await trigger.click();
    for (const name of ["加载历史", "返回 DAG", "全部 Agent"]) {
      // no standalone filter; mission title label + buttons must remain visible
      if (name === "全部 Agent") continue;
      const btn = ws.getByRole("button", { name });
      await expect(btn).toBeVisible();
      const box = await btn.boundingBox();
      expect(box).not.toBeNull();
      expect(box!.x + box!.width).toBeLessThanOrEqual(900);
    }
    await ws.getByRole("button", { name: "网格", exact: true }).click();

    // Long task title is ellipsized in the pane header without pushing actions out.
    const pane = ws
      .locator('[data-component="AgentTerminalPane"]')
      .filter({ hasText: "实现一个非常非常长的" });
    const paneBox = await pane.boundingBox();
    expect(paneBox).not.toBeNull();
    const menuBtn = pane.locator('button[title="操作"]');
    await expect(menuBtn).toBeVisible();
    const menuBox = await menuBtn.boundingBox();
    expect(menuBox).not.toBeNull();
    expect(menuBox!.x + menuBox!.width).toBeLessThanOrEqual(paneBox!.x + paneBox!.width + 1);
    const statusText = pane.locator('[class*="statusBadge"]');
    const statusBox = await statusText.boundingBox();
    expect(statusBox).not.toBeNull();
    expect(statusBox!.x + statusBox!.width).toBeLessThanOrEqual(paneBox!.x + paneBox!.width + 1);
    await checkLayout(page, WORKSPACE, testInfo, "running-narrow-grid");
  });
});
