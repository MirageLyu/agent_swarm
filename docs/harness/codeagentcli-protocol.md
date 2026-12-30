# CodeAgentCLI harness protocol contract

本文件记录 AgentSwarm unified harness kernel (`src-tauri/src/harness/`) 依赖的
CodeAgentCLI sidecar 协议：

- **ACP backend（默认）**：`src-tauri/src/harness/acp.rs`
- **print/stream-json backend（legacy fallback）**：`src-tauri/src/harness/codeagent.rs`
- **本地 MCP 工具桥接**：`src-tauri/src/harness/mcp.rs`（为 coding agent / planner /
  chat 注入 AgentSwarm 自定义工作流工具）

协议以 `./codeagentcli --version` = `1.2605.00 (codeAgentCLI)` 实测为准。

## 后端选择

`AppConfig.agent_harness_backend`（`src-tauri/src/commands/config.rs`，前端
Settings → Developer 可切换）：

| 值 | 解析结果 | 说明 |
| --- | --- | --- |
| `"builtin"`（默认） | `HarnessBackendKind::Builtin` | 原有手搓 ReAct 循环 |
| `"codeagentcli-acp"`（别名 `"codeagentcli"` / `"codeagent"` / `"acp"`） | `HarnessBackendKind::CodeAgentCliAcp` | `codeagentcli --acp`，长生命周期 JSON-RPC over stdio |
| `"codeagentcli-print"` | `HarnessBackendKind::CodeAgentCliPrint` | `codeagentcli -p --output-format stream-json`，短生命周期 |
| 其它/未知 | 回退 `"builtin"` | 配置读取与更新时都会归一化为规范名 |

当前 ACP backend 已接入全部四条 agent 链路：

- `AgentEngine`（coding agent，含 guardrail 修复轮次复用同一 ACP session；MCP 桥接
  `todo_write` / `enter_plan_mode` / `ask_user_question` / `publish_artifact` /
  `report_upstream_defect` / `task_complete`，并透传调用方 `extra_tools` +
  `custom_tool_handler`）
- `EvaluatorAgent`（无工具评审 + JSON 解析）
- `planner_engine`（`plan` 权限模式 + MCP 桥接全部 planner 工具，含 `finalize_plan`）
- `chat`（`bypassPermissions` + MCP 桥接 `propose_followup_mission` / `task_complete`）

`builtin` 仍是默认值；各链路的 AgentSwarm 自定义工具通过进程内本地 MCP
server（`session/new.mcpServers` / print `--mcp-config`）暴露给 CodeAgentCLI。
coding agent 的 `task_complete.summary` 由 MCP handler 捕获后交给
`evaluate_completion`，未调用时回退到最终文本。

## 二进制定位

`resolve_codeagent_binary()` 顺序（ACP 与 print 共用）：

1. 环境变量 `AGENT_SWARM_CODEAGENT_BIN`
2. `<cwd>/harness/codeagentcli`、`<cwd>/src-tauri/harness/codeagentcli`
3. `<exe_dir>/harness/codeagentcli`、`<exe_dir>/codeagentcli`、
   macOS bundle `<exe_dir>/../Resources/harness/codeagentcli`
4. 开发期回退 `/Users/miragelyu/codespace/harbor-eval/CodeAgentCLI/codeagentcli`
5. `PATH` 中的 `codeagentcli`

`AppConfig.codeagent_binary` 非空时优先于上述探测。

## Provider / 环境变量

CodeAgentCLI 默认企业网关（OpenAI-compatible protocol）：

| 变量 | 含义 |
| --- | --- |
| `ENTERPRISE_API_BASE_URL` | 网关 base URL，例如 `http://127.0.0.1:PORT/v1` 或 `https://<gateway>/v1` |
| `ENTERPRISE_API_KEY` | API key |
| `ENTERPRISE_MAIN_MODEL` / `ENTERPRISE_SMALL_MODEL` / `ENTERPRISE_DEEP_MODEL` | 主/小/深模型 |

注意：

- CodeAgentCLI 会优先读取**项目 cwd 下 `.cac/settings*.json`** 的 `enterprise` 配置；
  因此不要把 sidecar 的 cwd 指向携带真实密钥的 CodeAgentCLI 源码目录。
- AgentSwarm 通过 `HarnessRequest.env` 显式注入上述变量（上层从 `ConfigManager`
  的 provider/base_url/api_key 映射）；`HOME` 也应指向隔离目录，避免读取用户全局配置。
- AgentSwarm 的 provider 映射：`anthropic` → `ENTERPRISE_PROTOCOL=anthropic` +
  `ENTERPRISE_ANTHROPIC_BASE_URL`；OpenAI-compatible → 默认协议。
- ACP backend 额外注入 `CODEAGENT3_ACP_ALLOW_BYPASS_PERMISSIONS=1`（若调用方未设置），
  使 `bypassPermissions` 出现在 session `availableModes` 中。

---

# ACP backend（主路径）

## 调用形态

每次 `HarnessBackend::run` 启动一个 `codeagentcli --acp` 子进程，通过
NDJSON JSON-RPC 2.0 over stdin/stdout 驱动一次会话：

```text
codeagentcli --acp
  <- initialize
  -> session/new | session/resume | session/load
  -> session/set_model? / session/set_mode?
  <- session/prompt
     -> session/update* (notification)
     <- session/request_permission? (server -> client request)
  -> session/cancel (notification，客户端取消时)
  -> 进程退出 / 超时后 kill
```

- **stdout** 是一行一个 JSON 对象；stderr 收集用于失败诊断。
- **cwd** = `HarnessRequest.cwd`（coding agent = worktree；evaluator = worktree）。
- **取消**：`CancellationToken` 触发后发送 `session/cancel`，等待
  `CANCEL_GRACE = 3s`，超时强制返回 `HarnessError::Cancelled` 并 kill 子进程。
- 每次 `run` 都是独立 ACP 进程；`session/resume` 用于跨进程恢复同一会话
  （guardrail 修复轮次 / 上层 `session_id` 关联）。

## 方法契约（实测）

### `initialize`

请求：

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{
  "protocolVersion":1,
  "clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false},
  "clientInfo":{"name":"agent_swarm","version":"0.1.0"}
}}
```

响应包含 `protocolVersion`、`agentInfo`、`agentCapabilities`（`loadSession`、
`sessionCapabilities.{resume,load,fork,list,close}`、`mcpCapabilities.{http,sse}`）。

### `session/new` / `session/resume` / `session/load`

`choose_session_method` 规则：

- 有 `resume_session_id`：优先 `session/resume`，其次 `session/load`，否则 `session/new`
- 有 `session_id` 且支持 `session/resume`：`session/resume`（可用于固定 agent UUID）
- 否则 `session/new`

请求参数：

```json
{"cwd":"/abs/worktree","mcpServers":[],"_meta":{"permissionMode":"bypassPermissions"}}
```

resume/load 时附加 `sessionId`；`extra_dirs` 映射为 `additionalDirectories`。
存在自定义工具 handler 时，`mcpServers` 追加一项本地 Streamable HTTP server：

```json
{"name":"agent_swarm","type":"http","url":"http://127.0.0.1:<ephemeral>/mcp","headers":[]}
```

响应包含 `sessionId`、`modes.{currentModeId,availableModes}`、
`models.{currentModelId,availableModels}`、`configOptions`。

### 模型 / 模式切换

- 模型不在 `availableModels` 时记录 warning 并沿用当前模型（CodeAgentCLI
  `assertModelAvailable` 拒绝未知模型）。
- 否则发 `session/set_model {sessionId, modelId}`。
- 模式同理：`session/set_mode {sessionId, modeId}`。

### `session/prompt`

```json
{"sessionId":"<id>","prompt":[{"type":"text","text":"<prompt>"}]}
```

`HarnessProfile.system_prompt` / `append_system_prompt` 不落盘为独立 CLI 参数
（ACP 不暴露 system prompt 覆盖），由 `compose_prompt()` 合并进首轮 prompt 文本；
resume 时不重复注入角色前缀。响应：

```json
{"stopReason":"end_turn","usage":{
  "inputTokens":20,"outputTokens":10,"cachedReadTokens":0,"cachedWriteTokens":0,"totalTokens":30}}
```

### `session/request_permission`

ACP server 在工具需要审批时发来：

```json
{"sessionId":"s","toolCall":{"toolCallId":"t1","title":"Write ...","kind":"edit"},
 "options":[{"optionId":"allow","kind":"allow_once","name":"Allow"}]}
```

响应优先级：

1. `HarnessRequest.permission_handler`（`HarnessPermissionHandler::decide`）——
   优先调用它；返回 `AllowOnce` / `AllowAlways` / `RejectOnce` /
   `RejectAlways` / `Cancelled`。处理器有两种：
   - **交互式审批桥** `HarnessApprovalHandler`：把请求转成统一审批队列里
     的人工决策（coding agent / chat 使用）；
   - **非交互白名单** `ToolAllowListPermissionHandler`：不阻塞、不弹窗——
     命中白名单立即 `AllowOnce`，其余立即 `RejectOnce`（planner / evaluator
     使用）。
2. 否则退回 backend 静态策略 `AcpPermissionPolicy`：
   - `AutoAllow`（默认）：优先 `allow_once` → `allow_always` → 任意 `allow*`
   - `AutoDeny`：优先 `reject_once` → `reject_always` → 任意 `reject*`

返回 `{"outcome":{"outcome":"selected","optionId":"..."}}`；无匹配时返回
`{"outcome":{"outcome":"cancelled"}}` 并上报 `PermissionDenied` 事件。
coding agent 在隔离 worktree 内默认使用 `bypassPermissions`，通常不会触发
权限请求；evaluator profile 显式使用 `dontAsk`；planner 显式使用 `plan`；
chat 使用 `bypassPermissions`。

AgentSwarm 侧的审批策略：

- **coding agent / chat**：挂载 `HarnessApprovalHandler`（`for_agent` /
  `for_chat`），将 `session/request_permission` 转发到统一审批队列
  （`ApprovalCoordinator` + `approval_requests` 表 + `approval-requested` /
  `approval-resolved` 事件）。批准 → `AllowOnce`，拒绝/超时 → `RejectOnce`，
  取消 → `Cancelled`；无 `ApprovalCoordinator`、无 `Database`、无 mission
  上下文或审批入队失败时记录 warning 并回退 `AllowOnce`。
- **planner**：挂载 `ToolAllowListPermissionHandler`，白名单 =
  `Read` / `Glob` / `Grep` + 全部 `mcp__agent_swarm__<planner tool>`。
  planner 在 `plan` 模式下，带 `readOnlyHint` 的 MCP 工具会先走到
  `session/request_permission`；白名单 handler 立即放行，其它内置工具立即
  拒绝——全程不进入用户审批队列，也不会阻塞 planner。`plan` 模式本身仍会
  拒绝 `Write` / `Edit` / 写类 `Bash`，形成双保险。
- **evaluator**：`HarnessProfile::evaluator()` 显式设置 `dontAsk`，并挂载
  空白名单 `ToolAllowListPermissionHandler`（任何残留请求立即 `RejectOnce`）。
  评审不会等待审批，也不会执行写操作。
- 这里刻意**不给 planner / evaluator 设置 `bypassPermissions`**：CodeAgentCLI
  的 `bypassPermissions` 在权限检查最前面直接放行，而 ACP 协议当前又不支持
  传递工具裁剪列表——一旦 bypass，内置 `Write` / `Bash` 也会被允许。用
  “模式约束 + 非交互白名单”可以达到不中断审批的效果，同时保留工具种类限制。

## `session/update` 归一化

| ACP `sessionUpdate` | `HarnessEvent` |
| --- | --- |
| `agent_message_chunk` | 累加 `assistant_text` + `TextDelta`；prompt 结束时发 `AssistantText` |
| `agent_thought_chunk` | `ReasoningDelta` |
| `tool_call` / `tool_call_update`（首次） | `ToolUseStarted`；带非空 `rawInput` 时 `ToolUse` |
| `tool_call_update`（`status=completed/failed`） | `ToolResult`（`is_error = failed`） |
| `plan` | `ToolProgress { type: "plan", entries }` |
| `usage_update` | 记录 `cost.amount` 作为 `total_cost_usd` |
| `user_message_chunk` / `available_commands_update` / `current_mode_update` / `config_option_update` / `session_info_update` | 当前忽略 |
| 其它 | debug 日志忽略 |

> **实测限制**：CodeAgentCLI `src/services/acp/bridge.ts` 的 `user` 分支会跳过
> tool_result 消息，因此工具完成后可能不会出现 `status: completed` 的
> `tool_call_update`。ACP backend 在 prompt 结束时调用
> `flush_pending_tool_results()`，为仍未闭合的工具补发 `ToolResult`（带上
> 已收到的 `rawOutput`/`content` 渲染结果），保证上层 ToolUse → ToolResult 配对。
> 对于 MCP 自定义工具，若 `tool_call_update` 未携带结果文本，flush 会回退读取
> `McpHttpServer` 记录的该工具最近一次真实返回值（含 `is_error`）。

`PromptResponse.usage` 映射为 `HarnessUsage`；`stopReason == "refusal"` 记为
`is_error`；`stopReason == "cancelled"` 返回 `HarnessError::Cancelled`。
若请求带 `json_schema`，从最终文本（兼容 ```json fence）解析
`structured_output`。

## 本地 MCP 自定义工具桥接

`HarnessRequest.custom_tools`（`CustomToolHandler`）在每次 harness 运行期间启动
进程内 Streamable HTTP MCP server（`harness::mcp::McpHttpServer`，绑定
`127.0.0.1:0`），通过 `session/new.mcpServers`（ACP）或临时 `--mcp-config`
（print）挂载，server name 固定为 `agent_swarm`。

- `initialize` 回显客户端 `protocolVersion`，声明 `capabilities.tools`。
- `tools/list` 返回 `name` / `description` / `inputSchema`，并带
  `_meta.codeagent/alwaysLoad = true`（让工作流工具直接进入模型工具列表，而不是
  延迟加载）。`read_only_hint = true` 时附加
  `annotations.readOnlyHint = true`。
- `tools/call` 把 `mcp__agent_swarm__<tool>` 与模型可见别名 `agent_swarm_<tool>`
  归一化为 `<tool>` 后调用 handler，并把结果缓存用于上述 flush 回退。
- 仅实现 POST（Batch 与单条 JSON-RPC 均支持）；`notifications/*` 返回 202；
  GET SSE / DELETE 返回 405。

CodeAgentCLI 把 MCP 工具以 `mcp__agent_swarm__<tool>` 作为权限规则名，并以
`agent_swarm_<tool>` 作为模型可见别名；因此 `HarnessProfile` 的 tool policy /
`PLANNER_HARNESS_TOOL_NOTE` 使用这两套名称。

## 权限模式与 profile

`effective_permission_mode(profile)`：

- `profile.permission_mode` 显式设置时直接使用
- 无工具 profile（`tool_policy.builtin == Some([])`，evaluator）→ `dontAsk`
- 其它（coding agent）→ `bypassPermissions`

ACP 不暴露 `--tools` / `--disallowed-tools` / system prompt 覆盖，因此：

- tool policy 在 ACP 路径上由权限模式 + 非交互权限白名单（permission
  handler）/ 调用方 prompt 共同约束；CodeAgentCLI 自身的工具列表不做裁剪；
- `HarnessProfile::coding_agent()` 的 ACP 请求不做工具裁剪（CodeAgentCLI 默认
  工具集），通过隔离 worktree + `bypassPermissions` 运行；AgentSwarm 工作流工具
  由本地 MCP bridge 提供，`task_complete` 只记录 summary，最终由
  `evaluate_completion` 校验；
- evaluator profile 显式 `dontAsk` + 空白名单：不会执行写操作，也不会等待审批；
- planner profile 显式 `plan` 模式 + 白名单（Read/Glob/Grep + 全部 planner
  MCP 工具）：计划模式会拒绝内置 `Write` / `Edit` / 写类 `Bash`（实测文件不会
  被写入），带 `annotations.readOnlyHint` 的 MCP planner 工具由白名单立即放行，
  全程不进入用户审批队列；
- chat profile 使用 `bypassPermissions` 以保证内置文件工具可编辑 mission 工作区，
  `propose_followup_mission` / `task_complete` 通过 MCP 桥接回 AgentSwarm。

---

# print/stream-json backend（legacy fallback）

## 调用形态

每次 harness 运行 = 启动一次 `codeagentcli` 子进程：

```text
codeagentcli -p \
  --input-format text \
  --output-format stream-json \
  --verbose \
  --skip-safe-check \
  --model <model> \
  --permission-mode <bypassPermissions|acceptEdits|default|dontAsk|plan|auto> \
  [--include-partial-messages] \
  [--system-prompt <prompt>] [--append-system-prompt <prompt>] \
  [--tools <comma-list>] [--allowed-tools <comma-list>] [--disallowed-tools <comma-list>] \
  [--max-turns N] [--fallback-model M] [--max-budget-usd X] \
  [--json-schema <json>] [--session-id ID] [--resume ID] \
  [--add-dir DIR]... [--mcp-config FILE] [--bare] [--no-session-persistence]
```

- **prompt** 写入子进程 **stdin**（`--input-format text`），写完关闭 stdin。
- **stdout** 是 NDJSON，stderr 仅用于失败诊断。
- `--skip-safe-check` 必须传：headless 模式下跳过"是否信任该目录"的交互提示。
- 取消：以 `CancellationToken` 驱动，取消时 `kill` 子进程（`kill_on_drop` 兜底）。

## stream-json 消息（实测）

### 1. `system` / `init`

```json
{"type":"system","subtype":"init","cwd":"/abs/path","session_id":"<uuid>",
 "tools":["Grep","Read"],"mcp_servers":[],"model":"mock-model",
 "permissionMode":"bypassPermissions","slash_commands":["..."],"skills":["..."],
 "agents":["general-purpose","Explore","Plan"],"plugins":[],
 "codeagent_version":"1.2605.00","apiKeySource":"none"}
```

`--tools ""` 会把 `tools` 置为 `[]`；`--tools "Read,Grep"` 只保留列出工具；
`--disallowed-tools` 在默认工具池上做减法。

### 2. `stream_event`（仅 `--include-partial-messages`）

内层 `event` 是 Anthropic 风格流事件（`content_block_start` /
`content_block_delta` text_delta / thinking_delta / input_json_delta /
`message_delta`）。

### 3. `assistant`（完整消息）

```json
{"type":"assistant","message":{"role":"assistant","content":[
  {"type":"text","text":"Hello from mock server."},
  {"type":"tool_use","id":"toolu_1","name":"Read","input":{"file_path":"a.rs"}},
  {"type":"thinking","thinking":"..."}],
  "stop_reason":null,"usage":{...}},"session_id":"...","uuid":"..."}
```

### 4. `user`（tool_result）

```json
{"type":"user","message":{"role":"user","content":[
  {"type":"tool_result","tool_use_id":"toolu_1","content":"...","is_error":false}]}}
```

### 5. `result`（终态）

```json
{"type":"result","subtype":"success","is_error":false,
 "duration_ms":29,"duration_api_ms":10,"num_turns":1,
 "result":"Hello from mock server.","stop_reason":"end_turn",
 "session_id":"<uuid>","total_cost_usd":0.000175,
 "usage":{"input_tokens":10,"output_tokens":5,
          "cache_read_input_tokens":0,"cache_creation_input_tokens":0},
 "modelUsage":{"mock-model":{"inputTokens":10,"outputTokens":5,
   "cacheReadInputTokens":0,"cacheCreationInputTokens":0,
   "costUSD":0.000175,"contextWindow":196000,"maxOutputTokens":32000}},
 "permission_denials":[]}
```

错误/超预算等场景 `subtype != "success"`、`is_error: true`，`errors` 数组给出原因。
**即使 `is_error: true`，进程也可能以 0/非 0 退出；上层必须以 `result` 行为准。**

### 6. 归一化事件映射（print）

| stream-json | `HarnessEvent` |
| --- | --- |
| `system/init` | `SessionStarted { session_id, model, tools, cwd }` |
| `stream_event.content_block_delta.text_delta` | `TextDelta` |
| `stream_event.content_block_delta.thinking_delta` | `ReasoningDelta` |
| `stream_event.content_block_start` (tool_use) | `ToolUseStarted` |
| `stream_event.content_block_delta.input_json_delta` | `ToolProgress`（phase=input_json_delta） |
| `assistant.content[].text` | `AssistantText` |
| `assistant.content[].tool_use` | `ToolUse { id, name, input }` |
| `assistant.content[].thinking` | `ReasoningDelta` |
| `user.content[].tool_result` | `ToolResult { tool_use_id, tool_name: None, content, is_error }` |
| `result` | 终态 `HarnessOutcome` |
| `system/status` | `Status` |
| `compact_boundary` | `Compaction` |
| `tool_progress` | `ToolProgress` |
| `permission_denied` | `PermissionDenied` |

## 已接入的统一 harness profile

`agent_harness_backend` 为 ACP 或 print 时，`build_harness_backend()` 统一构造
backend；调用方 shared：

| Profile | 调用方 | ACP 路径 | print 路径 | 说明 |
| --- | --- | --- | --- | --- |
| `HarnessProfile::coding_agent()` | `AgentEngine::run_via_codeagent_harness` | 默认，`bypassPermissions`，session 可 resume + 本地 MCP 桥接 workflow 工具 | 默认工具集 + `--disallowed-tools` + `--mcp-config` | 文件/shell 走 CodeAgentCLI 内置工具；`todo_write` / `enter_plan_mode` / `ask_user_question` / `publish_artifact` / `report_upstream_defect` / `task_complete` 经 MCP 回 AgentSwarm；完成后仍走 `evaluate_completion`（task_contract + guardrails）；修复反馈复用同一 session（ACP `session/resume` / print `--resume`） |
| `HarnessProfile::evaluator()` | `EvaluatorAgent::call_codeagent_harness_for_evaluation` | `dontAsk` + 空白名单，不等待审批、不执行写工具 | `--tools ""` 纯评审 | 解析结构化 JSON 输出后复用原有 `parse_evaluation_json` 校验 |
| `HarnessProfile::planner()` | `PlannerEngine::drive_loop_harness` | `plan` 模式 + 非交互白名单（Read/Glob/Grep + 全部 planner MCP 工具）+ 本地 MCP 桥接 | 只读工具 + `--mcp-config` 桥接 | 工具含 `propose_task` / `validate_plan` / `finalize_plan`；`readOnlyHint=true` 以通过 plan 模式；权限请求立即放行/拒绝，不进入用户审批队列 |
| `HarnessProfile::chat()` | `ChatAgent::run_loop_harness` | `bypassPermissions` + 本地 MCP 桥接控制工具 | 默认工具集 + `--mcp-config` 桥接 | MCP 仅暴露 `propose_followup_mission` / `task_complete`；文件编辑走 CodeAgentCLI 内置工具 |

## 未覆盖 / 后续扩展点

- **AgentSwarm 内置工具集与 CodeAgentCLI 内置工具集的差异**：harness 模式下
  文件/shell 操作由 CodeAgentCLI 自带工具执行，因此 `dispatch_tool` 里的
  exploration cache、approval gate、evidence truncation、tool_summary 等
  wrapper 不参与编码执行；只有 MCP 桥接的 workflow 工具经过 AgentSwarm 的
  DB/事件处理。
- **审批门 / hooks**：coding agent / chat 的 `session/request_permission` 通过
  `HarnessApprovalHandler` 转发到 AgentSwarm 统一审批队列；planner / evaluator
  使用 `ToolAllowListPermissionHandler` 立即放行/拒绝，不进入审批队列（见上文
  `session/request_permission` 章节）；`PreToolUse` / `PostToolUse` 等 hooks
  尚未接入 ACP。
- **ACP 工具白名单**：ACP 不暴露工具裁剪参数；coding agent 依赖隔离 worktree，
  evaluator 依赖 `dontAsk` + 空白名单，planner 依赖 `plan` 模式 + 非交互白名单
  （MCP `readOnlyHint` 只读工具自动放行，其它拒绝）。Chat 的 "不委派子 agent"
  目前仅靠 system prompt 约束。
- **多轮会话复用**：当前每次 `run` 启动独立 ACP 进程；同一 session 通过
  `session/resume` 跨进程恢复。若要进程常驻复用（多轮交互低延迟），可在上层
  维护常驻 ACP 客户端池。
- **结构化输出**：print 路径透传 `--json-schema`；ACP 路径在客户端解析最终文本
  为 `structured_output`（用于 evaluator）。

## 验证

单元测试（默认运行，含 ACP 编解码/事件映射/权限响应/取消，使用 fake ACP agent）：

```bash
cd src-tauri && cargo test --lib harness
```

真实 sidecar 冒烟测试（需要 mock OpenAI-compatible SSE server 与 CodeAgentCLI 二进制）：

```bash
# ACP：文本往返 + resume + 工具调用 + evaluator dontAsk + 取消
#      + MCP 自定义工具桥接（plan 模式） + plan 模式拦截内置 Write
#      + 交互式 permission handler（AllowOnce）
AGENT_SWARM_CODEAGENT_LIVE=1 \
AGENT_SWARM_CODEAGENT_BIN=/path/to/codeagentcli \
AGENT_SWARM_MOCK_LLM_URL=http://127.0.0.1:47312/v1 \
cargo test --lib harness::acp::tests::live -- --ignored --nocapture --test-threads=1

# print（legacy）：文本往返 + 取消 + MCP 自定义工具桥接
AGENT_SWARM_CODEAGENT_LIVE=1 \
AGENT_SWARM_CODEAGENT_BIN=/path/to/codeagentcli \
AGENT_SWARM_MOCK_LLM_URL=http://127.0.0.1:47312/v1 \
cargo test --lib harness::codeagent::tests::live -- --ignored --nocapture --test-threads=1
```

mock server 需：

- 对 `slow-model` 延迟响应（测试取消）；
- 默认响应 `Hello from mock server.`；
- 含 `USE_WRITE` 的 prompt 首次返回 `Write` tool_call（写 `written.txt`），收到
  tool result 后响应 `Tool workflow complete.`；
- 含 `USE_MCP` 的 prompt 首次返回 MCP 工具调用
  `agent_swarm_propose_task`（参数 `{"id":"T1","title":"Mock task"}`），收到
  tool result 后响应 `Tool workflow complete.`（同一路径覆盖 coding agent /
  planner / chat 的 `agent_swarm_<tool>` MCP 桥接）；
- 含 `EVAL_JSON` 的 prompt 响应评审 JSON
  `{"file_reviews":[],"overall_score":9.0,"summary":"mock review"}`。
