import { expect, test, type Locator, type Page } from "@playwright/test";
import { installTauriMock, makeFixtures, type TauriMockFixtures } from "./support/mock-tauri";
import { e2eCalls, emitEvent } from "./support/harness";
import { checkLayout } from "./support/layout";
import { WORKSPACE, openMission, setMissionStatus } from "./support/mission";

/**
 * Delivery stage：终态交付工作区（delivery snapshot 各节、空态/警告/加载/错误）
 * 与后续 Chat 面板（历史、发送、流式、escalation 提案确认/拒绝、事件同步）。
 */

const NOW = "2026-12-30T10:00:00Z";
type Row = Record<string, unknown>;

interface DeliveryFixture {
  snapshot: {
    overview: Row;
    items: Row[];
    how_to_use: Row[];
    validation: Row[];
    changes: Row[];
    caveats: string[];
  };
}

function deliveryOf(fx: TauriMockFixtures): DeliveryFixture {
  return (fx.deliveries as Record<string, DeliveryFixture>).m1!;
}

function makeEscalationApproval(overrides: Row = {}): Row {
  return {
    id: "ap-1",
    mission_id: "m1",
    kind: "escalation",
    agent_id: null,
    planner_session_id: null,
    chat_message_id: "chat-a-1",
    title: "Follow-up mission: 添加刷新令牌",
    payload: JSON.stringify({
      title: "添加刷新令牌",
      rationale: "需要更持久会话",
      estimated_tasks: 3,
      request_summary: "实现 refresh token",
    }),
    reason: "需要更持久会话",
    context_summary: "",
    status: "pending",
    decision_note: null,
    decided_by: null,
    resolved_at: null,
    expires_at: NOW,
    created_at: NOW,
    ...overrides,
  };
}

function makeChildMission(overrides: Row = {}): Row {
  return {
    id: "m-child",
    title: "添加刷新令牌",
    description: "持久会话",
    status: "completed",
    total_cost_usd: 0,
    created_at: NOW,
    task_count: 0,
    completed_count: 0,
    ...overrides,
  };
}

async function openDelivery(page: Page, fx: TauriMockFixtures) {
  await installTauriMock(page, fx);
  await openMission(page);
  const dw = page.locator('[data-testid="delivery-workspace"]');
  await expect(dw).toBeVisible();
  return dw;
}

function chatOf(page: Page) {
  return page.locator('[data-component="MissionChatPanel"]');
}

/** The delivery section `<section>` that owns the given h3 heading. */
function sectionByHeading(dw: Locator, name: string) {
  return dw.getByRole("heading", { name, exact: true }).locator("..");
}

test.describe("Delivery stage", () => {
  test("completed mission renders persisted delivery, supports chat send and jumps to the report", async ({
    page,
  }, testInfo) => {
    const fx = makeFixtures();
    setMissionStatus(fx, "completed");
    const delivery = deliveryOf(fx);
    delivery.snapshot.items.push({
      id: "d2",
      source: "manifest",
      title: "Mission Report",
      summary: "可导出的报告",
      file_paths: ["docs/report.md"],
      confidence: "medium",
    });
    const dw = await openDelivery(page, fx);

    // Stepper lands on the delivery stage by default for a completed mission.
    const nav = page.getByRole("navigation", { name: "Mission 阶段" });
    await expect(nav.getByRole("button", { name: /交付/ })).toHaveAttribute("aria-current", "step");

    // Hero copy.
    await expect(dw.getByText("终态交付")).toBeVisible();
    await expect(dw.getByRole("heading", { name: "交付工作区" })).toBeVisible();
    await expect(dw.getByText("该已完成任务的持久交付与交接摘要。")).toBeVisible();
    await expect(dw.getByRole("button", { name: "查看完整报告" })).toBeVisible();

    // Overview section.
    await expect(dw.getByRole("heading", { name: "概览 / 结果" })).toBeVisible();
    await expect(dw.getByText("新增 provider 与测试，全部任务完成。")).toBeVisible();
    await expect(dw.getByText("添加 OAuth 登录")).toBeVisible();
    // No warning section when there are no caveats and a primary package exists.
    await expect(dw.getByRole("heading", { name: "警告" })).toHaveCount(0);

    // Primary deliverable card.
    const primary = sectionByHeading(dw, "主要交付物");
    await expect(primary).toContainText("OAuth provider");
    await expect(primary).toContainText("支持 GitHub OAuth 登录");
    await expect(primary).toContainText("src/auth/oauth.rs");
    await expect(primary).toContainText("high");

    // How to use + validation.
    const howTo = sectionByHeading(dw, "How to use");
    await expect(howTo).toContainText("启动应用");
    await expect(howTo).toContainText("运行 pnpm tauri dev");
    const validation = sectionByHeading(dw, "Validation");
    await expect(validation).toContainText("passed");
    await expect(validation).toContainText("all tests passed");
    await expect(validation).toContainText("cargo test");

    // Supporting deliverables.
    const supporting = sectionByHeading(dw, "辅助交付物");
    await expect(supporting).toContainText("Mission Report");
    await expect(supporting).toContainText("可导出的报告");
    await expect(supporting).toContainText("docs/report.md");
    await expect(supporting).toContainText("medium");

    // What changed timeline.
    const timeline = sectionByHeading(dw, "What changed");
    await expect(timeline).toContainText("新增 src/auth/oauth.rs");
    await expect(timeline).toContainText("src/auth/oauth.rs");

    // Chat panel initial state.
    const chat = chatOf(page);
    await expect(chat.getByText("后续 Chat", { exact: true })).toBeVisible();
    await expect(
      chat.getByText("请 Agent 修订、修复或扩展任务输出。小修小补会就地完成；较大的请求会弹出确认，派生一个新的后续任务。"),
    ).toBeVisible();
    const textarea = chat.locator("textarea");
    await expect(textarea).toHaveAttribute(
      "placeholder",
      "提出一个小修复，或描述一个较大请求 — Agent 会自动判断。",
    );
    const sendBtn = chat.getByRole("button", { name: "发送", exact: true });
    await expect(sendBtn).toBeDisabled();
    await expect(chat.getByText("⌘/Ctrl + Enter 发送")).toBeVisible();

    const calls = await e2eCalls(page);
    expect(calls.find((c) => c.cmd === "get_mission_delivery")?.args).toMatchObject({
      missionId: "m1",
    });
    expect(calls.find((c) => c.cmd === "list_chat_messages")?.args).toMatchObject({
      missionId: "m1",
    });

    await checkLayout(page, WORKSPACE, testInfo, "delivery-completed");

    // Send a chat turn via button.
    await textarea.fill("请补一个登出测试");
    await expect(sendBtn).toBeEnabled();
    await sendBtn.click();
    await expect
      .poll(async () => {
        const cs = await e2eCalls(page);
        return cs.filter((c) => c.cmd === "send_chat_message").length;
      })
      .toBe(1);
    let allCalls = await e2eCalls(page);
    const firstSend = allCalls.find((c) => c.cmd === "send_chat_message")!;
    expect(firstSend.args.request).toMatchObject({
      mission_id: "m1",
      content: "请补一个登出测试",
      force_direct: false,
    });
    await expect(chat.getByText("请补一个登出测试")).toBeVisible();
    await expect(chat.getByText("已收到，稍后处理。")).toBeVisible();
    await expect(chat.getByText("用户", { exact: true })).toBeVisible();
    await expect(chat.getByText("Agent", { exact: true })).toBeVisible();
    await expect(textarea).toHaveValue("");

    // Send a second turn via Meta+Enter.
    await textarea.fill("再加一条");
    await textarea.press("Meta+Enter");
    await expect
      .poll(async () => {
        const cs = await e2eCalls(page);
        return cs.filter((c) => c.cmd === "send_chat_message").length;
      })
      .toBe(2);
    allCalls = await e2eCalls(page);
    expect(allCalls.filter((c) => c.cmd === "send_chat_message")[1]!.args.request).toMatchObject({
      mission_id: "m1",
      content: "再加一条",
    });

    // "查看完整报告" switches to the report stage.
    await dw.getByRole("button", { name: "查看完整报告" }).click();
    await expect(nav.getByRole("button", { name: /报告/ })).toHaveAttribute("aria-current", "step");
    const report = page.locator('[data-component="ReportView"]');
    await expect(report).toBeVisible();
    await expect(report.getByRole("button", { name: "生成报告" })).toBeVisible();
  });

  test("failed mission shows warnings and every empty-section placeholder", async ({
    page,
  }, testInfo) => {
    const fx = makeFixtures();
    setMissionStatus(fx, "failed");
    const snapshot = deliveryOf(fx).snapshot;
    snapshot.overview.summary = "";
    snapshot.items = [];
    snapshot.how_to_use = [];
    snapshot.validation = [];
    snapshot.changes = [];
    snapshot.caveats = ["回滚了迁移 044"];
    const dw = await openDelivery(page, fx);

    await expect(dw.getByText("任务已失败，但仍可查看部分交付并继续使用后续 Chat。")).toBeVisible();
    await expect(dw.getByRole("button", { name: "查看完整报告" })).toHaveCount(0);

    const warnings = sectionByHeading(dw, "警告");
    await expect(warnings).toContainText("任务在产出完整包前失败。请查看部分输出，并通过后续 Chat 恢复。");
    await expect(warnings).toContainText("未找到明显的交付包。请查看下方部分输出，或在后续 Chat 中询问。");
    await expect(warnings).toContainText("回滚了迁移 044");

    await expect(dw.getByText("本次交付未记录概览。")).toBeVisible();
    await expect(dw.getByText("未记录主要交付物。")).toBeVisible();
    await expect(dw.getByText("未记录使用步骤。")).toBeVisible();
    await expect(dw.getByText("未记录验证证据。")).toBeVisible();
    await expect(dw.getByText("未记录辅助交付物。")).toBeVisible();
    await expect(dw.getByText("未记录交接时间线。")).toBeVisible();

    await checkLayout(page, WORKSPACE, testInfo, "delivery-failed");
  });

  test("missing delivery snapshot shows the loading state and falls back to generation", async ({
    page,
  }, testInfo) => {
    const fx = makeFixtures();
    setMissionStatus(fx, "completed");
    const snapshotDelivery = fx.deliveries.m1 as Row;
    // First response is slow so the loading state is observable.
    fx.responses = {
      get_mission_delivery: { __delayMs: 400, value: snapshotDelivery },
    };
    await installTauriMock(page, fx);
    await openMission(page);
    const dw = page.locator('[data-testid="delivery-workspace"]');
    await expect(dw).toBeVisible();
    await expect(dw.getByRole("status")).toContainText("正在准备交付摘要…");
    await expect(dw.getByRole("heading", { name: "交付工作区" })).toBeVisible();
    await expect(dw.getByText("新增 provider 与测试，全部任务完成。")).toBeVisible();
    await expect(dw.getByRole("status")).toHaveCount(0);
    await checkLayout(page, WORKSPACE, testInfo, "delivery-loading");

    // No persisted delivery → generate_mission_delivery is attempted; empty result shows empty state.
    const fx2 = makeFixtures();
    setMissionStatus(fx2, "completed");
    (fx2 as { deliveries: Record<string, unknown> }).deliveries = {};
    await installTauriMock(page, fx2);
    await openMission(page);
    const dw2 = page.locator('[data-testid="delivery-workspace"]');
    await expect(dw2).toBeVisible();
    await expect(dw2.getByText("暂无可用交付摘要。")).toBeVisible();
    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "get_mission_delivery")).toBe(true);
    const gen = calls.find((c) => c.cmd === "generate_mission_delivery");
    expect(gen?.args).toMatchObject({ missionId: "m1" });
  });

  test("delivery load failure renders an alert and skips generation", async ({
    page,
  }, testInfo) => {
    const fx = makeFixtures();
    setMissionStatus(fx, "completed");
    fx.responses = {
      get_mission_delivery: { __reject: "delivery store offline" },
    };
    const dw = await openDelivery(page, fx);

    const alert = dw.getByRole("alert");
    await expect(alert).toBeVisible();
    await expect(alert).toContainText("无法加载交付摘要。");
    await expect(alert).toContainText("delivery store offline");
    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "generate_mission_delivery")).toBe(false);
    await checkLayout(page, WORKSPACE, testInfo, "delivery-error");
  });

  test("chat streams assistant deltas and ignores other missions", async ({ page }) => {
    const fx = makeFixtures();
    setMissionStatus(fx, "completed");
    await openDelivery(page, fx);
    const chat = chatOf(page);

    // A stream for another mission is ignored.
    await emitEvent(page, "chat-stream", {
      mission_id: "m-other",
      message_id: "chat-x",
      kind: "assistant",
      content: "不应出现",
    });
    await expect(chat.getByText("不应出现")).toHaveCount(0);

    await emitEvent(page, "chat-stream", {
      mission_id: "m1",
      message_id: "chat-live",
      kind: "assistant",
      content: "先看看",
    });
    await emitEvent(page, "chat-stream", {
      mission_id: "m1",
      message_id: "chat-live",
      kind: "assistant",
      content: "登录逻辑",
    });
    await expect(chat.getByText("生成中…")).toBeVisible();
    await expect(chat.getByText("先看看登录逻辑")).toBeVisible();
  });

  test("escalation proposal can be accepted to open the follow-up mission", async ({
    page,
  }, testInfo) => {
    const fx = makeFixtures();
    setMissionStatus(fx, "completed");
    fx.approvals = [makeEscalationApproval()];
    fx.missionDetails["m-child"] = {
      mission: makeChildMission(),
      tasks: [],
      dependencies: [],
    };
    await openDelivery(page, fx);
    const chat = chatOf(page);

    await expect(chat.getByText("升级为新的后续任务？")).toBeVisible();
    await expect(chat).toContainText("标题");
    await expect(chat).toContainText("添加刷新令牌");
    await expect(chat).toContainText("需要更持久会话");
    await expect(chat).toContainText("预估任务数");
    const textarea = chat.locator("textarea");
    await expect(textarea).toBeDisabled();
    await expect(textarea).toHaveAttribute("placeholder", "请先处理上方的提案…");
    await expect(chat.getByRole("button", { name: "发送", exact: true })).toBeDisabled();

    await checkLayout(page, WORKSPACE, testInfo, "delivery-chat-proposal");

    await chat.getByRole("button", { name: "好，作为新任务规划" }).click();
    await expect
      .poll(async () => {
        const cs = await e2eCalls(page);
        return cs.some((c) => c.cmd === "get_mission_detail" && c.args.missionId === "m-child");
      })
      .toBe(true);
    const calls = await e2eCalls(page);
    const resolve = calls.find((c) => c.cmd === "resolve_approval")!;
    expect(resolve.args.request).toMatchObject({
      request_id: "ap-1",
      decision: "approved",
      note: null,
    });

    // The workspace switched to the child mission.
    await expect(page.locator(`${WORKSPACE} h1`)).toHaveText("添加刷新令牌");
    await expect(page.getByText("升级为新的后续任务？")).toHaveCount(0);
    await expect(page.getByRole("button", { name: "查看完整报告" })).toHaveCount(0);
  });

  test("rejecting a proposal switches chat into direct mode until the next send", async ({
    page,
  }) => {
    const fx = makeFixtures();
    setMissionStatus(fx, "completed");
    fx.approvals = [makeEscalationApproval({ id: "ap-2" })];
    await openDelivery(page, fx);
    const chat = chatOf(page);

    await chat.getByRole("button", { name: "不，直接完成" }).click();
    await expect
      .poll(async () => {
        const cs = await e2eCalls(page);
        return cs.some((c) => c.cmd === "resolve_approval");
      })
      .toBe(true);
    const calls = await e2eCalls(page);
    expect(calls.find((c) => c.cmd === "resolve_approval")!.args.request).toMatchObject({
      request_id: "ap-2",
      decision: "rejected",
      note: null,
    });

    await expect(chat.getByText("直通模式", { exact: true })).toBeVisible();
    await expect(chat.getByText("升级为新的后续任务？")).toHaveCount(0);
    const textarea = chat.locator("textarea");
    await expect(textarea).toBeEnabled();
    await expect(textarea).toHaveAttribute("placeholder", "直通模式。请描述要做的小改动…");
    await textarea.fill("修复拼写错误");
    await chat.getByRole("button", { name: "发送", exact: true }).click();

    await expect
      .poll(async () => {
        const cs = await e2eCalls(page);
        return cs.some((c) => c.cmd === "send_chat_message");
      })
      .toBe(true);
    const send = (await e2eCalls(page)).find((c) => c.cmd === "send_chat_message")!;
    expect(send.args.request).toMatchObject({
      mission_id: "m1",
      content: "修复拼写错误",
      force_direct: true,
    });

    // force_direct resets after the send: badge disappears, default placeholder returns.
    await expect(chat.getByText("直通模式", { exact: true })).toHaveCount(0);
    await expect(textarea).toHaveAttribute(
      "placeholder",
      "提出一个小修复，或描述一个较大请求 — Agent 会自动判断。",
    );
  });

  test("approval-resolved and followup-resolved events keep chat in sync", async ({ page }) => {
    const fx = makeFixtures();
    setMissionStatus(fx, "completed");
    fx.approvals = [makeEscalationApproval({ id: "ap-3" })];
    fx.missionDetails["m-child"] = {
      mission: makeChildMission(),
      tasks: [],
      dependencies: [],
    };
    await openDelivery(page, fx);
    const chat = chatOf(page);
    await expect(chat.getByText("升级为新的后续任务？")).toBeVisible();

    // A generic approval-resolved just removes the pending card.
    await emitEvent(page, "approval-resolved", { request_id: "ap-3", status: "approved" });
    await expect(chat.getByText("升级为新的后续任务？")).toHaveCount(0);
    await expect(chat.locator("textarea")).toBeEnabled();

    // followup-resolved approved navigates to the child mission without a command round-trip.
    await emitEvent(page, "followup-resolved", {
      mission_id: "m1",
      status: "approved",
      child_mission_id: "m-child",
      repo_path: "/tmp/agent_swarm",
    });
    await expect(page.locator(`${WORKSPACE} h1`)).toHaveText("添加刷新令牌");
    await expect
      .poll(async () => {
        const cs = await e2eCalls(page);
        return cs.some((c) => c.cmd === "get_mission_detail" && c.args.missionId === "m-child");
      })
      .toBe(true);
  });

  test("chat history from list_chat_messages renders roles and artifact chips", async ({
    page,
  }) => {
    const fx = makeFixtures();
    setMissionStatus(fx, "completed");
    fx.chatMessages = {
      m1: [
        {
          id: "h1",
          mission_id: "m1",
          role: "user",
          content: "帮我补一个测试",
          created_at: NOW,
        },
        {
          id: "h2",
          mission_id: "m1",
          role: "assistant",
          content: "已补充测试",
          artifact_refs: JSON.stringify(["src/auth/oauth_test.rs"]),
          created_at: NOW,
        },
        {
          id: "h3",
          mission_id: "m1",
          role: "system",
          content: "会话已恢复",
          created_at: NOW,
        },
      ],
    };
    await openDelivery(page, fx);
    const chat = chatOf(page);
    await expect(chat.getByText("帮我补一个测试")).toBeVisible();
    await expect(chat.getByText("已补充测试")).toBeVisible();
    await expect(chat.getByText("会话已恢复")).toBeVisible();
    await expect(chat.getByText("src/auth/oauth_test.rs")).toBeVisible();
    await expect(chat.getByText("系统", { exact: true })).toBeVisible();
    // With history present, the empty hint is gone.
    await expect(chat.getByText("请 Agent 修订、修复或扩展任务输出。")).toHaveCount(0);
  });

  test("chat send failure surfaces backend errors", async ({ page }) => {
    const fx = makeFixtures();
    setMissionStatus(fx, "completed");
    fx.responses = {
      send_chat_message: { __reject: "chat backend unavailable" },
    };
    await openDelivery(page, fx);
    const chat = chatOf(page);
    await chat.locator("textarea").fill("触发失败");
    await chat.getByRole("button", { name: "发送", exact: true }).click();
    await expect(chat.getByText("chat backend unavailable")).toBeVisible();
    // Draft is preserved when sending fails.
    await expect(chat.locator("textarea")).toHaveValue("触发失败");
  });
});
