import { useTranslation } from "react-i18next";
import type { EvaluationResult } from "../../ipc";
import { FileScore } from "./FileScore";
import styles from "./EvalSummaryBar.module.css";

interface EvalSummaryBarProps {
  result: EvaluationResult | null;
  evaluating?: boolean;
  onTrigger?: () => void;
  canTrigger?: boolean;
}

export function EvalSummaryBar({ result, evaluating, onTrigger, canTrigger }: EvalSummaryBarProps) {
  const { t } = useTranslation("review");

  if (evaluating) {
    return (
      <div className={styles.bar} data-component="EvalSummaryBar">
        <div className={styles.left}>
          <span className={styles.label}>{t("eval.label")}</span>
          <span className={styles.spinner} />
          <span className={styles.evaluatingText}>{t("eval.evaluating")}</span>
        </div>
      </div>
    );
  }

  if (!result && canTrigger) {
    return (
      <div className={styles.bar} data-component="EvalSummaryBar">
        <div className={styles.left}>
          <span className={styles.label}>{t("eval.label")}</span>
          <span className={styles.noResult}>{t("eval.noResult")}</span>
        </div>
        <div className={styles.right}>
          <button className={styles.triggerBtn} onClick={onTrigger}>
            {t("eval.runEval")}
          </button>
        </div>
      </div>
    );
  }

  if (!result) return null;

  return (
    <div className={styles.bar} data-component="EvalSummaryBar">
      <div className={styles.left}>
        <span className={styles.label}>{t("eval.label")}</span>
        <FileScore score={result.overall_score} />
      </div>
      <div className={styles.right}>
        <span className={styles.stat}>
          {t("eval.issue", { count: result.annotation_count })}
        </span>
        {result.auto_fixed_count > 0 && (
          <>
            <span className={styles.sep}>·</span>
            <span className={styles.fixed}>
              {t("eval.autoFixed", { count: result.auto_fixed_count })}
            </span>
          </>
        )}
        {result.needs_review_count > 0 && (
          <>
            <span className={styles.sep}>·</span>
            <span className={styles.review}>
              {t("eval.needsReview", { count: result.needs_review_count })}
            </span>
          </>
        )}
      </div>
    </div>
  );
}
