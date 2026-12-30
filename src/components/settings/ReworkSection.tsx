/**
 * Settings → Rework loop & shared exploration cache（迁移 044/045）。
 *
 * 三组东西：
 * 1. 返工闭环总开关 + 两层断路器预算（mission 级波次 / 单节点迭代）
 * 2. evaluator 低分是否自动开 defect
 * 3. 共享探查缓存开关 + 当前 mission 的缓存统计与手动清空
 *
 * 单独成 section 而不是塞进 DeveloperSection：那一节的定位是"agent 循环内部
 * 调试"，默认全关；这里两个开关默认**开着**，是正常交付路径的一部分，
 * 混在一起会让用户以为返工也是个调试特性。
 *
 * 所有开关保存即生效（与 DeveloperSection 同）——不做 dirty + Save 二段式，
 * 避免"改了但没保存，实际没生效"的危险幻觉。
 */
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands } from "../../ipc";
import type { ExplorationCacheStats } from "../../ipc/commands";
import { useTaskStore } from "../../stores/task-store";
import { HintTooltip } from "../ui";
import styles from "./LanguageSection.module.css";

/** 数字输入的 clamp 范围，与后端 config.rs 的 clamp 保持一致。 */
const WAVE_RANGE = { min: 0, max: 50 };
const ITERATION_RANGE = { min: 1, max: 10 };

const numberInputStyle: React.CSSProperties = {
  width: "88px",
  padding: "var(--space-2) var(--space-3)",
  background: "var(--color-bg-secondary)",
  border: "1px solid var(--color-border)",
  borderRadius: "var(--radius-md)",
  color: "var(--color-text-primary)",
  fontSize: "var(--text-sm)",
  fontFamily: "var(--font-mono)",
};

export function ReworkSection() {
  const { t } = useTranslation("settings");
  // 缓存是 per-mission 的，没有"全局缓存"这回事。用 MissionsView 当前选中的
  // mission 作为统计对象——用户刚从那边过来，心智上就是"这个 mission"。
  const selectedMissionId = useTaskStore((s) => s.selectedMissionId);

  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [autoEvaluator, setAutoEvaluator] = useState<boolean | null>(null);
  const [cacheEnabled, setCacheEnabled] = useState<boolean | null>(null);
  const [maxWaves, setMaxWaves] = useState<string>("");
  const [maxIterations, setMaxIterations] = useState<string>("");
  const [stats, setStats] = useState<ExplorationCacheStats | null>(null);
  const [clearing, setClearing] = useState(false);

  useEffect(() => {
    commands
      .getConfig()
      .then((c) => {
        setEnabled(c.enable_rework_loop);
        setAutoEvaluator(c.rework_auto_trigger_evaluator);
        setCacheEnabled(c.enable_exploration_cache);
        setMaxWaves(String(c.max_total_rework_waves));
        setMaxIterations(String(c.max_iterations_per_task));
      })
      .catch(() => {
        setEnabled(false);
        setAutoEvaluator(false);
        setCacheEnabled(false);
      });
  }, []);

  const loadStats = useCallback(() => {
    if (!selectedMissionId) {
      setStats(null);
      return;
    }
    commands
      .getExplorationCacheStats(selectedMissionId)
      .then(setStats)
      .catch(() => setStats(null));
  }, [selectedMissionId]);

  useEffect(() => {
    loadStats();
  }, [loadStats]);

  /** 乐观写 + 失败回滚，与 DeveloperSection 的开关一致。 */
  const toggle = useCallback(
    async (
      key: "enable_rework_loop" | "rework_auto_trigger_evaluator" | "enable_exploration_cache",
      next: boolean,
      apply: (v: boolean) => void,
    ) => {
      apply(next);
      try {
        await commands.updateConfig({ [key]: next });
      } catch (e) {
        console.error(`Failed to persist ${key}:`, e);
        apply(!next);
      }
    },
    [],
  );

  /**
   * 数字框在 blur 时才提交。
   *
   * 逐字符提交会在用户把 "5" 改成 "12" 的中途看到一个空字符串——那会被
   * 当成 0，把预算悄悄关掉。所以这里只在 blur 时解析，解析不出来就回滚到
   * 后端的当前值而不是写一个瞎猜的数。
   */
  const flushNumber = useCallback(
    async (
      key: "max_total_rework_waves" | "max_iterations_per_task",
      raw: string,
      range: { min: number; max: number },
      apply: (v: string) => void,
    ) => {
      const parsed = Number.parseInt(raw, 10);
      if (!Number.isFinite(parsed)) {
        const c = await commands.getConfig().catch(() => null);
        if (c) apply(String(c[key]));
        return;
      }
      const clamped = Math.min(range.max, Math.max(range.min, parsed));
      apply(String(clamped));
      try {
        await commands.updateConfig({ [key]: clamped });
      } catch (e) {
        console.error(`Failed to persist ${key}:`, e);
      }
    },
    [],
  );

  const handleClearCache = useCallback(async () => {
    if (!selectedMissionId) return;
    setClearing(true);
    try {
      await commands.clearExplorationCache(selectedMissionId);
      loadStats();
    } catch (e) {
      console.error("Failed to clear exploration cache:", e);
    } finally {
      setClearing(false);
    }
  }, [selectedMissionId, loadStats]);

  const segment = (
    value: boolean | null,
    onOff: () => void,
    onOn: () => void,
    offLabel: string,
    onLabel: string,
  ) => (
    <div className={styles.segment} role="radiogroup">
      <button
        role="radio"
        aria-checked={value === false}
        className={`${styles.option} ${value === false ? styles.optionActive : ""}`}
        onClick={onOff}
        disabled={value === null}
      >
        {offLabel}
      </button>
      <button
        role="radio"
        aria-checked={value === true}
        className={`${styles.option} ${value === true ? styles.optionActive : ""}`}
        onClick={onOn}
        disabled={value === null}
      >
        {onLabel}
      </button>
    </div>
  );

  return (
    <div className={styles.section} data-component="ReworkSection">
      <div className={styles.titleRow}>
        <h3 className={styles.title}>{t("reworkHeader")}</h3>
        <HintTooltip text={t("reworkIntro")} ariaLabel={t("reworkIntro")} />
      </div>

      <div className={styles.field}>
        <div className={styles.labelRow}>
          <label className={styles.label}>{t("reworkEnabledLabel")}</label>
          <HintTooltip text={t("reworkEnabledHint")} ariaLabel={t("reworkEnabledHint")} />
        </div>
        {segment(
          enabled,
          () => void toggle("enable_rework_loop", false, setEnabled),
          () => void toggle("enable_rework_loop", true, setEnabled),
          t("reworkEnabledOff"),
          t("reworkEnabledOn"),
        )}
      </div>

      <div className={styles.field}>
        <div className={styles.labelRow}>
          <label className={styles.label}>{t("maxWavesLabel")}</label>
          <HintTooltip text={t("maxWavesHint")} ariaLabel={t("maxWavesHint")} />
        </div>
        <input
          type="number"
          min={WAVE_RANGE.min}
          max={WAVE_RANGE.max}
          value={maxWaves}
          onChange={(e) => setMaxWaves(e.target.value)}
          onBlur={() =>
            void flushNumber("max_total_rework_waves", maxWaves, WAVE_RANGE, setMaxWaves)
          }
          disabled={enabled === null}
          style={numberInputStyle}
        />
      </div>

      <div className={styles.field}>
        <div className={styles.labelRow}>
          <label className={styles.label}>{t("maxIterationsLabel")}</label>
          <HintTooltip text={t("maxIterationsHint")} ariaLabel={t("maxIterationsHint")} />
        </div>
        <input
          type="number"
          min={ITERATION_RANGE.min}
          max={ITERATION_RANGE.max}
          value={maxIterations}
          onChange={(e) => setMaxIterations(e.target.value)}
          onBlur={() =>
            void flushNumber(
              "max_iterations_per_task",
              maxIterations,
              ITERATION_RANGE,
              setMaxIterations,
            )
          }
          disabled={enabled === null}
          style={numberInputStyle}
        />
      </div>

      <div className={styles.field}>
        <div className={styles.labelRow}>
          <label className={styles.label}>{t("autoEvaluatorLabel")}</label>
          <HintTooltip text={t("autoEvaluatorHint")} ariaLabel={t("autoEvaluatorHint")} />
        </div>
        {segment(
          autoEvaluator,
          () => void toggle("rework_auto_trigger_evaluator", false, setAutoEvaluator),
          () => void toggle("rework_auto_trigger_evaluator", true, setAutoEvaluator),
          t("autoEvaluatorOff"),
          t("autoEvaluatorOn"),
        )}
      </div>

      <div className={styles.field}>
        <div className={styles.labelRow}>
          <label className={styles.label}>{t("explorationCacheLabel")}</label>
          <HintTooltip text={t("explorationCacheHint")} ariaLabel={t("explorationCacheHint")} />
        </div>
        {segment(
          cacheEnabled,
          () => void toggle("enable_exploration_cache", false, setCacheEnabled),
          () => void toggle("enable_exploration_cache", true, setCacheEnabled),
          t("explorationCacheOff"),
          t("explorationCacheOn"),
        )}
      </div>

      <div className={styles.field}>
        <div className={styles.labelRow}>
          <label className={styles.label}>{t("cacheStatsLabel")}</label>
        </div>
        {!selectedMissionId ? (
          <p className={styles.intro}>{t("cacheStatsNoMission")}</p>
        ) : (
          <>
            <p className={styles.intro}>
              {t("cacheStatsBody", {
                total: stats?.totalEntries ?? 0,
                memos: stats?.toolMemos ?? 0,
                pitfalls: stats?.pitfalls ?? 0,
                facts: stats?.envFacts ?? 0,
                hits: stats?.totalHits ?? 0,
                kb: Math.round((stats?.bytesSaved ?? 0) / 1024),
              })}
            </p>
            <div className={styles.labelRow}>
              <button
                className={styles.option}
                style={{
                  border: "1px solid var(--color-border)",
                  borderRadius: "var(--radius-md)",
                }}
                onClick={() => void handleClearCache()}
                disabled={clearing || (stats?.totalEntries ?? 0) === 0}
                type="button"
              >
                {clearing ? t("clearingCache") : t("clearCache")}
              </button>
              <HintTooltip text={t("clearCacheHint")} ariaLabel={t("clearCacheHint")} />
            </div>
          </>
        )}
      </div>
    </div>
  );
}
