/**
 * Phase 2: 共享 onboarding banner —— 用户尚未配置 LLM provider 时在页面顶部提示。
 *
 * - apiKeyConfigured=null（启动时还没探测）→ 不显示，避免闪烁
 * - apiKeyConfigured=true → 不显示
 * - apiKeyConfigured=false → 显示，附 "Open Settings" 按钮一键跳转
 *
 * 最早内联在 MissionsView；Phase 2 抽成共享组件供 ThreadView / MissionsView 复用。
 */
import { useTranslation } from "react-i18next";
import { useUiStore } from "../../stores/ui-store";
import { Button } from "../ui";
import styles from "./ApiKeyBanner.module.css";

export function ApiKeyBanner() {
  const { t } = useTranslation("mission");
  const apiKeyConfigured = useUiStore((s) => s.apiKeyConfigured);
  const setActiveView = useUiStore((s) => s.setActiveView);

  if (apiKeyConfigured !== false) {
    return null;
  }

  return (
    <div className={styles.onboardingBanner} data-component="ApiKeyBanner">
      <div className={styles.onboardingText}>
        <strong>{t("apiKeyBannerTitle")}</strong>
        <span> {t("apiKeyBannerBody")}</span>
      </div>
      <Button variant="primary" size="sm" onClick={() => setActiveView("settings")}>
        {t("apiKeyBannerCta")}
      </Button>
    </div>
  );
}
