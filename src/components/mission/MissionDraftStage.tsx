/**
 * CodeAgentCLI Desktop Phase 3: MissionWorkspace 的 Draft stage。
 *
 * draft mission 刚由 MissionComposer 创建时还没有任务图，这里提供两个出口：
 * - Start Preflight（推荐）：进入 Preflight/Contract stage 澄清需求并签约；
 * - Quick Plan：直接跑 planner 生成 DAG，成功后落到 DAG stage。
 */
import { useCallback } from "react";
import { useTranslation } from "react-i18next";
import { commands } from "../../ipc/commands";
import { formatBackendError } from "../../i18n/format-error";
import type { MissionInfo } from "../../ipc/commands";
import { useTaskStore } from "../../stores/task-store";
import { useUiStore } from "../../stores/ui-store";
import { useRetryableFlow } from "../../hooks/useRetryableFlow";
import { Button } from "../ui";
import { PlannerStreamPanel } from "./PlannerStreamPanel";
import { PlannerLoopPanel } from "./PlannerLoopPanel";
import styles from "./MissionDraftStage.module.css";

interface MissionDraftStageProps {
  mission: MissionInfo;
  onStageChange: (stage: "preflight" | "dag") => void;
}

export function MissionDraftStage({ mission, onStageChange }: MissionDraftStageProps) {
  const { t } = useTranslation("mission");
  const tasks = useTaskStore((s) => s.tasks);
  const planning = useTaskStore((s) => s.planning);
  const plannerStream = useTaskStore((s) => s.plannerStream);
  const livePlannerSessionId = useTaskStore((s) => s.livePlannerSessionId);
  const addMission = useTaskStore((s) => s.addMission);
  const setDetail = useTaskStore((s) => s.setDetail);
  const setPlanning = useTaskStore((s) => s.setPlanning);
  const setPlannerStream = useTaskStore((s) => s.setPlannerStream);
  const setLivePlannerSessionId = useTaskStore((s) => s.setLivePlannerSessionId);
  const updateMissionStatus = useTaskStore((s) => s.updateMissionStatus);

  const setActivePreflight = useUiStore((s) => s.setActivePreflight);

  const startPreflightFlow = useRetryableFlow({
    operation: "start_preflight",
    invoke: useCallback(
      () => commands.startPreflight({ mission_id: mission.id }),
      [mission.id],
    ),
    onSuccess: useCallback(
      (result: Awaited<ReturnType<typeof commands.startPreflight>>) => {
        updateMissionStatus(result.mission_id, "preflight");
        setActivePreflight(result.mission_id, result.session_id);
        onStageChange("preflight");
      },
      [updateMissionStatus, setActivePreflight, onStageChange],
    ),
  });

  const planFlow = useRetryableFlow({
    operation: "plan_mission",
    invoke: useCallback(async () => {
      const now = Date.now();
      setPlannerStream({
        visible: true,
        text: "",
        tokenCount: 0,
        startTime: now,
        elapsedMs: 0,
        status: "streaming",
        collapsed: false,
      });
      setLivePlannerSessionId(null);
      setPlanning(true);
      try {
        const result = await commands.planMission({ mission_id: mission.id });
        if (result.planner_session_id) {
          setLivePlannerSessionId(result.planner_session_id);
        }
        const detail = await commands.getMissionDetail(result.mission_id);
        return { result, detail };
      } finally {
        setPlanning(false);
      }
    }, [mission.id, setPlannerStream, setLivePlannerSessionId, setPlanning]),
    onSuccess: useCallback(
      ({
        detail,
      }: {
        result: Awaited<ReturnType<typeof commands.planMission>>;
        detail: Awaited<ReturnType<typeof commands.getMissionDetail>>;
      }) => {
        addMission(detail.mission);
        setDetail(detail.tasks, detail.dependencies);
        onStageChange("dag");
      },
      [addMission, setDetail, onStageChange],
    ),
  });

  const handleCancelPlanning = useCallback(() => {
    setPlanning(false);
    setPlannerStream((s) => ({
      ...s,
      status: "cancelled",
      elapsedMs: s.startTime ? Date.now() - s.startTime : s.elapsedMs,
    }));
    planFlow.reset();
  }, [setPlanning, setPlannerStream, planFlow]);

  const handleToggleStreamCollapse = useCallback(() => {
    setPlannerStream((s) => ({ ...s, collapsed: !s.collapsed }));
  }, [setPlannerStream]);

  const hasTasks = tasks.length > 0;
  const busy = planning || startPreflightFlow.state === "running";

  return (
    <div className={styles.stage} data-component="MissionDraftStage">
      <div className={styles.inner}>
        <section className={styles.card}>
          <div className={styles.eyebrow}>{t("workspace.draft.eyebrow")}</div>
          <h2 className={styles.title}>{mission.title}</h2>
          <p className={styles.description}>{mission.description}</p>
          <div className={styles.meta}>
            <span>{t("workspace.draft.statusLabel", { status: mission.status })}</span>
          </div>
        </section>

        {startPreflightFlow.failureBanner}
        {planFlow.failureBanner}

        {planning ? (
          <section className={styles.planningArea}>
            <PlannerStreamPanel
              state={plannerStream}
              onToggleCollapse={handleToggleStreamCollapse}
              fullHeight
            />
            <PlannerLoopPanel sessionId={livePlannerSessionId ?? undefined} isLive />
            <div className={styles.cancelBar}>
              <Button
                variant="ghost"
                size="sm"
                onClick={handleCancelPlanning}
                style={{ color: "var(--color-error)" }}
              >
                {t("cancelPlanning")}
              </Button>
            </div>
          </section>
        ) : (
          <section className={styles.choiceRow}>
            <div className={styles.choiceCard}>
              <h3>{t("workspace.draft.preflightTitle")}</h3>
              <p>{t("workspace.draft.preflightHint")}</p>
              <Button
                variant="primary"
                size="md"
                disabled={busy}
                onClick={() => startPreflightFlow.run()}
              >
                {startPreflightFlow.state === "running"
                  ? t("workspace.draft.startingPreflight")
                  : t("workspace.draft.startPreflight")}
              </Button>
            </div>
            <div className={styles.choiceCard}>
              <h3>{t("workspace.draft.quickPlanTitle")}</h3>
              <p>{t("workspace.draft.quickPlanHint")}</p>
              <Button
                variant="secondary"
                size="md"
                disabled={busy || hasTasks}
                onClick={() => planFlow.run()}
              >
                {t("workspace.draft.quickPlan")}
              </Button>
            </div>
          </section>
        )}

        {!planning && hasTasks && (
          <div className={styles.openDagRow}>
            <span>{t("workspace.draft.hasTasks", { count: tasks.length })}</span>
            <Button variant="secondary" size="sm" onClick={() => onStageChange("dag")}>
              {t("workspace.draft.openDag")}
            </Button>
          </div>
        )}

        {planFlow.state === "error" && (
          <div className={styles.errorHint}>
            {formatBackendError(t("workspace.planFailed"))}
          </div>
        )}
      </div>
    </div>
  );
}
