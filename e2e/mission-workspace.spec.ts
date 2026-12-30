import { expect, test, type Page } from "@playwright/test";
import { installTauriMock, makeFixtures, type TauriMockFixtures } from "./support/mock-tauri";
import { e2eCalls, expectShellLayout } from "./support/harness";
import { checkLayout } from "./support/layout";

/**
 * MissionWorkspace shell：阶段导航、底部生命周期操作（停止/重启/导出/删除）、
 * 无 Mission 空态，以及各 stage 的入口/退出路径。
 */

const WORKSPACE = '[data-component="MissionWorkspace"]';

async function openMission(page: Page, title = "添加 OAuth 登录") {
  await page.goto("/");
  const sidebar = page.locator('[data-component="Sidebar"]');
  await sidebar.getByRole("button", { name: new RegExp(title) }).click();
  await expect(page.locator(WORKSPACE)).toBeVisible();
}

function setMissionStatus(fx: TauriMockFixtures, status: string) {
  const mission = (fx.missions as Array<Record<string, unknown>>)[0]!;
  mission.status = status;
  return fx;
}

test.describe("MissionWorkspace shell", () => {
  test("stage stepper enables the stages unlocked by mission status", async ({
    page,
  }, testInfo) => {
    const fx = setMissionStatus(makeFixtures(), "completed");
    await installTauriMock(page, fx);
    await openMission(page);

    const nav = page.getByRole("navigation", { name: "Mission 阶段" });
    await expect(nav.getByRole("button")).toHaveCount(8);
    // completed: draft is locked, everything else is reachable
    await expect(nav.getByRole("button", { name: /草稿/ })).toBeDisabled();
    for (const label of ["澄清", "合同", "DAG", "执行", "评审", "交付", "报告"]) {
      await expect(nav.getByRole("button", { name: new RegExp(label) })).toBeEnabled();
    }
    await expect(nav.getByRole("button", { name: /交付/ })).toHaveAttribute(
      "aria-current",
      "step",
    );

    await expectShellLayout(page, testInfo, "mission-workspace-delivery");
    await checkLayout(page, WORKSPACE, testInfo, "mission-workspace-surface");

    // 澄清 → PreflightView（合同只读）
    await nav.getByRole("button", { name: /澄清/ }).click();
    await expect(page.getByText("任务合同")).toBeVisible();
    await expect(page.getByText("已签署 — 只读")).toBeVisible();

    // 合同 → 同样落到 PreflightView
    await nav.getByRole("button", { name: /合同/ }).click();
    await expect(page.getByText("任务合同")).toBeVisible();

    // DAG → MissionDagStage
    await nav.getByRole("button", { name: /DAG/ }).click();
    await expect(page.locator('[data-component="MissionDagStage"]')).toBeVisible();
    await expect(page.locator("[data-dag-node]")).toHaveCount(2);

    // 执行 → WorkspaceView（无 agent 空态）
    await nav.getByRole("button", { name: /执行/ }).click();
    await expect(page.getByText("此任务暂无 Agent。启动任务后即可在此看到活动。")).toBeVisible();

    // 评审 → ReviewView
    await nav.getByRole("button", { name: /评审/ }).click();
    await expect(page.getByText("代码审查")).toBeVisible();
    await expect(page.getByText("此任务暂无 Agent")).toBeVisible();

    // 报告 → ReportView（无报告态）
    await nav.getByRole("button", { name: /报告/ }).click();
    await expect(page.getByText("暂无报告")).toBeVisible();
    await expect(page.getByRole("button", { name: "生成报告" })).toBeVisible();

    // 回到交付
    await nav.getByRole("button", { name: /交付/ }).click();
    await expect(page.locator('[data-testid="delivery-workspace"]')).toBeVisible();
  });

  test("draft mission starts preflight and transitions to the preflight stage", async ({
    page,
  }, testInfo) => {
    const fx = setMissionStatus(makeFixtures(), "draft");
    (fx.missionDetails.m1 as Record<string, unknown>).tasks = [];
    (fx.missionDetails.m1 as Record<string, unknown>).dependencies = [];
    await installTauriMock(page, fx);
    await openMission(page);

    await expect(page.locator('[data-component="MissionDraftStage"]')).toBeVisible();
    const nav = page.getByRole("navigation", { name: "Mission 阶段" });
    await expect(nav.getByRole("button", { name: /草稿/ })).toHaveAttribute(
      "aria-current",
      "step",
    );
    await expect(nav.getByRole("button", { name: /澄清/ })).toBeDisabled();
    await expect(nav.getByRole("button", { name: /DAG/ })).toBeDisabled();
    await expect(nav.getByRole("button", { name: /交付/ })).toBeDisabled();

    await checkLayout(page, WORKSPACE, testInfo, "draft-stage");

    await page.getByRole("button", { name: "开始 Preflight" }).click();
    await expect(page.getByText("任务合同")).toBeVisible();
    await expect(nav.getByRole("button", { name: /澄清/ })).toHaveAttribute(
      "aria-current",
      "step",
    );

    const calls = await e2eCalls(page);
    expect(
      calls.some(
        (c) =>
          c.cmd === "start_preflight" &&
          (c.args.request as { mission_id?: string })?.mission_id === "m1",
      ),
    ).toBe(true);
  });

  test("draft mission quick-plan enters DAG stage and can cancel while planning", async ({
    page,
  }, testInfo) => {
    const fx = setMissionStatus(makeFixtures(), "draft");
    (fx.missionDetails.m1 as Record<string, unknown>).tasks = [];
    (fx.missionDetails.m1 as Record<string, unknown>).dependencies = [];
    await installTauriMock(page, fx);
    await openMission(page);

    // Pending plan → planning UI shows cancel, cancel returns to chooser.
    await page.evaluate(() => {
      const w = window as unknown as {
        __TAURI_E2E__: { fixtures: { responses: Record<string, unknown> } };
      };
      w.__TAURI_E2E__.fixtures.responses = { plan_mission: { __pending: true } };
    });
    await page.getByRole("button", { name: "快速规划" }).click();
    await expect(page.getByRole("button", { name: "取消规划" })).toBeVisible();
    await checkLayout(page, WORKSPACE, testInfo, "draft-stage-planning");
    await page.getByRole("button", { name: "取消规划" }).click();
    await expect(page.getByRole("button", { name: "快速规划" })).toBeVisible();
    await expect(page.getByRole("button", { name: "取消规划" })).toHaveCount(0);

    // Now let the plan succeed and confirm it moves to DAG.
    await page.evaluate(() => {
      const w = window as unknown as {
        __TAURI_E2E__: {
          fixtures: {
            responses: Record<string, unknown>;
            missions: Array<Record<string, unknown>>;
            missionDetails: Record<string, unknown>;
          };
        };
      };
      const wfx = w.__TAURI_E2E__.fixtures;
      wfx.responses = {};
      const mission = wfx.missions[0]!;
      mission.status = "planned";
      const detail = wfx.missionDetails.m1 as Record<string, unknown>;
      detail.tasks = [
        {
          id: "task-1",
          mission_id: "m1",
          title: "实现 OAuth provider",
          description: "实现 OAuth 登录 provider",
          status: "pending",
          complexity: "medium",
          assigned_agent_id: null,
          created_at: "2026-12-30T10:00:00Z",
          completed_at: null,
        },
      ];
    });
    await page.getByRole("button", { name: "快速规划" }).click();
    await expect(page.locator('[data-component="MissionDagStage"]')).toBeVisible();
    await expect(page.locator("[data-dag-node]")).toHaveCount(1);
    await expect(
      page.getByRole("navigation", { name: "Mission 阶段" }).getByRole("button", { name: /DAG/ }),
    ).toHaveAttribute("aria-current", "step");

    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "plan_mission")).toBe(true);
  });

  test("draft mission shows the plan failure hint when planning fails", async ({
    page,
  }) => {
    const fx = setMissionStatus(makeFixtures(), "draft");
    (fx.missionDetails.m1 as Record<string, unknown>).tasks = [];
    (fx.missionDetails.m1 as Record<string, unknown>).dependencies = [];
    fx.responses = { plan_mission: { __reject: "planner exploded" } };
    await installTauriMock(page, fx);
    await openMission(page);

    await page.getByRole("button", { name: "快速规划" }).click();
    await expect(page.getByText("生成任务计划失败。")).toBeVisible();
    await expect(page.getByRole("alert")).toContainText("planner exploded");
    await expect(page.getByRole("alert").getByRole("button", { name: "重试" })).toBeVisible();
    await expect(page.getByRole("alert").getByRole("button", { name: "忽略" })).toBeVisible();
    await page.getByRole("alert").getByRole("button", { name: "忽略" }).click();
    await expect(page.getByRole("alert")).toHaveCount(0);
  });

  test("stop marks a running mission failed and lands on delivery", async ({
    page,
  }, testInfo) => {
    const fx = setMissionStatus(makeFixtures(), "running");
    await installTauriMock(page, fx);
    await openMission(page);

    const footer = page.locator(`${WORKSPACE} footer`);
    await expect(footer.getByRole("button", { name: "停止" })).toBeVisible();
    await expect(footer.getByRole("button", { name: "删除" })).toHaveCount(0);
    await expect(footer).toContainText("2/2 个任务");
    await expect(footer).toContainText("$1.25");

    await footer.getByRole("button", { name: "停止" }).click();
    await expect(page.getByText("failed", { exact: true })).toBeVisible();
    await expect(page.locator('[data-testid="delivery-workspace"]')).toBeVisible();
    await expect(footer.getByRole("button", { name: "重启" })).toBeVisible();
    await expect(footer.getByRole("button", { name: "删除" })).toBeVisible();

    const calls = await e2eCalls(page);
    expect(
      calls.some(
        (c) => c.cmd === "stop_mission_execution" && c.args.missionId === "m1",
      ),
    ).toBe(true);
    await checkLayout(page, WORKSPACE, testInfo, "stop-delivery-stage");
  });

  test("export writes a mission template and cancel does nothing", async ({ page }) => {
    const fx = makeFixtures();
    await installTauriMock(page, fx);
    await openMission(page);

    const footer = page.locator(`${WORKSPACE} footer`);
    await footer.getByRole("button", { name: "导出" }).click();
    await expect
      .poll(async () => {
        const calls = await e2eCalls(page);
        return calls.some((c) => c.cmd === "export_mission_template");
      })
      .toBe(true);

    let calls = await e2eCalls(page);
    const exportCall = calls.find((c) => c.cmd === "export_mission_template")!;
    expect(exportCall.args.request).toMatchObject({
      mission_id: "m1",
      file_path: "/tmp/export.yaml",
    });
    // The save dialog carries a .mission.yaml default name
    const saveCall = calls.find((c) => c.cmd === "plugin:dialog|save")!;
    expect(saveCall).toBeTruthy();

    // Cancel save → no further export call
    await page.evaluate(() => {
      const w = window as unknown as {
        __TAURI_E2E__: { fixtures: { responses: Record<string, unknown> }; resetCalls: () => void };
      };
      w.__TAURI_E2E__.fixtures.responses = { "plugin:dialog|save": null };
      w.__TAURI_E2E__.resetCalls();
    });
    await footer.getByRole("button", { name: "导出" }).click();
    await page.waitForTimeout(150);
    calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "export_mission_template")).toBe(false);
  });

  test("restart dialog chooses failed_only when tasks failed and auto-starts", async ({
    page,
  }, testInfo) => {
    const fx = setMissionStatus(makeFixtures(), "failed");
    const tasks = (fx.missionDetails.m1 as { tasks: Array<Record<string, unknown>> }).tasks;
    tasks[1]!.status = "failed";
    fx.responses = {
      restart_mission: {
        reset_count: 1,
        auto_started: true,
        repo_path: "/tmp/agent_swarm",
      },
    };
    await installTauriMock(page, fx);
    await openMission(page);

    const footer = page.locator(`${WORKSPACE} footer`);
    await footer.getByRole("button", { name: "重启" }).click();

    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText("重跑失败的子任务")).toBeVisible();
    await expect(dialog).toContainText("添加 OAuth 登录");
    await expect(dialog.getByRole("button", { name: "取消" })).toBeVisible();
    await checkLayout(page, WORKSPACE, testInfo, "restart-dialog");

    await dialog.getByRole("button", { name: "重跑失败" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(page.getByText("running", { exact: true })).toBeVisible();
    await expect(
      page.getByRole("navigation", { name: "Mission 阶段" }).getByRole("button", { name: /执行/ }),
    ).toHaveAttribute("aria-current", "step");

    const calls = await e2eCalls(page);
    const restart = calls.find((c) => c.cmd === "restart_mission")!;
    expect(restart.args.request).toMatchObject({
      mission_id: "m1",
      mode: "failed_only",
      auto_start: true,
    });
  });

  test("restart dialog full mode resets all tasks and returns to DAG when not auto-started", async ({
    page,
  }) => {
    const fx = setMissionStatus(makeFixtures(), "completed");
    fx.responses = {
      restart_mission: { reset_count: 2, auto_started: false, repo_path: "/tmp/agent_swarm" },
    };
    await installTauriMock(page, fx);
    await openMission(page);

    await page.locator(`${WORKSPACE} footer`).getByRole("button", { name: "重启" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText("重跑任务（全部）")).toBeVisible();
    await dialog.getByRole("button", { name: "重跑全部" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(
      page.getByRole("navigation", { name: "Mission 阶段" }).getByRole("button", { name: /DAG/ }),
    ).toHaveAttribute("aria-current", "step");

    const calls = await e2eCalls(page);
    const restart = calls.find((c) => c.cmd === "restart_mission")!;
    expect(restart.args.request).toMatchObject({ mode: "full", auto_start: true });
  });

  test("delete confirms with clean_workspace and shows the empty state for last mission", async ({
    page,
  }, testInfo) => {
    const fx = setMissionStatus(makeFixtures(), "completed");
    await installTauriMock(page, fx);
    await openMission(page);

    await page.locator(`${WORKSPACE} footer`).getByRole("button", { name: "删除" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText("删除任务？")).toBeVisible();
    await expect(dialog).toContainText("添加 OAuth 登录");
    const clean = dialog.getByRole("checkbox");
    await expect(clean).toBeChecked();
    await clean.uncheck();
    await checkLayout(page, WORKSPACE, testInfo, "delete-dialog");

    await dialog.getByRole("button", { name: "删除", exact: true }).click();
    await expect(dialog).toHaveCount(0);

    let calls = await e2eCalls(page);
    const del = calls.find((c) => c.cmd === "delete_mission")!;
    expect(del.args.request).toMatchObject({
      mission_id: "m1",
      clean_workspace: false,
    });

    await expect(
      page.getByText("还没有 Mission。描述一个目标，swarm 会澄清需求、规划 DAG 并执行。"),
    ).toBeVisible();
    await expect(page.getByRole("button", { name: "新建 Mission" })).toBeVisible();
    await checkLayout(page, `${WORKSPACE}`, testInfo, "workspace-empty");

    // Empty-state CTA opens the mission composer.
    await page.getByRole("button", { name: "新建 Mission" }).click();
    await expect(page.locator('[data-component="MissionComposer"]')).toBeVisible();
    calls = await e2eCalls(page);
    expect(calls.length).toBeGreaterThan(0);
  });

  test("delete dialog cancel closes without calling delete_mission", async ({ page }) => {
    const fx = setMissionStatus(makeFixtures(), "completed");
    await installTauriMock(page, fx);
    await openMission(page);

    await page.locator(`${WORKSPACE} footer`).getByRole("button", { name: "删除" }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("button", { name: "取消" }).click();
    await expect(dialog).toHaveCount(0);
    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "delete_mission")).toBe(false);
    await expect(page.locator(WORKSPACE)).toBeVisible();
  });
});
