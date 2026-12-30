# AgentSwarm 功能模块总览

> 版本: v3.0 | 日期: 2026-08-12  
> 范围: Phase 1（核心循环 + UI 对齐）+ Phase 2（高级能力）+ FM-15（编排增强）  
> 基于: swarm-product-deep-dive.md + design/prototypes/ + phase2-prototype-backlog.md

---

## 一、全量模块清单

### Phase 1（核心循环验证 + UI 对齐）

| 模块 ID | 名称 | 状态 | 核心职责 |
|---------|------|:---:|------|
| FM-01 | Mission Planning & Task DAG | ✅ DONE | 用户输入需求 → Planner 分解任务 → DAG 展示与编辑 |
| FM-02 | Multi-Agent Orchestration | ✅ DONE | Agent 调度器 + Git worktree 隔离 + 并行执行 |
| FM-03 | Execution Engine Hardening | ✅ DONE | Checkpoint 持久化 + Schema 验证 + Agent 取消 |
| FM-04 | Activity Stream & Cost Tracking | ✅ DONE | 活动流 UI 增强 + 实时成本追踪与展示 |
| FM-05 | Code Review & Diff | ✅ DONE | Monaco Editor 集成 + Worktree Diff 审查界面 |
| FM-06 | Runtime Intervention | ✅ DONE | 便签条注入 + Checkpoint 暂停/恢复机制 |
| FM-07 | Planning UX Enhancements | ✅ DONE | DAG 画布缩放/平移/适配 + Planner 流式输出 |
| FM-08 | Mission Lifecycle | ✅ DONE | 历史 Mission 删除 + 停止 + 重新执行 |
| FM-09 | UI Polish — 原型设计对齐 | ✅ DONE | TopBar 指标、Grid 模式、终端风格、DAG 拖拽/详情面板、Sidebar Agent 列表、Command Palette、Review 增强、Settings 可编辑 |

### Phase 2（高级能力）

| 模块 ID | 名称 | 状态 | 核心职责 |
|---------|------|:---:|------|
| FM-10 | Pre-flight & Mission Contract | ✅ DONE | 多轮对话式需求澄清 + 结构化 Contract 构建 + Contract 感知的 DAG 生成 |
| FM-11 | Evaluator Agent & Quality Scoring | ✅ DONE | 自动代码审查 + 行级注释 + 质量评分 + Auto-fix |
| FM-12 | Mission Report | ✅ DONE | 结案报告生成 + 决策投票 + Contract 对照 + Markdown 导出 |
| FM-13 | Harness Dashboard | ✅ DONE (lite) | 运营仪表盘 lite 版：成本趋势 + 异常检测。完整版（甘特图 / Live 轮询 / 环形进度）延后至 post-MVP |
| FM-14 | Approval Queue | ✅ DONE | 破坏性操作审批队列 + Agent 暂停等待 + 策略配置 |

### 编排增强

| 模块 ID | 名称 | 状态 | 核心职责 |
|---------|------|:---:|------|
| FM-15 | Agent Orchestration Enhancement (v2.2) | ✅ DONE | DAG 升级为协作图（角色/技能/验收契约 + 产物流边）+ 增量 worktree + 探索式 Planner Agent Loop + guardrail 完成判定 + 三层冲突合并 + 交付面板 + follow-up chat |

### 横切能力

| 能力 | 状态 | 核心职责 |
|------|:---:|------|
| i18n | ✅ DONE | English / 简体中文 全量热切换；后端结构化 `IpcError` code → 前端文案映射 |

---

## 二、模块依赖关系

```mermaid
graph TD
    subgraph Phase1["Phase 1 — 核心循环"]
        FM01["FM-01<br/>Mission Planning"]
        FM02["FM-02<br/>Agent Orchestration"]
        FM03["FM-03<br/>Execution Hardening"]
        FM04["FM-04<br/>Activity Stream"]
        FM05["FM-05<br/>Code Review"]
        FM06["FM-06<br/>Runtime Intervention"]
        FM07["FM-07<br/>Planning UX"]
        FM08["FM-08<br/>Mission Lifecycle"]
        FM09["FM-09<br/>UI Polish"]
    end

    subgraph Phase2["Phase 2 — 高级能力"]
        FM10["FM-10<br/>Pre-flight<br/>& Contract"]
        FM11["FM-11<br/>Evaluator Agent"]
        FM12["FM-12<br/>Mission Report"]
        FM13["FM-13<br/>Harness Dashboard"]
        FM14["FM-14<br/>Approval Queue"]
    end

    subgraph Orch["编排增强"]
        FM15["FM-15<br/>Orchestration v2.2"]
    end

    FM01 --> FM02
    FM02 --> FM04
    FM02 --> FM05
    FM03 --> FM06
    FM03 --> FM04
    FM01 -.-> FM09
    FM04 -.-> FM09
    FM05 -.-> FM09

    FM01 --> FM10
    FM10 --> FM11
    FM02 --> FM11
    FM05 --> FM11
    FM10 --> FM12
    FM11 --> FM12
    FM11 --> FM13
    FM12 --> FM13
    FM02 --> FM14
    FM03 --> FM14

    FM01 --> FM15
    FM02 --> FM15
    FM10 --> FM15
    FM15 --> FM12
    FM15 --> FM13

    style FM01 fill:#4A90D9,color:#fff
    style FM02 fill:#4A90D9,color:#fff
    style FM03 fill:#D9534F,color:#fff
    style FM04 fill:#5CB85C,color:#fff
    style FM05 fill:#5CB85C,color:#fff
    style FM06 fill:#F0AD4E,color:#fff
    style FM07 fill:#5CB85C,color:#fff
    style FM08 fill:#5CB85C,color:#fff
    style FM09 fill:#9B59B6,color:#fff
    style FM10 fill:#3498DB,color:#fff
    style FM11 fill:#E74C3C,color:#fff
    style FM12 fill:#2ECC71,color:#fff
    style FM13 fill:#F39C12,color:#fff
    style FM14 fill:#E67E22,color:#fff
    style FM15 fill:#16A085,color:#fff
```

### Phase 1 依赖说明

- **FM-01 → FM-02**：调度器需要 Planner 产出的 Task 列表和 DAG 作为输入
- **FM-02 → FM-04**：多 Agent 并行产生大量事件，活动流需要支持多 Agent 同时显示
- **FM-02 → FM-05**：Code Review 需要从 Agent 的 worktree 中获取 diff 数据
- **FM-03 → FM-06**：运行时介入依赖 checkpoint 持久化和暂停/恢复机制
- **FM-01/FM-04/FM-05 → FM-09**：FM-09 对多个已完成模块的 UI 进行视觉增强

### Phase 2 依赖说明

- **FM-01 → FM-10**：Pre-flight 复用 Planner Agent 基础能力
- **FM-10 → FM-11**：Contract 验收标准作为 Evaluator 评判依据
- **FM-02/FM-05 → FM-11**：Evaluator 在 Agent 完成后触发，复用 Code Review 视图
- **FM-10/FM-11 → FM-12**：Mission Report 汇聚 Contract 对照和 Evaluator 数据
- **FM-11/FM-12 → FM-13**：Dashboard 聚合质量评分和投票反馈数据
- **FM-02/FM-03 → FM-14**：Approval Queue 复用 Agent 暂停机制

### FM-15 依赖说明

- **FM-01/FM-02 → FM-15**：把已有的调度 DAG 升级为带角色/产物流的协作图，替换原有的完成判定与 worktree 策略
- **FM-10 → FM-15**：Mission Contract 串联 Pre-flight 与探索式 Planner
- **FM-15 → FM-12/FM-13**：交付面板的 commit/artifact 数据供报告与仪表盘消费

---

## 三、开发排期

### Phase 1（已完成）

```
Sprint 1 (Week 1-2):  FM-01 + FM-03 并行         ✅ DONE
Sprint 2 (Week 2-3):  FM-02 + FM-04 并行         ✅ DONE
Sprint 3 (Week 3-4):  FM-05 + FM-06 并行         ✅ DONE
Sprint 4 (Week 4):    FM-07 + FM-08 并行         ✅ DONE
Sprint 5 (Week 5):    FM-09 UI 对齐              ✅ DONE
```

### Phase 2（已完成）

```
Sprint 6 (Week 6-7):  FM-10 Pre-flight & Mission Contract        ✅ DONE
                       （多轮对话 + Contract 构建 + Contract 感知 Planner）

Sprint 7 (Week 7-8):  FM-11 Evaluator Agent & Quality Scoring    ✅ DONE
                       （核心差异化：自动代码审查 + 行级注释 + Auto-fix）

Sprint 8 (Week 8-9):  FM-12 Mission Report + FM-14 Approval Queue ✅ DONE
                       ├─ FM-12: 结案报告 + 投票 + Contract 对照 + 导出
                       └─ FM-14: 审批队列 + 策略配置

Sprint 9 (Week 9-10): FM-13 Harness Dashboard                    ✅ DONE (lite)
                       （lite 版落地：成本趋势 + 异常检测；
                         甘特图 / Live 轮询 / 环形进度延后 post-MVP）
```

### 编排增强（已完成）

```
Sprint 10-13:         FM-15 Agent Orchestration Enhancement v2.2 ✅ DONE
                       ├─ Phase 1: 协作图 schema（角色/技能/验收契约/产物流边）
                       ├─ Phase 2: 增量 worktree + frontier merge + 三层冲突解决
                       ├─ Phase 3: 探索式 Planner Agent Loop + guardrail 完成判定
                       └─ Phase 4: 交付面板 + follow-up chat
```

### Post-MVP 待办

| 优先级 | 事项 | 说明 |
|:---:|------|------|
| **P1** | FM-13 完整版 Dashboard | 甘特图、Live 轮询模式、环形进度、四面板完整布局 |
| **P1** | Review「Merge All」批量合并 | FR-08.4 Phase 1 仅 toast 占位，实际批量 frontier merge 待接 |
| **P2** | 迁移编号治理 | `001~030` 后跳到 `036`，中间空号是历史遗留；新增迁移沿用最大号 +1 |

---

## 四、Schema 现状

迁移文件位于 `src-tauri/src/db/migrations.rs`，共 **39 个迁移**（编号 `001`~`043`，其中 `031`~`035` 为历史空号）。迁移以**全名**为 key 记录在 `schema_migrations` 表，不依赖编号顺序。

Phase 2 / FM-15 引入的主要表：

| 表名 | 归属 FM | 说明 |
|------|:---:|------|
| `mission_contracts` | FM-10 | Mission Contract 主表 |
| `contract_items` | FM-10 | Contract 条目（scope/constraints/exclusions/assumptions） |
| `preflight_sessions` | FM-10 | Pre-flight 对话会话 |
| `evaluator_reviews` | FM-11 | Evaluator 评审结果 |
| `evaluator_annotations` | FM-11 | 行级注释 |
| `mission_reports` | FM-12 | 结案报告 |
| `report_votes` | FM-12 | 决策投票 |
| `anomaly_records` | FM-13 | 异常检测记录 |
| `approval_requests` | FM-14 | 审批请求 |
| `task_dependencies.kind` / `artifact_refs` | FM-15 | 产物流边（`producer` / `reference`） |
| `mission_deliveries` | FM-15 | 交付面板：终态 commit / artifact 快照 |

Status 枚举扩展：
- `missions.status` 追加 `'preflight'`（FM-10）
- `agents.status` 追加 `'waiting_approval'`（FM-14）

---

## 五、与原型设计的映射

| 原型文件 | Phase 1 覆盖（FM-01~09） | Phase 2+ 覆盖（FM-10~15） |
|---------|------------------------|------------------------|
| `01-commander-shell.html` | TopBar(FM-09), Sidebar(FM-09), CommandPalette(FM-09) | Approval Queue(FM-14) |
| `02-preflight-chat.html` | — | 完整覆盖(FM-10) |
| `03-task-dag.html` | 基础 DAG(FM-01), 缩放/平移(FM-07), 拖拽/详情/边着色(FM-09) | 协作图/产物流边(FM-15) |
| `04-agent-stream.html` | 基础流(FM-04), Grid/终端/菜单(FM-09) | — |
| `05-code-review.html` | 基础 Diff(FM-05), 过滤/分组/汇总/批量(FM-09) | Evaluator 注释/评分(FM-11) |
| `06-mission-report.html` | — | 完整覆盖(FM-12) |
| `07-harness-dashboard.html` | — | lite 覆盖(FM-13)，完整版 post-MVP |

---

## 六、基础设施现状

| 基础能力 | 状态 | 位置 | 说明 |
|---------|:---:|------|------|
| Agent 执行引擎（步进循环 + guardrail 完成判定） | ✅ | `agent/engine.rs` | FM-03 / FM-15 |
| Planner Agent Loop（探索式，按需 grounding） | ✅ | `agent/planner*.rs` | FM-15 |
| Evaluator Agent（评分 + 行级注释 + auto-fix） | ✅ | `agent/evaluator*.rs` | FM-11 |
| Approval 协调器 + gate | ✅ | `agent/approval*.rs` | FM-14 |
| Report 生成器 | ✅ | `agent/report*.rs` | FM-12 |
| LLM Provider（Anthropic + OpenAI compat） | ✅ | `llm/` | 全部 |
| SQLite schema（39 次迁移） | ✅ | `db/migrations.rs` | 全部 |
| Git worktree 管理（frontier merge + 三层冲突解决） | ✅ | `git/worktree.rs` | FM-15 |
| 工具框架（read_file / write_file / edit_file / grep / glob / list_files / shell_exec / fetch_url / publish_artifact / ask_user_question / enter_plan_mode / todo_write / task_complete / propose_followup） | ✅ | `tools/` | 全部 |
| CancellationToken 暂停/恢复 | ✅ | `agent/registry.rs` | FM-06 / FM-14 |
| Tauri IPC（≈ 86 commands） | ✅ | `commands/`, `src/ipc/` | 全部 |
| Zustand stores | ✅ | `src/stores/` | 全部 |
| 设计系统 | ✅ | `src/styles/`, `src/components/ui/` | 全部 |
| i18n（react-i18next，en-US / zh-CN 全覆盖） | ✅ | `src/i18n/` | 全部 |
| 测试（Rust 单测 780+ / 前端 vitest） | ✅ | `src-tauri/src/**`, `src/**/*.test.*` | 全部 |

---

## 七、文档规范

每个功能模块包含两份文档：

### 7.1 需求文档 (`requirements.md`)

三层结构：

- **IR (Initial Requirements)**：用户故事、业务价值、验收标准（高层）
- **SR (Software Requirements)**：功能需求（FR-xxx）、非功能需求（NFR-xxx）、接口需求、数据需求
- **AR (Architecture Requirements)**：组件设计、接口契约（IPC/API）、数据模型变更、时序图、与其他模块的交互

### 7.2 测试用例文档 (`test-cases.md`)

- **单元测试（UT）**：每个 SR 功能需求对应的 Rust/TS 测试用例
- **集成测试（IT）**：前后端联调的端到端场景
- **边界测试（BT）**：异常输入、超时、并发冲突等边界条件
