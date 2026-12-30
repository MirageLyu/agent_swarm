import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../ui";
import type { ReviewAction } from "../../ipc";
import styles from "./ReviewActionBar.module.css";

interface ReviewActionBarProps {
  currentStatus: ReviewAction | null;
  disabled: boolean;
  onAction: (action: ReviewAction, comment?: string) => void;
}

export function ReviewActionBar({ currentStatus, disabled, onAction }: ReviewActionBarProps) {
  const { t } = useTranslation("review");
  const [showRevisionDialog, setShowRevisionDialog] = useState(false);
  const [comment, setComment] = useState("");

  const handleRevisionSubmit = () => {
    if (comment.trim()) {
      onAction("revision_requested", comment.trim());
      setShowRevisionDialog(false);
      setComment("");
    }
  };

  return (
    <>
      <div className={styles.bar} data-component="ReviewActionBar">
        {currentStatus && (
          <span className={styles.statusText}>
            {t("action.statusLabel", { status: t(`action.status.${currentStatus}`) })}
          </span>
        )}

        <Button
          variant="ghost"
          size="sm"
          disabled={disabled}
          onClick={() => onAction("rejected")}
        >
          {t("action.reject")}
        </Button>

        <Button
          variant="secondary"
          size="sm"
          disabled={disabled}
          onClick={() => setShowRevisionDialog(true)}
        >
          {t("action.requestRevision")}
        </Button>

        <Button
          variant="primary"
          size="sm"
          disabled={disabled}
          onClick={() => onAction("approved")}
        >
          {t("action.approve")}
        </Button>
      </div>

      {showRevisionDialog && (
        <div className={styles.dialogOverlay} onClick={() => setShowRevisionDialog(false)}>
          <div
            className={styles.dialogContent}
            data-component="RevisionDialog"
            onClick={(e) => e.stopPropagation()}
          >
            <div className={styles.dialogTitle}>{t("action.revisionDialog.title")}</div>
            <textarea
              className={styles.dialogTextarea}
              placeholder={t("action.revisionDialog.placeholder")}
              value={comment}
              onChange={(e) => setComment(e.target.value)}
              autoFocus
            />
            <div className={styles.dialogActions}>
              <Button variant="ghost" size="sm" onClick={() => setShowRevisionDialog(false)}>
                {t("action.revisionDialog.cancel")}
              </Button>
              <Button
                variant="primary"
                size="sm"
                disabled={!comment.trim()}
                onClick={handleRevisionSubmit}
              >
                {t("action.revisionDialog.submit")}
              </Button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
