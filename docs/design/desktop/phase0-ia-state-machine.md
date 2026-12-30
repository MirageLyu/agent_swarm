# CodeAgentCLI Desktop — Phase 0：信息架构、对象模型与状态机

> 状态：设计定稿候选（Phase 0 产出，不含代码改动）
> 日期：2026-12-29
> 基线：当前 AgentSwarm 代码（`src/`、`src-tauri/`）与现有 8 个 view 的实现。

本文档回答四个问题：

1. 领域对象是什么、彼此什么关系（Project → Thread → Mission → Artifacts）；
2. 界面怎么组织、页面之间如何跳转（IA / 导航 / 阶段规则）；
3. Mission 各阶段的状态机与入口/出口；
4. Thread 会话生命周期、Mission 期间的控制面映射、Handoff 回交协议。

---

## 1. 核心原则

- **Thread 是常驻主线**：一个 Thread = 一条连续的 ACP session 对话 + 项目上下文。用户
  90% 的时间在这里（单 agent 模式，低摩擦）。
- **Mission 是有界展开**：从 Thread 升级（Promote to Mission）或从 Composer 发起的一次
  orchestrated run（Preflight/Contract/DAG/Agent 并发/评审/交付）。它是一条独立的工作分支，
  不占据 Thread 的主会话上下文。
- **结束后回到 Thread**：Mission 进入终态（`completed` / `failed`）后，生成结构化 Handoff
  Artifact 注入归属 Thread，UI 回到 Thread 并把结果摘要卡放在时间线上；用户继续单 agent
  编辑，或再次发起子 Mission。
- **单一上下文指针**：当前 Project / 当前 Thread / 当前 Mission 由显式状态机承载，不再用
  散落在 store 的 `activePreflightMissionId` / `activeReportMissionId`。
- **不重写 UI，先抽共享表面**：Diff/Review、Approval、Artifact 预览、Agent 终端从现有
  Mission 视图抽成通用组件，Thread 与 Mission 两种模式共用。

---

## 2. 对象模型

```
Project（项目 / 仓库工作区）
 ├── Thread（线程，单 ACP session 主线）
 │    ├── thread_messages（对话与事件时间线）
 │    └── Missions（由该 Thread 升级 / 派生，origin_thread_id 指回本 Thread）
 ├── Mission（有界 swarm 展开）
 │    ├── Contract（mission_contracts + contract_items，可选）
 │    ├── Task DAG（tasks + task_dependencies）
 │    ├── Agents / ACP sessions（每 task 一个独立 session）
 │    ├── Defects / Rework waves（task_defect_reports / rework_waves）
 │    ├── Delivery（mission_deliveries 快照）
 │    ├── Report（mission_reports）
 │    └── Artifacts（artifacts 表 + diff / merge records）
 └── 项目级 Artifacts / 配置（模型、权限、返工开关等）
```

### 2.1 关系与约束

| 关系 | 基数 | 规则 |
| --- | --- | --- |
| Project → Thread | 1 : N | Thread 必须属于一个 Project；Thread 绑定该 Project 的仓库 cwd |
| Project → Mission | 1 : N | Mission 通过 `project_id` 直接归属，同时通过 `origin_thread_id` 关联 Thread |
| Thread → Mission | 1 : N | 一个 Thread 可顺序派生多个 Mission；**同一 Thread 同时至多 1 个活动 Mission**（status ∈ draft/preflight/planned/running），保证控制面确定 |
| Mission → origin_thread | N : 1 | 每个 Mission 必有且仅有一个归属 Thread；Composer 直接发起时自动创建 `kind='mission'` 的 Thread |
| Mission → parent_mission | 1 : 0..1 | Follow-up 子 Mission 记录父 Mission；`origin_thread_id` 沿用父 Mission 的 Thread |
| Mission → Contract | 1 : 0..1 | Quick Plan 路径无 Contract；Preflight 路径在签约前为 `drafting`，签约后 `signed` |
| Mission → Task | 1 : N | DAG；节点可被 `superseded_by` 替换（返工级联克隆），有效节点集合不含旧迭代 |
| Task → Agent | 1 : 0..1 | 一个 task 一个 agent；一个 agent 一条独立 ACP session（与 Thread 会话隔离） |

### 2.2 字段草案（Phase 1 迁移参考，非最终 schema）

```sql
projects (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  repo_path TEXT NOT NULL UNIQUE,      -- 工作区根目录（已有 missions.repo_path 归一）
  main_branch TEXT,                     -- 探测后回填
  created_at, updated_at
)

threads (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  title TEXT NOT NULL,
  kind TEXT NOT NULL DEFAULT 'user' CHECK (kind IN ('user','mission')),
  mission_id TEXT REFERENCES missions(id) ON DELETE SET NULL, -- kind='mission' 时回指
  acp_session_id TEXT,                  -- 首次 prompt 后持久化
  profile TEXT,                         -- harness profile，默认继承 Project/全局
  model TEXT,
  permission_policy TEXT,               -- 默认继承配置；Thread 级可覆盖
  status TEXT NOT NULL DEFAULT 'idle'
    CHECK (status IN ('idle','running','awaiting_approval','mission_active','error')),
  active_mission_id TEXT REFERENCES missions(id) ON DELETE SET NULL,
  last_activity_at, created_at, updated_at
)

thread_messages (
  id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
  role TEXT NOT NULL CHECK (role IN ('user','assistant','system')),
  kind TEXT NOT NULL DEFAULT 'text'
    CHECK (kind IN ('text','reasoning','tool_use','tool_result','checkpoint',
                    'approval','handoff','mission_event','error')),
  content TEXT NOT NULL DEFAULT '',
  metadata TEXT NOT NULL DEFAULT '{}',  -- JSON：session_id、artifact_ref、approval_id、mission_id 等
  created_at TEXT NOT NULL DEFAULT (datetime('now'))
)

-- missions 增量
ALTER TABLE missions ADD COLUMN project_id TEXT REFERENCES projects(id);
ALTER TABLE missions ADD COLUMN origin_thread_id TEXT REFERENCES threads(id);  -- 见 §2.3 迁移规则
ALTER TABLE missions ADD COLUMN parent_mission_id TEXT REFERENCES missions(id);

thread_handoffs (
  id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
  mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
  schema_version INTEGER NOT NULL DEFAULT 1,
  artifact_json TEXT NOT NULL,          -- Handoff Artifact（见 handoff-artifact.schema.json）
  injected_message_id TEXT REFERENCES thread_messages(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL DEFAULT (datetime('now'))
)
```

### 2.3 现有数据迁移规则（Phase 1）

- 每个已有 `missions.repo_path`（去重）生成一个 Project；`repo_path` 为空的历史 mission 归入
  一个 `legacy` 默认 Project。
- 每个已有 Mission 自动创建一条 `kind='mission'` 的 Thread（title 取 mission.title），并将
  `missions.origin_thread_id` 指向它；若该 mission 已有 `mission_chats` 行，按
  `created_at` 顺序迁入 `thread_messages`（`role` 保持，`content` 保持，
  `proposed_followup_mission_id` 存入 `metadata`）。
- `preflight_sessions` / `mission_contracts` / `mission_deliveries` / `mission_reports`
  保持 mission 级，不迁入 Thread（它们是 Mission 产物）。
- 迁移幂等：重复执行不重复建 Project/Thread；用 `schema_migrations` 记录新迁移名。

---

## 3. 信息架构与导航

### 3.1 一级结构

侧栏（Project 上下文）：

```
┌ ProjectSwitcher（当前项目名 ▾）
│
├ Threads
│   + New Thread
│   ◉ <Thread 标题>              ← 默认首页；带状态点/active mission 徽标
│   ○ ...
│
├ Missions
│   + New Mission（新建 Composer）
│   ◆ <Mission 标题> (stage dot)  ← 活动 / 最近 mission
│   ◇ ...
│
└ 底部：Insights · Settings
```

- 打开 Project 默认选中最近活跃的 **Thread**（空项目时展示 Thread 新会话页）。
- 顶部 Titlebar：面包屑 `Project / Thread` 或 `Project / Mission · Stage`；右侧保留
  TopBarMetrics、ApprovalCenter、主题、⌘K。
- 全局浮层：
  - **ApprovalCenter**（保留）：统一审批队列，Thread 与 Mission 共享同一数据源。
  - **CommandPalette**（扩展）：切换 Project/Thread/Mission、`New Thread`、`New Mission`、
    `Promote to Mission`、`Send Mission Note`、主题。
  - **PlannerProgressOverlay**（保留，导航目标改为 Mission stage）：Preflight 签约 /
    Quick Plan 等长任务进度；完成卡片 “查看 DAG” → 打开对应 Mission 的 `dag` stage。

### 3.2 视图清单（旧 → 新）

| 旧视图/组件 | 新归属 | 处置 |
| --- | --- | --- |
| `App` + `Sidebar` + `ui-store.activeView` | Project/Workspace 壳 + Thread 列表 | **重做**：导航 = `activeProjectId` / `activeThreadId` / `activeMissionId` / `activeMissionStage` |
| Thread 主页 | **新增**：单 ACP session 时间线 + composer + Mission 状态卡 + Handoff 摘要卡 | 新建（复用流式事件/消息渲染） |
| `MissionsView`（列表 + DAG + 编辑 + 确认/启动 + 交付区） | `MissionWorkspace` 阶段页 + 侧栏 Missions 列表 | **拆分重做**；复用 `TaskDAG`/`TaskDetailPanel`/`DefectPanel`/各 Dialog |
| `PreflightView` | Mission stage `preflight` / `contract` | 保留组件（PreflightChat/ContractPanel/ChoiceButtons…），去掉独立 `activeView` |
| `WorkspaceView`（agent grid/list/focus） | Mission stage `running` | 复用（AgentGridView/AgentStreamList/AgentTerminalPane/CostSummaryBar/MissionNoteBar/AgentPaneMenu） |
| `AgentsView`（占位） | 删除 | 合并到 `running` stage 的 agent 列表；侧栏不再有 agents 一级项 |
| `ReviewView` | Mission lane `review`（运行中/完成后均可进入） | 复用 DiffFileTree/DiffViewer/ReviewActionBar/EvalSummaryBar；补 failed mission |
| `ReportView` | Mission stage `report` | 复用 ReportView 正文/组件；去掉 `activeReportMissionId` 依赖 |
| `DeliveryWorkspace` | Mission stage `delivery` + Thread Handoff 摘要卡 | 复用卡片/快照渲染 |
| `MissionChatPanel` | **Thread 主页**（原 mission chat 迁移为 Thread 消息） | 合并；follow-up proposal 卡与 ApprovalCenter 统一为同一确认链路 |
| `InsightsView` | 侧栏底部 Insights | 保留；点击 anomaly → 打开对应 Mission `report` |
| `SettingsView` | 全局 Settings | 保留；配置统一（provider/model/审批策略/rework 开关） |
| `ApprovalCenter` / `ApprovalCard` | 全局 | 保留 |
| `CommandPalette` / `SidebarAgentList` | 全局 / running stage | 扩展；`SidebarAgentList` 点击 → 对应 Mission `running` 的 agent focus |

### 3.3 导航状态（取代 `activeView`）

```ts
type NavState = {
  activeProjectId: string | null;
  activeSection: "threads" | "missions" | "insights" | "settings";
  activeThreadId: string | null;   // threads section 必填
  activeMissionId: string | null;  // missions section 或 thread 内联时
  activeMissionStage: MissionStage | null;
  overlays: { approvalCenterOpen: boolean; paletteOpen: boolean; ... };
};
```

- 不使用 URL 路由也可以，但**状态必须单一来源、可序列化**（Zustand `ui-store` 内一个
  `nav` 切片即可），刷新/切换视图后不丢失当前 Mission/Thread 上下文。
- `activeMissionStage` 的合法值由 §4 推导，不单独持久化业务状态。

---

## 4. Mission 阶段模型与状态机

### 4.1 权威状态

DB `missions.status` 仍是唯一权威：`draft | preflight | planned | running | completed | failed`。
`MissionStage` 是**派生**的 UI 阶段，避免双写：

| Stage | 推导条件（按序优先匹配） | 主要界面 |
| --- | --- | --- |
| `draft` | `status = draft` 且无 tasks 且无 contract items | Mission Composer / 草稿说明 |
| `preflight` | `status = preflight` 且 contract 尚无 scope item（尚在澄清） | Preflight 对话 + 契约面板（只读草稿态） |
| `contract` | `status = preflight` 且 contract 已有 scope item 且未 signed | 契约审阅/编辑 + Sign Contract |
| `dag` | `status = planned`，或 `status = draft` 且已有 tasks（编辑中） | DAG 画布 + TaskDetailPanel + Confirm/Start |
| `running` | `status = running` | Agent 监控（grid/list/focus）+ 控制面 + Review lane |
| `delivery` | `status ∈ {completed, failed}` | Delivery 快照 + “继续对话/查看报告” |
| `report` | 同上且存在/可生成 `mission_reports` | Report 全文（TOC/对照/导出） |

补充：
- Quick Plan 路径：`draft → dag`（跳过 preflight/contract）。
- `review` 不是串行 stage，而是一条**并行 lane**：从首个 task/agent 完成起即可进入（含
  `running` / `delivery`）；入口在 Mission Workspace 的 stage 栏与 agent 卡片上。
- `report` 同样在终态后作为 `delivery` 的二级 tab（与 “View Full Report” 等价）。

### 4.2 Mission 状态机（权威 + 事件）

```
                 ┌──────────── Preflight 路径 ────────────┐
  createMission  │ start_preflight                        │ sign_contract
  ─────────────▶ draft ─────────────▶ preflight ──────────▶ planned ──┐
       │                                                              │
       └──── plan_mission (Quick Plan) ───────────────────────────────┘
                                                                      │
                                              confirm_mission ▲       │ start_mission_execution
                                             (draft→planned)  │       ▼
                                                                  running
                                                                  │   │  │
                                                       terminal │   │  └─▶ (重新进入?) 
                                                                  ▼   ▼
                                                       completed / failed
                                                              │
                                                              ├─ handoff_mission_to_thread
                                                              ├─ restart_mission → planned / running
                                                              └─ stop → failed
```

### 4.3 阶段跳转规则

| 当前阶段 | 用户动作 | 触发 | 结果 / 目标 |
| --- | --- | --- | --- |
| Thread（idle） | `Promote to Mission`（或 Composer 新建） | `promote_thread_to_mission` / `create_mission_from_composer` | 创建 draft Mission，`origin_thread_id` 绑定；进入 Mission `draft`（Composer 可选直接 Quick Plan/Preflight） |
| Mission `draft` | 描述 + 选仓库来源 + 选模式 | `start_preflight` → `preflight`；或 `plan_mission` → `planned`/`dag` | 自动进入对应 stage；取消保留 draft |
| `preflight` | 发消息 / 选 choice / 切 mode | `send_preflight_message` 等 | 停留；contract 首次出现 scope item → 派生为 `contract` |
| `contract` | 修改/删除条目、配置预算与阈值 | `add/remove_contract_item` / `update_contract_config` | 停留 |
| `contract` | `Sign Contract` | `sign_contract`（Planner 任务生成 + 依赖约简） | `planned` → `dag`；浮层完成可一键打开 DAG |
| `dag`（draft 且有 tasks） | `Confirm And Start` | `confirm_mission` + `start_mission_execution` | 先 `planned` 再 `running`；选 workspace 后自动切 `running` |
| `dag`（planned） | 编辑节点/依赖/增删 task | `add/update/delete_task`、`set_task_dependencies` | 停留 |
| `dag`（planned） | `Start Mission` | `start_mission_execution`（选择/确认 repo_path） | `running`；自动进 `running` stage |
| `running` | 发 Thread 消息（控制面） | 路由为 mission note / 审批 / rework（§6.1） | 停留 |
| `running` | 任一 agent 完成 | evaluator 自动跑；任务完成推进 | 可进入 `review` lane；仍留在 `running` |
| `running` | 全部有效 task 完成 | scheduler tick → terminal delivery snapshot → frontier merge | `completed` → **自动 handoff 回 `origin_thread`**；同时保留 `delivery`/`report` 可回看 |
| `running` / `delivery` | `Request Rework`（DAG/节点/Review/AgentPane） | `request_task_rework` → 下一个 tick 展开 cascade wave | 停留；若已终态则重新回到 `running`（按现有后端语义） |
| `delivery` | `View Full Report` | 打开 `report` stage | 停留 |
| `delivery` | `继续对话` / 自动返回 | 跳转 `origin_thread` | Thread 显示 Handoff 摘要卡 |
| 任意 | Stop | `stop_mission_execution` | `failed` → handoff 回 Thread（结果卡标注失败） |
| `completed`/`failed` | Restart（full / failed_only + auto_start） | `restart_mission` | `planned` 或重启后 `running`；若 auto_start 失败则停在 `dag` 并弹 StartMissionDialog |
| 任意（非 running） | Delete | `delete_mission` | 回到 Project / Thread |
| Thread（handoff 后） | 继续对话（小改） | 单 agent 直接处理 | 停留 Thread |
| Thread（handoff 后） | 大改 → chat 调用 `propose_followup_mission` 或用户再 Promote | `confirmFollowupProposal`（统一确认链路） | 生成子 Mission（`parent_mission_id`，`origin_thread_id` = 本 Thread）→ `draft` → 自动 Quick Plan |
| 任意 | 导出/导入模板 | `export/import_mission_template` | 文件；导入生成新 Mission（挂当前 Project） |

**跳转设计约束**：
- 所有阶段切换写 `activeMissionStage` 并保存在导航状态；不依赖全局浮层按钮作为唯一路径。
- Mission 终态回 Thread 是**自动**的（默认开启）：若用户正在 Mission 的 `review` / `report` /
  `delivery` 等只读界面，可在显示结果卡的同时提供“留在当前页”快捷入口，不丢上下文。
- 任何阶段的深链都可由 `(projectId, missionId, stage)` 恢复；`preflight`/`contract` stage
  不再依赖 `activePreflightMissionId`。

---

## 5. Thread 状态机与会话生命周期

### 5.1 Thread 状态

```
 idle ──send message──▶ running ──turn done──▶ idle
   ▲                      │  │
   │                      │  └─ permission request ─▶ awaiting_approval ──resolved──▶ running
   │                      │
   │                      └─ interrupt/stop ─▶ idle（保留已有消息）
   │
   ├─ promote / spawn mission ─▶ mission_active ──mission terminal + handoff──▶ idle
   └─ error（provider/协议错误）─▶ error ──retry/新 turn──▶ running
```

- `mission_active` 期间 `threads.active_mission_id` 非空；Thread composer 走控制面路由（§6.1）。
- 同一 Thread 同时只允许一个 in-flight turn 或一个活动 Mission；新消息在 `running` 期间排队或
  提示中断（默认禁止并发 turn，避免 ACP session 交错）。
- `thread_messages.kind` 记录时间线条目：`text / reasoning / tool_use / tool_result /
  checkpoint / approval / handoff / mission_event / error`；Mission 状态变化以
  `mission_event` 摘要（低噪声）写入 Thread，不搬运 agent 全量日志。

### 5.2 ACP session 生命周期

现有 harness（`src-tauri/src/harness/acp.rs`）已支持 `session/new | session/resume |
session/load` 与 `session/set_model | session/set_mode`，按 capabilities 选择。Thread 层规则：

1. **首次发送**：`session/new` → 持久化 `threads.acp_session_id`、`profile`、`model`。
2. **后续 turn / 重新打开 Thread**：若存在 `acp_session_id`，优先 `session/resume`；服务端
   只声明 `load` 则 `session/load`；都不支持或 resume 失败/会话过期 → `session/new` + 注入
   最近一次 Handoff/Thread 摘要（fallback）。
3. **上下文超限（context overflow）**：捕获 harness 的上下文超限错误（或 `context_stats`），
   触发 `session/new` + compact digest（最近 N 轮摘要 + 最近 Handoff Artifact 的
   `context_digest`）；旧 session 标记为 closed 但保留历史消息。
4. **配置归属**：Thread 默认继承 Project/全局的 provider、model、profile、权限策略；Thread
   级覆盖写 `threads.model/profile/permission_policy`。Mission 的 agent session 仍使用各自
   的 profile（planner/coding/evaluator/chat），不共享 Thread session id。
5. **并发**：不同 Thread 可并发；同一 Thread 串行。每个 Thread 的 prompt 生命周期事件通过
   `thread-stream`（或复用 `onAgentStream` 形状）推给前端。
6. **中断**：发送 ACP `session/cancel`，保留 session id 供下一次 resume；UI 状态回 `idle`。
7. **Mission 期间不使用 Thread 的 ACP session 跑 agent 工作**，以免两条上下文互相污染；
   Mission 完成通过 Handoff 摘要回注。

---

## 6. 会话与上下文协议

### 6.1 Thread 作为 Mission 控制面（运行中）

当 Thread 存在活动 Mission（`mission_active`）：

| Thread 行为 | 路由 | 后端命令 / 事件 | UI 呈现 |
| --- | --- | --- | --- |
| 用户发送普通消息 | 默认转成 Mission Note（广播给活动 agents 或经现有 mission note 机制） | `inject_mission_note({ mission_id, content })` | Thread 消息显示为 note 气泡 + Mission 状态卡更新时间 |
| 用户选择“与 agent 对话” | 对特定 agent 注入 note | `inject_agent_note({ agent_id, content })` | 同上，带 agent 标签 |
| 审批请求（tool/fetch/budget/chat_commit/escalation） | 进入统一审批队列 | `approval_requests` + `approval-requested` 事件 | Thread 内联 `ApprovalCard` + Titlebar ApprovalCenter badge（同一行数据） |
| 用户点 Stop | 停止 Mission | `stop_mission_execution` | Mission → failed → handoff |
| 用户发起 Rework（通过 Mission 卡/Review） | 创建 defect | `request_task_rework` | Thread 显示 `mission_event` 摘要 |
| 用户发送消息但 Mission 已进入终态 | 走正常单 agent chat（§6.3） | Thread ACP session | 普通 assistant 回复 |

- Mission 运行期间，Thread 时间线只追加**摘要级** `mission_event`（如 “Agent A completed
  3/7 tasks”“Rework wave 1 spawned”“Approval needed: bash …”），不镜像 agent 流式输出。
- `inject_mission_note` 现有语义：给运行中的 mission 注入一条用户指导，参与 planner/agent
  上下文；Phase 1 复用之。

### 6.2 结果回交：Mission 终态 → Handoff → Thread

```
scheduler 判定 terminal
  → persist delivery snapshot（已有）
  → 生成 Handoff Artifact（handoff-artifact.schema.json，字段见下）
  → INSERT thread_handoffs + thread_messages(kind='handoff', role='system')
  → emit 'thread-handoff-ready' / 'mission-status-changed'
  → 若 mission.origin_thread_id 存在：
        UI 导航到该 Thread（默认）；Thread 时间线末尾显示 MissionResultCard
  → 下一次该 Thread 发起 ACP turn 时：
        在 session（resume/new）上下文里注入 context_digest（有字符预算）
```

**Handoff Artifact 结构**（完整 schema 见 [`handoff-artifact.schema.json`](./handoff-artifact.schema.json)）：

| 字段 | 用途 |
| --- | --- |
| `schema_version`, `artifact_id`, `created_at` | 版本与标识 |
| `mission.id/title/status` | 来源 Mission 与终态（completed/failed） |
| `origin_thread_id`, `parent_mission_id` | 归属与 lineage |
| `summary` / `outcome` | 面向用户与 Thread 的短摘要（≤ 600 字符） |
| `contract` | 是否签约、预算、质量阈值、scope/constraints/exclusions/assumptions 摘要 |
| `deliverables[]` | 主交付物/如何验证/如何使用（映射 `mission_deliveries` items/how_to_use） |
| `changes` | repo_path、分支、merge 状态、合并冲突、改动文件列表、commit |
| `verification[]` | 测试/校验命令与结果 |
| `known_limitations[]` | 已知限制/保持不变的假设 |
| `open_defects[]` | 未解决缺陷（severity/blocker） |
| `artifacts` | delivery/report/contract/diff/task_graph 的引用 id（懒加载，不塞全文） |
| `cost` | 总成本、token、时长、agent 数、任务完成/失败数 |
| `context_digest` | 压缩后的上下文文本（注入 Thread session；预算建议 ≤ 4 KB） |
| `suggested_next_actions[]` | 建议的下一步（可选） |
| `injection` | 注入方式（`auto`/`resume`/`new_session`）、字符数、消息 id |

**注入预算与策略**：
- `context_digest` 最大 4096 字符；超出时按优先级截断：`outcome` → `deliverables` 标题 →
  `verification` 失败项 → `open_defects` → `changes` 统计；报告正文不注入。
- Artifact 完整 JSON 落库（`thread_handoffs`），并按需通过 Report/Delivery 查看；不整体
  塞进 ACP session 上下文。
- 失败 Mission 也要生成 Handoff（`status='failed'`，突出 `error_summary` / `open_defects` /
  失败任务），Thread 结果卡给出 “查看失败任务 / 重试 / 继续对话” 入口。

### 6.3 Follow-up 统一

- Handoff 之后 Thread 回到 `idle`（单 agent session），用户 “小改” 直接由单 agent 完成。
- 当单 agent 判断是大改，调用 MCP 工具 `propose_followup_mission` → **唯一确认源**是
  `approval_requests(kind='escalation')`：
  - Thread 时间线内显示的 Proposal/Approval 卡与 Titlebar ApprovalCenter 的 ApprovalCard
    读取同一条记录，任一处 Approve/Reject 后双方同步消失。
  - Approve → `confirm_followup_proposal` 创建子 Mission：`parent_mission_id` = 父 Mission，
    `origin_thread_id` 沿用当前 Thread；自动进入 `draft` 并按既有逻辑触发 Quick Plan。
  - Reject → `reject_followup_proposal`，当前 Thread 继续直接执行（`force_direct`）。
- 用户也可以主动从 Thread 触发 `Promote to Mission`（`promote_thread_to_mission`），等价于
  手动发起子 Mission。
- 子 Mission 完成后再次 Handoff 回同一 Thread，形成链式闭环。

---

## 7. 界面清单（沿用 / 重做 / 新增 / 删除）

| 类别 | 项 | 说明 |
| --- | --- | --- |
| 沿用（直接复用） | `ApprovalCenter`、`ApprovalCard`、`RejectDialog` | 全局；数据源不变 |
| 沿用（直接复用） | `TaskDAG`、`TaskDetailPanel`、`TaskEditDialog`、`AddTaskDialog`、`ReworkRequestDialog`、`DefectPanel` | 进入 Mission `dag` / `running` stage |
| 沿用（直接复用） | `DiffFileTree`、`DiffViewer`、`ReviewActionBar`、`EvalSummaryBar` | Mission `review` lane；补 failed mission 过滤 |
| 沿用（直接复用） | `AgentGridView`、`AgentStreamList`、`AgentTerminalPane`、`AgentPaneMenu`、`CostSummaryBar`、`MissionNoteBar` | Mission `running` stage |
| 沿用（直接复用） | `ReportView` 章节组件、`ContractCompareOverlay`、`DeliveryWorkspace` 快照渲染、`InsightsView` | Mission `report` / `delivery` / 侧栏底部 |
| 沿用（改造） | `PreflightView` 组件集（`PreflightChat`、`ContractPanel`、`ChoiceButtons`、`ModeSwitch`、`StatusBar`、`ReasoningPanel`、`DecisionTimeline`） | 嵌为 Mission `preflight`/`contract` stage，去掉 `activePreflight` 依赖 |
| 沿用（改造） | `PlanMissionDialog` | 拆成 `MissionComposer`（进入 Mission `draft` stage 或弹窗） |
| 沿用（改造） | `StartMissionDialog` | 保留在 `dag` stage 的启动按钮内 |
| 重做 | `App`/`Sidebar`/`Titlebar`/`CommandPalette`/`ui-store` | Project/Thread/Mission 三级导航；单一 nav 状态 |
| 新增 | **ThreadView**（时间线 + composer + Mission 状态卡 + Handoff 结果卡 + Promote 按钮） | 单 agent 主场 |
| 新增 | **MissionWorkspace**（阶段 Stepper：Draft/Preflight/Contract/DAG/Running/Review/Delivery/Report） | 原 `MissionsView` 的 DAG 区 + 各视图统一壳 |
| 新增 | **MissionComposer** | 新建 Mission / 从 Thread Promote |
| 删除 | `AgentsView`（占位） | 合并进 Mission `running` |
| 删除 | 旧 `activeView` 的 `preflight`/`report` 独立视图与 `activePreflight*`/`activeReportMissionId` | 由 nav 状态与 `activeMissionStage` 取代 |
| 删除/收敛 | `MissionChatPanel` 独立组件形态 | 并入 ThreadView；数据源改用 thread API |
| 删除/收敛 | `Merge All` 占位 toast | Phase 3 明确实现或移除；Review action 语义同阶段定稿 |

---

## 8. 与现状痛点的对应（可追溯）

| 现状问题（2026-12-29 审计） | 本设计的解决点 |
| --- | --- |
| Preflight / Report 不在侧栏，靠隐藏入口 | 均为 Mission stage；任意 `(missionId, stage)` 可深链恢复 |
| Preflight 完成仅靠全局浮层、清空上下文 | Sign 后进入 `dag` stage；浮层只是辅助进度，不作为唯一跳转 |
| Workspace 无返回 DAG 按钮；filterMissionId 错位 | Mission Workspace stage 栏常驻；`running` 归属显式 `activeMissionId` |
| Review 仅 running/completed、review action 仅审计、Merge All 占位 | Phase 3 明确取舍并在 review lane 内暴露 failed mission；UI 不误导 |
| AgentsView 占位、⌘K New Mission 仅导航 | 删除占位；⌘K 直接调用 `New Thread` / `New Mission` / `Promote to Mission` |
| Rework / Kill+Restart 语义分散 | 统一入口约定：Rework = 克隆+级联消耗 wave；Kill+Restart = 原地重跑；两处入口共用同一 dialog/说明 |
| Follow-up 双确认入口 | 统一到 `approval_requests` 单一源，Thread 卡片与 ApprovalCenter 同步 |
| 上下文散落 store（activePreflight/activeReport/activeAgent） | nav 单一状态 + `threads.active_mission_id` 持久化 |
| Mission 生命周期操作藏在 hover 菜单 | Mission header 常驻操作区（Start/Stop/Restart/Export/Delete 按状态显示） |

---

## 9. Phase 1 预留接口与命令（草案）

**DB（迁移）**：见 §2.2；新增 `projects`、`threads`、`thread_messages`、`thread_handoffs`，
`missions` 加 `project_id`、`origin_thread_id`、`parent_mission_id`。

**IPC 命令草案**（Rust `commands/thread.rs`、扩展现有 command）：

- `create_project` / `list_projects` / `get_or_create_project_for_repo`
- `create_thread({ project_id, title?, model?, profile? })` / `list_threads({ project_id })`
  / `get_thread` / `rename_thread` / `archive_thread`
- `send_thread_message({ thread_id, content })` / `interrupt_thread({ thread_id })`
  / `list_thread_messages({ thread_id })` / `resume_thread_session({ thread_id })`
- `promote_thread_to_mission({ thread_id, prompt })` → `{ mission_id, stage: "draft" }`
- `create_mission_from_composer({ project_id, prompt, repo_source })` → 创建 Mission + Mission Thread
- `handoff_mission_to_thread({ mission_id })` → 返回 `HandoffArtifact`（终态时自动调用）
- `get_thread_handoff({ thread_id })` / `list_thread_handoffs({ thread_id })`
- 既有 mission/agent/rework/review/report 命令全部保留，仅由 MissionWorkspace 调用。

**事件草案**：
- `thread-message-created` / `thread-stream` / `thread-status-changed`
- `thread-handoff-ready`（替代/补充 `mission-delivered` 用于 UI 回 Thread）
- `mission-stage-changed`（可选派生事件，或前端从 mission-status-changed 推导）
- 既有 `agent-*`、`task-*`、`mission-status-changed`、`approval-*`、`preflight-*`、`rework-*`
  事件语义不变，供 Mission stage 使用。

**Phase 1 验收场景（脱离 UI 的命令/测试）**：
1. 创建 Project/Thread → 发消息 → 创建 ACP session 并持久化 → 第二个 turn 走 resume/load。
2. 在 Thread 上 `promote_thread_to_mission` → 生成 draft Mission（origin_thread_id 正确）。
3. 走 Quick Plan 或 Preflight+Sign 到 planned → start → 完成（可用既有测试 fixture 模拟）→
   自动生成 Handoff Artifact、插入 thread 消息、返回 Thread。
4. 失败/Stop 路径同样生成 failed Handoff。
5. `confirm_followup_proposal` 创建子 Mission 且 origin_thread_id 指向同一 Thread。

---

## 10. 开放问题（Phase 1 前需确认）

1. **ACP session resume 的跨进程稳定性**：`session/resume` 对已过期/丢失 session 的错误码
   需在 `harness/acp.rs` 中区分“session 不存在”与“网络/协议错误”，以决定 fallback 到
   `session/new` 的条件（当前代码已有 `choose_session_method`，需要实测验证）。
2. **Mission 期间的 Thread Note 路由**：`inject_mission_note` 是广播到全部活动 agent 还是
   仅 scheduler/planner 注入口？Phase 1 以现有语义为准，若语义不清则在 Thread 侧增加目标选择
   （mission note / agent note）。
3. **自动回 Thread 的时机**：默认自动切 Thread；若用户正在 Mission 的 Review/Report 阅读，
   则改为 “Toast + 结果卡 + 手动返回”？建议：仅当当前页面是 `running`/`delivery` 时自动回；
   在 `review`/`report` 阅读态不强制切走（避免打断），以 Thread 内结果卡和 badge 提示。
4. **同一 Thread 活动 Mission 上限**：建议 1（并发发起时排队或引导新建 Mission Thread）。
5. **已有历史数据归属**：旧 mission 每个生成 Mission Thread 还是仅在需要时生成？建议迁移时
   全部生成，保证 `origin_thread_id` 非空，便于统一导航。
6. **命名与数据目录**：Product 名（CodeAgentCLI Desktop / CodeAgent Desktop）与 Tauri
   identifier 迁移策略在 Phase 5 定稿；Phase 1 保持现有 identifier 避免破坏用户数据。
