import { expect, type Page } from "@playwright/test";
import type { TauriMockFixtures } from "./mock-tauri";

export const WORKSPACE = '[data-component="MissionWorkspace"]';

/** Update the mission status in both the list and the detail fixture. */
export function setMissionStatus(
  fx: TauriMockFixtures,
  status: string,
  missionId = "m1",
) {
  const mission = (fx.missions as Array<Record<string, unknown>>).find(
    (m) => m.id === missionId,
  );
  if (mission) mission.status = status;
  const detail = fx.missionDetails[missionId] as Record<string, unknown> | undefined;
  const inner = detail?.mission as Record<string, unknown> | undefined;
  if (inner) inner.status = status;
  return fx;
}

export async function openMission(page: Page, title = "添加 OAuth 登录") {
  await page.goto("/");
  const sidebar = page.locator('[data-component="Sidebar"]');
  await sidebar.getByRole("button", { name: new RegExp(title) }).click();
  await expect(page.locator(WORKSPACE)).toBeVisible();
}

export async function setResponses(
  page: Page,
  responses: Record<string, unknown>,
) {
  await page.evaluate((r) => {
    const w = window as unknown as {
      __TAURI_E2E__: {
        fixtures: { responses: Record<string, unknown> };
        resetCalls: () => void;
      };
    };
    w.__TAURI_E2E__.fixtures.responses = r;
    w.__TAURI_E2E__.resetCalls();
  }, responses);
}

export async function setFixtureKey(page: Page, key: string, value: unknown) {
  await page.evaluate(
    ([k, v]) => {
      (window as unknown as { __TAURI_E2E__: { setFixture: (k: string, v: unknown) => void } })
        .__TAURI_E2E__.setFixture(k, v);
    },
    [key, value] as const,
  );
}
