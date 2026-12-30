/**
 * Phase 2: 打开/注册本地仓库为 Project 的共享辅助函数。
 * 供 Titlebar ProjectSwitcher、ThreadView 空态与 MissionComposer 复用。
 */
import { open } from "@tauri-apps/plugin-dialog";
import type { ProjectRow } from "../ipc/commands";
import { useThreadStore } from "../stores/thread-store";

export async function pickRepositoryDirectory(title?: string): Promise<string | null> {
  const selected = await open({
    directory: true,
    multiple: false,
    title,
  });
  if (!selected) return null;
  return typeof selected === "string" ? selected : (selected[0] ?? null);
}

export async function openRepositoryAsProject(title?: string): Promise<ProjectRow | null> {
  const repoPath = await pickRepositoryDirectory(title);
  if (!repoPath) return null;
  return useThreadStore.getState().getOrCreateProjectForRepo({ repo_path: repoPath });
}
