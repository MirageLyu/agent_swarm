import { expect, type Page, type TestInfo } from "@playwright/test";

export interface LayoutReport {
  horizontalOverflow: boolean;
  interactiveCount: number;
  zeroSizedInteractive: string[];
  offscreenInteractive: string[];
  sidebarWidth: number | null;
  mainWidth: number | null;
}

/**
 * Structural layout assertions that run on every covered surface:
 * - no document-level horizontal overflow;
 * - sidebar + main content both have usable width;
 * - every visible interactive control has a real hit area;
 * - interactive controls with visible text are not clipped off-screen.
 */
export async function checkLayout(
  page: Page,
  rootSelector: string,
  testInfo?: TestInfo,
  name = "surface",
): Promise<LayoutReport> {
  const report = await page.evaluate((selector) => {
    const root = document.querySelector(selector);
    const visible = (el: Element): el is HTMLElement => {
      const he = el as HTMLElement;
      const rect = he.getBoundingClientRect();
      const style = window.getComputedStyle(he);
      return (
        style.display !== "none" &&
        style.visibility !== "hidden" &&
        Number(style.opacity) !== 0 &&
        rect.width > 0 &&
        rect.height > 0
      );
    };

    const controls = Array.from(
      document.querySelectorAll(
        `${selector} button, ${selector} input, ${selector} textarea, ${selector} select, ${selector} a, ${selector} [role="button"], ${selector} [role="menuitem"], ${selector} [role="radio"], ${selector} [role="tab"]`,
      ),
    ).filter(visible);

    const zeroSized: string[] = [];
    const offscreen: string[] = [];
    for (const el of controls) {
      const rect = el.getBoundingClientRect();
      const label =
        el.getAttribute("aria-label") ||
        el.getAttribute("placeholder") ||
        (el.textContent ?? "").trim().slice(0, 40) ||
        el.tagName.toLowerCase();
      if (rect.width < 8 || rect.height < 8) {
        zeroSized.push(`${el.tagName.toLowerCase()}:${label}:${Math.round(rect.width)}x${Math.round(rect.height)}`);
      }
      let horizontallyScrollable = false;
      for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) {
        const ps = window.getComputedStyle(p);
        if (
          (ps.overflowX === "auto" || ps.overflowX === "scroll") &&
          p.scrollWidth > p.clientWidth + 1
        ) {
          horizontallyScrollable = true;
          break;
        }
      }
      if (
        !horizontallyScrollable &&
        (rect.right > window.innerWidth + 2 || rect.left < -2)
      ) {
        offscreen.push(`${el.tagName.toLowerCase()}:${label}`);
      }
    }

    const sidebar = document.querySelector('aside[data-component="Sidebar"]');
    const main = document.querySelector('[data-component="Main"]');
    return {
      horizontalOverflow:
        document.documentElement.scrollWidth > window.innerWidth + 1 ||
        document.body.scrollWidth > window.innerWidth + 1,
      interactiveCount: controls.length,
      zeroSizedInteractive: zeroSized,
      offscreenInteractive: offscreen,
      sidebarWidth: sidebar ? Math.round(sidebar.getBoundingClientRect().width) : null,
      mainWidth: main ? Math.round(main.getBoundingClientRect().width) : null,
      rootVisible: root ? visible(root) : false,
    };
  }, rootSelector);

  expect(report.rootVisible, `${name}: root ${rootSelector} visible`).toBeTruthy();
  expect(report.horizontalOverflow, `${name}: no horizontal overflow`).toBeFalsy();
  expect(report.zeroSizedInteractive, `${name}: every control has a hit area`).toEqual([]);
  expect(report.offscreenInteractive, `${name}: controls stay on screen`).toEqual([]);
  expect(report.sidebarWidth ?? 0, `${name}: sidebar width`).toBeGreaterThan(180);
  expect(report.mainWidth ?? 0, `${name}: main width`).toBeGreaterThan(500);

  if (testInfo) {
    await page.screenshot({ path: testInfo.outputPath(`${name}.png`) });
  }
  return report;
}
