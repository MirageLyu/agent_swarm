import { useEffect, useCallback, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { commands, onAgentStarted, onTaskStatusChanged, onMissionStatusChanged } from "../ipc";
import { useAgentStore } from "../stores/agent-store";
import type { SidebarAgent } from "../stores/agent-store";
import { useUiStore } from "../stores/ui-store";
import { useTaskStore } from "../stores/task-store";
import styles from "./SidebarAgentList.module.css";

export function SidebarAgentList() {
  const { t } = useTranslation("nav");
  const sidebarAgents = useAgentStore((s) => s.sidebarAgents);
  const setSidebarAgents = useAgentStore((s) => s.setSidebarAgents);
  const setActiveAgent = useAgentStore((s) => s.setActiveAgent);
  const setFilterMissionId = useAgentStore((s) => s.setFilterMissionId);
  // FR-06.3: focus 模式由 ui-store.workspaceMode 驱动。此前这里写的是
  // agent-store.setViewMode —— 那个字段没有任何消费者，点击后视图纹丝不动。
  const setWorkspaceMode = useUiStore((s) => s.setWorkspaceMode);
  const setActiveView = useUiStore((s) => s.setActiveView);
  const missions = useTaskStore((s) => s.missions);
  const tasks = useTaskStore((s) => s.tasks);
  const activeMission = missions.find((m) => m.status === "running");

  // task_id → 真实标题。task-store 还没加载到该 mission 的任务时回退到短 id。
  const taskTitleById = useMemo(() => {
    const map: Record<string, string> = {};
    for (const task of tasks) map[task.id] = task.title;
    return map;
  }, [tasks]);

  const loadAgents = useCallback(async () => {
    if (!activeMission) {
      setSidebarAgents([]);
      return;
    }
    try {
      const list = await commands.listAgentsByMission(activeMission.id);
      const agents: SidebarAgent[] = list.map((a) => ({
        id: a.id,
        name: a.name,
        status: a.status as SidebarAgent["status"],
        taskTitle: a.task_id
          ? (taskTitleById[a.task_id] ?? `Task: ${a.task_id.substring(0, 8)}`)
          : t("sidebarAgents.idle"),
      }));
      setSidebarAgents(agents);
    } catch {
      /* sidebar is best-effort; event-driven reloads will retry */
    }
  }, [activeMission, setSidebarAgents, taskTitleById, t]);

  useEffect(() => {
    loadAgents();
  }, [loadAgents]);

  useEffect(() => {
    const cleanups = [
      onAgentStarted(() => loadAgents()),
      onTaskStatusChanged(() => loadAgents()),
      onMissionStatusChanged(() => loadAgents()),
    ];
    return () => { cleanups.forEach((p) => p.then((fn) => fn())); };
  }, [loadAgents]);

  const handleClick = useCallback(
    (agentId: string) => {
      // Sidebar 入口是独立的 Workspace 视图（无 mission 上下文）——清掉上一次
      // Mission Running stage 留下的全局过滤，否则会停留在旧 mission 的过滤结果上。
      setFilterMissionId(null);
      setActiveAgent(agentId);
      setWorkspaceMode("focus");
      setActiveView("workspace");
    },
    [setFilterMissionId, setActiveAgent, setWorkspaceMode, setActiveView],
  );

  if (sidebarAgents.length === 0 && !activeMission) return null;

  return (
    <div className={styles.section}>
      <div className={styles.divider} />
      <div className={styles.label}>{t("sidebarAgents.label")}</div>
      {sidebarAgents.length === 0 ? (
        <div className={styles.empty}>{t("sidebarAgents.empty")}</div>
      ) : (
        sidebarAgents.map((agent) => (
          <button
            key={agent.id}
            type="button"
            className={styles.agentRow}
            onClick={() => handleClick(agent.id)}
          >
            <div className={styles.statusDot} data-status={agent.status} />
            <span className={styles.agentName}>{agent.name}</span>
            <span className={styles.taskTitle}>{agent.taskTitle}</span>
          </button>
        ))
      )}
    </div>
  );
}
