import { expect, test, type Page } from "@playwright/test";
import { installTauriMock, type TauriMockFixtures } from "./support/mock-tauri";
import { checkLayout } from "./support/layout";

/**
 * Settings view E2E：模型连接、API 密钥、运行时限制、返工/缓存、审批策略、
 * 语言切换、诊断导出、开发者选项与布局校验。
 */

interface E2E {
  calls: Array<{ cmd: string; args: Record<string, unknown> }>;
  fixtures: TauriMockFixtures;
}

function e2eCalls(page: Page) {
  return page.evaluate(() => (window as unknown as { __TAURI_E2E__: E2E }).__TAURI_E2E__.calls);
}

async function openSettings(page: Page, overrides: Partial<TauriMockFixtures> = {}) {
  await installTauriMock(page, overrides);
  await page.goto("/");
  await page.getByRole("button", { name: "设置" }).click();
  await expect(page.locator('[data-component="SettingsView"]')).toBeVisible();
}

test.describe("Settings view", () => {
  test("renders all settings sections with sane layout", async ({ page }, testInfo) => {
    await openSettings(page);

    await expect(page.getByRole("heading", { name: "设置", exact: true })).toBeVisible();
    for (const section of [
      "LLM 供应商",
      "API 密钥",
      "Agent",
      "CodeAgentCLI 运行时",
      "返工闭环与共享探查",
      "输出 Token 预算",
      "跨模型 Fallback",
      "审批策略",
      "语言",
      "诊断",
      "开发者选项",
    ]) {
      await expect(page.getByRole("heading", { name: section, exact: true })).toBeVisible();
    }
    await expect(page.locator("#settings-provider")).toHaveValue("codeagentcli");
    await expect(page.locator("#settings-base-url")).toHaveValue("https://api.example.com/v1");
    await expect(page.locator("#settings-model")).toHaveValue("default");
    await checkLayout(page, '[data-component="Shell"]', testInfo, "settings-baseline");
  });

  test("provider preset, test connection, dirty save and discard", async ({ page }) => {
    await openSettings(page);

    await page.getByRole("button", { name: /^DeepSeek 官方 API/ }).click();
    await expect(page.locator("#settings-provider")).toHaveValue("deepseek");
    await expect(page.locator("#settings-base-url")).toHaveValue("https://api.deepseek.com");
    await expect(page.locator("#settings-model")).toHaveValue("deepseek-v4-flash");
    await expect(page.getByRole("button", { name: /^DeepSeek 官方 API/ })).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    // 无效 Base URL：显示错误并禁用保存/测试
    const baseUrl = page.locator("#settings-base-url");
    await baseUrl.fill("not-a-url");
    await expect(page.getByText("请输入以 http:// 或 https:// 开头的有效地址。")).toHaveCount(2);
    await expect(page.getByRole("button", { name: "测试连接", exact: true })).toBeDisabled();
    await expect(page.getByRole("button", { name: "保存配置", exact: true })).toBeDisabled();
    await baseUrl.fill("https://api.deepseek.com");

    // 测试连接
    await page.getByRole("button", { name: "测试连接", exact: true }).click();
    await expect(page.getByRole("status")).toContainText(
      "连接成功 · 123 ms · 输入 5 / 输出 1 tokens",
    );
    await expect(page.getByText("回复：pong")).toBeVisible();
    let calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "test_llm_connection")).toBe(true);

    // 放弃更改恢复到后端配置
    await expect(page.getByText("有未保存的更改")).toBeVisible();
    await page.getByRole("button", { name: "放弃更改", exact: true }).click();
    await expect(page.locator("#settings-provider")).toHaveValue("codeagentcli");
    await expect(page.locator("#settings-base-url")).toHaveValue("https://api.example.com/v1");
    await expect(page.getByText("有未保存的更改")).toHaveCount(0);

    // 再次选择预设并保存
    await page.getByRole("button", { name: /^DeepSeek 官方 API/ }).click();
    await expect(page.getByText("有未保存的更改")).toBeVisible();
    await page.getByRole("button", { name: "保存配置", exact: true }).click();
    await expect(page.getByText("配置已保存。新值在下一次 Agent 运行时生效。")).toBeVisible();
    await expect(page.locator("#settings-provider")).toHaveValue("deepseek");
    await expect(page.locator("#settings-model")).toHaveValue("deepseek-v4-flash");

    calls = await e2eCalls(page);
    const update = calls.find((c) => c.cmd === "update_config");
    expect(JSON.stringify(update)).toContain("deepseek");
  });

  test("rejects invalid base URL without calling test or save", async ({ page }) => {
    await openSettings(page);
    await page.locator("#settings-base-url").fill("ftp://example.com");
    await expect(page.getByText("请输入以 http:// 或 https:// 开头的有效地址。").first()).toBeVisible();
    await expect(page.getByRole("button", { name: "测试连接", exact: true })).toBeDisabled();
    await expect(page.getByRole("button", { name: "保存配置", exact: true })).toBeDisabled();
  });

  test("saves API key with show/hide toggle", async ({ page }) => {
    await openSettings(page);

    const keyInput = page.locator("#settings-api-key");
    await expect(keyInput).toHaveAttribute("type", "password");
    await page.getByRole("button", { name: "显示", exact: true }).click();
    await expect(keyInput).toHaveAttribute("type", "text");
    await page.getByRole("button", { name: "隐藏", exact: true }).click();
    await expect(keyInput).toHaveAttribute("type", "password");

    await keyInput.fill("sk-test-123456");
    await page.getByRole("button", { name: "保存密钥", exact: true }).click();
    await expect(page.getByRole("status").filter({ hasText: "API 密钥已保存" })).toBeVisible();
    await expect(keyInput).toHaveValue("");
    await expect(page.getByText("已配置")).toBeVisible();

    const calls = await e2eCalls(page);
    const saved = calls.find((c) => c.cmd === "set_api_key");
    expect(JSON.stringify(saved)).toContain("sk-test-123456");
  });

  test("persists runtime, rework, cache, approval policy and developer options", async ({
    page,
  }) => {
    await openSettings(page, {
      cacheStats: {
        totalEntries: 4,
        toolMemos: 2,
        pitfalls: 1,
        envFacts: 1,
        totalHits: 9,
        bytesSaved: 2048,
      },
    });

    // Runtime 二进制路径（blur 提交）
    const binary = page.locator("#settings-codeagent-binary");
    await binary.fill("/opt/codeagentcli");
    await binary.blur();

    // Rework 开关与数字（blur 提交）
    const rework = page.locator('[data-component="ReworkSection"]');
    const groups = rework.locator('[role="radiogroup"]');
    await expect(groups.nth(0).getByRole("radio", { name: "启用" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    await groups.nth(0).getByRole("radio", { name: "关闭" }).click();
    await expect(groups.nth(0).getByRole("radio", { name: "关闭" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    const numbers = rework.locator('input[type="number"]');
    await numbers.nth(0).fill("12");
    await numbers.nth(0).blur();
    await expect(numbers.nth(0)).toHaveValue("12");
    await numbers.nth(1).fill("2");
    await numbers.nth(1).blur();
    await expect(numbers.nth(1)).toHaveValue("2");
    await groups.nth(1).getByRole("radio", { name: "仅手动" }).click();
    await groups.nth(2).getByRole("radio", { name: "关闭" }).click();
    // 无选中 mission 时显示引导文案
    await expect(rework.getByText("选中一个 mission 才能看到它的缓存。")).toBeVisible();

    // Approval policy 编辑 + 保存
    const policy = page.locator('[data-component="ApprovalPolicySection"]');
    const policyNumbers = policy.locator('input[type="number"]');
    await policyNumbers.nth(0).fill("420");
    const textareas = policy.locator("textarea");
    await textareas.nth(0).fill("package.json\nsrc-tauri/tauri.conf.json");
    await textareas.nth(1).fill("rm\ngit push");
    await policyNumbers.nth(1).fill("0.6");
    await policyNumbers.nth(2).fill("200");
    await policy.getByRole("button", { name: "保存", exact: true }).click();
    await expect(policy.getByText("策略已保存")).toBeVisible();
    await expect(policyNumbers.nth(0)).toHaveValue("420");
    await expect(textareas.nth(0)).toHaveValue("package.json\nsrc-tauri/tauri.conf.json");

    // Developer：显式 merge 节点 → 启用 verify command
    const developer = page.locator('[data-component="DeveloperSection"]');
    const devGroups = developer.locator('[role="radiogroup"]');
    await devGroups.nth(0).getByRole("radio", { name: "On" }).click();
    await expect(devGroups.nth(0).getByRole("radio", { name: "On" })).toHaveAttribute("aria-checked", "true");
    await expect(devGroups.nth(0).getByRole("radio", { name: "On" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    await devGroups.nth(1).getByRole("radio", { name: "允许（已审计）" }).click();
    await expect(devGroups.nth(1).getByRole("radio", { name: "允许（已审计）" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    await devGroups.nth(2).getByRole("radio", { name: "用显式 merge agent" }).click();
    const verify = developer.locator("#settings-merge-verify-command");
    await expect(verify).toBeEnabled();
    await verify.fill("pnpm test");
    await verify.blur();

    const calls = await e2eCalls(page);
    const updates = calls.filter((c) => c.cmd === "update_config");
    const serialized = JSON.stringify(updates);
    expect(serialized).toContain("codeagent_binary");
    expect(serialized).toContain("/opt/codeagentcli");
    expect(serialized).toContain("enable_rework_loop");
    expect(serialized).toContain("max_total_rework_waves");
    expect(serialized).toContain("max_iterations_per_task");
    expect(serialized).toContain("rework_auto_trigger_evaluator");
    expect(serialized).toContain("enable_exploration_cache");
    expect(serialized).toContain("allow_command_hooks");
    expect(serialized).toContain("enable_explicit_merge_node");
    expect(serialized).toContain("merge_verify_command");
    expect(serialized).toContain("pnpm test");

    const policyCalls = calls.filter((c) => c.cmd === "update_approval_policy");
    expect(policyCalls.length).toBe(1);
    const policyBody = JSON.stringify(policyCalls[0]);
    expect(policyBody).toContain("420");
    expect(policyBody).toContain("src-tauri/tauri.conf.json");
    expect(policyBody).toContain("git push");
  });

  test("clears exploration cache for the selected mission", async ({ page }) => {
    await installTauriMock(page, {
      cacheStats: {
        totalEntries: 4,
        toolMemos: 2,
        pitfalls: 1,
        envFacts: 1,
        totalHits: 9,
        bytesSaved: 2048,
      },
    });
    await page.goto("/");
    // 先在侧栏选中一个 Mission，ReworkSection 才有 mission 维度缓存统计
    await page.getByRole("button", { name: /添加 OAuth 登录/ }).click();
    await page.getByRole("button", { name: "设置" }).click();

    const rework = page.locator('[data-component="ReworkSection"]');
    await expect(
      rework.getByText(
        "共 4 条——工具结果 2 条，坑 1 条，环境事实 1 条。累计命中 9 次，省下约 2 KB 的重复输出。",
      ),
    ).toBeVisible();
    const clear = rework.getByRole("button", { name: "清空缓存" });
    await expect(clear).toBeEnabled();
    await clear.click();
    await expect(
      rework.getByText(
        "共 0 条——工具结果 0 条，坑 0 条，环境事实 0 条。累计命中 0 次，省下约 0 KB 的重复输出。",
      ),
    ).toBeVisible();
    await expect(clear).toBeDisabled();

    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "clear_exploration_cache")).toBe(true);
  });

  test("switches language between Chinese and English", async ({ page }) => {
    await openSettings(page);
    const language = page.locator('[data-component="LanguageSection"]');
    await expect(language.getByRole("radio", { name: "简体中文" })).toHaveAttribute(
      "aria-checked",
      "true",
    );

    await language.getByRole("radio", { name: "English" }).click();
    await expect(page.getByRole("heading", { name: "Settings", exact: true })).toBeVisible();
    await expect(language.getByRole("radio", { name: "English" })).toHaveAttribute(
      "aria-checked",
      "true",
    );

    await language.getByRole("radio", { name: "简体中文" }).click();
    await expect(page.getByRole("heading", { name: "设置", exact: true })).toBeVisible();

    const calls = await e2eCalls(page);
    const langs = calls
      .filter((c) => c.cmd === "update_config")
      .map((c) => JSON.stringify(c.args));
    expect(langs.some((s) => s.includes("en-US"))).toBe(true);
    expect(langs.some((s) => s.includes("zh-CN"))).toBe(true);
  });

  test("exports diagnostics and opens log directory", async ({ page }, testInfo) => {
    await openSettings(page);
    const diagnostics = page.locator('[data-component="DiagnosticsSection"]');
    await diagnostics.getByRole("button", { name: "导出诊断包", exact: true }).click();
    await expect(diagnostics.getByText(/已写入 2\.0 KB 到 \/tmp\/diag\.zip/)).toBeVisible();

    await diagnostics.getByRole("button", { name: "打开日志目录", exact: true }).click();
    await expect(diagnostics.getByText("已打开日志目录：/tmp/logs")).toBeVisible();
    await checkLayout(page, '[data-component="Shell"]', testInfo, "settings-diagnostics");

    const calls = await e2eCalls(page);
    expect(calls.some((c) => c.cmd === "export_diagnostics")).toBe(true);
    expect(calls.some((c) => c.cmd === "open_log_directory")).toBe(true);
  });
});
