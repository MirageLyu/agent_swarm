import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { DefectReport, TaskInfo } from "../../ipc/commands";
import styles from "./DefectPanel.module.css";

interface DefectPanelProps {
  defects: DefectReport[];
  tasks: TaskInfo[];
  /** 点 defect 行上的任务名把 DAG 视口移过去。 */
  onFocusTask?: (taskId: string) => void;
  /** 否决一条 open defect。**不消耗返工预算**——它是误报处理，不是返工。 */
  onDismiss?: (defectId: string) => void;
}

/** 已决的 defect 折进"show all"里；默认只看还需要人管的。 */
const LIVE_STATUSES = new Set(["open", "accepted"]);

/**
 * 返工投诉列表。
 *
 * 放在 DAG 下方的横条而不是右侧 280px 栏：一条 defect 的主体是
 * description + evidence 两段自然语言，窄栏里会折成十几行没法扫读；
 * 而右栏已经被 TaskDetailPanel 占着，再挤一个就只剩 DAG 的残影了。
 *
 * 无 defect 时整个组件不渲染——绝大多数 mission 一条都不会有，
 * 不该为此长期占掉一条空条带。
 */
export function DefectPanel({ defects, tasks, onFocusTask, onDismiss }: DefectPanelProps) {
  const { t } = useTranslation("mission");
  const [collapsed, setCollapsed] = useState(false);
  const [showAll, setShowAll] = useState(false);
  const [expandedId, setExpandedId] = useState<string | null>(null);

  const titleById = useMemo(
    () => new Map(tasks.map((task) => [task.id, task.title])),
    [tasks],
  );

  const openCount = defects.filter((d) => d.status === "open").length;
  const visible = useMemo(() => {
    const rows = showAll ? defects : defects.filter((d) => LIVE_STATUSES.has(d.status));
    // open 排最前——它们是唯一还需要人做决定的。其余按时间倒序。
    return [...rows].sort((a, b) => {
      if (a.status === "open" !== (b.status === "open")) return a.status === "open" ? -1 : 1;
      return b.createdAt.localeCompare(a.createdAt);
    });
  }, [defects, showAll]);

  if (defects.length === 0) return null;

  return (
    <div className={styles.panel} data-component="DefectPanel">
      <div className={styles.header}>
        <button
          className={styles.collapseBtn}
          type="button"
          onClick={() => setCollapsed((c) => !c)}
          aria-expanded={!collapsed}
        >
          <span className={styles.chevron} data-collapsed={collapsed}>
            ›
          </span>
          {t("defectPanel.title")}
        </button>
        <span className={styles.counts}>
          {t("defectPanel.counts", { open: openCount, total: defects.length })}
        </span>
        {defects.length > visible.length || showAll ? (
          <button
            className={styles.linkBtn}
            type="button"
            onClick={() => setShowAll((v) => !v)}
          >
            {showAll ? t("defectPanel.hideResolved") : t("defectPanel.showAll")}
          </button>
        ) : null}
      </div>

      {!collapsed && (
        <div className={styles.list}>
          {visible.length === 0 ? (
            <p className={styles.empty}>{t("defectPanel.allResolved")}</p>
          ) : (
            visible.map((d) => {
              const expanded = expandedId === d.id;
              const targetTitle = titleById.get(d.targetTaskId);
              const reporterTitle = d.reporterTaskId
                ? titleById.get(d.reporterTaskId)
                : undefined;
              return (
                <div key={d.id} className={styles.row} data-status={d.status}>
                  <span className={styles.severity} data-severity={d.severity}>
                    {t(`rework.severity.${d.severity}`, { defaultValue: d.severity })}
                  </span>

                  <div className={styles.body}>
                    <div className={styles.rowHead}>
                      <button
                        className={styles.taskLink}
                        type="button"
                        onClick={() => onFocusTask?.(d.targetTaskId)}
                        title={d.targetTaskId}
                      >
                        {targetTitle ?? d.targetTaskId.slice(0, 8)}
                      </button>
                      <span className={styles.source}>
                        {t(`defectPanel.source.${d.source}`, { defaultValue: d.source })}
                      </span>
                      {reporterTitle && (
                        <span className={styles.reporter}>
                          {t("defectPanel.reportedBy", { name: reporterTitle })}
                        </span>
                      )}
                      <span className={styles.status} data-status={d.status}>
                        {t(`defectPanel.status.${d.status}`, { defaultValue: d.status })}
                      </span>
                    </div>

                    <div className={styles.desc}>{d.description}</div>

                    {/* 被否决的 defect 一定要显示理由，否则用户只看到"没反应"。 */}
                    {d.status === "rejected" && d.rejectionReason && (
                      <div className={styles.rejection}>
                        {t("defectPanel.rejectedBecause", { reason: d.rejectionReason })}
                      </div>
                    )}

                    {d.evidence && (
                      <>
                        <button
                          className={styles.linkBtn}
                          type="button"
                          onClick={() => setExpandedId(expanded ? null : d.id)}
                        >
                          {expanded
                            ? t("defectPanel.hideEvidence")
                            : t("defectPanel.showEvidence")}
                        </button>
                        {expanded && <pre className={styles.evidence}>{d.evidence}</pre>}
                      </>
                    )}
                  </div>

                  {d.status === "open" && onDismiss && (
                    <button
                      className={styles.dismissBtn}
                      type="button"
                      onClick={() => onDismiss(d.id)}
                      title={t("defectPanel.dismissHint")}
                    >
                      {t("defectPanel.dismiss")}
                    </button>
                  )}
                </div>
              );
            })
          )}
        </div>
      )}
    </div>
  );
}
