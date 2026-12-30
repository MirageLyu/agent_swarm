/**
 * CodeAgentCLI Desktop Phase 2: Mission Composer 弹层（wireframes.md §3）。
 *
 * 两条入口：
 * - 侧栏 “+ New Mission”：`createMissionFromComposer`，自动创建 Mission Thread；
 * - Thread “Promote to Mission”：`promoteThreadToMission`，`origin_thread_id` = 当前 Thread。
 *
 * Phase 2 只负责把 Mission 创建为 draft 并落到 Mission 视图；Quick Plan / Preflight 的
 * 阶段式工作区在 Phase 3 接入。
 */
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands } from "../../ipc";
import { formatBackendError } from "../../i18n/format-error";
import { useTaskStore } from "../../stores/task-store";
import { useThreadStore } from "../../stores/thread-store";
import { useUiStore } from "../../stores/ui-store";
import { pickRepositoryDirectory } from "../../utils/open-repository";
import { Button } from "../ui";
import styles from "./MissionComposer.module.css";

type RepoMode = "existing" | "scratch" | "pick";

const MAX_PROMPT_CHARS = 2000;

export function MissionComposer() {
  const { t } = useTranslation("thread");
  const { t: tc } = useTranslation("common");
  const { t: tn } = useTranslation("nav");

  const open = useUiStore((s) => s.missionComposerOpen);
  const initialPrompt = useUiStore((s) => s.missionComposerPrompt);
  const fromThreadId = useUiStore((s) => s.missionComposerThreadId);
  const closeMissionComposer = useUiStore((s) => s.closeMissionComposer);
  const setActiveView = useUiStore((s) => s.setActiveView);

  const activeProjectId = useThreadStore((s) => s.activeProjectId);
  const projects = useThreadStore((s) => s.projects);
  const promoteThreadToMission = useThreadStore((s) => s.promoteThreadToMission);
  const createMissionFromComposer = useThreadStore((s) => s.createMissionFromComposer);

  const setMissions = useTaskStore((s) => s.setMissions);
  const selectMission = useTaskStore((s) => s.selectMission);

  const [prompt, setPrompt] = useState("");
  const [repoMode, setRepoMode] = useState<RepoMode>("existing");
  const [repoPath, setRepoPath] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const activeProject = projects.find((project) => project.id === activeProjectId) ?? null;
  const fromThread = Boolean(fromThreadId);
  const existingRepoAvailable = Boolean(activeProject?.repo_path?.trim());

  useEffect(() => {
    if (!open) return;
    setPrompt(initialPrompt.slice(0, MAX_PROMPT_CHARS));
    setRepoMode("existing");
    setRepoPath(null);
    setSubmitting(false);
    setError(null);
  }, [open, initialPrompt, fromThreadId]);

  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !submitting) {
        e.preventDefault();
        closeMissionComposer();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [open, submitting, closeMissionComposer]);

  const refreshMissions = useCallback(async () => {
    try {
      const list = await commands.listMissions();
      setMissions(list);
    } catch {
      // 刷新失败不阻塞导航：MissionsView 挂载后会重新拉取
    }
  }, [setMissions]);

  const handlePickDirectory = useCallback(async () => {
    try {
      const picked = await pickRepositoryDirectory(t("composer.pickDirectory"));
      if (picked) {
        setRepoPath(picked);
        setError(null);
      }
    } catch {
      // 取消选择：保持当前状态
    }
  }, [t]);

  const handleSubmit = useCallback(async () => {
    const trimmed = prompt.trim();
    if (!trimmed) {
      setError(t("composer.errorEmpty"));
      return;
    }
    if (!fromThread && !activeProjectId) {
      setError(t("composer.needProject"));
      return;
    }
    if (!fromThread && repoMode === "pick" && !repoPath) {
      setError(t("composer.errorPickDirectory"));
      return;
    }

    setSubmitting(true);
    setError(null);
    try {
      let missionId: string;
      if (fromThread && fromThreadId) {
        const res = await promoteThreadToMission({
          thread_id: fromThreadId,
          prompt: trimmed,
          title: null,
        });
        missionId = res.mission_id;
      } else if (activeProjectId) {
        const res = await createMissionFromComposer({
          project_id: activeProjectId,
          prompt: trimmed,
          title: null,
          repo_origin: repoMode === "scratch" ? "from_scratch" : "from_existing",
          repo_path: repoMode === "pick" ? repoPath : null,
        });
        missionId = res.mission_id;
      } else {
        return;
      }
      await refreshMissions();
      selectMission(missionId);
      closeMissionComposer();
      setActiveView("missions");
    } catch (err) {
      setError(formatBackendError(err));
    } finally {
      setSubmitting(false);
    }
  }, [
    prompt,
    fromThread,
    fromThreadId,
    activeProjectId,
    repoMode,
    repoPath,
    promoteThreadToMission,
    createMissionFromComposer,
    refreshMissions,
    selectMission,
    closeMissionComposer,
    setActiveView,
    t,
  ]);

  if (!open) return null;

  const canSubmit =
    !submitting &&
    prompt.trim().length > 0 &&
    (fromThread ||
      (Boolean(activeProjectId) && (repoMode !== "pick" || Boolean(repoPath))));

  return (
    <>
      <div
        className={styles.overlay}
        onClick={() => {
          if (!submitting) closeMissionComposer();
        }}
      />
      <div
        className={styles.dialog}
        role="dialog"
        aria-modal="true"
        aria-label={t("composer.title")}
        data-component="MissionComposer"
      >
        <h2 className={styles.title}>{t("composer.title")}</h2>
        <p className={styles.subtitle}>
          {fromThread ? t("composer.fromThreadHint") : t("composer.subtitle")}
        </p>

        <label className={styles.fieldLabel} htmlFor="mission-composer-prompt">
          {t("composer.descriptionLabel")}
        </label>
        <textarea
          id="mission-composer-prompt"
          className={styles.textarea}
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
          placeholder={t("composer.descriptionPlaceholder")}
          maxLength={MAX_PROMPT_CHARS}
          rows={5}
          autoFocus
          disabled={submitting}
        />
        <div className={styles.counter}>
          {prompt.length} / {MAX_PROMPT_CHARS}
        </div>

        {!fromThread && (
          <div className={styles.repoSection}>
            <div className={styles.fieldLabel}>{t("composer.repoSource")}</div>

            <label
              className={`${styles.repoOption} ${
                repoMode === "existing" ? styles.repoOptionActive : ""
              } ${!existingRepoAvailable ? styles.repoOptionDisabled : ""}`}
            >
              <input
                type="radio"
                name="mission-composer-repo"
                value="existing"
                checked={repoMode === "existing"}
                onChange={() => setRepoMode("existing")}
                disabled={!existingRepoAvailable || submitting}
              />
              <div className={styles.repoOptionText}>
                <span className={styles.repoOptionTitle}>
                  {t("composer.repoExisting", {
                    name: activeProject?.name ?? tn("noProject"),
                  })}
                </span>
                {activeProject?.repo_path && (
                  <span className={styles.repoOptionPath}>{activeProject.repo_path}</span>
                )}
              </div>
            </label>

            <label
              className={`${styles.repoOption} ${
                repoMode === "scratch" ? styles.repoOptionActive : ""
              }`}
            >
              <input
                type="radio"
                name="mission-composer-repo"
                value="scratch"
                checked={repoMode === "scratch"}
                onChange={() => setRepoMode("scratch")}
                disabled={submitting}
              />
              <div className={styles.repoOptionText}>
                <span className={styles.repoOptionTitle}>{t("composer.repoScratch")}</span>
              </div>
            </label>

            <label
              className={`${styles.repoOption} ${
                repoMode === "pick" ? styles.repoOptionActive : ""
              }`}
            >
              <input
                type="radio"
                name="mission-composer-repo"
                value="pick"
                checked={repoMode === "pick"}
                onChange={() => setRepoMode("pick")}
                disabled={submitting}
              />
              <div className={styles.repoOptionText}>
                <span className={styles.repoOptionTitle}>{t("composer.repoPick")}</span>
                {repoMode === "pick" && (
                  <span className={styles.repoOptionPath}>
                    {repoPath ?? t("composer.repoPickEmpty")}
                  </span>
                )}
              </div>
            </label>

            {repoMode === "pick" && (
              <div className={styles.pickRow}>
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() => void handlePickDirectory()}
                  disabled={submitting}
                >
                  {t("composer.pickDirectory")}
                </Button>
              </div>
            )}
          </div>
        )}

        {!activeProjectId && !fromThread && (
          <div className={styles.warning}>{t("composer.needProject")}</div>
        )}
        {error && <div className={styles.error}>{error}</div>}

        <div className={styles.actions}>
          <Button
            variant="ghost"
            onClick={() => closeMissionComposer()}
            disabled={submitting}
          >
            {tc("cancel")}
          </Button>
          <Button
            variant="primary"
            onClick={() => void handleSubmit()}
            disabled={!canSubmit}
          >
            {submitting ? t("composer.creating") : t("composer.create")}
          </Button>
        </div>
      </div>
    </>
  );
}
