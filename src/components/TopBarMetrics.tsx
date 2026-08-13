import { useEffect, useState, useRef, useCallback } from "react";
import { useTranslation } from "react-i18next";
import { commands } from "../ipc";
import type { SchedulerStatus, MissionCostSummary } from "../ipc/commands";
import { useTaskStore } from "../stores/task-store";
import { COST_BUDGET_USD, costLevel } from "../utils/cost-budget";
import styles from "./TopBarMetrics.module.css";

const REFRESH_INTERVAL = 3000;

function formatDuration(seconds: number): string {
  const m = Math.floor(seconds / 60);
  const s = seconds % 60;
  return `${m}m ${s}s`;
}

const COST_CLASS: Record<string, string> = {
  danger: styles.costDanger,
  warning: styles.costWarning,
  normal: styles.costNormal,
};

export function TopBarMetrics() {
  const { t } = useTranslation("nav");
  const [scheduler, setScheduler] = useState<SchedulerStatus | null>(null);
  const [cost, setCost] = useState<MissionCostSummary | null>(null);
  const [elapsed, setElapsed] = useState(0);
  const timerRef = useRef<ReturnType<typeof setInterval>>(undefined);
  const startTimeRef = useRef<number>(0);

  const missions = useTaskStore((s) => s.missions);
  const activeMission = missions.find(
    (m) => m.status === "running",
  );

  const fetchData = useCallback(async () => {
    try {
      const s = await commands.getSchedulerStatus();
      setScheduler(s);
    } catch {
      /* polled every few seconds; a transient failure self-heals on the next tick */
    }

    if (activeMission) {
      try {
        const c = await commands.getMissionCostSummary(activeMission.id);
        setCost(c);
      } catch {
        /* keep the last known cost rather than flashing zero */
      }
    }
  }, [activeMission]);

  useEffect(() => {
    fetchData();
    const id = setInterval(fetchData, REFRESH_INTERVAL);
    return () => clearInterval(id);
  }, [fetchData]);

  useEffect(() => {
    if (activeMission) {
      if (!startTimeRef.current) {
        startTimeRef.current = Date.now();
      }
      timerRef.current = setInterval(() => {
        setElapsed(Math.floor((Date.now() - startTimeRef.current) / 1000));
      }, 1000);
      return () => clearInterval(timerRef.current);
    } else {
      startTimeRef.current = 0;
      setElapsed(0);
    }
  }, [activeMission]);

  // FR-01.3: 指标区域只在有活跃 Mission 时出现。scheduler.active_agents > 0
  // 不作为显示条件——单跑 agent（无 mission）时这里既没有耗时基准也没有费用口径，
  // 显示出来只会是 0m 0s / $0.00 的空壳。
  if (!activeMission) return null;

  const totalAgents =
    scheduler ? scheduler.active_agents + scheduler.ready_tasks + scheduler.blocked_tasks : 0;
  const activeAgents = scheduler?.active_agents ?? 0;
  const totalCost = cost?.total_cost ?? 0;

  return (
    <div className={styles.metrics}>
      <div className={styles.badge}>
        <div className={styles.dot} />
        {t("metrics.agents")} <strong>{activeAgents}/{totalAgents}</strong>
      </div>
      <div className={styles.badge}>
        <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5">
          <circle cx="8" cy="8" r="6" />
          <path d="M8 5v3.5l2.5 1.5" />
        </svg>
        {formatDuration(elapsed)}
      </div>
      <div className={`${styles.badge} ${COST_CLASS[costLevel(totalCost)]}`}>
        <span>$</span>
        <strong>{totalCost.toFixed(2)}</strong> / ${COST_BUDGET_USD}
      </div>
    </div>
  );
}
