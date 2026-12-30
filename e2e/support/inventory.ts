import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { resolve } from "node:path";
import type { Page } from "@playwright/test";

/**
 * 前端元素覆盖守门（surface inventory）。
 *
 * 每个 surface 是一屏可达的 UI 状态（一个 view / stage / 弹层）。
 * 守门测试会枚举 surface 根节点下所有*可见交互元素*（button/input/select/
 * role=button/menuitem/tab/radio/checkbox/switch…），生成规范化 key：
 *
 *     <最近的 data-component 名> :: <kind>:<accessible name>
 *
 * 这些 key 必须与 surface-manifest.json 里声明的 controls 逐一对应：
 *  - 出现未声明的交互元素 → 失败（新加控件没有测试/清单）；
 *  - 声明的控件在运行时找不到 → 失败（陈旧清单/删除的控件）。
 *
 * 匹配规则：`*` 结尾做前缀匹配，`/.../` 当正则，其余精确匹配。
 */

export interface SurfaceManifestEntry {
  /** 覆盖该 surface 交互的 spec 文件（相对仓库根）。 */
  coveredBy: string[];
  /** 允许出现在该 surface 的交互元素 key（支持 `*` 前缀 / 正则）。 */
  controls: string[];
}

export type SurfaceManifest = Record<string, SurfaceManifestEntry>;

export const MANIFEST_PATH = resolve(process.cwd(), "e2e/support/surface-manifest.json");

export function loadManifest(): SurfaceManifest {
  if (!existsSync(MANIFEST_PATH)) return {};
  return JSON.parse(readFileSync(MANIFEST_PATH, "utf8")) as SurfaceManifest;
}

export function saveManifest(manifest: SurfaceManifest) {
  const sorted = Object.fromEntries(
    Object.keys(manifest)
      .sort()
      .map((id) => {
        const entry = manifest[id]!;
        return [
          id,
          { coveredBy: entry.coveredBy, controls: [...entry.controls].sort() },
        ];
      }),
  );
  writeFileSync(MANIFEST_PATH, JSON.stringify(sorted, null, 2) + "\n", "utf8");
}

export function matchControl(pattern: string, key: string): boolean {
  if (pattern.startsWith("/") && pattern.endsWith("/") && pattern.length > 2) {
    return new RegExp(pattern.slice(1, -1)).test(key);
  }
  if (pattern.endsWith("*")) return key.startsWith(pattern.slice(0, -1));
  return pattern === key;
}

/** 在页面里枚举 rootSelector 下所有可见交互元素的规范化 key（去重排序）。 */
export function collectInteractiveKeys(page: Page, rootSelector: string): Promise<string[]> {
  return page.evaluate((selector) => {
    const root = document.querySelector(selector);
    if (!root) return [`__ROOT_NOT_FOUND__:${selector}`];

    const INTERACTIVE = [
      "button",
      "a[href]",
      "input:not([type=hidden]):not([type=file])",
      "textarea",
      "select",
      "summary",
      "[contenteditable='true']",
      "[role=button]",
      "[role=menuitem]",
      "[role=menuitemcheckbox]",
      "[role=menuitemradio]",
      "[role=option]",
      "[role=tab]",
      "[role=checkbox]",
      "[role=radio]",
      "[role=switch]",
      "[role=combobox]",
      "[role=slider]",
      "[role=link]",
      "[role=spinbutton]",
    ].join(",");

    function isVisible(el: Element): boolean {
      if (el.closest("[aria-hidden='true']")) return false;
      const style = window.getComputedStyle(el);
      if (style.display === "none" || style.visibility === "hidden") return false;
      if (Number(style.opacity) === 0 && el.getAttribute("role") !== "slider") return false;
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return false;
      const anyEl = el as Element & {
        checkVisibility?: (options?: Record<string, boolean>) => boolean;
      };
      if (typeof anyEl.checkVisibility === "function" && !anyEl.checkVisibility()) {
        return false;
      }
      return true;
    }

    function labelOfId(id: string): string {
      const node = document.getElementById(id);
      return node?.textContent?.replace(/\s+/g, " ").trim() ?? "";
    }

    function accessibleName(el: Element): string {
      const aria = el.getAttribute("aria-label")?.trim();
      if (aria) return aria;
      const labelledBy = el.getAttribute("aria-labelledby")?.trim();
      if (labelledBy) {
        const text = labelledBy
          .split(/\s+/)
          .map(labelOfId)
          .filter(Boolean)
          .join(" ");
        if (text) return text;
      }
      if (
        el instanceof HTMLInputElement ||
        el instanceof HTMLTextAreaElement ||
        el instanceof HTMLSelectElement
      ) {
        if (el.id) {
          const explicit = document.querySelector(
            `label[for="${CSS.escape(el.id)}"]`,
          );
          const text = explicit?.textContent?.replace(/\s+/g, " ").trim();
          if (text) return text;
        }
        const wrapping = el.closest("label");
        const wrapText = wrapping?.textContent?.replace(/\s+/g, " ").trim();
        if (wrapText && !(el instanceof HTMLSelectElement)) return wrapText;
        const placeholder = el.getAttribute("placeholder")?.trim();
        const title = el.getAttribute("title")?.trim();
        const name = el.getAttribute("name")?.trim();
        if (placeholder) return placeholder;
        if (title) return title;
        if (name) return name;
        if (el instanceof HTMLInputElement && el.type === "checkbox") {
          return el.value || "checkbox";
        }
        return el.tagName.toLowerCase();
      }
      const text = (el.textContent ?? "").replace(/\s+/g, " ").trim();
      if (text) return text;
      const title = el.getAttribute("title")?.trim();
      if (title) return title;
      const placeholder = el.getAttribute("placeholder")?.trim();
      if (placeholder) return placeholder;
      const name = el.getAttribute("name")?.trim();
      if (name) return name;
      return "?";
    }

    function kindOf(el: Element): string {
      const tag = el.tagName.toLowerCase();
      const role = el.getAttribute("role");
      if (role) return role;
      if (tag === "input") {
        const type = (el as HTMLInputElement).type || "text";
        return `input[${type}]`;
      }
      if (tag === "button") return "button";
      if (tag === "a") return "link";
      return tag;
    }

    function componentOf(el: Element): string {
      const host = el.closest("[data-component]");
      return host?.getAttribute("data-component") ?? "";
    }

    const seen = new Set<string>();
    const list: Element[] = Array.from(root.querySelectorAll(INTERACTIVE));
    if (root.matches(INTERACTIVE)) list.unshift(root);
    for (const el of list) {
      if (!isVisible(el)) continue;
      // Skip elements that are just wrappers for a nested interactive element of the same name.
      const name = accessibleName(el);
      const key = `${componentOf(el)} :: ${kindOf(el)}:${name}`;
      seen.add(key);
    }
    return Array.from(seen).sort();
  }, rootSelector);
}
