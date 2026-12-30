# CodeAgentCLI Desktop — 设计文档（Phase 0）

本目录是“在现有 AgentSwarm 应用上改造为 CodeAgentCLI Desktop：单 agent Thread 为主入口、
Swarm/Mission 为招牌模式”的 Phase 0 设计产出（纯设计，不含实现代码）。

| 文件 | 内容 |
| --- | --- |
| [`phase0-ia-state-machine.md`](./phase0-ia-state-machine.md) | 对象模型、信息架构、Mission/Thread 状态机、阶段跳转规则、会话与上下文协议、Phase 1 预留接口 |
| [`wireframes.md`](./wireframes.md) | 关键界面线框（ASCII）与导航/流程图（Mermaid） |
| [`handoff-artifact.schema.json`](./handoff-artifact.schema.json) | Mission 结束回交 Thread 的结构化 Handoff Artifact JSON Schema（draft 2020-12） |
| [`handoff-artifact.example.json`](./handoff-artifact.example.json) | Handoff Artifact 示例（completed 与 failed 两种情形见字段说明） |

## 已锁定的 5 个决策

1. **构建方式**：在现有 AgentSwarm 应用上改造/改名成 CodeAgentCLI Desktop，不另起新仓；复用
   Rust 编排层与现有前端组件。
2. **Thread 与 Mission 关系**：`missions.origin_thread_id` 指向归属 Thread；从 Composer 直接
   发起的 Mission 自动创建 Mission Thread 并把 `origin_thread_id` 指向它。
3. **会话续接方式**：优先 ACP `session/resume`（退化 `session/load`）恢复原 Thread session；
   不支持或上下文超限时退回 `session/new` + handoff 摘要注入。
4. **模式默认值**：打开 Project 默认进入 Thread（单 agent）；Swarm/Mission 是显著一级入口 +
   Thread 内 “Promote to Mission”，不强制默认。
5. **范围裁剪**：桌面壳只服务代码仓库工作区；现有 `AgentsView` 合并/删除；`Merge All`、
   review action 语义在 Phase 3 明确取舍。

## 阶段路线（摘要）

```
Phase 0 信息架构与模型定稿（本目录）
   └─▶ Phase 1 数据模型与后端底座（DB + Thread/ACP + handoff API）
          ├─▶ Phase 2 桌面壳 + Agent 模式
          │        └─▶ Phase 3 Swarm/Mission 模式融入
          │                   └─▶ Phase 4 闭环回到 Thread（Handoff + Follow-up）
          └─▶ Phase 3 可部分并行；Phase 5 质量、稳定与发布
```

## 实现状态（Phase 1–5 落点）

| 阶段 | 主要落点 | 关键测试 |
| --- | --- | --- |
| Phase 1 数据/后端 | `src-tauri/src/db/migrations.rs`（048 thread layer）、`src-tauri/src/db/threads.rs`、`src-tauri/src/commands/thread.rs`、`src-tauri/src/agent/thread_session.rs`、`src-tauri/src/agent/handoff.rs`、`src-tauri/src/harness/`（统一 profile/权限） | `agent::handoff`（含 `origin_thread_receives_handoff_and_returns_to_idle`）、`db::threads`、`agent::thread_session`、`agent::approval`、`commands::thread` |
| Phase 2 桌面壳 + Thread | `src/App.tsx`、`src/components/Sidebar.tsx`、`src/views/ThreadView.tsx`、`src/components/onboarding/ApiKeyBanner.tsx`、`src/stores/thread-store.ts`、共享 `components/review/DiffViewer` 与 `ApprovalCard` | `src/stores/thread-store.test.ts`、`tsc`/`eslint`/`vitest` |
| Phase 3 Mission 模式 | `src/views/MissionWorkspace.tsx`、`src/components/mission/*`（Composer、Stepper、Stage、ChatPanel）、`src/App.tsx` 统一 `missions` 入口、已移除 `AgentsView` | `MissionComposer.test.tsx`、`MissionChatPanel.test.tsx`、`DeliveryWorkspace.test.tsx`、`PlanInput.test.tsx`、`dag-layout.test.ts` |
| Phase 4 回到 Thread | `commands/approval.rs`（escalation side effect）、`commands/chat.rs`（统一 followup confirm/reject + `followup-resolved`）、`db/threads.rs` 摘要级 `mission_event`、`thread-store.ts` 自动返回 origin Thread、`ThreadView` 内联审批 tray | `thread-store.test.ts`（跨 project focus / 自动返回）、`MissionChatPanel.test.tsx`（共享 queue 同步）、`agent::chat`/`commands::approval` Rust 测试 |
| Phase 5 质量与发布 | `src-tauri/src/data_migration.rs`（旧标识数据目录迁移）、`src-tauri/tauri.conf.json`（新身份 `com.codeagentcli.desktop`）、`docs/release/README.md`（签名 / notarization / updater 接入与检查清单）、`docs/e2e-checklist.md` | `data_migration`（6 个用例）、全量 Rust/前端测试、`CI=true pnpm tauri build --bundles dmg` |

最近一次验证（2026-12-29）：

- `cargo test --lib -- --test-threads=1` → **953 passed, 0 failed, 7 ignored**
- `npx tsc --noEmit` / `npx eslint src/` → 通过
- `npx vitest run` → **9 files / 85 tests passed**（新增 `thread-store` 流式合并/上限与 `agent-store` 缓冲区上限回归测试）
- `pnpm build` → 通过；`CI=true pnpm tauri build --bundles dmg` → 产出 `CodeAgentCLI Desktop_0.1.0_aarch64.dmg`（本地 ad-hoc 签名）
- `node scripts/verify-handoff-baseline.mjs` → 通过

Phase 5 质量闸门专项验证：

| 闸门 | 命令 | 结果 |
| --- | --- | --- |
| evaluator | `cargo test --lib agent::evaluator -- --test-threads=1` | 6 passed |
| rework 可靠性 | `cargo test --lib rework -- --test-threads=1` | 63 passed |
| merge 冲突处理 | `cargo test --lib conflict -- --test-threads=1` | 20 passed |
| 成本/预算控制 | `cargo test --lib agent::budget_tracker -- --test-threads=1` | 12 passed |
| handoff 压缩预算 | `cargo test --lib agent::handoff -- --test-threads=1` | 8 passed |
| 旧数据迁移 | `cargo test --lib data_migration -- --test-threads=1` | 6 passed |
| 流式内存（白屏）回归 | `npx vitest run src/stores/agent-store.test.ts src/stores/thread-store.test.ts` | 24 passed |

> **发布范围决策**：当前采用本地 ad-hoc 签名（macOS）、暂不做 Windows Authenticode、不启用自动更新（手动覆盖更新）；正式对外分发所需的正式签名/公证与 updater 接入步骤保留在 [`../../release/README.md`](../../release/README.md)。
