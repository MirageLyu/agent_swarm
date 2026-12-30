import { expect, test } from "@playwright/test";
import { existsSync } from "node:fs";
import { resolve } from "node:path";
import { SURFACES } from "./support/surfaces";
import {
  collectInteractiveKeys,
  loadManifest,
  matchControl,
  saveManifest,
  type SurfaceManifest,
} from "./support/inventory";

/**
 * 前端元素覆盖守门：对每个 surface 枚举可见交互元素，与
 * `e2e/support/surface-manifest.json` 声明的 controls 做双向比对：
 *  - 运行时出现但未声明 → 新增控件没有覆盖，失败；
 *  - 声明了但运行时不存在 → 清单陈旧，失败。
 *
 * 更新清单（新增/删除控件后）：
 *   UPDATE_SURFACES=1 pnpm exec playwright test e2e/surface-coverage.spec.ts
 * 然后为新控件补齐 coveredBy spec 并审阅 diff。
 */

const UPDATE = process.env.UPDATE_SURFACES === "1";
const observed: Record<string, string[]> = {};

test.describe("Surface inventory guard", () => {
  test("manifest 只声明已知 surface 且每条都有覆盖来源", () => {
    if (UPDATE) return;
    const manifest = loadManifest();
    const known = new Set(SURFACES.map((s) => s.id));
    const unknown = Object.keys(manifest).filter((id) => !known.has(id));
    expect(unknown, "清单中存在未知 surface").toEqual([]);
    for (const id of known) {
      const entry = manifest[id];
      expect(entry, `surface ${id} 缺少清单条目（先运行 UPDATE_SURFACES=1）`).toBeTruthy();
      expect(entry!.coveredBy.length, `surface ${id} 的 coveredBy 为空`).toBeGreaterThan(0);
      expect(entry!.controls.length, `surface ${id} 的 controls 为空`).toBeGreaterThan(0);
      for (const file of entry!.coveredBy) {
        expect(
          existsSync(resolve(process.cwd(), file)),
          `surface ${id} 的 coveredBy 文件不存在: ${file}`,
        ).toBe(true);
      }
    }
  });

  for (const surface of SURFACES) {
    test(`${surface.id}: every visible control is declared`, async ({ page }) => {
      await surface.setup(page);
      await expect(page.locator(surface.root).first()).toBeVisible();

      const keys = await collectInteractiveKeys(page, surface.root);
      observed[surface.id] = keys;

      if (UPDATE) return;

      const entry = loadManifest()[surface.id];
      expect(entry, `surface ${surface.id} 缺少清单条目`).toBeTruthy();

      const unexpected = keys.filter(
        (k) => !entry!.controls.some((pattern) => matchControl(pattern, k)),
      );
      const stale = entry!.controls.filter(
        (pattern) => !keys.some((k) => matchControl(pattern, k)),
      );

      expect(
        unexpected,
        `surface ${surface.id} 出现未声明的交互元素：\n${unexpected.join("\n")}`,
      ).toEqual([]);
      expect(
        stale,
        `surface ${surface.id} 清单中有已不存在的控件：\n${stale.join("\n")}`,
      ).toEqual([]);
    });
  }

  test.afterAll(() => {
    if (!UPDATE) return;
    const next: SurfaceManifest = {};
    for (const surface of SURFACES) {
      next[surface.id] = {
        coveredBy: surface.coveredBy,
        controls: observed[surface.id] ?? [],
      };
    }
    saveManifest(next);
  });
});
