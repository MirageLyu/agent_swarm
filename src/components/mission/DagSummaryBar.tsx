import { useTranslation } from "react-i18next";
import type { TaskInfo, TaskStatus } from "../../ipc/commands";
import { COST_BUDGET_USD, costLevel, costPercent } from "../../utils/cost-budget";
import styles from "./DagSummaryBar.module.css";

interface DagSummaryBarProps {
  tasks: TaskInfo[];
  /** FR-05.6: mission 累计花费（USD），由上层从 agents.cost_usd 汇总。 */
  totalCost?: number;
  /** 返工闭环：已用波次。undefined 或 max 为 0 时整个计数片不渲染。 */
  reworkWavesUsed?: number;
  reworkMaxWaves?: number;
  /** 返工闭环：未决 defect 数，附在计数片后面。 */
  openDefects?: number;
}

const STATUS_ORDER: TaskStatus[] = ["completed", "running", "pending", "ready", "failed", "cancelled"];

const STATUS_CLASS: Record<string, string> = {
  completed: styles.completed,
  running: styles.running,
  pending: styles.pending,
  ready: styles.pending,
  failed: styles.failed,
  cancelled: styles.failed,
};

const COST_FILL_CLASS: Record<string, string> = {
  normal: styles.costFillNormal,
  warning: styles.costFillWarning,
  danger: styles.costFillDanger,
};

export function DagSummaryBar({
  tasks,
  totalCost = 0,
  reworkWavesUsed,
  reworkMaxWaves,
  openDefects = 0,
}: DagSummaryBarProps) {
  const { t } = useTranslation("mission");
  if (tasks.length === 0) return null;

  const counts: Record<string, number> = {};
  for (const t of tasks) {
    counts[t.status] = (counts[t.status] || 0) + 1;
  }

  const parts: { status: string; count: number }[] = [];
  for (const s of STATUS_ORDER) {
    if (counts[s]) parts.push({ status: s, count: counts[s] });
  }

  const level = costLevel(totalCost);
  const percent = costPercent(totalCost);

  // 返工预算的三档配色跟费用条同一套语义：还早 / 快到了 / 用完了。
  // 用完不是错误——是断路器正常工作，所以是 danger 而不是隐藏。
  const showRework = reworkMaxWaves !== undefined && reworkMaxWaves > 0;
  const wavesUsed = reworkWavesUsed ?? 0;
  const reworkLevel =
    !showRework || wavesUsed === 0
      ? "normal"
      : wavesUsed >= (reworkMaxWaves ?? 0)
        ? "danger"
        : wavesUsed >= (reworkMaxWaves ?? 0) - 1
          ? "warning"
          : "normal";

  return (
    <div className={styles.bar}>
      <span>{t("dagSummary.tasksLabel", { count: tasks.length })}</span>
      <div className={styles.stats}>
        {parts.map((p, i) => (
          <span key={p.status}>
            {i > 0 && <span className={styles.separator}> · </span>}
            <span className={STATUS_CLASS[p.status]}>
              {p.count} {t(`dagSummary.status.${p.status}`, { defaultValue: p.status })}
            </span>
          </span>
        ))}
      </div>

      {/* 返工预算计数片。放在费用条**之前**：预算耗尽会直接决定 mission 能不能
          自我修复，比累计花费更需要被一眼看到。 */}
      {showRework && (wavesUsed > 0 || openDefects > 0) && (
        <span
          className={styles.reworkChip}
          data-level={reworkLevel}
          title={
            wavesUsed >= (reworkMaxWaves ?? 0)
              ? t("dagSummary.reworkExhaustedTooltip")
              : t("dagSummary.reworkTooltip", { used: wavesUsed, max: reworkMaxWaves })
          }
        >
          {t("dagSummary.reworkLabel", { used: wavesUsed, max: reworkMaxWaves })}
          {openDefects > 0 && (
            <span className={styles.reworkOpen}>
              {" "}
              {t("dagSummary.openDefects", { count: openDefects })}
            </span>
          )}
        </span>
      )}

      {/* FR-05.6: 费用进度条。预算是 MVP 硬编码的 $30，阈值与 TopBar 指标共用。 */}
      <div className={styles.costGroup}>
        <div
          className={styles.costTrack}
          role="progressbar"
          aria-valuenow={Math.round(percent)}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-label={t("dagSummary.costLabel")}
          title={t("dagSummary.costTooltip", {
            cost: totalCost.toFixed(2),
            budget: COST_BUDGET_USD,
          })}
        >
          <div
            className={`${styles.costFill} ${COST_FILL_CLASS[level]}`}
            style={{ width: `${percent}%` }}
          />
        </div>
        <span className={styles.costText} data-level={level}>
          ${totalCost.toFixed(2)} / ${COST_BUDGET_USD}
        </span>
      </div>
    </div>
  );
}
