import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { open } from "@tauri-apps/plugin-dialog";
import { useUiStore, type Theme } from "../stores/ui-store";
import { useThreadStore } from "../stores/thread-store";
import { useTaskStore } from "../stores/task-store";
import { TopBarMetrics } from "./TopBarMetrics";
import { ApprovalCenter } from "./approval";
import styles from "./Titlebar.module.css";

const themeIcons: Record<Theme, React.ReactNode> = {
  light: (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none">
      <circle cx="8" cy="8" r="3" stroke="currentColor" strokeWidth="1.5" />
      <path
        d="M8 1.5v1.5M8 13v1.5M1.5 8H3M13 8h1.5M3.3 3.3l1 1M11.7 11.7l1 1M3.3 12.7l1-1M11.7 4.3l1-1"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
      />
    </svg>
  ),
  dark: (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none">
      <path
        d="M13.5 9.5a5.5 5.5 0 01-7-7A5.5 5.5 0 1013.5 9.5z"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  ),
  system: (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none">
      <rect
        x="2"
        y="3"
        width="12"
        height="9"
        rx="1.5"
        stroke="currentColor"
        strokeWidth="1.5"
      />
      <path d="M6 14h4" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
    </svg>
  ),
};

/**
 * Phase 2: 项目切换器（wireframes.md §1 “Project ▾”）。
 * 列出已知 Project；末尾 “Open repository…” 通过目录选择器直接把仓库注册为 Project。
 */
function ProjectSwitcher() {
  const { t } = useTranslation("nav");
  const projects = useThreadStore((s) => s.projects);
  const activeProjectId = useThreadStore((s) => s.activeProjectId);
  const selectProject = useThreadStore((s) => s.selectProject);
  const getOrCreateProjectForRepo = useThreadStore((s) => s.getOrCreateProjectForRepo);
  const [menuOpen, setMenuOpen] = useState(false);
  const containerRef = useRef<HTMLDivElement>(null);

  const active = projects.find((p) => p.id === activeProjectId) ?? null;

  useEffect(() => {
    if (!menuOpen) return;
    const handleMouseDown = (e: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", handleMouseDown);
    return () => document.removeEventListener("mousedown", handleMouseDown);
  }, [menuOpen]);

  const handleOpenRepo = async () => {
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        title: t("openRepository"),
      });
      if (!selected) return;
      const repoPath = typeof selected === "string" ? selected : selected[0];
      if (!repoPath) return;
      await getOrCreateProjectForRepo({ repo_path: repoPath });
      setMenuOpen(false);
    } catch {
      // dialog 取消或 IPC 失败：保持当前项目不变
    }
  };

  return (
    <div className={styles.projectSwitcher} ref={containerRef}>
      <button
        className={styles.projectBtn}
        onClick={() => setMenuOpen((v) => !v)}
        title={active?.repo_path ?? t("openRepository")}
      >
        <span className={styles.projectBadge}>{active ? active.name.slice(0, 2).toUpperCase() : "—"}</span>
        <span className={styles.projectName}>{active ? active.name : t("noProject")}</span>
        <span className={styles.chevron}>▾</span>
      </button>
      {menuOpen && (
        <div className={styles.projectMenu} role="menu">
          {projects.map((project) => (
            <button
              key={project.id}
              className={`${styles.projectMenuItem} ${
                project.id === activeProjectId ? styles.projectMenuItemActive : ""
              }`}
              role="menuitem"
              onClick={() => {
                setMenuOpen(false);
                if (project.id !== activeProjectId) void selectProject(project.id);
              }}
            >
              <span className={styles.projectMenuName}>{project.name}</span>
              <span className={styles.projectMenuPath}>{project.repo_path}</span>
            </button>
          ))}
          {projects.length > 0 && <div className={styles.menuDivider} />}
          <button
            className={styles.projectMenuItem}
            role="menuitem"
            onClick={() => void handleOpenRepo()}
          >
            <span className={styles.projectMenuName}>+ {t("openRepository")}</span>
          </button>
        </div>
      )}
    </div>
  );
}

function useTitlebarTitle(): string {
  const { t } = useTranslation("nav");
  const activeView = useUiStore((s) => s.activeView);
  const activeThreadId = useThreadStore((s) => s.activeThreadId);
  const activeProjectId = useThreadStore((s) => s.activeProjectId);
  const threads = useThreadStore((s) =>
    s.activeProjectId ? s.threadsByProject[s.activeProjectId] : undefined,
  );
  const selectedMissionId = useTaskStore((s) => s.selectedMissionId);
  const missions = useTaskStore((s) => s.missions);

  if (activeView === "thread") {
    const thread = activeProjectId
      ? (threads ?? []).find((item) => item.id === activeThreadId)
      : undefined;
    return thread?.title ?? t("newThread");
  }
  if (activeView === "missions") {
    const mission = missions.find((m) => m.id === selectedMissionId);
    return mission ? `${t("mission")} · ${mission.title}` : t("missions");
  }
  return t(activeView, { defaultValue: "" });
}

export function Titlebar() {
  const { t } = useTranslation("nav");
  const activeView = useUiStore((s) => s.activeView);
  const theme = useUiStore((s) => s.theme);
  const setTheme = useUiStore((s) => s.setTheme);
  const setCommandPaletteOpen = useUiStore((s) => s.setCommandPaletteOpen);
  const title = useTitlebarTitle();

  // 把 activeView 直接当 i18n key（与 nav namespace 的 key 对齐）。
  // 未来加 view 时只需在 nav namespace 添加同名 key，无需改 Titlebar。
  const viewLabel = t(activeView, { defaultValue: "" });

  const cycleTheme = () => {
    const order: Theme[] = ["system", "light", "dark"];
    const next = order[(order.indexOf(theme) + 1) % order.length];
    setTheme(next);
  };

  return (
    <div className={styles.titlebar} data-tauri-drag-region data-component="Titlebar">
      <div className={styles.context} data-tauri-drag-region>
        <ProjectSwitcher />
        <span className={styles.separator}>/</span>
        <span className={styles.viewLabel}>{viewLabel}</span>
        <div className={styles.title} data-tauri-drag-region title={title}>
          {title}
        </div>
      </div>
      <div className={styles.spacer} data-tauri-drag-region />
      <TopBarMetrics />
      <div className={styles.actions}>
        <ApprovalCenter />
        <button className={styles.actionBtn} onClick={cycleTheme} title={`Theme: ${theme}`}>
          {themeIcons[theme]}
        </button>
        <button
          className={styles.actionBtn}
          title={`${t("commandPalette")} (⌘K)`}
          onClick={() => setCommandPaletteOpen(true)}
        >
          <svg width="16" height="16" viewBox="0 0 16 16" fill="none">
            <path
              d="M6.5 11.5a5 5 0 100-10 5 5 0 000 10zM14 14l-3.5-3.5"
              stroke="currentColor"
              strokeWidth="1.5"
              strokeLinecap="round"
            />
          </svg>
        </button>
      </div>
    </div>
  );
}
