import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  HandoffArtifact,
  ProjectRow,
  ThreadHandoffRow,
  ThreadMessageRow,
  ThreadRow,
  ThreadTurnSummary,
} from "../ipc/commands";
import { commands } from "../ipc/commands";
import { useTaskStore } from "./task-store";
import {
  MAX_LIVE_EVENTS,
  MAX_LIVE_TEXT_CHARS,
  useThreadStore,
} from "./thread-store";
import { useUiStore } from "./ui-store";

type EventHandler = (payload: unknown) => void;
const handlers = vi.hoisted(() => ({}) as Record<string, EventHandler>);

vi.mock("../ipc/commands", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../ipc/commands")>();
  return {
    ...actual,
    commands: {
      ...actual.commands,
      listProjects: vi.fn(),
      listThreads: vi.fn(),
      listThreadMessages: vi.fn(),
      listThreadHandoffs: vi.fn(),
      createThread: vi.fn(),
      updateThreadSettings: vi.fn(),
      sendThreadMessage: vi.fn(),
      promoteThreadToMission: vi.fn(),
      createMissionFromComposer: vi.fn(),
      resumeThreadSession: vi.fn(),
    },
  };
});

vi.mock("../ipc/events", () => ({
  onThreadStream: vi.fn((cb: EventHandler) => {
    handlers.stream = cb;
    return Promise.resolve(() => {});
  }),
  onThreadMessageCreated: vi.fn((cb: EventHandler) => {
    handlers.message = cb;
    return Promise.resolve(() => {});
  }),
  onThreadStatusChanged: vi.fn((cb: EventHandler) => {
    handlers.status = cb;
    return Promise.resolve(() => {});
  }),
  onThreadHandoffReady: vi.fn((cb: EventHandler) => {
    handlers.handoff = cb;
    return Promise.resolve(() => {});
  }),
}));

const mockCommands = vi.mocked(commands);

const project: ProjectRow = {
  id: "p1",
  name: "reporting-csv",
  repo_path: "/tmp/reporting-csv",
  main_branch: "main",
  created_at: "2026-12-01T00:00:00Z",
  updated_at: "2026-12-01T00:00:00Z",
};

function makeThread(overrides: Partial<ThreadRow> = {}): ThreadRow {
  return {
    id: "t-user",
    project_id: "p1",
    title: "Add CSV export",
    kind: "user",
    mission_id: null,
    acp_session_id: null,
    profile: "chat",
    model: null,
    permission_policy: null,
    status: "idle",
    active_mission_id: null,
    last_activity_at: null,
    archived: false,
    created_at: "2026-12-01T00:00:00Z",
    updated_at: "2026-12-01T00:00:00Z",
    ...overrides,
  };
}

function makeMessage(overrides: Partial<ThreadMessageRow> = {}): ThreadMessageRow {
  return {
    id: "m1",
    thread_id: "t-user",
    role: "assistant",
    kind: "text",
    content: "hello",
    metadata: "{}",
    created_at: "2026-12-01T00:00:01Z",
    ...overrides,
  };
}

function makeHandoffRow(artifact: HandoffArtifact): ThreadHandoffRow {
  return {
    id: "h1",
    thread_id: "t-user",
    mission_id: "mission-1",
    schema_version: 1,
    artifact_json: JSON.stringify(artifact),
    injected_message_id: null,
    created_at: "2026-12-01T00:00:02Z",
  };
}

const artifact = {
  schema_version: 1,
  artifact_id: "artifact-1",
  created_at: "2026-12-01T00:00:02Z",
  mission: { id: "mission-1", title: "Add CSV export", status: "completed", description: "" },
  origin_thread_id: "t-user",
  parent_mission_id: null,
  summary: "done",
  outcome: "success",
  error_summary: null,
  contract: null,
  deliverables: [],
  how_to_use: [],
  changes: {
    repo_path: null,
    base_branch: null,
    target_branch: null,
    merge_status: "merged",
    merged_at: null,
    conflict_files: [],
    files: [],
    commits: [],
  },
  verification: [],
  known_limitations: [],
  open_defects: [],
  artifacts: {
    delivery_id: "mission-1",
    report_id: null,
    contract_id: null,
    diff_ref: null,
    task_graph: { mission_id: "mission-1" },
  },
  cost: {
    total_cost_usd: 1.2,
    total_tokens: 100,
    duration_seconds: 30,
    agents_count: 2,
    tasks_total: 2,
    tasks_completed: 2,
    tasks_failed: 0,
    rework_waves_used: 0,
    rework_waves_max: 3,
  },
  context_digest: "digest",
  suggested_next_actions: [],
  injection: { mode: "auto", message_id: null, char_count: null, injected_at: null },
} as HandoffArtifact;

function makeTurnSummary(overrides: Partial<ThreadTurnSummary> = {}): ThreadTurnSummary {
  return {
    thread_id: "t-user",
    user_message_id: "u1",
    assistant_message_id: "m1",
    status: "completed",
    session_id: "sess-1",
    context_mode: "new",
    error: null,
    duration_ms: 100,
    total_cost_usd: 0.01,
    num_turns: 1,
    routed_mission_id: null,
    note_ids: [],
    ...overrides,
  };
}

async function setupStore() {
  mockCommands.listProjects.mockResolvedValue([project]);
  mockCommands.listThreads.mockResolvedValue([makeThread()]);
  mockCommands.listThreadMessages.mockResolvedValue([]);
  mockCommands.listThreadHandoffs.mockResolvedValue([]);
  await useThreadStore.getState().init();
}

beforeEach(() => {
  vi.clearAllMocks();
  for (const key of Object.keys(handlers)) delete handlers[key];
  window.localStorage.clear();
  useThreadStore.getState().reset();
});

describe("thread-store init / navigation", () => {
  it("loads projects, threads and default user thread on init", async () => {
    mockCommands.listProjects.mockResolvedValue([project]);
    mockCommands.listThreads.mockResolvedValue([
      makeThread({ id: "t-mission", kind: "mission", title: "Mission thread" }),
      makeThread({ id: "t-user", kind: "user" }),
    ]);
    mockCommands.listThreadMessages.mockResolvedValue([makeMessage()]);
    mockCommands.listThreadHandoffs.mockResolvedValue([makeHandoffRow(artifact)]);

    await useThreadStore.getState().init();

    const state = useThreadStore.getState();
    expect(state.projects).toEqual([project]);
    expect(state.activeProjectId).toBe("p1");
    expect(state.activeThreadId).toBe("t-user");
    expect(state.messagesByThread["t-user"]).toHaveLength(1);
    expect(state.handoffsByThread["t-user"]?.map((a) => a.artifact_id)).toEqual(["artifact-1"]);
    expect(handlers.stream).toBeTypeOf("function");
    expect(handlers.message).toBeTypeOf("function");
    expect(handlers.status).toBeTypeOf("function");
    expect(handlers.handoff).toBeTypeOf("function");
  });

  it("skips malformed handoff artifact_json rows", async () => {
    mockCommands.listProjects.mockResolvedValue([project]);
    mockCommands.listThreads.mockResolvedValue([makeThread()]);
    mockCommands.listThreadMessages.mockResolvedValue([]);
    mockCommands.listThreadHandoffs.mockResolvedValue([
      { ...makeHandoffRow(artifact), id: "bad", artifact_json: "{not json" },
      makeHandoffRow(artifact),
    ]);

    await useThreadStore.getState().init();

    expect(useThreadStore.getState().handoffsByThread["t-user"]).toHaveLength(1);
  });
});

describe("thread-store message sending", () => {
  beforeEach(async () => {
    await setupStore();
  });

  it("sends trimmed content, reloads messages and clears live events", async () => {
    mockCommands.sendThreadMessage.mockResolvedValue(makeTurnSummary());
    mockCommands.listThreadMessages.mockResolvedValue([makeMessage({ content: "reply" })]);
    useThreadStore.setState({
      liveByThread: { "t-user": [{ seq: 1, messageId: "m1", kind: "text", content: "re" }] },
    });

    const summary = await useThreadStore.getState().sendMessage("t-user", "  hello  ");

    expect(mockCommands.sendThreadMessage).toHaveBeenCalledWith({
      thread_id: "t-user",
      content: "hello",
    });
    expect(summary?.status).toBe("completed");
    expect(useThreadStore.getState().messagesByThread["t-user"]).toHaveLength(1);
    expect(useThreadStore.getState().liveByThread["t-user"]).toBeUndefined();
    expect(useThreadStore.getState().sendingByThread["t-user"]).toBe(false);
  });

  it("does not send empty content", async () => {
    const summary = await useThreadStore.getState().sendMessage("t-user", "   ");
    expect(summary).toBeNull();
    expect(mockCommands.sendThreadMessage).not.toHaveBeenCalled();
  });

  it("skips message reload when routed as mission note", async () => {
    mockCommands.sendThreadMessage.mockResolvedValue(
      makeTurnSummary({ status: "routed_mission_note", routed_mission_id: "mission-1" }),
    );
    mockCommands.listThreadMessages.mockClear();

    const summary = await useThreadStore.getState().sendMessage("t-user", "note");

    expect(summary?.status).toBe("routed_mission_note");
    expect(mockCommands.listThreadMessages).not.toHaveBeenCalled();
  });

  it("records error and reloads messages when IPC fails", async () => {
    mockCommands.sendThreadMessage.mockRejectedValue(new Error("boom"));
    mockCommands.listThreadMessages.mockResolvedValue([]);

    const summary = await useThreadStore.getState().sendMessage("t-user", "hello");

    expect(summary).toBeNull();
    expect(useThreadStore.getState().error).toContain("boom");
    expect(useThreadStore.getState().sendingByThread["t-user"]).toBe(false);
  });
});

describe("thread-store event handlers", () => {
  beforeEach(async () => {
    await setupStore();
  });

  it("appends live stream events with increasing seq", () => {
    handlers.stream({ thread_id: "t-user", message_id: "m1", kind: "text", content: "a" });
    handlers.stream({ thread_id: "t-user", message_id: "m1", kind: "text", content: "b" });

    const live = useThreadStore.getState().liveByThread["t-user"] ?? [];
    expect(live.map((e) => e.seq)).toEqual([1, 2]);
    expect(live.map((e) => e.content)).toEqual(["a", "b"]);
  });

  it("coalesces high-frequency text deltas so the live buffer stays bounded", () => {
    // 过去每个 token delta 都 append 一个事件；长回答会堆出上万个数组项，
    // 配合 React re-render 把 WebContent 内存推爆（白屏回归）。
    const chunks = 5000;
    for (let i = 0; i < chunks; i += 1) {
      handlers.stream({
        thread_id: "t-user",
        message_id: "m1",
        kind: "text_delta",
        content: "abcde",
      });
    }

    const live = useThreadStore.getState().liveByThread["t-user"] ?? [];
    expect(live).toHaveLength(1);
    expect(live[0].seq).toBe(1);
    expect(live[0].content).toHaveLength(chunks * 5);
    expect(live[0].content.startsWith("abcde")).toBe(true);
  });

  it("keeps only the tail of an oversized coalesced live text", () => {
    handlers.stream({
      thread_id: "t-user",
      message_id: "m1",
      kind: "text_delta",
      content: "x".repeat(MAX_LIVE_TEXT_CHARS),
    });
    handlers.stream({
      thread_id: "t-user",
      message_id: "m1",
      kind: "text_delta",
      content: "TAIL",
    });

    const live = useThreadStore.getState().liveByThread["t-user"] ?? [];
    expect(live).toHaveLength(1);
    expect(live[0].content).toHaveLength(MAX_LIVE_TEXT_CHARS);
    expect(live[0].content.endsWith("TAIL")).toBe(true);
  });

  it("caps non-delta live events and keeps the newest window", () => {
    const total = MAX_LIVE_EVENTS + 50;
    for (let i = 0; i < total; i += 1) {
      handlers.stream({
        thread_id: "t-user",
        message_id: "m1",
        kind: "tool_result",
        content: `r${i}`,
      });
    }

    const live = useThreadStore.getState().liveByThread["t-user"] ?? [];
    expect(live).toHaveLength(MAX_LIVE_EVENTS);
    expect(live[live.length - 1].content).toBe(`r${total - 1}`);
    expect(live[live.length - 1].seq).toBe(total);
    expect(live[0].seq).toBe(total - MAX_LIVE_EVENTS + 1);
  });

  it("starts a new delta block when the kind or message changes", () => {
    handlers.stream({ thread_id: "t-user", message_id: "m1", kind: "text_delta", content: "a" });
    handlers.stream({ thread_id: "t-user", message_id: "m1", kind: "reasoning_delta", content: "b" });
    handlers.stream({ thread_id: "t-user", message_id: "m1", kind: "text_delta", content: "c" });
    handlers.stream({ thread_id: "t-user", message_id: "m2", kind: "text_delta", content: "d" });

    const live = useThreadStore.getState().liveByThread["t-user"] ?? [];
    expect(live.map((e) => `${e.messageId}:${e.kind}:${e.content}`)).toEqual([
      "m1:text_delta:a",
      "m1:reasoning_delta:b",
      "m1:text_delta:c",
      "m2:text_delta:d",
    ]);
  });

  it("dedupes thread-message-created and clears live for assistant messages", () => {
    handlers.stream({ thread_id: "t-user", message_id: "m1", kind: "text", content: "x" });
    const message = makeMessage();

    handlers.message({ thread_id: "t-user", message });
    handlers.message({ thread_id: "t-user", message });

    expect(useThreadStore.getState().messagesByThread["t-user"]).toHaveLength(1);
    expect(useThreadStore.getState().liveByThread["t-user"]).toBeUndefined();
  });

  it("updates thread status from thread-status-changed", () => {
    handlers.status({
      thread_id: "t-user",
      status: "running",
      session_id: "sess-9",
      active_mission_id: "mission-1",
    });

    const thread = useThreadStore.getState().threadsByProject["p1"]?.[0];
    expect(thread?.status).toBe("running");
    expect(thread?.acp_session_id).toBe("sess-9");
    expect(thread?.active_mission_id).toBe("mission-1");
  });

  it("dedupes thread-handoff-ready artifacts", () => {
    const payload = {
      thread_id: "t-user",
      project_id: "p1",
      mission_id: "mission-1",
      handoff_id: "h1",
      artifact,
      message: makeMessage(),
    };
    handlers.handoff(payload);
    handlers.handoff(payload);

    expect(useThreadStore.getState().handoffsByThread["t-user"]).toHaveLength(1);
  });

  it("updates thread status even when the thread belongs to a non-active project", () => {
    const otherThread = makeThread({ id: "t-other", project_id: "p2" });
    useThreadStore.setState((s) => ({
      threadsByProject: { ...s.threadsByProject, p2: [otherThread] },
    }));

    handlers.status({
      thread_id: "t-other",
      status: "idle",
      session_id: "sess-p2",
      active_mission_id: null,
    });

    const updated = useThreadStore.getState().threadsByProject["p2"]?.[0];
    expect(updated?.status).toBe("idle");
    expect(updated?.acp_session_id).toBe("sess-p2");
  });

  it("auto-returns to the origin thread when a viewed mission hands off", async () => {
    const otherProject = {
      ...project,
      id: "p2",
      name: "other-repo",
      repo_path: "/tmp/other-repo",
    };
    const originThread = makeThread({
      id: "t-origin",
      project_id: "p2",
      title: "Origin thread",
    });
    mockCommands.listProjects.mockResolvedValue([project, otherProject]);
    mockCommands.listThreads.mockImplementation(async (projectId: string) =>
      projectId === "p2" ? [originThread] : [makeThread()],
    );
    mockCommands.listThreadMessages.mockResolvedValue([]);
    mockCommands.listThreadHandoffs.mockResolvedValue([]);
    useUiStore.setState({ activeView: "missions" });
    useTaskStore.setState({ selectedMissionId: "mission-1" });

    handlers.handoff({
      thread_id: "t-origin",
      project_id: "p2",
      mission_id: "mission-1",
      handoff_id: "h1",
      artifact,
      message: makeMessage({ thread_id: "t-origin" }),
    });

    await vi.waitFor(() => {
      expect(useUiStore.getState().activeView).toBe("thread");
      expect(useThreadStore.getState().activeProjectId).toBe("p2");
      expect(useThreadStore.getState().activeThreadId).toBe("t-origin");
    });
    expect(useTaskStore.getState().selectedMissionId).toBe("mission-1");

    useTaskStore.setState({ selectedMissionId: null });
    useUiStore.setState({ activeView: "thread" });
  });
});

describe("thread-store focusThread", () => {
  beforeEach(async () => {
    await setupStore();
  });

  it("loads target project threads then selects the origin thread", async () => {
    const otherProject = {
      ...project,
      id: "p2",
      name: "other-repo",
      repo_path: "/tmp/other-repo",
    };
    const originThread = makeThread({ id: "t-origin", project_id: "p2" });
    mockCommands.listProjects.mockResolvedValue([project, otherProject]);
    mockCommands.listThreads.mockResolvedValue([originThread]);
    mockCommands.listThreadMessages.mockResolvedValue([]);
    mockCommands.listThreadHandoffs.mockResolvedValue([]);

    await useThreadStore.getState().focusThread("p2", "t-origin");

    expect(mockCommands.listThreads).toHaveBeenCalledWith("p2");
    expect(useThreadStore.getState().activeProjectId).toBe("p2");
    expect(useThreadStore.getState().activeThreadId).toBe("t-origin");
  });
});

describe("thread-store mission entrypoints", () => {
  beforeEach(async () => {
    await setupStore();
  });

  it("promoteThreadToMission reloads threads and messages", async () => {
    mockCommands.promoteThreadToMission.mockResolvedValue({
      mission_id: "mission-2",
      thread_id: "t-user",
      stage: "draft",
      title: "Add CSV export",
    });

    const res = await useThreadStore.getState().promoteThreadToMission({
      thread_id: "t-user",
      prompt: "Add CSV export",
      title: null,
    });

    expect(res.mission_id).toBe("mission-2");
    expect(mockCommands.listThreads).toHaveBeenCalledWith("p1");
    expect(mockCommands.listThreadMessages).toHaveBeenCalledWith("t-user");
  });

  it("updateThreadSettings patches the cached thread in place", async () => {
    mockCommands.updateThreadSettings.mockResolvedValue(
      makeThread({
        model: "deepseek-v4-pro",
        profile: "coding",
        permission_policy: "auto_deny",
      }),
    );

    const updated = await useThreadStore.getState().updateThreadSettings({
      thread_id: "t-user",
      model: "deepseek-v4-pro",
      profile: "coding",
      permission_policy: "auto_deny",
    });

    expect(mockCommands.updateThreadSettings).toHaveBeenCalledWith({
      thread_id: "t-user",
      model: "deepseek-v4-pro",
      profile: "coding",
      permission_policy: "auto_deny",
    });
    expect(updated?.permission_policy).toBe("auto_deny");
    const cached = useThreadStore
      .getState()
      .threadsByProject["p1"]?.find((t) => t.id === "t-user");
    expect(cached?.model).toBe("deepseek-v4-pro");
    expect(cached?.profile).toBe("coding");
    expect(cached?.permission_policy).toBe("auto_deny");
  });

  it("updateThreadSettings records errors without clobbering threads", async () => {
    mockCommands.updateThreadSettings.mockRejectedValue(new Error("bad policy"));

    const updated = await useThreadStore.getState().updateThreadSettings({
      thread_id: "t-user",
      permission_policy: "nope",
    });

    expect(updated).toBeNull();
    expect(useThreadStore.getState().error).toBe("bad policy");
    expect(
      useThreadStore.getState().threadsByProject["p1"]?.find((t) => t.id === "t-user")
        ?.permission_policy,
    ).toBeNull();
  });

  it("createMissionFromComposer switches to returned project and thread", async () => {
    const newProject = { ...project, id: "p2", name: "new-repo", repo_path: "/tmp/new-repo" };
    mockCommands.createMissionFromComposer.mockResolvedValue({
      mission_id: "mission-3",
      thread_id: "t-mission-3",
      project_id: "p2",
      stage: "draft",
      title: "New mission",
      repo_path: "/tmp/new-repo",
      repo_origin: "from_existing",
    });
    mockCommands.listProjects.mockResolvedValue([project, newProject]);
    mockCommands.listThreads.mockResolvedValue([
      makeThread({ id: "t-mission-3", project_id: "p2", kind: "mission", title: "New mission" }),
    ]);
    mockCommands.listThreadMessages.mockResolvedValue([]);
    mockCommands.listThreadHandoffs.mockResolvedValue([]);

    const res = await useThreadStore.getState().createMissionFromComposer({
      project_id: "p1",
      prompt: "New mission",
      title: null,
      repo_origin: "from_existing",
      repo_path: null,
    });

    expect(res.mission_id).toBe("mission-3");
    expect(useThreadStore.getState().activeProjectId).toBe("p2");
    expect(useThreadStore.getState().activeThreadId).toBe("t-mission-3");
  });
});
