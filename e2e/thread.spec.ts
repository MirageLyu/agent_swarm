import { expect, test, type Page, type TestInfo } from "@playwright/test";
import { installTauriMock, type TauriMockFixtures } from "./support/mock-tauri";
import { makeApproval, makeHandoff } from "./support/factories";
import { checkLayout } from "./support/layout";

/**
 * Thread view E2E：真实 Chromium 渲染 + mock Tauri IPC。
 *
 * 覆盖单 Thread 主线：历史渲染、composer 发送、Thread 级模型/profile/权限设置、
 * 工作区 diff 面板、终端入口、Promote to Mission、流式 live、Mission 运行中
 * banner + 内联审批 + handoff 结果卡、错误恢复、无项目/无对话空态。
 */

interface E2E {
  calls: Array<{ cmd: string; args: Record<string, unknown> }>;
  emit: (event: string, payload: unknown) => void;
  fixtures: TauriMockFixtures;
  setFixture: (key: string, value: unknown) => void;
  resetCalls: () => void;
}

async function boot(page: Page, overrides: Partial<TauriMockFixtures> = {}) {
  await installTauriMock(page, overrides);
}

function e2eCalls(page: Page) {
  return page.evaluate(() => {
    const w = window as unknown as { __TAURI_E2E__: E2E };
    return w.__TAURI_E2E__.calls;
  });
}

function emitEvent(page: Page, event: string, payload: unknown) {
  return page.evaluate(
    ([name, data]) => {
      const w = window as unknown as { __TAURI_E2E__: E2E };
      w.__TAURI_E2E__.emit(name, data);
    },
    [event, payload] as const,
  );
}

async function expectShellLayout(page: Page, testInfo: TestInfo, name: string) {
  await expect(page.locator('[data-component="Titlebar"]')).toBeVisible();
  await expect(page.locator('[data-component="Sidebar"]')).toBeVisible();
  await expect(page.locator('[data-component="Main"]')).toBeVisible();
  return checkLayout(page, '[data-component="Shell"]', testInfo, name);
}

test.describe("Thread view", () => {
  test("renders history, composer and thread settings with sane layout", async ({
    page,
  }, testInfo) => {
    await boot(page);
    await page.goto("/");

    await expectShellLayout(page, testInfo, "thread-baseline");

    await expect(page.getByText("帮我看看登录流程为什么偶尔失败。")).toBeVisible();
    await expect(page.getByText("已定位到会话过期判断的竞态，已补充测试。")).toBeVisible();

    const model = page.getByLabel("模型");
    await expect(model).toHaveValue("default");
    await expect(page.getByLabel("Thread profile")).toHaveValue("");
    await expect(page.getByLabel("工具权限策略")).toHaveValue("");
    await expect(page.getByPlaceholder("向这个仓库提问…")).toBeVisible();
    await expect(page.getByRole("button", { name: "发送" })).toBeDisabled();
  });

  test("composer sends a message and shows the assistant reply", async ({ page }) => {
    await boot(page);
    await page.goto("/");

    const input = page.getByPlaceholder("向这个仓库提问…");
    await input.fill("把按钮改成蓝色");
    await expect(page.getByRole("button", { name: "发送" })).toBeEnabled();
    await input.press("Enter");

    await expect(page.getByText("把按钮改成蓝色")).toBeVisible();
    await expect(page.getByText("收到，已处理你的请求。")).toBeVisible();
    // session hint 显示 resume
    await expect(page.getByText("已恢复会话")).toBeVisible();

    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "send_thread_message")).toBe(true);
  });

  test("updates thread model, profile and permission policy", async ({ page }) => {
    await boot(page);
    await page.goto("/");

    const model = page.getByLabel("模型");
    await model.fill("deepseek-v4");
    await model.blur();
    await expect(model).toHaveValue("deepseek-v4");

    const profile = page.getByLabel("Thread profile");
    await expect(profile.locator("option")).toHaveCount(3);
    await profile.selectOption("coding");
    await expect(profile).toHaveValue("coding");

    const policy = page.getByLabel("工具权限策略");
    await policy.selectOption("auto_allow");
    await expect(policy).toHaveValue("auto_allow");

    const calls = await e2eCalls(page);
    const updates = calls.filter((c) => c.cmd === "update_thread_settings");
    expect(updates.length).toBeGreaterThanOrEqual(3);
    const body = JSON.stringify(updates);
    expect(body).toContain("deepseek-v4");
    expect(body).toContain("profile");
    expect(body).toContain("coding");
    expect(body).toContain("permission_policy");
    expect(body).toContain("auto_allow");
  });

  test("toggle working tree diff panel, close it and open terminal", async ({
    page,
  }, testInfo) => {
    await boot(page);
    await page.goto("/");

    await page.getByRole("button", { name: "变更" }).click();
    const diffPanel = page.locator('[data-component="ThreadDiffPanel"]');
    await expect(diffPanel).toBeVisible();
    await expect(diffPanel.getByText("工作区改动")).toBeVisible();
    await expect(diffPanel.getByText("src/auth/oauth.rs").first()).toBeVisible();
    await checkLayout(page, '[data-component="Shell"]', testInfo, "thread-diff-open");
    const callsBefore = await e2eCalls(page);
    expect(callsBefore.some((c) => c.cmd === "get_project_diff")).toBe(true);

    await diffPanel.getByRole("button", { name: "关闭" }).click();
    await expect(diffPanel).toHaveCount(0);

    await page.getByRole("button", { name: "终端" }).click();
    const calls = await e2eCalls(page);
    const term = calls.find((c) => c.cmd === "open_in_terminal");
    expect(term).toBeTruthy();
    expect(JSON.stringify(term)).toContain("/tmp/agent_swarm");
  });

  test("promotes the thread to a mission from the composer", async ({ page }, testInfo) => {
    await boot(page);
    await page.goto("/");

    await page.getByRole("button", { name: "升级为 Mission" }).click();
    const composer = page.getByRole("dialog", { name: "新建 Mission" });
    await expect(composer).toBeVisible();
    await expect(composer.getByText("把当前对话升级为一个有界 Mission，结果会回到这个对话。")).toBeVisible();
    const prompt = composer.locator("#mission-composer-prompt");
    await expect(prompt).toHaveValue("帮我看看登录流程为什么偶尔失败。");
    await checkLayout(page, '[data-component="Shell"]', testInfo, "thread-promote-composer");

    await composer.getByRole("button", { name: "创建 Mission" }).click();
    await expect(page.locator('[data-component="MissionWorkspace"]')).toBeVisible();
    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "promote_thread_to_mission")).toBe(true);
  });

  test("renders streamed deltas and tool events as live timeline", async ({ page }) => {
    await boot(page);
    await page.goto("/");

    await emitEvent(page, "thread-stream", {
      thread_id: "t1",
      message_id: "msg-live-1",
      kind: "text_delta",
      content: "正在检查 session.ts…",
    });
    await expect(page.getByText("正在检查 session.ts…")).toBeVisible();

    await emitEvent(page, "thread-stream", {
      thread_id: "t1",
      message_id: "msg-live-1",
      kind: "reasoning_delta",
      content: "先读文件再判断",
    });
    await expect(page.getByText("先读文件再判断")).toBeVisible();

    await emitEvent(page, "thread-stream", {
      thread_id: "t1",
      message_id: "msg-live-1",
      kind: "tool_use",
      content: JSON.stringify({
        id: "call-1",
        name: "read_file",
        input: { path: "src/auth/session.ts" },
      }),
    });
    await expect(page.getByText("工具 · read_file")).toBeVisible();

    await emitEvent(page, "thread-stream", {
      thread_id: "t1",
      message_id: "msg-live-1",
      kind: "tool_result",
      content: JSON.stringify({
        tool_name: "read_file",
        content: "export function isExpired() {}",
        is_error: false,
      }),
    });
    await expect(page.getByText("结果 · read_file")).toBeVisible();
  });

  test("shows active mission banner, inline approvals and handoff card", async ({
    page,
  }, testInfo) => {
    const artifact = makeHandoff();
    const runningMission = {
      id: "m1",
      title: "添加 OAuth 登录",
      description: "为桌面端增加 OAuth 登录并补充测试",
      status: "running",
      total_cost_usd: 1.25,
      created_at: "2026-12-30T10:00:00Z",
      task_count: 2,
      completed_count: 1,
    };
    await boot(page, {
      threads: {
        p1: [
          {
            id: "t1",
            project_id: "p1",
            title: "OAuth 登录改造",
            kind: "user",
            mission_id: null,
            acp_session_id: "sess-1",
            profile: null,
            model: "default",
            permission_policy: null,
            status: "mission_active",
            active_mission_id: "m1",
            last_activity_at: "2026-12-30T10:00:00Z",
            archived: false,
            created_at: "2026-12-30T10:00:00Z",
            updated_at: "2026-12-30T10:00:00Z",
          },
        ],
      },
      messages: {
        t1: [
          {
            id: "tm1",
            thread_id: "t1",
            role: "user",
            kind: "text",
            content: "帮我看看登录流程为什么偶尔失败。",
            metadata: "{}",
            created_at: "2026-12-30T10:00:00Z",
          },
          {
            id: "tm-handoff",
            thread_id: "t1",
            role: "system",
            kind: "handoff",
            content: "Mission handed off",
            metadata: JSON.stringify({ artifact_id: "artifact-1", mission_id: "m1" }),
            created_at: "2026-12-30T10:05:00Z",
          },
        ],
      },
      handoffs: {
        t1: [
          {
            id: "hd-1",
            thread_id: "t1",
            mission_id: "m1",
            schema_version: 1,
            artifact_json: JSON.stringify(artifact),
            injected_message_id: "tm-handoff",
            created_at: "2026-12-30T10:05:00Z",
          },
        ],
      },
      approvals: [
        makeApproval({
          id: "ap-tool-1",
          mission_id: "m1",
          kind: "tool",
          title: "运行 shell: npm test",
          payload: JSON.stringify({
            tool_name: "bash",
            summary: "npm test",
          }),
        }),
        makeApproval({
          id: "ap-esc-1",
          mission_id: "m1",
          kind: "escalation",
          title: "升级为后续 Mission？",
        }),
      ],
      missions: [runningMission],
      missionDetails: {
        m1: {
          mission: runningMission,
          tasks: [],
          dependencies: [],
        },
      },
    });
    await page.goto("/");

    // Mission 运行中 banner + 进度
    const banner = page.locator('[data-component="ThreadView"]');
    await expect(banner.getByText(/Mission「添加 OAuth 登录」进行中/)).toBeVisible();
    await expect(banner.getByText("运行中 · 1/2 个任务")).toBeVisible();
    await expect(page.getByRole("button", { name: "打开 Mission" })).toBeVisible();
    // composer 路由提示
    await expect(page.getByPlaceholder("给运行中的 Mission 补充提示…")).toBeVisible();
    await expect(page.getByText("Mission 运行中 —— 你的消息会作为提示注入。")).toBeVisible();

    // 内联审批 tray（按 mission 过滤，显示 2 条）
    const tray = page.locator('[data-component="ThreadApprovals"]');
    await expect(tray).toBeVisible();
    await expect(tray.getByText("待审批（2）")).toBeVisible();
    await expect(tray.getByText("运行 shell: npm test")).toBeVisible();
    await expect(tray.getByText("升级为后续 Mission？")).toBeVisible();
    await expect(tray.locator('[data-kind="tool"]')).toBeVisible();
    await expect(tray.locator('[data-kind="escalation"]')).toBeVisible();
    await checkLayout(page, '[data-component="Shell"]', testInfo, "thread-mission-active");

    // Handoff 结果卡
    const resultCard = page.locator('[data-artifact-id="artifact-1"]');
    await expect(resultCard).toBeVisible();
    await expect(resultCard.getByText("添加 OAuth 登录")).toBeVisible();
    await expect(resultCard.getByText("已完成 OAuth 登录实现并通过全部测试。")).toBeVisible();
    await expect(resultCard.getByText("成功")).toBeVisible();
    await expect(resultCard.getByText("变更已合并")).toBeVisible();
    await expect(resultCard.getByText("1 个未解决缺陷")).toBeVisible();
    await expect(resultCard.getByRole("button", { name: "查看报告" })).toBeVisible();

    // 点击打开 Mission → 进入 MissionWorkspace
    await page.getByRole("button", { name: "打开 Mission" }).click();
    await expect(page.locator('[data-component="MissionWorkspace"]')).toBeVisible();
  });

  test("resumes a failed session from the error banner", async ({ page }) => {
    await boot(page, {
      threads: {
        p1: [
          {
            id: "t1",
            project_id: "p1",
            title: "修复登录流程",
            kind: "user",
            mission_id: null,
            acp_session_id: "sess-1",
            profile: null,
            model: "default",
            permission_policy: null,
            status: "error",
            active_mission_id: null,
            last_activity_at: "2026-12-30T10:00:00Z",
            archived: false,
            created_at: "2026-12-30T10:00:00Z",
            updated_at: "2026-12-30T10:00:00Z",
          },
        ],
      },
    });
    await page.goto("/");

    await expect(page.getByText("上一轮执行失败，可恢复会话继续。")).toBeVisible();
    await page.getByRole("button", { name: "恢复会话" }).click();

    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "resume_thread_session")).toBe(true);
  });

  test("handles project-less onboarding and creates a new thread", async ({ page }, testInfo) => {
    await boot(page, { projects: [], threads: {}, messages: {} });
    await page.goto("/");

    await expect(page.getByText("先打开一个仓库")).toBeVisible();
    await checkLayout(page, '[data-component="Shell"]', testInfo, "thread-no-project");
    await page.getByRole("button", { name: "打开仓库…" }).click();

    await expect(page.getByText("还没有对话")).toBeVisible();
    await page.getByRole("button", { name: "新建对话", exact: true }).click();

    await expect(page.locator('[data-component="ThreadView"]')).toBeVisible();
    await expect(page.getByPlaceholder("向这个仓库提问…")).toBeVisible();
    await expect(page.getByText("发一条消息开始对话。")).toBeVisible();

    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "get_or_create_project_for_repo")).toBe(true);
    expect(calls.some((c) => c.cmd === "create_thread")).toBe(true);
    await checkLayout(page, '[data-component="Shell"]', testInfo, "thread-after-create");
  });

  test("approval center drawer renders approval cards and resolves with reject note", async ({
    page,
  }) => {
    await boot(page, {
      approvals: [
        makeApproval({ id: "ap-tool-1", kind: "tool", title: "运行 shell: rm -rf dist" }),
        makeApproval({ id: "ap-fetch-1", kind: "fetch", title: "抓取 OAuth 文档" }),
        makeApproval({ id: "ap-esc-1", kind: "escalation" }),
      ],
    });
    await page.goto("/");

    const toggle = page.getByRole("button", { name: /审批/ });
    await expect(toggle).toBeVisible();
    await toggle.click();

    const drawer = page.getByRole("dialog", { name: "审批队列" });
    await expect(drawer).toBeVisible();
    await expect(drawer.getByText("运行 shell: rm -rf dist")).toBeVisible();
    await expect(drawer.getByText("抓取 OAuth 文档")).toBeVisible();
    await expect(drawer.locator('[data-kind="escalation"]')).toBeVisible();

    // 拒绝 tool 审批 → 打开原因弹窗 → 填备注确认
    const toolCard = drawer.locator('[data-kind="tool"]');
    await toolCard.getByRole("button", { name: "拒绝" }).click();
    const rejectDialog = page.getByRole("dialog", { name: "拒绝审批" });
    await expect(rejectDialog).toBeVisible();
    await rejectDialog.locator("#reject-note").fill("别删 dist，先跑测试");
    await rejectDialog.getByRole("button", { name: "拒绝" }).click();
    await expect(rejectDialog).toHaveCount(0);
    await expect(toolCard).toHaveCount(0);

    // 批准 escalation
    const escCard = drawer.locator('[data-kind="escalation"]');
    await escCard.getByRole("button", { name: "批准" }).click();
    await expect(escCard).toHaveCount(0);

    const calls = await e2eCalls(page);
    const resolves = calls.filter((c) => c.cmd === "resolve_approval");
    expect(resolves.length).toBe(2);
    const rejected = resolves.find(
      (c) => (c.args.request as { decision?: string })?.decision === "rejected",
    );
    expect(JSON.stringify(rejected)).toContain("别删 dist");
    expect(
      resolves.some((c) => (c.args.request as { decision?: string })?.decision === "approved"),
    ).toBe(true);
  });
});
