import { useTranslation } from "react-i18next";
import type { AnnotationType, AnnotationSeverity, AnnotationStatus } from "../../ipc";
import styles from "./AnnotationTag.module.css";

interface AnnotationTagProps {
  type?: AnnotationType;
  severity?: AnnotationSeverity;
  status?: AnnotationStatus;
}

export function AnnotationTag({ type, severity, status }: AnnotationTagProps) {
  const { t } = useTranslation("review");

  if (status) {
    return (
      <span className={`${styles.tag} ${styles[`status_${status}`]}`}>
        {t(`annotation.status.${status}`, { defaultValue: status })}
      </span>
    );
  }

  if (type) {
    const severityClass = severity ? styles[severity] : "";
    return (
      <span className={`${styles.tag} ${styles.typeTag} ${severityClass}`}>
        {t(`annotation.type.${type}`, { defaultValue: type })}
      </span>
    );
  }

  return null;
}
