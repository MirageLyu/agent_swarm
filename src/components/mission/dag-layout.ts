import type { TaskInfo, DependencyInfo, DependencyKind } from "../../ipc/commands";

export interface NodeLayout {
  id: string;
  x: number;
  y: number;
  layer: number;
}

export interface EdgeLayout {
  from: string;
  to: string;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  /** SVG path "d" attribute for the edge curve */
  path: string;
  /** FM-15 v2.3：边语义分类（producer / reference）。旧 mission 默认 producer。 */
  kind: DependencyKind;
  /** Anchor points from the source port to the target port. Long edges carry
   * one point per intermediate layer (routed through dummy lanes). */
  points: Array<{ x: number; y: number }>;
  /** Point on the rendered curve near its midpoint (used for badges). */
  midX: number;
  midY: number;
}

export interface DagLayout {
  nodes: NodeLayout[];
  edges: EdgeLayout[];
  width: number;
  height: number;
}

export const NODE_WIDTH = 200;
export const NODE_HEIGHT = 72;
const LAYER_GAP = 120;
const NODE_GAP = 32;
const PADDING = 48;
const PORT_MARGIN = 12;
const BARYCENTRIC_ITERATIONS = 6;
const EDGE_TENSION = 0.4;
/** Dummy lanes reserve a thin horizontal slot in intermediate layers so long
 * edges never cross a real node. */
const DUMMY_LANE_HEIGHT = 12;
const DUMMY_LANE_GAP = 16;
const DUMMY_PREFIX = "__dummy__";

export interface DependencyReduction {
  /** Dependencies with transitive-redundant producer edges removed. */
  dependencies: DependencyInfo[];
  /** Producer edges removed because another dependency already implies them. */
  redundant: DependencyInfo[];
}

function reachesUpstream(
  depsByTask: Map<string, Set<string>>,
  start: string,
  target: string,
): boolean {
  if (start === target) return false;
  const stack = [start];
  const seen = new Set<string>();
  while (stack.length > 0) {
    const cur = stack.pop()!;
    if (cur === target) return true;
    if (seen.has(cur)) continue;
    seen.add(cur);
    for (const next of depsByTask.get(cur) ?? []) {
      if (!seen.has(next)) stack.push(next);
    }
  }
  return false;
}

/**
 * Transitive reduction for the DAG display layer.
 *
 * A producer edge `X -> d` (`d` is an upstream task of `X`) is redundant when
 * `X` has another upstream `e` that already reaches `d` transitively
 * (`e -> ... -> d`). Keeping only direct predecessors preserves reachability
 * and artifact closure but removes cross-layer shortcut edges that make the
 * graph unreadable. Reference edges are provenance annotations and are kept.
 */
export function reduceTransitiveDependencies(
  dependencies: DependencyInfo[],
): DependencyReduction {
  const producerEdges: DependencyInfo[] = [];
  for (const dep of dependencies) {
    if (dep.kind === "reference") continue;
    producerEdges.push(dep);
  }

  const depsByTask = new Map<string, Set<string>>();
  const seenKeys = new Set<string>();
  const unique: DependencyInfo[] = [];
  for (const dep of producerEdges) {
    const key = `${dep.task_id}::${dep.depends_on}`;
    if (seenKeys.has(key)) continue;
    seenKeys.add(key);
    unique.push(dep);
    let set = depsByTask.get(dep.task_id);
    if (!set) {
      set = new Set();
      depsByTask.set(dep.task_id, set);
    }
    set.add(dep.depends_on);
  }

  const redundantKeys = new Set<string>();
  const redundant: DependencyInfo[] = [];
  for (const dep of unique) {
    const peers = depsByTask.get(dep.task_id);
    if (!peers) continue;
    const isRedundant = Array.from(peers).some(
      (peer) =>
        peer !== dep.depends_on &&
        reachesUpstream(depsByTask, peer, dep.depends_on),
    );
    if (isRedundant) {
      redundantKeys.add(`${dep.task_id}::${dep.depends_on}`);
      redundant.push(dep);
    }
  }

  return {
    dependencies: dependencies.filter(
      (dep) =>
        dep.kind === "reference" ||
        !redundantKeys.has(`${dep.task_id}::${dep.depends_on}`),
    ),
    redundant,
  };
}

/** Build a horizontal-tangent cubic spline through the anchor points. */
export function buildEdgePath(points: Array<{ x: number; y: number }>): string {
  if (points.length === 0) return "";
  if (points.length === 1) {
    return `M ${points[0].x} ${points[0].y}`;
  }
  if (points.length === 2) {
    const [p0, p1] = points;
    const cx = (p0.x + p1.x) / 2;
    return `M ${p0.x} ${p0.y} C ${cx} ${p0.y}, ${cx} ${p1.y}, ${p1.x} ${p1.y}`;
  }
  let d = `M ${points[0].x} ${points[0].y}`;
  for (let i = 0; i < points.length - 1; i++) {
    const p0 = points[i];
    const p1 = points[i + 1];
    const dx = (p1.x - p0.x) * EDGE_TENSION;
    d += ` C ${p0.x + dx} ${p0.y}, ${p1.x - dx} ${p1.y}, ${p1.x} ${p1.y}`;
  }
  return d;
}

/** Approximate the point at the middle of the spline path. */
export function computeEdgeMidpoint(
  points: Array<{ x: number; y: number }>,
): { x: number; y: number } {
  if (points.length === 0) return { x: 0, y: 0 };
  if (points.length === 1) return points[0];
  const segments = points.length - 1;
  if (segments % 2 === 1) {
    const i = (segments - 1) / 2;
    const a = points[i];
    const b = points[i + 1];
    // At t = 0.5 a cubic with horizontally mirrored controls lands exactly at
    // the average of its endpoints.
    return { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
  }
  return points[segments / 2];
}

/**
 * Shift an edge's endpoints (node drag) while keeping intermediate routing
 * anchors untouched, then rebuild its path/midpoint.
 */
export function translateEdgeEndpoints(
  edge: EdgeLayout,
  dx1: number,
  dy1: number,
  dx2: number,
  dy2: number,
): EdgeLayout {
  if (!dx1 && !dy1 && !dx2 && !dy2) return edge;
  const points =
    edge.points && edge.points.length >= 2
      ? edge.points.map((p, i) =>
          i === 0
            ? { x: p.x + dx1, y: p.y + dy1 }
            : i === edge.points.length - 1
              ? { x: p.x + dx2, y: p.y + dy2 }
              : p,
        )
      : [
          { x: edge.x1 + dx1, y: edge.y1 + dy1 },
          { x: edge.x2 + dx2, y: edge.y2 + dy2 },
        ];
  const mid = computeEdgeMidpoint(points);
  return {
    ...edge,
    x1: edge.x1 + dx1,
    y1: edge.y1 + dy1,
    x2: edge.x2 + dx2,
    y2: edge.y2 + dy2,
    points,
    path: buildEdgePath(points),
    midX: mid.x,
    midY: mid.y,
  };
}

export interface ReferenceOverlayEdge {
  from: string;
  to: string;
  path: string;
  midX: number;
  midY: number;
  /** Shared horizontal trunk from the source node to the fan-out hub. Set on
   * every edge of the same source (identical value) so the renderer can draw
   * it once. */
  trunkPath?: string;
}

/**
 * Reference (document-style) dependencies are drawn as a provenance overlay on
 * top of the producer layout. They never affect layer assignment or ordering.
 *
 * Edges sharing a source are fanned out from a hub just right of the source so
 * N documents do not paint N overlapping curves over each other.
 */
export function computeReferenceOverlay(
  dependencies: DependencyInfo[],
  nodes: NodeLayout[],
): ReferenceOverlayEdge[] {
  const nodeById = new Map(nodes.map((n) => [n.id, n]));
  // Group targets per source; keep insertion order stable for deterministic paths.
  const group = new Map<string, NodeLayout[]>();
  for (const dep of dependencies) {
    if (dep.kind !== "reference") continue;
    const source = nodeById.get(dep.depends_on);
    const target = nodeById.get(dep.task_id);
    if (!source || !target || source.id === target.id) continue;
    let list = group.get(dep.depends_on);
    if (!list) {
      list = [];
      group.set(dep.depends_on, list);
    }
    list.push(target);
  }

  const overlay: ReferenceOverlayEdge[] = [];
  for (const [sourceId, targets] of group) {
    const source = nodeById.get(sourceId)!;
    const sorted = [...targets].sort((a, b) => a.y - b.y || a.id.localeCompare(b.id));
    const forward = sorted.filter((t) => t.x >= source.x + NODE_WIDTH + 40);
    const sameLayer = sorted.filter((t) => Math.abs(t.x - source.x) < 1);
    const backward = sorted.filter(
      (t) => t.x < source.x + NODE_WIDTH + 40 && Math.abs(t.x - source.x) >= 1,
    );

    if (forward.length > 0) {
      const hubX = source.x + NODE_WIDTH + 36;
      const hubY = source.y + NODE_HEIGHT / 2;
      const trunkPath = `M ${source.x + NODE_WIDTH} ${hubY} L ${hubX} ${hubY}`;
      for (const target of forward) {
        const x2 = target.x;
        const y2 = target.y + NODE_HEIGHT / 2;
        const dx = Math.max(24, (x2 - hubX) * 0.5);
        const path = `M ${hubX} ${hubY} C ${hubX + dx} ${hubY}, ${x2 - dx} ${y2}, ${x2} ${y2}`;
        overlay.push({
          from: sourceId,
          to: target.id,
          path,
          midX: (hubX + x2) / 2,
          midY: (hubY + y2) / 2,
          trunkPath,
        });
      }
    }

    // Same-layer reference edges bow out to the right instead of looping back
    // through the source/target boxes.
    for (const target of sameLayer) {
      const x1 = source.x + NODE_WIDTH;
      const y1 = source.y + NODE_HEIGHT / 2;
      const x2 = target.x + NODE_WIDTH;
      const y2 = target.y + NODE_HEIGHT / 2;
      const bowX = x1 + 42;
      overlay.push({
        from: sourceId,
        to: target.id,
        path: `M ${x1} ${y1} C ${bowX} ${y1}, ${bowX} ${y2}, ${x2} ${y2}`,
        midX: x1 + 30,
        midY: (y1 + y2) / 2,
      });
    }

    // Backward reference edges (target in an earlier layer) keep a low bowed curve.
    for (const target of backward) {
      const x1 = source.x;
      const y1 = source.y + NODE_HEIGHT / 2;
      const x2 = target.x + NODE_WIDTH;
      const y2 = target.y + NODE_HEIGHT / 2;
      const cx = (x1 + x2) / 2;
      const bow = 24 + Math.min(72, Math.abs(y2 - y1) * 0.12);
      overlay.push({
        from: sourceId,
        to: target.id,
        path: `M ${x1} ${y1} C ${cx} ${y1 + bow}, ${cx} ${y2 + bow}, ${x2} ${y2}`,
        midX: (x1 + x2) / 2,
        midY: (y1 + y2) / 2 + bow * 0.75,
      });
    }
  }
  return overlay;
}

export function computeDagLayout(
  tasks: TaskInfo[],
  dependencies: DependencyInfo[],
): DagLayout {
  if (tasks.length === 0) {
    return { nodes: [], edges: [], width: 0, height: 0 };
  }

  // --- Deduplicate dependencies ---
  // Reference edges are provenance annotations drawn as an overlay on top of
  // the layout. They never participate in layer assignment or ordering, so
  // toggling them on/off cannot disturb node positions.
  const depSet = new Set<string>();
  const uniqueDeps: DependencyInfo[] = [];
  for (const dep of dependencies) {
    if (dep.kind === "reference") continue;
    const key = `${dep.task_id}::${dep.depends_on}`;
    if (!depSet.has(key)) {
      depSet.add(key);
      uniqueDeps.push(dep);
    }
  }

  // depMap: task_id → set of upstream ids (task depends on these)
  const depMap = new Map<string, Set<string>>();
  for (const dep of uniqueDeps) {
    if (!depMap.has(dep.task_id)) depMap.set(dep.task_id, new Set());
    depMap.get(dep.task_id)!.add(dep.depends_on);
  }

  // --- Layer assignment (longest-path) ---
  const layerOf = new Map<string, number>();

  function getLayer(id: string, visited: Set<string>): number {
    if (layerOf.has(id)) return layerOf.get(id)!;
    if (visited.has(id)) return 0;
    visited.add(id);

    const deps = depMap.get(id);
    if (!deps || deps.size === 0) {
      layerOf.set(id, 0);
      return 0;
    }

    let maxDep = 0;
    for (const depId of deps) {
      maxDep = Math.max(maxDep, getLayer(depId, visited) + 1);
    }
    layerOf.set(id, maxDep);
    return maxDep;
  }

  for (const task of tasks) {
    getLayer(task.id, new Set());
  }

  const layers = new Map<number, string[]>();
  for (const task of tasks) {
    const l = layerOf.get(task.id) ?? 0;
    if (!layers.has(l)) layers.set(l, []);
    layers.get(l)!.push(task.id);
  }

  const numLayers = Math.max(...layers.keys()) + 1;

  // --- Dummy nodes for long edges ---
  // A producer edge spanning multiple layers gets one dummy slot per
  // intermediate layer. Dummies participate in barycentric ordering and
  // reserve a lane, so the routed curve never crosses a real node.
  const taskIndex = new Map(tasks.map((t, i) => [t.id, i]));
  const initialOrder = new Map<string, number>(taskIndex);
  const orderDeps = new Map<string, Set<string>>();
  const orderSucc = new Map<string, Set<string>>();
  const ensureOrderNode = (id: string) => {
    if (!orderDeps.has(id)) orderDeps.set(id, new Set());
    if (!orderSucc.has(id)) orderSucc.set(id, new Set());
  };
  for (const task of tasks) ensureOrderNode(task.id);
  const addOrderEdge = (child: string, parent: string) => {
    ensureOrderNode(child);
    ensureOrderNode(parent);
    orderDeps.get(child)!.add(parent);
    orderSucc.get(parent)!.add(child);
  };
  const edgeKey = (dep: DependencyInfo) =>
    `${dep.depends_on}::${dep.task_id}`;
  const dummyId = (key: string, layer: number) =>
    `${DUMMY_PREFIX}${key}__${layer}`;

  for (const dep of uniqueDeps) {
    const fromLayer = layerOf.get(dep.depends_on) ?? 0;
    const toLayer = layerOf.get(dep.task_id) ?? 0;
    if (!layers.has(fromLayer) || !layers.has(toLayer)) continue;
    if (toLayer - fromLayer <= 1) {
      addOrderEdge(dep.task_id, dep.depends_on);
      continue;
    }
    const key = edgeKey(dep);
    const srcIdx = taskIndex.get(dep.depends_on) ?? 0;
    const dstIdx = taskIndex.get(dep.task_id) ?? 0;
    let prev = dep.depends_on;
    for (let l = fromLayer + 1; l < toLayer; l++) {
      if (!layers.has(l)) layers.set(l, []);
      const did = dummyId(key, l);
      ensureOrderNode(did);
      layers.get(l)!.push(did);
      initialOrder.set(
        did,
        srcIdx + (dstIdx - srcIdx) * ((l - fromLayer) / (toLayer - fromLayer)),
      );
      addOrderEdge(did, prev);
      prev = did;
    }
    addOrderEdge(dep.task_id, prev);
  }

  // --- Barycentric ordering (Sugiyama-style crossing reduction) ---
  for (const [, ids] of layers) {
    ids.sort((a, b) => (initialOrder.get(a) ?? 0) - (initialOrder.get(b) ?? 0));
  }

  // positionInLayer: nodeId → index within its layer (updated each iteration)
  const positionInLayer = new Map<string, number>();
  function refreshPositions() {
    for (const [, ids] of layers) {
      for (let i = 0; i < ids.length; i++) {
        positionInLayer.set(ids[i], i);
      }
    }
  }
  refreshPositions();

  function neighbors(id: string, direction: "up" | "down"): string[] {
    if (direction === "up") {
      return [...(orderDeps.get(id) ?? [])];
    }
    return [...(orderSucc.get(id) ?? [])];
  }

  function barycenter(id: string, direction: "up" | "down"): number | null {
    const nbrs = neighbors(id, direction);
    if (nbrs.length === 0) return null;
    let sum = 0;
    for (const n of nbrs) {
      sum += positionInLayer.get(n) ?? 0;
    }
    return sum / nbrs.length;
  }

  for (let iter = 0; iter < BARYCENTRIC_ITERATIONS; iter++) {
    const direction: "up" | "down" = iter % 2 === 0 ? "down" : "up";
    const layerOrder = direction === "down"
      ? Array.from({ length: numLayers }, (_, i) => i)
      : Array.from({ length: numLayers }, (_, i) => numLayers - 1 - i);

    for (const l of layerOrder) {
      const ids = layers.get(l);
      if (!ids || ids.length <= 1) continue;

      const baryValues = new Map<string, number>();
      for (const id of ids) {
        const bc = barycenter(id, direction === "down" ? "up" : "down");
        baryValues.set(id, bc ?? positionInLayer.get(id)!);
      }

      ids.sort((a, b) => baryValues.get(a)! - baryValues.get(b)!);
    }
    refreshPositions();
  }

  // --- Coordinate assignment ---
  const isDummy = (id: string) => id.startsWith(DUMMY_PREFIX);
  const layerHeights = new Map<number, number>();
  let maxLayerHeight = 0;
  for (let l = 0; l < numLayers; l++) {
    const ids = layers.get(l) ?? [];
    let h = 0;
    for (let i = 0; i < ids.length; i++) {
      h += isDummy(ids[i]) ? DUMMY_LANE_HEIGHT : NODE_HEIGHT;
      if (i < ids.length - 1) {
        h +=
          isDummy(ids[i]) || isDummy(ids[i + 1])
            ? DUMMY_LANE_GAP
            : NODE_GAP;
      }
    }
    layerHeights.set(l, h);
    maxLayerHeight = Math.max(maxLayerHeight, h);
  }

  const slotMap = new Map<string, NodeLayout>();
  for (let l = 0; l < numLayers; l++) {
    const ids = layers.get(l) ?? [];
    let cursor =
      PADDING + (maxLayerHeight - (layerHeights.get(l) ?? 0)) / 2;
    const x = PADDING + l * (NODE_WIDTH + LAYER_GAP);
    for (let i = 0; i < ids.length; i++) {
      const id = ids[i];
      const dummy = isDummy(id);
      const slotH = dummy ? DUMMY_LANE_HEIGHT : NODE_HEIGHT;
      const y = dummy ? cursor + DUMMY_LANE_HEIGHT / 2 : cursor;
      slotMap.set(id, { id, x, y, layer: l });
      cursor += slotH;
      if (i < ids.length - 1) {
        cursor +=
          dummy || isDummy(ids[i + 1]) ? DUMMY_LANE_GAP : NODE_GAP;
      }
    }
  }

  const nodeMap = new Map<string, NodeLayout>();
  for (const task of tasks) {
    const slot = slotMap.get(task.id);
    if (slot) nodeMap.set(task.id, slot);
  }

  // --- Port assignment ---
  const outgoing = new Map<string, string[]>();
  const incoming = new Map<string, string[]>();

  for (const dep of uniqueDeps) {
    if (!nodeMap.has(dep.depends_on) || !nodeMap.has(dep.task_id)) continue;
    if (!outgoing.has(dep.depends_on)) outgoing.set(dep.depends_on, []);
    outgoing.get(dep.depends_on)!.push(dep.task_id);
    if (!incoming.has(dep.task_id)) incoming.set(dep.task_id, []);
    incoming.get(dep.task_id)!.push(dep.depends_on);
  }

  for (const [, targets] of outgoing) {
    targets.sort(
      (a, b) => (nodeMap.get(a)?.y ?? 0) - (nodeMap.get(b)?.y ?? 0),
    );
  }
  for (const [, sources] of incoming) {
    sources.sort(
      (a, b) => (nodeMap.get(a)?.y ?? 0) - (nodeMap.get(b)?.y ?? 0),
    );
  }

  function portY(
    nodeId: string,
    connectedId: string,
    portList: Map<string, string[]>,
  ): number {
    const node = nodeMap.get(nodeId)!;
    const list = portList.get(nodeId) ?? [connectedId];
    const count = list.length;
    const idx = list.indexOf(connectedId);
    if (count <= 1) return node.y + NODE_HEIGHT / 2;

    const usable = NODE_HEIGHT - PORT_MARGIN * 2;
    const step = usable / (count - 1);
    return node.y + PORT_MARGIN + idx * step;
  }

  // --- Edge routing ---
  const edges: EdgeLayout[] = [];
  for (const dep of uniqueDeps) {
    const from = nodeMap.get(dep.depends_on);
    const to = nodeMap.get(dep.task_id);
    if (!from || !to) continue;

    const x1 = from.x + NODE_WIDTH;
    const y1v = portY(dep.depends_on, dep.task_id, outgoing);
    const x2 = to.x;
    const y2v = portY(dep.task_id, dep.depends_on, incoming);

    const points: Array<{ x: number; y: number }> = [{ x: x1, y: y1v }];
    const key = edgeKey(dep);
    for (let l = from.layer + 1; l < to.layer; l++) {
      const gapX = PADDING + l * (NODE_WIDTH + LAYER_GAP) - LAYER_GAP / 2;
      const dummy = slotMap.get(dummyId(key, l));
      if (dummy) {
        points.push({ x: gapX, y: dummy.y });
      } else {
        const progress = (l - from.layer) / (to.layer - from.layer);
        points.push({ x: gapX, y: y1v + (y2v - y1v) * progress });
      }
    }
    points.push({ x: x2, y: y2v });

    const mid = computeEdgeMidpoint(points);
    edges.push({
      from: dep.depends_on,
      to: dep.task_id,
      x1, y1: y1v, x2, y2: y2v,
      path: buildEdgePath(points),
      kind: dep.kind ?? "producer",
      points,
      midX: mid.x,
      midY: mid.y,
    });
  }

  const MENU_CLEARANCE = 100;
  const totalWidth =
    PADDING * 2 + numLayers * NODE_WIDTH + (numLayers - 1) * LAYER_GAP;
  const totalHeight =
    PADDING * 2 + maxLayerHeight + MENU_CLEARANCE;

  return {
    nodes: tasks.map((t) => nodeMap.get(t.id)!).filter(Boolean),
    edges,
    width: Math.max(totalWidth, NODE_WIDTH + PADDING * 2),
    height: Math.max(totalHeight, NODE_HEIGHT + PADDING * 2 + MENU_CLEARANCE),
  };
}

// ---------------------------------------------------------------------------
// 返工 defect 叠加层（迁移 044）
// ---------------------------------------------------------------------------

/** 一条 defect 溯源虚线：从上报方指回被投诉的上游。 */
export interface DefectOverlayEdge {
  defectId: string;
  /** 上报方 task id。人工 / merge 归因等无上报方的通道不产生连线。 */
  from: string;
  /** 被投诉的上游 task id。 */
  to: string;
  severity: string;
  status: string;
  path: string;
  /** 标签锚点，画 `!` 徽章用。 */
  labelX: number;
  labelY: number;
}

/** 挂在单个节点上的 defect 计数（含无上报方、画不出连线的那些）。 */
export interface DefectOverlayMarker {
  taskId: string;
  openCount: number;
  totalCount: number;
  /** 该节点未决 defect 里最高的严重度，决定徽章配色。 */
  topSeverity: string;
}

export interface DefectOverlay {
  edges: DefectOverlayEdge[];
  markers: DefectOverlayMarker[];
}

/** 只有这几个 severity；比较时按此数组下标取"最严重"。 */
const SEVERITY_RANK = ["minor", "major", "blocking"];

/**
 * 从**已经算好**的节点坐标生成 defect 叠加层。
 *
 * # 为什么单独一个函数，而不是把 defect 喂进 `computeDagLayout`
 *
 * defect 边天然是**逆向**的（下游 → 上游），把它并进 `depMap` 就等于在图里
 * 造环。而 `getLayer`（本文件 71-88 行）遇环只是靠 `visited` 返回 0 兜底，
 * 不会报错——它会静默产出一组错误的层号，整张图排版垮掉且没有任何提示。
 *
 * 所以这里的输入是坐标而不是拓扑：defect 是**元数据叠加层**，永不参与布局
 * 计算。"物理无环"因此是构造性保证，而不是靠调用方自觉。
 */
export function computeDefectOverlay(
  defects: Array<{
    id: string;
    targetTaskId: string;
    reporterTaskId: string | null;
    severity: string;
    status: string;
  }>,
  nodes: NodeLayout[],
): DefectOverlay {
  const nodeById = new Map(nodes.map((n) => [n.id, n]));
  const edges: DefectOverlayEdge[] = [];
  const markerAcc = new Map<string, DefectOverlayMarker>();

  for (const d of defects) {
    const target = nodeById.get(d.targetTaskId);
    if (!target) continue;

    // 徽章挂在**被投诉方**：用户要找的是"哪个节点有问题"，不是"谁在抱怨"。
    const marker = markerAcc.get(d.targetTaskId) ?? {
      taskId: d.targetTaskId,
      openCount: 0,
      totalCount: 0,
      topSeverity: "minor",
    };
    marker.totalCount += 1;
    if (d.status === "open") {
      marker.openCount += 1;
      if (SEVERITY_RANK.indexOf(d.severity) > SEVERITY_RANK.indexOf(marker.topSeverity)) {
        marker.topSeverity = d.severity;
      }
    }
    markerAcc.set(d.targetTaskId, marker);

    // 已决的 defect 不再画线：图上只该有"当前待处理"的噪音，历史进面板看。
    if (d.status !== "open") continue;
    if (!d.reporterTaskId) continue;
    const reporter = nodeById.get(d.reporterTaskId);
    if (!reporter || reporter.id === target.id) continue;

    // 从上报方左边缘出发、进上游右边缘：跟正向依赖边走的是同两个端口面，
    // 视觉上一眼能看出这是条"逆流"的线。
    const x1 = reporter.x;
    const y1 = reporter.y + NODE_HEIGHT / 2;
    const x2 = target.x + NODE_WIDTH;
    const y2 = target.y + NODE_HEIGHT / 2;
    // 向下绕一个身位，避免和它下面那条正向依赖边完全重叠。
    const sag = NODE_HEIGHT * 0.9;
    const cx = (x1 + x2) / 2;
    const cy = Math.max(y1, y2) + sag;

    edges.push({
      defectId: d.id,
      from: d.reporterTaskId,
      to: d.targetTaskId,
      severity: d.severity,
      status: d.status,
      path: `M ${x1} ${y1} C ${cx} ${cy}, ${cx} ${cy}, ${x2} ${y2}`,
      labelX: cx,
      // 二次贝塞尔在 t=0.5 处的高度（两个控制点重合，退化成 quadratic）。
      labelY: (y1 + y2) / 4 + cy / 2,
    });
  }

  return { edges, markers: Array.from(markerAcc.values()) };
}
