import { memo } from "react";
import type { Agent } from "../../stores/agent-store";
import { AgentTerminalPane } from "./AgentTerminalPane";
import { AgentPaneMenu } from "./AgentPaneMenu";
import styles from "./AgentGridView.module.css";

interface AgentGridViewProps {
  agents: Agent[];
  taskTitleMap?: Record<string, string>;
  onFocusAgent: (agentId: string) => void;
}

export const AgentGridView = memo(function AgentGridView({
  agents,
  taskTitleMap,
  onFocusAgent,
}: AgentGridViewProps) {
  const count = Math.min(agents.length, 20);
  // FR-02.4: >4 时切到"固定行高 + 滚动"，避免 5 个以上 agent 被压成条。
  const scrollable = agents.length > 4;

  return (
    <div
      className={`${styles.grid} ${scrollable ? styles.gridScroll : ""}`}
      data-count={String(count)}
    >
      {agents.map((agent) => (
        <div key={agent.id} className={styles.cell}>
          <AgentTerminalPane
            agent={agent}
            taskTitle={taskTitleMap?.[agent.taskId]}
            onFocus={onFocusAgent}
            menuSlot={<AgentPaneMenu agent={agent} />}
          />
        </div>
      ))}
    </div>
  );
});
