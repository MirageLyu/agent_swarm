/**
 * FM-09 FR-01.4 / FR-05.6: 费用预算与告警阈值。
 *
 * MVP 阶段预算硬编码 $30（需求文档明确"MVP 硬编码 $30"），没有 Schema 字段承载
 * per-mission 预算。TopBarMetrics 与 DAG 汇总栏共用同一份阈值，避免两处指标
 * 对"什么算超支"给出不同颜色。
 */
export const COST_BUDGET_USD = 30;

/** 变橙阈值：达到预算的 50%。 */
export const COST_WARNING_RATIO = 0.5;
/** 变红阈值：达到预算的 80%。 */
export const COST_DANGER_RATIO = 0.8;

export type CostLevel = "normal" | "warning" | "danger";

export function costLevel(cost: number, budget: number = COST_BUDGET_USD): CostLevel {
  if (budget <= 0) return "normal";
  const ratio = cost / budget;
  if (ratio >= COST_DANGER_RATIO) return "danger";
  if (ratio >= COST_WARNING_RATIO) return "warning";
  return "normal";
}

/** 进度条宽度用的百分比，超预算时截断在 100 避免条溢出容器。 */
export function costPercent(cost: number, budget: number = COST_BUDGET_USD): number {
  if (budget <= 0) return 0;
  return Math.min((cost / budget) * 100, 100);
}

/**
 * DAG 节点的窄标签用的紧凑写法。单个 task 常在几分钱量级，两位小数会全是 `$0.00`，
 * 所以小于 1 分时给到三位有效小数；超过 $1 反过来只留两位，标签才塞得进 200px 的节点。
 */
export function formatCostCompact(cost: number): string {
  if (cost <= 0) return "$0";
  if (cost < 0.01) return `$${cost.toFixed(3)}`;
  return `$${cost.toFixed(2)}`;
}
