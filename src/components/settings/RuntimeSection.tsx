/**
 * Settings → CodeAgentCLI Runtime.
 *
 * All agent loops now run on the CodeAgentCLI ACP harness; this section only
 * exposes the binary path override.
 */
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands } from "../../ipc";
import { Badge, HintTooltip } from "../ui";
import styles from "./LanguageSection.module.css";

export function RuntimeSection() {
  const { t } = useTranslation("settings");
  const [codeagentBinary, setCodeagentBinary] = useState("");
  const [codeagentBinaryDirty, setCodeagentBinaryDirty] = useState(false);

  useEffect(() => {
    commands
      .getConfig()
      .then((c) => setCodeagentBinary(c.codeagent_binary || ""))
      .catch(() => setCodeagentBinary(""));
  }, []);

  const flushCodeagentBinary = async () => {
    if (!codeagentBinaryDirty) return;
    setCodeagentBinaryDirty(false);
    try {
      await commands.updateConfig({ codeagent_binary: codeagentBinary });
    } catch (e) {
      console.error("Failed to persist codeagent_binary:", e);
    }
  };

  return (
    <div className={styles.section} data-component="RuntimeSection">
      <div className={styles.titleRow}>
        <h3 className={styles.title}>{t("runtimeHeader")}</h3>
        <HintTooltip text={t("runtimeIntro")} ariaLabel={t("runtimeIntro")} />
      </div>

      <div className={styles.field}>
        <div className={styles.labelRow}>
          <span className={styles.label}>{t("runtimeBackendLabel")}</span>
          <Badge variant="success">{t("runtimeBackendValue")}</Badge>
        </div>
      </div>

      <div className={styles.field}>
        <div className={styles.labelRow}>
          <label className={styles.label} htmlFor="settings-codeagent-binary">
            {t("codeagentBinaryLabel")}
          </label>
          <HintTooltip text={t("codeagentBinaryHint")} ariaLabel={t("codeagentBinaryHint")} />
        </div>
        <input
          id="settings-codeagent-binary"
          type="text"
          value={codeagentBinary}
          placeholder={t("codeagentBinaryPlaceholder")}
          onChange={(e) => {
            setCodeagentBinary(e.target.value);
            setCodeagentBinaryDirty(true);
          }}
          onBlur={() => void flushCodeagentBinary()}
          style={{
            width: "100%",
            padding: "var(--space-2) var(--space-3)",
            background: "var(--color-bg-secondary)",
            border: "1px solid var(--color-border)",
            borderRadius: "var(--radius-md)",
            color: "var(--color-text-primary)",
            fontSize: "var(--text-sm)",
            fontFamily: "var(--font-mono)",
          }}
        />
      </div>
    </div>
  );
}
