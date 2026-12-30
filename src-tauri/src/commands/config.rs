use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tauri::Manager;

use crate::error_code::IpcError;
use crate::llm::{
    AnthropicProvider, ContentBlock, LlmProvider, LlmRequest, Message, MessageRole,
    OpenAICompatProvider, TokenUsage,
};

/// 容器级 `#[serde(default)]`：任何缺失字段回退到 `AppConfig::default()` 的对应值。
///
/// 之前只有后加的字段挂了 `#[serde(default = "...")]`，最早那批（`api_keys` /
/// `base_url` / `provider` / `max_concurrent_agents` / `default_model`）是必填的。
/// 配上 `ConfigManager::load` 里的 `unwrap_or_default()`，后果是：config.json 里
/// **少任何一个 key、或多一个类型写错的 key，整份配置静默重置**——API key 一起没了，
/// 用户看到的是"未配置 API key"，而文件明明躺在磁盘上。手改过配置、跨版本降级、
/// 写盘时断电都能触发。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub api_keys: HashMap<String, String>,
    pub default_model: String,
    pub base_url: String,
    pub provider: String,
    pub max_concurrent_agents: u32,

    // FM-15 v2.2 (S3-1, S3-4): Planner Agent Loop tuning + fetch_url 守卫。
    // 缺省值与 requirements.md「新增配置项」一致；旧 config.json 反序列化时会用 default。
    #[serde(default = "default_planner_max_steps")]
    pub planner_max_steps: u32,
    #[serde(default = "default_planner_timeout_seconds")]
    pub planner_timeout_seconds: u64,
    /// Planner / Pre-flight 单次 LLM 请求的 `max_tokens`。
    ///
    /// 曾写死 4096，对推理模型是**必然的规划失败**：`deepseek-v4-pro` 这类模型先吐
    /// `reasoning_content` 再吐正文，4096 常常在思考链结束前就撞顶 →
    /// `stop_reason=length` + 零个 tool_call。planner 把"被截断"误判成"模型在自由
    /// 发挥"，两轮后 abort，用户看到 "produced text without using tools"——而实际
    /// 一个字符的 text 都没有。生产日志实录：output_tokens=4096, tool_calls=0,
    /// 62s，连续两轮同因。
    ///
    /// 16384 与 `agent_max_output_tokens` 对齐；撞顶时引擎还会按
    /// [`crate::agent::engine::compute_escalated_cap`] 自动升档一次再重试。
    #[serde(default = "default_planner_max_output_tokens")]
    pub planner_max_output_tokens: u32,
    /// 永久白名单（顶级域名，如 `example.com`），匹配 `host` 末尾。
    #[serde(default)]
    pub planner_fetch_allowlist: Vec<String>,
    #[serde(default = "default_planner_max_fetches")]
    pub planner_max_fetches_per_session: u32,

    // FM-15 v2.2 (Phase 3, FR-11): Coding Agent 步数 + 超时硬上限。
    #[serde(default = "default_max_agent_steps")]
    pub max_agent_steps: u32,
    #[serde(default = "default_agent_timeout_seconds")]
    pub agent_timeout_seconds: u64,

    /// 主 LLM 请求 `max_tokens`（每步 output 上限）。
    ///
    /// 老版本写死 4096，对一次性生成大段 markdown / 多文件方案的 agent 步骤来说不够——
    /// LLM 会在 tool_use 的 JSON 字符串里被截断，stream 给到我们的 arguments 是残缺 JSON，
    /// 解析失败 → tool 调用失败 → LLM 重试同样大 output → 循环 → 看起来像"卡住"。
    /// 16384 在 99% 场景够用且绝大多数 provider/model（Claude / DeepSeek-V4 / Qwen3）支持。
    /// 用户在 settings 可改：DeepSeek-V4 上限 384K，Claude Sonnet 64K，本地模型按部署调。
    #[serde(default = "default_agent_max_output_tokens")]
    pub agent_max_output_tokens: u32,

    /// LLM stream "建立连接前 / 收到首 chunk 前" 的网络错误重试次数。
    /// 0 = 不重试（旧行为）。5 次（指数退避 1s/2s/4s/8s/16s 累计 31s）足够扛过
    /// 地铁/电梯/WiFi 切流量这类持续 30s 内的网络黑洞。
    /// 注意：一旦收到首个 chunk 还断网，**不重试**——重试会让用户看到重复内容；
    /// 走 stream_chat 内部 partial-fallback（保留已收到内容当成功结束）。
    #[serde(default = "default_stream_network_retries")]
    pub stream_network_retries: u32,
    /// 网络重试的首次退避毫秒数。指数退避：N、2N、4N、8N...
    #[serde(default = "default_stream_initial_retry_delay_ms")]
    pub stream_initial_retry_delay_ms: u64,

    // FM-15 follow-up: 多层超时看门狗。
    /// LLM 流式响应"相邻 chunk 静默"上限，秒。0 = 不启用 idle 检测，仅靠全局 timeout。
    /// Provider 启动时一次性读取，改完需要重启 app（或下一次任务）才生效。
    #[serde(default = "default_agent_step_idle_seconds")]
    pub agent_step_idle_seconds: u64,

    // FM-14: 审批策略 —— 见 ApprovalPolicy::default 注释了解每项语义。
    #[serde(default)]
    pub approval_policy: ApprovalPolicy,

    // i18n：UI 语言。BCP 47 tag，如 "en-US" / "zh-CN"。
    // 持久化到 config.json，启动时前端拉取后调用 i18n.changeLanguage 同步。
    // 后端不直接消费这个值（所有日志/error code 始终英文），仅作为前端偏好的真源（source of truth）。
    #[serde(default = "default_language")]
    pub language: String,

    // ---- Single-Agent Uplift B2: tool_summary 小模型配置 ----
    // 当 tool_result 字符数超过阈值时，引擎调一个独立的小模型（默认 deepseek-v4-flash）
    // 把内容压成 ≤500 字结构化摘要塞回 messages，省 context。
    // 缺省/留空 = 关闭摘要，回退到旧版"截尾保留 1KB"行为，安全等价。
    /// 摘要小模型名。空字符串视为关闭。Defaults to deepseek-v4-flash（2026-04 发布）。
    #[serde(default = "default_tool_summary_model")]
    pub tool_summary_model: String,
    /// 摘要小模型的 OpenAI-compat base URL。和 default base_url 解耦，
    /// 因为多数用户的主模型走 dashscope，但 deepseek-v4-flash 在 deepseek 自家 endpoint 才有。
    #[serde(default = "default_tool_summary_base_url")]
    pub tool_summary_base_url: String,
    /// 摘要 provider 类型。"openai_compat" / "anthropic"。当前所有 deepseek 走前者。
    #[serde(default = "default_tool_summary_provider")]
    pub tool_summary_provider: String,
    /// 触发摘要的字符阈值。低于此值直接放行，高于此值才走摘要 → truncate fallback。
    #[serde(default = "default_tool_summary_threshold_chars")]
    pub tool_summary_threshold_chars: u32,

    /// **Evaluator agent 的 wall-clock 超时**（秒）。
    ///
    /// 历史上这条值写死在 scheduler.rs 的 `spawn_evaluator` 里 = 30s，
    /// 对 reasoning 模型（`deepseek-v4-pro` / `glm-5` 等）+ 大 diff 输入根本不够：
    /// dd68c400 案例里 33KB 设计文档 + 17 条 acceptance criteria 的 review，
    /// 30s 时模型还没开始吐 final content，被强杀。
    ///
    /// 改成可配置后默认 **600s（10 min）**——和主 agent 的 step idle watchdog
    /// 配合 (`stream_chat_with_idle_guard` 默认 120s idle)，正常 review 1-3 分钟
    /// 跑完，wall-clock 仅作为兜底防御 LLM 死循环。
    #[serde(default = "default_evaluator_timeout_seconds")]
    pub evaluator_timeout_seconds: u64,

    // ---- Single-Agent Uplift P0-2: Output token budget + diminishing-returns ----
    /// 单 agent 在所有 step 累计输出 token 的软上限。
    ///
    /// 当 agent 用掉 90% 或连续 3 轮新输出 < 500 token（边际收益递减）时，
    /// 引擎注入"该收尾了"的提示促 agent 调 task_complete。`max_steps` 作为
    /// 硬上限兜底保留。0 = 关闭预算控制，回退到 max_steps-only 旧行为（安全等价）。
    ///
    /// 推荐值：模型 context window 的约 30%（128K 模型 → 40000）。
    #[serde(default = "default_agent_output_token_budget")]
    pub agent_output_token_budget: u64,

    // ---- Single-Agent Uplift P1-2: Cross-model fallback ----
    /// Fallback 模型名。主模型返回过载（5xx）/ 限速（429）时自动切换重发。
    ///
    /// 空字符串 = 关闭（行为同旧版）。必须是当前 provider 能调起的模型——
    /// **跨厂商 fallback 尚不支持**（API key / endpoint 不同），后续 P1-2 Phase D。
    #[serde(default)]
    pub agent_fallback_model: String,

    /// 粘性 fallback：切换后是否继续用 fallback 模型（默认 true）。
    ///
    /// - true（默认）：切换后下一 step 仍用 fallback。上游过载通常持续几分钟，
    ///   频繁切回主模型 = 反复撞墙。
    /// - false：下一 step 重新尝试主模型；若仍失败会再次切换。适合"主模型偶发
    ///   一次性 5xx"场景，但成本是每次都要重试一次主模型。
    #[serde(default = "default_agent_fallback_sticky")]
    pub agent_fallback_sticky: bool,

    // ---- Single-Agent Uplift P2-1 Phase C: Command Hook 启用开关 ----
    /// 是否允许加载 `<workspace>/.agent_swarm/hooks.json` 中定义的 CommandHook。
    ///
    /// **默认 false**——CommandHook 让 agent 经 `sh -c` 执行任意命令，是 RCE 入口。
    /// 用户必须 explicit 在 Settings → Developer 打开此开关。
    ///
    /// 开启后仍受三层防护：
    /// 1. 只读 workspace 内 `.agent_swarm/hooks.json`（不接受 user-global 路径，
    ///    避免恶意 mission 指令引导改全局配置）
    /// 2. 每个 command hook 60s timeout
    /// 3. stdout JSON 解析失败 / 非 0 退出 → 退化为 InjectMessage(warning)，
    ///    **不**让一个 hook 错误导致整 agent fail
    ///
    /// 详见 [`crate::agent::hooks::config`] 模块文档。
    #[serde(default)]
    pub allow_command_hooks: bool,

    // ---- Explicit Merge Node v1 ----
    /// 是否启用显式 Merge 节点：planner 在 DAG 多 parent 汇合点自动注入 `Merge`
    /// 节点，让一个独立 agent 实例（同一套 AgentEngine，复用 P0/P1/P2 全套能力）
    /// 显式负责"合两路 worktree + 跑 verify_command + 决定 task_complete"。
    ///
    /// **默认 false**，旧 mission 行为字节对等（仍走 `prepare_task_base` 隐式
    /// theirs 兜底路径）。开启后只对**新建** mission 生效——存量 mission 的 planner
    /// 已跑完，不会回溯注入。
    ///
    /// 详见 `docs/research/explicit-merge-node/proposal.md`。
    #[serde(default)]
    pub enable_explicit_merge_node: bool,

    /// 仅 `enable_explicit_merge_node = true` 时有意义：merge agent `task_complete`
    /// 时必须跑过的 build/test/lint 命令（CommandPasses guardrail）。空字符串 =
    /// 不强制 verify gate（merge agent 仍可自评，但没有硬约束）。
    ///
    /// 注意：当前 v1 落库到 `missions.verify_command`，是 **mission 级**默认；
    /// 用户可以在 mission 创建后单独覆盖（v2 暴露 per-mission Settings）。
    #[serde(default)]
    pub merge_verify_command: String,

    // ---- DAG 返工闭环（rework loop）----
    /// 返工闭环总开关：下游 agent / evaluator / 人工 / merge 冲突提出的 defect
    /// 是否会被 scheduler 消费成一次 cascade-clone 展开。
    ///
    /// **默认 true**——与 `enable_explicit_merge_node`（默认 false）的取舍不同：
    /// merge node 是"改变 DAG 形状"的增量特性，关掉后行为字节对等；返工闭环修的是
    /// 已被 postmortem 记录的端到端交付失败（9/10 任务完成但 0 commit 落地），
    /// 默认关闭等于整套机制是死代码。风险由 `max_total_rework_waves` /
    /// `max_iterations_per_task` 双层预算 + 断路器兜住，且已处终态的旧 mission
    /// 不会被重新拉起。
    ///
    /// 关掉后 defect 仍会入库（保留审计与人工排查线索），只是不再触发展开。
    #[serde(default = "default_true")]
    pub enable_rework_loop: bool,

    /// 单个 mission 允许的返工波次总数。每次 cascade 展开消费 1 个预算单位；
    /// 被拒绝的 defect（severity=minor / 重复 / 人工 dismiss）**不消耗**。
    /// 用尽后写 `missions.rework_budget_exhausted_at`，后续 defect 直接 rejected，
    /// mission 走正常终态判定而非无限循环。
    #[serde(default = "default_max_total_rework_waves")]
    pub max_total_rework_waves: u32,

    /// 单条返工链（同一 `original_task_id`）允许的最大迭代数。原始节点 iteration=1，
    /// 因此默认 3 = 最多返工 2 次。这一层专门挡 A 怪 B、B 怪 A 的互相甩锅震荡——
    /// 总预算够但单点反复重跑同样是空转。
    #[serde(default = "default_max_iterations_per_task")]
    pub max_iterations_per_task: u32,

    /// evaluator 打分低于 quality threshold 时是否自动开 defect 触发返工。
    /// 关掉后 evaluator 退回"只记录不阻塞"的旧行为（postmortem §5 记录的
    /// "评分行为没有任何下游 consumer"）。
    #[serde(default = "default_true")]
    pub rework_auto_trigger_evaluator: bool,

    /// mission 内共享探查缓存：并行 agent 对未修改基线代码的重复只读探查
    /// （list_files / glob / grep / read_file）记忆化，shell_exec 失败签名沉淀为
    /// pitfall 注入后续 agent 的 prompt。
    ///
    /// 正确性由三重机制保证：`base_commit` 失配即失效、写过的路径进入该 agent
    /// 本地 skip-list、write/edit/shell 一律不缓存。宁可 miss 也不返回过期内容。
    #[serde(default = "default_true")]
    pub enable_exploration_cache: bool,

    /// CodeAgentCLI 可执行文件路径覆盖。空字符串 = 自动探测
    /// （`harness::resolve_codeagent_binary` 的环境变量 / 打包资源 / 开发回退）。
    #[serde(default)]
    pub codeagent_binary: String,
}

/// FM-14: 审批策略；持久化到 config.json，前端在 Settings 里编辑。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalPolicy {
    /// pending → expired 的等待时长。
    /// 默认 600s = agent_timeout_seconds 默认 1800s 的 1/3，
    /// 单次审批不会把 agent 顶到 wall-clock。
    #[serde(default = "default_approval_timeout_seconds")]
    pub timeout_seconds: u32,

    /// 工作区根目录的相对路径前缀（POSIX 风格 `/`）。匹配命中即触发 tool 审批。
    /// 例如：`"package.json"`、`"src-tauri/tauri.conf.json"`、`".github/"`、`"node_modules/"`。
    /// 默认覆盖典型"动一次伤一次"的元数据文件。
    #[serde(default = "default_protected_paths")]
    pub protected_paths: Vec<String>,

    /// shell_exec 命令名（命令首词，小写）。命中即触发 tool 审批。
    /// 防止 LLM 在不知情的情况下做不可逆操作。
    #[serde(default = "default_destructive_commands")]
    pub destructive_commands: Vec<String>,

    /// 累计成本超过 contract.cost_budget_usd × 此比例时，触发 budget 审批。
    /// 例：0.8 → 用掉 80% 时弹一次。0 = 关闭 budget 审批。
    #[serde(default = "default_budget_warn_ratio")]
    pub budget_warn_ratio: f32,

    /// chat agent commit_main_workdir 的"软阈值行数"：超过即触发 chat_commit 审批，
    /// 不再像旧版直接拒绝（旧版硬上限 30 行仍然在，超 30 直接 reject）。
    /// 设 0 表示禁用软阈值（所有 commit 都不审批，回退到旧硬上限行为）。
    #[serde(default = "default_chat_commit_soft_lines")]
    pub chat_commit_soft_lines: u32,
}

fn default_planner_max_steps() -> u32 {
    80
}
fn default_planner_timeout_seconds() -> u64 {
    600
}
fn default_planner_max_output_tokens() -> u32 {
    16384
}
fn default_planner_max_fetches() -> u32 {
    10
}
fn default_max_agent_steps() -> u32 {
    80
}
fn default_agent_timeout_seconds() -> u64 {
    1800
}
fn default_agent_step_idle_seconds() -> u64 {
    60
}
fn default_agent_max_output_tokens() -> u32 {
    16384
}
fn default_stream_network_retries() -> u32 {
    5
}
fn default_stream_initial_retry_delay_ms() -> u64 {
    1000
}

fn default_approval_timeout_seconds() -> u32 {
    600
}
fn default_protected_paths() -> Vec<String> {
    vec![
        "package.json".into(),
        "package-lock.json".into(),
        "pnpm-lock.yaml".into(),
        "yarn.lock".into(),
        "Cargo.toml".into(),
        "Cargo.lock".into(),
        "src-tauri/tauri.conf.json".into(),
        ".github/".into(),
        ".env".into(),
        ".env.local".into(),
    ]
}
fn default_destructive_commands() -> Vec<String> {
    vec![
        "rm".into(),
        "git push".into(),
        "git reset".into(),
        "git rebase".into(),
        "npm publish".into(),
        "pnpm publish".into(),
        "yarn publish".into(),
        "cargo publish".into(),
    ]
}
fn default_budget_warn_ratio() -> f32 {
    0.8
}
fn default_chat_commit_soft_lines() -> u32 {
    10
}

fn default_language() -> String {
    "zh-CN".to_string()
}

/// 默认 tool_summary 小模型：`deepseek-v4-flash`。
///
/// # 与 reasoning 模式的关系
///
/// V4 系列是 reasoning 模型，**裸调用** max_tokens=600 时 reasoning_tokens 会
/// 吞光所有预算，`content` 永远空。但 [`crate::llm::deepseek_adapter`] 已经
/// 在 [`crate::agent::tool_summarizer::ToolSummarizer`] 内部自动注入
/// `thinking: {"type": "disabled"}`——dial-test 验证（2026-05-18）：
///
/// | 模型 | 时延 | content | 备注 |
/// |---|---|---|---|
/// | v4-flash 裸 | ~7s | 含 reasoning 拖累 | 不可用 |
/// | **v4-flash + thinking:disabled** | **1.5s** | 详细 | 当前默认 |
/// | v3-2-251201 | 2.3s | 略简 | 备选 |
///
/// 即 v4-flash 在适配下**比 v3-2 快 35%、内容更详细**（更易抓到关键调用名/路由）。
///
/// 用户在 settings 里可以换成任何非 reasoning 小模型；reseller 切换或
/// 模型升级出问题时，[`crate::commands::test_tool_summarizer_connection`]
/// 命令可以一键 dial-test 看 health_check 结果。
fn default_tool_summary_model() -> String {
    "deepseek-v4-flash".to_string()
}
/// 默认 base_url 跟随主 LLM 的 reseller（默认 bitfun）。原先写死
/// `api.deepseek.com` 配 reseller key 必然 401（生产 ****zvdf 案例）。
/// 用户实际部署里"主模型 reseller + summary 走官方"是少数派，让默认值
/// 跟主 base_url 一致更不易出错。
fn default_tool_summary_base_url() -> String {
    "https://api.openbitfun.com/v1".to_string()
}
fn default_tool_summary_provider() -> String {
    "openai_compat".to_string()
}
fn default_tool_summary_threshold_chars() -> u32 {
    8 * 1024
}
fn default_evaluator_timeout_seconds() -> u64 {
    600
}

// Single-Agent Uplift P0-2 / P1-2 默认值。
//
// P0-2: 0 = 关闭。我们**默认关闭**预算控制原因——max_steps 已经是兜底，
// 且不少用户依赖"agent 跑满 80 step 才停"的行为；预算控制属于 opt-in 优化。
// Settings UI 里会推荐"约 context window 的 30%"作为典型起点。
fn default_agent_output_token_budget() -> u64 {
    0
}
// P1-2: 默认 sticky=true。详见字段注释。
fn default_agent_fallback_sticky() -> bool {
    true
}

// ---- 返工闭环默认值 ----
// 三个 bool 开关共用：返工闭环 / evaluator 自动触发 / 探查缓存默认全开。
fn default_true() -> bool {
    true
}
// 5 波：够覆盖"一处 bug 连累两代下游"这类真实场景，又不至于让一个跑偏的
// mission 无限烧 token。用尽即断路。
fn default_max_total_rework_waves() -> u32 {
    5
}
// 原始节点 iteration=1，所以 3 = 最多返工 2 次。
fn default_max_iterations_per_task() -> u32 {
    3
}

impl Default for ApprovalPolicy {
    fn default() -> Self {
        Self {
            timeout_seconds: default_approval_timeout_seconds(),
            protected_paths: default_protected_paths(),
            destructive_commands: default_destructive_commands(),
            budget_warn_ratio: default_budget_warn_ratio(),
            chat_commit_soft_lines: default_chat_commit_soft_lines(),
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            api_keys: HashMap::new(),
            default_model: "qwen3.5-plus".to_string(),
            base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1".to_string(),
            provider: "openai_compat".to_string(),
            max_concurrent_agents: 3,
            planner_max_steps: default_planner_max_steps(),
            planner_timeout_seconds: default_planner_timeout_seconds(),
            planner_max_output_tokens: default_planner_max_output_tokens(),
            planner_fetch_allowlist: Vec::new(),
            planner_max_fetches_per_session: default_planner_max_fetches(),
            max_agent_steps: default_max_agent_steps(),
            agent_timeout_seconds: default_agent_timeout_seconds(),
            agent_step_idle_seconds: default_agent_step_idle_seconds(),
            agent_max_output_tokens: default_agent_max_output_tokens(),
            stream_network_retries: default_stream_network_retries(),
            stream_initial_retry_delay_ms: default_stream_initial_retry_delay_ms(),
            approval_policy: ApprovalPolicy::default(),
            language: default_language(),
            tool_summary_model: default_tool_summary_model(),
            tool_summary_base_url: default_tool_summary_base_url(),
            tool_summary_provider: default_tool_summary_provider(),
            tool_summary_threshold_chars: default_tool_summary_threshold_chars(),
            evaluator_timeout_seconds: default_evaluator_timeout_seconds(),
            agent_output_token_budget: default_agent_output_token_budget(),
            agent_fallback_model: String::new(),
            agent_fallback_sticky: default_agent_fallback_sticky(),
            allow_command_hooks: false,
            enable_explicit_merge_node: false,
            merge_verify_command: String::new(),
            enable_rework_loop: default_true(),
            max_total_rework_waves: default_max_total_rework_waves(),
            max_iterations_per_task: default_max_iterations_per_task(),
            rework_auto_trigger_evaluator: default_true(),
            enable_exploration_cache: default_true(),
            codeagent_binary: String::new(),
        }
    }
}

pub struct ConfigManager {
    config: Mutex<AppConfig>,
    config_path: PathBuf,
}

impl ConfigManager {
    pub fn load(data_dir: &PathBuf) -> Self {
        let config_path = data_dir.join("config.json");
        let config = if config_path.exists() {
            let data = std::fs::read_to_string(&config_path).unwrap_or_default();
            match serde_json::from_str::<AppConfig>(&data) {
                Ok(cfg) => cfg,
                Err(e) => {
                    // 有了容器级 serde(default) 之后，走到这里意味着**结构性**损坏
                    // （截断的 JSON、字段类型写错），不是"少个 key"。此时静默 default
                    // 会让用户以为配置丢了却查不到任何线索——至少留一条日志，
                    // 并保住能救的部分：api_keys 单独抢救，否则用户得重新贴 key。
                    tracing::error!(
                        error = %e,
                        path = %config_path.display(),
                        "config.json failed to parse; falling back to defaults"
                    );
                    let mut cfg = AppConfig::default();
                    if let Some(keys) = serde_json::from_str::<serde_json::Value>(&data)
                        .ok()
                        .and_then(|v| v.get("api_keys").cloned())
                        .and_then(|v| {
                            serde_json::from_value::<HashMap<String, String>>(v).ok()
                        })
                    {
                        tracing::warn!(
                            key_count = keys.len(),
                            "recovered api_keys from unparseable config.json"
                        );
                        cfg.api_keys = keys;
                    }
                    cfg
                }
            }
        } else {
            AppConfig::default()
        };

        Self {
            config: Mutex::new(config),
            config_path,
        }
    }

    pub fn from_config(config: AppConfig, config_path: PathBuf) -> Self {
        Self {
            config: Mutex::new(config),
            config_path,
        }
    }

    pub fn get_api_key(&self, provider: &str) -> Option<String> {
        let config = self.config.lock().unwrap();
        config.api_keys.get(provider).cloned()
    }

    pub fn get_config_snapshot(&self) -> AppConfig {
        self.config.lock().unwrap().clone()
    }

    fn save(&self) -> anyhow::Result<()> {
        let config = self.config.lock().unwrap();
        let data = serde_json::to_string_pretty(&*config)?;
        std::fs::write(&self.config_path, data)?;
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct ConfigResponse {
    pub default_model: String,
    pub base_url: String,
    pub provider: String,
    pub max_concurrent_agents: u32,
    pub has_api_key: bool,
    pub max_agent_steps: u32,
    pub agent_timeout_seconds: u64,
    pub agent_step_idle_seconds: u64,
    /// 单次 LLM 输出上限。两条链路分开：agent_* 管 coding agent / chat，
    /// planner_* 管 Pre-flight 与 Planner。撞顶时都会自动升档一次再重试，
    /// 但初值太低会让推理模型把整个预算烧在 thinking 上，一个字都吐不出来。
    pub agent_max_output_tokens: u32,
    pub planner_max_output_tokens: u32,
    /// i18n: BCP 47 tag, e.g. "en-US" / "zh-CN"
    pub language: String,
    // Single-Agent Uplift P0-2 / P1-2
    pub agent_output_token_budget: u64,
    pub agent_fallback_model: String,
    pub agent_fallback_sticky: bool,
    // Single-Agent Uplift P2-1 Phase C
    pub allow_command_hooks: bool,
    // Explicit Merge Node v1
    pub enable_explicit_merge_node: bool,
    pub merge_verify_command: String,
    // DAG 返工闭环
    pub enable_rework_loop: bool,
    pub max_total_rework_waves: u32,
    pub max_iterations_per_task: u32,
    pub rework_auto_trigger_evaluator: bool,
    pub enable_exploration_cache: bool,
    // CodeAgentCLI harness binary override
    pub codeagent_binary: String,
}

#[tauri::command]
pub fn get_config(app: tauri::AppHandle) -> Result<ConfigResponse, String> {
    let mgr = app.state::<ConfigManager>();
    let config = mgr.config.lock().unwrap();
    let has_key =
        config.api_keys.contains_key(&config.provider) || config.api_keys.contains_key("default");
    Ok(ConfigResponse {
        default_model: config.default_model.clone(),
        base_url: config.base_url.clone(),
        provider: config.provider.clone(),
        max_concurrent_agents: config.max_concurrent_agents,
        has_api_key: has_key,
        max_agent_steps: config.max_agent_steps,
        agent_timeout_seconds: config.agent_timeout_seconds,
        agent_step_idle_seconds: config.agent_step_idle_seconds,
        agent_max_output_tokens: config.agent_max_output_tokens,
        planner_max_output_tokens: config.planner_max_output_tokens,
        language: config.language.clone(),
        agent_output_token_budget: config.agent_output_token_budget,
        agent_fallback_model: config.agent_fallback_model.clone(),
        agent_fallback_sticky: config.agent_fallback_sticky,
        allow_command_hooks: config.allow_command_hooks,
        enable_explicit_merge_node: config.enable_explicit_merge_node,
        merge_verify_command: config.merge_verify_command.clone(),
        enable_rework_loop: config.enable_rework_loop,
        max_total_rework_waves: config.max_total_rework_waves,
        max_iterations_per_task: config.max_iterations_per_task,
        rework_auto_trigger_evaluator: config.rework_auto_trigger_evaluator,
        enable_exploration_cache: config.enable_exploration_cache,
        codeagent_binary: config.codeagent_binary.clone(),
    })
}

#[derive(Debug, Deserialize)]
pub struct SetApiKeyRequest {
    pub provider: String,
    pub key: String,
}

#[tauri::command]
pub fn set_api_key(app: tauri::AppHandle, request: SetApiKeyRequest) -> Result<(), String> {
    let mgr = app.state::<ConfigManager>();
    {
        let mut config = mgr.config.lock().unwrap();
        config.api_keys.insert(request.provider, request.key);
    }
    mgr.save().map_err(|e| e.to_string())
}

#[derive(Debug, Deserialize)]
pub struct UpdateConfigRequest {
    pub default_model: Option<String>,
    pub base_url: Option<String>,
    pub provider: Option<String>,
    pub max_concurrent_agents: Option<u32>,
    pub max_agent_steps: Option<u32>,
    pub agent_timeout_seconds: Option<u64>,
    pub agent_step_idle_seconds: Option<u64>,
    pub agent_max_output_tokens: Option<u32>,
    pub planner_max_output_tokens: Option<u32>,
    /// i18n: BCP 47 tag。前端传入后立即调用 i18n.changeLanguage 同步。
    pub language: Option<String>,
    // Single-Agent Uplift P0-2 / P1-2
    pub agent_output_token_budget: Option<u64>,
    pub agent_fallback_model: Option<String>,
    pub agent_fallback_sticky: Option<bool>,
    // Single-Agent Uplift P2-1 Phase C
    pub allow_command_hooks: Option<bool>,
    // Explicit Merge Node v1
    pub enable_explicit_merge_node: Option<bool>,
    pub merge_verify_command: Option<String>,
    // DAG 返工闭环
    pub enable_rework_loop: Option<bool>,
    pub max_total_rework_waves: Option<u32>,
    pub max_iterations_per_task: Option<u32>,
    pub rework_auto_trigger_evaluator: Option<bool>,
    pub enable_exploration_cache: Option<bool>,
    // CodeAgentCLI harness binary override
    pub codeagent_binary: Option<String>,
}

#[tauri::command]
pub fn update_config(app: tauri::AppHandle, request: UpdateConfigRequest) -> Result<(), String> {
    let mgr = app.state::<ConfigManager>();
    {
        let mut config = mgr.config.lock().unwrap();
        if let Some(model) = request.default_model {
            config.default_model = model;
        }
        if let Some(url) = request.base_url {
            config.base_url = url;
        }
        if let Some(prov) = request.provider {
            config.provider = prov;
        }
        if let Some(max) = request.max_concurrent_agents {
            config.max_concurrent_agents = max;
        }
        if let Some(v) = request.max_agent_steps {
            config.max_agent_steps = v.max(1);
        }
        if let Some(v) = request.agent_timeout_seconds {
            config.agent_timeout_seconds = v.max(60);
        }
        if let Some(v) = request.agent_step_idle_seconds {
            // 0 = 关闭 idle 检测；否则至少 5s 防误杀。
            config.agent_step_idle_seconds = if v == 0 { 0 } else { v.max(5) };
        }
        // 下限 1024：低于这个值推理模型必然一个字都吐不出来，等于把主链路配死。
        // 上限 512K：DeepSeek-V4 的 384K 之上再留一档，挡住误填 1e9。
        if let Some(v) = request.agent_max_output_tokens {
            config.agent_max_output_tokens = v.clamp(1024, 524_288);
        }
        if let Some(v) = request.planner_max_output_tokens {
            config.planner_max_output_tokens = v.clamp(1024, 524_288);
        }
        if let Some(v) = request.agent_output_token_budget {
            // 上限 1M 对绝大多数 long-context 模型够用（Gemini 2M 是异类，且 1M
            // tokens 的 output 已经远超合理 agent 单次任务规模）。
            // 防误填 1e18 把 i64 溢成负数。
            config.agent_output_token_budget = v.min(1_000_000);
        }
        if let Some(v) = request.agent_fallback_model {
            // trim 防 UI 残留空白。空串保留语义 = 关闭。
            config.agent_fallback_model = v.trim().to_string();
        }
        if let Some(v) = request.agent_fallback_sticky {
            config.agent_fallback_sticky = v;
        }
        if let Some(v) = request.allow_command_hooks {
            // 关键安全决策：用户必须 explicit set true 才启用。tracing 记录开关变更
            // 让 audit log 有迹可循（哪个 mission 之前一刻被打开）。
            tracing::info!(
                allow_command_hooks_was = config.allow_command_hooks,
                allow_command_hooks_now = v,
                "AppConfig.allow_command_hooks toggled"
            );
            config.allow_command_hooks = v;
        }
        if let Some(v) = request.enable_explicit_merge_node {
            tracing::info!(
                enable_explicit_merge_node_was = config.enable_explicit_merge_node,
                enable_explicit_merge_node_now = v,
                "AppConfig.enable_explicit_merge_node toggled"
            );
            config.enable_explicit_merge_node = v;
        }
        if let Some(cmd) = request.merge_verify_command {
            // 仅记录长度避免泄漏命令内容到日志（用户可能配 secret token）
            tracing::info!(
                merge_verify_command_len = cmd.trim().len(),
                "AppConfig.merge_verify_command updated"
            );
            config.merge_verify_command = cmd.trim().to_string();
        }
        if let Some(v) = request.enable_rework_loop {
            tracing::info!(
                enable_rework_loop_was = config.enable_rework_loop,
                enable_rework_loop_now = v,
                "AppConfig.enable_rework_loop toggled"
            );
            config.enable_rework_loop = v;
        }
        if let Some(v) = request.max_total_rework_waves {
            // 上限 50：远超任何合理 mission，只为挡住 UI 误填 1e9 之类的值把
            // 断路器变成摆设。0 是合法的——等价于"允许提 defect 但从不展开"。
            config.max_total_rework_waves = v.min(50);
        }
        if let Some(v) = request.max_iterations_per_task {
            // 至少 2：原始节点自身就占 iteration=1，设成 1 会让任何返工都被拒，
            // 与直接关掉 enable_rework_loop 等价却更难排查。
            config.max_iterations_per_task = v.clamp(2, 20);
        }
        if let Some(v) = request.rework_auto_trigger_evaluator {
            config.rework_auto_trigger_evaluator = v;
        }
        if let Some(v) = request.enable_exploration_cache {
            config.enable_exploration_cache = v;
        }
        if let Some(v) = request.codeagent_binary {
            config.codeagent_binary = v.trim().to_string();
        }
        if let Some(lang) = request.language {
            // 仅接受白名单内的 BCP 47 tag，避免脏数据。
            // 后续支持新语言时在这里追加，且需提供对应 locale json。
            const SUPPORTED: &[&str] = &["en-US", "zh-CN"];
            let trimmed = lang.trim();
            if SUPPORTED.iter().any(|s| s.eq_ignore_ascii_case(trimmed)) {
                // 规范化大小写（en-US 而非 en-us）
                let canonical = SUPPORTED
                    .iter()
                    .find(|s| s.eq_ignore_ascii_case(trimmed))
                    .unwrap();
                config.language = (*canonical).to_string();
            }
        }
    }
    mgr.save().map_err(|e| e.to_string())
}

// ---- FM-14: Approval Policy IPC ----

#[tauri::command]
pub fn get_approval_policy(app: tauri::AppHandle) -> Result<ApprovalPolicy, String> {
    let mgr = app.state::<ConfigManager>();
    let policy = mgr.config.lock().unwrap().approval_policy.clone();
    Ok(policy)
}

#[derive(Debug, Deserialize)]
pub struct UpdateApprovalPolicyRequest {
    pub timeout_seconds: Option<u32>,
    pub protected_paths: Option<Vec<String>>,
    pub destructive_commands: Option<Vec<String>>,
    pub budget_warn_ratio: Option<f32>,
    pub chat_commit_soft_lines: Option<u32>,
}

#[tauri::command]
pub fn update_approval_policy(
    app: tauri::AppHandle,
    request: UpdateApprovalPolicyRequest,
) -> Result<ApprovalPolicy, String> {
    let mgr = app.state::<ConfigManager>();
    let updated = {
        let mut config = mgr.config.lock().unwrap();
        let p = &mut config.approval_policy;
        if let Some(v) = request.timeout_seconds {
            // 30s 是用户在前端弹窗里能反应过来的最小值；上限 1h 防误填。
            p.timeout_seconds = v.clamp(30, 3600);
        }
        if let Some(v) = request.protected_paths {
            p.protected_paths = v
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Some(v) = request.destructive_commands {
            p.destructive_commands = v
                .into_iter()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Some(v) = request.budget_warn_ratio {
            // 0 = 关闭；否则限制 [0.1, 1.0]
            p.budget_warn_ratio = if v <= 0.0 { 0.0 } else { v.clamp(0.1, 1.0) };
        }
        if let Some(v) = request.chat_commit_soft_lines {
            p.chat_commit_soft_lines = v;
        }
        p.clone()
    };
    mgr.save().map_err(|e| e.to_string())?;
    Ok(updated)
}

// ---- 模型连通性测试 ----
//
// 用户在 Settings 里改 provider/base_url/model 后想"先验证再保存"。
// 设计：
// - 入参全部 Optional，缺省回退到已保存的 config 值；这样未保存的 form 也能预试
// - API key 永远从已保存的 config 读取（按 effective provider 路由），不在 IPC 上传敏感串
// - 走非流式 chat，max_tokens=10，prompt 极短，把成本和延迟都控在最小
// - 失败用 IpcError 走 i18n（前端 errors namespace）

#[derive(Debug, Deserialize)]
pub struct TestLlmConnectionRequest {
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TestLlmConnectionResponse {
    pub provider: String,
    pub model: String,
    pub latency_ms: u64,
    pub sample_text: String,
    pub usage: TokenUsage,
}

#[tauri::command]
pub async fn test_llm_connection(
    app: tauri::AppHandle,
    request: TestLlmConnectionRequest,
) -> Result<TestLlmConnectionResponse, String> {
    let mgr = app.state::<ConfigManager>();
    let snapshot = mgr.get_config_snapshot();

    let provider_name = request
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| snapshot.provider.clone());
    let base_url = request
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| snapshot.base_url.clone());
    let model = request
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| snapshot.default_model.clone());

    // API key 路由：优先按 form 里的 provider 找，找不到回退到 "default"
    let api_key = mgr
        .get_api_key(&provider_name)
        .or_else(|| mgr.get_api_key("default"))
        .ok_or_else(|| IpcError::no_api_key(provider_name.clone()).to_string())?;

    let provider: Arc<dyn LlmProvider> = match provider_name.as_str() {
        "anthropic" => Arc::new(AnthropicProvider::new(api_key)),
        _ => Arc::new(OpenAICompatProvider::new(api_key, base_url.clone())),
    };

    let req = LlmRequest {
        model: model.clone(),
        system: None,
        messages: vec![Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: "Reply with the single word: pong".to_string(),
            }],
            cache_control: None,
        }],
        tools: vec![],
        max_tokens: 16,
        provider_extras: None,
    };

    let started = Instant::now();
    let response = provider.chat(&req).await.map_err(|e| {
        IpcError::provider_unavailable(e.to_string())
            .with_detail(format!("provider={provider_name} model={model}"))
            .to_string()
    })?;
    let latency_ms = started.elapsed().as_millis() as u64;

    // 把第一段 text 截短返回；非 text content（tool_use 等）忽略
    let sample_text = response
        .content
        .iter()
        .find_map(|c| match c {
            ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let sample_text = if sample_text.chars().count() > 200 {
        sample_text.chars().take(200).collect::<String>() + "…"
    } else {
        sample_text
    };

    Ok(TestLlmConnectionResponse {
        provider: provider_name,
        model,
        latency_ms,
        sample_text,
        usage: response.usage,
    })
}

// ---- tool_summary 配置 dial-test ----
//
// 用户改完 tool_summary_model / tool_summary_base_url 后想"先验证再保存"。
// tool_summary 比主 LLM 更挑剔——必须用**非 reasoning** 小模型，否则
// max_tokens=600 会被 reasoning_tokens 全吞掉，content 永远空。
// 主 LLM 用 reasoning model 没问题，但 tool_summary 不行。
//
// 这条命令的特殊价值：能区分"网络/认证错"与"reasoning model 误用"。

#[derive(Debug, Deserialize)]
pub struct TestToolSummarizerRequest {
    /// 模型名。缺省回退到当前 config.tool_summary_model。
    pub model: Option<String>,
    /// base URL。缺省回退到当前 config.tool_summary_base_url。
    pub base_url: Option<String>,
    /// 用于查找 api_key 的 provider 名。缺省回退到 config.tool_summary_provider。
    /// API key 永远从已保存的 config 读，不在 IPC 上传敏感串。
    pub provider: Option<String>,
}

#[tauri::command]
pub async fn test_tool_summarizer_connection(
    app: tauri::AppHandle,
    request: TestToolSummarizerRequest,
) -> Result<crate::agent::tool_summarizer::HealthOutcome, String> {
    let mgr = app.state::<ConfigManager>();
    let snapshot = mgr.get_config_snapshot();

    let model = request
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| snapshot.tool_summary_model.clone());
    let base_url = request
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| snapshot.tool_summary_base_url.clone());
    let provider_name = request
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| snapshot.tool_summary_provider.clone());

    if model.is_empty() {
        return Err(
            IpcError::no_api_key(serde_json::Value::String("tool_summary".to_string()))
                .with_detail("tool_summary_model is empty — set a non-reasoning model first")
                .to_string(),
        );
    }

    // API key fallback：保持和 agent.rs 启动 summarizer 时一致的查找链——
    // 先按 provider 名找（典型 "openai_compat"），fallback "deepseek"，再 fallback "default"。
    let api_key = mgr
        .get_api_key(&provider_name)
        .or_else(|| mgr.get_api_key("deepseek"))
        .or_else(|| mgr.get_api_key("default"))
        .ok_or_else(|| IpcError::no_api_key(provider_name.clone()).to_string())?;

    let summarizer =
        crate::agent::tool_summarizer::ToolSummarizer::try_openai_compat(api_key, base_url, model)
            .ok_or_else(|| {
                IpcError::no_api_key(serde_json::Value::String("tool_summary".to_string()))
                    .with_detail("ToolSummarizer construction failed (empty model or key)")
                    .to_string()
            })?;

    Ok(summarizer.health_check().await)
}

#[cfg(test)]
mod output_token_config_tests {
    //! 守两件事：默认值不能低到让推理模型必然失败；用户填的值不能低到同样效果。
    //!
    //! 1024 这个下限不是防御性编程的装饰——`planner_max_output_tokens = 0`
    //! 会让每一次签约请求都以 `stop_reason=length` + 空正文告终，而报错文案
    //! 恰好指向"去 Settings 调大"，形成一个用户自己走不出去的环。
    use super::*;

    #[test]
    fn defaults_leave_room_for_reasoning_models() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.agent_max_output_tokens, 16384);
        assert_eq!(cfg.planner_max_output_tokens, 16384);
    }

    /// `#[serde(default)]` 的实际效果：老用户的 config.json 里没有这两个 key，
    /// 反序列化后必须拿到默认值而不是 0——否则一次升级就把主链路配死。
    ///
    /// 更重要的是钉住**容器级** default：早期字段（api_keys / base_url / provider…）
    /// 曾经是必填的，配上 `ConfigManager::load` 的 `unwrap_or_default()`，
    /// 缺任何一个 key 都会让整份配置（含 API key）静默重置。
    #[test]
    fn missing_keys_deserialize_to_defaults() {
        let json = r#"{"api_keys":{"deepseek":"sk-live"},"default_model":"deepseek-v4-pro"}"#;
        let cfg: AppConfig = serde_json::from_str(json).expect("partial config must deserialize");
        assert_eq!(cfg.planner_max_output_tokens, 16384);
        assert_eq!(cfg.agent_max_output_tokens, 16384);
        assert_eq!(cfg.default_model, "deepseek-v4-pro");
        // 没写的字段回落到默认值，而不是把整份配置连同 api_keys 一起丢掉
        assert_eq!(cfg.api_keys.get("deepseek").map(String::as_str), Some("sk-live"));
        assert_eq!(cfg.provider, AppConfig::default().provider);
    }

    /// 一个未知字段（降级回旧版本时必然发生）不该让配置无法解析。
    #[test]
    fn unknown_fields_are_ignored() {
        let json = r#"{"api_keys":{},"some_future_field":123}"#;
        let cfg: AppConfig = serde_json::from_str(json).expect("unknown fields must be tolerated");
        assert_eq!(cfg.planner_max_output_tokens, 16384);
    }
}
