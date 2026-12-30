import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands, onEvaluationComplete } from "../ipc";
import type {
  MissionInfo,
  MissionAgentInfo,
  DiffFile,
  ReviewAction,
  EvaluationResult,
  AnnotationInfo,
} from "../ipc";
import type { TaskInfo, DependencyInfo } from "../ipc/commands";
import { AgentReviewTabs } from "../components/review/AgentReviewTabs";
import { DiffFileTree } from "../components/review/DiffFileTree";
import { DiffViewer } from "../components/review/DiffViewer";
import { ReviewActionBar } from "../components/review/ReviewActionBar";
import { ReviewFilterBar, type ReviewFilter } from "../components/review/ReviewFilterBar";
import { EvalSummaryBar } from "../components/review/EvalSummaryBar";
import { ReworkRequestDialog, type ReworkTargetRef } from "../components/mission/ReworkRequestDialog";
import { Toast } from "../components/ui";
import styles from "./ReviewView.module.css";

interface EvalBadge {
  score: number | null;
  evaluating: boolean;
}

function usePrefersDark(): boolean {
  const [dark, setDark] = useState(
    () => window.matchMedia("(prefers-color-scheme: dark)").matches,
  );
  useEffect(() => {
    const mql = window.matchMedia("(prefers-color-scheme: dark)");
    const handler = (e: MediaQueryListEvent) => setDark(e.matches);
    mql.addEventListener("change", handler);
    return () => mql.removeEventListener("change", handler);
  }, []);
  return dark;
}

interface ReviewViewProps {
  /** Phase 3: MissionWorkspace Review stage 绑定的 mission（单一上下文）。 */
  missionId?: string;
}

export function ReviewView({ missionId }: ReviewViewProps = {}) {
  const { t } = useTranslation("review");
  const prefersDark = usePrefersDark();

  const [missions, setMissions] = useState<MissionInfo[]>([]);
  const [selectedMissionId, setSelectedMissionId] = useState<string | null>(null);
  const [agents, setAgents] = useState<MissionAgentInfo[]>([]);
  const [selectedAgentId, setSelectedAgentId] = useState<string | null>(null);
  const [diffFiles, setDiffFiles] = useState<DiffFile[]>([]);
  const [selectedFilePath, setSelectedFilePath] = useState<string | null>(null);
  const [reviewStatuses, setReviewStatuses] = useState<Record<string, ReviewAction | null>>({});
  const [loadingDiff, setLoadingDiff] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reviewFilter, setReviewFilter] = useState<ReviewFilter>("all");
  const [toast, setToast] = useState<string | null>(null);

  // FM-11: Evaluator state
  const [evalResult, setEvalResult] = useState<EvaluationResult | null>(null);
  const [annotations, setAnnotations] = useState<AnnotationInfo[]>([]);
  const [fileScores, setFileScores] = useState<Record<string, number>>({});
  const [evalBadges, setEvalBadges] = useState<Record<string, EvalBadge>>({});
  const [evaluatingCurrent, setEvaluatingCurrent] = useState(false);

  // 返工闭环：把 evaluator 的一条标注变成一次返工请求需要 mission 的任务图——
  // 光有标注不够，还得知道被评审节点的祖先是谁，因为"B 的 diff 里的问题"
  // 常常根子在 A 上。图只在切 mission 时拉一次，标注渲染路径上不发 IPC。
  const [missionTasks, setMissionTasks] = useState<TaskInfo[]>([]);
  const [missionDeps, setMissionDeps] = useState<DependencyInfo[]>([]);
  const [reworkSeed, setReworkSeed] = useState<AnnotationInfo | null>(null);

  const selectedAgentIdRef = useRef(selectedAgentId);
  selectedAgentIdRef.current = selectedAgentId;

  // loadDiff 只依赖稳定回调；用 ref 读取最新 status，避免 evalBadges 每次变动
  // 都重建 loadDiff → 重跑 diff 拉取并顺手 setError(null) 吞掉评估触发错误。
  const evalBadgesRef = useRef(evalBadges);
  evalBadgesRef.current = evalBadges;

  const docTheme = document.documentElement.getAttribute("data-theme");
  const editorTheme: "light" | "dark" =
    docTheme === "dark" ? "dark" : docTheme === "light" ? "light" : prefersDark ? "dark" : "light";

  useEffect(() => {
    commands.listMissions().then((list) => {
      // Phase 3: failed mission 也必须可进入 Review（会审失败现场 / 发起 rework）。
      const reviewable = list.filter(
        (m) =>
          (m.status === "running" || m.status === "completed" || m.status === "failed") &&
          (!missionId || m.id === missionId),
      );
      setMissions(reviewable);
      if (missionId) {
        setSelectedMissionId(missionId);
      } else if (reviewable.length > 0 && !selectedMissionId) {
        setSelectedMissionId(reviewable[0].id);
      }
    });
  }, [missionId, selectedMissionId]);

  // Load agents + batch-fetch their eval badges
  useEffect(() => {
    if (!selectedMissionId) {
      setAgents([]);
      setSelectedAgentId(null);
      return;
    }

    commands.listAgentsByMission(selectedMissionId).then(async (list) => {
      setAgents(list);
      if (list.length > 0) {
        setSelectedAgentId(list[0].id);
      } else {
        setSelectedAgentId(null);
      }
      setDiffFiles([]);
      setSelectedFilePath(null);

      // Batch-load eval badges for all agents
      const badges: Record<string, EvalBadge> = {};
      for (const agent of list) {
        try {
          const r = await commands.getEvaluationResult(agent.id);
          badges[agent.id] = {
            score: r?.overall_score ?? null,
            evaluating: false,
          };
        } catch {
          badges[agent.id] = { score: null, evaluating: false };
        }
      }
      setEvalBadges(badges);
    });
  }, [selectedMissionId]);

  // 返工目标候选：被评审节点 + 它的全部祖先。切 mission 时拉一次。
  useEffect(() => {
    if (!selectedMissionId) {
      setMissionTasks([]);
      setMissionDeps([]);
      return;
    }
    let cancelled = false;
    commands
      .getMissionDetail(selectedMissionId)
      .then((d) => {
        if (cancelled) return;
        setMissionTasks(d.tasks);
        setMissionDeps(d.dependencies);
      })
      .catch(() => {
        // 拿不到图就退化成"没有返工入口"，而不是弹一个点了会报错的按钮。
        if (cancelled) return;
        setMissionTasks([]);
        setMissionDeps([]);
      });
    return () => {
      cancelled = true;
    };
  }, [selectedMissionId]);

  // Listen for evaluation-complete events (all agents, not just selected)
  useEffect(() => {
    const unlisten = onEvaluationComplete((payload) => {
      // Update badge for that agent
      setEvalBadges((prev) => ({
        ...prev,
        [payload.agent_id]: { score: payload.overall_score, evaluating: false },
      }));

      // If this is the currently selected agent, refresh its details
      if (payload.agent_id === selectedAgentIdRef.current) {
        setEvaluatingCurrent(false);
        loadEvaluation(payload.agent_id);
      }
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  const loadEvaluation = useCallback(async (agentId: string) => {
    try {
      const result = await commands.getEvaluationResult(agentId);
      setEvalResult(result);

      if (result) {
        const anns = await commands.getAnnotations({ agent_id: agentId });
        setAnnotations(anns);

        const scores: Record<string, number> = {};
        const fileAnnotations = new Map<string, AnnotationInfo[]>();
        for (const ann of anns) {
          const existing = fileAnnotations.get(ann.file_path) ?? [];
          existing.push(ann);
          fileAnnotations.set(ann.file_path, existing);
        }

        for (const [filePath, fileAnns] of fileAnnotations) {
          const errorCount = fileAnns.filter((a) => a.severity === "error").length;
          const warningCount = fileAnns.filter((a) => a.severity === "warning").length;
          const penalty = errorCount * 2 + warningCount * 0.5;
          scores[filePath] = Math.max(0, Math.min(10, result.overall_score - penalty));
        }

        setFileScores(scores);
      } else {
        setAnnotations([]);
        setFileScores({});
      }
    } catch {
      setEvalResult(null);
      setAnnotations([]);
      setFileScores({});
    }
  }, []);

  const loadDiff = useCallback(async (agentId: string) => {
    setLoadingDiff(true);
    setError(null);
    try {
      const resp = await commands.getAgentDiff(agentId);
      setDiffFiles(resp.files);
      setReviewStatuses((prev) => ({ ...prev, [agentId]: resp.review_status }));
      if (resp.files.length > 0) {
        setSelectedFilePath(resp.files[0].path);
      } else {
        setSelectedFilePath(null);
      }
    } catch (e) {
      setError(String(e));
      setDiffFiles([]);
      setSelectedFilePath(null);
    } finally {
      setLoadingDiff(false);
    }

    await loadEvaluation(agentId);

    // Check if badge shows evaluating for this agent
    setEvaluatingCurrent((prev) => {
      const badge = evalBadgesRef.current[agentId];
      return badge?.evaluating ?? prev;
    });
  }, [loadEvaluation]);

  useEffect(() => {
    if (selectedAgentId) {
      loadDiff(selectedAgentId);
    }
  }, [selectedAgentId, loadDiff]);

  const handleTriggerEvaluation = useCallback(async () => {
    if (!selectedAgentId) return;
    setEvaluatingCurrent(true);
    setEvalBadges((prev) => ({
      ...prev,
      [selectedAgentId]: { score: null, evaluating: true },
    }));
    try {
      await commands.triggerEvaluation(selectedAgentId);
    } catch (e) {
      setError(String(e));
      setEvaluatingCurrent(false);
      setEvalBadges((prev) => ({
        ...prev,
        [selectedAgentId]: { score: null, evaluating: false },
      }));
    }
  }, [selectedAgentId]);

  const handleReviewAction = useCallback(
    async (action: ReviewAction, comment?: string) => {
      if (!selectedAgentId) return;
      try {
        await commands.submitReviewAction({
          agent_id: selectedAgentId,
          action,
          comment,
        });
        setReviewStatuses((prev) => ({ ...prev, [selectedAgentId]: action }));
      } catch (e) {
        setError(String(e));
      }
    },
    [selectedAgentId],
  );

  const handleApproveAll = useCallback(async () => {
    if (!selectedMissionId) return;
    for (const agent of agents) {
      if (reviewStatuses[agent.id] !== "approved") {
        try {
          await commands.submitReviewAction({
            agent_id: agent.id,
            action: "approved",
          });
          setReviewStatuses((prev) => ({ ...prev, [agent.id]: "approved" }));
        } catch (e) {
          console.warn("[review] approve failed for agent", agent.id, e);
        }
      }
    }
  }, [selectedMissionId, agents, reviewStatuses]);

  const handleDismissToast = useCallback(() => setToast(null), []);

  const handleAnnotationStatusChange = useCallback(
    (id: string, newStatus: string) => {
      setAnnotations((prev) =>
        prev.map((a) => (a.id === id ? { ...a, status: newStatus as AnnotationInfo["status"] } : a)),
      );
      if (selectedAgentId) {
        commands.getEvaluationResult(selectedAgentId).then((r) => setEvalResult(r));
      }
    },
    [selectedAgentId],
  );

  const filteredAgents = agents.filter((a) => {
    if (reviewFilter === "all") return true;
    if (reviewFilter === "needs_review") return reviewStatuses[a.id] !== "approved";
    if (reviewFilter === "approved") return reviewStatuses[a.id] === "approved";
    return true;
  });

  const selectedFile = diffFiles.find((f) => f.path === selectedFilePath) ?? null;
  const fileAnnotations = selectedFilePath
    ? annotations.filter((a) => a.file_path === selectedFilePath)
    : [];
  const currentFileScore = selectedFilePath ? (fileScores[selectedFilePath] ?? null) : null;

  const selectedAgent = agents.find((a) => a.id === selectedAgentId);
  const canTriggerEval =
    selectedAgent?.status === "completed" && !evalResult && !evaluatingCurrent;

  /**
   * 被评审节点 + 它的祖先闭包，去掉后端必然拒绝的两类：已被 supersede 的
   * 旧版本，和还没跑过的 `pending`。
   *
   * 只给祖先、不给全 mission：投诉一个与本次 diff 毫无因果关系的节点没有意义，
   * 而一个 30 节点的 mission 全塞进下拉框会让人随手选错。
   */
  const reworkCandidates = useMemo<ReworkTargetRef[]>(() => {
    const selfId = selectedAgent?.task_id;
    if (!selfId) return [];
    const parents = new Map<string, string[]>();
    for (const d of missionDeps) {
      const list = parents.get(d.task_id);
      if (list) list.push(d.depends_on);
      else parents.set(d.task_id, [d.depends_on]);
    }
    // BFS 上溯。visited 兼作防环护栏——图理论上无环，但前端拿到的是快照，
    // 不值得为一次下拉框渲染赌上一个死循环。
    const closure: string[] = [];
    const visited = new Set<string>([selfId]);
    const queue = [selfId];
    while (queue.length > 0) {
      const id = queue.shift()!;
      closure.push(id);
      for (const p of parents.get(id) ?? []) {
        if (visited.has(p)) continue;
        visited.add(p);
        queue.push(p);
      }
    }
    const byId = new Map(missionTasks.map((t) => [t.id, t]));
    return closure
      .map((id) => byId.get(id))
      .filter((t): t is TaskInfo => !!t && !t.superseded_by && t.status !== "pending")
      .map((t) => ({ id: t.id, title: t.title }));
  }, [selectedAgent?.task_id, missionTasks, missionDeps]);

  const reworkTarget = reworkCandidates[0] ?? null;

  /**
   * 用标注内容起草一份返工请求。
   *
   * 预填而不是直接提交：`file:line` + evaluator 原话构成的是**证据**，不是
   * 返工理由。理由得由人写——"这里应该用 checked 加法"比"evaluator 说这行
   * 有问题"对下一轮 agent 有用得多，而只有人知道前者。
   */
  const handleAnnotationRework = useCallback((ann: AnnotationInfo) => {
    setReworkSeed(ann);
  }, []);

  if (missions.length === 0) {
    return (
      <div className={styles.container} data-component="ReviewView">
        <div className={styles.header}>
          <span className={styles.headerTitle}>{t("header.title")}</span>
        </div>
        <div className={styles.emptyState}>
          <svg className={styles.emptyIcon} viewBox="0 0 48 48" fill="none">
            <path
              d="M12 24L20 32L36 16"
              stroke="currentColor"
              strokeWidth="3"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
          <span className={styles.emptyText}>{t("header.noMissions")}</span>
        </div>
      </div>
    );
  }

  return (
    <div className={styles.container} data-component="ReviewView">
      <div className={styles.header}>
        <span className={styles.headerTitle}>{t("header.title")}</span>
        <select
          className={styles.missionSelect}
          value={selectedMissionId ?? ""}
          onChange={(e) => setSelectedMissionId(e.target.value || null)}
        >
          {missions.map((m) => (
            <option key={m.id} value={m.id}>
              {m.title} ({m.status})
            </option>
          ))}
        </select>
      </div>

      {(evalResult || evaluatingCurrent || canTriggerEval) && (
        <EvalSummaryBar
          result={evalResult}
          evaluating={evaluatingCurrent}
          onTrigger={handleTriggerEvaluation}
          canTrigger={canTriggerEval}
        />
      )}

      <ReviewFilterBar
        filter={reviewFilter}
        onFilterChange={setReviewFilter}
        agents={agents}
        reviewStatuses={reviewStatuses}
        totalFiles={diffFiles.length}
        onApproveAll={handleApproveAll}
      />

      <div className={styles.body}>
        <AgentReviewTabs
          agents={filteredAgents}
          selectedAgentId={selectedAgentId}
          reviewStatuses={reviewStatuses}
          evalBadges={evalBadges}
          onSelect={setSelectedAgentId}
        />

        {error && (
          <div className={styles.loading} style={{ color: "var(--color-error)" }}>
            {error}
          </div>
        )}

        {loadingDiff ? (
          <div className={styles.loading}>{t("diff.loading")}</div>
        ) : agents.length === 0 ? (
          <div className={styles.emptyState}>
            <span className={styles.emptyText}>{t("diff.noAgents")}</span>
          </div>
        ) : (
          <div className={styles.diffArea}>
            <DiffFileTree
              files={diffFiles}
              selectedPath={selectedFilePath}
              onSelect={setSelectedFilePath}
              fileScores={fileScores}
              groupLabel={selectedAgent?.name}
            />
            <DiffViewer
              file={selectedFile}
              theme={editorTheme}
              annotations={fileAnnotations}
              fileScore={currentFileScore}
              onAnnotationStatusChange={handleAnnotationStatusChange}
              onRequestRework={reworkTarget ? handleAnnotationRework : undefined}
            />
          </div>
        )}

        {selectedAgentId && (
          <ReviewActionBar
            currentStatus={reviewStatuses[selectedAgentId] ?? null}
            disabled={loadingDiff || diffFiles.length === 0}
            onAction={handleReviewAction}
          />
        )}
      </div>

      <Toast
        message={toast ?? ""}
        visible={toast !== null}
        onDismiss={handleDismissToast}
      />

      {/* 默认投诉被评审节点本身；下拉里可以改投它的任一祖先。
          证据栏预填 `file:line` + evaluator 原话——这部分复述没有信息增量，
          让用户手抄一遍只会让他们干脆不填。 */}
      <ReworkRequestDialog
        open={reworkSeed !== null}
        task={reworkTarget}
        candidates={reworkCandidates}
        initialEvidence={
          reworkSeed
            ? `${reworkSeed.file_path}:${reworkSeed.line_number}\n${reworkSeed.message}${
                reworkSeed.suggestion ? `\n\n${reworkSeed.suggestion}` : ""
              }`
            : undefined
        }
        onClose={() => setReworkSeed(null)}
        onSubmitted={() => setToast(t("annotation.reworkFiled"))}
      />
    </div>
  );
}
