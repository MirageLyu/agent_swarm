import "@testing-library/jest-dom/vitest";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MissionChatPanel } from "./MissionChatPanel";
import { commands, type ApprovalView } from "../../ipc/commands";
import { useApprovalStore } from "../../stores/approval-store";

type FollowupHandler = (p: {
  missionId: string;
  status: string;
  childMissionId: string | null;
  repoPath: string | null;
}) => void;
type ApprovalResolvedHandler = (p: {
  request_id: string;
  status: string;
  kind?: string;
  mission_id?: string;
}) => void;

const handlers = vi.hoisted(() => ({
  followup: null as FollowupHandler | null,
  approvalResolved: null as ApprovalResolvedHandler | null,
}));

vi.mock("../../ipc/commands", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../ipc/commands")>();
  return {
    ...actual,
    commands: {
      ...actual.commands,
      listChatMessages: vi.fn().mockResolvedValue([]),
      listPendingApprovals: vi.fn().mockResolvedValue([]),
      resolveApproval: vi.fn(),
      sendChatMessage: vi.fn(),
    },
  };
});

vi.mock("../../ipc/events", () => ({
  onChatStream: vi.fn().mockResolvedValue(() => {}),
  onFollowupProposed: vi.fn().mockResolvedValue(() => {}),
  onFollowupResolved: vi.fn().mockImplementation(async (cb: FollowupHandler) => {
    handlers.followup = cb;
    return () => {};
  }),
  onApprovalRequested: vi.fn().mockResolvedValue(() => {}),
  onApprovalResolved: vi.fn().mockImplementation(async (cb: ApprovalResolvedHandler) => {
    handlers.approvalResolved = cb;
    return () => {};
  }),
}));

const mockCommands = vi.mocked(commands);

function escalationApproval(): ApprovalView {
  return {
    id: "apr-esc-1",
    mission_id: "parent-1",
    kind: "escalation",
    agent_id: null,
    planner_session_id: null,
    chat_message_id: "msg-assistant-1",
    title: "Follow-up mission: Add xlsx export",
    payload: JSON.stringify({
      mission_id: "parent-1",
      chat_message_id: "msg-assistant-1",
      title: "Add xlsx export",
      rationale: "This touches a new dependency and several modules.",
      estimated_tasks: 4,
      request_summary: "Add an xlsx exporter alongside CSV.",
    }),
    reason: "This touches a new dependency and several modules.",
    context_summary: "Add an xlsx exporter alongside CSV.",
    status: "pending",
    decision_note: null,
    decided_by: null,
    resolved_at: null,
    expires_at: "2099-01-01T00:00:00Z",
    created_at: "2026-12-29T10:00:00Z",
  };
}

describe("MissionChatPanel unified escalation approvals", () => {
  beforeEach(async () => {
    vi.clearAllMocks();
    handlers.followup = null;
    handlers.approvalResolved = null;
    await useApprovalStore.getState().dispose();
    useApprovalStore.getState().reset();
    mockCommands.listChatMessages.mockResolvedValue([]);
    mockCommands.listPendingApprovals.mockResolvedValue([]);
  });

  it("derives the pending proposal from the shared approval queue and approves through resolveApproval", async () => {
    mockCommands.listPendingApprovals.mockResolvedValue([escalationApproval()]);
    mockCommands.resolveApproval.mockResolvedValue({
      delivered: false,
      final_status: "approved",
      kind: "escalation",
      mission_id: "parent-1",
      child_mission_id: "child-1",
      repo_path: "/tmp/repo",
    });
    const onFollowupCreated = vi.fn();

    render(
      <MissionChatPanel missionId="parent-1" enabled onFollowupCreated={onFollowupCreated} />,
    );

    expect(await screen.findByText("Escalate to a follow-up mission?")).toBeInTheDocument();
    expect(screen.getByText("Add xlsx export")).toBeInTheDocument();
    expect(screen.getByText("This touches a new dependency and several modules.")).toBeInTheDocument();
    expect(screen.getByRole("textbox")).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Yes, plan it as a new mission" }));

    await waitFor(() =>
      expect(mockCommands.resolveApproval).toHaveBeenCalledWith({
        request_id: "apr-esc-1",
        decision: "approved",
        note: null,
      }),
    );
    await waitFor(() =>
      expect(onFollowupCreated).toHaveBeenCalledWith("child-1", "/tmp/repo"),
    );
    expect(useApprovalStore.getState().items).toHaveLength(0);
  });

  it("rejecting through resolveApproval enables force-direct mode", async () => {
    mockCommands.listPendingApprovals.mockResolvedValue([escalationApproval()]);
    mockCommands.resolveApproval.mockResolvedValue({
      delivered: false,
      final_status: "rejected",
      kind: "escalation",
      mission_id: "parent-1",
      child_mission_id: null,
      repo_path: null,
    });

    render(<MissionChatPanel missionId="parent-1" enabled />);

    fireEvent.click(await screen.findByRole("button", { name: "No, just do it directly" }));

    await waitFor(() =>
      expect(mockCommands.resolveApproval).toHaveBeenCalledWith({
        request_id: "apr-esc-1",
        decision: "rejected",
        note: null,
      }),
    );
    expect(await screen.findByText("direct mode")).toBeInTheDocument();
    expect(screen.getByRole("textbox")).not.toBeDisabled();
  });

  it("syncs when the escalation is resolved from another surface", async () => {
    mockCommands.listPendingApprovals.mockResolvedValue([escalationApproval()]);

    render(<MissionChatPanel missionId="parent-1" enabled />);
    expect(await screen.findByText("Escalate to a follow-up mission?")).toBeInTheDocument();
    await waitFor(() => expect(handlers.approvalResolved).not.toBeNull());

    act(() => {
      handlers.approvalResolved?.({
        request_id: "apr-esc-1",
        status: "approved",
        kind: "escalation",
        mission_id: "parent-1",
      });
    });

    await waitFor(() =>
      expect(screen.queryByText("Escalate to a follow-up mission?")).not.toBeInTheDocument(),
    );
    expect(screen.getByRole("textbox")).not.toBeDisabled();
  });

  it("navigates to the child mission when followup-resolved arrives from another panel", async () => {
    mockCommands.listPendingApprovals.mockResolvedValue([escalationApproval()]);
    const onFollowupCreated = vi.fn();

    render(
      <MissionChatPanel missionId="parent-1" enabled onFollowupCreated={onFollowupCreated} />,
    );
    expect(await screen.findByText("Escalate to a follow-up mission?")).toBeInTheDocument();
    await waitFor(() => expect(handlers.followup).not.toBeNull());

    act(() => {
      handlers.followup?.({
        missionId: "parent-1",
        status: "approved",
        childMissionId: "child-9",
        repoPath: "/tmp/other",
      });
    });

    await waitFor(() =>
      expect(onFollowupCreated).toHaveBeenCalledWith("child-9", "/tmp/other"),
    );
  });
});
