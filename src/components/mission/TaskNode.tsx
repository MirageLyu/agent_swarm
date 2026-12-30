import { useMemo, useState, useRef, useEffect, useCallback } from "react";
import { useTranslation } from "react-i18next";
import type { TaskInfo } from "../../ipc/commands";
import type { NodeLayout, DefectOverlayMarker } from "./dag-layout";
import { NODE_WIDTH, NODE_HEIGHT } from "./dag-layout";
import { RoleBadge } from "./RoleBadge";
import { TaskNodeTooltip } from "./TaskNodeTooltip";
import { formatCostCompact } from "../../utils/cost-budget";
import {
  parseAdditionalSkills,
  parseConsumedArtifacts,
  parseProducedArtifacts,
} from "./task-meta";
import styles from "./TaskNode.module.css";

// mousemove hit-test 已经持续判定鼠标是否在 hover 范围内，grace 仅用于兜底
// （例如鼠标停在窗外不再 fire mousemove），所以可以短一点。
const TOOLTIP_CLOSE_GRACE_MS = 120;

interface TaskNodeProps {
  task: TaskInfo;
  layout: NodeLayout;
  onEdit: (task: TaskInfo) => void;
  onDelete: (taskId: string) => void;
  onSelect?: (taskId: string) => void;
  onAddDependency?: (taskId: string) => void;
  selected?: boolean;
  onDrag?: (taskId: string, dx: number, dy: number) => void;
  viewportScale?: number;
  /** 缩放到概览级时折叠次要信息，给标题和状态让位。 */
  compact?: boolean;
  onElevate?: (taskId: string | null) => void;
  /** FR-05.7: 该 task 的累计花费（USD）。undefined / 0 时不渲染费用标签。 */
  costUsd?: number;
  /** FR-05.7: agents.name（如 "Agent a1b2c3d4"）。拿不到时退回 agent id 前 6 位。 */
  agentName?: string;
  /** 返工闭环：打开 ReworkRequestDialog。未传则菜单里不出现该项。 */
  onRequestRework?: (task: TaskInfo) => void;
  /** 返工闭环：这个节点身上挂了几条 defect，由 `computeDefectOverlay` 算出。 */
  defectMarker?: DefectOverlayMarker;
}

const COMPLEXITY_COLORS: Record<string, string> = {
  low: "var(--color-success)",
  medium: "var(--color-warning)",
  high: "var(--color-error)",
};

const STATUS_ICONS: Record<string, string> = {
  pending: "\u25CB",
  ready: "\u25CE",
  running: "\u25D4",
  completed: "\u25CF",
  failed: "\u2716",
  cancelled: "\u2014",
};

export function TaskNode({ task, layout, onEdit, onDelete, onSelect, selected, onDrag, viewportScale, compact = false, onElevate, costUsd, agentName, onRequestRework, defectMarker }: TaskNodeProps) {
  const { t } = useTranslation("mission");
  const [menuOpen, setMenuOpen] = useState(false);
  const [dragging, setDragging] = useState(false);
  // tooltip anchor=null 表示关闭；非 null 时持有触发瞬间的 viewport DOMRect，
  // 配合 grace timer + portal 渲染让 tooltip 不被 SVG/容器 overflow 裁剪，
  // 且鼠标可移入 tooltip 滚动查看长内容。
  const [tooltipAnchor, setTooltipAnchor] = useState<DOMRect | null>(null);
  const tooltipCloseTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const nodeRef = useRef<HTMLDivElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const dragStartRef = useRef<{ x: number; y: number } | null>(null);
  const didDragRef = useRef(false);

  // FM-15 v2.2 (S4): rich semantics——只在需要时 parse，避免每次 render 反复 JSON.parse。
  const skills = useMemo(() => parseAdditionalSkills(task), [task]);
  const produced = useMemo(() => parseProducedArtifacts(task), [task]);
  const consumed = useMemo(() => parseConsumedArtifacts(task), [task]);

  // 返工闭环：被取代的节点只是审计留存，不再是权威版本。
  // 注意它的 `task.status` 保持原样（completed 仍是 completed）——图上"这节点
  // 跑完过没有"和"这节点还算不算数"是两个正交的问题，别把它们并成一个字段。
  const superseded = Boolean(task.superseded_by);
  const iteration = task.iteration ?? 1;
  // 只有跑过的节点才谈得上返工：pending 节点改依赖或直接编辑即可（不变式 I5）。
  const canRequestRework =
    Boolean(onRequestRework) && !superseded && task.status !== "pending";

  const cancelTooltipClose = useCallback(() => {
    if (tooltipCloseTimerRef.current) {
      clearTimeout(tooltipCloseTimerRef.current);
      tooltipCloseTimerRef.current = null;
    }
  }, []);

  const openTooltip = useCallback(() => {
    cancelTooltipClose();
    if (!nodeRef.current) return;
    setTooltipAnchor(nodeRef.current.getBoundingClientRect());
  }, [cancelTooltipClose]);

  const scheduleTooltipClose = useCallback(() => {
    cancelTooltipClose();
    tooltipCloseTimerRef.current = setTimeout(() => {
      setTooltipAnchor(null);
      tooltipCloseTimerRef.current = null;
    }, TOOLTIP_CLOSE_GRACE_MS);
  }, [cancelTooltipClose]);

  // 卸载时确保 timer 不泄漏。
  useEffect(() => {
    return () => {
      if (tooltipCloseTimerRef.current) clearTimeout(tooltipCloseTimerRef.current);
    };
  }, []);

  // hit-test 在 TaskNodeTooltip 内部进行（它对自己的 ref 100% 可靠），
  // 通过此回调实时上报鼠标是否仍在 hover 范围内（node ∪ tooltip 矩形）。
  // 不再依赖父级拿 portal 子节点 ref（forwardRef + useImperativeHandle 在
  // portal 跨边界场景下时机不可靠）。
  const handleHoverChange = useCallback(
    (inside: boolean) => {
      if (inside) {
        cancelTooltipClose();
      } else if (!tooltipCloseTimerRef.current) {
        scheduleTooltipClose();
      }
    },
    [cancelTooltipClose, scheduleTooltipClose],
  );

  useEffect(() => {
    if (!menuOpen) return;
    function handleClick(e: MouseEvent) {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setMenuOpen(false);
        onElevate?.(null);
      }
    }
    document.addEventListener("mousedown", handleClick);
    return () => document.removeEventListener("mousedown", handleClick);
  }, [menuOpen, onElevate]);

  const handlePointerDown = useCallback(
    (e: React.PointerEvent) => {
      if ((e.target as HTMLElement).closest(`.${styles.menuTrigger}`)) return;
      e.stopPropagation();
      dragStartRef.current = { x: e.clientX, y: e.clientY };
      didDragRef.current = false;
    },
    [],
  );

  const handlePointerMove = useCallback(
    (e: React.PointerEvent) => {
      if (!dragStartRef.current) return;
      const dx = e.clientX - dragStartRef.current.x;
      const dy = e.clientY - dragStartRef.current.y;
      if (!didDragRef.current && Math.abs(dx) + Math.abs(dy) > 3) {
        didDragRef.current = true;
        setDragging(true);
        nodeRef.current?.setPointerCapture(e.pointerId);
      }
      if (didDragRef.current && onDrag) {
        const scale = viewportScale ?? 1;
        const sdx = (e.clientX - dragStartRef.current.x) / scale;
        const sdy = (e.clientY - dragStartRef.current.y) / scale;
        dragStartRef.current = { x: e.clientX, y: e.clientY };
        onDrag(task.id, sdx, sdy);
      }
    },
    [onDrag, task.id, viewportScale],
  );

  const handlePointerUp = useCallback(
    (_e: React.PointerEvent) => {
      const wasDrag = didDragRef.current;
      dragStartRef.current = null;
      didDragRef.current = false;
      setDragging(false);
      if (!wasDrag) {
        onSelect?.(task.id);
      }
    },
    [onSelect, task.id],
  );

  const handleClick = useCallback((e: React.MouseEvent) => {
    e.stopPropagation();
  }, []);

  return (
    <foreignObject
      x={layout.x}
      y={layout.y}
      width={NODE_WIDTH}
      height={NODE_HEIGHT}
      overflow="visible"
      data-dag-node
    >
      <div
        ref={nodeRef}
        className={`${styles.node} ${selected ? styles.selected : ""} ${superseded ? styles.superseded : ""}`}
        data-status={task.status}
        data-kind={task.kind ?? "work"}
        data-superseded={superseded ? "true" : undefined}
        style={{ cursor: dragging ? "grabbing" : "default" }}
        onMouseEnter={() => {
          if (menuOpen) return;
          openTooltip();
          onElevate?.(task.id);
        }}
        onMouseLeave={() => {
          // schedule close 交给全局 mousemove hit-test 处理；这里只重置 elevate。
          if (!menuOpen) onElevate?.(null);
        }}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onClick={handleClick}
      >
        <div className={styles.header}>
          <span className={styles.status}>{STATUS_ICONS[task.status] ?? "\u25CB"}</span>
          {task.kind === "merge" && (
            // ◇ U+25C7 white diamond：与 Work 节点视觉一眼可辨。
            // 详见 docs/research/explicit-merge-node/proposal.md §3.3。
            <span className={styles.mergeBadge} title={t("taskNode.mergeNodeBadge")}>
              {"\u25C7"}
            </span>
          )}
          <span className={styles.title}>{task.title}</span>
          {iteration > 1 && (
            <span
              className={styles.iterationBadge}
              title={t("taskNode.iterationTooltip", { n: iteration })}
            >
              #{iteration}
            </span>
          )}
          {defectMarker && defectMarker.openCount > 0 && (
            <span
              className={styles.defectBadge}
              data-severity={defectMarker.topSeverity}
              title={t("taskNode.defectTooltip", { count: defectMarker.openCount })}
            >
              !{defectMarker.openCount > 1 ? defectMarker.openCount : ""}
            </span>
          )}
          {!compact && (
            <button
              className={styles.menuTrigger}
              type="button"
              onPointerDown={(e) => e.stopPropagation()}
              onPointerUp={(e) => e.stopPropagation()}
              onClick={(e) => {
                e.stopPropagation();
                setMenuOpen((v) => {
                  const next = !v;
                  if (next) onElevate?.(task.id);
                  else onElevate?.(null);
                  return next;
                });
                cancelTooltipClose();
                setTooltipAnchor(null);
              }}
            >
              ⋯
            </button>
          )}
        </div>
        {!compact && (
        <div className={styles.meta}>
          <RoleBadge role={task.role} compact />
          <span
            className={styles.complexity}
            style={{ color: COMPLEXITY_COLORS[task.complexity] }}
          >
            {task.complexity}
          </span>
          {produced.length > 0 && (
            <span
              className={styles.artifactPill}
              title={produced
                .map((a) => `${a.local_name} · ${a.artifact_type}`)
                .join("\n")}
            >
              {"\u2728"} {produced.length}
            </span>
          )}
          {/* FR-05.7: 右半区放"这个节点跑得怎么样"——谁在跑、烧了多少。
              节点只有 200px 宽，两者都靠 margin-left:auto 挤到右侧并各自截断。 */}
          <div className={styles.metaRight}>
            {task.assigned_agent_id && (
              <span
                className={styles.agentTag}
                title={agentName ?? task.assigned_agent_id}
              >
                {agentName ?? task.assigned_agent_id.substring(0, 6)}
              </span>
            )}
            {costUsd !== undefined && costUsd > 0 && (
              <span
                className={styles.costTag}
                title={t("taskNode.costTooltip", { cost: costUsd.toFixed(4) })}
              >
                {formatCostCompact(costUsd)}
              </span>
            )}
          </div>
        </div>
        )}

        {menuOpen && (
          <div
            className={styles.menu}
            ref={menuRef}
            onPointerDown={(e) => e.stopPropagation()}
            onPointerUp={(e) => e.stopPropagation()}
          >
            <button
              className={styles.menuItem}
              onClick={(e) => {
                e.stopPropagation();
                setMenuOpen(false);
                cancelTooltipClose();
                setTooltipAnchor(null);
                onEdit(task);
              }}
            >
              {t("taskNode.edit")}
            </button>
            {canRequestRework && (
              <button
                className={styles.menuItem}
                onClick={(e) => {
                  e.stopPropagation();
                  setMenuOpen(false);
                  cancelTooltipClose();
                  setTooltipAnchor(null);
                  onRequestRework?.(task);
                }}
                title={t("taskNode.requestReworkHint")}
              >
                {t("taskNode.requestRework")}
              </button>
            )}
            <button
              className={`${styles.menuItem} ${styles.menuDanger}`}
              onClick={(e) => {
                e.stopPropagation();
                setMenuOpen(false);
                cancelTooltipClose();
                setTooltipAnchor(null);
                onDelete(task.id);
              }}
            >
              {t("taskNode.delete")}
            </button>
          </div>
        )}
      </div>

      {tooltipAnchor && !menuOpen && (
        <TaskNodeTooltip anchor={tooltipAnchor} onHoverChange={handleHoverChange}>
          <div className={styles.tooltipHeader}>
            <RoleBadge role={task.role} />
            <p className={styles.tooltipTitle}>{task.title}</p>
          </div>
          <p className={styles.tooltipDesc}>{task.description || t("taskNode.noDescription")}</p>
          {task.kind === "merge" && task.merge_parents_json && (
            <p className={styles.tooltipExpected}>
              <span className={styles.tooltipLabel}>{t("taskNode.mergeParents")}</span>{" "}
              {(() => {
                try {
                  const parents = JSON.parse(task.merge_parents_json) as string[];
                  return parents
                    .map((p) => (p.length > 8 ? p.slice(0, 8) : p))
                    .join("  +  ");
                } catch {
                  return task.merge_parents_json;
                }
              })()}
            </p>
          )}
          {task.expected_output && (
            <p className={styles.tooltipExpected}>
              <span className={styles.tooltipLabel}>{t("taskNode.expected")}</span>{" "}
              {task.expected_output}
            </p>
          )}
          {(produced.length > 0 || consumed.length > 0 || skills.length > 0) && (
            <div className={styles.tooltipChips}>
              {produced.length > 0 && (
                <div className={styles.tooltipChipRow}>
                  <span className={styles.tooltipLabel}>{t("taskNode.produces")}</span>
                  {produced.map((a) => (
                    <span key={a.local_name} className={styles.chip}>
                      {a.local_name}
                      <span className={styles.chipMuted}>·{a.artifact_type}</span>
                    </span>
                  ))}
                </div>
              )}
              {consumed.length > 0 && (
                <div className={styles.tooltipChipRow}>
                  <span className={styles.tooltipLabel}>{t("taskNode.consumes")}</span>
                  {consumed.map((id) => (
                    <span key={id} className={styles.chip}>
                      {id.includes(".") ? id.slice(id.indexOf(".") + 1) : id}
                    </span>
                  ))}
                </div>
              )}
              {skills.length > 0 && (
                <div className={styles.tooltipChipRow}>
                  <span className={styles.tooltipLabel}>{t("taskNode.skills")}</span>
                  {skills.map((s) => (
                    <span key={s} className={styles.chip}>
                      {s}
                    </span>
                  ))}
                </div>
              )}
            </div>
          )}
          <p className={styles.tooltipMeta}>{t("taskNode.status")} {task.status}</p>
          {superseded && (
            // 明确写出"status 没变、只是不再算数"，否则用户会以为节点被回滚了。
            <p className={styles.tooltipMeta}>
              {t("taskNode.supersededBy", { id: (task.superseded_by ?? "").slice(0, 8) })}
            </p>
          )}
          {task.rework_reason && (
            <div className={styles.tooltipError}>
              <span className={styles.tooltipLabel}>{t("taskNode.reworkReason")}</span>
              <span className={styles.tooltipErrorText}>{task.rework_reason}</span>
            </div>
          )}
          {task.last_error && (
            <div className={styles.tooltipError}>
              <span className={styles.tooltipLabel}>{t("taskNode.lastError")}</span>
              <span className={styles.tooltipErrorText}>{task.last_error}</span>
              {task.last_failed_at && (
                <span className={styles.tooltipErrorTime}>
                  · {new Date(task.last_failed_at + "Z").toLocaleString()}
                </span>
              )}
            </div>
          )}
        </TaskNodeTooltip>
      )}
    </foreignObject>
  );
}
