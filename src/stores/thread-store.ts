/**
 * CodeAgentCLI Desktop Phase 2: Project → Thread → Mission 状态 store。
 *
 * 单一真源在后端 SQLite（`projects` / `threads` / `thread_messages` /
 * `thread_handoffs`）；本 store 只做缓存 + 事件增量。
 *
 * 事件流：
 * - `thread-message-created` → 去重追加到对应 Thread 的消息列表；
 * - `thread-stream`          → 临时 live 事件（文本/推理/工具/状态），
 *                              收到 assistant 消息落库或 `done` 后清理；
 * - `thread-status-changed`  → 更新 Thread 的 status / session / active mission；
 * - `thread-handoff-ready`   → 追加 Handoff artifact（Mission 结果卡数据源）。
 */
import { create } from "zustand";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { commands } from "../ipc/commands";
import type {
  CreateMissionFromComposerRequest,
  CreateMissionFromComposerResponse,
  CreateProjectRequest,
  GetOrCreateProjectRequest,
  HandoffArtifact,
  ProjectRow,
  PromoteThreadToMissionRequest,
  PromoteThreadToMissionResponse,
  ThreadHandoffRow,
  ThreadMessageRow,
  ThreadRow,
  ThreadTurnSummary,
  UpdateThreadSettingsRequest,
} from "../ipc/commands";
import {
  onThreadHandoffReady,
  onThreadMessageCreated,
  onThreadStatusChanged,
  onThreadStream,
} from "../ipc/events";
import { useTaskStore } from "./task-store";
import { useUiStore } from "./ui-store";

export interface LiveThreadEvent {
  seq: number;
  messageId: string;
  kind: string;
  content: string;
}

/// 流式 live 缓冲上限（防止长回答生成海量 delta 事件把 WebContent 内存吃爆，
/// 历史表现为白屏）。文本类 delta 相邻合并，其余事件按数量滚动保留尾部。
/// 完整内容仍由后端落库的 assistant 消息承载，这里只服务当前 turn 的实时预览。
export const MAX_LIVE_EVENTS = 200;
export const MAX_LIVE_TEXT_CHARS = 64 * 1024;

const COALESCED_KINDS = new Set(["text_delta", "reasoning_delta"]);

function appendLiveEvent(
  prev: LiveThreadEvent[],
  payload: { thread_id: string; message_id: string; kind: string; content: string },
): LiveThreadEvent[] {
  const last = prev[prev.length - 1];
  if (
    last &&
    COALESCED_KINDS.has(payload.kind) &&
    last.kind === payload.kind &&
    last.messageId === payload.message_id
  ) {
    const merged = last.content + payload.content;
    const content =
      merged.length > MAX_LIVE_TEXT_CHARS
        ? merged.slice(merged.length - MAX_LIVE_TEXT_CHARS)
        : merged;
    return [...prev.slice(0, -1), { ...last, content }];
  }

  const seq = last ? last.seq + 1 : 1;
  const next: LiveThreadEvent[] = [
    ...prev,
    {
      seq,
      messageId: payload.message_id,
      kind: payload.kind,
      content: payload.content,
    },
  ];
  return next.length > MAX_LIVE_EVENTS
    ? next.slice(next.length - MAX_LIVE_EVENTS)
    : next;
}

const ACTIVE_PROJECT_KEY = "agent_swarm.desktop.activeProjectId";
const ACTIVE_THREAD_KEY = "agent_swarm.desktop.activeThreadId";

function readLocal(key: string): string | null {
  try {
    return typeof window !== "undefined" && window.localStorage
      ? window.localStorage.getItem(key)
      : null;
  } catch {
    return null;
  }
}

function writeLocal(key: string, value: string | null): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    if (value === null) window.localStorage.removeItem(key);
    else window.localStorage.setItem(key, value);
  } catch {
    // storage 不可用时忽略：只影响下次启动恢复 active 选择
  }
}

function parseHandoffArtifacts(rows: ThreadHandoffRow[]): HandoffArtifact[] {
  const out: HandoffArtifact[] = [];
  for (const row of rows) {
    try {
      const parsed = JSON.parse(row.artifact_json) as HandoffArtifact;
      if (parsed && typeof parsed.artifact_id === "string") out.push(parsed);
    } catch {
      // 跳过损坏的 artifact_json，不阻塞整个 Thread
    }
  }
  return out;
}

function upsertMessage(
  list: ThreadMessageRow[] | undefined,
  message: ThreadMessageRow,
): ThreadMessageRow[] {
  const existing = list ?? [];
  if (existing.some((m) => m.id === message.id)) return existing;
  return [...existing, message];
}

function upsertThreadInList(
  list: ThreadRow[] | undefined,
  thread: ThreadRow,
): ThreadRow[] {
  const existing = list ?? [];
  const idx = existing.findIndex((t) => t.id === thread.id);
  if (idx === -1) return [thread, ...existing];
  const next = existing.slice();
  next[idx] = { ...next[idx], ...thread };
  return next;
}

interface ThreadState {
  projects: ProjectRow[];
  activeProjectId: string | null;
  threadsByProject: Record<string, ThreadRow[]>;
  activeThreadId: string | null;
  messagesByThread: Record<string, ThreadMessageRow[]>;
  handoffsByThread: Record<string, HandoffArtifact[]>;
  liveByThread: Record<string, LiveThreadEvent[]>;
  sendingByThread: Record<string, boolean>;
  initialized: boolean;
  error: string | null;
  unlistens: UnlistenFn[];
}

interface ThreadActions {
  init(): Promise<void>;
  refreshProjects(): Promise<ProjectRow[]>;
  selectProject(projectId: string): Promise<void>;
  selectThread(threadId: string): Promise<void>;
  /** Phase 4: 跨 Project / 尚未加载时也能定位回 origin Thread（handoff 自动返回用）。 */
  focusThread(projectId: string, threadId: string): Promise<void>;
  loadThreads(projectId: string): Promise<ThreadRow[]>;
  loadThreadMessages(threadId: string): Promise<ThreadMessageRow[]>;
  loadThreadHandoffs(threadId: string): Promise<void>;
  createThread(title?: string): Promise<ThreadRow | null>;
  updateThreadSettings(
    request: UpdateThreadSettingsRequest,
  ): Promise<ThreadRow | null>;
  createProject(request: CreateProjectRequest): Promise<ProjectRow>;
  getOrCreateProjectForRepo(request: GetOrCreateProjectRequest): Promise<ProjectRow>;
  sendMessage(threadId: string, content: string): Promise<ThreadTurnSummary | null>;
  interruptThread(threadId: string): Promise<boolean>;
  resumeThreadSession(threadId: string): Promise<ThreadRow | null>;
  renameThread(threadId: string, title: string): Promise<void>;
  archiveThread(threadId: string): Promise<void>;
  promoteThreadToMission(
    request: PromoteThreadToMissionRequest,
  ): Promise<PromoteThreadToMissionResponse>;
  createMissionFromComposer(
    request: CreateMissionFromComposerRequest,
  ): Promise<CreateMissionFromComposerResponse>;
  reset(): void;
  dispose(): Promise<void>;
}

export const useThreadStore = create<ThreadState & ThreadActions>((set, get) => ({
  projects: [],
  activeProjectId: null,
  threadsByProject: {},
  activeThreadId: null,
  messagesByThread: {},
  handoffsByThread: {},
  liveByThread: {},
  sendingByThread: {},
  initialized: false,
  error: null,
  unlistens: [],

  async init() {
    if (get().initialized) return;
    set({ initialized: true, error: null });

    const projects = await get().refreshProjects();
    const storedProject = readLocal(ACTIVE_PROJECT_KEY);
    const project =
      projects.find((p) => p.id === storedProject) ??
      projects[0] ??
      null;
    if (project) {
      await get().selectProject(project.id);
    } else {
      set({ activeProjectId: null, activeThreadId: null });
    }

    // 全局事件：App 启动时注册一次。
    const offStream = await onThreadStream((p) => {
      set((s) => {
        const prev = s.liveByThread[p.thread_id] ?? [];
        return {
          liveByThread: {
            ...s.liveByThread,
            [p.thread_id]: appendLiveEvent(prev, p),
          },
        };
      });
    });
    const offMessage = await onThreadMessageCreated((p) => {
      set((s) => {
        const nextMessages = {
          ...s.messagesByThread,
          [p.thread_id]: upsertMessage(s.messagesByThread[p.thread_id], p.message),
        };
        // 助手消息已落库（文本/错误/取消），对应的 live 临时事件可以清掉。
        const nextLive =
          p.message.role === "assistant"
            ? Object.fromEntries(
                Object.entries(s.liveByThread).filter(([tid]) => tid !== p.thread_id),
              )
            : s.liveByThread;
        return {
          messagesByThread: nextMessages,
          liveByThread: nextLive,
        };
      });
    });
    const offStatus = await onThreadStatusChanged((p) => {
      set((s) => {
        let changed = false;
        const next: Record<string, ThreadRow[]> = {};
        for (const [projectId, threads] of Object.entries(s.threadsByProject)) {
          const idx = threads.findIndex((t) => t.id === p.thread_id);
          if (idx === -1) {
            next[projectId] = threads;
            continue;
          }
          const updated: ThreadRow = {
            ...threads[idx],
            status: p.status,
            acp_session_id: p.session_id ?? threads[idx].acp_session_id,
            active_mission_id: p.active_mission_id,
          };
          const copy = threads.slice();
          copy[idx] = updated;
          next[projectId] = copy;
          changed = true;
        }
        return changed ? { threadsByProject: next } : {};
      });
    });
    const offHandoff = await onThreadHandoffReady((p) => {
      set((s) => {
        const prev = s.handoffsByThread[p.thread_id] ?? [];
        const exists = prev.some((a) => a.artifact_id === p.artifact.artifact_id);
        const next = exists ? prev : [p.artifact, ...prev];
        return {
          handoffsByThread: { ...s.handoffsByThread, [p.thread_id]: next },
        };
      });

      // Phase 4: Mission 终态 handoff 自动回到 origin Thread。
      // 仅当用户当前正在看该 Mission 相关视图时才切换，避免打断其他无关操作。
      const ui = useUiStore.getState();
      const task = useTaskStore.getState();
      const missionViews = new Set([
        "missions",
        "preflight",
        "workspace",
        "review",
        "report",
        "insights",
      ]);
      const viewingMission =
        missionViews.has(ui.activeView) &&
        (task.selectedMissionId === null || task.selectedMissionId === p.mission_id);
      if (viewingMission && p.project_id) {
        void get()
          .focusThread(p.project_id, p.thread_id)
          .then(() => {
            useUiStore.getState().setActiveView("thread");
          });
      }
    });

    set((s) => ({
      unlistens: [...s.unlistens, offStream, offMessage, offStatus, offHandoff],
    }));
  },

  async refreshProjects() {
    try {
      const projects = await commands.listProjects();
      set({ projects, error: null });
      return projects;
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
      return [];
    }
  },

  async selectProject(projectId) {
    set({ activeProjectId: projectId });
    writeLocal(ACTIVE_PROJECT_KEY, projectId);
    const threads = await get().loadThreads(projectId);
    const storedThread = readLocal(ACTIVE_THREAD_KEY);
    const thread =
      threads.find((t) => t.id === storedThread && t.kind === "user") ??
      threads.find((t) => t.kind === "user") ??
      null;
    if (thread) {
      await get().selectThread(thread.id);
    } else {
      set({ activeThreadId: null });
    }
  },

  async selectThread(threadId) {
    set({ activeThreadId: threadId });
    writeLocal(ACTIVE_THREAD_KEY, threadId);
    await get().loadThreadMessages(threadId);
    await get().loadThreadHandoffs(threadId);
  },

  async focusThread(projectId, threadId) {
    try {
      if (!get().projects.some((project) => project.id === projectId)) {
        await get().refreshProjects();
      }
      if (get().activeProjectId !== projectId) {
        set({ activeProjectId: projectId });
        writeLocal(ACTIVE_PROJECT_KEY, projectId);
        await get().loadThreads(projectId);
      } else {
        const list = get().threadsByProject[projectId];
        if (!list || !list.some((thread) => thread.id === threadId)) {
          await get().loadThreads(projectId);
        }
      }
      await get().selectThread(threadId);
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
    }
  },

  async loadThreads(projectId) {
    try {
      const threads = await commands.listThreads(projectId);
      set((s) => ({
        threadsByProject: { ...s.threadsByProject, [projectId]: threads },
        error: null,
      }));
      return threads;
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
      return [];
    }
  },

  async loadThreadMessages(threadId) {
    try {
      const messages = await commands.listThreadMessages(threadId);
      set((s) => ({
        messagesByThread: { ...s.messagesByThread, [threadId]: messages },
      }));
      return messages;
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
      return [];
    }
  },

  async loadThreadHandoffs(threadId) {
    try {
      const rows = await commands.listThreadHandoffs(threadId);
      const artifacts = parseHandoffArtifacts(rows);
      set((s) => ({
        handoffsByThread: { ...s.handoffsByThread, [threadId]: artifacts },
      }));
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
    }
  },

  async createThread(title) {
    const projectId = get().activeProjectId;
    if (!projectId) return null;
    try {
      const thread = await commands.createThread({
        project_id: projectId,
        title: title ?? null,
      });
      set((s) => ({
        threadsByProject: {
          ...s.threadsByProject,
          [projectId]: upsertThreadInList(s.threadsByProject[projectId], thread),
        },
      }));
      await get().selectThread(thread.id);
      return thread;
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
      return null;
    }
  },

  async updateThreadSettings(request) {
    try {
      const thread = await commands.updateThreadSettings(request);
      set((s) => {
        const list = s.threadsByProject[thread.project_id];
        if (!list) return {};
        return {
          threadsByProject: {
            ...s.threadsByProject,
            [thread.project_id]: upsertThreadInList(list, thread),
          },
          error: null,
        };
      });
      return thread;
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
      return null;
    }
  },

  async createProject(request) {
    const project = await commands.createProject(request);
    await get().refreshProjects();
    await get().selectProject(project.id);
    return project;
  },

  async getOrCreateProjectForRepo(request) {
    const project = await commands.getOrCreateProjectForRepo(request);
    await get().refreshProjects();
    await get().selectProject(project.id);
    return project;
  },

  async sendMessage(threadId, content) {
    const trimmed = content.trim();
    if (!trimmed) return null;
    set((s) => ({
      sendingByThread: { ...s.sendingByThread, [threadId]: true },
    }));
    try {
      const summary = await commands.sendThreadMessage({
        thread_id: threadId,
        content: trimmed,
      });
      if (summary.status !== "routed_mission_note") {
        await get().loadThreadMessages(threadId);
        set((s) => {
          const nextLive = { ...s.liveByThread };
          delete nextLive[threadId];
          return { liveByThread: nextLive };
        });
      }
      return summary;
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
      await get().loadThreadMessages(threadId);
      return null;
    } finally {
      set((s) => ({
        sendingByThread: { ...s.sendingByThread, [threadId]: false },
      }));
    }
  },

  async interruptThread(threadId) {
    try {
      return await commands.interruptThread(threadId);
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
      return false;
    }
  },

  async resumeThreadSession(threadId) {
    try {
      const thread = await commands.resumeThreadSession(threadId);
      set((s) => {
        const projectId = s.activeProjectId;
        if (!projectId) return {};
        return {
          threadsByProject: {
            ...s.threadsByProject,
            [projectId]: upsertThreadInList(s.threadsByProject[projectId], thread),
          },
        };
      });
      return thread;
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
      return null;
    }
  },

  async renameThread(threadId, title) {
    const trimmed = title.trim();
    if (!trimmed) return;
    try {
      await commands.renameThread({ thread_id: threadId, title: trimmed });
      set((s) => {
        const projectId = s.activeProjectId;
        if (!projectId) return {};
        const list = s.threadsByProject[projectId] ?? [];
        const next = list.map((t) =>
          t.id === threadId ? { ...t, title: trimmed } : t,
        );
        return {
          threadsByProject: { ...s.threadsByProject, [projectId]: next },
        };
      });
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
    }
  },

  async archiveThread(threadId) {
    try {
      await commands.archiveThread(threadId);
      const projectId = get().activeProjectId;
      if (projectId) await get().loadThreads(projectId);
      if (get().activeThreadId === threadId) {
        const threads = projectId ? get().threadsByProject[projectId] ?? [] : [];
        const next = threads.find((t) => t.kind === "user");
        if (next) await get().selectThread(next.id);
        else set({ activeThreadId: null });
      }
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
    }
  },

  async promoteThreadToMission(request) {
    const res = await commands.promoteThreadToMission(request);
    const projectId = get().activeProjectId;
    if (projectId) await get().loadThreads(projectId);
    await get().loadThreadMessages(request.thread_id);
    return res;
  },

  async createMissionFromComposer(request) {
    const res = await commands.createMissionFromComposer(request);
    await get().refreshProjects();
    set({ activeProjectId: res.project_id });
    writeLocal(ACTIVE_PROJECT_KEY, res.project_id);
    await get().loadThreads(res.project_id);
    await get().selectThread(res.thread_id);
    return res;
  },

  reset() {
    set({
      projects: [],
      activeProjectId: null,
      threadsByProject: {},
      activeThreadId: null,
      messagesByThread: {},
      handoffsByThread: {},
      liveByThread: {},
      sendingByThread: {},
      initialized: false,
      error: null,
    });
  },

  async dispose() {
    const { unlistens } = get();
    await Promise.all(unlistens.map((u) => Promise.resolve(u()).catch(() => {})));
    set({ unlistens: [] });
  },
}));
