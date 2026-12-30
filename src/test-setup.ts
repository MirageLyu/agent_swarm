import "@testing-library/jest-dom/vitest";
import { beforeAll } from "vitest";
import i18n from "./i18n";

// 产品默认语言是 zh-CN；现有组件测试按英文文案断言，这里显式固定测试语言，
// 避免默认语言切换把 UI 文本测试整体打红。
beforeAll(async () => {
  await i18n.changeLanguage("en-US");
});
