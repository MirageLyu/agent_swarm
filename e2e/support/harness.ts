import { expect, type Page, type TestInfo } from "@playwright/test";
import type { TauriMockFixtures } from "./mock-tauri";
import { checkLayout } from "./layout";

export interface E2EWindow {
  calls: Array<{ cmd: string; args: Record<string, unknown> }>;
  emit: (event: string, payload: unknown) => void;
  fixtures: TauriMockFixtures;
  setFixture: (key: string, value: unknown) => void;
  resetCalls: () => void;
}

export function e2eCalls(page: Page) {
  return page.evaluate(() => (window as unknown as { __TAURI_E2E__: E2EWindow }).__TAURI_E2E__.calls);
}

export function emitEvent(page: Page, event: string, payload: unknown) {
  return page.evaluate(
    ([name, data]) => {
      (window as unknown as { __TAURI_E2E__: E2EWindow }).__TAURI_E2E__.emit(name, data);
    },
    [event, payload] as const,
  );
}

export async function expectShellLayout(
  page: Page,
  testInfo: TestInfo,
  name: string,
  rootSelector = '[data-component="Shell"]',
) {
  await expect(page.locator('[data-component="Titlebar"]')).toBeVisible();
  await expect(page.locator('[data-component="Sidebar"]')).toBeVisible();
  await expect(page.locator('[data-component="Main"]')).toBeVisible();
  return checkLayout(page, rootSelector, testInfo, name);
}
