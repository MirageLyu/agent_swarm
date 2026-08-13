import { useCallback, useEffect, useMemo, useState } from "react";
import { commands, onAgentStarted, onTaskStatusChanged } from "../ipc";

/**
 * FM-09 FR-05.3 / FR-05.7: 每个 task 花了多少钱。
 *
 * 需求文档明确"无 Schema 变更"，而 tasks 表没有 cost 列——费用只记在 agents.cost_usd
 * 上。所以这里在前端做 join：listAgentsByMission → 按 task_id 汇总 cost_usd。
 * 一个 task 重跑过就会有多个 agent 记录，累加才是这个任务的真实总花费。
 *
 * 刷新时机跟 SidebarAgentList 一致：agent 起来 / task 状态变化时重拉。
 * 不做秒级轮询——DAG 上的费用是"这个节点大概烧了多少"的量级参考，
 * 实时精度交给 TopBar 指标。
 */
export function useTaskCosts(missionId: string | null) {
  const [costByTaskId, setCostByTaskId] = useState<Record<string, number>>({});
  // FR-05.7 也要在节点上显示 Agent 名。TaskInfo 只有 assigned_agent_id（裸 UUID），
  // 名字同样在 agents 表里，顺手在同一次查询里带出来，省一次 IPC。
  const [agentNameByTaskId, setAgentNameByTaskId] = useState<Record<string, string>>({});

  const load = useCallback(async () => {
    if (!missionId) {
      setCostByTaskId({});
      setAgentNameByTaskId({});
      return;
    }
    try {
      const agents = await commands.listAgentsByMission(missionId);
      const costs: Record<string, number> = {};
      const names: Record<string, string> = {};
      // listAgentsByMission 按 created_at DESC 返回，第一条即最新一次运行的 agent。
      for (const a of agents) {
        if (!a.task_id) continue;
        costs[a.task_id] = (costs[a.task_id] ?? 0) + (a.cost_usd ?? 0);
        if (!(a.task_id in names)) names[a.task_id] = a.name;
      }
      setCostByTaskId(costs);
      setAgentNameByTaskId(names);
    } catch {
      /* 费用是装饰性信息，拉不到就不显示，不该打断 DAG 渲染 */
    }
  }, [missionId]);

  useEffect(() => {
    load();
  }, [load]);

  useEffect(() => {
    const cleanups = [onAgentStarted(() => load()), onTaskStatusChanged(() => load())];
    return () => {
      cleanups.forEach((p) => p.then((fn) => fn()).catch(() => {}));
    };
  }, [load]);

  const totalCost = useMemo(
    () => Object.values(costByTaskId).reduce((a, b) => a + b, 0),
    [costByTaskId],
  );

  return { costByTaskId, agentNameByTaskId, totalCost };
}
