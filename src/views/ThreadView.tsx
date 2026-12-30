/**
 * CodeAgentCLI Desktop Phase 2: Thread 主页（单 ACP session 常驻主线）。
 *
 * 对标 `docs/design/desktop/wireframes.md` §2：
 * - Header：Thread 标题 + 状态 + Promote to Mission + session 恢复入口
 * - Mission 活动期：顶部状态条（stage + 打开 Mission），composer 明示“路由为 Mission Note”
 * - Timeline：用户/助手消息（markdown）、推理折叠块、工具调用、Mission 事件、
 *   Handoff 结果卡（MissionResultCard）
 * - 流式：订阅 thread-stream live 事件（text / reasoning / tool / status / error）
 * - Composer：Enter 发送 / Shift+Enter 换行，运行中切换为 Stop
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import Markdown from "react-markdown";
import type { Components } from "react-markdown";
import { ApiKeyBanner } from "../components/onboarding/ApiKeyBanner";
import { ApprovalCard } from "../components/approval/ApprovalCard";
import { DiffFileTree } from "../components/review/DiffFileTree";
import { DiffViewer } from "../components/review/DiffViewer";
import { Button } from "../components/ui";
import { commands } from "../ipc/commands";
import type {
  DiffFile,
  HandoffArtifact,
  ThreadMessageRow,
  ThreadRow,
} from "../ipc/commands";
import type { LiveThreadEvent } from "../stores/thread-store";
import { useApprovalStore } from "../stores/approval-store";
import { useTaskStore } from "../stores/task-store";
import { useThreadStore } from "../stores/thread-store";
import { useUiStore } from "../stores/ui-store";
import { openRepositoryAsProject } from "../utils/open-repository";
import styles from "./ThreadView.module.css";

const EMPTY_THREADS: ThreadRow[] = [];
const EMPTY_MESSAGES: ThreadMessageRow[] = [];
const EMPTY_HANDOFFS: HandoffArtifact[] = [];
const EMPTY_LIVE: LiveThreadEvent[] = [];

const markdownComponents: Components = {
  table: ({ children, ...props }) => (
    <div className={styles.tableWrapper}>
      <table {...props}>{children}</table>
    </div>
  ),
};

const OUTCOME_CLASS: Record<string, string> = {
  success: styles.outcomeSuccess,
  partial: styles.outcomePartial,
  failed: styles.outcomeFailed,
  cancelled: styles.outcomeCancelled,
};

const THREAD_STATUS_CLASS: Record<string, string> = {
  running: styles.statusRunning,
  mission_active: styles.statusMissionActive,
  awaiting_approval: styles.statusAwaitingApproval,
  error: styles.statusError,
};

function parseMetadata(raw: string): Record<string, unknown> {
  try {
    const parsed: unknown = JSON.parse(raw);
    return parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>) : {};
  } catch {
    return {};
  }
}

function formatCost(usd: number): string {
  if (!Number.isFinite(usd)) return "$0.00";
  return `$${usd.toFixed(usd >= 10 ? 0 : 2)}`;
}

function MissionResultCard({
  artifact,
  onViewMission,
  onViewReport,
}: {
  artifact: HandoffArtifact;
  onViewMission: (missionId: string) => void;
  onViewReport: (missionId: string) => void;
}) {
  const { t } = useTranslation("thread");
  const outcomeClass = OUTCOME_CLASS[artifact.outcome] ?? styles.outcomeCancelled;
  const mergeStatus = artifact.changes.merge_status;
  const mergeLabel = t(`mergeStatus.${mergeStatus}`, { defaultValue: mergeStatus });
  const defectCount = artifact.open_defects.length;

  return (
    <div className={styles.resultCard} data-artifact-id={artifact.artifact_id}>
      <div className={styles.resultHeader}>
        <span className={styles.resultTitle}>{artifact.mission.title}</span>
        <span className={`${styles.outcomeBadge} ${outcomeClass}`}>
          {t(`handoff.outcome.${artifact.outcome}`, { defaultValue: artifact.outcome })}
        </span>
      </div>
      <p className={styles.resultSummary}>{artifact.summary}</p>
      <div className={styles.resultMeta}>
        <span>
          {t("handoff.tasks", {
            completed: artifact.cost.tasks_completed,
            total: artifact.cost.tasks_total,
          })}
        </span>
        <span>{formatCost(artifact.cost.total_cost_usd)}</span>
        <span>{mergeLabel}</span>
        {defectCount > 0 && (
          <span className={styles.resultWarning}>
            {t("handoff.openDefects", { count: defectCount })}
          </span>
        )}
      </div>
      <div className={styles.resultActions}>
        {artifact.artifacts.report_id && (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => onViewReport(artifact.mission.id)}
          >
            {t("handoff.viewReport")}
          </Button>
        )}
        <Button
          size="sm"
          variant="secondary"
          onClick={() => onViewMission(artifact.mission.id)}
        >
          {t("handoff.viewDag")}
        </Button>
      </div>
    </div>
  );
}

function MessageRow({
  message,
  artifacts,
  onViewMission,
  onViewReport,
}: {
  message: ThreadMessageRow;
  artifacts: HandoffArtifact[];
  onViewMission: (missionId: string) => void;
  onViewReport: (missionId: string) => void;
}) {
  const { t } = useTranslation("thread");

  if (message.kind === "handoff") {
    const meta = parseMetadata(message.metadata);
    const artifactId = typeof meta.artifact_id === "string" ? meta.artifact_id : null;
    const missionId = typeof meta.mission_id === "string" ? meta.mission_id : null;
    const artifact = artifacts.find(
      (item) =>
        (artifactId !== null && item.artifact_id === artifactId) ||
        (missionId !== null && item.mission.id === missionId),
    );
    if (artifact) {
      return (
        <MissionResultCard
          artifact={artifact}
          onViewMission={onViewMission}
          onViewReport={onViewReport}
        />
      );
    }
    return <div className={styles.systemCard}>{message.content}</div>;
  }

  if (message.kind === "mission_event") {
    return <div className={styles.systemCard}>{message.content}</div>;
  }

  if (message.kind === "reasoning") {
    return (
      <details className={styles.reasoningBlock}>
        <summary className={styles.reasoningSummary}>{t("reasoning")}</summary>
        <div className={styles.reasoningBody}>{message.content}</div>
      </details>
    );
  }

  if (message.kind === "tool_use") {
    const meta = parseMetadata(message.metadata);
    const name = typeof meta.name === "string" ? meta.name : "tool";
    return (
      <details className={styles.toolBlock}>
        <summary>
          {t("toolUse")} · {name}
        </summary>
        <pre className={styles.toolPre}>{message.content}</pre>
      </details>
    );
  }

  if (message.kind === "tool_result") {
    const meta = parseMetadata(message.metadata);
    const isError = meta.is_error === true;
    const name = typeof meta.tool_name === "string" ? meta.tool_name : "tool";
    return (
      <details className={`${styles.toolBlock} ${isError ? styles.toolError : ""}`}>
        <summary>
          {isError ? t("toolError") : t("toolResult")} · {name}
        </summary>
        <pre className={styles.toolPre}>{message.content}</pre>
      </details>
    );
  }

  if (message.kind === "checkpoint") {
    return <div className={styles.checkpoint}>{message.content}</div>;
  }

  if (message.kind === "error" || message.role === "system") {
    return <div className={styles.errorRow}>{message.content}</div>;
  }

  if (message.role === "user") {
    return (
      <div className={styles.userMessage}>
        <div className={styles.messageLabel}>{t("userLabel")}</div>
        <div className={styles.userBubble}>{message.content}</div>
      </div>
    );
  }

  return (
    <div className={styles.assistantMessage}>
      <div className={styles.messageLabel}>{t("assistantLabel")}</div>
      <div className={styles.markdown}>
        <Markdown components={markdownComponents}>{message.content}</Markdown>
      </div>
    </div>
  );
}

type LiveItem =
  | { type: "text"; content: string }
  | { type: "reasoning"; content: string }
  | { type: "tool_use"; name: string; input: string }
  | { type: "tool_result"; name: string; content: string; isError: boolean }
  | { type: "error"; content: string };

function buildLiveItems(events: LiveThreadEvent[]): {
  items: LiveItem[];
  status: string | null;
} {
  const items: LiveItem[] = [];
  const toolIndex = new Map<string, number>();
  let status: string | null = null;

  for (const evt of events) {
    switch (evt.kind) {
      case "text_delta": {
        if (!evt.content) break;
        const last = items[items.length - 1];
        if (last && last.type === "text") last.content += evt.content;
        else items.push({ type: "text", content: evt.content });
        break;
      }
      case "reasoning_delta": {
        if (!evt.content) break;
        const last = items[items.length - 1];
        if (last && last.type === "reasoning") last.content += evt.content;
        else items.push({ type: "reasoning", content: evt.content });
        break;
      }
      case "tool_use_started":
      case "tool_use": {
        const meta = parseMetadata(evt.content);
        const id = typeof meta.id === "string" ? meta.id : `live-${evt.seq}`;
        const name = typeof meta.name === "string" ? meta.name : "tool";
        const input = meta.input !== undefined ? JSON.stringify(meta.input, null, 2) : "";
        const existingIdx = toolIndex.get(id);
        if (existingIdx !== undefined) {
          items[existingIdx] = { type: "tool_use", name, input };
        } else {
          toolIndex.set(id, items.length);
          items.push({ type: "tool_use", name, input });
        }
        break;
      }
      case "tool_result": {
        const meta = parseMetadata(evt.content);
        const name = typeof meta.tool_name === "string" ? meta.tool_name : "tool";
        const content = typeof meta.content === "string" ? meta.content : evt.content;
        items.push({
          type: "tool_result",
          name,
          content,
          isError: meta.is_error === true,
        });
        break;
      }
      case "status":
        status = evt.content || null;
        break;
      case "error":
        items.push({ type: "error", content: evt.content });
        break;
      default:
        break;
    }
  }

  return { items, status };
}

function LiveTimeline({ events }: { events: LiveThreadEvent[] }) {
  const { t } = useTranslation("thread");
  const { items, status } = useMemo(() => buildLiveItems(events), [events]);

  return (
    <>
      {items.map((item, index) => {
        switch (item.type) {
          case "text":
            return (
              <div key={index} className={styles.assistantMessage}>
                <div className={styles.messageLabel}>{t("assistantLabel")}</div>
                <div className={styles.markdown}>
                  <Markdown components={markdownComponents}>{item.content}</Markdown>
                </div>
              </div>
            );
          case "reasoning":
            return (
              <details key={index} className={styles.reasoningBlock} open>
                <summary className={styles.reasoningSummary}>{t("reasoning")}</summary>
                <div className={styles.reasoningBody}>{item.content}</div>
              </details>
            );
          case "tool_use":
            return (
              <details key={index} className={styles.toolBlock}>
                <summary>
                  {t("toolUse")} · {item.name}
                </summary>
                {item.input && <pre className={styles.toolPre}>{item.input}</pre>}
              </details>
            );
          case "tool_result":
            return (
              <details
                key={index}
                className={`${styles.toolBlock} ${item.isError ? styles.toolError : ""}`}
              >
                <summary>
                  {item.isError ? t("toolError") : t("toolResult")} · {item.name}
                </summary>
                <pre className={styles.toolPre}>{item.content}</pre>
              </details>
            );
          case "error":
            return (
              <div key={index} className={styles.errorRow}>
                {item.content}
              </div>
            );
          default:
            return null;
        }
      })}
      {status && <div className={styles.statusLine}>{status}</div>}
    </>
  );
}

function useEditorTheme(): "light" | "dark" {
  const [prefersDark, setPrefersDark] = useState(
    () => window.matchMedia("(prefers-color-scheme: dark)").matches,
  );
  useEffect(() => {
    const mql = window.matchMedia("(prefers-color-scheme: dark)");
    const handler = (e: MediaQueryListEvent) => setPrefersDark(e.matches);
    mql.addEventListener("change", handler);
    return () => mql.removeEventListener("change", handler);
  }, []);
  const docTheme = document.documentElement.getAttribute("data-theme");
  return docTheme === "dark" ? "dark" : docTheme === "light" ? "light" : prefersDark ? "dark" : "light";
}

export function ThreadView() {
  const { t } = useTranslation("thread");
  const editorTheme = useEditorTheme();

  const projects = useThreadStore((s) => s.projects);
  const activeProjectId = useThreadStore((s) => s.activeProjectId);
  const threadsByProject = useThreadStore((s) => s.threadsByProject);
  const activeThreadId = useThreadStore((s) => s.activeThreadId);
  const messagesByThread = useThreadStore((s) => s.messagesByThread);
  const handoffsByThread = useThreadStore((s) => s.handoffsByThread);
  const liveByThread = useThreadStore((s) => s.liveByThread);
  const sendingByThread = useThreadStore((s) => s.sendingByThread);
  const storeError = useThreadStore((s) => s.error);
  const createThread = useThreadStore((s) => s.createThread);
  const updateThreadSettings = useThreadStore((s) => s.updateThreadSettings);
  const sendMessage = useThreadStore((s) => s.sendMessage);
  const interruptThread = useThreadStore((s) => s.interruptThread);
  const resumeThreadSession = useThreadStore((s) => s.resumeThreadSession);

  const missions = useTaskStore((s) => s.missions);
  const selectMission = useTaskStore((s) => s.selectMission);
  const setMissions = useTaskStore((s) => s.setMissions);
  const approvalItems = useApprovalStore((s) => s.items);
  const setActiveView = useUiStore((s) => s.setActiveView);
  const openMissionComposer = useUiStore((s) => s.openMissionComposer);
  const openMissionReport = useUiStore((s) => s.openMissionReport);

  const [text, setText] = useState("");
  const [resuming, setResuming] = useState(false);
  const [sessionMode, setSessionMode] = useState<string | null>(null);
  const [modelDraft, setModelDraft] = useState("");
  const [diffOpen, setDiffOpen] = useState(false);
  const [diffFiles, setDiffFiles] = useState<DiffFile[]>([]);
  const [selectedDiffPath, setSelectedDiffPath] = useState<string | null>(null);
  const [diffLoading, setDiffLoading] = useState(false);
  const [diffError, setDiffError] = useState<string | null>(null);
  const [terminalError, setTerminalError] = useState<string | null>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const attemptedMissionLoadRef = useRef<Set<string>>(new Set());

  const activeProject =
    projects.find((project) => project.id === activeProjectId) ?? null;
  const selectedDiff =
    diffFiles.find((file) => file.path === selectedDiffPath) ?? null;
  const threads = activeProjectId
    ? (threadsByProject[activeProjectId] ?? EMPTY_THREADS)
    : EMPTY_THREADS;
  const thread = threads.find((item) => item.id === activeThreadId) ?? null;
  const messages = activeThreadId
    ? (messagesByThread[activeThreadId] ?? EMPTY_MESSAGES)
    : EMPTY_MESSAGES;
  const handoffs = activeThreadId
    ? (handoffsByThread[activeThreadId] ?? EMPTY_HANDOFFS)
    : EMPTY_HANDOFFS;
  const live = activeThreadId ? (liveByThread[activeThreadId] ?? EMPTY_LIVE) : EMPTY_LIVE;
  const sending = activeThreadId ? sendingByThread[activeThreadId] === true : false;

  const activeMission = thread?.active_mission_id
    ? (missions.find((mission) => mission.id === thread.active_mission_id) ?? null)
    : null;
  const activeMissionId = thread?.active_mission_id ?? null;
  const activeMissionTitle = activeMission?.title ?? activeMissionId ?? "";

  // Phase 4: Thread 内联审批 —— 汇总本 Thread 关联（active / 历史 handoff / 事件消息）的 pending 审批。
  const threadMissionIds = useMemo(() => {
    const ids = new Set<string>();
    if (activeMissionId) ids.add(activeMissionId);
    if (thread?.mission_id) ids.add(thread.mission_id);
    for (const message of messages) {
      const meta = parseMetadata(message.metadata);
      if (typeof meta.mission_id === "string" && meta.mission_id) {
        ids.add(meta.mission_id);
      }
    }
    for (const artifact of handoffs) ids.add(artifact.mission.id);
    return ids;
  }, [activeMissionId, thread?.mission_id, messages, handoffs]);

  const threadApprovals = useMemo(
    () => approvalItems.filter((approval) => threadMissionIds.has(approval.mission_id)),
    [approvalItems, threadMissionIds],
  );

  // active mission 不在 task-store 的列表里时（如直接从 Thread 升级）补拉一次，保证标题/状态实时。
  useEffect(() => {
    if (!activeMissionId) return;
    if (missions.some((mission) => mission.id === activeMissionId)) return;
    if (attemptedMissionLoadRef.current.has(activeMissionId)) return;
    attemptedMissionLoadRef.current.add(activeMissionId);
    let cancelled = false;
    commands
      .listMissions()
      .then((list) => {
        if (!cancelled) setMissions(list);
      })
      .catch(() => {
        // best-effort：失败时 banner 仍显示 mission id
      });
    return () => {
      cancelled = true;
    };
  }, [activeMissionId, missions, setMissions]);

  // 切换 Thread 时重置 composer 与 session 提示。
  useEffect(() => {
    setText("");
    setSessionMode(null);
  }, [activeThreadId]);

  // Thread 级 model 覆盖：后端返回新值后同步输入框。
  useEffect(() => {
    setModelDraft(thread?.model ?? "");
  }, [activeThreadId, thread?.model]);

  // 切换 Project 时关闭 diff 面板并清空旧状态。
  useEffect(() => {
    setDiffOpen(false);
    setDiffFiles([]);
    setSelectedDiffPath(null);
    setDiffError(null);
    setTerminalError(null);
  }, [activeProjectId]);

  const loadProjectDiff = useCallback(async () => {
    if (!activeProjectId) return;
    setDiffLoading(true);
    setDiffError(null);
    try {
      const response = await commands.getProjectDiff(activeProjectId);
      setDiffFiles(response.files);
      setSelectedDiffPath((prev) => {
        if (prev && response.files.some((file) => file.path === prev)) return prev;
        return response.files[0]?.path ?? null;
      });
    } catch (err) {
      setDiffError(err instanceof Error ? err.message : String(err));
    } finally {
      setDiffLoading(false);
    }
  }, [activeProjectId]);

  // 新消息 / 流式事件到达时滚动到底部。
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
  }, [activeThreadId, messages.length, live.length, sending]);

  const handleOpenRepo = useCallback(async () => {
    try {
      await openRepositoryAsProject();
    } catch {
      // dialog 取消或 IPC 错误：保持空态
    }
  }, []);

  const handleNewThread = useCallback(async () => {
    const created = await createThread();
    if (created) setActiveView("thread");
  }, [createThread, setActiveView]);

  const handleSend = useCallback(async () => {
    if (!activeThreadId || !text.trim() || sending) return;
    const content = text;
    setText("");
    const summary = await sendMessage(activeThreadId, content);
    if (!summary) return;
    if (summary.status === "routed_mission_note") {
      setSessionMode("note");
    } else if (summary.context_mode) {
      setSessionMode(summary.context_mode);
    }
  }, [activeThreadId, text, sending, sendMessage]);

  const handleStop = useCallback(() => {
    if (!activeThreadId) return;
    void interruptThread(activeThreadId);
  }, [activeThreadId, interruptThread]);

  const handleResume = useCallback(async () => {
    if (!activeThreadId) return;
    setResuming(true);
    try {
      await resumeThreadSession(activeThreadId);
    } finally {
      setResuming(false);
    }
  }, [activeThreadId, resumeThreadSession]);

  const handlePromote = useCallback(() => {
    if (!thread) return;
    const lastUser = [...messages]
      .reverse()
      .find((message) => message.role === "user" && message.kind === "text");
    const prompt = (lastUser?.content ?? thread.title).slice(0, 2000);
    openMissionComposer({ prompt, threadId: thread.id });
  }, [thread, messages, openMissionComposer]);

  const handleViewMission = useCallback(
    (missionId: string) => {
      selectMission(missionId);
      setActiveView("missions");
    },
    [selectMission, setActiveView],
  );

  const handleViewReport = useCallback(
    (missionId: string) => {
      selectMission(missionId);
      openMissionReport(missionId);
    },
    [selectMission, openMissionReport],
  );

  const handleOpenActiveMission = useCallback(() => {
    if (!activeMissionId) return;
    selectMission(activeMissionId);
    setActiveView("missions");
  }, [activeMissionId, selectMission, setActiveView]);

  const handleToggleDiff = useCallback(() => {
    setDiffOpen((prev) => {
      const next = !prev;
      if (next) void loadProjectDiff();
      return next;
    });
  }, [loadProjectDiff]);

  const handleOpenTerminal = useCallback(async () => {
    if (!activeProject?.repo_path) return;
    setTerminalError(null);
    try {
      await commands.openInTerminal(activeProject.repo_path);
    } catch (err) {
      setTerminalError(err instanceof Error ? err.message : String(err));
    }
  }, [activeProject]);

  const handleModelCommit = useCallback(() => {
    if (!thread) return;
    const next = modelDraft.trim();
    const current = (thread.model ?? "").trim();
    if (next === current) return;
    void updateThreadSettings({ thread_id: thread.id, model: next });
  }, [thread, modelDraft, updateThreadSettings]);

  const handleProfileChange = useCallback(
    (value: string) => {
      if (!thread) return;
      void updateThreadSettings({ thread_id: thread.id, profile: value });
    },
    [thread, updateThreadSettings],
  );

  const handlePermissionChange = useCallback(
    (value: string) => {
      if (!thread) return;
      void updateThreadSettings({ thread_id: thread.id, permission_policy: value });
    },
    [thread, updateThreadSettings],
  );

  const handleComposerKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
      if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
        e.preventDefault();
        void handleSend();
      }
    },
    [handleSend],
  );

  if (!activeProjectId) {
    return (
      <div className={styles.threadView}>
        <ApiKeyBanner />
        <div className={styles.emptyState}>
          <div className={styles.emptyTitle}>{t("noProject.title")}</div>
          <div className={styles.emptyDescription}>{t("noProject.description")}</div>
          <Button variant="primary" onClick={() => void handleOpenRepo()}>
            {t("noProject.action")}
          </Button>
        </div>
      </div>
    );
  }

  if (!thread) {
    return (
      <div className={styles.threadView}>
        <ApiKeyBanner />
        <div className={styles.emptyState}>
          <div className={styles.emptyTitle}>{t("noThread.title")}</div>
          <div className={styles.emptyDescription}>{t("noThread.description")}</div>
          <Button variant="primary" onClick={() => void handleNewThread()}>
            {t("noThread.action")}
          </Button>
        </div>
      </div>
    );
  }

  const statusLabel = t(`status.${thread.status}`, { defaultValue: thread.status });
  const modelLabel = thread.model?.trim() || t("defaultModel");
  const sessionHint = sessionMode
    ? t(`sessionHint.${sessionMode}`, { defaultValue: sessionMode })
    : null;

  return (
    <div className={styles.threadView} data-component="ThreadView">
      <ApiKeyBanner />
      <header className={styles.header}>
        <div className={styles.headerText}>
          <div className={styles.kicker}>{t("projectThread")}</div>
          <h1 className={styles.threadTitle} title={thread.title}>
            {thread.title}
          </h1>
        </div>
        <div className={styles.headerActions}>
          <span
            className={`${styles.statusChip} ${THREAD_STATUS_CLASS[thread.status] ?? ""}`}
          >
            {statusLabel}
          </span>
          <Button
            size="sm"
            variant="ghost"
            onClick={handleToggleDiff}
            title={t("diff.toggle")}
          >
            {t("diff.toggle")}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            onClick={() => void handleOpenTerminal()}
            disabled={!activeProject?.repo_path}
            title={t("terminal.open")}
          >
            {t("terminal.open")}
          </Button>
          <Button
            size="sm"
            variant="secondary"
            onClick={handlePromote}
            disabled={Boolean(activeMissionId)}
            title={
              activeMissionId ? t("promoteDisabledMissionActive") : t("promoteToMission")
            }
          >
            {t("promoteToMission")}
          </Button>
        </div>
      </header>

      {activeMissionId && (
        <div className={styles.missionBanner}>
          <div className={styles.missionBannerLeft}>
            {activeMission && (
              <span className={styles.missionStatusChip}>
                {t(`missionStatus.${activeMission.status}`, { defaultValue: activeMission.status })}
                {activeMission.task_count > 0
                  ? ` · ${t("missionProgress", {
                      completed: activeMission.completed_count,
                      total: activeMission.task_count,
                    })}`
                  : ""}
              </span>
            )}
            <span className={styles.missionBannerText}>
              {t("missionActiveBanner", { title: activeMissionTitle })}
            </span>
          </div>
          <Button size="sm" variant="secondary" onClick={handleOpenActiveMission}>
            {t("openMission")}
          </Button>
        </div>
      )}

      {thread.status === "error" && (
        <div className={styles.errorBanner}>
          <span>{t("errorBanner")}</span>
          <Button
            size="sm"
            variant="secondary"
            onClick={() => void handleResume()}
            disabled={resuming}
          >
            {t("resumeSession")}
          </Button>
        </div>
      )}

      {terminalError && (
        <div className={styles.errorBanner}>
          <span>{terminalError}</span>
        </div>
      )}

      {diffOpen && (
        <div className={styles.diffPanel} data-component="ThreadDiffPanel">
          <div className={styles.diffPanelHeader}>
            <span className={styles.diffPanelTitle}>{t("diff.title")}</span>
            {diffLoading && (
              <span className={styles.diffLoading}>{t("diff.loading")}</span>
            )}
            {diffError && (
              <span className={styles.diffError} title={diffError}>
                {diffError}
              </span>
            )}
            <div className={styles.diffPanelActions}>
              <Button
                size="sm"
                variant="ghost"
                onClick={() => void loadProjectDiff()}
              >
                {t("diff.refresh")}
              </Button>
              <Button
                size="sm"
                variant="ghost"
                onClick={() => setDiffOpen(false)}
              >
                {t("diff.close")}
              </Button>
            </div>
          </div>
          <div className={styles.diffPanelBody}>
            <DiffFileTree
              files={diffFiles}
              selectedPath={selectedDiffPath}
              onSelect={setSelectedDiffPath}
            />
            <DiffViewer file={selectedDiff} theme={editorTheme} />
          </div>
        </div>
      )}

      <div className={styles.timeline} ref={scrollRef}>
        {messages.length === 0 && live.length === 0 && !sending && (
          <div className={styles.timelineEmpty}>{t("timeline.empty")}</div>
        )}
        {messages.map((message) => (
          <MessageRow
            key={message.id}
            message={message}
            artifacts={handoffs}
            onViewMission={handleViewMission}
            onViewReport={handleViewReport}
          />
        ))}
        {live.length > 0 && <LiveTimeline events={live} />}
        {sending && live.length === 0 && (
          <div className={styles.thinkingLine}>{t("sending")}</div>
        )}
      </div>

      {threadApprovals.length > 0 && (
        <div className={styles.approvalTray} data-component="ThreadApprovals">
          <div className={styles.approvalTrayTitle}>
            {t("inlineApprovals.title", { count: threadApprovals.length })}
          </div>
          <div className={styles.approvalTrayList}>
            {threadApprovals.map((approval) => (
              <ApprovalCard key={approval.id} approval={approval} />
            ))}
          </div>
        </div>
      )}

      <div className={styles.composerArea}>
        {activeMissionId && (
          <div className={styles.routeHint}>{t("noteRouteHint")}</div>
        )}
        {storeError && (
          <div className={styles.composerError} title={storeError}>
            {storeError}
          </div>
        )}
        <div className={styles.composer}>
          <textarea
            className={styles.textarea}
            value={text}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={handleComposerKeyDown}
            placeholder={
              activeMissionId ? t("composerNotePlaceholder") : t("composerPlaceholder")
            }
            rows={3}
          />
          <div className={styles.composerFooter}>
            <div className={styles.composerMeta}>
              <input
                className={styles.modelInput}
                value={modelDraft}
                onChange={(e) => setModelDraft(e.target.value)}
                onBlur={handleModelCommit}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    handleModelCommit();
                    e.currentTarget.blur();
                  }
                }}
                placeholder={modelLabel}
                title={t("modelLabel")}
                aria-label={t("modelLabel")}
                spellCheck={false}
              />
              <select
                className={styles.settingSelect}
                value={thread.profile ?? ""}
                onChange={(e) => handleProfileChange(e.target.value)}
                title={t("settings.profile")}
                aria-label={t("settings.profile")}
              >
                <option value="">{t("settings.profileDefault")}</option>
                <option value="coding">{t("settings.profileCoding")}</option>
                <option value="chat">{t("settings.profileChat")}</option>
              </select>
              <select
                className={styles.settingSelect}
                value={thread.permission_policy ?? ""}
                onChange={(e) => handlePermissionChange(e.target.value)}
                title={t("settings.permission")}
                aria-label={t("settings.permission")}
              >
                <option value="">{t("settings.permissionDefault")}</option>
                <option value="auto_allow">{t("settings.permissionAutoAllow")}</option>
                <option value="auto_deny">{t("settings.permissionAutoDeny")}</option>
              </select>
              {sessionHint && <span className={styles.sessionHint}>{sessionHint}</span>}
            </div>
            <div className={styles.composerActions}>
              {sending ? (
                <Button variant="danger" size="sm" onClick={handleStop}>
                  {t("stop")}
                </Button>
              ) : (
                <Button
                  variant="primary"
                  size="sm"
                  onClick={() => void handleSend()}
                  disabled={!text.trim()}
                >
                  {t("send")}
                </Button>
              )}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
