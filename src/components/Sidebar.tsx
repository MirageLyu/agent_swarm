/**
 * CodeAgentCLI Desktop Phase 2: 会话式侧栏。
 *
 * 一级结构（对标 wireframes.md §1）：
 * - 顶部：+ New Thread
 * - Threads：当前 Project 下的 user threads（点击切换 ThreadView）
 * - Missions：全局 Mission 列表（点击进入 Mission 视图；Phase 3 迁移为 MissionWorkspace）
 * - 底部：Insights / Settings
 *
 * 旧版 64px 图标轨 + hover 展开 + SidebarAgentList 已移除；Agent 列表在 Phase 3
 * 归入 MissionWorkspace 的 Running stage。
 */
import { useEffect, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { commands, onMissionStatusChanged } from "../ipc";
import type { MissionInfo, MissionStatus, ThreadRow } from "../ipc/commands";
import { useTaskStore } from "../stores/task-store";
import { useThreadStore } from "../stores/thread-store";
import { useUiStore } from "../stores/ui-store";
import styles from "./Sidebar.module.css";

function threadStatusDotClass(status: string): string {
  if (status === "running" || status === "mission_active" || status === "awaiting_approval") {
    return styles.dotActive;
  }
  if (status === "error") return styles.dotError;
  return "";
}

function missionStatusDotClass(status: MissionStatus | undefined): string {
  switch (status) {
    case "running":
    case "preflight":
    case "planned":
      return styles.dotActive;
    case "completed":
      return styles.dotSuccess;
    case "failed":
      return styles.dotError;
    default:
      return "";
  }
}

function ThreadListItem({
  thread,
  active,
  onSelect,
}: {
  thread: ThreadRow;
  active: boolean;
  onSelect: (thread: ThreadRow) => void;
}) {
  return (
    <button
      className={`${styles.item} ${active ? styles.itemActive : ""}`}
      onClick={() => onSelect(thread)}
      title={thread.title}
    >
      <span className={styles.itemTitle}>{thread.title}</span>
      <span className={`${styles.dot} ${threadStatusDotClass(thread.status)}`} />
    </button>
  );
}

export function Sidebar() {
  const { t } = useTranslation("nav");
  const activeView = useUiStore((s) => s.activeView);
  const setActiveView = useUiStore((s) => s.setActiveView);
  const openMissionComposer = useUiStore((s) => s.openMissionComposer);

  const activeProjectId = useThreadStore((s) => s.activeProjectId);
  const threadsByProject = useThreadStore((s) => s.threadsByProject);
  const activeThreadId = useThreadStore((s) => s.activeThreadId);
  const selectThread = useThreadStore((s) => s.selectThread);
  const createThread = useThreadStore((s) => s.createThread);

  const missions = useTaskStore((s) => s.missions);
  const setMissions = useTaskStore((s) => s.setMissions);
  const selectedMissionId = useTaskStore((s) => s.selectedMissionId);
  const selectMission = useTaskStore((s) => s.selectMission);
  const updateMissionStatus = useTaskStore((s) => s.updateMissionStatus);

  const threads = useMemo(
    () => (activeProjectId ? threadsByProject[activeProjectId] ?? [] : []),
    [threadsByProject, activeProjectId],
  );
  const userThreads = useMemo(
    () => threads.filter((thread) => thread.kind === "user" && !thread.archived),
    [threads],
  );

  // Mission 列表复用 task-store，与 MissionsView 同源；侧栏只负责首次加载和状态增量。
  useEffect(() => {
    commands
      .listMissions()
      .then((list) => setMissions(list))
      .catch(() => {
        // 侧栏 best-effort：MissionsView 打开时还会再拉一次
      });
  }, [setMissions, activeProjectId]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    onMissionStatusChanged((payload) => {
      updateMissionStatus(payload.mission_id, payload.to as MissionStatus);
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {
        // 事件订阅失败不阻塞侧栏渲染
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [updateMissionStatus]);

  const handleNewThread = async () => {
    const thread = await createThread();
    if (thread) setActiveView("thread");
  };

  const handleSelectThread = (thread: ThreadRow) => {
    void selectThread(thread.id);
    setActiveView("thread");
  };

  const handleSelectMission = (mission: MissionInfo) => {
    selectMission(mission.id);
    setActiveView("missions");
  };

  return (
    <aside className={styles.sidebar} data-component="Sidebar">
      <div className={styles.trafficLightSpacer} data-tauri-drag-region />
      <div className={styles.header}>
        <button
          className={styles.newThreadBtn}
          onClick={() => void handleNewThread()}
          disabled={!activeProjectId}
          title={activeProjectId ? t("newThread") : t("openRepositoryFirst")}
        >
          <span className={styles.plus}>+</span>
          <span>{t("newThread")}</span>
        </button>
      </div>

      <div className={styles.scrollArea}>
        <section className={styles.section}>
          <div className={styles.sectionHeader}>
            <span>{t("threads")}</span>
          </div>
          {userThreads.length === 0 ? (
            <div className={styles.empty}>{t("noThreads")}</div>
          ) : (
            <div className={styles.list}>
              {userThreads.map((thread) => (
                <ThreadListItem
                  key={thread.id}
                  thread={thread}
                  active={activeView === "thread" && thread.id === activeThreadId}
                  onSelect={handleSelectThread}
                />
              ))}
            </div>
          )}
        </section>

        <section className={styles.section}>
          <div className={styles.sectionHeader}>
            <span>{t("missions")}</span>
            <button
              className={styles.addBtn}
              onClick={() => openMissionComposer()}
              title={t("newMission")}
              aria-label={t("newMission")}
            >
              +
            </button>
          </div>
          {missions.length === 0 ? (
            <div className={styles.empty}>{t("noMissions")}</div>
          ) : (
            <div className={styles.list}>
              {missions.map((mission) => (
                <button
                  key={mission.id}
                  className={`${styles.item} ${
                    activeView === "missions" && mission.id === selectedMissionId
                      ? styles.itemActive
                      : ""
                  }`}
                  onClick={() => handleSelectMission(mission)}
                  title={mission.title}
                >
                  <span className={styles.itemTitle}>{mission.title}</span>
                  <span
                    className={`${styles.dot} ${missionStatusDotClass(mission.status)}`}
                  />
                </button>
              ))}
            </div>
          )}
        </section>
      </div>

      <nav className={styles.footer}>
        <button
          className={`${styles.footerItem} ${activeView === "insights" ? styles.itemActive : ""}`}
          onClick={() => setActiveView("insights")}
        >
          <svg width="16" height="16" viewBox="0 0 18 18" fill="none">
            <path
              d="M3 14l4-5 3 3 5-7"
              stroke="currentColor"
              strokeWidth="1.5"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
          <span>{t("insights")}</span>
        </button>
        <button
          className={`${styles.footerItem} ${activeView === "settings" ? styles.itemActive : ""}`}
          onClick={() => setActiveView("settings")}
        >
          <svg width="16" height="16" viewBox="0 0 18 18" fill="none">
            <circle cx="9" cy="9" r="2.5" stroke="currentColor" strokeWidth="1.5" />
            <path
              d="M9 2v2M9 14v2M2 9h2M14 9h2M4.2 4.2l1.4 1.4M12.4 12.4l1.4 1.4M4.2 13.8l1.4-1.4M12.4 5.6l1.4-1.4"
              stroke="currentColor"
              strokeWidth="1.5"
              strokeLinecap="round"
            />
          </svg>
          <span>{t("settings")}</span>
        </button>
      </nav>
    </aside>
  );
}
