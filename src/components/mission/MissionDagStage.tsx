/**
 * CodeAgentCLI Desktop Phase 3: MissionWorkspace 的 DAG stage。
 *
 * 从旧 MissionsView 中抽出「单 mission 的任务图编辑 + Confirm/Start」部分：
 * - 任务图 / TaskDetailPanel / DefectPanel / rework 闭环 / StartMissionDialog
 * - 接收固定 missionId（单一上下文），不再自带 mission 列表侧栏
 * - 成功后通过 onStageChange("running") 推进到 Running stage
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands } from "../../ipc/commands";
import { formatBackendError } from "../../i18n/format-error";
import type { Complexity, TaskInfo } from "../../ipc/commands";
import { useTaskStore } from "../../stores/task-store";
import { useUiStore } from "../../stores/ui-store";
import { useTaskCosts } from "../../hooks/useTaskCosts";
import { useMissionRework } from "../../hooks/useMissionRework";
import { useRetryableFlow } from "../../hooks/useRetryableFlow";
import { Button } from "../ui";
import { TaskDAG } from "./TaskDAG";
import { TaskDetailPanel } from "./TaskDetailPanel";
import { AddTaskDialog, TaskEditDialog } from "./TaskEditDialog";
import { StartMissionDialog } from "./StartMissionDialog";
import { DefectPanel } from "./DefectPanel";
import { ReworkRequestDialog } from "./ReworkRequestDialog";
import { PlannerStreamPanel } from "./PlannerStreamPanel";
import { PlannerLoopPanel } from "./PlannerLoopPanel";
import styles from "./MissionDagStage.module.css";

interface MissionDagStageProps {
  missionId: string;
  missionStatus: string;
  onStageChange: (stage: "running") => void;
}

export function MissionDagStage({ missionId, missionStatus, onStageChange }: MissionDagStageProps) {
  const { t } = useTranslation("mission");
  const tasks = useTaskStore((s) => s.tasks);
  const dependencies = useTaskStore((s) => s.dependencies);
  const planning = useTaskStore((s) => s.planning);
  const error = useTaskStore((s) => s.error);
  const setDetail = useTaskStore((s) => s.setDetail);
  const addTaskLocal = useTaskStore((s) => s.addTaskLocal);
  const updateTaskLocal = useTaskStore((s) => s.updateTaskLocal);
  const removeTaskLocal = useTaskStore((s) => s.removeTaskLocal);
  const updateMissionStatus = useTaskStore((s) => s.updateMissionStatus);
  const setError = useTaskStore((s) => s.setError);
  const setPlanning = useTaskStore((s) => s.setPlanning);
  const setPlannerStream = useTaskStore((s) => s.setPlannerStream);
  const livePlannerSessionId = useTaskStore((s) => s.livePlannerSessionId);
  const plannerStream = useTaskStore((s) => s.plannerStream);

  const dagSelectedTaskId = useUiStore((s) => s.dagSelectedTaskId);
  const setDagSelectedTaskId = useUiStore((s) => s.setDagSelectedTaskId);

  const [editingTask, setEditingTask] = useState<TaskInfo | null>(null);
  const [addDialogOpen, setAddDialogOpen] = useState(false);
  const [startDialogOpen, setStartDialogOpen] = useState(false);
  const [reworkTask, setReworkTask] = useState<TaskInfo | null>(null);
  const [focusNodeId, setFocusNodeId] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    commands
      .getMissionDetail(missionId)
      .then((detail) => {
        if (!cancelled && detail.mission.id === missionId) {
          setDetail(detail.tasks, detail.dependencies);
        }
      })
      .catch(console.error);
    return () => {
      cancelled = true;
    };
  }, [missionId, setDetail]);

  const updateDagFromBackend = useCallback(async () => {
    try {
      const detail = await commands.getMissionDetail(missionId);
      setDetail(detail.tasks, detail.dependencies);
    } catch (e) {
      console.warn("[MissionDagStage] failed to refresh detail", e);
    }
  }, [missionId, setDetail]);

  const handleEditSave = useCallback(
    async (taskId: string, title: string, description: string, dependsOn: string[]) => {
      updateTaskLocal(taskId, { title, description });
      try {
        await commands.updateTask({ task_id: taskId, title, description });
        await commands.setTaskDependencies({ task_id: taskId, depends_on: dependsOn });
        await updateDagFromBackend();
      } catch {
        await updateDagFromBackend();
      }
    },
    [updateTaskLocal, updateDagFromBackend],
  );

  const handleDeleteTask = useCallback(
    async (taskId: string) => {
      removeTaskLocal(taskId);
      try {
        await commands.deleteTask(taskId);
      } catch {
        await updateDagFromBackend();
      }
    },
    [removeTaskLocal, updateDagFromBackend],
  );

  const handleAddTask = useCallback(
    async (
      title: string,
      description: string,
      complexity: Complexity,
      dependsOn: string[],
    ) => {
      try {
        const task = await commands.addTask({
          mission_id: missionId,
          title,
          description,
          complexity,
          depends_on: dependsOn,
        });
        const newDeps = dependsOn.map((d) => ({ task_id: task.id, depends_on: d }));
        addTaskLocal(task, newDeps);
      } catch (e) {
        setError(formatBackendError(e));
      }
    },
    [missionId, addTaskLocal, setError],
  );

  const handleConfirmAndStart = useCallback(async () => {
    try {
      if (missionStatus === "draft") {
        await commands.confirmMission(missionId);
        updateMissionStatus(missionId, "planned");
      }
      setStartDialogOpen(true);
    } catch (e) {
      setError(formatBackendError(e));
    }
  }, [missionId, missionStatus, updateMissionStatus, setError]);

  const lastStartArgsRef = useRef<{ missionId: string; repoPath: string } | null>(null);
  const startMissionFlow = useRetryableFlow({
    operation: "start_mission_execution",
    invoke: useCallback(async () => {
      const args = lastStartArgsRef.current;
      if (!args) throw new Error("startMissionFlow.invoke called without prior args");
      await commands.startMissionExecution({
        mission_id: args.missionId,
        repo_path: args.repoPath,
      });
      return args;
    }, []),
    onSuccess: useCallback(
      (args: { missionId: string; repoPath: string }) => {
        updateMissionStatus(args.missionId, "running");
        onStageChange("running");
      },
      [updateMissionStatus, onStageChange],
    ),
  });

  const handleStartMission = useCallback(
    (repoPath: string) => {
      lastStartArgsRef.current = { missionId, repoPath };
      setStartDialogOpen(false);
      startMissionFlow.run();
    },
    [missionId, startMissionFlow],
  );

  const { defects, summary: reworkSummary, reload: reloadRework, dismiss: dismissDefect } =
    useMissionRework(missionId, { onGraphChanged: updateDagFromBackend });

  const handleDismissDefect = useCallback(
    async (defectId: string) => {
      try {
        await dismissDefect(defectId);
      } catch (e) {
        setError(formatBackendError(e));
      }
    },
    [dismissDefect, setError],
  );

  const handleFocusTask = useCallback(
    (taskId: string) => {
      setDagSelectedTaskId(taskId);
      setFocusNodeId(taskId);
    },
    [setDagSelectedTaskId],
  );

  const handlePlanCancel = useCallback(() => {
    setPlanning(false);
    setPlannerStream((s) => ({
      ...s,
      status: "cancelled",
      elapsedMs: s.startTime ? Date.now() - s.startTime : s.elapsedMs,
    }));
  }, [setPlanning, setPlannerStream]);

  const selectedTask = dagSelectedTaskId
    ? (tasks.find((task) => task.id === dagSelectedTaskId) ?? null)
    : null;

  const { costByTaskId, agentNameByTaskId, totalCost } = useTaskCosts(missionId);

  const canConfirm = missionStatus === "draft" && tasks.length > 0 && !planning;
  const canStart = missionStatus === "planned";

  return (
    <div className={styles.stage} data-component="MissionDagStage">
      {error && <p className={styles.error}>{error}</p>}
      {startMissionFlow.failureBanner}

      {planning ? (
        <div className={styles.planningArea}>
          <PlannerStreamPanel state={plannerStream} onToggleCollapse={() => {
            setPlannerStream((s) => ({ ...s, collapsed: !s.collapsed }));
          }} fullHeight />
          <PlannerLoopPanel sessionId={livePlannerSessionId ?? undefined} isLive />
          <div className={styles.cancelBar}>
            <Button variant="ghost" size="sm" onClick={handlePlanCancel} style={{ color: "var(--color-error)" }}>
              {t("cancelPlanning")}
            </Button>
          </div>
        </div>
      ) : (
        <>
          <div className={styles.dagSection}>
            <TaskDAG
              tasks={tasks}
              dependencies={dependencies}
              onEditTask={setEditingTask}
              onDeleteTask={handleDeleteTask}
              onAddTask={() => setAddDialogOpen(true)}
              focusNodeId={focusNodeId}
              onFocusHandled={() => setFocusNodeId(null)}
              costByTaskId={costByTaskId}
              agentNameByTaskId={agentNameByTaskId}
              totalCost={totalCost}
              defects={defects}
              onRequestRework={reworkSummary?.enabled ? setReworkTask : undefined}
              reworkWavesUsed={reworkSummary?.wavesUsed}
              reworkMaxWaves={reworkSummary?.maxWaves}
            />
            <DefectPanel
              defects={defects}
              tasks={tasks}
              onFocusTask={handleFocusTask}
              onDismiss={handleDismissDefect}
            />
          </div>
          {tasks.length > 0 && (
            <TaskDetailPanel
              task={selectedTask}
              tasks={tasks}
              dependencies={dependencies}
              onClose={() => setDagSelectedTaskId(null)}
              onFocusTask={handleFocusTask}
              costUsd={selectedTask ? (costByTaskId[selectedTask.id] ?? 0) : 0}
              agentName={selectedTask ? agentNameByTaskId[selectedTask.id] : undefined}
            />
          )}
        </>
      )}

      {!planning && (canConfirm || canStart) && (
        <div className={styles.actionBar}>
          <Button
            variant="primary"
            size="md"
            onClick={handleConfirmAndStart}
            disabled={!canConfirm && !canStart}
          >
            {canStart ? t("startMission") : t("confirmAndStart")}
          </Button>
        </div>
      )}

      <TaskEditDialog
        task={editingTask}
        open={editingTask !== null}
        onClose={() => setEditingTask(null)}
        onSave={handleEditSave}
        allTasks={tasks}
        dependencies={dependencies}
      />

      <AddTaskDialog
        open={addDialogOpen}
        onClose={() => setAddDialogOpen(false)}
        onAdd={handleAddTask}
        existingTasks={tasks}
      />

      <StartMissionDialog
        open={startDialogOpen}
        missionId={missionId}
        onClose={() => setStartDialogOpen(false)}
        onStart={handleStartMission}
      />

      <ReworkRequestDialog
        open={reworkTask !== null}
        task={reworkTask}
        wavesUsed={reworkSummary?.wavesUsed}
        maxWaves={reworkSummary?.maxWaves}
        onClose={() => setReworkTask(null)}
        onSubmitted={() => reloadRework()}
      />
    </div>
  );
}
