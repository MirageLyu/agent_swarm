import { useMemo, useState, useCallback, useRef, useEffect } from "react";
import { useTranslation } from "react-i18next";
import type { TaskInfo, DependencyInfo, DefectReport } from "../../ipc/commands";
import { useUiStore } from "../../stores/ui-store";
import {
  computeDagLayout,
  computeDefectOverlay,
  computeReferenceOverlay,
  reduceTransitiveDependencies,
  translateEdgeEndpoints,
  NODE_WIDTH,
  NODE_HEIGHT,
} from "./dag-layout";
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
  const showRedundantEdges = useUiStore((s) => s.dagShowRedundantEdges);
  const setShowRedundantEdges = useUiStore((s) => s.setDagShowRedundantEdges);
  const [elevatedNodeId, setElevatedNodeId] = useState<string | null>(null);

  const handleElevate = useCallback((id: string | null) => {
    setElevatedNodeId(id);
  }, []);

  // FM-15 v2.3：reference 边默认折叠不画——把"一份文档扇出 N 条"的噪音从 layout
  // 里就摘掉，hub 节点不再因 reference 抢 layer 槽位。每个上游有多少条被折叠
  // 由 referenceFanOut 单独算，下方用小角标提示。
  // 参考边现在始终作为 overlay 绘制，不参与 layout 计算，因此切换开关不会
  // 让节点位置跳动。
  // 传递冗余 producer 边（如 A→B→C 又直连 C→A）默认隐藏，避免 DAG 出现跨层长边。
  const {
    visibleProducerDependencies,
    referenceDependencies,
    referenceFanOut,
    hiddenRedundantCount,
  } = useMemo(() => {
    const fanOut = new Map<string, number>();
    const refs: DependencyInfo[] = [];
    for (const dep of dependencies) {
      if (dep.kind === "reference") {
        fanOut.set(dep.depends_on, (fanOut.get(dep.depends_on) ?? 0) + 1);
        refs.push(dep);
      }
    }
    const reduction = reduceTransitiveDependencies(dependencies);
    const source = showRedundantEdges ? dependencies : reduction.dependencies;
    const producers = source.filter((dep) => dep.kind !== "reference");
    return {
      visibleProducerDependencies: producers,
      referenceDependencies: refs,
      referenceFanOut: fanOut,
      hiddenRedundantCount: reduction.redundant.length,
    };
  }, [dependencies, showRedundantEdges]);

  const totalReferenceEdges = useMemo(
    () => Array.from(referenceFanOut.values()).reduce((a, b) => a + b, 0),
    [referenceFanOut],
  );

  const layout = useMemo(
    () => computeDagLayout(tasks, visibleProducerDependencies),
    [tasks, visibleProducerDependencies],
  );

  const [transform, setTransform] = useState<ViewportTransform>({
    scale: 1,
    translateX: 0,
    translateY: 0,
  });

  const [viewportSize, setViewportSize] = useState({ width: 0, height: 0 });
  const viewportRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const el = viewportRef.current;
    if (!el) return;
    const update = () => {
      const width = el.clientWidth;
      const height = el.clientHeight;
      setViewportSize((prev) =>
        prev.width === width && prev.height === height
          ? prev
          : { width, height },
      );
    };
    update();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, [tasks.length]);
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
    for (const dep of visibleProducerDependencies) {
      const refs = parseArtifactRefs(dep);
      if (refs.length > 0) {
        m.set(`${dep.depends_on}->${dep.task_id}`, refs);
      }
    }
    return m;
  }, [visibleProducerDependencies]);
  const taskMap = useMemo(() => new Map(tasks.map((t) => [t.id, t])), [tasks]);
  const nodeMap = useMemo(
    () => new Map(layout.nodes.map((n) => [n.id, n])),
    [layout.nodes],
  );
  const effectiveNodes = useMemo(
    () =>
      layout.nodes.map((n) => {
        const ov = positionOverrides[n.id];
        return ov ? { ...n, x: ov.x, y: ov.y } : n;
      }),
    [layout.nodes, positionOverrides],
  );
  const effectiveNodeMap = useMemo(
    () => new Map(effectiveNodes.map((n) => [n.id, n])),
    [effectiveNodes],
  );

  const adjustedEdges = useMemo(
    () =>
      layout.edges.map((edge) => {
        const fromOrig = nodeMap.get(edge.from);
        const toOrig = nodeMap.get(edge.to);
        const fromOver = positionOverrides[edge.from];
        const toOver = positionOverrides[edge.to];
        const dx1 = fromOver && fromOrig ? fromOver.x - fromOrig.x : 0;
        const dy1 = fromOver && fromOrig ? fromOver.y - fromOrig.y : 0;
        const dx2 = toOver && toOrig ? toOver.x - toOrig.x : 0;
        const dy2 = toOver && toOrig ? toOver.y - toOrig.y : 0;
        if (!dx1 && !dy1 && !dx2 && !dy2) return edge;
        return translateEdgeEndpoints(edge, dx1, dy1, dx2, dy2);
      }),
    [layout.edges, nodeMap, positionOverrides],
  );

  // 返工闭环：defect 是**元数据叠加层**，输入是已经算好的坐标而不是拓扑。
  // 绝不能把 defect 边喂进 `computeDagLayout`——它天然是逆向的（下游 → 上游），
  // 进 depMap 就是造环，而 `getLayer` 遇环只会静默返回错误层号，不报错。
  const defectOverlay = useMemo(
    () => computeDefectOverlay(defects ?? [], effectiveNodes),
    [defects, effectiveNodes],
  );
  const defectMarkerByTaskId = useMemo(
    () => new Map(defectOverlay.markers.map((m) => [m.taskId, m])),
    [defectOverlay.markers],
  );

  // 参考文档边始终用 overlay 绘制：不参与 layout，开关切换不会让节点跳动；
  // 按上游扇出共享主干，避免 N 条边在 hub 节点前叠成一束。
  const referenceOverlay = useMemo(
    () =>
      showReferenceEdges
        ? computeReferenceOverlay(referenceDependencies, effectiveNodes)
        : [],
    [showReferenceEdges, referenceDependencies, effectiveNodes],
  );

  // 大图视口裁剪：一次性生成几百条 SVG path 会拖慢每次拖动，只渲染视野
  // 附近的边和节点（选中的节点/边永远保留）。
  const CULL_MARGIN = 240;
  const NODE_CULL_THRESHOLD = 40;
  const EDGE_CULL_THRESHOLD = 80;
  const cullingEnabled =
    tasks.length > NODE_CULL_THRESHOLD ||
    adjustedEdges.length > EDGE_CULL_THRESHOLD;
  const visibleBounds = useMemo(() => {
    if (
      !cullingEnabled ||
      viewportSize.width === 0 ||
      viewportSize.height === 0
    ) {
      return null;
    }
    const { scale, translateX, translateY } = transform;
    const worldLeft = -translateX;
    const worldTop = -translateY;
    const worldRight = viewportSize.width / scale - translateX;
    const worldBottom = viewportSize.height / scale - translateY;
    return {
      left: worldLeft - CULL_MARGIN,
      top: worldTop - CULL_MARGIN,
      right: worldRight + CULL_MARGIN,
      bottom: worldBottom + CULL_MARGIN,
    };
  }, [cullingEnabled, viewportSize, transform]);

  const isNodeInView = useCallback(
    (id: string) => {
      if (!visibleBounds) return true;
      if (
        id === dagSelectedTaskId ||
        id === elevatedNodeId ||
        id === focusNodeId
      ) {
        return true;
      }
      const node = effectiveNodeMap.get(id);
      if (!node) return false;
      return (
        node.x + NODE_WIDTH >= visibleBounds.left &&
        node.x <= visibleBounds.right &&
        node.y + NODE_HEIGHT >= visibleBounds.top &&
        node.y <= visibleBounds.bottom
      );
    },
    [
      visibleBounds,
      dagSelectedTaskId,
      elevatedNodeId,
      focusNodeId,
      effectiveNodeMap,
    ],
  );

  const visibleEdges = useMemo(() => {
    if (!visibleBounds) return adjustedEdges;
    return adjustedEdges.filter((edge) => {
      if (
        edge.from === dagSelectedTaskId ||
        edge.to === dagSelectedTaskId ||
        edge.from === elevatedNodeId ||
        edge.to === elevatedNodeId
      ) {
        return true;
      }
      const pts = edge.points.length
        ? edge.points
        : [
            { x: edge.x1, y: edge.y1 },
            { x: edge.x2, y: edge.y2 },
          ];
      let minX = Infinity;
      let maxX = -Infinity;
      let minY = Infinity;
      let maxY = -Infinity;
      for (const p of pts) {
        if (p.x < minX) minX = p.x;
        if (p.x > maxX) maxX = p.x;
        if (p.y < minY) minY = p.y;
        if (p.y > maxY) maxY = p.y;
      }
      return (
        maxX >= visibleBounds.left &&
        minX <= visibleBounds.right &&
        maxY >= visibleBounds.top &&
        minY <= visibleBounds.bottom
      );
    });
  }, [
    adjustedEdges,
    visibleBounds,
    dagSelectedTaskId,
    elevatedNodeId,
  ]);

  const visibleReferenceOverlay = useMemo(() => {
    if (!showReferenceEdges) return [];
    if (!visibleBounds) return referenceOverlay;
    return referenceOverlay.filter(
      (edge) => isNodeInView(edge.from) || isNodeInView(edge.to),
    );
  }, [showReferenceEdges, referenceOverlay, visibleBounds, isNodeInView]);

  const referenceTrunks = useMemo(() => {
    const seen = new Set<string>();
    for (const edge of visibleReferenceOverlay) {
      if (edge.trunkPath) seen.add(edge.trunkPath);
    }
    return Array.from(seen);
  }, [visibleReferenceOverlay]);

  const visibleDefectEdges = useMemo(() => {
    if (!visibleBounds) return defectOverlay.edges;
    return defectOverlay.edges.filter(
      (edge) => isNodeInView(edge.from) || isNodeInView(edge.to),
    );
  }, [defectOverlay.edges, visibleBounds, isNodeInView]);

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
  const isOverview = transform.scale < 0.55;
  const showEdgeBadges = transform.scale >= 0.6;
  const showReferenceBadges = !showReferenceEdges && transform.scale >= 0.45;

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
        {hiddenRedundantCount > 0 && (
          <button
            className={styles.addBtn}
            onClick={() => setShowRedundantEdges(!showRedundantEdges)}
            title={t("dag.redundantEdgesHint")}
          >
            {showRedundantEdges
              ? t("dag.hideRedundantEdges", { count: hiddenRedundantCount })
              : t("dag.showRedundantEdges", { count: hiddenRedundantCount })}
          </button>
        )}
      </div>
      <div
        ref={viewportRef}
        className={styles.viewport}
        data-dag-canvas
        onClick={handleCanvasClick}
      >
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
            {visibleEdges.map((edge) => {
              const sourceTask = taskMap.get(edge.from);
              const targetTask = taskMap.get(edge.to);
              const selected =
                Boolean(dagSelectedTaskId) &&
                (edge.from === dagSelectedTaskId ||
                  edge.to === dagSelectedTaskId);
              const dimmed =
                Boolean(dagSelectedTaskId) && !selected;
              return (
                <TaskEdge
                  key={`${edge.from}-${edge.to}`}
                  edge={edge}
                  status={sourceTask?.status}
                  selected={selected}
                  dimmed={dimmed}
                  title={
                    sourceTask && targetTask
                      ? `${sourceTask.title} → ${targetTask.title}`
                      : undefined
                  }
                />
              );
            })}
            {/* 参考文档边 overlay：虚线、低对比度，按上游共享主干 */}
            {referenceTrunks.map((path) => (
              <path
                key={`reftrunk-${path}`}
                d={path}
                fill="none"
                stroke="var(--color-text-tertiary)"
                strokeWidth={1.2}
                strokeDasharray="2 5"
                strokeOpacity={0.4}
                pointerEvents="none"
              />
            ))}
            {visibleReferenceOverlay.map((edge) => (
              <g key={`ref-${edge.from}-${edge.to}`} pointerEvents="none">
                <title>{t("dag.referenceEdgeTooltip")}</title>
                <path
                  d={edge.path}
                  fill="none"
                  stroke="var(--color-text-tertiary)"
                  strokeWidth={1}
                  strokeDasharray="2 5"
                  strokeOpacity={0.45}
                />
              </g>
            ))}
            {/* FM-15 v2.3：当 reference 边被折叠时，在 hub 节点右上角显示
                "feeds N references" 小角标——告诉用户这里其实还连着 N 条文档型
                依赖，点 toolbar 的 toggle 可以展开。 */}
            {showReferenceBadges &&
              Array.from(referenceFanOut.entries()).map(([taskId, count]) => {
                const nl = effectiveNodeMap.get(taskId);
                if (!nl || !isNodeInView(taskId)) return null;
                const x = nl.x + NODE_WIDTH - 4;
                const y = nl.y + 4;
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
            {showEdgeBadges &&
              visibleEdges.map((edge) => {
                const refs = artifactRefMap.get(`${edge.from}->${edge.to}`);
                if (!refs || refs.length === 0) return null;
                return (
                  <ArtifactBadge
                    key={`badge-${edge.from}-${edge.to}`}
                    artifactRefs={refs}
                    x={edge.midX}
                    y={edge.midY}
                  />
                );
              })}
            {/* 返工 defect 溯源线：下游 → 上游的**逆向**虚线。
                画在正向边之上、节点之下，拖动节点时跟着位移偏移量走——它只是
                坐标的函数，不参与布局。 */}
            {visibleDefectEdges.map((de) => {
              const lx = de.labelX;
              const ly = de.labelY;
              return (
                <g key={`defect-${de.defectId}`} className={styles.defectEdge}>
                  <title>{t("dag.defectEdgeTooltip", { severity: de.severity })}</title>
                  <path
                    d={de.path}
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
              return ordered
                .filter((task) => isNodeInView(task.id))
                .map((task) => {
                  const nl = effectiveNodeMap.get(task.id);
                  if (!nl) return null;
                  return (
                    <TaskNode
                      key={task.id}
                      task={task}
                      layout={nl}
                      onEdit={onEditTask}
                      onDelete={onDeleteTask}
                      onSelect={setDagSelectedTaskId}
                      selected={dagSelectedTaskId === task.id}
                      onDrag={handleNodeDrag}
                      viewportScale={transform.scale}
                      compact={isOverview}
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
