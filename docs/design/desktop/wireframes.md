# CodeAgentCLI Desktop — 线框与流程图（Phase 0）

> 配套文档：[`phase0-ia-state-machine.md`](./phase0-ia-state-machine.md)
> 说明：线框为结构示意（ASCII），不约束具体视觉样式；箭头 `→` 表示跳转，`⇒` 表示自动跳转。

---

## 1. 应用壳（Project / Thread 上下文）

```
┌────────────────────────────────────────────────────────────────────────────────────────────┐
│ [AS]  Project ▾ reporting-csv        Thread: Add CSV export   [metrics] [🔔2] [☾] [⌘K]    │
├──────────────────────────┬─────────────────────────────────────────────────────────────────┤
│ + New Thread             │                                                                 │
│ Threads                  │                  主区域（ThreadView / MissionWorkspace）          │
│  ◉ Add CSV export     ●  │                                                                 │
│  ○ Refactor CLI          │                                                                 │
│  ○ Fix build warning     │                                                                 │
│                          │                                                                 │
│ Missions                 │                                                                 │
│  + New Mission           │                                                                 │
│  ◆ Add CSV export  done  │                                                                 │
│  ◈ Auth flow       run   │                                                                 │
│                          │                                                                 │
│ ──────────────────────── │                                                                 │
│  ◇ Insights              │                                                                 │
│  ⚙ Settings              │                                                                 │
└──────────────────────────┴─────────────────────────────────────────────────────────────────┘
```

- 侧栏一级：Threads（默认）、Missions、底部 Insights/Settings；没有独立 agents / preflight / report。
- `◉` 当前 Thread；`●` 运行中/需注意；Mission 的 `◆ ◈ ◇` 表示终态/运行/草稿或空闲。
- Titlebar 右侧保留现有 TopBarMetrics、ApprovalCenter 铃铛、主题、命令面板入口。

---

## 2. ThreadView（单 ACP session 主页，默认入口）

```
┌ 侧栏 ┬────────────────────────────────────────────────────────────────────────────────────┐
│      │ Project / Thread · Add CSV export                                     [Promote to Mission] │
│      ├────────────────────────────────────────────────────────────────────────────────────┤
│      │  ┌─ 时间线 ──────────────────────────────────────────────────────────────────────┐  │
│      │  │ 👤 Add CSV export to the reporting module                                     │  │
│      │  │ 🤖 (reasoning ▸) I'll inspect the reporting module…                          │  │
│      │  │    [tool] read_file src/reporting/cli.py                                      │  │
│      │  │    [checkpoint] edited 2 files · tests pending                                 │  │
│      │  │ 🤖 Implemented streaming CSV export. Ask me to run tests or adjust.           │  │
│      │  │ ──────────────────────────────────────────────────────────────────────────── │  │
│      │  │  ┌ Mission result · completed ───────────────────────────────────────────┐   │  │
│      │  │  │ Add CSV export to the reporting module                                │   │  │
│      │  │  │ 4/4 tasks · merged to main · $3.42 · tests passed                     │   │  │
│      │  │  │ [View Report] [View DAG] [Continue in thread]                         │   │  │
│      │  │  └───────────────────────────────────────────────────────────────────────┘   │  │
│      │  │ 👤 Can you also add an xlsx exporter?                                          │  │
│      │  │ 🤖 Small follow-up — I can do that directly…                                   │  │
│      │  │  ┌ Follow-up proposal (escalation) ──────────────────────────────────────┐   │  │
│      │  │  │ Estimated ~5 tasks · "Add xlsx export"                                │   │  │
│      │  │  │ [Reject] [Approve]  (also mirrored in ApprovalCenter)                 │   │  │
│      │  │  └───────────────────────────────────────────────────────────────────────┘   │  │
│      │  └───────────────────────────────────────────────────────────────────────────────┘  │
│      │  ┌─ Composer ────────────────────────────────────────────────────────────────────┐  │
│      │  │ Message…                                              [model ▾] [Send / Stop] │  │
│      │  │ (mission active: "Send to Mission note" toggle shown)                        │  │
│      │  └───────────────────────────────────────────────────────────────────────────────┘  │
└──────┴────────────────────────────────────────────────────────────────────────────────────┘
```

要点：
- Thread 默认进入；无会话时 composer 聚焦，首次发送触发 `session/new`。
- Mission 活动期间（`mission_active`）：顶部显示 Mission 状态条（stage + 进度 + “打开 Mission”），
  composer 默认路由为 mission note；审批/Proposal 卡内联展示，与 ApprovalCenter 同源。
- `Promote to Mission` 打开 MissionComposer（预填当前 Thread 上下文摘要）。
- 收到 Handoff 时，时间线末尾插入 `MissionResultCard`，并默认滚动到可见位置。

---

## 3. MissionComposer

```
┌─ New Mission ─────────────────────────────────────────────────────────────────────┐
│ 描述（≤2000 字，预填当前 Thread 摘要/用户输入）                                       │
│ ┌───────────────────────────────────────────────────────────────────────────────┐ │
│ │ Add CSV export to the reporting module, keep JSON export unchanged…           │ │
│ └───────────────────────────────────────────────────────────────────────────────┘ │
│                                                                                   │
│ 仓库来源                                                                          │
│  ● 复用当前 Project 仓库（reporting-csv）   ○ 从零创建新仓库   ○ 选择已有目录       │
│                                                                                   │
│ 规划方式                                                                          │
│  ┌────────────────────────────┐  ┌────────────────────────────┐                   │
│  │ Quick Plan                 │  │ Preflight（推荐用于大任务）  │                   │
│  │ 直接生成 DAG，立即进入编辑   │  │ 澄清需求 → Contract → 签约   │                   │
│  └────────────────────────────┘  └────────────────────────────┘                   │
│                                                                                   │
│                                         [Cancel]  [Create mission]                │
└───────────────────────────────────────────────────────────────────────────────────┘
```

- 从 Thread Promote：`origin_thread_id` = 当前 Thread。
- 从侧栏 `+ New Mission`：自动创建 `kind='mission'` 的 Thread 作为归属。
- `Create mission` 后进入 MissionWorkspace 的 `draft`（或直接触发 Quick Plan/Preflight）。

---

## 4. MissionWorkspace（阶段式主界面）

```
┌ 侧栏 ┬────────────────────────────────────────────────────────────────────────────────────┐
│      │ Project / Mission · Add CSV export                                   [⋯ actions]    │
│      ├────────────────────────────────────────────────────────────────────────────────────┤
│      │ [1 Draft] [2 Preflight] [3 Contract] [4 DAG] [5 Running] [6 Review] [7 Delivery] [8 Report] │
│      │                 │step line: 当前阶段高亮，已完成阶段可回看，未来阶段置灰/可预览       │
│      ├────────────────────────────────────────────────────────────────────────────────────┤
│      │                                                                                    │
│      │                     stage 内容区（按 §4.1 推导，见下各 stage 线框）                     │
│      │                                                                                    │
│      ├────────────────────────────────────────────────────────────────────────────────────┤
│      │ 底部状态条：4/4 tasks · $3.42 · rework 1/3   |  [Stop] [Restart] [Export] [Delete]    │
│      └────────────────────────────────────────────────────────────────────────────────────┘
```

- 阶段栏是导航器不是强制向导：`Review` 在运行期/终态常驻可点；终态后 `Delivery`/`Report` 可互切。
- `⋯ actions` 与底部状态条按状态显示（running 才有 Stop；completed/failed 才有 Restart；
  非 running 才可 Delete）。
- 任意 stage 可用 `(projectId, missionId, stage)` 深链；切换 Project/Thread 不丢选择。
- 旧的 PreflightView / WorkspaceView / ReviewView / Delivery / Report 都被收纳在本页 stage 内。

### 4.1 Stage：Draft / Preflight / Contract

```
Preflight stage（左右分栏）                          Contract stage
┌ 对话 ─────────────────────┬ 合同 ──────────────┐   ┌ 对话 ─────────────────────┬ 合同（焦点）───────┐
│ PreflightStatusBar         │ Mission Contract   │   │ 历史对话可折叠/滚动         │ Scope ✓            │
│  [messages…]               │ □ Scope            │   │                            │ Constraints        │
│  [ChoiceButtons]           │ □ Constraints      │   │                            │ Exclusions         │
│  [mode switch]             │ □ Exclusions       │   │                            │ Assumptions        │
│ [input…]                   │ □ Assumptions      │   │                            │ [budget][threshold]│
│                            │ DecisionTimeline   │   │                            │ [✓ Sign Contract]  │
│                            │ [config cards]     │   │                            │ (浮层展示 Planner)  │
└────────────────────────────┴────────────────────┘   └────────────────────────────┴────────────────────┘
```

- Draft：显示描述/仓库来源 + “开始澄清（Preflight）/ Quick Plan” 按钮。
- Preflight：对话为主；contract 首次出现 scope item 后阶段栏自动高亮 `Contract` 并可切换焦点。
- Contract：契约可编辑/删项/改配置，`Sign Contract` 需 ≥1 条 scope；签约后 ⇒ `dag` stage。

### 4.2 Stage：DAG

```
┌ DAG ────────────────────────────────────────────────────────────────────────────────────┐
│  [PlannerStreamPanel / PlannerLoopPanel during Quick Plan]        waves 1/3  [添加任务]    │
│                                                                                         │
│      ┌─────────┐      ┌─────────┐      ┌─────────┐        ┌─────────┐                    │
│      │ T1 API  │ ───▶ │ T2 core │ ───▶ │ T3 test │ ─────▶ │ merge   │                    │
│      └─────────┘      └─────────┘      └─────────┘        └─────────┘                    │
│            └──────────────────────────▶ (reference)                                     │
│                                                                                         │
│  ┌ TaskDetailPanel（选中节点）─────────────────────────────────────────────────────────┐  │
│  │ title / description / dependsOn / artifacts / cost / status / [Focus] [Rework]      │  │
│  └────────────────────────────────────────────────────────────────────────────────────┘  │
│  DefectPanel（若有 open defect）                                                          │
├──────────────────────────────────────────────────────────────────────────────────────────┤
│  [删除] [导出]                              [Confirm And Start] / [Start Mission]           │
└──────────────────────────────────────────────────────────────────────────────────────────┘
```

- Quick Plan 流式规划复用现有 planner 面板；完成后进入 planned/DAG。
- `Confirm And Start`（draft 且已有 tasks）→ `confirm_mission` → StartMissionDialog；
  `Start Mission`（planned）→ StartMissionDialog；成功后 ⇒ `running`。
- StartMissionDialog：默认 workspace path 预填 + Browse（现有组件）。

### 4.3 Stage：Running

```
┌ Running ────────────────────────────────────────────────────────────────────────────────┐
│  过滤器：[All missions ▾ / 当前 mission]   [Grid|List|Focus]   agents 3 running        │
│  CostSummaryBar · MissionNoteBar（发 note 到 mission）                                   │
│  ┌ AgentGridView / AgentStreamList ───────────────┐  ┌ Mission Progress ─────────────┐  │
│  │ [Agent A · running]  [Agent B · completed]     │  │ stage: Running                 │  │
│  │ [Agent C · waiting approval]                   │  │ 2/5 tasks · waves 1/3          │  │
│  │ 点击 → Focus: AgentTerminalPane + AgentPaneMenu│  │ [Open Review (2 pending)]      │  │
│  │   Send Note / Pause / Rework / Kill+Restart    │  │ timeline of mission events     │  │
│  └────────────────────────────────────────────────┘  └────────────────────────────────┘  │
│  Approval inline banner（若有 pending）→ 打开 ApprovalCenter                              │
├──────────────────────────────────────────────────────────────────────────────────────────┤
│  [Stop Mission]  [查看 DAG]  [Review lane]                                                 │
└──────────────────────────────────────────────────────────────────────────────────────────┘
```

- 从 `running` 可进入 `review` lane（首个 agent/task 完成后）；review 内可发起 rework。
- agent focus 使用现有 `AgentTerminalPane` + `AgentPaneMenu`；`SidebarAgentList` 点击也落到这里。
- Mission 全部完成时 ⇒ 自动生成 Handoff、回 `origin_thread`（含结果卡），并保留本 Mission
  `delivery`/`report` 可回看。

### 4.4 Stage：Review lane

```
┌ Review ────────────────────────────────────────────────────────────────────────────────┐
│ mission ▾（running/completed/failed）  filter: all / needs_review / approved           │
│ [Agent A ★0.8] [Agent B ★0.6] ...                                 [Approve All]        │
│  ┌ DiffFileTree ───┐  ┌ DiffViewer ────────────────────────────────────────────────┐   │
│  │ src/…           │  │ file header + score + annotations                              │   │
│  │ tests/…         │  │ [annotation ✓/✗] [Request Rework]                              │   │
│  └─────────────────┘  └────────────────────────────────────────────────────────────┘   │
│  EvalSummaryBar（score / trigger evaluation）                                          │
│  ReviewActionBar: [Reject] [Request Revision] [Approve]                                │
└────────────────────────────────────────────────────────────────────────────────────────┘
```

Phase 3 定稿：
- **Merge All 已从 UI 移除**。分支合并由 scheduler 在任务 frontier 终态时自动执行
  （`merge_agent_branch_with_strategy` → 写 `merge_records`），不存在手工批量合并入口，
  也不再保留“点了只弹 toast”的占位按钮。
- **Review action 语义 = 人类审阅记录（advisory）**。`submit_review_action` 把
  `approved` / `rejected` / `revision_requested` + comment 作为 `review` 事件落库，
  用于 UI 过滤与审计；当前**不驱动**任务状态机、不阻塞也不触发合并。返工通过
  `Request Rework`（rework 闭环）显式发起。

### 4.5 Stage：Delivery / Report

```
Delivery stage                                     Report stage
┌ Delivery ─────────────────────────────────┐      ┌ Report ──────────────────────────────┐
│ hero: completed/failed + [View Full Report]│      │ header: title · status · time        │
│ overview / warnings                        │      │ [Compare contract] [Export MD] [Regen]│
│ primary delivery / how to use              │      │ TOC │ ExecSummary / Decisions /      │
│ validation / supporting deliverables       │      │     │ EvaluatorReview / TaskMatrix /│
│ change timeline                            │      │     │ Cost / Delivery / Limitations │
│ (MissionChatPanel 已并入 Thread，不在此)    │      │     │ / LearningFlywheel            │
└────────────────────────────────────────────┘      └──────────────────────────────────────┘
```

- `Delivery` 是终态 landing；`Report` 是其二级 tab / “View Full Report”。
- 原 `MissionChatPanel` 不再嵌在 Delivery 内：对话在 `origin_thread` 的 ThreadView。
- `Insights` 的 anomaly 点击 ⇒ 直接打开对应 Mission 的 `report` stage。

---

## 5. ApprovalCenter（全局，保留）

```
┌ Titlebar 🔔 2 ────────────────────────────────────────────────────┐
│ Approval Center                                              [×] │
│ ┌── tool · Bash: rm -rf build ─────────── expires 30s ──────────┐ │
│ │ "needs confirmation"                [Reject] [Approve]        │ │
│ └───────────────────────────────────────────────────────────────┘ │
│ ┌── escalation · Add xlsx export ───────────────────────────────┐ │
│ │ ~5 tasks · "…"                      [Reject] [Approve]        │ │
│ └───────────────────────────────────────────────────────────────┘ │
└──────────────────────────────────────────────────────────────────┘
```

- 单一数据源 `approval_requests`；Thread 内联卡片 / Mission 内联卡片与 ApprovalCenter 同步。
- `escalation` 与 Thread 内 Follow-up Proposal 是同一张卡的两种呈现。

---

## 6. 关键流程

### 6.1 Promote → Mission → 回 Thread

```mermaid
sequenceDiagram
    actor U as User
    participant T as ThreadView
    participant B as Backend (Rust)
    participant M as MissionWorkspace
    participant A as Agents / Scheduler
    U->>T: "Add CSV export…" (composer)
    T->>B: send_thread_message → ACP session
    B-->>T: stream (assistant/tool/checkpoint)
    U->>T: Promote to Mission
    T->>B: promote_thread_to_mission(thread_id, prompt)
    B-->>M: mission(draft) + origin_thread_id
    M->>B: start_preflight / plan_mission
    B-->>M: preflight → contract → sign_contract → planned
    U->>M: Confirm/Start (StartMissionDialog)
    M->>B: start_mission_execution
    B->>A: scheduler runs agents (ACP sessions)
    A-->>M: agent/task events (running stage)
    A-->>B: all tasks terminal → delivery snapshot → handoff artifact
    B-->>T: thread_message(kind=handoff) + thread-handoff-ready
    T-->>U: auto return to Thread + MissionResultCard
    U->>T: continue chat (single ACP session)
```

### 6.2 Follow-up 统一确认

```mermaid
sequenceDiagram
    actor U as User
    participant T as ThreadView
    participant B as Backend
    participant C as ApprovalCenter
    U->>T: "Add xlsx export"
    T->>B: chat turn (propose_followup_mission)
    B-->>T: approval_requests(kind=escalation) + followup-proposed
    B-->>C: approval-requested
    Note over T,C: same row, both render the card
    U->>C: Approve
    C->>B: resolve_approval(approved)
    B-->>T: confirm_followup_proposal → child mission (parent_mission_id, origin_thread_id)
    T-->>U: enter child mission Quick Plan → MissionWorkspace
```

### 6.3 阶段流转总图

```mermaid
stateDiagram-v2
    [*] --> Thread
    Thread --> Draft: Promote / New Mission
    Draft --> Preflight: start_preflight
    Draft --> DAG: Quick Plan (plan_mission)
    Preflight --> Contract: contract has scope item
    Contract --> DAG: sign_contract
    DAG --> Running: start_mission_execution
    Running --> Review: first agent done (lane)
    Running --> Handoff: all tasks terminal (completed/failed)
    Review --> Running: rework wave spawned
    Handoff --> Thread: handoff artifact injected
    Handoff --> Delivery: inspect delivery
    Delivery --> Report: View Full Report
    Delivery --> Running: restart_mission (auto_start)
    Delivery --> DAG: restart without auto_start
    DAG --> Thread: cancel / delete
    Delivery --> Thread: continue chat
```
