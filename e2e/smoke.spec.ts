import { expect, test } from "@playwright/test";
import { installTauriMock } from "./support/mock-tauri";

test.describe("Desktop shell smoke", () => {
  test("boots into a thread-first shell and renders the active thread", async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (err) => errors.push(err.message));
    page.on("console", (msg) => {
      if (msg.type() === "error") errors.push(msg.text());
    });

    await installTauriMock(page);
    await page.goto("/");

    await expect(page.locator('[data-component="Shell"]')).toBeVisible();
    await expect(page).toHaveTitle("CodeAgentCLI Desktop");
    await expect(page.getByText("agent_swarm").first()).toBeVisible();
    await expect(page.getByRole("button", { name: "修复登录流程" })).toBeVisible();
    await expect(page.getByText("帮我看看登录流程为什么偶尔失败。")).toBeVisible();
    await expect(page.getByText("已定位到会话过期判断的竞态，已补充测试。")).toBeVisible();
    await expect(page.getByRole("button", { name: /添加 OAuth 登录/ })).toBeVisible();
    await expect(page.getByPlaceholder("向这个仓库提问…")).toBeVisible();
    await expect(page.getByRole("button", { name: "发送" })).toBeVisible();

    expect(errors).toEqual([]);
  });
});
