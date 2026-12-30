import "@testing-library/jest-dom/vitest";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MissionComposer } from "./MissionComposer";
import { commands } from "../../ipc";
import type { ProjectRow } from "../../ipc/commands";
import { useTaskStore } from "../../stores/task-store";
import { useThreadStore } from "../../stores/thread-store";
import { useUiStore } from "../../stores/ui-store";

const pickRepositoryDirectory = vi.hoisted(() => vi.fn());

vi.mock("../../ipc", () => ({
  commands: {
    listMissions: vi.fn().mockResolvedValue([]),
  },
}));

vi.mock("../../utils/open-repository", () => ({
  pickRepositoryDirectory,
  openRepositoryAsProject: vi.fn(),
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

let createMissionFromComposer: ReturnType<typeof vi.fn>;
let promoteThreadToMission: ReturnType<typeof vi.fn>;
let selectMission: ReturnType<typeof vi.fn>;

beforeEach(() => {
  vi.clearAllMocks();
  pickRepositoryDirectory.mockReset();
  createMissionFromComposer = vi.fn().mockResolvedValue({
    mission_id: "mission-1",
    thread_id: "thread-1",
    project_id: "p1",
    stage: "draft",
    title: "Add CSV export",
    repo_path: "/tmp/reporting-csv",
    repo_origin: "from_existing",
  });
  promoteThreadToMission = vi.fn().mockResolvedValue({
    mission_id: "mission-2",
    thread_id: "t-user",
    stage: "draft",
    title: "Promote",
  });
  selectMission = vi.fn();

  useUiStore.setState({
    activeView: "thread",
    missionComposerOpen: false,
    missionComposerPrompt: "",
    missionComposerThreadId: null,
  });
  useThreadStore.setState({
    projects: [project],
    activeProjectId: "p1",
    createMissionFromComposer,
    promoteThreadToMission,
  });
  useTaskStore.setState({
    missions: [],
    selectMission,
  });
  mockCommands.listMissions.mockResolvedValue([]);
});

describe("MissionComposer", () => {
  it("renders nothing when closed", () => {
    const { container } = render(<MissionComposer />);
    expect(container).toBeEmptyDOMElement();
  });

  it("creates a mission from the sidebar entry using current project repo", async () => {
    useUiStore.getState().openMissionComposer({ prompt: "Add CSV export" });
    render(<MissionComposer />);

    const textarea = screen.getByLabelText("Mission description");
    expect(textarea).toHaveValue("Add CSV export");
    expect(screen.getByRole("radio", { name: /current project/i })).toBeChecked();

    fireEvent.click(screen.getByRole("button", { name: "Create Mission" }));

    await waitFor(() => expect(createMissionFromComposer).toHaveBeenCalledTimes(1));
    expect(createMissionFromComposer).toHaveBeenCalledWith({
      project_id: "p1",
      prompt: "Add CSV export",
      title: null,
      repo_origin: "from_existing",
      repo_path: null,
    });
    await waitFor(() => expect(useUiStore.getState().activeView).toBe("missions"));
    expect(useUiStore.getState().missionComposerOpen).toBe(false);
    expect(selectMission).toHaveBeenCalledWith("mission-1");
    expect(mockCommands.listMissions).toHaveBeenCalled();
  });

  it("creates a from-scratch mission when scratch repo is selected", async () => {
    useUiStore.getState().openMissionComposer({ prompt: "New app" });
    render(<MissionComposer />);

    fireEvent.click(screen.getByRole("radio", { name: /start from scratch/i }));
    fireEvent.click(screen.getByRole("button", { name: "Create Mission" }));

    await waitFor(() => expect(createMissionFromComposer).toHaveBeenCalledTimes(1));
    expect(createMissionFromComposer).toHaveBeenCalledWith(
      expect.objectContaining({ repo_origin: "from_scratch", repo_path: null }),
    );
  });

  it("requires picking a directory when pick mode is selected", async () => {
    pickRepositoryDirectory.mockResolvedValue("/tmp/picked-repo");
    useUiStore.getState().openMissionComposer({ prompt: "Use another repo" });
    render(<MissionComposer />);

    fireEvent.click(screen.getByRole("radio", { name: /pick another directory/i }));
    const createBtn = screen.getByRole("button", { name: "Create Mission" });
    expect(createBtn).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Choose directory…" }));
    await waitFor(() => expect(screen.getByText("/tmp/picked-repo")).toBeInTheDocument());

    expect(createBtn).not.toBeDisabled();
    fireEvent.click(createBtn);

    await waitFor(() => expect(createMissionFromComposer).toHaveBeenCalledTimes(1));
    expect(createMissionFromComposer).toHaveBeenCalledWith(
      expect.objectContaining({ repo_origin: "from_existing", repo_path: "/tmp/picked-repo" }),
    );
  });

  it("promotes an existing thread and hides repo selection", async () => {
    useUiStore.getState().openMissionComposer({ prompt: "Turn into mission", threadId: "t-user" });
    render(<MissionComposer />);

    expect(screen.queryByText("Repository")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Create Mission" }));

    await waitFor(() => expect(promoteThreadToMission).toHaveBeenCalledTimes(1));
    expect(promoteThreadToMission).toHaveBeenCalledWith({
      thread_id: "t-user",
      prompt: "Turn into mission",
      title: null,
    });
    expect(createMissionFromComposer).not.toHaveBeenCalled();
    await waitFor(() => expect(useUiStore.getState().activeView).toBe("missions"));
  });

  it("disables submit when prompt is empty", () => {
    useUiStore.getState().openMissionComposer();
    render(<MissionComposer />);

    expect(screen.getByRole("button", { name: "Create Mission" })).toBeDisabled();
  });

  it("closes on Escape and on cancel", () => {
    useUiStore.getState().openMissionComposer({ prompt: "x" });
    const { unmount } = render(<MissionComposer />);

    fireEvent.keyDown(window, { key: "Escape" });
    expect(useUiStore.getState().missionComposerOpen).toBe(false);
    unmount();

    useUiStore.getState().openMissionComposer({ prompt: "x" });
    render(<MissionComposer />);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(useUiStore.getState().missionComposerOpen).toBe(false);
  });

  it("shows backend error and keeps dialog open when creation fails", async () => {
    createMissionFromComposer.mockRejectedValue(new Error("repo not found"));
    useUiStore.getState().openMissionComposer({ prompt: "Will fail" });
    render(<MissionComposer />);

    fireEvent.click(screen.getByRole("button", { name: "Create Mission" }));

    await waitFor(() => expect(screen.getByText(/repo not found/i)).toBeInTheDocument());
    expect(useUiStore.getState().missionComposerOpen).toBe(true);
    expect(useUiStore.getState().activeView).toBe("thread");
  });
});
