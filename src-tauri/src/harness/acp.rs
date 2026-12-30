//! CodeAgentCLI ACP（Agent Client Protocol）backend。
//!
//! 与 `--print --output-format stream-json` 的短生命周期调用相比，ACP 是
//! 长生命周期 JSON-RPC over stdio（NDJSON）协议：
//!
//! ```text
//! codeagentcli --acp
//!   initialize            -> agentCapabilities / sessionCapabilities
//!   session/new | resume  -> sessionId / modes / models
//!   session/prompt        -> session/update* ... -> PromptResponse
//!   session/cancel        <- 取消通知（notification，无 id）
//!   session/request_permission -> 客户端返回所选 optionId
//! ```
//!
//! 这里把 CodeAgentCLI 作为 `HarnessBackend` 驱动，并把 ACP `session/update`
//! 归一化成 [`HarnessEvent`]。协议细节见 `docs/harness/codeagentcli-protocol.md`。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio_util::sync::CancellationToken;

use super::resolve_codeagent_binary;
use super::mcp::{normalize_mcp_tool_name, McpHttpServer};
use super::{
    HarnessBackend, HarnessError, HarnessEvent, HarnessOutcome, HarnessPermissionDecision,
    HarnessPermissionHandler, HarnessPermissionOption, HarnessPermissionRequest, HarnessProfile,
    HarnessRequest, HarnessUsage,
};

/// ACP protocol version implemented by CodeAgentCLI.
pub const ACP_PROTOCOL_VERSION: u32 = 1;

const CANCEL_GRACE: Duration = Duration::from_secs(3);

/// How the client answers agent-initiated `session/request_permission`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AcpPermissionPolicy {
    /// Pick the first `allow_once` (or any `allow_*`) option.
    #[default]
    AutoAllow,
    /// Pick the first `reject_once` (or any `reject_*`) option.
    AutoDeny,
}

/// Configuration for [`AcpCodeAgentBackend`].
#[derive(Debug, Clone)]
pub struct AcpConfig {
    pub binary: PathBuf,
    pub permission_policy: AcpPermissionPolicy,
}

impl Default for AcpConfig {
    fn default() -> Self {
        Self {
            binary: resolve_codeagent_binary(),
            permission_policy: AcpPermissionPolicy::AutoAllow,
        }
    }
}

impl AcpConfig {
    pub fn with_binary(mut self, binary: impl Into<PathBuf>) -> Self {
        self.binary = binary.into();
        self
    }

    pub fn with_permission_policy(mut self, policy: AcpPermissionPolicy) -> Self {
        self.permission_policy = policy;
        self
    }
}

/// Unified harness backend that talks to `codeagentcli --acp`.
#[derive(Debug, Clone, Default)]
pub struct AcpCodeAgentBackend {
    config: AcpConfig,
}

impl AcpCodeAgentBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_config(config: AcpConfig) -> Self {
        Self { config }
    }

    pub fn binary(&self) -> &Path {
        &self.config.binary
    }

    async fn run_inner(
        &self,
        request: HarnessRequest,
        cancel: CancellationToken,
        event_sink: &(dyn Fn(HarnessEvent) + Send + Sync),
    ) -> Result<HarnessOutcome, HarnessError> {
        let mut env = request.env.clone();
        // ACP 默认与 print backend 保持一致的 bypass 语义；CodeAgentCLI 需要
        // 本地显式 opt-in 才把 bypassPermissions 暴露到 availableModes。
        env.entry("CODEAGENT3_ACP_ALLOW_BYPASS_PERMISSIONS".to_string())
            .or_insert_with(|| "1".to_string());

        tracing::info!(
            target: "harness::acp",
            binary = %self.config.binary.display(),
            profile = %request.profile.name,
            model = %request.model,
            cwd = %request.cwd.display(),
            "spawning codeagentcli ACP session"
        );

        let mut cmd = Command::new(&self.config.binary);
        cmd.arg("--acp")
            .current_dir(&request.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in &env {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                HarnessError::BinaryNotFound(self.config.binary.display().to_string())
            } else {
                HarnessError::Spawn(e.to_string())
            }
        })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| HarnessError::Spawn("missing stdin pipe".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| HarnessError::Spawn("missing stdout pipe".to_string()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| HarnessError::Spawn("missing stderr pipe".to_string()))?;

        let stderr_task = tokio::spawn(async move {
            let mut reader = BufReader::new(stderr).lines();
            let mut buf = String::new();
            const CAP: usize = 64 * 1024;
            while let Ok(Some(line)) = reader.next_line().await {
                if buf.len() < CAP {
                    buf.push_str(&line);
                    buf.push('\n');
                }
            }
            buf
        });

        let custom_mcp = match &request.custom_tools {
            Some(handler) => Some(McpHttpServer::start(handler.clone()).await?),
            None => None,
        };

        let result = {
            let mut client = AcpClient {
                stdin,
                stdout: BufReader::new(stdout),
                next_id: 1,
            };
            self.drive_session(
                &mut client,
                &request,
                custom_mcp.as_ref(),
                &cancel,
                event_sink,
            )
            .await
        };
        drop(custom_mcp);

        // 结束 ACP 子进程（client drop 已关闭 stdin）。
        drop(child.kill().await);
        let _ = child.wait().await;

        let stderr_text = match tokio::time::timeout(Duration::from_secs(2), stderr_task).await {
            Ok(Ok(text)) => text,
            _ => String::new(),
        };
        if !stderr_text.trim().is_empty() {
            tracing::debug!(
                target: "harness::acp",
                stderr = %tail_chars(&stderr_text, 4000),
                "codeagentcli ACP stderr"
            );
        }

        match result {
            Err(HarnessError::Protocol(msg)) => {
                let tail = tail_chars(stderr_text.trim(), 1200);
                if tail.is_empty() {
                    Err(HarnessError::Protocol(msg))
                } else {
                    Err(HarnessError::Protocol(format!("{msg} (stderr: {tail})")))
                }
            }
            other => other,
        }
    }

    async fn drive_session(
        &self,
        client: &mut AcpClient,
        request: &HarnessRequest,
        custom_mcp: Option<&McpHttpServer>,
        cancel: &CancellationToken,
        event_sink: &(dyn Fn(HarnessEvent) + Send + Sync),
    ) -> Result<HarnessOutcome, HarnessError> {
        let started = Instant::now();
        let policy = self.config.permission_policy;

        let init_id = client
            .request_start(
                "initialize",
                json!({
                    "protocolVersion": ACP_PROTOCOL_VERSION,
                    "clientCapabilities": {
                        "fs": {"readTextFile": false, "writeTextFile": false},
                        "terminal": false,
                    },
                    "clientInfo": {
                        "name": "agent_swarm",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                }),
            )
            .await?;
        let init_result = client
            .wait_for_response(init_id, None, cancel, policy, None, None, None)
            .await?;
        let caps = AcpServerCapabilities::from_initialize(&init_result);

        let mode = effective_permission_mode(&request.profile);
        let mut mcp_servers = match &request.profile.mcp_config {
            Some(path) => load_mcp_servers(path).map_err(HarnessError::Backend)?,
            None => Vec::new(),
        };
        if let Some(server) = custom_mcp {
            // In-process MCP bridge for AgentSwarm custom workflow tools
            // (planner / chat). Server name must match the tool alias prefix
            // documented in `harness::mcp_tool_alias`.
            mcp_servers.push(json!({
                "name": "agent_swarm",
                "type": "http",
                "url": server.url(),
                "headers": [],
            }));
        }
        let session_method = choose_session_method(request, &caps);
        let mut params = json!({
            "cwd": request.cwd.to_string_lossy(),
            "mcpServers": mcp_servers,
            "_meta": {"permissionMode": mode},
        });
        if !request.profile.extra_dirs.is_empty() {
            params["additionalDirectories"] = Value::Array(
                request
                    .profile
                    .extra_dirs
                    .iter()
                    .map(|p| json!(p.to_string_lossy()))
                    .collect(),
            );
        }
        if matches!(session_method, "session/resume" | "session/load") {
            let sid = request
                .resume_session_id
                .clone()
                .or_else(|| request.session_id.clone())
                .unwrap_or_default();
            params["sessionId"] = json!(sid);
        }

        let setup_id = client.request_start(session_method, params).await?;
        let setup_result = client
            .wait_for_response(setup_id, None, cancel, policy, None, None, None)
            .await?;
        if cancel.is_cancelled() {
            return Err(HarnessError::Cancelled);
        }

        let session_id = setup_result
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if session_id.is_empty() {
            return Err(HarnessError::Protocol(
                "ACP session setup returned no sessionId".to_string(),
            ));
        }

        let (current_model, available_models) = parse_session_models(&setup_result);
        let current_mode = setup_result
            .pointer("/modes/currentModeId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let available_modes = parse_available_modes(&setup_result);

        if !request.model.trim().is_empty()
            && current_model.as_deref() != Some(request.model.as_str())
        {
            if available_models.iter().any(|m| m == &request.model) {
                let id = client
                    .request_start(
                        "session/set_model",
                        json!({"sessionId": session_id, "modelId": request.model}),
                    )
                    .await?;
                client
                    .wait_for_response(
                        id,
                        Some(&session_id),
                        cancel,
                        policy,
                        None,
                        None,
                        None,
                    )
                    .await?;
            } else {
                tracing::warn!(
                    target: "harness::acp",
                    requested = %request.model,
                    current = ?current_model,
                    available = ?available_models,
                    "requested model is not advertised by ACP session; keeping current model"
                );
            }
        }

        if !mode.is_empty() && current_mode != mode && available_modes.iter().any(|m| m == &mode)
        {
            let id = client
                .request_start(
                    "session/set_mode",
                    json!({"sessionId": session_id, "modeId": mode}),
                )
                .await?;
            client
                .wait_for_response(
                    id,
                    Some(&session_id),
                    cancel,
                    policy,
                    None,
                    None,
                    None,
                )
                .await?;
        }

        event_sink(HarnessEvent::SessionStarted {
            session_id: session_id.clone(),
            model: request.model.clone(),
            tools: Vec::new(),
            cwd: Some(request.cwd.to_string_lossy().to_string()),
        });
        event_sink(HarnessEvent::TurnStarted);

        let mut state = PromptState::new(session_id.clone());
        state.turn_count = 1;

        let prompt_text = compose_prompt(request);
        let prompt_id = client
            .request_start(
                "session/prompt",
                json!({
                    "sessionId": session_id,
                    "prompt": [{"type": "text", "text": prompt_text}],
                }),
            )
            .await?;

        let prompt_result = client
            .wait_for_response(
                prompt_id,
                Some(&session_id),
                cancel,
                policy,
                Some(&mut state),
                Some(event_sink),
                request.permission_handler.as_deref(),
            )
            .await?;

        let stop_reason = prompt_result
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn")
            .to_string();
        if stop_reason == "cancelled" || cancel.is_cancelled() {
            return Err(HarnessError::Cancelled);
        }

        flush_pending_tool_results(&mut state, custom_mcp, event_sink);

        if !state.assistant_text.is_empty() {
            event_sink(HarnessEvent::AssistantText {
                text: state.assistant_text.clone(),
            });
        }

        let usage = parse_usage(prompt_result.get("usage"));
        let is_error = stop_reason == "refusal";
        let errors = if is_error {
            vec![format!("ACP stopReason: {stop_reason}")]
        } else {
            Vec::new()
        };
        let structured_output = if request.json_schema.is_some() {
            parse_json_output(&state.assistant_text)
        } else {
            None
        };

        Ok(HarnessOutcome {
            session_id,
            is_error,
            final_text: state.assistant_text,
            stop_reason: Some(stop_reason),
            usage,
            num_turns: state.turn_count.max(1),
            duration_ms: started.elapsed().as_millis() as u64,
            total_cost_usd: state.total_cost_usd,
            errors,
            permission_denials: state.permission_denials,
            structured_output,
        })
    }
}

#[async_trait]
impl HarnessBackend for AcpCodeAgentBackend {
    fn name(&self) -> &'static str {
        "codeagentcli-acp"
    }

    async fn run(
        &self,
        request: HarnessRequest,
        cancel: CancellationToken,
        event_sink: &(dyn Fn(HarnessEvent) + Send + Sync),
    ) -> Result<HarnessOutcome, HarnessError> {
        self.run_inner(request, cancel, event_sink).await
    }
}

struct AcpClient {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl AcpClient {
    async fn write_json(&mut self, value: &Value) -> Result<(), HarnessError> {
        let mut line = serde_json::to_string(value)
            .map_err(|e| HarnessError::Protocol(format!("serialize ACP message: {e}")))?;
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| HarnessError::Protocol(format!("write ACP stdin: {e}")))?;
        self.stdin
            .flush()
            .await
            .map_err(|e| HarnessError::Protocol(format!("flush ACP stdin: {e}")))?;
        Ok(())
    }

    async fn request_start(&mut self, method: &str, params: Value) -> Result<u64, HarnessError> {
        let id = self.next_id;
        self.next_id += 1;
        self.write_json(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await?;
        Ok(id)
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), HarnessError> {
        self.write_json(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await
    }

    async fn read_line(&mut self) -> Result<Option<String>, HarnessError> {
        let mut line = String::new();
        let n = self
            .stdout
            .read_line(&mut line)
            .await
            .map_err(|e| HarnessError::Protocol(format!("read ACP stdout: {e}")))?;
        if n == 0 {
            Ok(None)
        } else {
            Ok(Some(line))
        }
    }

    async fn wait_for_response(
        &mut self,
        expected_id: u64,
        session_id: Option<&str>,
        cancel: &CancellationToken,
        policy: AcpPermissionPolicy,
        mut state: Option<&mut PromptState>,
        event_sink: Option<&(dyn Fn(HarnessEvent) + Send + Sync)>,
        permission_handler: Option<&dyn HarnessPermissionHandler>,
    ) -> Result<Value, HarnessError> {
        let mut cancel_sent = false;

        loop {
            enum ReadStep {
                Line(Result<Option<String>, HarnessError>),
                Cancelled,
            }

            let step = if cancel_sent {
                match tokio::time::timeout(CANCEL_GRACE, self.read_line()).await {
                    Ok(r) => ReadStep::Line(r),
                    Err(_) => return Err(HarnessError::Cancelled),
                }
            } else {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => ReadStep::Cancelled,
                    r = self.read_line() => ReadStep::Line(r),
                }
            };

            let line = match step {
                ReadStep::Cancelled => {
                    if !cancel_sent {
                        if let Some(sid) = session_id {
                            let _ = self
                                .notify("session/cancel", json!({"sessionId": sid}))
                                .await;
                            cancel_sent = true;
                        } else {
                            // Setup/initialize wait: no session to cancel yet.
                            return Err(HarnessError::Cancelled);
                        }
                    }
                    continue;
                }
                ReadStep::Line(Ok(Some(line))) => line,
                ReadStep::Line(Ok(None)) => {
                    if cancel_sent || cancel.is_cancelled() {
                        return Err(HarnessError::Cancelled);
                    }
                    return Err(HarnessError::Protocol(
                        "ACP agent closed stdout unexpectedly".to_string(),
                    ));
                }
                ReadStep::Line(Err(e)) => return Err(e),
            };

            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(
                        target: "harness::acp",
                        error = %e,
                        line = %tail_chars(trimmed, 300),
                        "ignoring non-JSON ACP stdout line"
                    );
                    continue;
                }
            };

            let method = msg.get("method").and_then(Value::as_str);
            let msg_id = msg.get("id");

            // Server -> client request (has both method and id).
            if let (Some(method), Some(id)) = (method, msg_id) {
                if method == "session/request_permission" {
                    let decision = if let Some(handler) = permission_handler {
                        let perm_req = build_permission_request(&msg);
                        handler.decide(perm_req, cancel).await
                    } else {
                        permission_decision_from_policy(policy)
                    };
                    let (response_result, denial) =
                        build_permission_response_for_decision(&msg, decision);
                    self.write_json(&json!({
                        "jsonrpc": "2.0",
                        "id": id.clone(),
                        "result": response_result,
                    }))
                    .await?;
                    if cancel.is_cancelled() {
                        return Err(HarnessError::Cancelled);
                    }
                    if let Some((tool_name, tool_call_id)) = denial {
                        if let (Some(st), Some(sink)) = (
                            state.as_mut().map(|s| &mut **s),
                            event_sink,
                        ) {
                            let tool_call = msg
                                .pointer("/params/toolCall")
                                .cloned()
                                .unwrap_or(Value::Null);
                            st.permission_denials.push(tool_call);
                            sink(HarnessEvent::PermissionDenied {
                                tool_name,
                                tool_use_id: tool_call_id,
                            });
                        }
                    }
                } else {
                    tracing::debug!(
                        target: "harness::acp",
                        method = %method,
                        "rejecting unsupported ACP server request"
                    );
                    self.write_json(&json!({
                        "jsonrpc": "2.0",
                        "id": id.clone(),
                        "error": {
                            "code": -32601,
                            "message": "Method not found",
                            "data": {"method": method},
                        },
                    }))
                    .await?;
                }
                continue;
            }

            // Server -> client notification (has method, no id).
            if let Some(method) = method {
                if method == "session/update" && !cancel_sent {
                    if let (Some(st), Some(sink)) = (
                        state.as_mut().map(|s| &mut **s),
                        event_sink,
                    ) {
                        if let Some(update) = msg.pointer("/params/update") {
                            handle_session_update(update, st, sink);
                        }
                    }
                }
                continue;
            }

            // Response to our request.
            if let Some(id) = msg_id {
                if id.as_u64() == Some(expected_id) {
                    if let Some(err) = msg.get("error") {
                        return Err(HarnessError::Backend(format!(
                            "ACP request failed: {}",
                            format_jsonrpc_error(err)
                        )));
                    }
                    return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                }
            }
        }
    }
}

struct PromptState {
    session_id: String,
    assistant_text: String,
    total_cost_usd: f64,
    tool_names: HashMap<String, String>,
    tool_use_emitted: HashSet<String>,
    tool_result_emitted: HashSet<String>,
    /// Latest rendered output seen for a tool call (ACP may omit the terminal
    /// `status: completed` update; see [`flush_pending_tool_results`]).
    tool_outputs: HashMap<String, String>,
    permission_denials: Vec<Value>,
    turn_count: u32,
}

impl PromptState {
    fn new(session_id: String) -> Self {
        Self {
            session_id,
            assistant_text: String::new(),
            total_cost_usd: 0.0,
            tool_names: HashMap::new(),
            tool_use_emitted: HashSet::new(),
            tool_result_emitted: HashSet::new(),
            tool_outputs: HashMap::new(),
            permission_denials: Vec::new(),
            turn_count: 0,
        }
    }
}

/// CodeAgentCLI's ACP bridge currently drops `user` tool_result messages, so a
/// tool call can finish without a `tool_call_update { status: completed }`.
/// Flush any still-open tool calls at prompt end so upper layers still receive
/// a balanced ToolUse → ToolResult pair.
fn flush_pending_tool_results(
    state: &mut PromptState,
    custom_mcp: Option<&McpHttpServer>,
    event_sink: &(dyn Fn(HarnessEvent) + Send + Sync),
) {
    let mut pending: Vec<(String, String)> = state
        .tool_names
        .iter()
        .filter(|(id, _)| !state.tool_result_emitted.contains(*id))
        .map(|(id, name)| (id.clone(), name.clone()))
        .collect();
    pending.sort();
    for (id, name) in pending {
        state.tool_result_emitted.insert(id.clone());
        let mut content = state.tool_outputs.remove(&id).unwrap_or_default();
        let mut is_error = false;
        if content.is_empty() {
            if let Some(server) = custom_mcp {
                if let Some(record) =
                    server.take_tool_output(normalize_mcp_tool_name(&name))
                {
                    content = record.content;
                    is_error = record.is_error;
                }
            }
        }
        event_sink(HarnessEvent::ToolResult {
            tool_use_id: id,
            tool_name: Some(name),
            content,
            is_error,
        });
    }
}

fn handle_session_update(
    update: &Value,
    state: &mut PromptState,
    event_sink: &(dyn Fn(HarnessEvent) + Send + Sync),
) {
    let kind = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");

    match kind {
        "agent_message_chunk" => {
            let text = extract_content_text(update.get("content"));
            if !text.is_empty() {
                state.assistant_text.push_str(&text);
                event_sink(HarnessEvent::TextDelta { text });
            }
        }
        "agent_thought_chunk" => {
            let text = extract_content_text(update.get("content"));
            if !text.is_empty() {
                event_sink(HarnessEvent::ReasoningDelta { text });
            }
        }
        "tool_call" | "tool_call_update" => {
            observe_tool_update(update, state, event_sink);
        }
        "plan" => {
            if let Some(entries) = update.get("entries") {
                event_sink(HarnessEvent::ToolProgress {
                    data: json!({"type": "plan", "entries": entries}),
                });
            }
        }
        "usage_update" => {
            if let Some(amount) = update
                .pointer("/cost/amount")
                .and_then(Value::as_f64)
            {
                state.total_cost_usd = amount;
            }
        }
        "user_message_chunk" | "available_commands_update" | "current_mode_update"
        | "config_option_update" | "session_info_update" => {}
        other => {
            tracing::debug!(
                target: "harness::acp",
                session_id = %state.session_id,
                update = %other,
                "ignoring unhandled ACP session update"
            );
        }
    }
}

fn observe_tool_update(
    update: &Value,
    state: &mut PromptState,
    event_sink: &(dyn Fn(HarnessEvent) + Send + Sync),
) {
    let tool_call_id = update
        .get("toolCallId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if tool_call_id.is_empty() {
        return;
    }

    if !state.tool_names.contains_key(&tool_call_id) {
        let name = update
            .pointer("/_meta/codeAgentCLI/toolName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                update
                    .get("title")
                    .and_then(Value::as_str)
                    .map(|t| t.split_whitespace().next().unwrap_or(t))
            })
            .or_else(|| update.get("kind").and_then(Value::as_str))
            .unwrap_or("tool")
            .to_string();
        state
            .tool_names
            .insert(tool_call_id.clone(), name.clone());
        event_sink(HarnessEvent::ToolUseStarted {
            id: tool_call_id.clone(),
            name,
        });
    }

    let name = state
        .tool_names
        .get(&tool_call_id)
        .cloned()
        .unwrap_or_else(|| "tool".to_string());

    if let Some(input) = update
        .get("rawInput")
        .filter(|v| is_non_empty_input(v))
    {
        if !state.tool_use_emitted.contains(&tool_call_id) {
            state.tool_use_emitted.insert(tool_call_id.clone());
            event_sink(HarnessEvent::ToolUse {
                id: tool_call_id.clone(),
                name: name.clone(),
                input: input.clone(),
            });
        }
    }

    let rendered_output = render_tool_output(update);
    if !rendered_output.is_empty() {
        state
            .tool_outputs
            .insert(tool_call_id.clone(), rendered_output.clone());
    }

    let status = update
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("");
    if status == "completed" || status == "failed" {
        if !state.tool_result_emitted.contains(&tool_call_id) {
            state.tool_result_emitted.insert(tool_call_id.clone());
            let content = if rendered_output.is_empty() {
                state.tool_outputs.remove(&tool_call_id).unwrap_or_default()
            } else {
                state.tool_outputs.remove(&tool_call_id);
                rendered_output
            };
            event_sink(HarnessEvent::ToolResult {
                tool_use_id: tool_call_id,
                tool_name: Some(name),
                content,
                is_error: status == "failed",
            });
        }
    }
}

fn permission_decision_from_policy(policy: AcpPermissionPolicy) -> HarnessPermissionDecision {
    match policy {
        AcpPermissionPolicy::AutoAllow => HarnessPermissionDecision::AllowOnce,
        AcpPermissionPolicy::AutoDeny => HarnessPermissionDecision::RejectOnce,
    }
}

fn permission_tool_identity(request: &Value) -> (String, String) {
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let tool_call = params.get("toolCall").cloned().unwrap_or(Value::Null);
    let tool_call_id = tool_call
        .get("toolCallId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tool_name = tool_call
        .pointer("/_meta/codeAgentCLI/toolName")
        .and_then(Value::as_str)
        .or_else(|| {
            tool_call
                .get("title")
                .and_then(Value::as_str)
                .map(|t| t.split_whitespace().next().unwrap_or(t))
        })
        .or_else(|| tool_call.get("kind").and_then(Value::as_str))
        .unwrap_or("tool")
        .to_string();
    (tool_name, tool_call_id)
}

fn build_permission_request(request: &Value) -> HarnessPermissionRequest {
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let tool_call = params.get("toolCall").cloned().unwrap_or(Value::Null);
    let (tool_name, tool_call_id) = permission_tool_identity(request);
    let title = tool_call
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let kind = tool_call
        .get("kind")
        .and_then(Value::as_str)
        .map(str::to_string);
    let input = tool_call
        .get("rawInput")
        .cloned()
        .unwrap_or(Value::Null);
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|opt| {
                    Some(HarnessPermissionOption {
                        kind: opt.get("kind")?.as_str()?.to_string(),
                        name: opt.get("name")?.as_str()?.to_string(),
                        option_id: opt.get("optionId")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    HarnessPermissionRequest {
        session_id,
        tool_call_id,
        tool_name,
        title,
        kind,
        input,
        options,
    }
}

#[cfg(test)]
fn build_permission_response(
    request: &Value,
    policy: AcpPermissionPolicy,
) -> (Value, Option<(String, String)>) {
    build_permission_response_for_decision(request, permission_decision_from_policy(policy))
}

fn build_permission_response_for_decision(
    request: &Value,
    decision: HarnessPermissionDecision,
) -> (Value, Option<(String, String)>) {
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (tool_name, tool_call_id) = permission_tool_identity(request);

    let (selected, denied) = match decision {
        HarnessPermissionDecision::AllowOnce => (
            pick_permission_option(&options, &["allow_once", "allow_always"], "allow"),
            false,
        ),
        HarnessPermissionDecision::AllowAlways => (
            pick_permission_option(&options, &["allow_always", "allow_once"], "allow"),
            false,
        ),
        HarnessPermissionDecision::RejectOnce => (
            pick_permission_option(&options, &["reject_once", "reject_always"], "reject"),
            true,
        ),
        HarnessPermissionDecision::RejectAlways => (
            pick_permission_option(&options, &["reject_always", "reject_once"], "reject"),
            true,
        ),
        HarnessPermissionDecision::Cancelled => (None, true),
    };

    match selected {
        Some(option_id) => {
            let result = json!({
                "outcome": {"outcome": "selected", "optionId": option_id}
            });
            let denial = if denied {
                Some((tool_name, tool_call_id))
            } else {
                None
            };
            (result, denial)
        }
        None => (
            json!({"outcome": {"outcome": "cancelled"}}),
            Some((tool_name, tool_call_id)),
        ),
    }
}

fn pick_permission_option(
    options: &[Value],
    preferred_kinds: &[&str],
    kind_prefix: &str,
) -> Option<String> {
    for wanted in preferred_kinds {
        if let Some(option_id) = options.iter().find_map(|opt| {
            let kind = opt.get("kind").and_then(Value::as_str)?;
            if kind == *wanted {
                opt.get("optionId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            } else {
                None
            }
        }) {
            return Some(option_id);
        }
    }
    options.iter().find_map(|opt| {
        let kind = opt.get("kind").and_then(Value::as_str)?;
        if kind.starts_with(kind_prefix) {
            opt.get("optionId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        } else {
            None
        }
    })
}

fn extract_content_text(content: Option<&Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    if let Some(text) = content.get("text").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(items) = content.as_array() {
        return items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("");
    }
    String::new()
}

fn is_non_empty_input(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Object(map) => !map.is_empty(),
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(arr) => !arr.is_empty(),
        _ => true,
    }
}

fn render_tool_output(update: &Value) -> String {
    if let Some(raw) = update.get("rawOutput") {
        if !raw.is_null() {
            return match raw {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
        }
    }
    if let Some(items) = update.get("content").and_then(Value::as_array) {
        return items
            .iter()
            .filter_map(render_tool_content_block)
            .collect::<Vec<_>>()
            .join("\n");
    }
    String::new()
}

fn render_tool_content_block(block: &Value) -> Option<String> {
    match block.get("type").and_then(Value::as_str)? {
        "content" => {
            let inner = block.get("content")?;
            if let Some(text) = inner.get("text").and_then(Value::as_str) {
                Some(text.to_string())
            } else if let Some(text) = inner.as_str() {
                Some(text.to_string())
            } else {
                Some(inner.to_string())
            }
        }
        "diff" => {
            let path = block
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let new_text = block
                .get("newText")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if path.is_empty() {
                Some(format!("diff:\n{new_text}"))
            } else {
                Some(format!("diff {path}:\n{new_text}"))
            }
        }
        "terminal" => {
            let terminal_id = block
                .get("terminalId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some(format!("terminal {terminal_id}"))
        }
        _ => None,
    }
}

fn format_jsonrpc_error(err: &Value) -> String {
    let code = err
        .get("code")
        .and_then(Value::as_i64)
        .map(|c| format!("{c}: "))
        .unwrap_or_default();
    let message = err
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown error");
    let data = err
        .get("data")
        .filter(|d| !d.is_null())
        .map(|d| format!(" ({d})"))
        .unwrap_or_default();
    format!("{code}{message}{data}")
}

fn tail_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    text.chars().skip(count - max_chars).collect()
}

struct AcpServerCapabilities {
    supports_resume: bool,
    supports_load: bool,
}

impl AcpServerCapabilities {
    fn from_initialize(result: &Value) -> Self {
        let caps = result.get("agentCapabilities");
        let supports_resume = caps
            .and_then(|c| c.pointer("/sessionCapabilities/resume"))
            .is_some();
        let supports_load = caps
            .and_then(|c| c.get("loadSession"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Self {
            supports_resume,
            supports_load,
        }
    }
}

fn choose_session_method(request: &HarnessRequest, caps: &AcpServerCapabilities) -> &'static str {
    let has_resume = request
        .resume_session_id
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let has_session = request
        .session_id
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);

    if has_resume {
        if caps.supports_resume {
            return "session/resume";
        }
        if caps.supports_load {
            return "session/load";
        }
        return "session/new";
    }
    if has_session && caps.supports_resume {
        return "session/resume";
    }
    "session/new"
}

fn parse_session_models(result: &Value) -> (Option<String>, Vec<String>) {
    let current = result
        .pointer("/models/currentModelId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let available = result
        .pointer("/models/availableModels")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|m| m.get("modelId").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    (current, available)
}

fn parse_available_modes(result: &Value) -> Vec<String> {
    result
        .pointer("/modes/availableModes")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_usage(usage: Option<&Value>) -> HarnessUsage {
    let Some(usage) = usage else {
        return HarnessUsage::default();
    };
    let get = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    HarnessUsage {
        input_tokens: get("inputTokens"),
        output_tokens: get("outputTokens"),
        cache_read_input_tokens: get("cachedReadTokens"),
        cache_creation_input_tokens: get("cachedWriteTokens"),
    }
}

fn parse_json_output(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if let Some(rest) = trimmed.strip_prefix("```") {
        let rest = rest
            .strip_prefix("json")
            .or_else(|| rest.strip_prefix("JSON"))
            .unwrap_or(rest);
        let rest = rest.trim_start_matches(['\r', '\n']);
        rest.strip_suffix("```").unwrap_or(rest).trim()
    } else {
        trimmed
    };
    serde_json::from_str(candidate).ok()
}

fn effective_permission_mode(profile: &HarnessProfile) -> String {
    if let Some(mode) = profile
        .permission_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return mode.to_string();
    }
    let no_tools = profile
        .tool_policy
        .builtin
        .as_ref()
        .map(|v| v.is_empty())
        .unwrap_or(false);
    if no_tools {
        "dontAsk".to_string()
    } else {
        "bypassPermissions".to_string()
    }
}

fn compose_prompt(request: &HarnessRequest) -> String {
    let prompt = request.prompt.trim();
    // Resume 时 ACP 会重放/加载历史，角色前缀已经在历史里，避免重复注入。
    if request
        .resume_session_id
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
    {
        return prompt.to_string();
    }

    let mut parts = Vec::new();
    if let Some(system) = request
        .profile
        .system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(system.to_string());
    }
    if let Some(append) = request
        .profile
        .append_system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !prompt.is_empty() && !append.contains(prompt) {
            parts.push(append.to_string());
            parts.push(prompt.to_string());
        } else {
            parts.push(append.to_string());
        }
    } else if !prompt.is_empty() {
        parts.push(prompt.to_string());
    }
    parts.join("\n\n")
}

fn load_mcp_servers(path: &Path) -> Result<Vec<Value>, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("read mcp_config {}: {e}", path.display()))?;
    let value: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("parse mcp_config {}: {e}", path.display()))?;
    convert_mcp_config(&value)
}

fn convert_mcp_config(value: &Value) -> Result<Vec<Value>, String> {
    let servers = value.get("mcpServers").unwrap_or(value);

    if let Some(map) = servers.as_object() {
        let mut out = Vec::new();
        for (name, cfg) in map {
            out.push(convert_mcp_server(name, cfg)?);
        }
        Ok(out)
    } else if let Some(arr) = servers.as_array() {
        let mut out = Vec::new();
        for item in arr {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "mcp server entry missing name".to_string())?;
            out.push(convert_mcp_server(name, item)?);
        }
        Ok(out)
    } else {
        Err("mcp_config must contain an object map or array of servers".to_string())
    }
}

fn convert_mcp_server(name: &str, cfg: &Value) -> Result<Value, String> {
    let server_type = cfg
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or(if cfg.get("url").is_some() {
            "http"
        } else {
            "stdio"
        });

    if server_type == "http" || server_type == "sse" || cfg.get("url").is_some() {
        let acp_type = if server_type == "sse" { "sse" } else { "http" };
        let url = cfg
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("mcp server `{name}` is missing url"))?;
        let headers = normalize_kv_array(cfg.get("headers"))?;
        Ok(json!({
            "name": name,
            "type": acp_type,
            "url": url,
            "headers": headers,
        }))
    } else {
        let command = cfg
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("mcp server `{name}` is missing command"))?;
        let args = cfg
            .get("args")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let env = normalize_kv_array(cfg.get("env"))?;
        Ok(json!({
            "name": name,
            "command": command,
            "args": args,
            "env": env,
        }))
    }
}

fn normalize_kv_array(value: Option<&Value>) -> Result<Vec<Value>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    if let Some(map) = value.as_object() {
        return Ok(map
            .iter()
            .map(|(name, value)| {
                let text = match value {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                json!({"name": name, "value": text})
            })
            .collect());
    }
    if let Some(arr) = value.as_array() {
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| "key/value array item missing name".to_string())?;
            let val = item
                .get("value")
                .and_then(Value::as_str)
                .ok_or_else(|| "key/value array item missing value".to_string())?;
            out.push(json!({"name": name, "value": val}));
        }
        return Ok(out);
    }
    Err("expected object or array for env/headers".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{
        CustomTool, CustomToolHandler, CustomToolResult, HarnessProfile, HarnessRequest,
    };
    use std::sync::{Arc, Mutex};

    fn base_request(profile: HarnessProfile, prompt: &str) -> HarnessRequest {
        HarnessRequest::new(
            PathBuf::from("/tmp/repo"),
            "mock-model",
            prompt,
            profile,
        )
    }

    #[test]
    fn compose_prompt_dedupes_task_and_handles_resume() {
        let mut profile = HarnessProfile::coding_agent();
        profile.append_system_prompt = Some("SYSTEM TASK: do the thing".to_string());
        let req = base_request(profile.clone(), "do the thing");
        assert_eq!(compose_prompt(&req), "SYSTEM TASK: do the thing");

        let req = base_request(profile.clone(), "repair the output");
        assert_eq!(
            compose_prompt(&req),
            "SYSTEM TASK: do the thing\n\nrepair the output"
        );

        let mut req = base_request(profile, "repair the output");
        req.resume_session_id = Some("sess-1".to_string());
        assert_eq!(compose_prompt(&req), "repair the output");

        let mut evaluator_profile = HarnessProfile::evaluator();
        evaluator_profile.system_prompt = Some("Review this diff".to_string());
        let req = base_request(evaluator_profile, "Output JSON only");
        assert_eq!(compose_prompt(&req), "Review this diff\n\nOutput JSON only");
    }

    #[test]
    fn effective_permission_mode_marks_no_tool_profiles_as_dont_ask() {
        assert_eq!(
            effective_permission_mode(&HarnessProfile::coding_agent()),
            "bypassPermissions"
        );
        assert_eq!(
            effective_permission_mode(&HarnessProfile::evaluator()),
            "dontAsk"
        );

        let mut profile = HarnessProfile::coding_agent();
        profile.permission_mode = Some("acceptEdits".to_string());
        assert_eq!(effective_permission_mode(&profile), "acceptEdits");
    }

    #[test]
    fn convert_mcp_config_handles_stdio_and_http_servers() {
        let cfg = json!({
            "mcpServers": {
                "local": {
                    "command": "agent_swarm-mcp",
                    "args": ["--stdio"],
                    "env": {"TOKEN": "abc"}
                },
                "remote": {
                    "type": "sse",
                    "url": "http://127.0.0.1:9999/sse",
                    "headers": {"Authorization": "Bearer x"}
                }
            }
        });
        let servers = convert_mcp_config(&cfg).expect("converted");
        assert_eq!(servers.len(), 2);
        let local = servers
            .iter()
            .find(|s| s["name"] == "local")
            .expect("local server");
        assert_eq!(local["command"], "agent_swarm-mcp");
        assert_eq!(local["args"], json!(["--stdio"]));
        assert_eq!(local["env"], json!([{"name": "TOKEN", "value": "abc"}]));

        let remote = servers
            .iter()
            .find(|s| s["name"] == "remote")
            .expect("remote server");
        assert_eq!(remote["type"], "sse");
        assert_eq!(remote["url"], "http://127.0.0.1:9999/sse");
        assert_eq!(
            remote["headers"],
            json!([{"name": "Authorization", "value": "Bearer x"}])
        );

        let arr = json!([
            {"name": "inline", "command": "cmd", "args": [], "env": [{"name": "K", "value": "V"}]}
        ]);
        let servers = convert_mcp_config(&arr).expect("array converted");
        assert_eq!(servers[0]["name"], "inline");
        assert_eq!(servers[0]["env"], json!([{"name": "K", "value": "V"}]));

        assert!(convert_mcp_config(&json!({"mcpServers": {"bad": {"args": []}}})).is_err());
    }

    #[test]
    fn session_method_prefers_resume_when_supported() {
        let caps = AcpServerCapabilities {
            supports_resume: true,
            supports_load: true,
        };
        let mut req = base_request(HarnessProfile::coding_agent(), "hi");
        req.session_id = Some("11111111-1111-4111-8111-111111111111".to_string());
        assert_eq!(choose_session_method(&req, &caps), "session/resume");

        req.session_id = None;
        req.resume_session_id = Some("11111111-1111-4111-8111-111111111111".to_string());
        assert_eq!(choose_session_method(&req, &caps), "session/resume");

        let load_only = AcpServerCapabilities {
            supports_resume: false,
            supports_load: true,
        };
        assert_eq!(choose_session_method(&req, &load_only), "session/load");

        let neither = AcpServerCapabilities {
            supports_resume: false,
            supports_load: false,
        };
        assert_eq!(choose_session_method(&req, &neither), "session/new");

        req.resume_session_id = None;
        req.session_id = Some("id".to_string());
        assert_eq!(choose_session_method(&req, &neither), "session/new");
    }

    #[test]
    fn parse_usage_and_json_output_helpers() {
        let usage = parse_usage(Some(&json!({
            "inputTokens": 11,
            "outputTokens": 7,
            "cachedReadTokens": 3,
            "cachedWriteTokens": 2,
            "totalTokens": 23
        })));
        assert_eq!(usage.input_tokens, 11);
        assert_eq!(usage.output_tokens, 7);
        assert_eq!(usage.cache_read_input_tokens, 3);
        assert_eq!(usage.cache_creation_input_tokens, 2);

        assert_eq!(parse_json_output("{\"a\":1}"), Some(json!({"a": 1})));
        assert_eq!(
            parse_json_output("```json\n{\"a\":2}\n```"),
            Some(json!({"a": 2}))
        );
        assert_eq!(parse_json_output("not json"), None);
        assert_eq!(parse_json_output(""), None);
    }

    #[test]
    fn handle_session_updates_emits_normalized_events() {
        let mut state = PromptState::new("sess-1".to_string());
        let events: Arc<Mutex<Vec<HarnessEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = {
            let events = events.clone();
            move |ev: HarnessEvent| events.lock().unwrap().push(ev)
        };

        let updates = [
            json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "hmm"}}),
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": ""}}),
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi "}}),
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "there"}}),
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "t1",
                "title": "Read File",
                "kind": "read",
                "status": "pending",
                "rawInput": {},
                "_meta": {"codeAgentCLI": {"toolName": "Read"}}
            }),
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "t1",
                "rawInput": {"file_path": "a.txt"},
                "_meta": {"codeAgentCLI": {"toolName": "Read"}}
            }),
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "t1",
                "status": "completed",
                "content": [{"type": "content", "content": {"type": "text", "text": "file body"}}],
                "_meta": {"codeAgentCLI": {"toolName": "Read"}}
            }),
            json!({"sessionUpdate": "plan", "entries": [{"content": "step", "priority": "medium", "status": "pending"}]}),
            json!({"sessionUpdate": "usage_update", "used": 10, "size": 1000, "cost": {"amount": 0.42, "currency": "USD"}}),
            json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "ignored"}}),
        ];
        for update in &updates {
            handle_session_update(update, &mut state, &sink);
        }
        // Simulate an open tool call whose terminal update was dropped by the
        // ACP bridge; flush synthesizes a balanced ToolResult.
        handle_session_update(
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "t-open",
                "title": "Read File",
                "kind": "read",
                "status": "pending",
                "rawInput": {},
                "content": [{"type": "content", "content": {"type": "text", "text": "late output"}}],
                "_meta": {"codeAgentCLI": {"toolName": "Read"}}
            }),
            &mut state,
            &sink,
        );
        flush_pending_tool_results(&mut state, None, &sink);

        assert_eq!(state.assistant_text, "hi there");
        assert_eq!(state.total_cost_usd, 0.42);

        let events = events.lock().unwrap();
        assert!(events
            .iter()
            .any(|e| matches!(e, HarnessEvent::ReasoningDelta { text } if text == "hmm")));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, HarnessEvent::TextDelta { .. }))
                .count(),
            2
        );
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolUseStarted { id, name } if id == "t1" && name == "Read"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolUse { id, name, input }
                if id == "t1" && name == "Read" && input["file_path"] == "a.txt"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolResult { tool_use_id, content, is_error, .. }
                if tool_use_id == "t1" && content == "file body" && !is_error
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolProgress { data } if data["type"] == "plan"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolResult { tool_use_id, tool_name, content, is_error }
                if tool_use_id == "t-open"
                    && tool_name.as_deref() == Some("Read")
                    && content == "late output"
                    && !is_error
        )));
    }

    #[test]
    fn build_permission_response_selects_policy_option() {
        let request = json!({
            "id": 0,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s",
                "toolCall": {
                    "toolCallId": "t1",
                    "title": "Write /tmp/a.txt",
                    "kind": "edit"
                },
                "options": [
                    {"kind": "allow_once", "name": "Allow", "optionId": "allow"},
                    {"kind": "allow_always", "name": "Allow All", "optionId": "allow_always"},
                    {"kind": "reject_once", "name": "Reject", "optionId": "reject"}
                ]
            }
        });

        let (result, denial) =
            build_permission_response(&request, AcpPermissionPolicy::AutoAllow);
        assert_eq!(
            result,
            json!({"outcome": {"outcome": "selected", "optionId": "allow"}})
        );
        assert!(denial.is_none());

        let (result, denial) = build_permission_response(&request, AcpPermissionPolicy::AutoDeny);
        assert_eq!(
            result,
            json!({"outcome": {"outcome": "selected", "optionId": "reject"}})
        );
        assert_eq!(denial, Some(("Write".to_string(), "t1".to_string())));

        let no_options = json!({
            "method": "session/request_permission",
            "params": {"sessionId": "s", "toolCall": {"toolCallId": "t2", "kind": "bash"}, "options": []}
        });
        let (result, denial) =
            build_permission_response(&no_options, AcpPermissionPolicy::AutoAllow);
        assert_eq!(result, json!({"outcome": {"outcome": "cancelled"}}));
        assert_eq!(denial, Some(("bash".to_string(), "t2".to_string())));
    }

    #[cfg(unix)]
    fn write_fake_agent(label: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "agent_swarm-acp-test-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake_acp_agent.py");
        std::fs::write(&script, FAKE_ACP_AGENT).unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
        script
    }

    #[cfg(unix)]
    const FAKE_ACP_AGENT: &str = r###"#!/usr/bin/env python3
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def read_msg():
    while True:
        line = sys.stdin.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            continue
        try:
            return json.loads(line)
        except Exception:
            continue

def wait_for_id(expected):
    while True:
        msg = read_msg()
        if msg is None:
            return None
        if msg.get("id") == expected and "method" not in msg:
            return msg

while True:
    msg = read_msg()
    if msg is None:
        break
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {
            "protocolVersion": 1,
            "agentInfo": {"name": "fake-acp", "version": "0.1.0"},
            "agentCapabilities": {
                "loadSession": True,
                "sessionCapabilities": {"resume": {}},
            },
        }})
    elif method in ("session/new", "session/resume", "session/load"):
        params = msg.get("params") or {}
        sid = params.get("sessionId") or "fake-session"
        send({"jsonrpc": "2.0", "id": mid, "result": {
            "sessionId": sid,
            "models": {
                "currentModelId": "mock-model",
                "availableModels": [{"modelId": "mock-model", "name": "mock-model"}],
            },
            "modes": {
                "currentModeId": "bypassPermissions",
                "availableModes": [
                    {"id": "bypassPermissions"},
                    {"id": "default"},
                    {"id": "dontAsk"},
                ],
            },
            "configOptions": [],
        }})
    elif method in ("session/set_model", "session/set_mode"):
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif method == "session/prompt":
        params = msg.get("params") or {}
        sid = params.get("sessionId")
        text = "".join(
            block.get("text", "")
            for block in params.get("prompt", [])
            if block.get("type") == "text"
        )
        if "SLOW" in text:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "waiting"},
                },
            }})
            while True:
                m2 = read_msg()
                if m2 is None:
                    sys.exit(0)
                if m2.get("method") == "session/cancel":
                    send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "cancelled"}})
                    break
            continue

        send({"jsonrpc": "2.0", "id": 900, "method": "session/request_permission", "params": {
            "sessionId": sid,
            "toolCall": {
                "toolCallId": "t1",
                "title": "Write file",
                "kind": "edit",
                "rawInput": {"file_path": "a.txt"},
            },
            "options": [
                {"kind": "allow_once", "name": "Allow", "optionId": "allow"},
                {"kind": "allow_always", "name": "Allow All", "optionId": "allow_always"},
                {"kind": "reject_once", "name": "Reject", "optionId": "reject"},
            ],
        }})
        resp = wait_for_id(900)
        selected = "none"
        if resp:
            outcome = (resp.get("result") or {}).get("outcome") or {}
            selected = outcome.get("optionId") or outcome.get("outcome") or "none"

        def update(u):
            send({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": sid, "update": u,
            }})

        update({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "thinking"}})
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": ""}})
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Hello "}})
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "world"}})
        update({
            "sessionUpdate": "tool_call",
            "toolCallId": "t1",
            "title": "Read File",
            "kind": "read",
            "status": "pending",
            "rawInput": {},
            "content": [],
            "_meta": {"codeAgentCLI": {"toolName": "Read"}},
        })
        update({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "t1",
            "title": "Read a.txt",
            "kind": "read",
            "rawInput": {"file_path": "a.txt"},
            "content": [],
            "_meta": {"codeAgentCLI": {"toolName": "Read"}},
        })
        update({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "t1",
            "status": "completed",
            "rawOutput": "allowed=" + selected,
            "content": [],
            "_meta": {"codeAgentCLI": {"toolName": "Read"}},
        })
        update({"sessionUpdate": "plan", "entries": [
            {"content": "step", "priority": "medium", "status": "pending"}
        ]})
        update({"sessionUpdate": "usage_update", "used": 10, "size": 1000, "cost": {"amount": 0.42, "currency": "USD"}})
        send({"jsonrpc": "2.0", "id": mid, "result": {
            "stopReason": "end_turn",
            "usage": {
                "inputTokens": 12,
                "outputTokens": 3,
                "cachedReadTokens": 1,
                "cachedWriteTokens": 2,
                "totalTokens": 15,
            },
        }})
"###;

    #[cfg(unix)]
    #[derive(Debug)]
    struct TestPermissionHandler {
        decision: HarnessPermissionDecision,
        seen: Mutex<Vec<HarnessPermissionRequest>>,
    }

    #[cfg(unix)]
    #[async_trait]
    impl HarnessPermissionHandler for TestPermissionHandler {
        async fn decide(
            &self,
            request: HarnessPermissionRequest,
            _cancel: &CancellationToken,
        ) -> HarnessPermissionDecision {
            self.seen.lock().unwrap().push(request);
            self.decision
        }
    }

    #[cfg(unix)]
    async fn run_fake_agent_with_handler(
        label: &str,
        policy: AcpPermissionPolicy,
        prompt: &str,
        session_id: Option<&str>,
        permission_handler: Option<Arc<dyn HarnessPermissionHandler>>,
    ) -> (
        Result<HarnessOutcome, HarnessError>,
        Vec<HarnessEvent>,
        PathBuf,
    ) {
        let script = write_fake_agent(label);
        let cwd = script.parent().unwrap().join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let backend = AcpCodeAgentBackend::with_config(
            AcpConfig::default()
                .with_binary(script)
                .with_permission_policy(policy),
        );
        let mut profile = HarnessProfile::coding_agent();
        profile.append_system_prompt = Some("ROLE PROMPT".to_string());
        let mut req = HarnessRequest::new(cwd.clone(), "mock-model", prompt, profile);
        req.timeout = Some(Duration::from_secs(10));
        req.session_id = session_id.map(str::to_string);
        req.permission_handler = permission_handler;

        let events: Arc<Mutex<Vec<HarnessEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = {
            let events = events.clone();
            move |ev: HarnessEvent| events.lock().unwrap().push(ev)
        };
        let result = backend
            .run(req, CancellationToken::new(), &sink)
            .await;
        let events = events.lock().unwrap().clone();
        (result, events, cwd)
    }

    #[cfg(unix)]
    async fn run_fake_agent(
        label: &str,
        policy: AcpPermissionPolicy,
        prompt: &str,
        session_id: Option<&str>,
    ) -> (
        Result<HarnessOutcome, HarnessError>,
        Vec<HarnessEvent>,
        PathBuf,
    ) {
        run_fake_agent_with_handler(label, policy, prompt, session_id, None).await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fake_acp_agent_roundtrip_auto_allows_permission() {
        let (result, events, cwd) = run_fake_agent(
            "roundtrip-allow",
            AcpPermissionPolicy::AutoAllow,
            "Please do the task",
            Some("fake-session-123"),
        )
        .await;
        let outcome = result.expect("ACP roundtrip succeeds");
        assert!(!outcome.is_error, "errors: {:?}", outcome.errors);
        assert_eq!(outcome.session_id, "fake-session-123");
        assert_eq!(outcome.final_text, "Hello world");
        assert_eq!(outcome.stop_reason.as_deref(), Some("end_turn"));
        assert_eq!(outcome.usage.input_tokens, 12);
        assert_eq!(outcome.usage.output_tokens, 3);
        assert_eq!(outcome.usage.cache_read_input_tokens, 1);
        assert_eq!(outcome.usage.cache_creation_input_tokens, 2);
        assert!((outcome.total_cost_usd - 0.42).abs() < 1e-9);
        assert!(outcome.permission_denials.is_empty());

        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::SessionStarted { session_id, .. } if session_id == "fake-session-123"
        )));
        assert!(events.iter().any(|e| matches!(e, HarnessEvent::TurnStarted)));
        assert!(events
            .iter()
            .any(|e| matches!(e, HarnessEvent::ReasoningDelta { text } if text == "thinking")));
        assert!(events
            .iter()
            .any(|e| matches!(e, HarnessEvent::TextDelta { text } if text == "Hello ")));
        assert!(events
            .iter()
            .any(|e| matches!(e, HarnessEvent::AssistantText { text } if text == "Hello world")));
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolUseStarted { id, name } if id == "t1" && name == "Read"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolUse { id, name, input }
                if id == "t1" && name == "Read" && input["file_path"] == "a.txt"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolResult { tool_use_id, content, is_error, .. }
                if tool_use_id == "t1" && content == "allowed=allow" && !is_error
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolProgress { data } if data["type"] == "plan"
        )));
        let _ = std::fs::remove_dir_all(cwd.parent().unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fake_acp_agent_roundtrip_auto_denies_permission() {
        let (result, events, cwd) = run_fake_agent(
            "roundtrip-deny",
            AcpPermissionPolicy::AutoDeny,
            "Please do the task",
            None,
        )
        .await;
        let outcome = result.expect("ACP roundtrip succeeds");
        assert_eq!(outcome.permission_denials.len(), 1);
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::PermissionDenied { tool_name, tool_use_id }
                if tool_name == "Write" && tool_use_id == "t1"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolResult { content, .. } if content == "allowed=reject"
        )));
        let _ = std::fs::remove_dir_all(cwd.parent().unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fake_acp_agent_uses_interactive_permission_handler_allow() {
        let handler = Arc::new(TestPermissionHandler {
            decision: HarnessPermissionDecision::AllowOnce,
            seen: Mutex::new(Vec::new()),
        });
        let (result, events, cwd) = run_fake_agent_with_handler(
            "handler-allow",
            AcpPermissionPolicy::AutoDeny,
            "Please do the task",
            Some("fake-session-handler"),
            Some(handler.clone()),
        )
        .await;

        let outcome = result.expect("ACP roundtrip succeeds");
        assert!(!outcome.is_error);
        assert!(outcome.permission_denials.is_empty());
        let seen = handler.seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "handler must receive permission request");
        assert_eq!(seen[0].session_id.as_deref(), Some("fake-session-handler"));
        assert_eq!(seen[0].tool_call_id, "t1");
        assert_eq!(seen[0].tool_name, "Write");
        assert_eq!(seen[0].title, "Write file");
        assert_eq!(seen[0].kind.as_deref(), Some("edit"));
        assert_eq!(seen[0].input["file_path"], "a.txt");
        assert_eq!(seen[0].options.len(), 3);
        drop(seen);
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolResult { content, .. } if content == "allowed=allow"
        )));
        let _ = std::fs::remove_dir_all(cwd.parent().unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fake_acp_agent_uses_interactive_permission_handler_reject() {
        let handler = Arc::new(TestPermissionHandler {
            decision: HarnessPermissionDecision::RejectOnce,
            seen: Mutex::new(Vec::new()),
        });
        let (result, events, cwd) = run_fake_agent_with_handler(
            "handler-reject",
            AcpPermissionPolicy::AutoAllow,
            "Please do the task",
            Some("fake-session-handler-deny"),
            Some(handler.clone()),
        )
        .await;

        let outcome = result.expect("ACP roundtrip finishes");
        assert_eq!(outcome.permission_denials.len(), 1);
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::PermissionDenied { tool_name, tool_use_id }
                if tool_name == "Write" && tool_use_id == "t1"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolResult { content, .. } if content == "allowed=reject"
        )));
        assert_eq!(handler.seen.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(cwd.parent().unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fake_acp_agent_cancels_via_notification() {
        let script = write_fake_agent("cancel");
        let cwd = script.parent().unwrap().join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let backend = AcpCodeAgentBackend::with_config(
            AcpConfig::default().with_binary(script),
        );
        let req = HarnessRequest::new(
            cwd.clone(),
            "mock-model",
            "SLOW please wait",
            HarnessProfile::coding_agent(),
        );

        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        let started = Instant::now();
        let cancel_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            cancel_clone.cancel();
        });
        let res = backend.run(req, cancel, &|_| {}).await;
        let _ = cancel_task.await;

        assert!(
            matches!(res, Err(HarnessError::Cancelled)),
            "expected Cancelled, got {res:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "cancellation took {:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(cwd.parent().unwrap());
    }

    fn live_enabled() -> bool {
        std::env::var("AGENT_SWARM_CODEAGENT_LIVE").ok().as_deref() == Some("1")
    }

    fn live_cwd(label: &str) -> PathBuf {
        let cwd = std::env::temp_dir().join(format!(
            "agent_swarm-acp-live-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&cwd);
        std::fs::create_dir_all(&cwd).unwrap();
        cwd
    }

    fn live_request(
        model: &str,
        prompt: &str,
        cwd: &Path,
        profile: HarnessProfile,
    ) -> HarnessRequest {
        let mock_url =
            std::env::var("AGENT_SWARM_MOCK_LLM_URL").expect("AGENT_SWARM_MOCK_LLM_URL must be set");
        let home = cwd.join(".home");
        std::fs::create_dir_all(&home).unwrap();

        let mut env = std::collections::BTreeMap::new();
        env.insert("HOME".to_string(), home.to_string_lossy().to_string());
        env.insert("ENTERPRISE_API_BASE_URL".to_string(), mock_url);
        env.insert("ENTERPRISE_API_KEY".to_string(), "test-key".to_string());
        env.insert("ENTERPRISE_MAIN_MODEL".to_string(), model.to_string());
        env.insert("ENTERPRISE_SMALL_MODEL".to_string(), model.to_string());
        env.insert("ENTERPRISE_DEEP_MODEL".to_string(), model.to_string());

        let mut req = HarnessRequest::new(cwd.to_path_buf(), model, prompt, profile);
        req.timeout = Some(Duration::from_secs(30));
        req.env = env;
        req
    }

    #[tokio::test]
    #[ignore = "requires live codeagentcli binary + mock OpenAI-compatible server (AGENT_SWARM_CODEAGENT_LIVE=1)"]
    async fn live_acp_roundtrip_and_resume() {
        if !live_enabled() {
            return;
        }
        let backend = AcpCodeAgentBackend::with_config(AcpConfig::default());
        let cwd = live_cwd("roundtrip");
        let mut profile = HarnessProfile::coding_agent();
        profile.append_system_prompt = Some("LIVE ACP TEST ROLE".to_string());
        let mut req = live_request("mock-model", "Say hello", &cwd, profile.clone());
        let session_id = "11111111-1111-4111-8111-111111111111".to_string();
        req.session_id = Some(session_id.clone());

        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = {
            let events = events.clone();
            move |ev: HarnessEvent| events.lock().unwrap().push(ev)
        };
        let outcome = backend
            .run(req, CancellationToken::new(), &sink)
            .await
            .expect("live ACP roundtrip succeeds");

        assert!(!outcome.is_error, "outcome errors: {:?}", outcome.errors);
        assert_eq!(outcome.session_id, session_id);
        assert_eq!(outcome.final_text, "Hello from mock server.");
        assert_eq!(outcome.stop_reason.as_deref(), Some("end_turn"));
        assert!(outcome.usage.input_tokens > 0);
        assert!(outcome.usage.output_tokens > 0);

        {
            let events = events.lock().unwrap();
            assert!(events.iter().any(|e| matches!(
                e,
                HarnessEvent::SessionStarted { session_id: sid, model, .. }
                    if sid == &session_id && model == "mock-model"
            )));
            assert!(events.iter().any(|e| matches!(e, HarnessEvent::TurnStarted)));
            assert!(events.iter().any(|e| matches!(
                e,
                HarnessEvent::TextDelta { text } if text == "Hello from mock server."
            )));
            assert!(events.iter().any(|e| matches!(
                e,
                HarnessEvent::AssistantText { text } if text == "Hello from mock server."
            )));
        }

        // Guardrail retry path: resume the same session in a fresh ACP process.
        let mut resume_req =
            live_request("mock-model", "Say hello again", &cwd, profile);
        resume_req.resume_session_id = Some(outcome.session_id.clone());
        let resume_events = Arc::new(Mutex::new(Vec::new()));
        let resume_sink = {
            let resume_events = resume_events.clone();
            move |ev: HarnessEvent| resume_events.lock().unwrap().push(ev)
        };
        let resumed = backend
            .run(resume_req, CancellationToken::new(), &resume_sink)
            .await
            .expect("live ACP resume succeeds");
        assert_eq!(resumed.session_id, outcome.session_id);
        assert!(!resumed.is_error, "resume errors: {:?}", resumed.errors);
        assert_eq!(resumed.final_text, "Hello from mock server.");
        let resume_events = resume_events.lock().unwrap();
        let text_deltas: Vec<_> = resume_events
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::TextDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            text_deltas,
            vec!["Hello from mock server."],
            "history replay updates must not leak into fresh events"
        );
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    #[ignore = "requires live codeagentcli binary + mock OpenAI-compatible server (AGENT_SWARM_CODEAGENT_LIVE=1)"]
    async fn live_acp_new_session_runs_tool_and_creates_file() {
        if !live_enabled() {
            return;
        }
        let backend = AcpCodeAgentBackend::with_config(AcpConfig::default());
        let cwd = live_cwd("tool");
        let req = live_request(
            "mock-model",
            "USE_WRITE please write the file",
            &cwd,
            HarnessProfile::coding_agent(),
        );

        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = {
            let events = events.clone();
            move |ev: HarnessEvent| events.lock().unwrap().push(ev)
        };
        let outcome = backend
            .run(req, CancellationToken::new(), &sink)
            .await
            .expect("live ACP tool roundtrip succeeds");

        assert!(!outcome.session_id.is_empty());
        assert!(!outcome.is_error, "outcome errors: {:?}", outcome.errors);
        assert_eq!(outcome.final_text, "Tool workflow complete.");
        let written = cwd.join("written.txt");
        assert_eq!(
            std::fs::read_to_string(&written).expect("written.txt exists"),
            "written by mock\n"
        );

        let events = events.lock().unwrap();
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolUse { name, input, .. }
                if name == "Write" && input["file_path"] == "written.txt"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            HarnessEvent::ToolResult { tool_name, is_error, .. }
                if tool_name.as_deref() == Some("Write") && !is_error
        )));
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    #[ignore = "requires live codeagentcli binary + mock OpenAI-compatible server (AGENT_SWARM_CODEAGENT_LIVE=1)"]
    async fn live_acp_evaluator_profile_uses_dont_ask_mode() {
        if !live_enabled() {
            return;
        }
        let backend = AcpCodeAgentBackend::with_config(AcpConfig::default());
        let cwd = live_cwd("evaluator");
        let mut profile = HarnessProfile::evaluator();
        profile.system_prompt = Some("Review the diff and output JSON.".to_string());
        let mut req = live_request("mock-model", "EVAL_JSON", &cwd, profile);
        req.json_schema = Some(json!({
            "type": "object",
            "properties": {"overall_score": {"type": "number"}},
            "required": ["overall_score"],
        }));

        let outcome = backend
            .run(req, CancellationToken::new(), &|_| {})
            .await
            .expect("live ACP evaluator roundtrip succeeds");

        assert!(!outcome.is_error, "outcome errors: {:?}", outcome.errors);
        assert_eq!(outcome.stop_reason.as_deref(), Some("end_turn"));
        let value = outcome
            .structured_output
            .clone()
            .expect("structured_output parsed from JSON response");
        assert_eq!(value["overall_score"], 9.0);
        assert_eq!(value["summary"], "mock review");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    #[ignore = "requires live codeagentcli binary + mock OpenAI-compatible server (AGENT_SWARM_CODEAGENT_LIVE=1)"]
    async fn live_acp_cancels_on_token() {
        if !live_enabled() {
            return;
        }
        let backend = AcpCodeAgentBackend::with_config(AcpConfig::default());
        let cwd = live_cwd("cancel");
        let req = live_request(
            "slow-model",
            "Say hello slowly",
            &cwd,
            HarnessProfile::coding_agent(),
        );

        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        let started = Instant::now();
        let cancel_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            cancel_clone.cancel();
        });
        let res = backend.run(req, cancel, &|_| {}).await;
        let _ = cancel_task.await;

        assert!(
            matches!(res, Err(HarnessError::Cancelled)),
            "expected Cancelled, got {res:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "cancellation took {:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[derive(Debug, Default)]
    struct LiveMcpHandler {
        calls: Mutex<Vec<(String, Value)>>,
    }

    #[async_trait::async_trait]
    impl CustomToolHandler for LiveMcpHandler {
        fn tools(&self) -> Vec<CustomTool> {
            vec![CustomTool::new(
                "propose_task",
                "Record a proposed task",
                json!({
                    "type": "object",
                    "properties": {
                        "id": {"type": "string"},
                        "title": {"type": "string"}
                    },
                    "required": ["id"]
                }),
            )
            .with_read_only_hint(true)]
        }

        async fn call_tool(&self, name: &str, input: Value) -> CustomToolResult {
            self.calls
                .lock()
                .unwrap()
                .push((name.to_string(), input.clone()));
            let id = input["id"].as_str().unwrap_or("?");
            CustomToolResult::ok(format!("recorded task {id}"))
        }
    }

    #[tokio::test]
    #[ignore = "requires live codeagentcli binary + mock OpenAI-compatible server (AGENT_SWARM_CODEAGENT_LIVE=1)"]
    async fn live_acp_custom_mcp_tool_bridge_runs_in_plan_mode() {
        if !live_enabled() {
            return;
        }
        let backend = AcpCodeAgentBackend::with_config(AcpConfig::default());
        let cwd = live_cwd("mcp");
        let mut profile = HarnessProfile::planner();
        profile.permission_mode = Some("plan".to_string());
        profile.tool_policy.builtin = None;
        profile.append_system_prompt =
            Some("Planner tools are exposed as agent_swarm_propose_task via MCP.".to_string());
        let handler = Arc::new(LiveMcpHandler::default());
        let allowlist = Arc::new(crate::harness::ToolAllowListPermissionHandler::new(vec![
            "mcp__agent_swarm__propose_task".to_string(),
        ]));
        let req = live_request("mock-model", "USE_MCP propose a task", &cwd, profile)
            .with_custom_tools(handler.clone())
            .with_permission_handler(allowlist);

        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = {
            let events = events.clone();
            move |ev: HarnessEvent| events.lock().unwrap().push(ev)
        };
        let outcome = backend
            .run(req, CancellationToken::new(), &sink)
            .await
            .expect("live ACP MCP bridge roundtrip succeeds");

        assert!(!outcome.is_error, "outcome errors: {:?}", outcome.errors);
        assert_eq!(outcome.final_text, "Tool workflow complete.");
        let calls = handler.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "expected one MCP tool call");
        assert_eq!(calls[0].0, "propose_task");
        assert_eq!(calls[0].1["id"], "T1");
        drop(calls);

        let events = events.lock().unwrap();
        assert!(
            events.iter().any(|e| matches!(
                e,
                HarnessEvent::ToolUse { name, input, .. }
                    if name.ends_with("propose_task") && input["id"] == "T1"
            )),
            "missing ToolUse event: {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                HarnessEvent::ToolResult { tool_name, content, is_error, .. }
                    if tool_name.as_deref().map(|n| n.ends_with("propose_task")).unwrap_or(false)
                        && content.contains("recorded task T1")
                        && !is_error
            )),
            "missing ToolResult event: {events:?}"
        );
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    #[ignore = "requires live codeagentcli binary + mock OpenAI-compatible server (AGENT_SWARM_CODEAGENT_LIVE=1)"]
    async fn live_acp_plan_mode_blocks_builtin_write() {
        if !live_enabled() {
            return;
        }
        let backend = AcpCodeAgentBackend::with_config(AcpConfig::default());
        let cwd = live_cwd("plan-block");
        let mut profile = HarnessProfile::planner();
        profile.permission_mode = Some("plan".to_string());
        profile.tool_policy.builtin = None;
        let req = live_request(
            "mock-model",
            "USE_WRITE please write the file",
            &cwd,
            profile,
        );

        let outcome = backend
            .run(req, CancellationToken::new(), &|_| {})
            .await
            .expect("live ACP plan-mode run completes");

        assert!(
            !cwd.join("written.txt").exists(),
            "plan mode must block built-in Write: {outcome:?}"
        );
        // CodeAgentCLI's ACP bridge drops the denied tool_result user message,
        // so only the filesystem check is reliable here.
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    #[ignore = "requires live codeagentcli binary + mock OpenAI-compatible server (AGENT_SWARM_CODEAGENT_LIVE=1)"]
    async fn live_acp_interactive_permission_handler_allow_once() {
        if !live_enabled() {
            return;
        }
        // Static policy says deny; the per-request handler must take precedence.
        let backend = AcpCodeAgentBackend::with_config(
            AcpConfig::default().with_permission_policy(AcpPermissionPolicy::AutoDeny),
        );
        let cwd = live_cwd("perm-handler");
        let mut profile = HarnessProfile::coding_agent();
        profile.permission_mode = Some("default".to_string());
        let handler = Arc::new(TestPermissionHandler {
            decision: HarnessPermissionDecision::AllowOnce,
            seen: Mutex::new(Vec::new()),
        });
        let req = live_request(
            "mock-model",
            "USE_WRITE please write the file",
            &cwd,
            profile,
        )
        .with_permission_handler(handler.clone());

        let outcome = backend
            .run(req, CancellationToken::new(), &|_| {})
            .await
            .expect("live ACP permission handler roundtrip succeeds");

        assert!(!outcome.is_error, "outcome errors: {:?}", outcome.errors);
        assert_eq!(outcome.final_text, "Tool workflow complete.");
        let seen = handler.seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "expected one permission request, got {seen:?}");
        assert_eq!(seen[0].tool_name, "Write");
        assert!(
            seen[0].input["file_path"]
                .as_str()
                .map(|p| p.ends_with("written.txt"))
                .unwrap_or(false),
            "unexpected Write input: {}",
            seen[0].input
        );
        assert!(
            seen[0]
                .options
                .iter()
                .any(|o| o.kind == "allow_once"),
            "permission options missing allow_once: {:?}",
            seen[0].options
        );
        drop(seen);
        assert_eq!(
            std::fs::read_to_string(cwd.join("written.txt")).expect("written.txt exists"),
            "written by mock\n"
        );
        let _ = std::fs::remove_dir_all(&cwd);
    }
}
