/**
 * App 级别的 planner 事件订阅，把 `planner-stream`（raw token）和
 * `planner-step`（agent loop 步骤）事件持续累积到全局 store。
 *
 * 必须挂在 App 根，**不能挂在 MissionsView**——否则用户在 plan 进行中切到
 * 其他 view 时 MissionsView unmount，订阅被 cleanup 解绑，期间所有事件全丢；
 * 切回来后只能看到"切回之后"的部分，旧 thinking / agent loop 历史完全消失。
 *
 * 职责分工：
 * - planner-stream 事件 → 累积到 `plannerStream.text`（thinking 文本）。
 * - planner-step 事件 → 第一次见到 session_id 就写入 `livePlannerSessionId`，
 *   让任何后续 mount 的 PlannerLoopPanel 都能用 `listPlannerSteps` 拉历史。
 * - step 自身的内容仍由 PlannerLoopPanel 自己订阅渲染（保持原有逻辑）。
 *
 * 性能：`planner-stream` 是按 token 下发的，直接每 token setState 会让
 * MissionsView + PlannerStreamPanel 每 token 重渲染并强制布局一次大段文本
 * （长 planner 推理时会把 WebContent 内存推爆，表现为白屏）。这里按 ~50ms
 * 节流合并增量，`done` / `error` 边界立即 flush，保证状态切换无延迟。
 */
import { useEffect } from "react";
import { onPlannerStep, onPlannerStream } from "../ipc/events";
import { useTaskStore } from "../stores/task-store";

const FLUSH_INTERVAL_MS = 50;

export function usePlannerEventSync() {
  useEffect(() => {
    let pendingText = "";
    let pendingTokens = 0;
    let flushTimer: ReturnType<typeof setTimeout> | null = null;

    const flushPending = () => {
      if (flushTimer !== null) {
        clearTimeout(flushTimer);
        flushTimer = null;
      }
      if (!pendingText && pendingTokens === 0) return;
      const chunk = pendingText;
      const tokens = pendingTokens;
      pendingText = "";
      pendingTokens = 0;
      const { setPlannerStream } = useTaskStore.getState();
      setPlannerStream((s) => ({
        ...s,
        text: s.text + chunk,
        tokenCount: s.tokenCount + tokens,
      }));
    };

    const scheduleFlush = () => {
      if (flushTimer !== null) return;
      flushTimer = setTimeout(flushPending, FLUSH_INTERVAL_MS);
    };

    const unsubStreamP = onPlannerStream((payload) => {
      const { setPlannerStream } = useTaskStore.getState();
      if (payload.kind === "reasoning_delta" || payload.kind === "text_delta") {
        pendingText += payload.content;
        pendingTokens += 1;
        scheduleFlush();
      } else if (payload.kind === "done") {
        flushPending();
        setPlannerStream((s) => ({
          ...s,
          status: s.status === "cancelled" ? s.status : "done",
          elapsedMs: s.startTime ? Date.now() - s.startTime : s.elapsedMs,
        }));
      } else if (payload.kind === "error") {
        flushPending();
        setPlannerStream((s) => ({
          ...s,
          status: s.status === "cancelled" ? s.status : "error",
          errorMessage: payload.content,
          elapsedMs: s.startTime ? Date.now() - s.startTime : s.elapsedMs,
        }));
      }
    });

    const unsubStepP = onPlannerStep((payload) => {
      const { livePlannerSessionId, setLivePlannerSessionId } =
        useTaskStore.getState();
      // 第一次见到 session_id 就锁定——切回来 PlannerLoopPanel mount 时即可
      // 通过 store 拿到 sessionId 并 listPlannerSteps 拉完整历史。
      if (!livePlannerSessionId) {
        setLivePlannerSessionId(payload.session_id);
      }
    });

    return () => {
      flushPending();
      unsubStreamP.then((fn) => fn());
      unsubStepP.then((fn) => fn());
    };
  }, []);
}
