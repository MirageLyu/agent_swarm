import { expect, test } from "@playwright/test";
import { installTauriMock, makeFixtures } from "./support/mock-tauri";
import { e2eCalls, expectShellLayout } from "./support/harness";
import { checkLayout } from "./support/layout";

/**
 * Desktop shell E2E：侧栏导航、项目切换、标题栏主题、命令面板（含快捷键与
 * 广播提示）、独立 MissionComposer 新建 Mission 流程。
 */

test.describe("Desktop shell", () => {
  test("sidebar navigates between thread, mission, insights and settings", async ({
    page,
  }, testInfo) => {
    await installTauriMock(page);
    await page.goto("/");
    const sidebar = page.locator('[data-component="Sidebar"]');

    await expectShellLayout(page, testInfo, "shell-baseline");

    // Mission 项进入 MissionWorkspace
    await sidebar.getByRole("button", { name: /添加 OAuth 登录/ }).click();
    await expect(page.locator('[data-component="MissionWorkspace"]')).toBeVisible();
    await expect(page.getByRole("heading", { name: "添加 OAuth 登录" })).toBeVisible();

    // 回到对话
    await sidebar.getByRole("button", { name: /修复登录流程/ }).click();
    await expect(page.locator('[data-component="ThreadView"]')).toBeVisible();

    // 洞察
    await sidebar.getByRole("button", { name: "洞察" }).click();
    await expect(page.getByRole("heading", { name: "洞察", exact: true })).toBeVisible();
    await expect(page.getByText("成本走势与运行异常的轻量仪表盘。").first()).toBeVisible();

    // 设置
    await sidebar.getByRole("button", { name: "设置" }).click();
    await expect(page.locator('[data-component="SettingsView"]')).toBeVisible();
  });

  test("sidebar creates a new thread and switches to it", async ({ page }) => {
    await installTauriMock(page);
    await page.goto("/");
    const sidebar = page.locator('[data-component="Sidebar"]');

    await sidebar.getByRole("button", { name: /新建对话/ }).click();
    await expect(page.locator('[data-component="ThreadView"]')).toBeVisible();
    await expect(sidebar.getByRole("button", { name: /新对话/ })).toBeVisible();

    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "create_thread")).toBe(true);
  });

  test("titlebar cycles theme and project switcher switches repositories", async ({
    page,
  }, testInfo) => {
    const fx = makeFixtures();
    const baseThread = (fx.threads.p1 as Array<Record<string, unknown>>)[0]!;
    const p2 = {
      id: "p2",
      name: "second-repo",
      repo_path: "/tmp/second",
      main_branch: "main",
      created_at: "2026-12-30T10:00:00Z",
      updated_at: "2026-12-30T10:00:00Z",
    };
    const t2 = {
      ...baseThread,
      id: "t2",
      project_id: "p2",
      title: "第二个对话",
    };
    await installTauriMock(page, {
      projects: [...fx.projects, p2],
      threads: { p1: fx.threads.p1, p2: [t2] },
      messages: {
        ...fx.messages,
        t2: [
          {
            id: "t2m1",
            thread_id: "t2",
            role: "user",
            kind: "text",
            content: "第二个仓库里的消息",
            metadata: "{}",
            created_at: "2026-12-30T10:00:00Z",
          },
        ],
      },
    });
    await page.goto("/");
    const titlebar = page.locator('[data-component="Titlebar"]');

    // 主题循环 system → light → dark → system
    await expect(page.getByTitle("Theme: system")).toBeVisible();
    await page.getByTitle("Theme: system").click();
    await expect(page.getByTitle("Theme: light")).toBeVisible();
    await page.getByTitle("Theme: light").click();
    await expect(page.getByTitle("Theme: dark")).toBeVisible();
    await page.getByTitle("Theme: dark").click();
    await expect(page.getByTitle("Theme: system")).toBeVisible();

    // 项目切换器菜单
    await titlebar.getByRole("button", { name: /agent_swarm/ }).click();
    const menu = page.getByRole("menu");
    await expect(menu).toBeVisible();
    await expect(menu.getByRole("menuitem", { name: /second-repo/ })).toBeVisible();
    await expect(menu.getByRole("menuitem", { name: /打开仓库…/ })).toBeVisible();
    await checkLayout(page, '[data-component="Shell"]', testInfo, "shell-project-menu");

    await menu.getByRole("menuitem", { name: /second-repo/ }).click();
    await expect(menu).toHaveCount(0);
    await expect(titlebar.getByText("second-repo")).toBeVisible();
    await expect(page.getByText("第二个仓库里的消息")).toBeVisible();
  });

  test("opens a new repository from the project switcher", async ({ page }) => {
    await installTauriMock(page, {
      responses: { "plugin:dialog|open": "/tmp/other-repo" },
    });
    await page.goto("/");
    const titlebar = page.locator('[data-component="Titlebar"]');

    await titlebar.getByRole("button", { name: /agent_swarm/ }).click();
    await page.getByRole("menuitem", { name: /打开仓库…/ }).click();

    await expect(titlebar.getByText("new-repo")).toBeVisible();
    const calls = await e2eCalls(page);
    expect(
      calls.some(
        (c) =>
          c.cmd === "get_or_create_project_for_repo" &&
          JSON.stringify(c.args).includes("/tmp/other-repo"),
      ),
    ).toBe(true);
  });

  test("command palette filters commands, toggles theme and starts new thread", async ({
    page,
  }) => {
    await installTauriMock(page);
    await page.goto("/");

    // 通过标题栏按钮打开
    await page.getByTitle(/命令面板/).click();
    const palette = page.locator('[data-component="CommandPalette"]');
    const input = page.getByPlaceholder("搜索命令…");
    await expect(input).toBeVisible();
    await expect(palette.getByText("新建对话")).toBeVisible();
    await expect(palette.getByText("新建任务")).toBeVisible();
    await expect(palette.getByText("发送提示")).toBeVisible();
    await expect(palette.getByText("切换到 对话")).toBeVisible();
    await expect(palette.getByText("切换到 工作区")).toBeVisible();
    await expect(palette.getByText("切换到 设置")).toBeVisible();

    // 模糊过滤：无结果
    await input.fill("zzzz");
    await expect(palette.getByText("无结果")).toBeVisible();

    // 过滤到设置并执行
    await input.fill("设置");
    await expect(palette.getByText("切换到 设置")).toBeVisible();
    await input.press("Enter");
    await expect(page.getByText("搜索命令…")).toHaveCount(0);
    await expect(page.locator('[data-component="SettingsView"]')).toBeVisible();

    // Cmd/Ctrl+K 打开，Escape 关闭
    await page.keyboard.press("Control+k");
    await expect(page.getByPlaceholder("搜索命令…")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByPlaceholder("搜索命令…")).toHaveCount(0);

    // 命令面板「新建对话」触发创建线程
    await page.getByTitle(/命令面板/).click();
    await page.locator('[data-component="CommandPalette"]').getByText("新建对话").click();
    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "create_thread")).toBe(true);
    await expect(page.locator('[data-component="ThreadView"]')).toBeVisible();
  });

  test("command palette broadcasts breadcrumb note to the running mission", async ({
    page,
  }) => {
    const fx = makeFixtures();
    const running = {
      ...(fx.missions as Array<Record<string, unknown>>)[0]!,
      status: "running",
    };
    await installTauriMock(page, { missions: [running] });
    await page.goto("/");

    await page.getByTitle(/命令面板/).click();
    const palette = page.locator('[data-component="CommandPalette"]');
    await palette.getByText("发送提示").click();
    const input = page.getByPlaceholder("输入要广播给所有运行中 Agent 的提示…");
    await expect(input).toBeVisible();
    await expect(
      page.getByText("按 ⏎ 广播给「添加 OAuth 登录」中所有运行中的 Agent，Esc 返回。"),
    ).toBeVisible();

    // Esc 退回命令列表
    await input.press("Escape");
    await expect(page.getByPlaceholder("搜索命令…")).toBeVisible();
    await palette.getByText("发送提示").click();

    const breadcrumb = page.getByPlaceholder("输入要广播给所有运行中 Agent 的提示…");
    await breadcrumb.fill("注意保持 API 兼容");
    await breadcrumb.press("Enter");

    await expect(page.getByPlaceholder("搜索命令…")).toHaveCount(0);
    const calls = await e2eCalls(page);
    const inject = calls.find((c) => c.cmd === "inject_mission_note");
    expect(JSON.stringify(inject)).toContain("注意保持 API 兼容");
    expect(JSON.stringify(inject)).toContain("m1");
  });

  test("sidebar + opens MissionComposer and creates a mission with repo picker", async ({
    page,
  }, testInfo) => {
    await installTauriMock(page);
    await page.goto("/");
    const sidebar = page.locator('[data-component="Sidebar"]');

    await sidebar.getByRole("button", { name: "新建任务" }).click();
    const dialog = page.getByRole("dialog", { name: "新建 Mission" });
    await expect(dialog).toBeVisible();
    await expect(
      dialog.getByText("描述目标。Swarm 会澄清需求、规划 DAG 并并发执行。"),
    ).toBeVisible();
    await expect(dialog.getByText("0 / 2000")).toBeVisible();

    const create = dialog.getByRole("button", { name: "创建 Mission" });
    await expect(create).toBeDisabled();
    const prompt = dialog.locator("#mission-composer-prompt");
    await prompt.fill("为项目增加深色模式");
    await expect(dialog.getByText("9 / 2000")).toBeVisible();
    await expect(dialog.getByText("当前项目：agent_swarm")).toBeVisible();

    // 选择其他目录：未选时禁止创建
    await dialog.getByRole("radio", { name: /选择其他目录…/ }).check();
    await expect(dialog.getByText("尚未选择目录")).toBeVisible();
    await expect(create).toBeDisabled();
    await dialog.getByRole("button", { name: "选择目录…" }).click();
    await expect(dialog.getByText("/tmp/agent_swarm").last()).toBeVisible();
    await expect(create).toBeEnabled();
    await checkLayout(page, '[data-component="Shell"]', testInfo, "shell-mission-composer");

    await create.click();
    await expect(page.locator('[data-component="MissionWorkspace"]')).toBeVisible();
    await expect(page.getByRole("heading", { name: "新任务", level: 1 })).toBeVisible();

    const calls = await e2eCalls(page);
    const createCall = calls.find((c) => c.cmd === "create_mission_from_composer");
    expect(createCall).toBeTruthy();
    expect(JSON.stringify(createCall)).toContain("为项目增加深色模式");
    expect(JSON.stringify(createCall)).toContain("/tmp/agent_swarm");
  });

  test("MissionComposer validates empty prompt and closes with cancel/Escape", async ({
    page,
  }) => {
    await installTauriMock(page);
    await page.goto("/");
    const sidebar = page.locator('[data-component="Sidebar"]');

    await sidebar.getByRole("button", { name: "新建任务" }).click();
    let dialog = page.getByRole("dialog", { name: "新建 Mission" });
    await expect(dialog).toBeVisible();
    await dialog.getByRole("button", { name: "取消" }).click();
    await expect(dialog).toHaveCount(0);

    await sidebar.getByRole("button", { name: "新建任务" }).click();
    dialog = page.getByRole("dialog", { name: "新建 Mission" });
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);

    await sidebar.getByRole("button", { name: "新建任务" }).click();
    dialog = page.getByRole("dialog", { name: "新建 Mission" });
    await dialog.locator("#mission-composer-prompt").fill("   ");
    await expect(dialog.getByRole("button", { name: "创建 Mission" })).toBeDisabled();
  });
});
