import { useMemo, useState, useCallback, useRef, useEffect } from "react";
import { useTranslation } from "react-i18next";
import type { TaskInfo, DependencyInfo, DefectReport } from "../../ipc/commands";
import { useUiStore } from "../../stores/ui-store";
import { computeDagLayout, computeDefectOverlay, NODE_WIDTH, NODE_HEIGHT } from "./dag-layout";
import { TaskNode } from "./TaskNode";
import { TaskEdge } from "./TaskEdge";
import { ArtifactBadge } from "./ArtifactBadge";
import { parseArtifactRefs } from "./task-meta";
import { DagSummaryBar } from "./DagSummaryBar";
import { DAGViewport, type ViewportTransform } from "./DAGViewport";
import styles from "./TaskDAG.module.css";

interface TaskDAGProps {
  tasks: TaskInfo[];
  dependencies: DependencyInfo[];
  onEditTask: (task: TaskInfo) => void;
  onDeleteTask: (taskId: string) => void;
  onAddTask: () => void;
  focusNodeId?: string | null;
  onFocusHandled?: () => void;
  /** FR-05.7: task_id → 累计花费（USD），由上层从 agents.cost_usd 汇总。 */
  costByTaskId?: Record<string, number>;
  /** FR-05.7: task_id → 最近一次运行的 agent 名，用于节点上的 Agent 标签。 */
  agentNameByTaskId?: Record<string, string>;
  /** FR-05.6: mission 累计花费，喂给底部汇总栏的费用进度条。 */
  totalCost?: number;
  /** 返工闭环：本 mission 的全部 defect，用于叠加层与节点徽章。 */
  defects?: DefectReport[];
  /** 返工闭环：打开 ReworkRequestDialog。未传则节点菜单里不出现该项。 */
  onRequestRework?: (task: TaskInfo) => void;
  /** 返工闭环：预算用量，喂给底部汇总栏的 `Rework n/N` 计数片。 */
  reworkWavesUsed?: number;
  reworkMaxWaves?: number;
}

const STATUS_MARKER_COLORS: Record<string, string> = {
  completed: "var(--color-success)",
  running: "var(--color-accent)",
  pending: "var(--color-text-tertiary)",
  ready: "var(--color-text-tertiary)",
  failed: "var(--color-error)",
  cancelled: "var(--color-text-tertiary)",
};

export function TaskDAG({
  tasks,
  dependencies,
  onEditTask,
  onDeleteTask,
  onAddTask,
  focusNodeId,
  onFocusHandled,
  costByTaskId,
  agentNameByTaskId,
  totalCost = 0,
  defects,
  onRequestRework,
  reworkWavesUsed,
  reworkMaxWaves,
}: TaskDAGProps) {
  const { t } = useTranslation("mission");
  const dagSelectedTaskId = useUiStore((s) => s.dagSelectedTaskId);
  const setDagSelectedTaskId = useUiStore((s) => s.setDagSelectedTaskId);
  const showReferenceEdges = useUiStore((s) => s.dagShowReferenceEdges);
  const setShowReferenceEdges = useUiStore((s) => s.setDagShowReferenceEdges);
  const [elevatedNodeId, setElevatedNodeId] = useState<string | null>(null);

  const handleElevate = useCallback((id: string | null) => {
    setElevatedNodeId(id);
  }, []);

  // FM-15 v2.3：reference 边默认折叠不画——把"一份文档扇出 N 条"的噪音从 layout
  // 里就摘掉，hub 节点不再因 reference 抢 layer 槽位。每个上游有多少条被折叠
  // 由 referenceFanOut 单独算，下方用小角标提示。
  const { visibleDependencies, referenceFanOut } = useMemo(() => {
    const fanOut = new Map<string, number>();
    const visible: typeof dependencies = [];
    for (const dep of dependencies) {
      if (dep.kind === "reference") {
        fanOut.set(dep.depends_on, (fanOut.get(dep.depends_on) ?? 0) + 1);
        if (!showReferenceEdges) continue;
      }
      visible.push(dep);
    }
    return { visibleDependencies: visible, referenceFanOut: fanOut };
  }, [dependencies, showReferenceEdges]);

  const totalReferenceEdges = useMemo(
    () => Array.from(referenceFanOut.values()).reduce((a, b) => a + b, 0),
    [referenceFanOut],
  );

  const layout = useMemo(
    () => computeDagLayout(tasks, visibleDependencies),
    [tasks, visibleDependencies],
  );

  const [transform, setTransform] = useState<ViewportTransform>({
    scale: 1,
    translateX: 0,
    translateY: 0,
  });

  const viewportRef = useRef<HTMLDivElement>(null);
  const [positionOverrides, setPositionOverrides] = useState<Record<string, { x: number; y: number }>>({});
  const animFrameRef = useRef(0);

  useEffect(() => {
    if (!focusNodeId) return;
    const node = layout.nodes.find((n) => n.id === focusNodeId);
    if (!node) return;
    const el = viewportRef.current;
    if (!el) return;

    const vw = el.clientWidth;
    const vh = el.clientHeight;
    const scale = transform.scale;
    const pos = positionOverrides[focusNodeId];
    const nx = (pos?.x ?? node.x) + NODE_WIDTH / 2;
    const ny = (pos?.y ?? node.y) + NODE_HEIGHT / 2;
    setTransform({
      scale,
      translateX: vw / (2 * scale) - nx,
      translateY: vh / (2 * scale) - ny,
    });
    onFocusHandled?.();
  }, [focusNodeId]); // eslint-disable-line react-hooks/exhaustive-deps

  const handleNodeDrag = useCallback((taskId: string, dx: number, dy: number) => {
    setPositionOverrides((prev) => {
      const current = prev[taskId];
      const node = layout.nodes.find((n) => n.id === taskId);
      const baseX = current?.x ?? node?.x ?? 0;
      const baseY = current?.y ?? node?.y ?? 0;
      return { ...prev, [taskId]: { x: baseX + dx, y: baseY + dy } };
    });
  }, [layout.nodes]);

  const handleAutoLayout = useCallback(() => {
    cancelAnimationFrame(animFrameRef.current);
    const nodeMap = new Map(layout.nodes.map((n) => [n.id, n]));
    const snapshot = { ...positionOverrides };
    const startTime = performance.now();
    const duration = 300;

    function tick() {
      const elapsed = performance.now() - startTime;
      const t = Math.min(elapsed / duration, 1);
      const ease = 1 - Math.pow(1 - t, 3);

      if (t >= 1) {
        setPositionOverrides({});
        return;
      }

      const interpolated: Record<string, { x: number; y: number }> = {};
      for (const [id, from] of Object.entries(snapshot)) {
        const target = nodeMap.get(id);
        if (!target) continue;
        interpolated[id] = {
          x: from.x + (target.x - from.x) * ease,
          y: from.y + (target.y - from.y) * ease,
        };
      }
      setPositionOverrides(interpolated);
      animFrameRef.current = requestAnimationFrame(tick);
    }

    animFrameRef.current = requestAnimationFrame(tick);
  }, [layout.nodes, positionOverrides]);

  const handleCanvasClick = useCallback(() => {
    setDagSelectedTaskId(null);
  }, [setDagSelectedTaskId]);

  // 所有 hooks 必须在 early return 之前调用，否则会触发 Rules of Hooks 违例。
  // FM-15 v2.2 (S4): dependencies key=`${task_id}->${depends_on}`，
  // 反向映射成 layout.edges 的 (from -> to)：layout.edges[i] 上 from 是 producer，
  // to 是 consumer，所以 edge.from === dep.depends_on，edge.to === dep.task_id。
  const artifactRefMap = useMemo(() => {
    const m = new Map<string, string[]>();
    for (const dep of visibleDependencies) {
      const refs = parseArtifactRefs(dep);
      if (refs.length > 0) {
        m.set(`${dep.depends_on}->${dep.task_id}`, refs);
      }
    }
    return m;
  }, [visibleDependencies]);
  const taskMap = useMemo(() => new Map(tasks.map((t) => [t.id, t])), [tasks]);
  const nodeMap = useMemo(
    () => new Map(layout.nodes.map((n) => [n.id, n])),
    [layout.nodes],
  );

  // 返工闭环：defect 是**元数据叠加层**，输入是已经算好的坐标而不是拓扑。
  // 绝不能把 defect 边喂进 `computeDagLayout`——它天然是逆向的（下游 → 上游），
  // 进 depMap 就是造环，而 `getLayer` 遇环只会静默返回错误层号，不报错。
  const defectOverlay = useMemo(
    () => computeDefectOverlay(defects ?? [], layout.nodes),
    [defects, layout.nodes],
  );
  const defectMarkerByTaskId = useMemo(
    () => new Map(defectOverlay.markers.map((m) => [m.taskId, m])),
    [defectOverlay.markers],
  );

  if (tasks.length === 0) {
    return (
      <div className={styles.empty}>
        <p className={styles.emptyText}>{t("dag.noTasks")}</p>
        <button className={styles.addBtn} onClick={onAddTask}>
          {t("dag.addTask")}
        </button>
      </div>
    );
  }

  const hasOverrides = Object.keys(positionOverrides).length > 0;

  return (
    <div className={styles.container}>
      <div className={styles.toolbar}>
        <button className={styles.addBtn} onClick={onAddTask}>
          {t("dag.addTask")}
        </button>
        {hasOverrides && (
          <button className={styles.addBtn} onClick={handleAutoLayout}>
            {t("dag.autoLayout")}
          </button>
        )}
        {totalReferenceEdges > 0 && (
          <button
            className={styles.addBtn}
            onClick={() => setShowReferenceEdges(!showReferenceEdges)}
            title={t("dag.referenceEdgesHint")}
          >
            {showReferenceEdges
              ? t("dag.hideReferenceEdges", { count: totalReferenceEdges })
              : t("dag.showReferenceEdges", { count: totalReferenceEdges })}
          </button>
        )}
      </div>
      <div ref={viewportRef} className={styles.viewport} onClick={handleCanvasClick}>
        <DAGViewport
          contentWidth={layout.width}
          contentHeight={layout.height}
          transform={transform}
          onTransformChange={setTransform}
        >
          <svg
            width={layout.width}
            height={layout.height}
            className={styles.svg}
            style={{ overflow: "visible" }}
          >
            <defs>
              <marker
                id="arrowhead"
                markerWidth="8"
                markerHeight="6"
                refX="8"
                refY="3"
                orient="auto"
              >
                <polygon
                  points="0 0, 8 3, 0 6"
                  fill="var(--color-border-strong)"
                />
              </marker>
              {Object.entries(STATUS_MARKER_COLORS).map(([status, color]) => (
                <marker
                  key={status}
                  id={`arrowhead-${status}`}
                  markerWidth="8"
                  markerHeight="6"
                  refX="8"
                  refY="3"
                  orient="auto"
                >
                  <polygon points="0 0, 8 3, 0 6" fill={color} />
                </marker>
              ))}
            </defs>
            {layout.edges.map((edge) => {
              const sourceTask = taskMap.get(edge.from);
              const fromOrig = nodeMap.get(edge.from);
              const toOrig = nodeMap.get(edge.to);
              const fromOver = positionOverrides[edge.from];
              const toOver = positionOverrides[edge.to];
              const dx1 = fromOver && fromOrig ? fromOver.x - fromOrig.x : 0;
              const dy1 = fromOver && fromOrig ? fromOver.y - fromOrig.y : 0;
              const dx2 = toOver && toOrig ? toOver.x - toOrig.x : 0;
              const dy2 = toOver && toOrig ? toOver.y - toOrig.y : 0;
              if (dx1 || dy1 || dx2 || dy2) {
                const ax1 = edge.x1 + dx1, ay1 = edge.y1 + dy1;
                const ax2 = edge.x2 + dx2, ay2 = edge.y2 + dy2;
                const cx = (ax1 + ax2) / 2;
                const adjustedEdge = {
                  ...edge,
                  x1: ax1, y1: ay1, x2: ax2, y2: ay2,
                  path: `M ${ax1} ${ay1} C ${cx} ${ay1}, ${cx} ${ay2}, ${ax2} ${ay2}`,
                };
                return (
                  <TaskEdge
                    key={`${edge.from}-${edge.to}`}
                    edge={adjustedEdge}
                    status={sourceTask?.status}
                  />
                );
              }
              return (
                <TaskEdge
                  key={`${edge.from}-${edge.to}`}
                  edge={edge}
                  status={sourceTask?.status}
                />
              );
            })}
            {/* FM-15 v2.3：当 reference 边被折叠时，在 hub 节点右上角显示
                "feeds N references" 小角标——告诉用户这里其实还连着 N 条文档型
                依赖，点 toolbar 的 toggle 可以展开。 */}
            {!showReferenceEdges &&
              Array.from(referenceFanOut.entries()).map(([taskId, count]) => {
                const nl = nodeMap.get(taskId);
                if (!nl) return null;
                const override = positionOverrides[taskId];
                const x = (override?.x ?? nl.x) + NODE_WIDTH - 4;
                const y = (override?.y ?? nl.y) + 4;
                return (
                  <g key={`refbadge-${taskId}`} transform={`translate(${x}, ${y})`}>
                    <title>{t("dag.referenceFanOutTooltip", { count })}</title>
                    <rect
                      x={-26}
                      y={-2}
                      width={28}
                      height={14}
                      rx={7}
                      fill="var(--color-bg-elevated)"
                      stroke="var(--color-text-tertiary)"
                      strokeOpacity={0.5}
                      strokeWidth={0.8}
                      strokeDasharray="2 2"
                    />
                    <text
                      x={-12}
                      y={8}
                      textAnchor="middle"
                      fontSize={9}
                      fill="var(--color-text-tertiary)"
                      style={{ pointerEvents: "none" }}
                    >
                      {`↗ ${count}`}
                    </text>
                  </g>
                );
              })}
            {/* FM-15 v2.2 (S4): edge 上的 ArtifactBadge——单独一层，便于 z-index 管理 */}
            {layout.edges.map((edge) => {
              const refs = artifactRefMap.get(`${edge.from}->${edge.to}`);
              if (!refs || refs.length === 0) return null;
              const fromOrig = nodeMap.get(edge.from);
              const toOrig = nodeMap.get(edge.to);
              const fromOver = positionOverrides[edge.from];
              const toOver = positionOverrides[edge.to];
              const dx1 = fromOver && fromOrig ? fromOver.x - fromOrig.x : 0;
              const dy1 = fromOver && fromOrig ? fromOver.y - fromOrig.y : 0;
              const dx2 = toOver && toOrig ? toOver.x - toOrig.x : 0;
              const dy2 = toOver && toOrig ? toOver.y - toOrig.y : 0;
              const x1 = edge.x1 + dx1;
              const y1 = edge.y1 + dy1;
              const x2 = edge.x2 + dx2;
              const y2 = edge.y2 + dy2;
              const mx = (x1 + x2) / 2;
              const my = (y1 + y2) / 2;
              return (
                <ArtifactBadge
                  key={`badge-${edge.from}-${edge.to}`}
                  artifactRefs={refs}
                  x={mx}
                  y={my}
                />
              );
            })}
            {/* 返工 defect 溯源线：下游 → 上游的**逆向**虚线。
                画在正向边之上、节点之下，拖动节点时跟着位移偏移量走——它只是
                坐标的函数，不参与布局。 */}
            {defectOverlay.edges.map((de) => {
              const fromOrig = nodeMap.get(de.from);
              const toOrig = nodeMap.get(de.to);
              const fromOver = positionOverrides[de.from];
              const toOver = positionOverrides[de.to];
              // 两端都没被拖动时直接用预计算 path；只要有一端动了就重算——
              // 平移整条曲线在两端位移不同时会画歪。
              const dx1 = fromOver && fromOrig ? fromOver.x - fromOrig.x : 0;
              const dy1 = fromOver && fromOrig ? fromOver.y - fromOrig.y : 0;
              const dx2 = toOver && toOrig ? toOver.x - toOrig.x : 0;
              const dy2 = toOver && toOrig ? toOver.y - toOrig.y : 0;
              let path = de.path;
              let lx = de.labelX;
              let ly = de.labelY;
              if (dx1 || dy1 || dx2 || dy2) {
                const recomputed = computeDefectOverlay(
                  [
                    {
                      id: de.defectId,
                      targetTaskId: de.to,
                      reporterTaskId: de.from,
                      severity: de.severity,
                      status: de.status,
                    },
                  ],
                  layout.nodes.map((n) => {
                    const ov = positionOverrides[n.id];
                    return ov ? { ...n, x: ov.x, y: ov.y } : n;
                  }),
                );
                const e0 = recomputed.edges[0];
                if (e0) {
                  path = e0.path;
                  lx = e0.labelX;
                  ly = e0.labelY;
                }
              }
              return (
                <g key={`defect-${de.defectId}`} className={styles.defectEdge}>
                  <title>{t("dag.defectEdgeTooltip", { severity: de.severity })}</title>
                  <path
                    d={path}
                    fill="none"
                    stroke={
                      de.severity === "blocking"
                        ? "var(--color-error)"
                        : "var(--color-warning)"
                    }
                    strokeWidth={1.4}
                    strokeDasharray="4 3"
                    strokeOpacity={0.75}
                  />
                  <circle
                    cx={lx}
                    cy={ly}
                    r={7}
                    fill="var(--color-bg-elevated)"
                    stroke={
                      de.severity === "blocking"
                        ? "var(--color-error)"
                        : "var(--color-warning)"
                    }
                    strokeWidth={1}
                  />
                  <text
                    x={lx}
                    y={ly + 3.5}
                    textAnchor="middle"
                    fontSize={9}
                    fontWeight={700}
                    fill={
                      de.severity === "blocking"
                        ? "var(--color-error)"
                        : "var(--color-warning)"
                    }
                    style={{ pointerEvents: "none" }}
                  >
                    !
                  </text>
                </g>
              );
            })}
            {/* 所有节点统一在一个 map 里渲染：把 elevated 节点排到数组末尾，
                让 SVG document order 把它绘制在最上层。
                关键：必须保持单一 children slot，否则 React 在多 JSX 分支之间
                移动节点会触发 unmount+remount，TaskNode 内部的 tooltipAnchor
                等 useState 会被重置为初始值，导致 hover tooltip 立即消失。 */}
            {(() => {
              const ordered = elevatedNodeId
                ? [
                    ...tasks.filter((t) => t.id !== elevatedNodeId),
                    ...tasks.filter((t) => t.id === elevatedNodeId),
                  ]
                : tasks;
              return ordered.map((task) => {
                const nl = nodeMap.get(task.id);
                if (!nl) return null;
                const override = positionOverrides[task.id];
                const effectiveLayout = override
                  ? { ...nl, x: override.x, y: override.y }
                  : nl;
                return (
                  <TaskNode
                    key={task.id}
                    task={task}
                    layout={effectiveLayout}
                    onEdit={onEditTask}
                    onDelete={onDeleteTask}
                    onSelect={setDagSelectedTaskId}
                    selected={dagSelectedTaskId === task.id}
                    onDrag={handleNodeDrag}
                    viewportScale={transform.scale}
                    onElevate={handleElevate}
                    costUsd={costByTaskId?.[task.id]}
                    agentName={agentNameByTaskId?.[task.id]}
                    onRequestRework={onRequestRework}
                    defectMarker={defectMarkerByTaskId.get(task.id)}
                  />
                );
              });
            })()}
          </svg>
        </DAGViewport>
      </div>
      <DagSummaryBar
        tasks={tasks}
        totalCost={totalCost}
        reworkWavesUsed={reworkWavesUsed}
        reworkMaxWaves={reworkMaxWaves}
        openDefects={defectOverlay.markers.reduce((a, m) => a + m.openCount, 0)}
      />
    </div>
  );
}
