import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import * as Dialog from "@radix-ui/react-dialog";
import type { DefectSeverity } from "../../ipc/commands";
import { commands } from "../../ipc";
import { Button } from "../ui";
import styles from "./ReworkRequestDialog.module.css";

/**
 * 只要 id + title。
 *
 * 刻意不收整个 `TaskInfo`：Workspace 那边的调用方手里只有 `Agent`（有
 * `taskId` 和 agent 名，没有 TaskInfo），为此去 store 里反查一个完整 task
 * 纯属为了满足类型。`TaskInfo` 结构上兼容这个形状，两边都能直接传。
 */
export interface ReworkTargetRef {
  id: string;
  title: string;
}

interface ReworkRequestDialogProps {
  open: boolean;
  task: ReworkTargetRef | null;
  /**
   * 可选的目标候选集（含 `task` 本身）。给了两个以上就渲染一个下拉，让用户改投诉对象。
   *
   * 存在的理由：evaluator 在 B 的 diff 上标出的问题，未必是 B 的错——很可能
   * B 只是被上游 A 的错误产出逼成这样。只能投诉 B 会把返工打在错误的节点上，
   * 跑一轮回来问题原样还在。调用方负责把 B 的祖先闭包一起传进来。
   */
  candidates?: ReworkTargetRef[];
  /** 预填理由/证据。用于从 evaluator 标注一键起草，用户仍可改。 */
  initialDescription?: string;
  initialEvidence?: string;
  /** 用于渲染 "This will use rework wave 3 of 5"。拿不到时不显示预算行。 */
  wavesUsed?: number;
  maxWaves?: number;
  onClose: () => void;
  /** 提交成功后回调，上层据此刷新 defect 列表。 */
  onSubmitted?: (defectId: string, deduplicated: boolean) => void;
}

const SEVERITIES: DefectSeverity[] = ["blocking", "major", "minor"];

/**
 * 人工返工通道的表单。
 *
 * 三件事必须在这个界面上说清楚，否则用户会误用：
 *   1. **它不是原地重跑。** 提交后该节点连同所有已跑过的下游会被克隆成新节点，
 *      旧的置灰留档。想原地重来请用 Agent 面板的 "Kill + Restart"。
 *   2. **它消耗预算。** 每次展开烧掉一个 wave，用完就再也不能自动返工了。
 *   3. **理由会被直接读给 agent。** 写"不对"没有任何信息量；写"factorial(0)
 *      返回 0，应该是 1"才有用。
 */
export function ReworkRequestDialog({
  open,
  task,
  candidates,
  initialDescription,
  initialEvidence,
  wavesUsed,
  maxWaves,
  onClose,
  onSubmitted,
}: ReworkRequestDialogProps) {
  const { t } = useTranslation("mission");
  const { t: tc } = useTranslation("common");
  const [targetId, setTargetId] = useState<string>("");
  const [description, setDescription] = useState("");
  const [evidence, setEvidence] = useState("");
  const [severity, setSeverity] = useState<DefectSeverity>("blocking");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // 每次打开都从空表单开始：上一次的理由留在框里，用户很容易直接提交，
  // 把 A 节点的问题描述提给 B 节点。
  useEffect(() => {
    if (open) {
      setTargetId(task?.id ?? "");
      setDescription(initialDescription ?? "");
      setEvidence(initialEvidence ?? "");
      setSeverity("blocking");
      setError(null);
      setSubmitting(false);
    }
    // 只认 open 的边沿。把 initial* 放进依赖里，调用方每渲染一次新字符串
    // 就会把用户正在编辑的内容冲掉。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const handleSubmit = useCallback(async () => {
    if (!targetId) return;
    const reason = description.trim();
    if (!reason) {
      setError(t("rework.reasonRequired"));
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      const res = await commands.requestTaskRework({
        taskId: targetId,
        description: reason,
        severity,
        evidence: evidence.trim() || undefined,
      });
      onSubmitted?.(res.defectId, res.deduplicated);
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }, [targetId, description, evidence, severity, onSubmitted, onClose, t]);

  if (!task) return null;

  const picker = candidates && candidates.length > 1 ? candidates : null;
  const targetTitle = picker?.find((c) => c.id === targetId)?.title ?? task.title;
  const budgetKnown = maxWaves !== undefined && maxWaves > 0;
  const nextWave = (wavesUsed ?? 0) + 1;
  const exhausted = budgetKnown && (wavesUsed ?? 0) >= maxWaves;

  return (
    <Dialog.Root open={open} onOpenChange={(v) => !v && onClose()}>
      <Dialog.Portal>
        <Dialog.Overlay className={styles.overlay} />
        <Dialog.Content className={styles.content} data-component="ReworkRequestDialog">
          <Dialog.Title className={styles.title}>{t("rework.title")}</Dialog.Title>
          <Dialog.Description className={styles.description}>
            {t("rework.description", { title: targetTitle })}
          </Dialog.Description>

          <p className={styles.cascadeNote}>{t("rework.cascadeNote")}</p>

          {picker && (
            <>
              <label className={styles.label} htmlFor="rework-target">
                {t("rework.targetLabel")}
              </label>
              <select
                id="rework-target"
                className={styles.select}
                value={targetId}
                onChange={(e) => setTargetId(e.target.value)}
              >
                {picker.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.id === task.id ? t("rework.targetSelf", { title: c.title }) : c.title}
                  </option>
                ))}
              </select>
              <p className={styles.hint}>{t("rework.targetHint")}</p>
            </>
          )}

          <label className={styles.label} htmlFor="rework-reason">
            {t("rework.reasonLabel")}
          </label>
          <textarea
            id="rework-reason"
            className={styles.textarea}
            rows={4}
            value={description}
            placeholder={t("rework.reasonPlaceholder")}
            onChange={(e) => setDescription(e.target.value)}
            autoFocus
          />
          <p className={styles.hint}>{t("rework.reasonHint")}</p>

          <label className={styles.label} htmlFor="rework-evidence">
            {t("rework.evidenceLabel")}
          </label>
          <textarea
            id="rework-evidence"
            className={styles.textarea}
            rows={3}
            value={evidence}
            placeholder={t("rework.evidencePlaceholder")}
            onChange={(e) => setEvidence(e.target.value)}
          />

          <div className={styles.severityRow}>
            <span className={styles.label}>{t("rework.severityLabel")}</span>
            {SEVERITIES.map((s) => (
              <label key={s} className={styles.radioLabel}>
                <input
                  type="radio"
                  name="rework-severity"
                  value={s}
                  checked={severity === s}
                  onChange={() => setSeverity(s)}
                />
                {t(`rework.severity.${s}`)}
              </label>
            ))}
          </div>
          {severity === "minor" && (
            // minor 只记录不展开——这是自动通道的既定规则，人工通道同样适用。
            // 不在这里说清楚，用户会以为提交了却什么都没发生。
            <p className={styles.hint}>{t("rework.minorNote")}</p>
          )}

          {budgetKnown && (
            <p className={exhausted ? styles.budgetDanger : styles.budget}>
              {exhausted
                ? t("rework.budgetExhausted", { max: maxWaves })
                : t("rework.budgetNote", { next: nextWave, max: maxWaves })}
            </p>
          )}

          {error && <p className={styles.error}>{error}</p>}

          <div className={styles.actions}>
            <Button variant="secondary" size="sm" onClick={onClose} disabled={submitting}>
              {tc("cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              onClick={handleSubmit}
              disabled={submitting || !description.trim()}
            >
              {submitting ? t("rework.submitting") : t("rework.submit")}
            </Button>
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
