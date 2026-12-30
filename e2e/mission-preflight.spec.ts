import { expect, test, type Page } from "@playwright/test";
import { installTauriMock, makeFixtures, type TauriMockFixtures } from "./support/mock-tauri";
import { e2eCalls, emitEvent } from "./support/harness";
import { checkLayout } from "./support/layout";
import { WORKSPACE, openMission, setMissionStatus, setResponses } from "./support/mission";

/**
 * Preflight / Contract stage：对话流、流式事件、模式切换、失败重试、
 * 合同 items / 配置卡 / 决策时间线、签署合同（Planner 浮窗、成功/失败/重试）。
 */

const NOW = "2026-12-30T10:00:00Z";

const OPENERS = {
  scenario_walk: "请以场景走查模式继续审视之前的需求讨论，从下一个关键决策点开始提问。",
  devils_advocate:
    "请以魔鬼代言人的角度重新审视当前需求，找出最关键的一个漏洞或隐含假设。",
  risk_highlighter:
    "请以风险分析师的角度审视当前需求，找出最高影响的一个技术或安全风险。",
};

function makePreflightFixtures(options: { signed?: boolean } = {}): TauriMockFixtures {
  const fx = makeFixtures();
  setMissionStatus(fx, "preflight");
  fx.contracts.m1 = {
    id: "c1",
    mission_id: "m1",
    status: options.signed ? "signed" : "drafting",
    budget_usd: 5,
    quality_threshold: 8,
    max_duration_hours: 2,
    signed_at: options.signed ? NOW : null,
    items: [
      {
        id: "ci1",
        section: "scope",
        text: "支持 GitHub OAuth 登录",
        source: "user",
        created_at: NOW,
      },
      {
        id: "ci2",
        section: "constraints",
        text: "不引入新的数据库依赖",
        source: "agent",
        created_at: NOW,
      },
      {
        id: "ci3",
        section: "exclusions",
        text: "不做注册流程",
        source: "user",
        created_at: NOW,
      },
      {
        id: "ci4",
        section: "assumptions",
        text: "本地已安装 Node 20",
        source: "agent",
        created_at: NOW,
      },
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
          {
            id: "A",
            label: "需要 refresh token",
            contract_impact: { section: "scope", text: "支持 refresh token 续期" },
          },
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
      {
        id: "d2",
        session_id: "pf-1",
        round: 2,
        decision_type: "revised",
        description: "修订登录方案为 GitHub OAuth",
        rationale: "维护成本过高",
        alternatives: [],
        contract_item_id: null,
        created_at: NOW,
      },
    ],
  };
  return fx;
}

function streamChunk(
  page: Page,
  chunk: { kind: string; content: string },
  sessionId = "pf-1",
) {
  return emitEvent(page, "preflight-stream", { session_id: sessionId, chunk });
}

function doneChunk(
  page: Page,
  payload: Record<string, unknown>,
  sessionId = "pf-1",
) {
  return streamChunk(page, { kind: "done", content: JSON.stringify(payload) }, sessionId);
}

async function updateContractRequest(page: Page, field: string, value: number) {
  await expect
    .poll(async () => {
      const calls = await e2eCalls(page);
      return calls.some((c) => {
        const req = c.args.request as Record<string, unknown> | undefined;
        return (
          c.cmd === "update_contract_config" &&
          req?.mission_id === "m1" &&
          req?.[field] === value
        );
      });
    })
    .toBe(true);
}

test.describe("Mission preflight stage", () => {
  test("renders session messages, choices, contract items and convergence status", async ({
    page,
  }, testInfo) => {
    const fx = makePreflightFixtures();
    await installTauriMock(page, fx);
    await openMission(page);

    await expect(page.getByText("任务合同")).toBeVisible();
    await expect(page.getByText("实时构建中 — 随对话更新")).toBeVisible();
    await expect(page.getByText("用户明确要求的")).toBeVisible();
    await expect(page.getByText("Agent 自主决策")).toBeVisible();
    await expect(page.getByText("明确不做的")).toBeVisible();
    await expect(page.getByText("已确认的环境前提")).toBeVisible();
    await expect(page.getByText("支持 GitHub OAuth 登录")).toBeVisible();
    await expect(page.getByText("不引入新的数据库依赖")).toBeVisible();
    await expect(page.getByText("不做注册流程")).toBeVisible();
    await expect(page.getByText("本地已安装 Node 20")).toBeVisible();

    await expect(page.getByText("我需要给桌面端加 GitHub OAuth 登录。")).toBeVisible();
    await expect(page.getByText("好的，先确认几个问题：是否需要 refresh token？")).toBeVisible();
    await expect(page.getByText("已完成思考")).toBeVisible();
    await page.getByText("已完成思考").click();
    await expect(page.getByText("先明确范围再讨论实现细节。")).toBeVisible();
    await expect(page.getByRole("button", { name: /需要 refresh token/ })).toBeEnabled();
    await expect(page.getByRole("button", { name: /暂不需要/ })).toBeEnabled();

    // Status bar: 60% convergence, confirming phase.
    await expect(page.getByText("60%")).toBeVisible();
    await expect(page.getByText("Pre-flight 进行中")).toBeVisible();
    await expect(page.getByText("即将完成，再确认几个关键点")).toBeVisible();

    const input = page.getByPlaceholder("输入回复，或点击选项…");
    await expect(input).toBeEnabled();
    await expect(page.getByTitle("发送")).toBeDisabled();

    await checkLayout(page, WORKSPACE, testInfo, "preflight-loaded");
  });

  test("sends messages, consumes stream events, and handles choice contract impact", async ({
    page,
  }, testInfo) => {
    const fx = makePreflightFixtures();
    await installTauriMock(page, fx);
    await openMission(page);

    const input = page.getByPlaceholder("输入回复，或点击选项…");
    await input.fill("需要 refresh token 并支持 PKCE");
    await page.getByTitle("发送").click();

    await expect(page.getByText("需要 refresh token 并支持 PKCE")).toBeVisible();
    await expect(input).toBeDisabled();
    await expect(page.getByText("思考中…")).toBeVisible();

    let calls = await e2eCalls(page);
    const firstSend = calls.find((c) => c.cmd === "send_preflight_message");
    expect(firstSend?.args.request).toMatchObject({
      session_id: "pf-1",
      message: "需要 refresh token 并支持 PKCE",
      mode: "scenario_walk",
    });

    await streamChunk(page, { kind: "status", content: "正在整理方案…" });
    await expect(page.getByText("正在整理方案…")).toBeVisible();

    await streamChunk(page, { kind: "start", content: "" });
    await streamChunk(page, { kind: "reasoning_delta", content: "分析需求边界" });
    await expect(page.getByText("分析需求边界")).toBeVisible();
    await expect(page.getByText("深度思考中")).toBeVisible();
    await streamChunk(page, { kind: "text_delta", content: "正在生成下一步问题" });
    await expect(page.getByText("正在生成下一步问题")).toBeVisible();

    await doneChunk(page, {
      text: "请确认是否支持 PKCE。",
      choices: [
        {
          id: "C",
          label: "支持 PKCE",
          contract_impact: { section: "scope", text: "使用 PKCE 授权码流" },
        },
        { id: "D", label: "不用 PKCE", contract_impact: null },
      ],
      mode: "scenario_walk",
      reasoning: "已确认范围。",
      convergence_score: 0.8,
      phase: "ready_to_sign",
    });

    await expect(page.getByText("请确认是否支持 PKCE。")).toBeVisible();
    await expect(page.getByText("Pre-flight 就绪")).toBeVisible();
    await expect(page.getByText("80%")).toBeVisible();
    await expect(page.getByText("澄清完成，可签署 Contract")).toBeVisible();
    await expect(input).toBeEnabled();

    const choice = page.getByRole("button", { name: /支持 PKCE/ });
    await choice.click();
    await expect(choice).toBeDisabled();
    await expect(input).toBeDisabled();

    calls = await e2eCalls(page);
    const choiceSend = calls.filter((c) => c.cmd === "send_preflight_message").pop();
    expect(choiceSend?.args.request).toMatchObject({
      session_id: "pf-1",
      message: "支持 PKCE",
      mode: "scenario_walk",
    });
    const addItem = calls.find((c) => c.cmd === "add_contract_item");
    expect(addItem?.args.request).toMatchObject({
      mission_id: "m1",
      section: "scope",
      text: "使用 PKCE 授权码流",
    });
    await expect(page.getByText("使用 PKCE 授权码流")).toBeVisible();

    // Finish the turn created by the choice click, then send with Enter.
    await doneChunk(page, {
      text: "已记录。",
      choices: [],
      convergence_score: 0.9,
      phase: "ready_to_sign",
    });
    await expect(input).toBeEnabled();

    await input.fill("还需要支持退出登录");
    await input.press("Enter");
    await expect(page.getByText("还需要支持退出登录")).toBeVisible();
    calls = await e2eCalls(page);
    const enterSend = calls.filter((c) => c.cmd === "send_preflight_message").pop();
    expect(enterSend?.args.request).toMatchObject({
      message: "还需要支持退出登录",
    });

    await doneChunk(page, { text: "好的。", choices: [], convergence_score: 0.9 });
    await checkLayout(page, WORKSPACE, testInfo, "preflight-after-stream");
  });

  test("switches clarification modes, inserts a divider and sends the mode opener", async ({
    page,
  }, testInfo) => {
    const fx = makePreflightFixtures();
    await installTauriMock(page, fx);
    await openMission(page);

    const devilBtn = page.getByRole("button", { name: "魔鬼代言人" });
    await devilBtn.click();
    await expect(
      page.getByText("── 切换到「魔鬼代言人」模式 ──"),
    ).toBeVisible();
    await expect(devilBtn).toHaveClass(/active/);

    let calls = await e2eCalls(page);
    let sends = calls.filter((c) => c.cmd === "send_preflight_message");
    expect(sends).toHaveLength(1);
    expect(sends[0]!.args.request).toMatchObject({
      session_id: "pf-1",
      message: OPENERS.devils_advocate,
      mode: "devils_advocate",
    });
    await expect(page.getByPlaceholder("输入回复，或点击选项…")).toBeDisabled();

    // Switching to another mode sends that mode's opener.
    await page.getByRole("button", { name: "场景走查" }).click();
    await expect(page.getByText("── 切换到「场景走查」模式 ──")).toBeVisible();
    calls = await e2eCalls(page);
    sends = calls.filter((c) => c.cmd === "send_preflight_message");
    expect(sends).toHaveLength(2);
    expect(sends[1]!.args.request).toMatchObject({
      message: OPENERS.scenario_walk,
      mode: "scenario_walk",
    });

    // Clicking the active mode is a no-op.
    await page.getByRole("button", { name: "场景走查" }).click();
    await page.waitForTimeout(150);
    calls = await e2eCalls(page);
    expect(calls.filter((c) => c.cmd === "send_preflight_message")).toHaveLength(2);

    // A backend mode_switched event updates the active mode button.
    await streamChunk(page, {
      kind: "mode_switched",
      content: JSON.stringify({ mode: "risk_highlighter" }),
    });
    await expect(page.getByRole("button", { name: "风险标记" })).toHaveClass(/active/);
    await expect(page.getByRole("button", { name: "场景走查" })).not.toHaveClass(/active/);

    await doneChunk(page, { text: "好的，继续。", choices: [], convergence_score: 0.7 });
    await expect(page.getByPlaceholder("输入回复，或点击选项…")).toBeEnabled();
    await checkLayout(page, WORKSPACE, testInfo, "preflight-mode-switched");
  });

  test("shows failed message retry, retries, and surfaces stream errors with a dismissible banner", async ({
    page,
  }, testInfo) => {
    const fx = makePreflightFixtures();
    (fx.preflightSessions.m1 as Record<string, unknown>).messages = [
      {
        role: "user",
        content: "帮我澄清登录范围",
        choices: [],
        mode: "scenario_walk",
        failed: true,
        error: "上游超时",
      },
    ];
    await installTauriMock(page, fx);
    await openMission(page);

    await expect(page.getByText("上游超时")).toBeVisible();
    const retry = page.getByRole("button", { name: "重试" });
    await expect(retry).toBeVisible();
    await retry.click();

    // Retry clears the failed marker locally and re-enters streaming.
    await expect(page.getByText("上游超时")).toHaveCount(0);
    await expect(page.getByText("思考中…")).toBeVisible();
    await expect(page.getByPlaceholder("输入回复，或点击选项…")).toBeDisabled();
    const calls = await e2eCalls(page);
    const retryCall = calls.find((c) => c.cmd === "retry_preflight_message");
    expect(retryCall?.args.request).toMatchObject({
      session_id: "pf-1",
      mode: "scenario_walk",
    });

    // The backend clears the failed flag; the error event refreshes the session.
    await page.evaluate(() => {
      const w = window as unknown as {
        __TAURI_E2E__: {
          fixtures: {
            preflightSessions: Record<
              string,
              { messages: Array<Record<string, unknown>> }
            >;
          };
        };
      };
      const msg = w.__TAURI_E2E__.fixtures.preflightSessions.m1!.messages[0]!;
      msg.failed = false;
      delete msg.error;
    });
    await streamChunk(page, { kind: "error", content: "模型配额不足" });

    await expect(page.getByText("模型配额不足")).toBeVisible();
    await expect(page.getByRole("button", { name: "重试" })).toHaveCount(0);
    await expect(page.getByPlaceholder("输入回复，或点击选项…")).toBeEnabled();

    await page.locator(WORKSPACE).getByTitle("关闭").click();
    await expect(page.getByText("模型配额不足")).toHaveCount(0);
    await checkLayout(page, WORKSPACE, testInfo, "preflight-error-dismissed");
  });

  test("send rejection shows the error banner and re-enables input", async ({
    page,
  }) => {
    const fx = makePreflightFixtures();
    fx.responses = { send_preflight_message: { __reject: "网络已断开" } };
    await installTauriMock(page, fx);
    await openMission(page);

    const input = page.getByPlaceholder("输入回复，或点击选项…");
    await input.fill("继续");
    await page.getByTitle("发送").click();

    await expect(page.getByText("网络已断开")).toBeVisible();
    await expect(input).toBeEnabled();
    await expect(page.getByText("继续")).toBeVisible();
    await page.locator(WORKSPACE).getByTitle("关闭").click();
    await expect(page.getByText("网络已断开")).toHaveCount(0);
  });

  test("stream contract_item_added inserts a contract item that can be removed", async ({
    page,
  }, testInfo) => {
    const fx = makePreflightFixtures();
    await installTauriMock(page, fx);
    await openMission(page);

    await streamChunk(page, {
      kind: "contract_item_added",
      content: JSON.stringify({
        id: "ci-stream",
        section: "constraints",
        text: "必须支持离线模式",
        source: "agent",
      }),
    });
    await expect(page.getByText("必须支持离线模式")).toBeVisible();

    const row = page.getByText("必须支持离线模式").locator("..");
    await row.getByTitle("移除").click();
    await expect(page.getByText("必须支持离线模式")).toHaveCount(0);

    const calls = await e2eCalls(page);
    const removeCall = calls.find((c) => c.cmd === "remove_contract_item");
    expect(removeCall?.args.request).toMatchObject({
      mission_id: "m1",
      item_id: "ci-stream",
    });
    await checkLayout(page, WORKSPACE, testInfo, "preflight-item-removed");
  });

  test("contract config cards debounce updates and ignore invalid values", async ({
    page,
  }, testInfo) => {
    const fx = makePreflightFixtures();
    await installTauriMock(page, fx);
    await openMission(page);

    const budget = page.getByText("预算上限", { exact: true }).locator("..").locator("input");
    const quality = page.getByText("质量门槛", { exact: true }).locator("..").locator("input");
    const duration = page.getByText("最大时长", { exact: true }).locator("..").locator("input");

    await expect(budget).toHaveValue("5");
    await expect(quality).toHaveValue("8");
    await expect(duration).toHaveValue("2");

    await budget.fill("12.5");
    await updateContractRequest(page, "budget_usd", 12.5);

    await quality.fill("9");
    await updateContractRequest(page, "quality_threshold", 9);

    await duration.fill("3");
    await updateContractRequest(page, "max_duration_hours", 3);

    // Invalid input never commits.
    let calls = await e2eCalls(page);
    const before = calls.filter((c) => c.cmd === "update_contract_config").length;
    await budget.fill("abc");
    await page.waitForTimeout(750);
    calls = await e2eCalls(page);
    const after = calls.filter((c) => c.cmd === "update_contract_config").length;
    expect(after).toBe(before);
    await checkLayout(page, WORKSPACE, testInfo, "preflight-config-updated");
  });

  test("narrow viewport wraps config cards inside the contract panel", async ({
    page,
  }, testInfo) => {
    const fx = makePreflightFixtures();
    await installTauriMock(page, fx);
    await page.setViewportSize({ width: 900, height: 640 });
    await openMission(page);

    const panel = page.locator('[data-component="ContractPanel"]');
    await expect(panel).toBeVisible();
    const panelBox = await panel.boundingBox();
    expect(panelBox).not.toBeNull();
    const cards = panel.locator("[data-config-card]");
    await expect(cards).toHaveCount(3);
    for (let i = 0; i < 3; i++) {
      const card = cards.nth(i);
      await expect(card).toBeVisible();
      const box = await card.boundingBox();
      expect(box).not.toBeNull();
      expect(box!.x).toBeGreaterThanOrEqual(panelBox!.x - 1);
      expect(box!.x + box!.width).toBeLessThanOrEqual(panelBox!.x + panelBox!.width + 1);
      expect(box!.y + box!.height).toBeLessThanOrEqual(
        (await panel.boundingBox())!.y + (await panel.boundingBox())!.height + 1,
      );
    }
    const overflow = await panel.evaluate((el) => el.scrollWidth - el.clientWidth);
    expect(overflow).toBeLessThanOrEqual(1);
    await checkLayout(page, WORKSPACE, testInfo, "preflight-narrow");
  });

  test("decision timeline expands, lists entries and collapses", async ({
    page,
  }) => {
    const fx = makePreflightFixtures();
    await installTauriMock(page, fx);
    await openMission(page);

    const toggle = page.getByRole("button", { name: /决策时间线/ });
    await expect(toggle).toContainText("2");
    await toggle.click();

    await expect(page.getByText("用户确认使用 GitHub OAuth")).toBeVisible();
    await expect(page.getByText("确认", { exact: true }).first()).toBeVisible();
    await expect(page.getByText("修订登录方案为 GitHub OAuth")).toBeVisible();
    await expect(page.getByText("修订", { exact: true })).toBeVisible();
    await expect(page.getByText("R1")).toBeVisible();
    await expect(page.getByText("维护成本过高")).toBeVisible();

    const calls = await e2eCalls(page);
    const logCall = calls.find((c) => c.cmd === "get_decision_log");
    expect(logCall?.args.request).toMatchObject({ session_id: "pf-1" });

    await toggle.click();
    await expect(page.getByText("用户确认使用 GitHub OAuth")).toHaveCount(0);
  });

  test("decision timeline shows the empty state when there are no entries", async ({
    page,
  }) => {
    const fx = makePreflightFixtures();
    fx.decisions = {};
    await installTauriMock(page, fx);
    await openMission(page);
    await page.getByRole("button", { name: /决策时间线/ }).click();
    await expect(page.getByText("尚无决策记录")).toBeVisible();
  });

  test("removing the last scope item disables signing and empty sections show hints", async ({
    page,
  }, testInfo) => {
    const fx = makePreflightFixtures();
    await installTauriMock(page, fx);
    await openMission(page);

    const signBtn = page.getByRole("button", { name: /签署合同并启动 Swarm/ });
    await expect(signBtn).toBeEnabled();

    await page
      .getByText("支持 GitHub OAuth 登录")
      .locator("..")
      .getByTitle("移除")
      .click();
    await expect(page.getByText("支持 GitHub OAuth 登录")).toHaveCount(0);
    await expect(page.getByText("等待对话确认…")).toBeVisible();
    await expect(signBtn).toBeDisabled();

    await page
      .getByText("不引入新的数据库依赖")
      .locator("..")
      .getByTitle("移除")
      .click();
    await expect(page.getByText("当你选择「你决定」时填充")).toBeVisible();

    const calls = await e2eCalls(page);
    const removes = calls.filter((c) => c.cmd === "remove_contract_item");
    expect(removes).toHaveLength(2);
    expect(removes[0]!.args.request).toMatchObject({ mission_id: "m1", item_id: "ci1" });
    await checkLayout(page, WORKSPACE, testInfo, "preflight-scope-removed");
  });

  test("sign contract shows the planner overlay and advances the mission to DAG", async ({
    page,
  }, testInfo) => {
    const fx = makePreflightFixtures();
    fx.responses = {
      sign_contract: {
        __delayMs: 3000,
        value: { mission_id: "m1", tasks: [], planner_session_id: null },
      },
    };
    await installTauriMock(page, fx);
    await openMission(page);

    await page.getByRole("button", { name: /签署合同并启动 Swarm/ }).click();
    await expect(page.getByText("签署中…")).toBeVisible();
    await expect(page.getByText("Pre-flight 规划器")).toBeVisible();
    await expect(page.getByText("等待会话")).toBeVisible();

    await emitEvent(page, "planner-step", {
      session_id: "ps-1",
      step_no: 1,
      kind: "tool_call",
      tool_name: "read_file",
      tool_args: '{"path":"README.md"}',
    });
    await expect(page.getByText("read_file")).toBeVisible();
    await expect(page.getByText(/#1 TOOL CALL/)).toBeVisible();
    await expect(page.getByText(/参数/)).toBeVisible();

    const collapse = page.getByRole("button", { name: "收起" });
    await collapse.click();
    const expand = page.getByRole("button", { name: "展开" });
    await expect(expand).toBeVisible();
    await expand.click();
    await expect(page.getByRole("button", { name: "收起" })).toBeVisible();

    // Success card appears; mission transitions preflight → planned → DAG stage.
    await expect(page.getByText("Contract 已签署")).toBeVisible();
    await expect(page.getByText("任务规划已生成，点击查看任务 DAG 图。")).toBeVisible();
    await expect(page.getByRole("button", { name: "查看任务图" })).toBeVisible();
    await expect(page.locator('[data-component="MissionDagStage"]')).toBeVisible();
    await expect(
      page.getByRole("navigation", { name: "Mission 阶段" }).getByRole("button", { name: /DAG/ }),
    ).toHaveAttribute("aria-current", "step");

    const calls = await e2eCalls(page);
    const signCall = calls.find((c) => c.cmd === "sign_contract");
    expect(signCall?.args.missionId).toBe("m1");
    await expect
      .poll(async () =>
        (await e2eCalls(page)).filter(
          (c) => c.cmd === "get_mission_detail" && c.args.missionId === "m1",
        ).length,
      )
      .toBeGreaterThanOrEqual(2);

    // Dismiss the completed overlay.
    await page.getByRole("button", { name: "关闭" }).click();
    await expect(page.getByText("Contract 已签署")).toHaveCount(0);
    await checkLayout(page, WORKSPACE, testInfo, "preflight-sign-success");
  });

  test("sign success overlay '查看任务图' jumps to the DAG and dismisses", async ({
    page,
  }) => {
    const fx = makePreflightFixtures();
    await installTauriMock(page, fx);
    await openMission(page);

    await page.getByRole("button", { name: /签署合同并启动 Swarm/ }).click();
    await expect(page.getByText("Contract 已签署")).toBeVisible();
    await page.getByRole("button", { name: "查看任务图" }).click();

    await expect(page.getByText("Contract 已签署")).toHaveCount(0);
    await expect(page.locator('[data-component="MissionDagStage"]')).toBeVisible();
    await expect(page.locator("[data-dag-node]")).toHaveCount(2);
  });

  test("sign failure banner offers retry/abandon and recovers on retry", async ({
    page,
  }) => {
    const fx = makePreflightFixtures();
    fx.responses = { sign_contract: { __reject: "Planner 服务不可用" } };
    await installTauriMock(page, fx);
    await openMission(page);

    const signBtn = page.getByRole("button", { name: /签署合同并启动 Swarm/ });

    // First failure → banner with retry/abandon; abandon clears it.
    await signBtn.click();
    const alert = page.getByRole("alert");
    await expect(alert).toBeVisible();
    await expect(alert).toContainText("Planner 服务不可用");
    await expect(page.getByText("Pre-flight 规划器")).toHaveCount(0);
    await alert.getByRole("button", { name: "忽略" }).click();
    await expect(alert).toHaveCount(0);
    await expect(signBtn).toBeEnabled();

    // Second failure increments attempts and shows the attempts hint.
    await signBtn.click();
    await expect(alert).toContainText("已尝试 2 次");

    // Flip backend to success and retry.
    await setResponses(page, {
      sign_contract: { mission_id: "m1", tasks: [], planner_session_id: null },
    });
    await alert.getByRole("button", { name: "重试" }).click();
    await expect(page.getByText("Contract 已签署")).toBeVisible();
    await expect(page.getByRole("alert")).toHaveCount(0);
  });

  test("signed contracts render read-only", async ({ page }) => {
    const fx = makePreflightFixtures({ signed: true });
    setMissionStatus(fx, "completed");
    await installTauriMock(page, fx);
    await openMission(page);

    const nav = page.getByRole("navigation", { name: "Mission 阶段" });
    await nav.getByRole("button", { name: /澄清/ }).click();

    await expect(page.getByText("任务合同")).toBeVisible();
    await expect(page.getByText("已签署 — 只读")).toBeVisible();
    await expect(page.getByText("支持 GitHub OAuth 登录")).toBeVisible();
    await expect(page.getByTitle("移除")).toHaveCount(0);
    await expect(page.getByRole("button", { name: /签署合同并启动 Swarm/ })).toHaveCount(0);
    for (const label of ["预算上限", "质量门槛", "最大时长"]) {
      const input = page.getByText(label, { exact: true }).locator("..").locator("input");
      await expect(input).toHaveAttribute("readonly", "");
    }
  });

  test("missing contract shows the no-session hint", async ({ page }) => {
    const fx = makePreflightFixtures();
    fx.contracts.m1 = null;
    await installTauriMock(page, fx);
    await openMission(page);
    await expect(
      page.getByText("当前没有进行中的预演会话。请前往「任务」视图发起一次。"),
    ).toBeVisible();
  });
});
