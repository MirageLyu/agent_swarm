//! Minimal in-process MCP server used to expose AgentSwarm custom tools to
//! CodeAgentCLI.
//!
//! ACP lets the client pass MCP servers via `session/new.mcpServers`. Rather
//! than shipping a sidecar binary, we run a tiny Streamable HTTP MCP server on
//! `127.0.0.1:<ephemeral>` for the lifetime of one harness run:
//!
//! ```text
//! initialize        -> { protocolVersion, capabilities: { tools }, serverInfo }
//! tools/list        -> [{ name, description, inputSchema, _meta }]
//! tools/call        -> handler.call_tool(name, arguments)
//! notifications/*   -> 202 Accepted
//! GET / DELETE      -> 405 Method Not Allowed (SSE stream not offered)
//! ```
//!
//! CodeAgentCLI namespaces MCP tools as `mcp__<server>__<tool>` internally and
//! exposes the model-visible alias `agent_swarm_<tool>` (server name is
//! always `"agent_swarm"` here).

use std::collections::VecDeque;
use std::fmt;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::HarnessError;

/// A tool exposed to CodeAgentCLI through the MCP bridge.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomTool {
    pub name: String,
    pub description: String,
    /// JSON Schema for the tool's arguments (`{"type":"object", ...}`).
    pub input_schema: Value,
    /// Advertised to CodeAgentCLI as `annotations.readOnlyHint`. In ACP
    /// `plan` mode this is what lets non-mutating custom workflow tools run
    /// while built-in file edits/bash stay blocked.
    #[serde(default)]
    pub read_only_hint: bool,
}

impl CustomTool {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            input_schema,
            read_only_hint: false,
        }
    }

    pub fn with_read_only_hint(mut self, value: bool) -> Self {
        self.read_only_hint = value;
        self
    }
}

/// Result returned by [`CustomToolHandler::call_tool`].
#[derive(Debug, Clone)]
pub struct CustomToolResult {
    pub content: String,
    pub is_error: bool,
}

impl CustomToolResult {
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
        }
    }

    pub fn err(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
        }
    }
}

/// Caller-provided tool implementation bridged into CodeAgentCLI via MCP.
#[async_trait]
pub trait CustomToolHandler: Send + Sync + fmt::Debug {
    fn tools(&self) -> Vec<CustomTool>;
    async fn call_tool(&self, name: &str, input: Value) -> CustomToolResult;
}

/// In-process Streamable HTTP MCP server bound to an ephemeral localhost port.
pub struct McpHttpServer {
    addr: SocketAddr,
    cancel: CancellationToken,
    task: JoinHandle<()>,
    outputs: Arc<Mutex<VecDeque<ToolOutputRecord>>>,
}

/// Result of one `tools/call`, retained so the ACP backend can recover the
/// text when CodeAgentCLI omits a completed `tool_call_update`.
#[derive(Debug, Clone)]
pub struct ToolOutputRecord {
    pub tool_name: String,
    pub content: String,
    pub is_error: bool,
}

impl fmt::Debug for McpHttpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpHttpServer")
            .field("addr", &self.addr)
            .finish()
    }
}

impl McpHttpServer {
    /// Start serving the MCP endpoint on `127.0.0.1:0`.
    pub async fn start(handler: std::sync::Arc<dyn CustomToolHandler>) -> Result<Self, HarnessError> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| HarnessError::Backend(format!("bind MCP HTTP server: {e}")))?;
        let addr = listener
            .local_addr()
            .map_err(|e| HarnessError::Backend(format!("MCP HTTP server local_addr: {e}")))?;
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        let outputs: Arc<Mutex<VecDeque<ToolOutputRecord>>> =
            Arc::new(Mutex::new(VecDeque::new()));
        let task_outputs = outputs.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = task_cancel.cancelled() => break,
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _peer)) => {
                                let handler = handler.clone();
                                let outputs = task_outputs.clone();
                                tokio::spawn(async move {
                                    if let Err(e) = handle_connection(stream, handler, outputs).await {
                                        tracing::debug!(
                                            target: "harness::mcp",
                                            error = %e,
                                            "MCP HTTP connection ended with error"
                                        );
                                    }
                                });
                            }
                            Err(e) => {
                                tracing::debug!(
                                    target: "harness::mcp",
                                    error = %e,
                                    "MCP HTTP accept failed"
                                );
                            }
                        }
                    }
                }
            }
        });
        Ok(Self {
            addr,
            cancel,
            task,
            outputs,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    /// Take the oldest recorded output for `tool_name` (normalized by
    /// [`normalize_mcp_tool_name`]). Used as a fallback when ACP emitted no
    /// successful tool-call update with content.
    pub fn take_tool_output(&self, tool_name: &str) -> Option<ToolOutputRecord> {
        let tool_name = normalize_mcp_tool_name(tool_name);
        let mut queue = self.outputs.lock().ok()?;
        let index = queue
            .iter()
            .position(|record| record.tool_name == tool_name)?;
        queue.remove(index)
    }
}

impl Drop for McpHttpServer {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.task.abort();
    }
}

struct HttpRequest {
    method: String,
    body: Vec<u8>,
}

async fn read_http_request(stream: &mut TcpStream) -> std::io::Result<Option<HttpRequest>> {
    const MAX_HEADER_BYTES: usize = 64 * 1024;
    const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let header_end = loop {
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "HTTP header too large",
            ));
        }
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
    };

    let header_text = String::from_utf8_lossy(&buf[..header_end - 4]);
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let _path = parts.next().unwrap_or("/");

    let mut content_length: usize = 0;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse::<usize>().unwrap_or(0);
            }
        }
    }
    if content_length > MAX_BODY_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "HTTP body too large",
        ));
    }

    let total = header_end + content_length;
    while buf.len() < total {
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = if content_length == 0 {
        Vec::new()
    } else {
        let end = total.min(buf.len());
        buf[header_end..end].to_vec()
    };
    Ok(Some(HttpRequest { method, body }))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: Option<&str>,
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await
}

async fn handle_connection(
    mut stream: TcpStream,
    handler: std::sync::Arc<dyn CustomToolHandler>,
    outputs: Arc<Mutex<VecDeque<ToolOutputRecord>>>,
) -> std::io::Result<()> {
    let Some(req) = read_http_request(&mut stream).await? else {
        return Ok(());
    };

    // We only implement POST (Streamable HTTP request/notification channel).
    // GET SSE streams and DELETE termination are explicitly unsupported.
    if req.method != "POST" {
        return write_http_response(&mut stream, 405, "Method Not Allowed", None, b"").await;
    }

    if req.body.is_empty() {
        return write_http_response(&mut stream, 400, "Bad Request", None, b"").await;
    }
    let value: Value = match serde_json::from_slice(&req.body) {
        Ok(v) => v,
        Err(_) => {
            return write_http_response(&mut stream, 400, "Bad Request", None, b"").await;
        }
    };

    let (status, body) = if let Some(batch) = value.as_array() {
        let mut responses = Vec::new();
        for message in batch {
            if let Some(resp) =
                handle_jsonrpc_message(message.clone(), handler.as_ref(), &outputs).await
            {
                responses.push(resp);
            }
        }
        if responses.is_empty() {
            (202, Vec::new())
        } else {
            (
                200,
                serde_json::to_vec(&Value::Array(responses)).unwrap_or_default(),
            )
        }
    } else if let Some(resp) = handle_jsonrpc_message(value, handler.as_ref(), &outputs).await {
        (200, serde_json::to_vec(&resp).unwrap_or_default())
    } else {
        (202, Vec::new())
    };

    let (reason, content_type) = match status {
        200 => ("OK", Some("application/json")),
        202 => ("Accepted", None),
        _ => ("Error", None),
    };
    // 202 has no body; still give Content-Type only when body exists.
    write_http_response(&mut stream, status, reason, content_type, &body).await
}

async fn handle_jsonrpc_message(
    message: Value,
    handler: &dyn CustomToolHandler,
    outputs: &Mutex<VecDeque<ToolOutputRecord>>,
) -> Option<Value> {
    let method = message.get("method").and_then(Value::as_str)?;
    let id = message.get("id").cloned();

    // Notifications (no id) never receive a response.
    let id = id?;

    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let result: Result<Value, (i64, String)> = match method {
        "initialize" => {
            let protocol = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2025-03-26")
                .to_string();
            Ok(json!({
                "protocolVersion": protocol,
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "agent_swarm",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            let tools: Vec<Value> = handler
                .tools()
                .into_iter()
                .map(|tool| {
                    let mut entry = json!({
                        "name": tool.name,
                        "description": tool.description,
                        "inputSchema": tool.input_schema,
                        // Always load AgentSwarm's workflow tools into the model's
                        // direct tool list; they are core role semantics, not
                        // optional deferred tools.
                        "_meta": { "codeagent/alwaysLoad": true },
                    });
                    if tool.read_only_hint {
                        entry["annotations"] = json!({ "readOnlyHint": true });
                    }
                    entry
                })
                .collect();
            Ok(json!({ "tools": tools }))
        }
        "tools/call" => {
            let raw_name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if raw_name.is_empty() {
                Err((-32602, "tools/call missing tool name".to_string()))
            } else {
                let name = normalize_mcp_tool_name(&raw_name);
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let out = handler.call_tool(name, arguments).await;
                if let Ok(mut queue) = outputs.lock() {
                    queue.push_back(ToolOutputRecord {
                        tool_name: name.to_string(),
                        content: out.content.clone(),
                        is_error: out.is_error,
                    });
                    const MAX_RECORDED_OUTPUTS: usize = 256;
                    while queue.len() > MAX_RECORDED_OUTPUTS {
                        queue.pop_front();
                    }
                }
                let mut result = json!({
                    "content": [{ "type": "text", "text": out.content }],
                });
                if out.is_error {
                    result["isError"] = json!(true);
                }
                Ok(result)
            }
        }
        other => Err((-32601, format!("Method not found: {other}"))),
    };

    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }),
    })
}

/// Accept raw MCP tool names (`propose_task`), fully qualified internal names
/// (`mcp__agent_swarm__propose_task`) and CodeAgentCLI model-visible aliases
/// (`agent_swarm_propose_task`) for robustness in tests / direct callers.
pub(crate) fn normalize_mcp_tool_name(name: &str) -> &str {
    if let Some(rest) = name.strip_prefix("mcp__") {
        if let Some((_server, tool)) = rest.split_once("__") {
            return tool;
        }
    }
    if let Some(rest) = name.strip_prefix("agent_swarm_") {
        return rest;
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Debug)]
    struct EchoHandler;

    #[async_trait]
    impl CustomToolHandler for EchoHandler {
        fn tools(&self) -> Vec<CustomTool> {
            vec![CustomTool::new(
                "propose_task",
                "Add a task to the plan",
                json!({
                    "type": "object",
                    "properties": { "id": { "type": "string" } },
                    "required": ["id"]
                }),
            )]
        }

        async fn call_tool(&self, name: &str, input: Value) -> CustomToolResult {
            match name {
                "propose_task" => {
                    if let Some(id) = input.get("id").and_then(Value::as_str) {
                        CustomToolResult::ok(format!("added {id}"))
                    } else {
                        CustomToolResult::err("missing id")
                    }
                }
                other => CustomToolResult::err(format!("unknown tool: {other}")),
            }
        }
    }

    #[test]
    fn normalize_mcp_tool_name_strips_qualified_prefix() {
        assert_eq!(normalize_mcp_tool_name("propose_task"), "propose_task");
        assert_eq!(
            normalize_mcp_tool_name("mcp__agent_swarm__propose_task"),
            "propose_task"
        );
        assert_eq!(
            normalize_mcp_tool_name("agent_swarm_propose_task"),
            "propose_task"
        );
    }

    #[tokio::test]
    async fn mcp_http_server_handles_initialize_list_and_call() {
        let server = McpHttpServer::start(Arc::new(EchoHandler))
            .await
            .expect("mcp server starts");
        let client = reqwest::Client::new();

        let init: Value = client
            .post(server.url())
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name":"test"} }
            }))
            .send()
            .await
            .expect("init request")
            .json()
            .await
            .expect("init json");
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert!(init["result"]["capabilities"]["tools"].is_object());

        let listed: Value = client
            .post(server.url())
            .json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}))
            .send()
            .await
            .expect("list request")
            .json()
            .await
            .expect("list json");
        assert_eq!(listed["result"]["tools"][0]["name"], "propose_task");
        assert_eq!(
            listed["result"]["tools"][0]["_meta"]["codeagent/alwaysLoad"],
            true
        );

        let called: Value = client
            .post(server.url())
            .json(&json!({
                "jsonrpc":"2.0",
                "id":3,
                "method":"tools/call",
                "params":{"name":"mcp__agent_swarm__propose_task","arguments":{"id":"T1"}}
            }))
            .send()
            .await
            .expect("call request")
            .json()
            .await
            .expect("call json");
        assert_eq!(called["result"]["content"][0]["text"], "added T1");
        assert!(called["result"].get("isError").is_none());

        let err: Value = client
            .post(server.url())
            .json(&json!({
                "jsonrpc":"2.0",
                "id":4,
                "method":"tools/call",
                "params":{"name":"propose_task","arguments":{}}
            }))
            .send()
            .await
            .expect("error call request")
            .json()
            .await
            .expect("error call json");
        assert_eq!(err["result"]["isError"], true);
        assert_eq!(err["result"]["content"][0]["text"], "missing id");

        let notification = client
            .post(server.url())
            .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .send()
            .await
            .expect("notification request");
        assert_eq!(notification.status().as_u16(), 202);

        let get = client
            .get(server.url())
            .send()
            .await
            .expect("GET request");
        assert_eq!(get.status().as_u16(), 405);
    }
}
