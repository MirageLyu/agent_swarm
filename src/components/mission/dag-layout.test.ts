import { describe, it, expect } from "vitest";
import {
  computeDagLayout,
  computeDefectOverlay,
  computeReferenceOverlay,
  translateEdgeEndpoints,
  reduceTransitiveDependencies,
  NODE_WIDTH,
  NODE_HEIGHT,
} from "./dag-layout";
import type { TaskInfo, DependencyInfo } from "../../ipc/commands";

function makeTask(id: string, title = `Task ${id}`): TaskInfo {
  return {
    id,
    mission_id: "m1",
    title,
    description: "",
    status: "pending",
    complexity: "medium",
    assigned_agent_id: null,
    created_at: "",
    completed_at: null,
  };
}

function makeDep(from: string, to: string): DependencyInfo {
  return { task_id: to, depends_on: from };
}

describe("DAG Layout (UT-02)", () => {
  it("UT-02.1: linear dependency T1→T2→T3 → 3 layers, 1 node each", () => {
    const tasks = [makeTask("T1"), makeTask("T2"), makeTask("T3")];
    const deps = [makeDep("T1", "T2"), makeDep("T2", "T3")];
    const layout = computeDagLayout(tasks, deps);

    expect(layout.nodes.length).toBe(3);
    const layers = new Set(layout.nodes.map((n) => n.layer));
    expect(layers.size).toBe(3);

    const t1 = layout.nodes.find((n) => n.id === "T1")!;
    const t2 = layout.nodes.find((n) => n.id === "T2")!;
    const t3 = layout.nodes.find((n) => n.id === "T3")!;
    expect(t1.layer).toBe(0);
    expect(t2.layer).toBe(1);
    expect(t3.layer).toBe(2);
  });

  it("UT-02.2: parallel T1,T2 → T3 depends on both → 2 layers", () => {
    const tasks = [makeTask("T1"), makeTask("T2"), makeTask("T3")];
    const deps = [makeDep("T1", "T3"), makeDep("T2", "T3")];
    const layout = computeDagLayout(tasks, deps);

    const t1 = layout.nodes.find((n) => n.id === "T1")!;
    const t2 = layout.nodes.find((n) => n.id === "T2")!;
    const t3 = layout.nodes.find((n) => n.id === "T3")!;
    expect(t1.layer).toBe(0);
    expect(t2.layer).toBe(0);
    expect(t3.layer).toBe(1);
  });

  it("UT-02.3: diamond T1→T2,T3; T2→T4; T3→T4 → 3 layers", () => {
    const tasks = [makeTask("T1"), makeTask("T2"), makeTask("T3"), makeTask("T4")];
    const deps = [
      makeDep("T1", "T2"),
      makeDep("T1", "T3"),
      makeDep("T2", "T4"),
      makeDep("T3", "T4"),
    ];
    const layout = computeDagLayout(tasks, deps);

    const layers = layout.nodes.reduce(
      (acc, n) => {
        acc[n.layer] = acc[n.layer] || [];
        acc[n.layer].push(n.id);
        return acc;
      },
      {} as Record<number, string[]>,
    );

    expect(Object.keys(layers).length).toBe(3);
    expect(layers[0]).toEqual(["T1"]);
    expect(layers[1].sort()).toEqual(["T2", "T3"]);
    expect(layers[2]).toEqual(["T4"]);
  });

  it("UT-02.4: single node → 1 layer, centered", () => {
    const tasks = [makeTask("T1")];
    const layout = computeDagLayout(tasks, []);

    expect(layout.nodes.length).toBe(1);
    expect(layout.nodes[0].layer).toBe(0);
    expect(layout.width).toBeGreaterThan(0);
    expect(layout.height).toBeGreaterThan(0);
  });

  it("UT-02.5: 10 parallel tasks → 1 layer, y-coords distributed", () => {
    const tasks = Array.from({ length: 10 }, (_, i) => makeTask(`T${i + 1}`));
    const layout = computeDagLayout(tasks, []);

    const allLayer0 = layout.nodes.every((n) => n.layer === 0);
    expect(allLayer0).toBe(true);

    const ys = layout.nodes.map((n) => n.y).sort((a, b) => a - b);
    for (let i = 1; i < ys.length; i++) {
      const gap = ys[i] - ys[i - 1];
      expect(gap).toBe(NODE_HEIGHT + 32);
    }
  });

  it("UT-02.6: deep serial T1→T2→...→T10 → 10 layers", () => {
    const tasks = Array.from({ length: 10 }, (_, i) => makeTask(`T${i + 1}`));
    const deps = Array.from({ length: 9 }, (_, i) =>
      makeDep(`T${i + 1}`, `T${i + 2}`),
    );
    const layout = computeDagLayout(tasks, deps);

    const layers = new Set(layout.nodes.map((n) => n.layer));
    expect(layers.size).toBe(10);
  });

  it("UT-02.7: cross-layer dep T1→T3 (skip T2 layer) → T3 at layer 2", () => {
    const tasks = [makeTask("T1"), makeTask("T2"), makeTask("T3")];
    const deps = [makeDep("T1", "T2"), makeDep("T1", "T3"), makeDep("T2", "T3")];
    const layout = computeDagLayout(tasks, deps);

    const t3 = layout.nodes.find((n) => n.id === "T3")!;
    expect(t3.layer).toBe(2);
  });

  it("empty tasks → empty layout", () => {
    const layout = computeDagLayout([], []);
    expect(layout.nodes.length).toBe(0);
    expect(layout.edges.length).toBe(0);
  });

  it("single edge connects at node center", () => {
    const tasks = [makeTask("T1"), makeTask("T2")];
    const deps = [makeDep("T1", "T2")];
    const layout = computeDagLayout(tasks, deps);

    expect(layout.edges.length).toBe(1);
    const edge = layout.edges[0];
    const t1 = layout.nodes.find((n) => n.id === "T1")!;
    const t2 = layout.nodes.find((n) => n.id === "T2")!;
    expect(edge.x1).toBe(t1.x + NODE_WIDTH);
    expect(edge.y1).toBe(t1.y + NODE_HEIGHT / 2);
    expect(edge.x2).toBe(t2.x);
    expect(edge.y2).toBe(t2.y + NODE_HEIGHT / 2);
  });

  it("multiple edges from same node have distinct y-coordinates (port spread)", () => {
    const tasks = [makeTask("T1"), makeTask("T2"), makeTask("T3"), makeTask("T4")];
    const deps = [
      makeDep("T1", "T2"),
      makeDep("T1", "T3"),
      makeDep("T1", "T4"),
    ];
    const layout = computeDagLayout(tasks, deps);

    expect(layout.edges.length).toBe(3);
    const outY = layout.edges.map((e) => e.y1);
    const uniqueY = new Set(outY);
    expect(uniqueY.size).toBe(3);
  });

  it("multiple edges into same node have distinct y-coordinates (port spread)", () => {
    const tasks = [makeTask("T1"), makeTask("T2"), makeTask("T3")];
    const deps = [makeDep("T1", "T3"), makeDep("T2", "T3")];
    const layout = computeDagLayout(tasks, deps);

    expect(layout.edges.length).toBe(2);
    const inY = layout.edges.map((e) => e.y2);
    const uniqueY = new Set(inY);
    expect(uniqueY.size).toBe(2);
  });

  it("deduplicates identical dependencies", () => {
    const tasks = [makeTask("T1"), makeTask("T2")];
    const deps = [makeDep("T1", "T2"), makeDep("T1", "T2"), makeDep("T1", "T2")];
    const layout = computeDagLayout(tasks, deps);

    expect(layout.edges.length).toBe(1);
  });
});

describe("defect overlay (返工闭环)", () => {
  // 一条 T1 → T2 的正向依赖；投诉永远是反着走的：T2 抱怨 T1。
  function twoNodeLayout() {
    return computeDagLayout([makeTask("T1"), makeTask("T2")], [makeDep("T1", "T2")]);
  }

  function makeDefect(over: Partial<Parameters<typeof computeDefectOverlay>[0][0]> = {}) {
    return {
      id: "d1",
      targetTaskId: "T1",
      reporterTaskId: "T2",
      severity: "blocking",
      status: "open",
      ...over,
    };
  }

  it("draws a reverse edge from the reporter back to the target", () => {
    const layout = twoNodeLayout();
    const t1 = layout.nodes.find((n) => n.id === "T1")!;
    const t2 = layout.nodes.find((n) => n.id === "T2")!;
    const overlay = computeDefectOverlay([makeDefect()], layout.nodes);

    expect(overlay.edges.length).toBe(1);
    const e = overlay.edges[0];
    expect(e.from).toBe("T2");
    expect(e.to).toBe("T1");
    // 从上报方左边缘出发，进上游右边缘——与正向边同两个端口面，方向相反。
    expect(e.path.startsWith(`M ${t2.x} ${t2.y + NODE_HEIGHT / 2}`)).toBe(true);
    expect(e.path.endsWith(`${t1.x + NODE_WIDTH} ${t1.y + NODE_HEIGHT / 2}`)).toBe(true);
  });

  it("hangs the badge on the target, not the reporter", () => {
    const overlay = computeDefectOverlay([makeDefect()], twoNodeLayout().nodes);
    expect(overlay.markers.map((m) => m.taskId)).toEqual(["T1"]);
    expect(overlay.markers[0].openCount).toBe(1);
  });

  it("takes the most severe of several open defects on one target", () => {
    const overlay = computeDefectOverlay(
      [
        makeDefect({ id: "d1", severity: "minor" }),
        makeDefect({ id: "d2", severity: "blocking" }),
        makeDefect({ id: "d3", severity: "major" }),
      ],
      twoNodeLayout().nodes,
    );
    expect(overlay.markers[0].topSeverity).toBe("blocking");
    expect(overlay.markers[0].openCount).toBe(3);
  });

  it("counts resolved defects but stops drawing their edges", () => {
    // 已决的投诉进面板看历史，不该继续在图上占一条线。
    const overlay = computeDefectOverlay(
      [makeDefect({ id: "d1", status: "resolved" })],
      twoNodeLayout().nodes,
    );
    expect(overlay.edges.length).toBe(0);
    expect(overlay.markers[0].totalCount).toBe(1);
    expect(overlay.markers[0].openCount).toBe(0);
  });

  it("still badges a human-reported defect, which has no reporter node", () => {
    const overlay = computeDefectOverlay(
      [makeDefect({ reporterTaskId: null })],
      twoNodeLayout().nodes,
    );
    expect(overlay.edges.length).toBe(0);
    expect(overlay.markers[0].openCount).toBe(1);
  });

  it("ignores defects whose endpoints are not on the graph", () => {
    // 节点被删掉但 defect 还在（ON DELETE CASCADE 之前的一瞬间，或前端图比
    // 后端旧一拍）。这时宁可不画，也不能算出 NaN 坐标把整条 path 变成空白。
    const nodes = twoNodeLayout().nodes;
    expect(computeDefectOverlay([makeDefect({ targetTaskId: "gone" })], nodes).markers)
      .toEqual([]);
    expect(computeDefectOverlay([makeDefect({ reporterTaskId: "gone" })], nodes).edges)
      .toEqual([]);
  });

  it("skips self-reports rather than drawing a zero-length loop", () => {
    const overlay = computeDefectOverlay(
      [makeDefect({ reporterTaskId: "T1" })],
      twoNodeLayout().nodes,
    );
    expect(overlay.edges.length).toBe(0);
    expect(overlay.markers[0].openCount).toBe(1);
  });

  it("never feeds defect topology back into the layout", () => {
    // "物理无环"是构造性保证：overlay 的输入是坐标，不是拓扑，所以无论投诉
    // 怎么连，computeDagLayout 的结果都必须逐字节不变。
    const before = computeDagLayout([makeTask("T1"), makeTask("T2")], [makeDep("T1", "T2")]);
    computeDefectOverlay([makeDefect()], before.nodes);
    const after = computeDagLayout([makeTask("T1"), makeTask("T2")], [makeDep("T1", "T2")]);
    expect(after).toEqual(before);
  });
});

describe("DAG transitive reduction", () => {
  it("drops shortcut edge implied by a longer path", () => {
    // A -> B -> C and A -> C: A -> C is redundant.
    const deps = [
      makeDep("A", "B"),
      makeDep("B", "C"),
      makeDep("A", "C"),
    ];
    const { dependencies, redundant } = reduceTransitiveDependencies(deps);
    expect(dependencies.map((d) => `${d.depends_on}->${d.task_id}`).sort()).toEqual([
      "A->B",
      "B->C",
    ]);
    expect(redundant.map((d) => `${d.depends_on}->${d.task_id}`)).toEqual(["A->C"]);
  });

  it("picks one direct predecessor when two paths overlap", () => {
    // C depends on both A and B, and B depends on A. The direct A -> C edge is
    // implied by A -> B -> C, so it is the shortcut; B -> C stays.
    const deps = [
      makeDep("A", "B"),
      makeDep("A", "C"),
      makeDep("B", "C"),
      makeDep("C", "D"),
    ];
    const { dependencies, redundant } = reduceTransitiveDependencies(deps);
    expect(dependencies.length).toBe(3);
    expect(redundant.map((d) => `${d.depends_on}->${d.task_id}`)).toEqual(["A->C"]);
  });

  it("handles diamond plus transitive shortcut", () => {
    //      A
    //     / \
    //    B   C
    //     \ / \
    //      D   E
    //      \  /
    //       F
    // plus A -> D and B -> F shortcuts.
    const deps = [
      makeDep("A", "B"),
      makeDep("A", "C"),
      makeDep("B", "D"),
      makeDep("C", "D"),
      makeDep("C", "E"),
      makeDep("D", "F"),
      makeDep("E", "F"),
      makeDep("A", "D"),
      makeDep("B", "F"),
    ];
    const { dependencies, redundant } = reduceTransitiveDependencies(deps);
    const kept = dependencies.map((d) => `${d.depends_on}->${d.task_id}`).sort();
    expect(kept).toEqual([
      "A->B", "A->C", "B->D", "C->D", "C->E", "D->F", "E->F",
    ]);
    expect(redundant.map((d) => `${d.depends_on}->${d.task_id}`).sort()).toEqual([
      "A->D", "B->F",
    ]);
  });

  it("preserves reference edges untouched", () => {
    const deps: DependencyInfo[] = [
      makeDep("A", "B"),
      makeDep("B", "C"),
      makeDep("A", "C"),
      { task_id: "C", depends_on: "A", kind: "reference" },
    ];
    const { dependencies, redundant } = reduceTransitiveDependencies(deps);
    expect(dependencies.filter((d) => d.kind === "reference")).toHaveLength(1);
    expect(redundant).toHaveLength(1);
  });

  it("reachability is preserved after reduction", () => {
    const deps = [
      makeDep("A", "B"),
      makeDep("B", "C"),
      makeDep("C", "D"),
      makeDep("A", "D"),
      makeDep("B", "D"),
    ];
    const { dependencies } = reduceTransitiveDependencies(deps);
    const reach = (from: string, to: string): boolean => {
      const stack = [from];
      const seen = new Set<string>();
      while (stack.length) {
        const cur = stack.pop()!;
        if (cur === to) return true;
        if (seen.has(cur)) continue;
        seen.add(cur);
        for (const d of dependencies) {
          if (d.depends_on === cur && !seen.has(d.task_id)) stack.push(d.task_id);
        }
      }
      return false;
    };
    expect(reach("A", "D")).toBe(true);
    expect(reach("B", "D")).toBe(true);
    expect(reach("A", "C")).toBe(true);
  });
});

describe("DAG reference overlay & routing", () => {
  it("reference dependencies never change node layers or positions", () => {
    const tasks = [makeTask("A"), makeTask("B"), makeTask("C")];
    const producer = [makeDep("A", "B")];
    const withReference: DependencyInfo[] = [
      ...producer,
      { task_id: "C", depends_on: "A", kind: "reference" },
      { task_id: "C", depends_on: "B", kind: "reference" },
    ];
    const a = computeDagLayout(tasks, producer);
    const b = computeDagLayout(tasks, withReference);
    expect(b.nodes).toEqual(a.nodes);
    expect(b.edges.length).toBe(a.edges.length);
  });

  it("fans reference edges out from a shared trunk", () => {
    const nodes = computeDagLayout(
      [makeTask("A"), makeTask("B"), makeTask("C"), makeTask("D")],
      [makeDep("A", "B"), makeDep("A", "C"), makeDep("A", "D")],
    ).nodes;
    const overlay = computeReferenceOverlay(
      [
        { task_id: "B", depends_on: "A", kind: "reference" },
        { task_id: "C", depends_on: "A", kind: "reference" },
      ],
      nodes,
    );
    expect(overlay).toHaveLength(2);
    expect(overlay[0].trunkPath).toBeDefined();
    expect(overlay[0].trunkPath).toBe(overlay[1].trunkPath);
    expect(overlay[0].path).not.toBe(overlay[1].path);
  });

  it("does not create reference edges for producer dependencies", () => {
    const nodes = computeDagLayout([makeTask("A"), makeTask("B")], [makeDep("A", "B")]).nodes;
    expect(computeReferenceOverlay([makeDep("A", "B")], nodes)).toHaveLength(0);
  });

  it("long edges carry intermediate routing points so they bypass real nodes", () => {
    const layout = computeDagLayout(
      [makeTask("A"), makeTask("B"), makeTask("C")],
      [makeDep("A", "B"), makeDep("B", "C"), makeDep("A", "C")],
    );
    const longEdge = layout.edges.find((e) => e.from === "A" && e.to === "C")!;
    expect(longEdge.points).toHaveLength(3);
    const a = layout.nodes.find((n) => n.id === "A")!;
    const c = layout.nodes.find((n) => n.id === "C")!;
    expect(longEdge.points[1].x).toBeGreaterThan(a.x + NODE_WIDTH);
    expect(longEdge.points[1].x).toBeLessThan(c.x);
  });

  it("dragging endpoints keeps intermediate anchors and rebuilds the path", () => {
    const layout = computeDagLayout(
      [makeTask("A"), makeTask("B"), makeTask("C")],
      [makeDep("A", "B"), makeDep("B", "C"), makeDep("A", "C")],
    );
    const edge = layout.edges.find((e) => e.from === "A" && e.to === "C")!;
    const moved = translateEdgeEndpoints(edge, 10, 20, -5, 7);
    expect(moved.x1).toBe(edge.x1 + 10);
    expect(moved.y1).toBe(edge.y1 + 20);
    expect(moved.x2).toBe(edge.x2 - 5);
    expect(moved.y2).toBe(edge.y2 + 7);
    expect(moved.points[1]).toEqual(edge.points[1]);
    expect(moved.points[0]).toEqual({
      x: edge.points[0].x + 10,
      y: edge.points[0].y + 20,
    });
    expect(moved.path).not.toBe(edge.path);
  });
});
