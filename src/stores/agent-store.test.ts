/**
 * 流式内存回归（白屏）：长回答/长命令会把 streamBuffer、reasoningBuffer、
 * shellBuffer 无限拼接，WebKit 为整块字符串重新布局可把 WebContent 内存
 * 推到系统杀掉进程。这里锁住"保留尾部、有上限"的行为。
 */
import { describe, expect, it, beforeEach } from "vitest";
import { useAgentStore, type Agent } from "./agent-store";

function makeAgent(id: string): Agent {
  return {
    id,
    name: "agent",
    taskId: "t1",
    missionId: null,
    status: "running",
    worktreePath: null,
    currentStep: 0,
    totalSteps: null,
    tokensUsed: 0,
    costUsd: 0,
    events: [],
    streamBuffer: "",
    shellBuffer: "",
    reasoningBuffer: "",
    reasoningStartedAt: null,
    reasoningChars: 0,
    todos: [],
  };
}

describe("agent-store streaming memory bounds", () => {
  beforeEach(() => {
    useAgentStore.setState({ agents: { a1: makeAgent("a1") } });
  });

  it("keeps only the tail of streamBuffer across many chunks", () => {
    for (let i = 0; i < 5000; i += 1) {
      useAgentStore.getState().appendStream("a1", "0123456789");
    }

    const buffer = useAgentStore.getState().agents.a1.streamBuffer;
    expect(buffer).toHaveLength(32 * 1024);
    expect(buffer.endsWith("0123456789")).toBe(true);
  });

  it("caps reasoningBuffer but keeps cumulative reasoningChars", () => {
    for (let i = 0; i < 2000; i += 1) {
      useAgentStore.getState().appendReasoning("a1", "r".repeat(10));
    }

    const agent = useAgentStore.getState().agents.a1;
    expect(agent.reasoningBuffer).toHaveLength(8 * 1024);
    expect(agent.reasoningChars).toBe(20000);
    expect(agent.reasoningStartedAt).not.toBeNull();
  });

  it("caps shellBuffer to the newest 24KB", () => {
    useAgentStore.getState().appendShell("a1", "w".repeat(30 * 1024));
    useAgentStore.getState().appendShell("a1", "TAIL");

    const buffer = useAgentStore.getState().agents.a1.shellBuffer;
    expect(buffer).toHaveLength(24 * 1024);
    expect(buffer.endsWith("TAIL")).toBe(true);
  });
});
