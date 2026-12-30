import { useState, useCallback } from "react";
import { useTranslation } from "react-i18next";
import type { AnnotationInfo } from "../../ipc";
import { commands } from "../../ipc";
import { AnnotationTag } from "./AnnotationTag";
import styles from "./EvaluatorAnnotation.module.css";

interface EvaluatorAnnotationProps {
  annotation: AnnotationInfo;
  onStatusChange?: (id: string, newStatus: string) => void;
  /**
   * 返工闭环入口。给了才渲染按钮——ReviewView 拿不到 mission 图时（比如
   * agent 没绑 task）不该出现一个点了会报错的按钮。
   *
   * 与 "Request revision" 的分工必须清楚：revision 只是把标注标成"待修"，
   * 是给人看的账；rework 会真的克隆节点重跑，并级联重跑已经建在它上面的下游。
   */
  onRequestRework?: (annotation: AnnotationInfo) => void;
}

export function EvaluatorAnnotation({
  annotation,
  onStatusChange,
  onRequestRework,
}: EvaluatorAnnotationProps) {
  const { t } = useTranslation("review");
  const [status, setStatus] = useState(annotation.status);
  const [showOriginal, setShowOriginal] = useState(false);
  const [dismissing, setDismissing] = useState(false);

  const severityClass =
    annotation.severity === "error"
      ? styles.error
      : annotation.severity === "warning"
        ? styles.warning
        : styles.info;

  const handleDismiss = useCallback(async () => {
    setDismissing(true);
    try {
      await commands.updateAnnotationStatus({
        annotation_id: annotation.id,
        status: "dismissed",
      });
      setStatus("dismissed");
      onStatusChange?.(annotation.id, "dismissed");
    } catch {
      setDismissing(false);
    }
  }, [annotation.id, onStatusChange]);

  const handleRequestRevision = useCallback(async () => {
    try {
      await commands.updateAnnotationStatus({
        annotation_id: annotation.id,
        status: "revision_requested",
      });
      setStatus("revision_requested");
      onStatusChange?.(annotation.id, "revision_requested");
    } catch (e) {
      console.warn("[review] request revision failed", e);
    }
  }, [annotation.id, onStatusChange]);

  if (status === "dismissed" && dismissing) {
    return (
      <div
        className={`${styles.container} ${severityClass} ${styles.fadeOut}`}
        data-component="EvaluatorAnnotation"
        data-annotation-id={annotation.id}
      />
    );
  }

  if (status === "dismissed") {
    return null;
  }

  return (
    <div
      className={`${styles.container} ${severityClass}`}
      data-component="EvaluatorAnnotation"
      data-annotation-id={annotation.id}
    >
      <div className={styles.header}>
        <div className={styles.tags}>
          <AnnotationTag type={annotation.type} severity={annotation.severity} />
          {status === "auto_fixed" && <AnnotationTag status="auto_fixed" />}
          {status === "open" && !annotation.auto_fixable && <AnnotationTag status="open" />}
          {status === "revision_requested" && <AnnotationTag status="revision_requested" />}
        </div>
        <span className={styles.line}>L{annotation.line_number}</span>
      </div>

      <p className={styles.message}>{annotation.message}</p>

      {annotation.suggestion && (
        <p className={styles.suggestion}>{annotation.suggestion}</p>
      )}

      {status === "auto_fixed" && annotation.fixed_code && (
        <div className={styles.fixInfo}>
          <button
            className={styles.viewOriginal}
            onClick={() => setShowOriginal(!showOriginal)}
          >
            {showOriginal
              ? t("annotation.hideOriginal")
              : t("annotation.viewOriginal")}
          </button>
          {showOriginal && annotation.original_code && (
            <pre className={styles.codeBlock}>{annotation.original_code}</pre>
          )}
        </div>
      )}

      {status === "open" && (
        <div className={styles.actions}>
          <button className={styles.revisionBtn} onClick={handleRequestRevision}>
            {t("annotation.requestRevision")}
          </button>
          {onRequestRework && (
            <button
              className={styles.reworkBtn}
              onClick={() => onRequestRework(annotation)}
              title={t("annotation.reworkHint")}
            >
              {t("annotation.rework")}
            </button>
          )}
          <button className={styles.dismissBtn} onClick={handleDismiss}>
            {t("annotation.dismiss")}
          </button>
        </div>
      )}
    </div>
  );
}
