import { useCallback, useEffect, useRef, useState } from "react";
import {
  commands,
  onDefectReported,
  onDefectRejected,
  onReworkWaveSpawned,
  onTaskSuperseded,
} from "../ipc";
import type { DefectReport, ReworkSummary } from "../ipc/commands";

interface UseMissionReworkOptions {
  /**
   * 图确实变了（有新节点/新边/有节点被置灰）时调用，由上层重拉
   * `getMissionDetail`。
   *
   * 只有 `rework-wave-spawned` / `task-superseded` 会触发它——`defect-reported`
   * 和 `defect-rejected` 都不改 DAG，为它们重取整图纯属浪费一次 IPC，
   * 且会让用户正在拖的节点被 layout 拉回原位。
   */
  onGraphChanged?: () => void;
}

/**
 * 返工闭环的前端状态源：defect 列表 + 预算概览 + 四条事件订阅。
 *
 * 之所以是 hook 而不是塞进 `task-store`：defect 只有 MissionsView 一个消费者，
 * 生命周期完全跟随 `selectedMissionId`。放进全局 store 就得自己处理
 * "切换 mission 时清空"，而 hook 靠依赖数组天然做到。
 */
export function useMissionRework(
  missionId: string | null,
  { onGraphChanged }: UseMissionReworkOptions = {},
) {
  const [defects, setDefects] = useState<DefectReport[]>([]);
  const [summary, setSummary] = useState<ReworkSummary | null>(null);

  // 事件回调注册一次就长期存活，直接闭包捕获 onGraphChanged 会把上层每次
  // 渲染产生的新函数固化成旧引用。用 ref 转发，订阅本身只依赖 missionId。
  const graphChangedRef = useRef(onGraphChanged);
  graphChangedRef.current = onGraphChanged;

  const reload = useCallback(async () => {
    if (!missionId) {
      setDefects([]);
      setSummary(null);
      return;
    }
    try {
      const [list, sum] = await Promise.all([
        commands.listTaskDefects({ missionId }),
        commands.getReworkSummary(missionId),
      ]);
      setDefects(list);
      setSummary(sum);
    } catch {
      /* 返工信息是叠加层，拉不到就不显示徽章，不该打断 DAG 渲染 */
    }
  }, [missionId]);

  useEffect(() => {
    reload();
  }, [reload]);

  useEffect(() => {
    if (!missionId) return;
    // 每条事件都带 missionId（`task-superseded` 除外——它复用
    // TaskStatusChangedPayload，只有 task_id）。带的就过滤掉别的 mission，
    // 不带的只能无条件 reload；reload 本身按 missionId 取数，串不了台。
    const sameMission = (p: { missionId: string }) => p.missionId === missionId;
    const cleanups = [
      onDefectReported((p) => {
        if (sameMission(p)) reload();
      }),
      onDefectRejected((p) => {
        if (sameMission(p)) reload();
      }),
      onReworkWaveSpawned((p) => {
        if (!sameMission(p)) return;
        reload();
        graphChangedRef.current?.();
      }),
      onTaskSuperseded(() => {
        reload();
        graphChangedRef.current?.();
      }),
    ];
    return () => {
      cleanups.forEach((p) => p.then((fn) => fn()).catch(() => {}));
    };
  }, [missionId, reload]);

  const dismiss = useCallback(
    async (defectId: string, reason?: string) => {
      await commands.dismissTaskDefect({ defectId, reason });
      await reload();
    },
    [reload],
  );

  return { defects, summary, reload, dismiss };
}
