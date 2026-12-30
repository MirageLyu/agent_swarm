import type { Page } from "@playwright/test";

/**
 * Browser-side fake Tauri IPC bridge for frontend E2E tests.
 *
 * The app runs in real Chromium (real layout, CSS, React), while `invoke` and
 * `listen` are served from an in-page fixture registry. Tests can mutate the
 * registry at runtime through `window.__TAURI_E2E__`.
 */
export interface TauriMockFixtures {
  projects: unknown[];
  threads: Record<string, unknown[]>;
  messages: Record<string, unknown[]>;
  handoffs: Record<string, unknown[]>;
  missions: unknown[];
  missionDetails: Record<string, unknown>;
  contracts: Record<string, unknown>;
  preflightSessions: Record<string, unknown>;
  deliveries: Record<string, unknown>;
  reports: Record<string, unknown>;
  approvals: unknown[];
  agents: unknown[];
  agentsByMission: Record<string, unknown[]>;
  contract?: Record<string, unknown>;
  delivery?: Record<string, unknown>;
  deliveryOut?: Record<string, unknown>;
  responses?: Record<string, unknown>;
  config?: Record<string, unknown>;
  approvalPolicy?: Record<string, unknown>;
  cacheStats?: Record<string, unknown>;
  appInfo?: Record<string, unknown>;
  dbStatus?: string;
  approvalsList?: unknown[];
  agentEvents?: Record<string, unknown[]>;
  agentTodos?: Record<string, unknown[]>;
  agentNotes?: Record<string, unknown[]>;
  missionNotes?: Record<string, unknown[]>;
  chatMessages?: Record<string, unknown[]>;
  evaluations?: Record<string, unknown>;
  annotations?: Record<string, unknown[]>;
  decisions?: Record<string, unknown[]>;
  defects?: Record<string, unknown[]>;
  reworkSummary?: Record<string, unknown>;
  agentDiffs?: Record<string, unknown>;
  contractsOverrides?: Record<string, unknown>;
}

export function makeFixtures(): TauriMockFixtures {
  const now = "2026-12-30T10:00:00Z";

  const project = {
    id: "p1",
    name: "agent_swarm",
    repo_path: "/tmp/agent_swarm",
    main_branch: "main",
    created_at: now,
    updated_at: now,
  };

  const userThread = {
    id: "t1",
    project_id: "p1",
    title: "修复登录流程",
    kind: "user",
    mission_id: null,
    acp_session_id: "sess-1",
    profile: null,
    model: "default",
    permission_policy: null,
    status: "idle",
    active_mission_id: null,
    last_activity_at: now,
    archived: false,
    created_at: now,
    updated_at: now,
  };

  const missionThread = {
    ...userThread,
    id: "mt1",
    title: "添加 OAuth 登录",
    kind: "mission",
    mission_id: "m1",
    acp_session_id: null,
  };

  const messages = [
    {
      id: "tm1",
      thread_id: "t1",
      role: "user",
      kind: "text",
      content: "帮我看看登录流程为什么偶尔失败。",
      metadata: "{}",
      created_at: now,
    },
    {
      id: "tm2",
      thread_id: "t1",
      role: "assistant",
      kind: "text",
      content: "已定位到会话过期判断的竞态，已补充测试。",
      metadata: "{}",
      created_at: now,
    },
  ];

  const mission = {
    id: "m1",
    title: "添加 OAuth 登录",
    description: "为桌面端增加 OAuth 登录并补充测试",
    status: "completed",
    total_cost_usd: 1.25,
    created_at: now,
    task_count: 2,
    completed_count: 2,
  };

  const tasks = [
    {
      id: "task-1",
      mission_id: "m1",
      title: "实现 OAuth provider",
      description: "实现 OAuth 登录 provider",
      status: "completed",
      complexity: "medium",
      assigned_agent_id: "a1",
      created_at: now,
      completed_at: now,
    },
    {
      id: "task-2",
      mission_id: "m1",
      title: "补充登录测试",
      description: "为登录流程补充测试",
      status: "completed",
      complexity: "low",
      assigned_agent_id: "a2",
      created_at: now,
      completed_at: now,
    },
  ];

  const config = {
    default_model: "default",
    base_url: "https://api.example.com/v1",
    provider: "codeagentcli",
    max_concurrent_agents: 4,
    has_api_key: true,
    max_agent_steps: 80,
    agent_timeout_seconds: 1800,
    agent_step_idle_seconds: 120,
    agent_max_output_tokens: 16384,
    planner_max_output_tokens: 16384,
    language: "zh-CN",
    agent_output_token_budget: 0,
    agent_fallback_model: "",
    agent_fallback_sticky: true,
    allow_command_hooks: false,
    enable_explicit_merge_node: false,
    merge_verify_command: "",
    enable_rework_loop: true,
    max_total_rework_waves: 5,
    max_iterations_per_task: 3,
    rework_auto_trigger_evaluator: true,
    enable_exploration_cache: true,
    codeagent_binary: "",
  };

  const contract = {
    id: "c1",
    mission_id: "m1",
    status: "signed",
    budget_usd: 5,
    quality_threshold: 0.8,
    max_duration_hours: 2,
    signed_at: now,
    items: [
      {
        id: "ci1",
        section: "goal",
        text: "完成 OAuth 登录",
        source: "user",
        created_at: now,
      },
    ],
  };

  const delivery = {
    mission_id: "m1",
    version: 1,
    generation_status: "ready",
    curator_model: "default",
    source_task_ids: "[\"task-1\",\"task-2\"]",
    source_event_ids: "[]",
    stale: false,
    created_at: now,
    updated_at: now,
    snapshot: {
      schema_version: 1,
      mission_id: "m1",
      status: "completed",
      confidence: "high",
      overview: {
        title: "添加 OAuth 登录",
        summary: "新增 provider 与测试，全部任务完成。",
        status: "completed",
        confidence: "high",
      },
      items: [
        {
          id: "d1",
          source: "artifact",
          title: "OAuth provider",
          summary: "支持 GitHub OAuth 登录",
          file_paths: ["src/auth/oauth.rs"],
          confidence: "high",
        },
      ],
      how_to_use: [{ title: "启动应用", detail: "运行 pnpm tauri dev" }],
      validation: [
        {
          status: "passed",
          summary: "all tests passed",
          command: "cargo test",
        },
      ],
      changes: [
        {
          title: "OAuth provider",
          detail: "新增 src/auth/oauth.rs",
          files: ["src/auth/oauth.rs"],
        },
      ],
      caveats: [],
      next_steps: ["补充 refresh token"],
    },
  };

  return {
    projects: [project],
    threads: { p1: [userThread, missionThread] },
    messages: { t1: messages, mt1: [] },
    handoffs: { t1: [], mt1: [] },
    missions: [mission],
    missionDetails: {
      m1: { mission, tasks, dependencies: [] },
    },
    contracts: { m1: contract },
    preflightSessions: {},
    deliveries: { m1: delivery },
    reports: {},
    approvals: [],
    agents: [],
    agentsByMission: { m1: [] },
    responses: {},
    config,
    appInfo: { version: "0.1.0", data_dir: "/tmp/codeagentcli-desktop" },
    dbStatus: "ok",
  };
}

/**
 * Install the fake IPC bridge before app scripts run.
 * Returns nothing; tests use `page.evaluate(() => window.__TAURI_E2E__...)`.
 */
export async function installTauriMock(
  page: Page,
  override: Partial<TauriMockFixtures> = {},
): Promise<void> {
  const fixtures: TauriMockFixtures = { ...makeFixtures(), ...override };

  await page.addInitScript((fx) => {
    const callbacks = new Map<number, (data: unknown) => void>();
    const listeners = new Map<number, { event: string; handler: number }>();
    let nextCallback = 1;
    let nextListener = 1;
    const calls: Array<{ cmd: string; args: Record<string, unknown> }> = [];

    function emit(event: string, payload: unknown) {
      for (const [, l] of listeners) {
        if (l.event !== event) continue;
        const handler = callbacks.get(l.handler);
        handler?.({ event, id: l.handler, payload });
      }
    }

    function pick(args: Record<string, unknown>, camel: string, snake: string) {
      return args[camel] ?? args[snake];
    }

    /**
     * Mirror the backend's state transitions so follow-up refetches
     * (e.g. WorkspaceView calling list_missions on mount) stay consistent
     * with the UI's optimistic updates.
     */
    function applySideEffects(cmd: string, args: Record<string, unknown>, result: unknown) {
      const missions = fx.missions as Array<Record<string, unknown>>;
      const details = fx.missionDetails as Record<string, Record<string, unknown>>;
      const req = (args.request ?? {}) as Record<string, unknown>;
      const setStatus = (mid: string, status: string) => {
        const mission = missions.find((m) => m.id === mid);
        if (mission) mission.status = status;
        const detail = details[mid];
        const inner = detail?.mission as Record<string, unknown> | undefined;
        if (inner) inner.status = status;
      };
      switch (cmd) {
        case "plan_mission":
        case "sign_contract":
        case "confirm_mission": {
          const mid = String(
            req.mission_id ?? args.missionId ?? args.mission_id ?? "m1",
          );
          setStatus(mid, "planned");
          break;
        }
        case "start_mission_execution": {
          const mid = String(req.mission_id ?? args.missionId ?? args.mission_id ?? "m1");
          setStatus(mid, "running");
          break;
        }
        case "stop_mission_execution": {
          const mid = String(args.missionId ?? args.mission_id ?? "m1");
          setStatus(mid, "failed");
          break;
        }
        case "restart_mission": {
          const mid = String(req.mission_id ?? args.missionId ?? "m1");
          const auto = Boolean((result as Record<string, unknown> | null)?.auto_started);
          setStatus(mid, auto ? "running" : "planned");
          break;
        }
        case "delete_mission": {
          const mid = String(req.mission_id ?? args.missionId ?? args.mission_id ?? "m1");
          const idx = missions.findIndex((m) => m.id === mid);
          if (idx >= 0) missions.splice(idx, 1);
          delete details[mid];
          break;
        }
        default:
          break;
      }
    }

    function handle(cmd: string, args: Record<string, unknown>): unknown {
      const out = handleRaw(cmd, args);
      if (out && typeof (out as Promise<unknown>).then === "function") {
        return (out as Promise<unknown>).then((value) => {
          applySideEffects(cmd, args, value);
          return value;
        });
      }
      applySideEffects(cmd, args, out);
      return out;
    }

    function handleRaw(cmd: string, args: Record<string, unknown>): unknown {
      const responses = (fx.responses ?? {}) as Record<string, unknown>;
      if (cmd in responses) {
        const v = responses[cmd];
        if (
          v &&
          typeof v === "object" &&
          "__reject" in (v as Record<string, unknown>)
        ) {
          return Promise.reject(new Error(String((v as Record<string, unknown>).__reject)));
        }
        if (
          v &&
          typeof v === "object" &&
          "__pending" in (v as Record<string, unknown>) &&
          (v as Record<string, unknown>).__pending
        ) {
          return new Promise(() => {});
        }
        if (
          v &&
          typeof v === "object" &&
          "__delayMs" in (v as Record<string, unknown>)
        ) {
          const { __delayMs, value } = v as Record<string, unknown>;
          return new Promise((resolve) => setTimeout(() => resolve(value), Number(__delayMs)));
        }
        return v;
      }

      switch (cmd) {
        case "get_app_info":
          return fx.appInfo;
        case "get_db_status":
          return fx.dbStatus;
        case "get_config":
          return fx.config;
        case "list_projects":
          return fx.projects;
        case "create_project":
        case "get_or_create_project_for_repo": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const projects = fx.projects as Array<Record<string, unknown>>;
          const repoPath = String(req.repo_path ?? "/tmp/new-repo");
          const existing = projects.find((p) => p.repo_path === repoPath);
          if (existing) return existing;
          const created = {
            id: `p${projects.length + 1}`,
            name: String(req.name ?? "new-repo"),
            repo_path: repoPath,
            main_branch: req.main_branch ?? "main",
            created_at: new Date().toISOString(),
            updated_at: new Date().toISOString(),
          };
          projects.push(created);
          return created;
        }
        case "create_thread": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const pid = String(req.project_id ?? "");
          const threads = fx.threads as Record<string, Array<Record<string, unknown>>>;
          const list = threads[pid] ?? (threads[pid] = []);
          const t = {
            id: `t${list.length + 1}`,
            project_id: pid,
            title: String(req.title ?? "新对话"),
            kind: "user",
            mission_id: null,
            acp_session_id: null,
            profile: req.profile ?? null,
            model: req.model ?? "default",
            permission_policy: req.permission_policy ?? null,
            status: "idle",
            active_mission_id: null,
            last_activity_at: new Date().toISOString(),
            archived: false,
            created_at: new Date().toISOString(),
            updated_at: new Date().toISOString(),
          };
          list.unshift(t);
          return t;
        }
        case "rename_thread":
        case "archive_thread":
          return true;
        case "update_thread_settings": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const tid = String(req.thread_id ?? "");
          const threads = fx.threads as Record<string, Array<Record<string, unknown>>>;
          for (const list of Object.values(threads)) {
            const idx = list.findIndex((t) => t.id === tid);
            if (idx >= 0) {
              list[idx] = { ...list[idx], ...req };
              return list[idx];
            }
          }
          return null;
        }
        case "send_thread_message": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const tid = String(req.thread_id ?? "");
          const thread = (() => {
            for (const list of Object.values(fx.threads as Record<string, Array<Record<string, unknown>>>)) {
              const found = list.find((t) => t.id === tid);
              if (found) return found;
            }
            return null;
          })();
          const now = new Date().toISOString();
          const messages = fx.messages as Record<string, Array<Record<string, unknown>>>;
          const list = messages[tid] ?? (messages[tid] = []);
          const userMsg = {
            id: `tm-user-${list.length + 1}`,
            thread_id: tid,
            role: "user",
            kind: "text",
            content: String(req.content ?? ""),
            metadata: "{}",
            created_at: now,
          };
          list.push(userMsg);
          if (thread?.active_mission_id) {
            return {
              thread_id: tid,
              user_message_id: userMsg.id,
              assistant_message_id: null,
              status: "routed_mission_note",
              session_id: thread.acp_session_id,
              context_mode: null,
              error: null,
              duration_ms: 5,
              total_cost_usd: 0,
              num_turns: 0,
              routed_mission_id: thread.active_mission_id,
              note_ids: ["note-1"],
            };
          }
          const assistantMsg = {
            id: `tm-assistant-${list.length + 1}`,
            thread_id: tid,
            role: "assistant",
            kind: "text",
            content: "收到，已处理你的请求。",
            metadata: "{}",
            created_at: now,
          };
          list.push(assistantMsg);
          return {
            thread_id: tid,
            user_message_id: userMsg.id,
            assistant_message_id: assistantMsg.id,
            status: "completed",
            session_id: thread?.acp_session_id ?? "sess-1",
            context_mode: "resume",
            error: null,
            duration_ms: 10,
            total_cost_usd: 0.01,
            num_turns: 1,
            routed_mission_id: null,
            note_ids: [],
          };
        }
        case "interrupt_thread":
          return true;
        case "resume_thread_session":
          return {
            id: String(pick(args, "threadId", "thread_id") ?? "t1"),
            status: "idle",
            acp_session_id: "sess-1",
          };
        case "list_threads": {
          const pid = String(pick(args, "projectId", "project_id") ?? "");
          return fx.threads[pid] ?? [];
        }
        case "get_thread": {
          const tid = String(pick(args, "threadId", "thread_id") ?? "");
          for (const list of Object.values(fx.threads)) {
            const found = list.find((t) => (t as { id: string }).id === tid);
            if (found) return found;
          }
          return null;
        }
        case "list_thread_messages": {
          const tid = String(pick(args, "threadId", "thread_id") ?? "");
          return fx.messages[tid] ?? [];
        }
        case "list_thread_handoffs": {
          const tid = String(pick(args, "threadId", "thread_id") ?? "");
          return fx.handoffs[tid] ?? [];
        }
        case "list_missions":
          return fx.missions;
        case "create_mission_from_composer": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const missions = fx.missions as Array<Record<string, unknown>>;
          const mission = {
            id: `m-new-${missions.length + 1}`,
            title: String(req.title ?? "新任务"),
            description: String(req.prompt ?? ""),
            status: "draft",
            total_cost_usd: 0,
            created_at: new Date().toISOString(),
            task_count: 0,
            completed_count: 0,
          };
          missions.unshift(mission);
          const pid = String(req.project_id ?? "");
          const threads = fx.threads as Record<string, Array<Record<string, unknown>>>;
          const list = threads[pid] ?? (threads[pid] = []);
          const missionThread = {
            id: `mt-new-${list.length + 1}`,
            project_id: pid,
            title: mission.title,
            kind: "mission",
            mission_id: mission.id,
            acp_session_id: null,
            profile: null,
            model: null,
            permission_policy: null,
            status: "idle",
            active_mission_id: null,
            last_activity_at: new Date().toISOString(),
            archived: false,
            created_at: new Date().toISOString(),
            updated_at: new Date().toISOString(),
          };
          list.unshift(missionThread);
          return {
            mission_id: mission.id,
            thread_id: missionThread.id,
            project_id: pid,
            stage: "draft",
            title: mission.title,
            repo_path: "/tmp/agent_swarm",
            repo_origin: "from_existing",
          };
        }
        case "promote_thread_to_mission": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const missions = fx.missions as Array<Record<string, unknown>>;
          const mission = {
            id: `m-promoted-${missions.length + 1}`,
            title: String(req.title ?? "Promoted mission"),
            description: String(req.prompt ?? ""),
            status: "draft",
            total_cost_usd: 0,
            created_at: new Date().toISOString(),
            task_count: 0,
            completed_count: 0,
          };
          missions.unshift(mission);
          return {
            mission_id: mission.id,
            thread_id: String(req.thread_id ?? "t1"),
            stage: "draft",
            title: mission.title,
          };
        }
        case "handoff_mission_to_thread": {
          const mid = String(pick(args, "missionId", "mission_id") ?? "m1");
          return {
            mission_id: mid,
            thread_id: "t1",
            handoff_id: "hd-1",
            message: {
              id: "tm-handoff",
              thread_id: "t1",
              role: "system",
              kind: "handoff",
              content: "Mission handed off",
              metadata: "{}",
              created_at: new Date().toISOString(),
            },
            artifact: null,
          };
        }
        case "get_thread_handoff":
          return null;
        case "get_mission_detail": {
          const mid = String(pick(args, "missionId", "mission_id") ?? "");
          return fx.missionDetails[mid] ?? null;
        }
        case "get_contract": {
          const mid = String(pick(args, "missionId", "mission_id") ?? "");
          return fx.contracts[mid] ?? null;
        }
        case "get_preflight_session": {
          const mid = String(pick(args, "missionId", "mission_id") ?? "");
          return fx.preflightSessions[mid] ?? null;
        }
        case "get_mission_delivery": {
          const mid = String(pick(args, "missionId", "mission_id") ?? "");
          return fx.deliveries[mid] ?? null;
        }
        case "get_mission_report": {
          const mid = String(pick(args, "missionId", "mission_id") ?? "");
          return fx.reports[mid] ?? null;
        }
        case "list_pending_approvals":
          return fx.approvals;
        case "list_agents":
          return fx.agents;
        case "list_agents_by_mission": {
          const mid = String(pick(args, "missionId", "mission_id") ?? "");
          return fx.agentsByMission[mid] ?? [];
        }
        case "list_chat_messages": {
          const mid = String(pick(args, "missionId", "mission_id") ?? "");
          return fx.chatMessages?.[mid] ?? [];
        }
        case "send_chat_message": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const mid = String(req.mission_id ?? "m1");
          const now = new Date().toISOString();
          const list = (fx.chatMessages?.[mid] ?? []) as unknown[];
          const userMsg = {
            id: `chat-u-${list.length + 1}`,
            mission_id: mid,
            role: "user",
            content: String(req.content ?? ""),
            created_at: now,
          };
          const assistantMsg = {
            id: `chat-a-${list.length + 2}`,
            mission_id: mid,
            role: "assistant",
            content: "已收到，稍后处理。",
            created_at: now,
          };
          fx.chatMessages = { ...(fx.chatMessages ?? {}), [mid]: [...list, userMsg, assistantMsg] };
          return {
            mission_id: mid,
            user_message_id: userMsg.id,
            assistant_message_id: assistantMsg.id,
            status: "answered",
          };
        }
        case "list_mission_artifacts":
          return [];
        case "list_task_artifacts":
          return { artifacts: [] };
        case "get_scheduler_status":
          return { active_agents: 0, ready_tasks: 0, blocked_tasks: 0 };
        case "get_approval_policy":
          if (!fx.approvalPolicy) {
            fx.approvalPolicy = {
              timeout_seconds: 300,
              protected_paths: ["package.json"],
              destructive_commands: ["rm"],
              budget_warn_ratio: 0.8,
              chat_commit_soft_lines: 120,
            };
          }
          return fx.approvalPolicy;
        case "update_approval_policy": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          fx.approvalPolicy = {
            ...(fx.approvalPolicy ?? {
              timeout_seconds: 300,
              protected_paths: ["package.json"],
              destructive_commands: ["rm"],
              budget_warn_ratio: 0.8,
              chat_commit_soft_lines: 120,
            }),
            ...req,
          };
          return fx.approvalPolicy;
        }
        case "get_mission_cost_summary":
          return {
            total_cost: 1.25,
            total_input_tokens: 1000,
            total_output_tokens: 500,
          };
        case "get_rework_summary":
          return (
            fx.reworkSummary ?? {
              wavesUsed: 0,
              budgetExhaustedAt: null,
              openDefects: 0,
              totalDefects: 0,
              supersededTasks: 0,
              maxIteration: 1,
              maxWaves: 5,
              maxIterationsPerTask: 3,
              enabled: true,
            }
          );
        case "get_exploration_cache_stats":
          return (
            fx.cacheStats ?? {
              totalEntries: 0,
              toolMemos: 0,
              pitfalls: 0,
              envFacts: 0,
              totalHits: 0,
              bytesSaved: 0,
            }
          );
        case "clear_exploration_cache":
          fx.cacheStats = {
            totalEntries: 0,
            toolMemos: 0,
            pitfalls: 0,
            envFacts: 0,
            totalHits: 0,
            bytesSaved: 0,
          };
          return 0;
        case "list_task_defects": {
          const q = (pick(args, "query", "query") ?? args) as Record<string, unknown>;
          const mid = String(q.missionId ?? q.mission_id ?? "");
          const list = (fx.defects?.[mid] ?? []) as Array<Record<string, unknown>>;
          const tid = q.taskId ?? q.task_id;
          return tid ? list.filter((d) => d.targetTaskId === tid) : list;
        }
        case "dismiss_task_defect": {
          const payload = (pick(args, "payload", "payload") ??
            pick(args, "request", "request") ??
            args) as Record<string, unknown>;
          const id = String(
            payload.defectId ?? payload.defect_id ?? pick(args, "defectId", "defect_id") ?? "",
          );
          const reason =
            typeof payload.reason === "string" && payload.reason
              ? payload.reason
              : "已由用户否决";
          for (const key of Object.keys(fx.defects ?? {})) {
            const list = (fx.defects![key] as Array<Record<string, unknown>>).map((d) =>
              d.id === id ? { ...d, status: "rejected", rejectionReason: reason } : d,
            );
            fx.defects![key] = list;
          }
          return null;
        }
        case "request_task_rework":
          return { defectId: "def-new", deduplicated: false, wavesUsed: 0, maxWaves: 5 };
        case "get_decision_log": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const sid = String(req.sessionId ?? req.session_id ?? "");
          return fx.decisions?.[sid] ?? [];
        }
        case "list_mission_notes": {
          const mid = String(pick(args, "missionId", "mission_id") ?? "");
          return fx.missionNotes?.[mid] ?? [];
        }
        case "list_agent_notes": {
          const aid = String(pick(args, "agentId", "agent_id") ?? "");
          return fx.agentNotes?.[aid] ?? [];
        }
        case "list_agent_events": {
          const req = (pick(args, "request", "request") ?? args) as Record<string, unknown>;
          const mid = String(req.mission_id ?? "");
          const aid = String(req.agent_id ?? "");
          if (mid) {
            const merged: unknown[] = [];
            for (const list of Object.values(fx.agentEvents ?? {})) merged.push(...list);
            return merged;
          }
          return fx.agentEvents?.[aid] ?? [];
        }
        case "get_agent_events": {
          const aid = String(pick(args, "agentId", "agent_id") ?? "");
          return fx.agentEvents?.[aid] ?? [];
        }
        case "list_agent_todos": {
          const aid = String(pick(args, "agentId", "agent_id") ?? "");
          return fx.agentTodos?.[aid] ?? [];
        }
        case "list_skills":
          return { skills: [] };
        case "get_evaluation_result": {
          const aid = String(pick(args, "agentId", "agent_id") ?? "");
          return fx.evaluations?.[aid] ?? null;
        }
        case "get_annotations": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const aid = String(req.agent_id ?? req.agentId ?? "");
          return fx.annotations?.[aid] ?? [];
        }
        case "update_annotation_status": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const id = String(req.annotation_id ?? req.annotationId ?? "");
          const status = String(req.status ?? "");
          for (const key of Object.keys(fx.annotations ?? {})) {
            fx.annotations![key] = (fx.annotations![key] as Array<Record<string, unknown>>).map((a) =>
              a.id === id ? { ...a, status } : a,
            );
          }
          return null;
        }
        case "update_task": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const id = String(req.task_id ?? req.taskId ?? "");
          for (const detail of Object.values(fx.missionDetails) as Array<Record<string, unknown>>) {
            const tasks = (detail?.tasks as Array<Record<string, unknown>>) ?? [];
            detail.tasks = tasks.map((t) => (t.id === id ? { ...t, ...req } : t));
          }
          return null;
        }
        case "set_task_dependencies": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const taskId = String(req.task_id ?? req.taskId ?? "");
          const deps = (req.depends_on ?? req.dependsOn ?? []) as string[];
          for (const detail of Object.values(fx.missionDetails) as Array<Record<string, unknown>>) {
            if (!detail) continue;
            const old = ((detail.dependencies as Array<Record<string, unknown>>) ?? []).filter(
              (d) => (d.task_id ?? d.taskId) !== taskId,
            );
            detail.dependencies = [
              ...old,
              ...deps.map((d) => ({ task_id: taskId, depends_on: d })),
            ];
          }
          return null;
        }
        case "delete_task": {
          const id = String(pick(args, "taskId", "task_id") ?? "");
          for (const detail of Object.values(fx.missionDetails) as Array<Record<string, unknown>>) {
            if (!detail) continue;
            detail.tasks = ((detail.tasks as Array<Record<string, unknown>>) ?? []).filter(
              (t) => t.id !== id,
            );
            detail.dependencies = ((detail.dependencies as Array<Record<string, unknown>>) ?? []).filter(
              (d) => (d.task_id ?? d.taskId) !== id && (d.depends_on ?? d.dependsOn) !== id,
            );
          }
          return null;
        }
        case "add_task": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const mid = String(req.mission_id ?? req.missionId ?? "m1");
          const detail = (fx.missionDetails[mid] ?? {}) as Record<string, unknown>;
          const tasks = (detail.tasks as Array<Record<string, unknown>>) ?? [];
          const task = {
            id: `task-${tasks.length + 1}`,
            mission_id: mid,
            title: String(req.title ?? "New task"),
            description: String(req.description ?? ""),
            status: "pending",
            complexity: String(req.complexity ?? "medium"),
            assigned_agent_id: null,
            created_at: new Date().toISOString(),
            completed_at: null,
          };
          detail.tasks = [...tasks, task];
          fx.missionDetails[mid] = detail;
          return task;
        }
        case "get_project_diff":
          return {
            project_id: String(pick(args, "projectId", "project_id") ?? "p1"),
            repo_path: "/tmp/agent_swarm",
            files: [
              {
                path: "src/auth/oauth.rs",
                status: "modified",
                additions: 12,
                deletions: 3,
                hunks: [
                  {
                    old_start: 1,
                    old_lines: 3,
                    new_start: 1,
                    new_lines: 4,
                    header: "@@ -1,3 +1,4 @@",
                    lines: [
                      { origin: "context", content: "fn login() {" },
                      { origin: "addition", content: "    // oauth" },
                    ],
                  },
                ],
              },
            ],
          };
        case "get_agent_diff": {
          const aid = String(pick(args, "agentId", "agent_id") ?? "a1");
          return (
            fx.agentDiffs?.[aid] ?? {
              agent_id: aid,
              files: [
                {
                  path: "src/auth/oauth.rs",
                  status: "modified",
                  old_content: "fn login() {\n    validate();\n}\n",
                  new_content: "fn login() {\n    validate_session();\n    refresh_if_needed();\n}\n",
                },
              ],
              review_status: null,
            }
          );
        }
        case "vote_decision": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          return req;
        }
        case "update_config": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          fx.config = { ...(fx.config ?? {}), ...req };
          return fx.config;
        }
        case "set_api_key": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          fx.config = {
            ...(fx.config ?? {}),
            ...(req.provider ? { provider: req.provider } : {}),
            has_api_key: true,
          };
          return null;
        }
        case "inject_mission_note": {
          const running = Object.values(fx.agentsByMission ?? {})
            .flat()
            .filter((a) => (a as Record<string, unknown>).status === "running").length;
          const count = running || 1;
          return { note_ids: Array.from({ length: count }, (_, i) => `note-${i + 1}`), agent_count: count };
        }
        case "inject_agent_note": {
          return { note_id: "note-agent-1" };
        }
        case "export_mission_template":
        case "open_in_terminal":
        case "open_in_finder":
        case "open_in_editor":
        case "stop_mission_execution":
        case "start_mission_execution":
        case "submit_review_action":
        case "submit_user_question_answer":
        case "trigger_evaluation":
        case "confirm_mission":
          return null;
        case "test_llm_connection":
          return {
            provider: "codeagentcli",
            model: "default",
            latency_ms: 123,
            sample_text: "pong",
            usage: { input_tokens: 5, output_tokens: 1 },
          };
        case "update_approval_policy_done":
          return null;
        case "resolve_approval": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          return {
            delivered: true,
            final_status: String(req.decision ?? "approved"),
            kind: "escalation",
            mission_id: "m1",
            child_mission_id: req.decision === "approved" ? "m-child" : null,
            repo_path: "/tmp/agent_swarm",
          };
        }
        case "resolve_all_approvals": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          return {
            resolved: Number(req.max_count ?? 0),
            statuses: [],
          };
        }
        case "generate_mission_report":
          return { report_id: "rep-1", generated_at: new Date().toISOString() };
        case "export_report_markdown":
          return { bytes_written: 100, output_path: "/tmp/report.md" };
        case "export_diagnostics":
          return { bytes_written: 2048, output_path: "/tmp/diag.zip", log_files_included: 2 };
        case "open_log_directory":
          return "/tmp/logs";
        case "get_cost_trend":
          return [];
        case "get_anomalies":
          return [];
        case "get_mission_delivery_extra":
          return null;
        case "generate_mission_delivery": {
          const mid = String(pick(args, "missionId", "mission_id") ?? "m1");
          return {
            mission_id: mid,
            generation_status: "ready",
            delivery: fx.deliveries?.[mid] ?? null,
          };
        }
        case "restart_mission": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const tasks =
            ((fx.missionDetails[String(req.mission_id ?? "m1")] as Record<string, unknown> | undefined)
              ?.tasks as Array<Record<string, unknown>>) ?? [];
          const failed = tasks.filter(
            (t) => t.status === "failed" || t.status === "cancelled",
          ).length;
          return {
            reset_count: req.mode === "failed_only" ? failed : tasks.length,
            auto_started: Boolean(req.auto_start),
            repo_path: "/tmp/agent_swarm",
          };
        }
        case "delete_mission":
        case "rename_thread_done":
          return {
            reset_count: 0,
            auto_started: false,
            repo_path: "/tmp/agent_swarm",
          };
        case "plan_mission": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const mid = String(req.mission_id ?? req.missionId ?? "m1");
          const detail = fx.missionDetails[mid] as Record<string, unknown> | undefined;
          return {
            mission_id: mid,
            tasks: ((detail?.tasks as unknown[]) ?? []),
            planner_session_id: null,
          };
        }
        case "get_default_workspace_path": {
          const mid = String(pick(args, "missionId", "mission_id") ?? "m1");
          return { path: `/tmp/agent_swarm-workspaces/${mid}` };
        }
        case "start_preflight": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const mid = String(req.mission_id ?? req.missionId ?? "m1");
          return { mission_id: mid, session_id: "pf-1" };
        }
        case "stop_agent":
        case "restart_agent":
          return null;
        case "send_preflight_message":
        case "retry_preflight_message":
          return null;
        case "add_contract_item": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const mid = String(req.mission_id ?? req.missionId ?? "m1");
          const contract = (fx.contracts[mid] ?? {}) as Record<string, unknown>;
          const items = ((contract.items as Array<Record<string, unknown>>) ?? []);
          const item = {
            id: `ci-${items.length + 1}`,
            section: String(req.section ?? "scope"),
            text: String(req.text ?? ""),
            source: "user",
            created_at: new Date().toISOString(),
          };
          contract.items = [...items, item];
          fx.contracts[mid] = contract;
          return item;
        }
        case "remove_contract_item": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const mid = String(req.mission_id ?? req.missionId ?? "m1");
          const contract = (fx.contracts[mid] ?? {}) as Record<string, unknown>;
          contract.items = ((contract.items as Array<Record<string, unknown>>) ?? []).filter(
            (i) => i.id !== String(req.item_id ?? req.itemId ?? ""),
          );
          fx.contracts[mid] = contract;
          return null;
        }
        case "update_contract_config": {
          const req = (pick(args, "request", "request") ?? {}) as Record<string, unknown>;
          const mid = String(req.mission_id ?? req.missionId ?? "m1");
          const contract = (fx.contracts[mid] ?? {}) as Record<string, unknown>;
          const next: Record<string, unknown> = { ...contract };
          for (const key of ["budget_usd", "quality_threshold", "max_duration_hours"]) {
            if (key in req) next[key] = req[key];
          }
          fx.contracts[mid] = next;
          return null;
        }
        case "sign_contract": {
          const mid = String(pick(args, "missionId", "mission_id") ?? "m1");
          return { mission_id: mid, tasks: [], planner_session_id: null };
        }
        case "plugin:event|listen": {
          const id = nextListener++;
          listeners.set(id, {
            event: String(args.event ?? ""),
            handler: Number(args.handler),
          });
          return id;
        }
        case "plugin:event|unlisten": {
          listeners.delete(Number(args.eventId ?? args.event_id));
          return null;
        }
        case "plugin:event|emit":
          emit(String(args.event ?? ""), args.payload);
          return null;
        case "plugin:dialog|open":
          return "/tmp/agent_swarm";
        case "plugin:dialog|save":
          return "/tmp/export.yaml";
        case "plugin:opener|open_url":
        case "plugin:opener|open_path":
          return null;
        default:
          return null;
      }
    }

    (window as unknown as Record<string, unknown>).isTauri = true;
    (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener(_event: string, _id: number) {},
    };
    // Tauri IPC serializes values across the boundary; clone responses so the
    // UI never aliases (and later mutates) fixture objects.
    function cloneResponse<T>(value: T): T {
      if (value === null || typeof value !== "object") return value;
      try {
        return structuredClone(value);
      } catch {
        return value;
      }
    }

    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      invoke(cmd: string, args: Record<string, unknown> = {}) {
        calls.push({ cmd, args: args ?? {} });
        return Promise.resolve(handle(cmd, args ?? {})).then(cloneResponse);
      },
      transformCallback(cb: (data: unknown) => void) {
        const id = nextCallback++;
        callbacks.set(id, cb);
        return id;
      },
      unregisterCallback(id: number) {
        callbacks.delete(id);
      },
      convertFileSrc(path: string) {
        return path;
      },
      metadata: {
        currentWindow: { label: "main" },
        currentWebview: { label: "main" },
      },
    };

    (window as unknown as Record<string, unknown>).__TAURI_E2E__ = {
      calls,
      emit,
      fixtures: fx,
      setFixture(key: string, value: unknown) {
        (fx as Record<string, unknown>)[key] = value;
      },
      resetCalls() {
        calls.length = 0;
      },
      listenerCount() {
        return listeners.size;
      },
    };
  }, fixtures);
}
