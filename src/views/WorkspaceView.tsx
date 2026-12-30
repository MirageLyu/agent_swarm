import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../components/ui/Button";
import {
  commands,
  onAgentEvent,
  onAgentStream,
  onAgentStarted,
  onAgentToolStream,
  onTaskStatusChanged,
  onMissionStatusChanged,
} from "../ipc";
import type { AgentEventPayload, AgentStreamPayload } from "../ipc";
import type { TaskStatus, MissionStatus, MissionCostSummary } from "../ipc/commands";
import { useAgentStore } from "../stores/agent-store";
import type { Agent, AgentEvent, AgentStatus, AgentTodo } from "../stores/agent-store";
import { enqueueStreamChunk, flushStreamNow, dropStreamQueue } from "../stores/stream-typewriter";
import { useTaskStore } from "../stores/task-store";
import { useUiStore } from "../stores/ui-store";
import { AgentStreamList } from "../components/workspace/AgentStreamList";
import { AgentGridView } from "../components/workspace/AgentGridView";
import { AgentTerminalPane } from "../components/workspace/AgentTerminalPane";
import { AgentPaneMenu } from "../components/workspace/AgentPaneMenu";
import { CostSummaryBar } from "../components/workspace/CostSummaryBar";
import { MissionNoteBar } from "../components/workspace/MissionNoteBar";
import styles from "./WorkspaceView.module.css";

let eventCounter = 0;

/// Single-Agent Uplift Phase 0.2: 解析后端 hydrate 时的 meta 字符串。
/// agent_events.meta 在 SQLite 是 TEXT，commands 透传成 string；事件 push 路径
/// 已经是 JSON value。解析失败 → undefined，下游 renderer 走 raw fallback。
function parseMeta(meta: string | null | undefined): unknown {
  if (!meta) return undefined;
  try {
    return JSON.parse(meta);
  } catch {
    return undefined;
  }
}

function parseCheckpointCost(content: string): { inputTokens: number; outputTokens: number; cost: number } | null {
  const tokensMatch = content.match(/tokens:\s*(\d+)in\/(\d+)out/);
  const costMatch = content.match(/cost:\s*\$([0-9.]+)/);
  if (!tokensMatch) return null;
  return {
    inputTokens: parseInt(tokensMatch[1], 10),
    outputTokens: parseInt(tokensMatch[2], 10),
    cost: costMatch ? parseFloat(costMatch[1]) : 0,
  };
}

function toAgentStatus(raw: string): AgentStatus {
  const valid: AgentStatus[] = ["idle", "running", "completed", "failed", "cancelled", "waiting"];
  return valid.includes(raw as AgentStatus) ? (raw as AgentStatus) : "completed";
}

type ViewMode = "grid" | "list" | "focus";

interface WorkspaceViewProps {
  /** Phase 3: MissionWorkspace Running stage 绑定的 mission（单一上下文）。 */
  missionId?: string;
}

export function WorkspaceView({ missionId }: WorkspaceViewProps = {}) {
  const { t } = useTranslation("workspace");
  // 细粒度 selector：避免 sidebarAgents / todos / resolvedQuestionSessions
  // 等无关字段变化时把整个 WorkspaceView 重渲染一遍。
  const agents = useAgentStore((s) => s.agents);
  const activeAgentId = useAgentStore((s) => s.activeAgentId);
  const filterMissionId = useAgentStore((s) => s.filterMissionId);
  const setActiveAgent = useAgentStore((s) => s.setActiveAgent);
  const setFilterMissionId = useAgentStore((s) => s.setFilterMissionId);
  const addAgent = useAgentStore((s) => s.addAgent);
  const updateAgent = useAgentStore((s) => s.updateAgent);
  const appendEvent = useAgentStore((s) => s.appendEvent);
  const appendShell = useAgentStore((s) => s.appendShell);
  const hydrateAgents = useAgentStore((s) => s.hydrateAgents);
  const hydrateEvents = useAgentStore((s) => s.hydrateEvents);

  const workspaceMode = useUiStore((s) => s.workspaceMode);
  const setWorkspaceMode = useUiStore((s) => s.setWorkspaceMode);

  // 事件回调里 addAgent 需要写入当前 filter，用 ref 避免订阅闭包固化旧值。
  const filterMissionRef = useRef(filterMissionId);
  filterMissionRef.current = filterMissionId;

  // Phase 3: Running stage 固定过滤到当前 mission。
  // 独立 Workspace（无 missionId）首次挂载时清掉上次 Running stage 遗留的过滤；
  // 之后用户在下拉里主动选中的 mission 过滤不能被这个 effect 覆盖。
  const filterInitializedRef = useRef(false);
  useEffect(() => {
    if (missionId) {
      if (filterMissionId !== missionId) setFilterMissionId(missionId);
      filterInitializedRef.current = true;
      return;
    }
    if (!filterInitializedRef.current) {
      filterInitializedRef.current = true;
      if (filterMissionId) setFilterMissionId(null);
    }
  }, [missionId, filterMissionId, setFilterMissionId]);

  const handleBackToDag = useCallback(() => {
    if (!filterMissionId) return;
    useTaskStore.getState().selectMission(filterMissionId);
    const ui = useUiStore.getState();
    ui.setMissionStage("dag");
    ui.setActiveView("missions");
  }, [filterMissionId]);

  const missions = useTaskStore((s) => s.missions);
  const updateTaskLocal = useTaskStore((s) => s.updateTaskLocal);
  const updateMissionStatus = useTaskStore((s) => s.updateMissionStatus);
  const [costSummary, setCostSummary] = useState<MissionCostSummary>({
    total_cost: 0,
    total_input_tokens: 0,
    total_output_tokens: 0,
  });
  const [taskTitleMap, setTaskTitleMap] = useState<Record<string, string>>({});

  useEffect(() => {
    commands.listMissions().then((list) => {
      useTaskStore.getState().setMissions(list);
    }).catch(() => {});
  }, []);

  useEffect(() => {
    const load = async () => {
      try {
        let agentList;
        if (filterMissionId) {
          const [agents, detail] = await Promise.all([
            commands.listAgentsByMission(filterMissionId),
            commands.getMissionDetail(filterMissionId),
          ]);
          agentList = agents;
          const map: Record<string, string> = {};
          for (const t of detail.tasks) {
            map[t.id] = t.title;
          }
          setTaskTitleMap(map);
        } else {
          agentList = await commands.listAgents();
          setTaskTitleMap({});
        }
        const hydrated: Agent[] = agentList.map((a) => ({
          id: a.id,
          name: a.name,
          taskId: ("task_id" in a && a.task_id) ? String(a.task_id) : "",
          missionId: filterMissionId,
          status: toAgentStatus(a.status),
          worktreePath: ("worktree_path" in a ? (a as { worktree_path?: string | null }).worktree_path : null) ?? null,
          currentStep: a.current_step,
          totalSteps: null,
          tokensUsed: a.tokens_used,
          costUsd: a.cost_usd,
          events: [],
          streamBuffer: "",
          shellBuffer: "",
          reasoningBuffer: "",
          reasoningStartedAt: null,
          reasoningChars: 0,
          todos: [],
        }));
        hydrateAgents(hydrated);
      } catch (e) {
        console.warn("[workspace] agent hydration failed", e);
      }
    };
    load();
  }, [filterMissionId, hydrateAgents]);

  useEffect(() => {
    if (!filterMissionId) {
      setCostSummary({ total_cost: 0, total_input_tokens: 0, total_output_tokens: 0 });
      return;
    }
    commands.getMissionCostSummary(filterMissionId).then(setCostSummary).catch(() => {});
  }, [filterMissionId]);

  // Auto-load events for all non-running agents so grid cards aren't empty.
  //
  // 用 hydrationKey 当依赖而不是整个 `agents`：流式输出期间 agents 每帧都变，
  // 直接依赖 agents 会每帧遍历 + 重复跑 effect。ref 守卫还避免「后端返回 0 条
  // 事件时 hydrateEvents 又写回空数组 → effect 重跑 → 无限 IPC 循环」。
  const hydrationKey = useMemo(
    () =>
      Object.values(agents)
        .map((a) => `${a.id}:${a.status}:${a.events.length}`)
        .join("|"),
    [agents],
  );
  const hydratedAgentIdsRef = useRef(new Set<string>());
  useEffect(() => {
    const agentList = Object.values(useAgentStore.getState().agents);
    for (const agent of agentList) {
      if (
        agent.events.length === 0 &&
        agent.status !== "running" &&
        !hydratedAgentIdsRef.current.has(agent.id)
      ) {
        hydratedAgentIdsRef.current.add(agent.id);
        commands.getAgentEvents(agent.id).then((events) => {
          const mapped: AgentEvent[] = events.map((e) => ({
            id: e.id,
            agentId: e.agent_id,
            step: e.step,
            kind: e.kind as AgentEvent["kind"],
            content: e.content,
            meta: parseMeta(e.meta),
            timestamp: e.created_at,
          }));
          hydrateEvents(agent.id, mapped);
        }).catch(() => {});
      }
    }
  }, [hydrationKey, hydrateEvents]);

  /// Single-Agent Uplift Phase 1.2: hydrate agent_todos。
  /// 第一次见到一个 agent 就拉一遍快照（完成态 agent 也要拉，否则刷新后 panel 是空）。
  /// 实时变化通过 todo_update 事件流增量推过来，所以这里不做轮询。
  const hydratedTodoAgentIdsRef = useRef(new Set<string>());
  useEffect(() => {
    const agentList = Object.values(useAgentStore.getState().agents);
    const setAgentTodos = useAgentStore.getState().setAgentTodos;
    for (const agent of agentList) {
      if (hydratedTodoAgentIdsRef.current.has(agent.id)) continue;
      hydratedTodoAgentIdsRef.current.add(agent.id);
      commands
        .listAgentTodos(agent.id)
        .then((records) => {
          const sanitized: AgentTodo[] = records
            .filter((r): r is typeof r =>
              ["pending", "in_progress", "completed", "cancelled"].includes(r.status),
            )
            .map((r) => ({
              id: r.id,
              content: r.content,
              status: r.status as AgentTodo["status"],
            }));
          if (sanitized.length > 0) {
            setAgentTodos(agent.id, sanitized);
          }
        })
        .catch(() => {});
    }
  }, [hydrationKey]);

  useEffect(() => {
    const unlistenEvent = onAgentEvent((payload: AgentEventPayload) => {
      const agentId = payload.agent_id;
      const store = useAgentStore.getState();

      if (!store.agents[agentId]) {
        addAgent({
          id: agentId,
          name: `Agent ${agentId.substring(0, 8)}`,
          taskId: "",
          missionId: filterMissionRef.current,
          status: "running",
          worktreePath: null,
          currentStep: payload.step,
          totalSteps: null,
          tokensUsed: 0,
          costUsd: 0,
          events: [],
          streamBuffer: "",
          shellBuffer: "",
          reasoningBuffer: "",
          reasoningStartedAt: null,
          reasoningChars: 0,
          todos: [],
        });
      }

      const evt: AgentEvent = {
        id: `rt-${eventCounter++}`,
        agentId,
        step: payload.step,
        kind: payload.kind as AgentEvent["kind"],
        content: payload.content,
        meta: payload.meta,
        timestamp: new Date().toISOString(),
      };
      appendEvent(agentId, evt);

      // Single-Agent Uplift B1: 收到 ask_user_question_resolved 立刻把 session
      // 标记为 resolved——AskUserQuestionLine 据此把卡片切到只读态。
      // 注意：resolved 事件本身的 EventLine 渲染返回 null（见 EventLine.tsx），
      // 但 appendEvent 仍然走过——保留事件流完整性供历史回放使用。
      if (payload.kind === "system_hint" && payload.meta) {
        const meta = payload.meta as { kind?: string; session_id?: string };
        if (
          meta.kind === "ask_user_question_resolved" &&
          typeof meta.session_id === "string"
        ) {
          useAgentStore.getState().markQuestionResolved(meta.session_id);
        }
      }

      // Single-Agent Uplift Phase 1.2: todo_update 事件携带完整 todos 数组，
      // 直接全量替换前端状态——和后端 replace_agent_todos 语义一致。
      if (payload.kind === "todo_update" && payload.meta) {
        const meta = payload.meta as { todos?: AgentTodo[] };
        if (Array.isArray(meta.todos)) {
          // 后端 status 是字符串，先做一遍粗校验保留合法值。
          const sanitized: AgentTodo[] = meta.todos
            .filter(
              (t): t is AgentTodo =>
                typeof t === "object" &&
                t !== null &&
                typeof (t as AgentTodo).id === "string" &&
                typeof (t as AgentTodo).content === "string" &&
                ["pending", "in_progress", "completed", "cancelled"].includes(
                  (t as AgentTodo).status,
                ),
            )
            .map((t) => ({ id: t.id, content: t.content, status: t.status }));
          useAgentStore.getState().setAgentTodos(agentId, sanitized);
        }
      }

      const currentAgent = useAgentStore.getState().agents[agentId];
      const updates: Partial<Agent> = { currentStep: payload.step };

      if (payload.kind === "status_change") {
        updates.status = toAgentStatus(payload.content);
      } else if (payload.kind === "message") {
        updates.status = "completed";
      } else if (payload.kind === "error" && payload.content.includes("Max steps")) {
        updates.status = "failed";
      }

      if (payload.kind === "checkpoint" && currentAgent) {
        const parsed = parseCheckpointCost(payload.content);
        if (parsed) {
          updates.tokensUsed = (currentAgent.tokensUsed || 0) + parsed.inputTokens + parsed.outputTokens;
          updates.costUsd = (currentAgent.costUsd || 0) + parsed.cost;
        }
      }

      // ✱ 修 bug：thinking 占位卡的 timer 一直累加 + streamBuffer 跨步累加。
      //
      // 同根问题——"step 边界清理"缺失。
      //
      // 1. reasoning timer 涨不停：旧实现只在 ① text_delta 抵达 ② agent 进终态
      //    时清 reasoning。推理模型常见序列 reasoning_delta → 直接 tool_use（无
      //    text_delta），这条路径下 clearReasoning 永远不被调；加上 store 里
      //    startedAt 用了 `?? Date.now()`（已设置就不重置），导致 timer 从
      //    "首次 thinking"开始单调累加到 agent 死亡。
      //
      // 2. streamBuffer 跨步粘连：每个 text_delta 直接拼到 streamBuffer，但只在
      //    终态才清。step 1 文本"Let me check"+ step 2 文本"Now I'll write"会
      //    连成"Let me checkNow I'll write"显示在 streamBlock 里。
      //
      // 修：checkpoint 是 LLM step 结束的**可靠信号**（每个 step 后端必 emit 一条
      // 含 `tokens: ... | stop: ...`），error 是流出错的信号。两者到来时：
      //   - 清 reasoning（下次 reasoning_delta 看到 null 会重新打时间戳）
      //   - flush 打字机 pending → 清 streamBuffer（下一步从空白开始累计）
      //
      // streamBuffer 清掉的代价：上一步的临时回显文字会"消失"。但模型在 tool
      // 调用前的 narration（"我先查一下文件"）本来就是过场对话，不属于关键产出；
      // 真正的产出（文件改动、tool result）都在 events 里有持久化记录，影响最小。
      if (payload.kind === "checkpoint" || payload.kind === "error") {
        updates.reasoningBuffer = "";
        updates.reasoningChars = 0;
        updates.reasoningStartedAt = null;
        flushStreamNow(agentId);
        dropStreamQueue(agentId);
        updates.streamBuffer = "";
      }

      const terminalStatuses: AgentStatus[] = ["completed", "failed", "cancelled"];
      if (updates.status && terminalStatuses.includes(updates.status)) {
        // 进终态前先 flush 打字机 pending，避免清空时遗失最后一段未吐字符。
        flushStreamNow(agentId);
        dropStreamQueue(agentId);
        updates.streamBuffer = "";
        updates.reasoningBuffer = "";
        updates.reasoningChars = 0;
        updates.reasoningStartedAt = null;
      }

      updateAgent(agentId, updates);

      if (!store.activeAgentId) {
        setActiveAgent(agentId);
      }
    });

    const unlistenStream = onAgentStream((payload: AgentStreamPayload) => {
      // 推理模型 thinking 阶段：emit kind="reasoning_delta"。
      // 我们不把它走打字机（thinking 内容一般很长且不直接展示），而是累计到
      // reasoningBuffer，让 ThinkingIndicator 渲染一个轻量"💭 思考中..."占位卡。
      if (payload.kind === "reasoning_delta") {
        useAgentStore.getState().appendReasoning(payload.agent_id, payload.content);
        return;
      }
      // 第一个 text_delta 抵达 → 思考结束，清掉占位卡再走打字机。
      const agent = useAgentStore.getState().agents[payload.agent_id];
      if (
        agent &&
        (agent.reasoningBuffer ||
          agent.reasoningChars > 0 ||
          agent.reasoningStartedAt !== null)
      ) {
        useAgentStore.getState().clearReasoning(payload.agent_id);
      }
      // 智能打字机：小 chunk 同步零延迟（真流式 provider 不损体验），
      // 大 chunk 按 RAF 节奏渐进吐——给假流式 reseller 一坨砸来时也"丝滑滑过"。
      enqueueStreamChunk(payload.agent_id, payload.content);
    });

    // FM-15 follow-up：把 shell_exec 的 stdout/stderr/meta 拼到 shellBuffer，
    // 让 AgentTerminalPane 实时渲染当前命令的输出，而不必等 tool_result 回来。
    const unlistenToolStream = onAgentToolStream((payload) => {
      // meta（命令开始 / watchdog kill 等）加 [meta] 前缀更醒目；
      // stderr 加 [stderr] 前缀以便阅读时能区分；stdout 直接拼。
      let chunk = payload.chunk;
      if (payload.stream === "meta" && chunk) {
        chunk = chunk.startsWith("[") ? chunk : `[meta] ${chunk}`;
      } else if (payload.stream === "stderr" && chunk) {
        if (!chunk.startsWith("[stderr]")) {
          chunk = `[stderr] ${chunk}`;
        }
      }
      if (chunk) {
        appendShell(payload.agentId, chunk);
      }
    });

    const unlistenStarted = onAgentStarted((payload) => {
      const store = useAgentStore.getState();
      if (!store.agents[payload.agent_id]) {
        addAgent({
          id: payload.agent_id,
          name: `Agent ${payload.agent_id.substring(0, 8)}`,
          taskId: payload.task_id,
          missionId: filterMissionRef.current,
          status: "running",
          worktreePath: payload.worktree_path,
          currentStep: 0,
          totalSteps: null,
          tokensUsed: 0,
          costUsd: 0,
          events: [],
          streamBuffer: "",
          shellBuffer: "",
          reasoningBuffer: "",
          reasoningStartedAt: null,
          reasoningChars: 0,
          todos: [],
        });
      }
      if (!store.activeAgentId) {
        setActiveAgent(payload.agent_id);
      }
    });

    const unlistenTask = onTaskStatusChanged((payload) => {
      updateTaskLocal(payload.task_id, { status: payload.to as TaskStatus });
    });

    const unlistenMission = onMissionStatusChanged((payload) => {
      updateMissionStatus(payload.mission_id, payload.to as MissionStatus);
    });

    return () => {
      unlistenEvent.then((fn) => fn());
      unlistenStream.then((fn) => fn());
      unlistenToolStream.then((fn) => fn());
      unlistenStarted.then((fn) => fn());
      unlistenTask.then((fn) => fn());
      unlistenMission.then((fn) => fn());
    };
  }, [addAgent, updateAgent, appendEvent, appendShell, setActiveAgent, updateTaskLocal, updateMissionStatus]);

  useEffect(() => {
    if (!filterMissionId) return;
    const interval = setInterval(() => {
      commands.getMissionCostSummary(filterMissionId).then(setCostSummary).catch(() => {});
    }, 5000);
    return () => clearInterval(interval);
  }, [filterMissionId]);

  const filteredAgents = useMemo(() => {
    const all = Object.values(agents);
    if (!filterMissionId) return all;
    // 只展示真正属于该 mission 的 Agent。旧实现的 `|| a.taskId !== ""` 会把
    // 所有带 taskId 的 Agent（甚至其他 mission 的）都混进来。
    return all.filter((a) => a.missionId === filterMissionId);
  }, [agents, filterMissionId]);

  // focus 模式必须和 grid/list 使用同一份过滤结果：activeAgentId 可能已被清空、
  // 或仍指向被过滤掉的 Agent，此时回退到 filteredAgents 的第一个，避免渲染空壳。
  const focusAgent =
    workspaceMode === "focus"
      ? filteredAgents.find((a) => a.id === activeAgentId) ?? filteredAgents[0] ?? null
      : null;

  const hasRunningAgents = useMemo(
    () => filteredAgents.some((a) => a.status === "running"),
    [filteredAgents],
  );

  const handleSelectAgent = useCallback(
    (id: string) => {
      setActiveAgent(id);
      setWorkspaceMode("focus");
    },
    [setActiveAgent, setWorkspaceMode],
  );

  const handleBackToGrid = useCallback(() => {
    setWorkspaceMode("grid");
  }, [setWorkspaceMode]);

  const handleLoadHistory = useCallback(async () => {
    if (!filterMissionId) return;
    try {
      const events = await commands.listAgentEvents({ mission_id: filterMissionId });
      const byAgent = new Map<string, AgentEvent[]>();
      for (const e of events) {
        const mapped: AgentEvent = {
          id: e.id,
          agentId: e.agent_id,
          step: e.step,
          kind: e.kind as AgentEvent["kind"],
          content: e.content,
          meta: parseMeta(e.meta),
          timestamp: e.created_at,
        };
        const list = byAgent.get(e.agent_id) || [];
        list.push(mapped);
        byAgent.set(e.agent_id, list);
      }
      for (const [agentId, evts] of byAgent) {
        hydrateEvents(agentId, evts);
      }
    } catch (e) {
      console.warn("[workspace] event hydration failed", e);
    }
  }, [filterMissionId, hydrateEvents]);

  const viewModes: { mode: ViewMode; label: string }[] = useMemo(
    () => [
      { mode: "grid", label: t("viewMode.grid") },
      { mode: "list", label: t("viewMode.list") },
      { mode: "focus", label: t("viewMode.focus") },
    ],
    [t],
  );

  const [filterOpen, setFilterOpen] = useState(false);
  const filterRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!filterOpen) return;
    const handleClick = (e: MouseEvent) => {
      if (filterRef.current && !filterRef.current.contains(e.target as Node)) {
        setFilterOpen(false);
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        setFilterOpen(false);
      }
    };
    document.addEventListener("mousedown", handleClick);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handleClick);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [filterOpen]);

  const selectedMissionLabel = filterMissionId
    ? missions.find((m) => m.id === filterMissionId)?.title ?? "Mission"
    : t("filterAllAgents");

  return (
    <div className={styles.container} data-component="WorkspaceView">
      <div className={styles.toolbar}>
        <div className={styles.toolbarLeft}>
          {missionId ? (
            <span className={styles.filterLabel}>{selectedMissionLabel}</span>
          ) : (
            <div className={styles.filterWrap} ref={filterRef}>
              <button
                className={`${styles.filterTrigger} ${filterOpen ? styles.filterTriggerOpen : ""}`}
                onClick={() => setFilterOpen((v) => !v)}
                aria-expanded={filterOpen}
                aria-haspopup="listbox"
                type="button"
              >
                <span className={styles.filterLabel}>{selectedMissionLabel}</span>
                <svg className={styles.filterChevron} width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
                  <polyline points="2.5,3.5 5,6.5 7.5,3.5" />
                </svg>
              </button>
              {filterOpen && (
                <div className={styles.filterDropdown}>
                  <button
                    className={`${styles.filterOption} ${!filterMissionId ? styles.filterOptionActive : ""}`}
                    onClick={() => { setFilterMissionId(null); setFilterOpen(false); }}
                    type="button"
                  >
                    {t("filterAllAgents")}
                  </button>
                  {missions.map((m) => (
                    <button
                      key={m.id}
                      className={`${styles.filterOption} ${filterMissionId === m.id ? styles.filterOptionActive : ""}`}
                      onClick={() => { setFilterMissionId(m.id); setFilterOpen(false); }}
                      type="button"
                    >
                      <span className={styles.filterOptionTitle}>{m.title}</span>
                      <span className={styles.filterOptionStatus}>{m.status}</span>
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}

          <div className={styles.segmentedControl}>
            {viewModes.map((vm) => (
              <button
                key={vm.mode}
                type="button"
                className={`${styles.segBtn} ${workspaceMode === vm.mode ? styles.segBtnActive : ""}`}
                aria-pressed={workspaceMode === vm.mode}
                onClick={() => {
                  if (vm.mode === "focus") {
                    const current = activeAgentId
                      ? filteredAgents.find((a) => a.id === activeAgentId)
                      : undefined;
                    const target = current ?? filteredAgents[0];
                    if (target) setActiveAgent(target.id);
                  }
                  setWorkspaceMode(vm.mode);
                }}
              >
                {vm.label}
              </button>
            ))}
          </div>

          <span className={styles.viewLabel}>
            {t("agentCount", { count: filteredAgents.length })}
          </span>
        </div>

        <div className={styles.toolbarRight}>
          {filterMissionId && (
            <>
              <Button variant="ghost" size="sm" onClick={handleLoadHistory}>
                {t("loadHistory")}
              </Button>
              <Button variant="ghost" size="sm" onClick={handleBackToDag}>
                {t("backToDag")}
              </Button>
            </>
          )}
        </div>
      </div>

      {filterMissionId && (
        <CostSummaryBar
          totalCost={costSummary.total_cost}
          totalInputTokens={costSummary.total_input_tokens}
          totalOutputTokens={costSummary.total_output_tokens}
          agentCount={filteredAgents.length}
        />
      )}

      {filterMissionId && (
        <MissionNoteBar
          missionId={filterMissionId}
          hasRunningAgents={hasRunningAgents}
        />
      )}

      {filteredAgents.length === 0 ? (
        <div className={styles.empty}>
          <p>
            {filterMissionId ? t("emptyForMission") : t("emptyAll")}
          </p>
        </div>
      ) : workspaceMode === "focus" && focusAgent ? (
        <div className={styles.focusContainer}>
          <button className={styles.backBtn} onClick={handleBackToGrid}>
            &larr; {t("back")}
          </button>
          <div className={styles.focusPane}>
            <AgentTerminalPane
              agent={focusAgent}
              taskTitle={taskTitleMap[focusAgent.taskId]}
              menuSlot={
                <AgentPaneMenu agent={focusAgent} />
              }
            />
          </div>
        </div>
      ) : workspaceMode === "grid" ? (
        <AgentGridView
          agents={filteredAgents}
          taskTitleMap={taskTitleMap}
          onFocusAgent={handleSelectAgent}
        />
      ) : (
        <AgentStreamList
          agents={filteredAgents}
          taskTitleMap={taskTitleMap}
          activeAgentId={activeAgentId}
          onSelectAgent={handleSelectAgent}
        />
      )}
    </div>
  );
}
