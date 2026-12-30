import { invoke as tauriInvoke } from "@tauri-apps/api/core";

/**
 * 包一层 invoke：当 Tauri IPC bridge 不可用（例如开发时直接用浏览器访问
 * vite dev server，或者 webview 还没注入 `window.__TAURI_INTERNALS__`）时，
 * `invoke()` 会**同步**抛出 `Cannot read properties of undefined (reading 'invoke')`。
 *
 * 该同步 throw 会把任何 useEffect 回调炸掉，React 在没有 ErrorBoundary
 * 兜底时会 unmount 整棵 tree，最终表现为白屏。
 *
 * 这里把同步 throw 转成 rejected promise，让所有 `.catch(...)` 路径正常
 * 工作。配合 `App.tsx` 里的 ErrorBoundary，至少 UI 不会再因 IPC 不可用而全白。
 */
function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return tauriInvoke<T>(cmd, args);
  } catch (err) {
    console.warn(`[ipc] invoke("${cmd}") threw synchronously, IPC bridge unavailable`, err);
    return Promise.reject(err instanceof Error ? err : new Error(String(err)));
  }
}

export interface AppInfo {
  version: string;
  data_dir: string;
}

// ---------- Mission / Task types ----------

export type MissionStatus = "draft" | "preflight" | "planned" | "running" | "completed" | "failed";
export type TaskStatus = "pending" | "ready" | "running" | "completed" | "failed" | "cancelled";
export type Complexity = "low" | "medium" | "high";

export interface MissionInfo {
  id: string;
  title: string;
  description: string;
  status: MissionStatus;
  total_cost_usd: number;
  created_at: string;
  task_count: number;
  completed_count: number;
}

export interface TaskInfo {
  id: string;
  mission_id: string;
  title: string;
  description: string;
  status: TaskStatus;
  complexity: Complexity;
  assigned_agent_id: string | null;
  created_at: string;
  completed_at: string | null;
  /** FM-15 v2.2 (S4): 角色 / 富语义字段。后端始终下发；旧 mission 默认值为 implementer。 */
  role?: string;
  expected_output?: string | null;
  /** 列表型字段以原始 JSON 字符串透传（后端写入时即为 JSON），前端按需 parse。 */
  additional_skills_json?: string | null;
  produces_artifacts_json?: string | null;
  consumes_artifacts_json?: string | null;
  file_scope_hints_json?: string | null;
  /** 最近一次失败原因（带分类前缀：timeout: / max_steps: / guardrail: / cancelled: / agent_error: 等） */
  last_error?: string | null;
  /** 最近一次失败时间（UTC ISO8601） */
  last_failed_at?: string | null;
  /**
   * Explicit Merge Node v1：节点类型。
   * - `"work"`（默认）：普通 task；老 mission 兜底也是 work
   * - `"merge"`：planner 自动注入的 merge 节点，复用同一套 AgentEngine 跑
   *   "合并两路 worktree + 跑 verify_command + task_complete" 流程
   *
   * TaskDAG 据此渲染菱形 icon + 紫色描边。
   */
  kind?: TaskKind;
  /**
   * Explicit Merge Node v1：仅 `kind === "merge"` 时非空；JSON 数组形式存的
   * 2 个 parent task DB id（二叉 reduction tree 保证）。前端 hover merge 节点
   * 时展开"合并了哪两个 task"。
   */
  merge_parents_json?: string | null;
  /**
   * 返工闭环（迁移 044）：本节点所属返工链的链根 task id。
   * `null` = 原始节点（未经返工，或它自己就是链根）。
   */
  original_task_id?: string | null;
  /** 返工闭环：第几次尝试，从 1 开始。`> 1` 时 DAG 画 `#N` 徽章。 */
  iteration?: number;
  /**
   * 返工闭环：非 null 表示本节点已被该 id 的克隆取代，仅作审计留存。
   *
   * **这不是一个 status。** 一个 completed 节点被 supersede 之后 status
   * 仍是 `completed`——它确实跑完过，只是不再被采信。所以 `TaskStatus`
   * 没有新增取值，所有既有的 status switch / 颜色映射零改动。
   */
  superseded_by?: string | null;
  /** 返工闭环：这次返工的理由，注入克隆节点 prompt 的 `[Rework Context]` 段。 */
  rework_reason?: string | null;
}

/** 返工 defect 的来源通道，与迁移 044 的 CHECK 约束一一对应。 */
export type DefectSource =
  | "downstream_agent"
  | "evaluator"
  | "human"
  | "merge_conflict"
  | "verify_failure";

export type DefectSeverity = "blocking" | "major" | "minor";

export type DefectStatus = "open" | "accepted" | "rejected" | "resolved";

/**
 * 一条返工投诉。后端以 camelCase 下发（与 snake_case 的 `TaskInfo` 不同——
 * `TaskInfo` 是历史遗留，新载荷统一 camelCase）。
 */
export interface DefectReport {
  id: string;
  missionId: string;
  targetTaskId: string;
  /** 人工通道为 null；agent 上报时是上报方的 task id。 */
  reporterTaskId: string | null;
  source: DefectSource;
  severity: DefectSeverity;
  artifactRef: string | null;
  evidence: string;
  description: string;
  status: DefectStatus;
  rejectionReason: string | null;
  /** 被受理后，因它而生的那个克隆节点。 */
  resolutionTaskId: string | null;
  createdAt: string;
  resolvedAt: string | null;
}

/** `get_rework_summary` 的返回：用量 + 配置上限一并下发，省一次 config 拉取。 */
export interface ReworkSummary {
  wavesUsed: number;
  budgetExhaustedAt: string | null;
  openDefects: number;
  totalDefects: number;
  supersededTasks: number;
  /** 活跃节点里最大的 iteration。 */
  maxIteration: number;
  maxWaves: number;
  maxIterationsPerTask: number;
  enabled: boolean;
}

export interface ExplorationCacheStats {
  totalEntries: number;
  toolMemos: number;
  pitfalls: number;
  envFacts: number;
  totalHits: number;
  bytesSaved: number;
}

export interface RequestReworkResponse {
  defectId: string;
  /** 命中去重时为 true，`defectId` 指向已存在的那条。 */
  deduplicated: boolean;
  wavesUsed: number;
  maxWaves: number;
}

/** Explicit Merge Node v1：与后端 NodeKind 枚举对齐。 */
export type TaskKind = "work" | "merge";

/**
 * FM-15 v2.3 边语义分类。
 * - `producer`：携带 code_module / test_module / config 等实物 artifact 的边；DAG 默认显示。
 * - `reference`：携带 design_doc / api_spec / schema / docs / report 等文档型 artifact 的边；
 *   DAG 默认隐藏（toggle 可打开），目的是缓解长 DAG 中"一份架构文档扇出 N 条边"的视觉噪音。
 *
 * 当前调度路径**不区分** kind——reference 边仍然要等上游 completed 才能拿到 artifact。
 * 这个字段是纯视觉/元数据标签，为未来"外部参考资料解耦于 task"埋字段。
 */
export type DependencyKind = "producer" | "reference";

export interface DependencyInfo {
  task_id: string;
  depends_on: string;
  /** FM-15 v2.2 (S4): 该依赖边上承载的 artifact id 列表，JSON 字符串。 */
  artifact_refs_json?: string | null;
  /** FM-15 v2.3：边语义分类。旧 mission 默认为 `producer`。 */
  kind?: DependencyKind;
}

export interface MissionDetail {
  mission: MissionInfo;
  tasks: TaskInfo[];
  dependencies: DependencyInfo[];
}

export type RepoOrigin = "from_scratch" | "from_existing";

export interface CreateMissionRequest {
  title: string;
  description: string;
  /** FM-15 v2.2 / FR-18: 必填（S3 起前端全量传值）。 */
  repo_origin?: RepoOrigin;
  /** from_existing 必填；from_scratch 时由后端按 mission slug 生成。 */
  repo_path?: string;
}

export interface CreateMissionResponse extends MissionInfo {
  repo_path: string | null;
  repo_origin: RepoOrigin | null;
}

export interface PlanMissionRequest {
  /** FM-15 v2.2 (S2): mission-first。先 createMission 拿到 mission_id，再 plan。 */
  mission_id: string;
}

export interface PlanMissionResponse {
  mission_id: string;
  tasks: TaskInfo[];
  /** FM-15 v2.2: PlannerEngine 路径下产生的 session id（旧路径为 null/undefined） */
  planner_session_id?: string | null;
}

// FM-15 v2.2 Slice 1: Planner Loop session inspection

export interface PlannerSessionRow {
  id: string;
  mission_id: string | null;
  kind: string;
  contract_id: string | null;
  repo_path: string;
  description: string;
  status: "running" | "completed" | "failed" | "cancelled";
  total_steps: number;
  total_tokens: number;
  error_message: string | null;
  created_at: string;
  completed_at: string | null;
}

export interface PlannerStepRow {
  id: string;
  session_id: string;
  step_no: number;
  kind: string;
  tool_name: string | null;
  tool_args: string | null;
  tool_result: string | null;
  text_content: string | null;
  tokens_used: number;
  created_at: string;
}

export interface UpdateTaskRequest {
  task_id: string;
  title?: string;
  description?: string;
  status?: string;
}

export interface AddTaskRequest {
  mission_id: string;
  title: string;
  description: string;
  complexity: Complexity;
  depends_on: string[];
}

export interface SetTaskDependenciesRequest {
  task_id: string;
  depends_on: string[];
}

// ---------- Config ----------

export interface ConfigResponse {
  default_model: string;
  base_url: string;
  provider: string;
  max_concurrent_agents: number;
  has_api_key: boolean;
  /** Coding Agent 单任务最大步数（FR-11 硬上限） */
  max_agent_steps: number;
  /** Coding Agent wall-clock 超时（秒），整个任务从开始到结束 */
  agent_timeout_seconds: number;
  /** LLM 流式相邻 chunk 的静默上限（秒），0 表示关闭 idle 检测 */
  agent_step_idle_seconds: number;
  /**
   * Coding Agent / Chat 单次 LLM 请求的 max_tokens。
   * 撞顶会自动升档重试一次；初值太低时推理模型会把整个预算烧在 thinking 上。
   */
  agent_max_output_tokens: number;
  /** Pre-flight / Planner 单次 LLM 请求的 max_tokens。同上。 */
  planner_max_output_tokens: number;
  /** i18n: BCP 47 tag, e.g. "en-US" / "zh-CN" */
  language: string;
  /**
   * Single-Agent Uplift P0-2：累计输出 token 软上限，0 = 关闭。
   * 命中阈值或边际收益递减时引擎注入 "wrap up" 提示促 task_complete。
   */
  agent_output_token_budget: number;
  /**
   * Single-Agent Uplift P1-2：fallback 模型名，空 = 关闭。
   * 主模型过载（5xx）/ 限速（429）时自动切换重发当前 step。
   */
  agent_fallback_model: string;
  /** P1-2：true（默认）= 切换后保持 fallback；false = 下一 step 重试主模型 */
  agent_fallback_sticky: boolean;
  /**
   * Single-Agent Uplift P2-1 Phase C：是否允许加载 workspace 的 `.agent_swarm/hooks.json`
   * 中定义的 CommandHook。默认 false。**RCE 风险**，仅在开发者明确审计 hook 后才打开。
   * 详见后端 AppConfig.allow_command_hooks 字段文档。
   */
  allow_command_hooks: boolean;
  /**
   * Explicit Merge Node v1：是否启用 DAG 多 parent 汇合点的显式 Merge 节点。
   * 默认 false。开启后 planner 在新 mission 自动注入 N-1 个 binary merge node
   * （N = parents），每个 merge node 是一个独立 agent 实例，复用同一套 AgentEngine。
   * 详见 docs/research/explicit-merge-node/proposal.md。
   */
  enable_explicit_merge_node: boolean;
  /**
   * Explicit Merge Node v1：merge agent task_complete 时必须跑过的 build/lint/test
   * 命令（mission 级 verify_command 优先；未配则用此全局默认）。空 = 不强制。
   * 例：`cargo check`、`npm run build`、`pnpm test`。
   */
  merge_verify_command: string;
  /**
   * 返工闭环（迁移 044）：下游发现上游有问题时，是否允许把上游节点连同已跑过
   * 的下游一起克隆重跑。默认 **true**。
   *
   * 与 `enable_explicit_merge_node` 默认 false 的先例不同：merge node 是"改变
   * DAG 形状"的可选特性，关掉后行为字节对等；返工闭环修的是已知的端到端交付
   * 失败（下游只能绕开上游 bug，最终 0 commit 合入），默认关闭等于这套东西
   * 全是死代码。风险由 `max_total_rework_waves` / `max_iterations_per_task`
   * 双层预算兜住。
   */
  enable_rework_loop: boolean;
  /** 单个 mission 允许的返工波次总数（断路器外层）。默认 5。 */
  max_total_rework_waves: number;
  /** 单个节点允许的最大尝试次数（断路器内层）。默认 3。 */
  max_iterations_per_task: number;
  /** evaluator 打分低于 quality threshold 时是否自动开 defect。默认 true。 */
  rework_auto_trigger_evaluator: boolean;
  /**
   * 并行 agent 共享探查缓存：把只读探查工具的结果、shell 失败的坑、
   * 构建/测试命令这类"全 mission 共享的事实"沉淀下来，避免每个 agent
   * 各自把同一个代码库重新摸一遍。默认 true。
   */
  enable_exploration_cache: boolean;
  /** CodeAgentCLI 可执行文件路径覆盖；空 = 自动探测 */
  codeagent_binary: string;
}

export interface SetApiKeyRequest {
  provider: string;
  key: string;
}

export interface UpdateConfigRequest {
  default_model?: string;
  base_url?: string;
  provider?: string;
  max_concurrent_agents?: number;
  max_agent_steps?: number;
  agent_timeout_seconds?: number;
  agent_step_idle_seconds?: number;
  /** 单次输出上限，backend clamp 到 [1024, 524288] */
  agent_max_output_tokens?: number;
  planner_max_output_tokens?: number;
  /** i18n: BCP 47 tag, must be in backend SUPPORTED list */
  language?: string;
  /** P0-2: 0 = 关闭，否则上限会被 backend clamp 到 1,000,000 */
  agent_output_token_budget?: number;
  /** P1-2: 空字符串 = 关闭 fallback */
  agent_fallback_model?: string;
  /** P1-2 sticky flag */
  agent_fallback_sticky?: boolean;
  /** P2-1 Phase C：开关 CommandHook 加载（RCE 风险，谨慎打开） */
  allow_command_hooks?: boolean;
  /** Explicit Merge Node v1：启用显式 merge 节点 */
  enable_explicit_merge_node?: boolean;
  /** Explicit Merge Node v1：全局 verify_command 默认值 */
  merge_verify_command?: string;
  /** 返工闭环：总开关 */
  enable_rework_loop?: boolean;
  /** 返工闭环：mission 级波次预算（断路器外层） */
  max_total_rework_waves?: number;
  /** 返工闭环：单节点迭代上限（断路器内层） */
  max_iterations_per_task?: number;
  /** 返工闭环：evaluator 低分自动开 defect */
  rework_auto_trigger_evaluator?: boolean;
  /** 并行去重：共享探查缓存开关 */
  enable_exploration_cache?: boolean;
  /** CodeAgentCLI binary path override (empty = auto-detect) */
  codeagent_binary?: string;
}

export interface TestLlmConnectionRequest {
  provider?: string;
  base_url?: string;
  model?: string;
}

export interface TestLlmConnectionResponse {
  provider: string;
  model: string;
  latency_ms: number;
  sample_text: string;
  usage: {
    input_tokens: number;
    output_tokens: number;
    cache_read_input_tokens?: number;
    cache_creation_input_tokens?: number;
  };
}

// ---------- Agent ----------

export interface RunAgentRequest {
  task_description: string;
  workspace_path: string;
}

export interface RunAgentResponse {
  agent_id: string;
  status: string;
}

export interface AgentEventRecord {
  id: string;
  agent_id: string;
  step: number;
  kind: string;
  content: string;
  /// Single-Agent Uplift Phase 0.2: 结构化 payload（JSON 字符串）。前端按 kind 解析。
  meta?: string | null;
  created_at: string;
}

/// Single-Agent Uplift Phase 1.2: 后端 list_agent_todos 返回结构。
/// status 字段限定于 pending/in_progress/completed/cancelled（migration CHECK 强制）。
export interface AgentTodoRecord {
  id: string;
  agent_id: string;
  order_idx: number;
  content: string;
  status: string;
  updated_at: string;
}

export interface AgentDetail {
  id: string;
  name: string;
  status: string;
  current_step: number;
  tokens_used: number;
  cost_usd: number;
  created_at: string;
  updated_at: string;
}

// ---------- FM-04: Activity stream & cost tracking ----------

export interface ListAgentEventsRequest {
  mission_id?: string;
  agent_id?: string;
}

export interface MissionCostSummary {
  total_cost: number;
  total_input_tokens: number;
  total_output_tokens: number;
}

// ---------- FM-02: Scheduler ----------

export interface StartMissionRequest {
  mission_id: string;
  repo_path: string;
}

export interface SchedulerStatus {
  active_agents: number;
  ready_tasks: number;
  blocked_tasks: number;
}

export interface DefaultWorkspacePath {
  path: string;
}

export interface MissionAgentInfo {
  id: string;
  name: string;
  task_id: string | null;
  status: string;
  worktree_path: string | null;
  current_step: number;
  tokens_used: number;
  cost_usd: number;
  created_at: string;
  updated_at: string;
}

// ---------- FM-05: Code Review & Diff ----------

export type ReviewAction = "approved" | "rejected" | "revision_requested";

export interface DiffFile {
  path: string;
  status: "added" | "modified" | "deleted";
  old_content: string | null;
  new_content: string | null;
}

export interface AgentDiffResponse {
  agent_id: string;
  files: DiffFile[];
  review_status: ReviewAction | null;
}

export interface ProjectDiffResponse {
  project_id: string;
  repo_path: string;
  files: DiffFile[];
}

export interface SubmitReviewActionRequest {
  agent_id: string;
  action: ReviewAction;
  comment?: string;
}

// ---------- FM-06: Runtime Intervention ----------

export type NoteStatus = "queued" | "applied" | "expired";

export interface AgentNoteRecord {
  id: string;
  agent_id: string;
  content: string;
  status: NoteStatus;
  created_at: string;
  applied_at: string | null;
  mission_id: string | null;
}

export interface InjectAgentNoteRequest {
  agent_id: string;
  note: string;
}

export interface InjectAgentNoteResponse {
  note_id: string;
}

export interface InjectMissionNoteRequest {
  mission_id: string;
  note: string;
}

export interface InjectMissionNoteResponse {
  note_ids: string[];
  agent_count: number;
}

// ---------- Mission Template Export / Import ----------

export interface ExportMissionTemplateRequest {
  mission_id: string;
  file_path: string;
}

// ---------- FM-10: Pre-flight & Contract ----------

export type PreflightMode = "scenario_walk" | "devils_advocate" | "risk_highlighter";
export type ContractSection = "scope" | "constraints" | "exclusions" | "assumptions";
export type ContractStatus = "drafting" | "signed";

export interface StartPreflightRequest {
  /** FM-15 v2.2 (S2): mission-first。先 createMission 拿到 mission_id，再 startPreflight。 */
  mission_id: string;
}

export interface StartPreflightResponse {
  mission_id: string;
  session_id: string;
}

export interface SendPreflightMessageRequest {
  session_id: string;
  message: string;
  mode: PreflightMode;
}

export interface RetryPreflightMessageRequest {
  session_id: string;
  mode: PreflightMode;
}

export interface AddContractItemRequest {
  mission_id: string;
  section: ContractSection;
  text: string;
}

export interface RemoveContractItemRequest {
  mission_id: string;
  item_id: string;
}

export interface UpdateContractConfigRequest {
  mission_id: string;
  budget_usd?: number;
  quality_threshold?: number;
  max_duration_hours?: number;
}

export interface ContractImpact {
  section: ContractSection;
  text: string;
}

export interface PreflightChoice {
  id: string;
  label: string;
  contract_impact: ContractImpact | null;
}

export interface ContractItemInfo {
  id: string;
  section: ContractSection;
  text: string;
  source: "user" | "agent";
  created_at: string;
}

export interface ContractInfo {
  id: string;
  mission_id: string;
  status: ContractStatus;
  budget_usd: number | null;
  quality_threshold: number | null;
  max_duration_hours: number | null;
  signed_at: string | null;
  items: ContractItemInfo[];
}

export interface PreflightMessageInfo {
  role: "user" | "assistant";
  content: string;
  choices: PreflightChoice[];
  /** 后端持久化"该消息所处的对话模式"，前端用于渲染 mode badge（刷新不丢）。 */
  mode?: PreflightMode;
  /** 该 user 消息发出后 LLM 调用失败；前端据此显示重试按钮。 */
  failed?: boolean;
  /** 失败时的可读错误（已经过 friendlify_error 处理）。 */
  error?: string;
  /** Reasoning / thinking content from the model (shown in collapsible panel). */
  reasoning?: string;
}

export interface PreflightPerfSummary {
  backend_prepare_ms?: number;
  llm_first_activity_ms?: number;
  llm_ttft_ms?: number;
  llm_total_ms: number;
  tool_processing_ms: number;
  continuation_count: number;
  turn_total_ms: number;
  tool_names: string[];
  compaction_triggered: boolean;
  input_tokens: number;
  output_tokens: number;
  cache_read_input_tokens: number;
  cache_creation_input_tokens: number;
}

export interface PreflightSessionInfo {
  id: string;
  mode: PreflightMode;
  messages: PreflightMessageInfo[];
  convergence_score: number;
  phase: ConversationPhase;
}

export type ConversationPhase = "exploring" | "narrowing" | "confirming" | "ready_to_sign";

// ---------- FM-10.6: Decision Log ----------

export type DecisionType = "confirmed" | "rejected" | "inferred" | "revised" | "skipped";

export interface Alternative {
  label: string;
  reason_rejected: string;
}

export interface DecisionEntry {
  id: string;
  session_id: string;
  round: number;
  decision_type: DecisionType;
  description: string;
  rationale: string;
  alternatives: Alternative[];
  contract_item_id: string | null;
  created_at: string;
}

export interface GetDecisionLogRequest {
  session_id: string;
  decision_type?: DecisionType;
}

// ---------- FM-11: Evaluator Agent ----------

export type AnnotationType = "bug" | "style" | "performance" | "security" | "suggestion";
export type AnnotationSeverity = "error" | "warning" | "info";
export type AnnotationStatus = "open" | "auto_fixed" | "revision_requested" | "dismissed";

export interface TriggerEvaluationResponse {
  evaluator_agent_id: string;
}

export interface EvaluationResult {
  agent_id: string;
  overall_score: number;
  summary: string;
  contract_compliance: string | null;
  annotation_count: number;
  auto_fixed_count: number;
  needs_review_count: number;
  created_at: string;
}

export interface AnnotationInfo {
  id: string;
  review_id: string;
  agent_id: string;
  file_path: string;
  line_number: number;
  type: AnnotationType;
  severity: AnnotationSeverity;
  status: AnnotationStatus;
  message: string;
  suggestion: string | null;
  auto_fixable: boolean;
  original_code: string | null;
  fixed_code: string | null;
  created_at: string;
}

export interface GetAnnotationsRequest {
  agent_id: string;
  file_path?: string;
}

export interface UpdateAnnotationStatusRequest {
  annotation_id: string;
  status: AnnotationStatus;
}

// ---------- FM-15 FR-02: Skills ----------

export type SkillSource = "builtin" | "user" | "project";

export interface SkillMeta {
  id: string;
  description: string;
  /** 可选 tool 白名单（YAML frontmatter 里 `tools:`），SKILL.md 没声明就是 null */
  tools?: string[] | null;
  /** 可选兼容角色（YAML frontmatter 里 `compatible_roles:`） */
  compatible_roles?: string[] | null;
  source: SkillSource;
  source_path: string;
}

export interface ListSkillsResponse {
  skills: SkillMeta[];
}

// ---------- FM-15 FR-05.x: Planner fetch_url confirmation ----------

export type FetchDecision = "allow_once" | "allow_session" | "deny";

export interface PlannerFetchConfirmationEvent {
  request_id: string;
  session_id: string;
  url: string;
  host: string;
  reason: string;
}

export interface ConfirmPlannerFetchRequest {
  request_id: string;
  decision: FetchDecision;
}

export interface ConfirmPlannerFetchResponse {
  /** false = request_id 已经过期/超时/被其他人 resolve */
  delivered: boolean;
}

// ---------- FM-15 FR-03: Artifacts ----------

export type ArtifactType =
  | "design_doc"
  | "api_spec"
  | "schema"
  | "code_module"
  | "test_module"
  | "config"
  | "docs"
  | "report";

export interface ArtifactInfo {
  id: string;
  mission_id: string;
  producer_task_id: string;
  type: ArtifactType;
  local_name: string;
  summary: string;
  file_paths: string[];
  /** false = Planner 声明，但 Coding Agent 还没产出；true = 已发布 */
  published: boolean;
  created_at: string;
}

export interface ListArtifactsResponse {
  artifacts: ArtifactInfo[];
}

// ---------- Mission Delivery Plane ----------

export type DeliveryStatus = "completed" | "completed_with_warnings" | "failed";
export type DeliveryConfidence = "high" | "medium" | "low";
export type ValidationResultStatus = "passed" | "failed" | "not_run" | "unknown";
export type DeliveryCandidateSource =
  | "artifact"
  | "handoff"
  | "git"
  | "filesystem"
  | "manifest"
  | "model_hint";

export interface DeliveryItem {
  id: string;
  source: DeliveryCandidateSource;
  title: string;
  summary: string;
  file_paths: string[];
  confidence: DeliveryConfidence;
}

export interface DeliveryOverview {
  title: string;
  summary: string;
  status: DeliveryStatus;
  confidence: DeliveryConfidence;
}

export interface HowToUseStep {
  title: string;
  detail: string;
}

export interface ValidationEvidence {
  status: ValidationResultStatus;
  summary: string;
  command?: string | null;
}

export interface ChangeSummary {
  title: string;
  detail: string;
  files: string[];
}

export interface MissionDeliverySnapshot {
  schema_version: number;
  mission_id: string;
  status: DeliveryStatus;
  confidence: DeliveryConfidence;
  overview: DeliveryOverview;
  items: DeliveryItem[];
  how_to_use: HowToUseStep[];
  validation: ValidationEvidence[];
  changes: ChangeSummary[];
  caveats: string[];
  next_steps: string[];
}

export interface MissionDeliveryView {
  mission_id: string;
  version: number;
  generation_status: string;
  curator_model: string | null;
  source_task_ids: string;
  source_event_ids: string;
  stale: boolean;
  created_at: string;
  updated_at: string;
  snapshot: MissionDeliverySnapshot;
}

export interface GenerateMissionDeliveryResponse {
  mission_id: string;
  generation_status: string;
  delivery: MissionDeliveryView;
}

// ---------- FM-15 v2.2 P4-S5: Follow-up Chat ----------

export type ChatMessageRole = "user" | "assistant" | "system";

export interface ChatMessageInfo {
  id: string;
  mission_id: string;
  role: ChatMessageRole;
  content: string;
  tool_calls?: string | null;
  artifact_refs?: string | null;
  proposed_followup_mission_id?: string | null;
  created_at: string;
}

export interface SendChatMessageRequest {
  mission_id: string;
  content: string;
  force_direct?: boolean;
}

export interface FollowupProposedSummary {
  mission_id: string;
  chat_message_id: string;
  title: string;
  rationale: string;
  estimated_tasks: number;
  request_summary: string;
}

export type ChatTurnStatus =
  | "committed"
  | "answered"
  | "proposed"
  | "rejected_oversize"
  | "commit_failed"
  | "failed"
  | "timeout";

export interface ChatTurnSummary {
  mission_id: string;
  user_message_id: string;
  assistant_message_id: string;
  status: ChatTurnStatus;
  commit_hash?: string | null;
  files_changed?: number | null;
  lines_changed?: number | null;
  error?: string | null;
  proposed_followup?: FollowupProposedSummary | null;
}

export interface ConfirmFollowupRequest {
  parent_mission_id: string;
  title: string;
  request_summary: string;
  repo_path_override?: string;
}

export interface ConfirmFollowupResponse {
  child_mission_id: string;
  repo_path: string;
}

// ---------- FM-08: Mission Lifecycle ----------

// ---------- FM-14: Approval Queue ----------

export type ApprovalKind = "tool" | "fetch" | "escalation" | "budget" | "chat_commit";
export type ApprovalStatus = "pending" | "approved" | "rejected" | "expired" | "cancelled";

/** 数据库行的前端镜像；payload/reason/context_summary 是字符串以保持透传。 */
export interface ApprovalView {
  id: string;
  mission_id: string;
  kind: ApprovalKind;
  agent_id: string | null;
  planner_session_id: string | null;
  chat_message_id: string | null;
  title: string;
  /** JSON 字符串；前端按 kind 解析（fetch -> {url,host}, tool -> {tool_name,input,...}）。 */
  payload: string;
  reason: string;
  context_summary: string;
  status: ApprovalStatus;
  decision_note: string | null;
  decided_by: string | null;
  resolved_at: string | null;
  expires_at: string;
  created_at: string;
}

export interface ResolveApprovalRequest {
  request_id: string;
  /** "approved" | "rejected" — 仅人为决定可经此命令传入 */
  decision: "approved" | "rejected";
  /** 可选备注（reject 必填，approve 可选；fetch 类用 "once" / "session" 区分） */
  note?: string | null;
}

export interface ResolveApprovalResponse {
  delivered: boolean;
  final_status: ApprovalStatus;
  /** Phase 4: escalation 审批时回传的 kind / mission / 新建子 mission 信息 */
  kind?: string;
  mission_id?: string;
  child_mission_id?: string | null;
  repo_path?: string | null;
}

export interface ResolveAllApprovalsRequest {
  mission_id: string;
  decision: "approved" | "rejected";
  note?: string | null;
}

export interface ResolveAllApprovalsResponse {
  resolved_count: number;
}

export interface ApprovalPolicy {
  timeout_seconds: number;
  protected_paths: string[];
  destructive_commands: string[];
  budget_warn_ratio: number;
  chat_commit_soft_lines: number;
}

export interface UpdateApprovalPolicyRequest {
  timeout_seconds?: number | null;
  protected_paths?: string[] | null;
  destructive_commands?: string[] | null;
  budget_warn_ratio?: number | null;
  chat_commit_soft_lines?: number | null;
}

export interface DeleteMissionRequest {
  mission_id: string;
  clean_workspace: boolean;
}

export interface RestartMissionRequest {
  mission_id: string;
  mode: "full" | "failed_only";
  /** 复用上次 repo_path 直接拉起 scheduler，跳过工作区选择对话框 */
  auto_start?: boolean;
}

export interface RestartResult {
  reset_count: number;
  /** 实际是否已经被一键重跑拉起；为 false 时前端需 fallback 到工作区选择 */
  auto_started: boolean;
  /** 复用的 repo_path（若有） */
  repo_path: string | null;
}

// ---------- FM-12: Mission Report ----------

export interface MissionReportMission {
  id: string;
  title: string;
  description: string;
  status: string;
  started_at: string;
  completed_at: string | null;
  duration_seconds: number;
  total_cost_usd: number;
  main_branch: string | null;
}

export interface MissionReportMetrics {
  tasks_total: number;
  tasks_completed: number;
  tasks_failed: number;
  duration_seconds: number;
  total_cost_usd: number;
  avg_quality_score: number | null;
  auto_fixes: number;
  review_reduction_rate: number | null;
  /**
   * Single-Agent Uplift P1-2: mission 全部 agent 累计 cross-model fallback 切换次数。
   * 0 = 主模型全程稳定（绝大多数 mission）。>0 时 Report 渲染 chip 提示用户。
   */
  fallback_switches_total: number;
  /**
   * Explicit Merge Node v1：本 mission 由 planner 自动注入的 merge 节点总数。
   * 0 = 无多 parent 汇合 / 开关关闭。>0 时 Report 渲染"Merge events"段，
   * 列出每个 merge agent 的两个 parent + verify 结果。
   */
  merge_nodes_total?: number;
}

export interface MissionReportSummary {
  executive: string;
  metrics: MissionReportMetrics;
}

export interface MissionReportDecision {
  id: string;
  title: string;
  rationale: string;
  trade_off: string;
  risk: string;
}

export interface MissionReportEvaluatorRound {
  agent_id: string;
  agent_name: string;
  task_title: string;
  score: number;
  issues: number;
  auto_fixed: number;
  summary: string;
  created_at: string;
}

export interface MissionReportEvaluatorReview {
  rounds: MissionReportEvaluatorRound[];
  total_issues: number;
  auto_fixed: number;
}

export interface MissionReportTaskRow {
  task_id: string;
  title: string;
  agent_id: string | null;
  agent_name: string | null;
  score: number | null;
  cost_usd: number;
  duration_seconds: number | null;
  status: string;
}

export interface MissionReportCostModel {
  model: string;
  input_tokens: number;
  output_tokens: number;
  cost_usd: number;
}

export interface MissionReportCostTask {
  task_id: string;
  title: string;
  cost_usd: number;
}

export interface MissionReportCostAgent {
  agent_id: string;
  agent_name: string;
  cost_usd: number;
}

export interface MissionReportCostBreakdown {
  total_usd: number;
  total_input_tokens: number;
  total_output_tokens: number;
  by_model: MissionReportCostModel[];
  by_task: MissionReportCostTask[];
  by_agent: MissionReportCostAgent[];
  budget_usd: number | null;
  budget_used_ratio: number | null;
}

export interface MissionReportContractItem {
  section: string;
  text: string;
  achieved: boolean;
}

export interface MissionReportContract {
  status: string;
  items: MissionReportContractItem[];
  budget_usd: number | null;
  quality_threshold: number | null;
  max_duration_hours: number | null;
}

export interface MissionReportArtifact {
  artifact_type: string;
  local_name: string;
  summary: string;
  file_paths: string[];
}

export interface MissionReportLearningFlywheel {
  past_decision_patterns: string[];
  insight: string;
}

export interface MissionReportData {
  schema_version: number;
  mission: MissionReportMission;
  summary: MissionReportSummary;
  decisions: MissionReportDecision[];
  evaluator_review: MissionReportEvaluatorReview;
  task_matrix: MissionReportTaskRow[];
  cost_breakdown: MissionReportCostBreakdown;
  limitations: string[];
  contract: MissionReportContract | null;
  artifacts: MissionReportArtifact[];
  delivery?: MissionDeliverySnapshot | null;
  learning_flywheel: MissionReportLearningFlywheel;
}

export interface DecisionVoteView {
  decision_id: string;
  vote: "agree" | "disagree";
}

export interface MissionReportView {
  report_id: string;
  mission_id: string;
  generated_at: string;
  schema_version: number;
  report: MissionReportData;
  votes: DecisionVoteView[];
}

export interface GenerateMissionReportResponse {
  report_id: string;
  generated_at: string;
}

export interface VoteDecisionRequest {
  report_id: string;
  decision_id: string;
  vote: "agree" | "disagree";
}

export interface VoteDecisionResponse {
  report_id: string;
  decision_id: string;
  vote: "agree" | "disagree";
}

export interface ExportReportMarkdownRequest {
  mission_id: string;
  output_path: string;
}

export interface ExportReportMarkdownResponse {
  bytes_written: number;
  output_path: string;
}

// ---------- commands ----------

export const commands = {
  getAppInfo: () => invoke<AppInfo>("get_app_info"),

  getDbStatus: () => invoke<string>("get_db_status"),

  // Mission CRUD
  createMission: (request: CreateMissionRequest) =>
    invoke<CreateMissionResponse>("create_mission", { request }),

  listMissions: () => invoke<MissionInfo[]>("list_missions"),

  planMission: (request: PlanMissionRequest) =>
    invoke<PlanMissionResponse>("plan_mission", { request }),

  getPlannerSession: (sessionId: string) =>
    invoke<PlannerSessionRow | null>("get_planner_session", { sessionId }),

  listPlannerSteps: (sessionId: string) =>
    invoke<PlannerStepRow[]>("list_planner_steps", { sessionId }),

  getMissionDetail: (missionId: string) =>
    invoke<MissionDetail>("get_mission_detail", { missionId }),

  confirmMission: (missionId: string) => invoke<void>("confirm_mission", { missionId }),

  deleteMission: (request: DeleteMissionRequest) => invoke<void>("delete_mission", { request }),

  // Task CRUD
  updateTask: (request: UpdateTaskRequest) => invoke<void>("update_task", { request }),

  deleteTask: (taskId: string) => invoke<void>("delete_task", { taskId }),

  addTask: (request: AddTaskRequest) => invoke<TaskInfo>("add_task", { request }),

  setTaskDependencies: (request: SetTaskDependenciesRequest) =>
    invoke<void>("set_task_dependencies", { request }),

  // Config
  getConfig: () => invoke<ConfigResponse>("get_config"),

  setApiKey: (request: SetApiKeyRequest) => invoke<void>("set_api_key", { request }),

  updateConfig: (request: UpdateConfigRequest) => invoke<void>("update_config", { request }),

  testLlmConnection: (request: TestLlmConnectionRequest = {}) =>
    invoke<TestLlmConnectionResponse>("test_llm_connection", { request }),

  // Agent
  runAgent: (request: RunAgentRequest) => invoke<RunAgentResponse>("run_agent", { request }),

  stopAgent: (agentId: string) => invoke<void>("stop_agent", { agentId }),

  /**
   * FM-09 FR-04.2: 取消 agent 并把它的 task 打回待调度，由 mission scheduler
   * 在下个 tick 重新分配。返回被重置的 task_id（agent 没关联 task 时为 null）。
   */
  restartAgent: (agentId: string) => invoke<string | null>("restart_agent", { agentId }),

  getAgentEvents: (agentId: string) => invoke<AgentEventRecord[]>("get_agent_events", { agentId }),

  getAgentDetail: (agentId: string) => invoke<AgentDetail>("get_agent_detail", { agentId }),

  listAgents: () => invoke<AgentDetail[]>("list_agents"),

  // Scheduler (FM-02)
  startMissionExecution: (request: StartMissionRequest) =>
    invoke<void>("start_mission_execution", { request }),

  getSchedulerStatus: () => invoke<SchedulerStatus>("get_scheduler_status"),

  listAgentsByMission: (missionId: string) =>
    invoke<MissionAgentInfo[]>("list_agents_by_mission", { missionId }),

  getDefaultWorkspacePath: (missionId: string) =>
    invoke<DefaultWorkspacePath>("get_default_workspace_path", { missionId }),

  // FM-04: Activity stream & cost tracking
  listAgentEvents: (request: ListAgentEventsRequest) =>
    invoke<AgentEventRecord[]>("list_agent_events", { request }),

  // Single-Agent Uplift Phase 1.2: TodoListPanel 初次 hydrate；实时刷新走 todo_update 事件
  listAgentTodos: (agentId: string) => invoke<AgentTodoRecord[]>("list_agent_todos", { agentId }),

  // Single-Agent Uplift B1: ask_user_question 答复回传通道
  submitUserQuestionAnswer: (sessionId: string, answers: Record<string, string[]>) =>
    invoke<void>("submit_user_question_answer", { sessionId, answers }),

  getMissionCostSummary: (missionId: string) =>
    invoke<MissionCostSummary>("get_mission_cost_summary", { missionId }),

  // FM-05: Code Review & Diff
  getAgentDiff: (agentId: string) => invoke<AgentDiffResponse>("get_agent_diff", { agentId }),

  getProjectDiff: (projectId: string) =>
    invoke<ProjectDiffResponse>("get_project_diff", { projectId }),

  submitReviewAction: (request: SubmitReviewActionRequest) =>
    invoke<void>("submit_review_action", { request }),

  // FM-06: Runtime Intervention
  injectAgentNote: (request: InjectAgentNoteRequest) =>
    invoke<InjectAgentNoteResponse>("inject_agent_note", { request }),

  listAgentNotes: (agentId: string) => invoke<AgentNoteRecord[]>("list_agent_notes", { agentId }),

  injectMissionNote: (request: InjectMissionNoteRequest) =>
    invoke<InjectMissionNoteResponse>("inject_mission_note", { request }),

  listMissionNotes: (missionId: string) =>
    invoke<AgentNoteRecord[]>("list_mission_notes", { missionId }),

  // FM-08: Mission Lifecycle
  stopMissionExecution: (missionId: string) =>
    invoke<void>("stop_mission_execution", { missionId }),

  restartMission: (request: RestartMissionRequest) =>
    invoke<RestartResult>("restart_mission", { request }),

  // Mission Template Export / Import
  exportMissionTemplate: (request: ExportMissionTemplateRequest) =>
    invoke<void>("export_mission_template", { request }),

  importMissionTemplate: (filePath: string) =>
    invoke<MissionInfo>("import_mission_template", { filePath }),

  // FM-10: Pre-flight & Contract
  startPreflight: (request: StartPreflightRequest) =>
    invoke<StartPreflightResponse>("start_preflight", { request }),

  sendPreflightMessage: (request: SendPreflightMessageRequest) =>
    invoke<void>("send_preflight_message", { request }),

  /** 重试 session 里最后一条失败的用户输入（无需重发文本，复用 stored_msgs）。 */
  retryPreflightMessage: (request: RetryPreflightMessageRequest) =>
    invoke<void>("retry_preflight_message", { request }),

  addContractItem: (request: AddContractItemRequest) =>
    invoke<ContractItemInfo>("add_contract_item", { request }),

  removeContractItem: (request: RemoveContractItemRequest) =>
    invoke<void>("remove_contract_item", { request }),

  updateContractConfig: (request: UpdateContractConfigRequest) =>
    invoke<void>("update_contract_config", { request }),

  getContract: (missionId: string) => invoke<ContractInfo>("get_contract", { missionId }),

  getPreflightSession: (missionId: string) =>
    invoke<PreflightSessionInfo | null>("get_preflight_session", { missionId }),

  signContract: (missionId: string) => invoke<PlanMissionResponse>("sign_contract", { missionId }),

  getDecisionLog: (request: GetDecisionLogRequest) =>
    invoke<DecisionEntry[]>("get_decision_log", { request }),

  // FM-11: Evaluator Agent
  triggerEvaluation: (agentId: string) =>
    invoke<TriggerEvaluationResponse>("trigger_evaluation", { agentId }),

  getEvaluationResult: (agentId: string) =>
    invoke<EvaluationResult | null>("get_evaluation_result", { agentId }),

  getAnnotations: (request: GetAnnotationsRequest) =>
    invoke<AnnotationInfo[]>("get_annotations", { request }),

  updateAnnotationStatus: (request: UpdateAnnotationStatusRequest) =>
    invoke<void>("update_annotation_status", { request }),

  // FM-15 FR-02: Skills
  listSkills: () => invoke<ListSkillsResponse>("list_skills"),

  // FM-15 FR-03: Artifacts
  listMissionArtifacts: (missionId: string) =>
    invoke<ListArtifactsResponse>("list_mission_artifacts", { missionId }),

  listTaskArtifacts: (taskId: string) =>
    invoke<ListArtifactsResponse>("list_task_artifacts", { taskId }),

  getMissionDelivery: (missionId: string) =>
    invoke<MissionDeliveryView | null>("get_mission_delivery", { missionId }),

  generateMissionDelivery: (missionId: string) =>
    invoke<GenerateMissionDeliveryResponse>("generate_mission_delivery", { missionId }),

  // FM-15 FR-05.x: Planner fetch_url confirmation
  confirmPlannerFetch: (request: ConfirmPlannerFetchRequest) =>
    invoke<ConfirmPlannerFetchResponse>("confirm_planner_fetch", { request }),

  // FM-15 v2.2 P4-S4: Mission delivery one-click open
  openInEditor: (path: string, editor?: string) =>
    invoke<void>("open_in_editor", { path, editor: editor ?? null }),

  openInTerminal: (path: string) => invoke<void>("open_in_terminal", { path }),

  openInFinder: (path: string) => invoke<void>("open_in_finder", { path }),

  /// 一键打开日志目录。返回值是被打开的目录绝对路径，调用方可用来 toast 提示。
  /// 出现"agent 卡住"等问题时，让用户把最新的 agent_swarm.log.* 发回来即可定位。
  openLogDirectory: () => invoke<string>("open_log_directory"),

  // FM-15 v2.2 P4-S5: Follow-up Chat
  listChatMessages: (missionId: string) =>
    invoke<ChatMessageInfo[]>("list_chat_messages", { missionId }),

  sendChatMessage: (request: SendChatMessageRequest) =>
    invoke<ChatTurnSummary>("send_chat_message", { request }),

  confirmFollowupProposal: (request: ConfirmFollowupRequest) =>
    invoke<ConfirmFollowupResponse>("confirm_followup_proposal", { request }),

  rejectFollowupProposal: (missionId: string) =>
    invoke<void>("reject_followup_proposal", { request: { mission_id: missionId } }),

  // FM-14: Approval Queue
  listPendingApprovals: (missionId?: string) =>
    invoke<ApprovalView[]>("list_pending_approvals", {
      missionId: missionId ?? null,
    }),

  getApproval: (requestId: string) => invoke<ApprovalView | null>("get_approval", { requestId }),

  resolveApproval: (request: ResolveApprovalRequest) =>
    invoke<ResolveApprovalResponse>("resolve_approval", { request }),

  resolveAllApprovals: (request: ResolveAllApprovalsRequest) =>
    invoke<ResolveAllApprovalsResponse>("resolve_all_approvals", { request }),

  getApprovalPolicy: () => invoke<ApprovalPolicy>("get_approval_policy"),

  updateApprovalPolicy: (request: UpdateApprovalPolicyRequest) =>
    invoke<ApprovalPolicy>("update_approval_policy", { request }),

  // FM-12: Mission Report
  generateMissionReport: (missionId: string) =>
    invoke<GenerateMissionReportResponse>("generate_mission_report", { missionId }),

  getMissionReport: (missionId: string) =>
    invoke<MissionReportView | null>("get_mission_report", { missionId }),

  voteDecision: (request: VoteDecisionRequest) =>
    invoke<VoteDecisionResponse>("vote_decision", { request }),

  exportReportMarkdown: (request: ExportReportMarkdownRequest) =>
    invoke<ExportReportMarkdownResponse>("export_report_markdown", { request }),

  // MVP polish: diagnostic export
  exportDiagnostics: (request: ExportDiagnosticsRequest) =>
    invoke<ExportDiagnosticsResponse>("export_diagnostics", { request }),

  // FM-13 lite: insights / anomaly detection
  getCostTrend: (limit?: number) => invoke<MissionCostPoint[]>("get_cost_trend", { limit }),

  getAnomalies: (missionId?: string | null) => invoke<Anomaly[]>("get_anomalies", { missionId }),

  // ---------- 返工闭环 + 探查缓存（迁移 044/045）----------

  /**
   * 人工返工通道。只插一行 open defect —— 真正的展开发生在 scheduler
   * poll 第 0 步，所以这个调用返回后 DAG 不会立刻变，要等一个 tick。
   */
  requestTaskRework: (payload: {
    taskId: string;
    description: string;
    severity?: DefectSeverity;
    evidence?: string;
  }) => invoke<RequestReworkResponse>("request_task_rework", { payload }),

  /** 二选一：给 taskId 查单节点，给 missionId 查全 mission。 */
  listTaskDefects: (query: { missionId?: string; taskId?: string }) =>
    invoke<DefectReport[]>("list_task_defects", { query }),

  /** 否决一条 defect。**不消耗返工预算**，返回是否真的改动了状态。 */
  dismissTaskDefect: (payload: { defectId: string; reason?: string }) =>
    invoke<boolean>("dismiss_task_defect", { payload }),

  getReworkSummary: (missionId: string) =>
    invoke<ReworkSummary>("get_rework_summary", { missionId }),

  getExplorationCacheStats: (missionId: string) =>
    invoke<ExplorationCacheStats>("get_exploration_cache_stats", { missionId }),

  /** 逃生阀：清空缓存，返回删除条数。 */
  clearExplorationCache: (missionId: string) =>
    invoke<number>("clear_exploration_cache", { missionId }),

  // ---------- CodeAgentCLI Desktop Phase 1: Project / Thread / Mission 边界 ----------

  createProject: (request: CreateProjectRequest) =>
    invoke<ProjectRow>("create_project", { request }),

  listProjects: () => invoke<ProjectRow[]>("list_projects"),

  getOrCreateProjectForRepo: (request: GetOrCreateProjectRequest) =>
    invoke<ProjectRow>("get_or_create_project_for_repo", { request }),

  createThread: (request: CreateThreadRequest) =>
    invoke<ThreadRow>("create_thread", { request }),

  updateThreadSettings: (request: UpdateThreadSettingsRequest) =>
    invoke<ThreadRow>("update_thread_settings", { request }),

  listThreads: (projectId: string) => invoke<ThreadRow[]>("list_threads", { projectId }),

  getThread: (threadId: string) => invoke<ThreadRow | null>("get_thread", { threadId }),

  renameThread: (request: RenameThreadRequest) =>
    invoke<boolean>("rename_thread", { request }),

  archiveThread: (threadId: string) => invoke<boolean>("archive_thread", { threadId }),

  sendThreadMessage: (request: SendThreadMessageRequest) =>
    invoke<ThreadTurnSummary>("send_thread_message", { request }),

  interruptThread: (threadId: string) => invoke<boolean>("interrupt_thread", { threadId }),

  listThreadMessages: (threadId: string) =>
    invoke<ThreadMessageRow[]>("list_thread_messages", { threadId }),

  resumeThreadSession: (threadId: string) =>
    invoke<ThreadRow>("resume_thread_session", { threadId }),

  promoteThreadToMission: (request: PromoteThreadToMissionRequest) =>
    invoke<PromoteThreadToMissionResponse>("promote_thread_to_mission", { request }),

  createMissionFromComposer: (request: CreateMissionFromComposerRequest) =>
    invoke<CreateMissionFromComposerResponse>("create_mission_from_composer", { request }),

  handoffMissionToThread: (missionId: string, force?: boolean) =>
    invoke<HandoffMissionResponse>("handoff_mission_to_thread", { missionId, force }),

  getThreadHandoff: (threadId: string) =>
    invoke<ThreadHandoffRow | null>("get_thread_handoff", { threadId }),

  listThreadHandoffs: (threadId: string) =>
    invoke<ThreadHandoffRow[]>("list_thread_handoffs", { threadId }),
};

// ---------- FM-13 lite types ----------

export interface ModelCostEntry {
  model: string;
  cost: number;
  tokens: number;
}

export interface MissionCostPoint {
  mission_id: string;
  mission_title: string;
  status: string;
  created_at: string;
  total_cost: number;
  total_input_tokens: number;
  total_output_tokens: number;
  model_breakdown: ModelCostEntry[];
}

export type AnomalyKind = "cost_spike" | "long_running" | "failed_agent";
export type AnomalySeverity = "info" | "warn" | "critical";

export interface Anomaly {
  kind: AnomalyKind;
  severity: AnomalySeverity;
  mission_id: string;
  mission_title: string;
  agent_id: string | null;
  task_title: string | null;
  message: string;
  occurred_at: string;
}

export interface ExportDiagnosticsRequest {
  output_path: string;
  log_tail_lines?: number;
}

export interface ExportDiagnosticsResponse {
  bytes_written: number;
  output_path: string;
  log_files_included: number;
}

// ---------- CodeAgentCLI Desktop Phase 1: Project / Thread / Handoff types ----------

export interface ProjectRow {
  id: string;
  name: string;
  repo_path: string;
  main_branch: string | null;
  created_at: string;
  updated_at: string;
}

export type ThreadKind = "user" | "mission";
/** `idle` | `running` | `awaiting_approval` | `mission_active` | `error` */
export type ThreadStatus = "idle" | "running" | "awaiting_approval" | "mission_active" | "error";

export interface ThreadRow {
  id: string;
  project_id: string;
  title: string;
  kind: ThreadKind | string;
  mission_id: string | null;
  acp_session_id: string | null;
  profile: string | null;
  model: string | null;
  permission_policy: string | null;
  status: ThreadStatus | string;
  active_mission_id: string | null;
  last_activity_at: string | null;
  archived: boolean;
  created_at: string;
  updated_at: string;
}

export type ThreadMessageKind =
  | "text"
  | "reasoning"
  | "tool_use"
  | "tool_result"
  | "checkpoint"
  | "approval"
  | "handoff"
  | "mission_event"
  | "error";

export interface ThreadMessageRow {
  id: string;
  thread_id: string;
  role: string;
  kind: ThreadMessageKind | string;
  content: string;
  metadata: string;
  created_at: string;
}

export interface ThreadHandoffRow {
  id: string;
  thread_id: string;
  mission_id: string;
  schema_version: number;
  artifact_json: string;
  injected_message_id: string | null;
  created_at: string;
}

export interface CreateProjectRequest {
  name: string;
  repo_path: string;
  main_branch?: string | null;
}

export interface GetOrCreateProjectRequest {
  repo_path: string;
  name?: string | null;
  main_branch?: string | null;
}

export interface CreateThreadRequest {
  project_id: string;
  title?: string | null;
  model?: string | null;
  profile?: string | null;
  permission_policy?: string | null;
}

export interface UpdateThreadSettingsRequest {
  thread_id: string;
  /** `null`/missing = 不修改；`""` = 清空（回落全局默认模型）。 */
  model?: string | null;
  /** `null`/missing = 不修改；`""` = 清空（回落 coding）；否则 `coding` / `chat`。 */
  profile?: string | null;
  /** `null`/missing = 不修改；`""` = 清空（回落 auto_allow）；否则 `auto_allow` / `auto_deny`。 */
  permission_policy?: string | null;
}

export interface RenameThreadRequest {
  thread_id: string;
  title: string;
}

export interface SendThreadMessageRequest {
  thread_id: string;
  content: string;
}

export interface PromoteThreadToMissionRequest {
  thread_id: string;
  prompt: string;
  title?: string | null;
}

export interface PromoteThreadToMissionResponse {
  mission_id: string;
  thread_id: string;
  stage: string;
  title: string;
}

export interface CreateMissionFromComposerRequest {
  project_id: string;
  prompt: string;
  title?: string | null;
  repo_origin?: string | null;
  repo_path?: string | null;
  main_branch?: string | null;
}

export interface CreateMissionFromComposerResponse {
  mission_id: string;
  thread_id: string;
  project_id: string;
  stage: string;
  title: string;
  repo_path: string | null;
  repo_origin: string | null;
}

export interface ThreadTurnSummary {
  thread_id: string;
  user_message_id: string;
  assistant_message_id: string | null;
  /** `completed` | `error` | `cancelled` | `routed_mission_note` */
  status: string;
  session_id: string | null;
  /** `new` | `resume` | `new_fallback` */
  context_mode: string | null;
  error: string | null;
  duration_ms: number;
  total_cost_usd: number;
  num_turns: number;
  routed_mission_id: string | null;
  note_ids: string[];
}

export interface HandoffMissionRef {
  id: string;
  title: string;
  status: string;
  description: string;
}

export interface HandoffContract {
  signed: boolean;
  signed_at: string | null;
  budget_usd: number | null;
  quality_threshold: number | null;
  max_duration_hours: number | null;
  scope_summary: string[];
  constraints_summary: string[];
  exclusions_summary: string[];
  assumptions_summary: string[];
}

export interface HandoffDeliverable {
  id?: string;
  title: string;
  summary: string;
  kind?: string;
  path?: string;
  source?: string;
  primary: boolean;
}

export interface HandoffHowToUse {
  title?: string;
  detail: string;
}

export interface HandoffChangedFile {
  path: string;
  /** `added` | `modified` | `deleted` | `renamed` */
  change_type: string;
  additions?: number;
  deletions?: number;
}

export interface HandoffCommit {
  sha: string;
  message: string;
}

export interface HandoffChanges {
  repo_path: string | null;
  base_branch: string | null;
  target_branch: string | null;
  /** `merged` | `partial` | `not_merged` | `conflict` | `not_applicable` */
  merge_status: string;
  merged_at: string | null;
  conflict_files: string[];
  files: HandoffChangedFile[];
  commits: HandoffCommit[];
}

export interface HandoffVerification {
  name: string;
  command?: string;
  /** `passed` | `failed` | `skipped` | `unknown` */
  status: string;
  output_excerpt?: string;
}

export interface HandoffDefect {
  id: string;
  /** `blocking` | `major` | `minor` */
  severity: string;
  summary: string;
  task_id?: string;
  /** `open` | `accepted` | `rejected` | `resolved` */
  status?: string;
}

export interface HandoffArtifacts {
  delivery_id: string | null;
  report_id: string | null;
  contract_id: string | null;
  diff_ref: string | null;
  task_graph: { mission_id: string };
}

export interface HandoffCost {
  total_cost_usd: number;
  total_tokens: number;
  duration_seconds: number;
  agents_count: number;
  tasks_total: number;
  tasks_completed: number;
  tasks_failed: number;
  rework_waves_used: number;
  rework_waves_max: number;
}

export interface HandoffInjection {
  /** `auto` | `resume` | `new_session` */
  mode: string;
  message_id: string | null;
  char_count: number | null;
  injected_at: string | null;
}

export type HandoffOutcome = "success" | "partial" | "failed" | "cancelled";

export interface HandoffArtifact {
  schema_version: number;
  artifact_id: string;
  created_at: string;
  mission: HandoffMissionRef;
  origin_thread_id: string;
  parent_mission_id: string | null;
  summary: string;
  outcome: HandoffOutcome | string;
  error_summary: string | null;
  contract: HandoffContract | null;
  deliverables: HandoffDeliverable[];
  how_to_use: HandoffHowToUse[];
  changes: HandoffChanges;
  verification: HandoffVerification[];
  known_limitations: string[];
  open_defects: HandoffDefect[];
  artifacts: HandoffArtifacts;
  cost: HandoffCost;
  context_digest: string;
  suggested_next_actions: string[];
  injection: HandoffInjection;
}

export interface HandoffMissionResponse {
  mission_id: string;
  thread_id: string;
  handoff_id: string;
  message: ThreadMessageRow;
  artifact: HandoffArtifact;
}
