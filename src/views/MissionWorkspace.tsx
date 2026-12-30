/**
 * CodeAgentCLI Desktop Phase 3: MissionWorkspace（阶段式 Mission 主界面，wireframes.md §4）。
 *
 * 把旧的 MissionsView / PreflightView / WorkspaceView / ReviewView / Delivery / Report
 * 统一收进一条 stage 导航里，保持「同一时刻只有一个 mission 上下文」：
 * - 阶段栏是导航器，不是强制向导；可用性由 mission.status（+ tasks 是否存在）推导。
 * - 生命周期操作（Stop / Restart / Export / Delete）统一收到底部状态条。
 * - 旧 view 仍可被 CommandPalette/深链直接打开；本页是标准入口。
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { save } from "@tauri-apps/plugin-dialog";
import { commands } from "../ipc";
import type { MissionStatus } from "../ipc/commands";
import { onMissionDelivered } from "../ipc/events";
import { formatBackendError } from "../i18n/format-error";
import { useTaskStore } from "../stores/task-store";
import { useUiStore, defaultMissionStage, type MissionStage } from "../stores/ui-store";
import { useRetryableFlow } from "../hooks/useRetryableFlow";
import { ApiKeyBanner } from "../components/onboarding/ApiKeyBanner";
import { Button } from "../components/ui";
import { MissionDraftStage } from "../components/mission/MissionDraftStage";
import { MissionDagStage } from "../components/mission/MissionDagStage";
import { DeliveryWorkspace } from "../components/mission/DeliveryWorkspace";
import { DeleteConfirmDialog } from "../components/mission/DeleteConfirmDialog";
import { RestartConfirmDialog } from "../components/mission/RestartConfirmDialog";
import { PreflightView } from "./PreflightView";
import { WorkspaceView } from "./WorkspaceView";
import { ReviewView } from "./ReviewView";
import { ReportView } from "./ReportView";
import styles from "./MissionWorkspace.module.css";

const STAGE_ORDER: MissionStage[] = [
  "draft",
  "preflight",
  "contract",
  "dag",
  "running",
  "review",
  "delivery",
  "report",
];

function stageUnlocked(stage: MissionStage, status: MissionStatus, hasTasks: boolean): boolean {
  const active = status === "planned" || status === "running" || status === "completed" || status === "failed";
  const terminal = status === "completed" || status === "failed";
  switch (stage) {
    case "draft":
      return status === "draft";
    case "preflight":
    case "contract":
      return status === "preflight" || active;
    case "dag":
      return hasTasks || active;
    case "running":
      return status === "running" || terminal;
    case "review":
      return status === "running" || terminal;
    case "delivery":
    case "report":
      return terminal;
  }
}

function statusTone(status: MissionStatus): string {
  switch (status) {
    case "completed":
      return styles.statusCompleted;
    case "failed":
      return styles.statusFailed;
    case "running":
    case "preflight":
    case "planned":
      return styles.statusActive;
    default:
      return "";
  }
}

export function MissionWorkspace() {
  const { t } = useTranslation("mission");
  const selectedMissionId = useTaskStore((s) => s.selectedMissionId);
  const missions = useTaskStore((s) => s.missions);
  const tasks = useTaskStore((s) => s.tasks);
  const setMissions = useTaskStore((s) => s.setMissions);
  const selectMission = useTaskStore((s) => s.selectMission);
  const setDetail = useTaskStore((s) => s.setDetail);
  const updateMissionStatus = useTaskStore((s) => s.updateMissionStatus);
  const removeMission = useTaskStore((s) => s.removeMission);

  const stage = useUiStore((s) => s.activeMissionStage);
  const setMissionStage = useUiStore((s) => s.setMissionStage);
  const setActivePreflight = useUiStore((s) => s.setActivePreflight);
  const openMissionComposer = useUiStore((s) => s.openMissionComposer);
  const setDagSelectedTaskId = useUiStore((s) => s.setDagSelectedTaskId);

  const [error, setError] = useState<string | null>(null);
  const [deliveryRefreshTicks, setDeliveryRefreshTicks] = useState<Record<string, number>>({});
  const [deleteDialogOpen, setDeleteDialogOpen] = useState(false);
  const [deleteTargetId, setDeleteTargetId] = useState<string | null>(null);
  const [restartDialogOpen, setRestartDialogOpen] = useState(false);
  const [restartTargetId, setRestartTargetId] = useState<string | null>(null);
  const [restartMode, setRestartMode] = useState<"full" | "failed_only">("full");

  const selectedMission = useMemo(
    () => missions.find((mission) => mission.id === selectedMissionId) ?? null,
    [missions, selectedMissionId],
  );
  const hasTasks = tasks.length > 0;

  // 首次加载 mission 列表 + 订阅 mission-delivered（刷新 Delivery stage）。
  useEffect(() => {
    commands.listMissions().then(setMissions).catch(console.error);
  }, [setMissions]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    onMissionDelivered((payload) => {
      setDeliveryRefreshTicks((ticks) => ({
        ...ticks,
        [payload.missionId]: (ticks[payload.missionId] ?? 0) + 1,
      }));
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // 没有选中的 mission 时默认选第一个（例如删除当前 mission 后）。
  useEffect(() => {
    if (!selectedMissionId && missions.length > 0) {
      selectMission(missions[0].id);
    }
  }, [missions, selectedMissionId, selectMission]);

  // 加载当前 mission 的 detail（tasks 供阶段可用性判断和底部状态条使用）。
  useEffect(() => {
    if (!selectedMissionId) return;
    let cancelled = false;
    commands
      .getMissionDetail(selectedMissionId)
      .then((detail) => {
        if (!cancelled && detail.mission.id === selectedMissionId) {
          setDetail(detail.tasks, detail.dependencies);
        }
      })
      .catch(console.error);
    return () => {
      cancelled = true;
    };
  }, [selectedMissionId, setDetail]);

  const prevMissionIdRef = useRef<string | null>(null);
  const prevStatusRef = useRef<string | null>(null);

  // 切换 mission → 重置到该 mission 状态的默认 stage，并清空选中任务。
  useEffect(() => {
    if (!selectedMissionId) {
      prevMissionIdRef.current = null;
      prevStatusRef.current = null;
      return;
    }
    if (prevMissionIdRef.current === selectedMissionId) return;
    prevMissionIdRef.current = selectedMissionId;
    const m = useTaskStore.getState().missions.find((item) => item.id === selectedMissionId);
    prevStatusRef.current = m?.status ?? null;
    // 显式跳转（如 Insights 异常点击 / 线程里的「查看报告」）已经用 openMissionReport
    // 设好了 report stage；挂载/切换时不要把它重置回默认 stage。
    const ui = useUiStore.getState();
    const keepsReport =
      ui.activeMissionStage === "report" &&
      ui.activeReportMissionId === selectedMissionId &&
      stageUnlocked("report", m?.status ?? "draft", hasTasks);
    setMissionStage(keepsReport ? "report" : defaultMissionStage(m?.status));
    setDagSelectedTaskId(null);
  }, [selectedMissionId, setMissionStage, setDagSelectedTaskId, hasTasks]);

  // 状态迁移自动换 stage：preflight→planned 落到 DAG；running→终态落到 Delivery。
  useEffect(() => {
    const status = selectedMission?.status ?? null;
    const prev = prevStatusRef.current;
    prevStatusRef.current = status;
    if (!status || !prev || prev === status) return;
    const currentStage = useUiStore.getState().activeMissionStage;
    if (prev === "preflight" && status === "planned" && (currentStage === "preflight" || currentStage === "contract")) {
      setMissionStage("dag");
    } else if (prev === "draft" && status === "preflight" && currentStage === "draft") {
      setMissionStage("preflight");
    } else if (prev === "planned" && status === "running" && currentStage === "dag") {
      setMissionStage("running");
    } else if (
      prev === "running" &&
      (status === "completed" || status === "failed") &&
      (currentStage === "running" || currentStage === "dag")
    ) {
      setMissionStage("delivery");
    }
  }, [selectedMission?.status, setMissionStage]);

  const effectiveStage: MissionStage =
    selectedMission && stageUnlocked(stage, selectedMission.status, hasTasks)
      ? stage
      : defaultMissionStage(selectedMission?.status);

  // Preflight/Contract stage 需要 ui-store 上的 activePreflightMissionId。
  useEffect(() => {
    if (!selectedMissionId) return;
    if (effectiveStage !== "preflight" && effectiveStage !== "contract") return;
    if (useUiStore.getState().activePreflightMissionId !== selectedMissionId) {
      setActivePreflight(selectedMissionId, null);
    }
  }, [effectiveStage, selectedMissionId, setActivePreflight]);

  // Report stage 需要 activeReportMissionId 指向当前 mission。
  useEffect(() => {
    if (!selectedMissionId) return;
    if (effectiveStage !== "report") return;
    if (useUiStore.getState().activeReportMissionId !== selectedMissionId) {
      useUiStore.getState().openMissionReport(selectedMissionId);
    }
  }, [effectiveStage, selectedMissionId]);

  const handleStop = useCallback(async () => {
    if (!selectedMissionId) return;
    try {
      await commands.stopMissionExecution(selectedMissionId);
      updateMissionStatus(selectedMissionId, "failed");
    } catch (e) {
      setError(formatBackendError(e));
    }
  }, [selectedMissionId, updateMissionStatus]);

  const handleExport = useCallback(async () => {
    if (!selectedMission) return;
    const defaultName = selectedMission.title
      .replace(/[^a-zA-Z0-9\u4e00-\u9fff_-]/g, "_")
      .substring(0, 60);
    const filePath = await save({
      title: t("exportTemplate"),
      defaultPath: `${defaultName}.mission.yaml`,
      filters: [{ name: "YAML", extensions: ["yaml", "yml"] }],
    });
    if (!filePath) return;
    try {
      await commands.exportMissionTemplate({
        mission_id: selectedMission.id,
        file_path: filePath,
      });
    } catch (e) {
      setError(formatBackendError(e));
    }
  }, [selectedMission, t]);

  const lastRestartArgsRef = useRef<{ missionId: string; mode: "full" | "failed_only" } | null>(
    null,
  );
  const restartFlow = useRetryableFlow({
    operation: "restart_mission",
    invoke: useCallback(async () => {
      const args = lastRestartArgsRef.current;
      if (!args) throw new Error("restartFlow.invoke called without prior args");
      const result = await commands.restartMission({
        mission_id: args.missionId,
        mode: args.mode,
        auto_start: true,
      });
      const detail =
        args.missionId === useTaskStore.getState().selectedMissionId
          ? await commands.getMissionDetail(args.missionId)
          : null;
      return { args, result, detail };
    }, []),
    onSuccess: useCallback(
      ({
        args,
        result,
        detail,
      }: {
        args: { missionId: string; mode: "full" | "failed_only" };
        result: Awaited<ReturnType<typeof commands.restartMission>>;
        detail: Awaited<ReturnType<typeof commands.getMissionDetail>> | null;
      }) => {
        updateMissionStatus(args.missionId, result.auto_started ? "running" : "planned");
        if (detail) setDetail(detail.tasks, detail.dependencies);
        setMissionStage(result.auto_started ? "running" : "dag");
      },
      [updateMissionStatus, setDetail, setMissionStage],
    ),
  });

  const handleRestartConfirm = useCallback(() => {
    if (!restartTargetId) return;
    lastRestartArgsRef.current = { missionId: restartTargetId, mode: restartMode };
    setRestartDialogOpen(false);
    setRestartTargetId(null);
    restartFlow.run();
  }, [restartTargetId, restartMode, restartFlow]);

  const handleDeleteConfirm = useCallback(
    async (cleanWorkspace: boolean) => {
      if (!deleteTargetId) return;
      try {
        await commands.deleteMission({
          mission_id: deleteTargetId,
          clean_workspace: cleanWorkspace,
        });
        removeMission(deleteTargetId);
      } catch (e) {
        setError(formatBackendError(e));
      } finally {
        setDeleteDialogOpen(false);
        setDeleteTargetId(null);
      }
    },
    [deleteTargetId, removeMission],
  );

  const handleFollowupCreated = useCallback(
    async (childMissionId: string, _repoPath: string) => {
      try {
        const detail = await commands.getMissionDetail(childMissionId);
        useTaskStore.getState().addMission(detail.mission);
        useTaskStore.getState().selectMission(childMissionId);
        useTaskStore.getState().setDetail(detail.tasks, detail.dependencies);
        setMissionStage(defaultMissionStage(detail.mission.status));
      } catch (e) {
        setError(formatBackendError(e));
      }
    },
    [setMissionStage],
  );

  if (!selectedMission) {
    return (
      <div className={styles.container} data-component="MissionWorkspace">
        <ApiKeyBanner />
        <div className={styles.emptyState}>
          <p>{t("workspace.empty")}</p>
          <Button variant="primary" onClick={() => openMissionComposer()}>
            {t("workspace.newMission")}
          </Button>
        </div>
      </div>
    );
  }

  const status = selectedMission.status;
  const terminal = status === "completed" || status === "failed";
  const completedCount = tasks.filter((task) => task.status === "completed").length;
  const failedCount = tasks.filter(
    (task) => task.status === "failed" || task.status === "cancelled",
  ).length;
  const selectedDeliveryRefreshTick = deliveryRefreshTicks[selectedMission.id] ?? 0;
  const deleteTarget = missions.find((m) => m.id === deleteTargetId);
  const restartTarget = missions.find((m) => m.id === restartTargetId);

  const renderStage = () => {
    switch (effectiveStage) {
      case "draft":
        return (
          <MissionDraftStage
            mission={selectedMission}
            onStageChange={(next) => setMissionStage(next)}
          />
        );
      case "preflight":
      case "contract":
        return <PreflightView stageFocus={effectiveStage} />;
      case "dag":
        return (
          <MissionDagStage
            missionId={selectedMission.id}
            missionStatus={status}
            onStageChange={(next) => setMissionStage(next)}
          />
        );
      case "running":
        return <WorkspaceView missionId={selectedMission.id} />;
      case "review":
        return <ReviewView missionId={selectedMission.id} />;
      case "delivery":
        return (
          <div className={styles.deliveryStage}>
            <DeliveryWorkspace
              missionId={selectedMission.id}
              missionStatus={status as Extract<MissionStatus, "completed" | "failed">}
              refreshKey={selectedDeliveryRefreshTick}
              onFollowupCreated={handleFollowupCreated}
            />
          </div>
        );
      case "report":
        return <ReportView />;
    }
  };

  return (
    <div className={styles.container} data-component="MissionWorkspace">
      <ApiKeyBanner />
      <header className={styles.header}>
        <div className={styles.titleRow}>
          <h1 className={styles.title} title={selectedMission.title}>
            {selectedMission.title}
          </h1>
          <span className={`${styles.status} ${statusTone(status)}`}>{status}</span>
        </div>
        <div className={styles.headerMeta}>
          <span>{selectedMission.description}</span>
        </div>
      </header>

      <nav className={styles.stepper} aria-label={t("workspace.stagesAria")}>
        {STAGE_ORDER.map((item, index) => {
          const unlocked = stageUnlocked(item, status, hasTasks);
          const active = effectiveStage === item;
          return (
            <button
              key={item}
              type="button"
              className={`${styles.stageTab} ${active ? styles.stageTabActive : ""}`}
              disabled={!unlocked}
              aria-current={active ? "step" : undefined}
              onClick={() => {
                if (unlocked) setMissionStage(item);
              }}
            >
              <span className={styles.stageIndex}>{index + 1}</span>
              <span>{t(`workspace.stages.${item}`)}</span>
            </button>
          );
        })}
      </nav>

      {error && (
        <div className={styles.errorBanner}>
          <span>{error}</span>
          <button type="button" onClick={() => setError(null)} title={t("workspace.dismiss")}>
            ×
          </button>
        </div>
      )}
      {restartFlow.failureBanner}

      <div className={styles.stageArea}>{renderStage()}</div>

      <footer className={styles.statusBar}>
        <div className={styles.statusSummary}>
          <span>
            {t("workspace.progress", {
              completed: completedCount,
              total: tasks.length,
            })}
          </span>
          <span className={styles.dot}>·</span>
          <span>${selectedMission.total_cost_usd.toFixed(2)}</span>
        </div>
        <div className={styles.actions}>
          {status === "running" && (
            <Button variant="ghost" size="sm" onClick={() => void handleStop()}>
              {t("workspace.stop")}
            </Button>
          )}
          {terminal && (
            <Button
              variant="ghost"
              size="sm"
              onClick={() => {
                setRestartTargetId(selectedMission.id);
                setRestartMode(failedCount > 0 ? "failed_only" : "full");
                setRestartDialogOpen(true);
              }}
            >
              {t("workspace.restart")}
            </Button>
          )}
          <Button variant="ghost" size="sm" onClick={() => void handleExport()}>
            {t("workspace.export")}
          </Button>
          {status !== "running" && (
            <Button
              variant="ghost"
              size="sm"
              onClick={() => {
                setDeleteTargetId(selectedMission.id);
                setDeleteDialogOpen(true);
              }}
            >
              {t("workspace.delete")}
            </Button>
          )}
        </div>
      </footer>

      <DeleteConfirmDialog
        open={deleteDialogOpen}
        missionTitle={deleteTarget?.title ?? ""}
        onClose={() => {
          setDeleteDialogOpen(false);
          setDeleteTargetId(null);
        }}
        onConfirm={handleDeleteConfirm}
      />

      <RestartConfirmDialog
        open={restartDialogOpen}
        missionTitle={restartTarget?.title ?? ""}
        mode={restartMode}
        failedCount={failedCount}
        totalCount={tasks.length}
        onClose={() => {
          setRestartDialogOpen(false);
          setRestartTargetId(null);
        }}
        onConfirm={handleRestartConfirm}
      />
    </div>
  );
}
