import { useTranslation } from "react-i18next";
import type { DiffFile } from "../../ipc";
import { FileScore } from "./FileScore";
import styles from "./DiffFileTree.module.css";

interface DiffFileTreeProps {
  files: DiffFile[];
  selectedPath: string | null;
  onSelect: (path: string) => void;
  fileScores?: Record<string, number>;
  /**
   * FR-08.2: 文件列表按 Agent 分组的组头。`get_agent_diff` 一次只返回当前选中
   * Agent 的 diff，所以这里的"分组"实际是给这一批文件戴上它所属的 Agent 名；
   * 传 undefined 时退化成原来的扁平列表（例如没有选中 Agent 的场景）。
   */
  groupLabel?: string;
}

const statusChar: Record<string, string> = {
  added: "A",
  modified: "M",
  deleted: "D",
};

export function DiffFileTree({
  files,
  selectedPath,
  onSelect,
  fileScores,
  groupLabel,
}: DiffFileTreeProps) {
  const { t } = useTranslation("review");

  return (
    <div className={styles.container} data-component="DiffFileTree">
      <div className={styles.header}>
        {t("tree.heading", { count: files.length })}
      </div>
      <div className={styles.list}>
        {files.length === 0 ? (
          <div className={styles.empty}>{t("tree.noChanges")}</div>
        ) : (
          <>
            {groupLabel && (
              <div className={styles.groupHeader} title={groupLabel}>
                <span className={styles.groupIcon} aria-hidden="true">
                  <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round">
                    <rect x="1.5" y="3" width="9" height="7" rx="1.5" />
                    <path d="M4.5 3V1.5M7.5 3V1.5" />
                  </svg>
                </span>
                <span className={styles.groupName}>{groupLabel}</span>
                <span className={styles.groupCount}>{files.length}</span>
              </div>
            )}
            {files.map((file) => (
              <button
                key={file.path}
                className={`${styles.fileItem} ${groupLabel ? styles.fileItemGrouped : ""} ${
                  selectedPath === file.path ? styles.active : ""
                }`}
                onClick={() => onSelect(file.path)}
                title={file.path}
              >
                <span className={`${styles.statusIndicator} ${styles[file.status]}`}>
                  {statusChar[file.status] ?? "?"}
                </span>
                <span className={styles.fileName}>{file.path}</span>
                {fileScores?.[file.path] != null && (
                  <FileScore score={fileScores[file.path]} />
                )}
              </button>
            ))}
          </>
        )}
      </div>
    </div>
  );
}
