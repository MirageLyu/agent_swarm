use anyhow::{bail, Result};
use async_trait::async_trait;
use reqwest::Client;
use serde_json::json;
use tokio::sync::mpsc;

use super::provider::LlmProvider;
use super::types::*;

pub struct AnthropicProvider {
    client: Client,
    api_key: String,
    /// 见 `OpenAICompatProvider::stream_idle_secs`。
    stream_idle_secs: u64,
}

const DEFAULT_STREAM_IDLE_SECS: u64 = 60;

/// stream 中正在累积的一个 content block。
///
/// Anthropic SSE 用 `index` 标识 block，`content_block_start` 给类型和初始字段，
/// 之后的 `content_block_delta` 只带 index + delta。所以必须按 index 建槽位，
/// 不能像 OpenAI 那样只累积一个 `full_text`。
#[derive(Debug, Clone)]
enum StreamBlock {
    Text(String),
    /// Anthropic 的 extended thinking 块。映射到 [`ContentBlock::Reasoning`]，
    /// 与 OpenAI-compat 推理模型走同一条 UI 通路。
    Thinking(String),
    ToolUse {
        id: String,
        name: String,
        /// `input_json_delta` 的原始拼接结果，闭合后才解析。
        input_json: String,
    },
    /// 未知 block 类型（协议演进时的新 variant）——占位保序，最终丢弃。
    Unknown,
}

/// Anthropic SSE 事件累积器。
///
/// 抽成独立结构体而不是写在 stream 循环里，是为了让协议解析**可单测**：
/// 之前这里只解析 `delta.text`，`tool_use` 块被整个吃掉，任何选 Anthropic
/// 的用户都会看到"模型不调用工具"——而 HTTP 循环没法在单测里覆盖，所以
/// 这个 bug 一直没被发现。现在事件解析是纯函数，测试直接喂 SSE JSON。
#[derive(Debug, Default)]
struct StreamAccumulator {
    blocks: Vec<StreamBlock>,
    stop_reason: Option<String>,
    usage: TokenUsage,
    /// `event: error` 携带的错误信息（Anthropic 会在流中途发这个而非断连）。
    error: Option<String>,
}

impl StreamAccumulator {
    /// 消费一个 SSE data JSON，返回需要向下游转发的 chunk。
    fn apply(&mut self, data: &serde_json::Value) -> Vec<StreamChunk> {
        let mut out = Vec::new();
        match data["type"].as_str() {
            Some("message_start") => {
                let u = &data["message"]["usage"];
                if let Some(v) = u["input_tokens"].as_u64() {
                    self.usage.input_tokens = v;
                }
                if let Some(v) = u["output_tokens"].as_u64() {
                    self.usage.output_tokens = v;
                }
                if let Some(v) = u["cache_read_input_tokens"].as_u64() {
                    self.usage.cache_read_input_tokens = v;
                }
                if let Some(v) = u["cache_creation_input_tokens"].as_u64() {
                    self.usage.cache_creation_input_tokens = v;
                }
            }
            Some("content_block_start") => {
                let idx = data["index"].as_u64().unwrap_or(0) as usize;
                let block = &data["content_block"];
                let new_block = match block["type"].as_str() {
                    Some("text") => {
                        StreamBlock::Text(block["text"].as_str().unwrap_or("").to_string())
                    }
                    Some("thinking") => {
                        StreamBlock::Thinking(block["thinking"].as_str().unwrap_or("").to_string())
                    }
                    Some("tool_use") => {
                        let id = block["id"].as_str().unwrap_or("").to_string();
                        let name = block["name"].as_str().unwrap_or("").to_string();
                        if !id.is_empty() && !name.is_empty() {
                            out.push(StreamChunk {
                                kind: StreamChunkKind::ToolUseStart {
                                    tool_use_id: id.clone(),
                                    name: name.clone(),
                                },
                                content: String::new(),
                            });
                        }
                        StreamBlock::ToolUse {
                            id,
                            name,
                            input_json: String::new(),
                        }
                    }
                    _ => StreamBlock::Unknown,
                };
                self.set_block(idx, new_block);
            }
            Some("content_block_delta") => {
                let idx = data["index"].as_u64().unwrap_or(0) as usize;
                let delta = &data["delta"];
                match delta["type"].as_str() {
                    // text_delta 是常规路径；缺 type 时按 text 兜底，兼容
                    // 部分 reseller 省略 delta.type 的实现。
                    Some("text_delta") | None => {
                        if let Some(t) = delta["text"].as_str() {
                            if !t.is_empty() {
                                self.append_text(idx, t);
                                out.push(StreamChunk {
                                    kind: StreamChunkKind::TextDelta,
                                    content: t.to_string(),
                                });
                            }
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(t) = delta["thinking"].as_str() {
                            if !t.is_empty() {
                                self.append_thinking(idx, t);
                                out.push(StreamChunk {
                                    kind: StreamChunkKind::ReasoningDelta,
                                    content: t.to_string(),
                                });
                            }
                        }
                    }
                    // signature_delta：thinking 块的签名，回传时才需要，
                    // 当前 build_body 过滤 Reasoning，故忽略。
                    Some("signature_delta") => {}
                    Some("input_json_delta") => {
                        if let Some(p) = delta["partial_json"].as_str() {
                            if let Some(StreamBlock::ToolUse { id, input_json, .. }) =
                                self.blocks.get_mut(idx)
                            {
                                input_json.push_str(p);
                                if !id.is_empty() && !p.is_empty() {
                                    out.push(StreamChunk {
                                        kind: StreamChunkKind::ToolUseInputDelta {
                                            tool_use_id: id.clone(),
                                        },
                                        content: p.to_string(),
                                    });
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Some("content_block_stop") => {
                let idx = data["index"].as_u64().unwrap_or(0) as usize;
                if let Some(StreamBlock::ToolUse { id, .. }) = self.blocks.get(idx) {
                    if !id.is_empty() {
                        out.push(StreamChunk {
                            kind: StreamChunkKind::ToolUseStop {
                                tool_use_id: id.clone(),
                            },
                            content: String::new(),
                        });
                    }
                }
            }
            Some("message_delta") => {
                if let Some(sr) = data["delta"]["stop_reason"].as_str() {
                    self.stop_reason = Some(sr.to_string());
                }
                if let Some(v) = data["usage"]["output_tokens"].as_u64() {
                    self.usage.output_tokens = v;
                }
            }
            Some("error") => {
                let kind = data["error"]["type"].as_str().unwrap_or("unknown");
                let msg = data["error"]["message"].as_str().unwrap_or("");
                self.error = Some(format!("{kind}: {msg}"));
            }
            _ => {}
        }
        out
    }

    fn set_block(&mut self, idx: usize, block: StreamBlock) {
        while self.blocks.len() <= idx {
            self.blocks.push(StreamBlock::Unknown);
        }
        self.blocks[idx] = block;
    }

    /// 没见过 `content_block_start` 就来 delta 时按 text 建槽——协议违规
    /// 时宁可多收内容也不要静默丢字。
    fn append_text(&mut self, idx: usize, s: &str) {
        match self.blocks.get_mut(idx) {
            Some(StreamBlock::Text(t)) => t.push_str(s),
            Some(_) => {}
            None => self.set_block(idx, StreamBlock::Text(s.to_string())),
        }
    }

    fn append_thinking(&mut self, idx: usize, s: &str) {
        match self.blocks.get_mut(idx) {
            Some(StreamBlock::Thinking(t)) => t.push_str(s),
            Some(_) => {}
            None => self.set_block(idx, StreamBlock::Thinking(s.to_string())),
        }
    }

    /// 是否已经产出任何可交付内容。
    ///
    /// idle-timeout / 连接中断的"当自然结束"分支用它做判据。必须把 tool_use
    /// 算进来：只发 tool_use 不带文本是完全正常的一轮响应，旧代码只看
    /// `full_text.is_empty()` 会在这种情况下把已到手的工具调用整个丢掉。
    fn has_output(&self) -> bool {
        self.blocks.iter().any(|b| match b {
            StreamBlock::Text(t) | StreamBlock::Thinking(t) => !t.is_empty(),
            StreamBlock::ToolUse { name, .. } => !name.is_empty(),
            StreamBlock::Unknown => false,
        })
    }

    fn text_len(&self) -> usize {
        self.blocks
            .iter()
            .map(|b| match b {
                StreamBlock::Text(t) => t.len(),
                _ => 0,
            })
            .sum()
    }

    fn tool_use_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|b| matches!(b, StreamBlock::ToolUse { name, .. } if !name.is_empty()))
            .count()
    }

    /// 按 index 顺序物化成 `ContentBlock`——顺序即 Anthropic 发送顺序，
    /// 回传时保持一致才符合 API 协议。
    fn into_content(self) -> Vec<ContentBlock> {
        self.blocks
            .into_iter()
            .filter_map(|b| match b {
                StreamBlock::Text(t) if !t.is_empty() => Some(ContentBlock::Text { text: t }),
                StreamBlock::Thinking(t) if !t.is_empty() => {
                    Some(ContentBlock::Reasoning { text: t })
                }
                StreamBlock::ToolUse {
                    id,
                    name,
                    input_json,
                } if !name.is_empty() => {
                    // 无参工具的 input 是 `{}`，Anthropic 此时一个
                    // input_json_delta 都不发——空串按 `{}` 处理，不能当解析失败。
                    let input = if input_json.trim().is_empty() {
                        json!({})
                    } else {
                        super::openai_compat::parse_tool_arguments_or_sentinel(&name, &input_json)
                    };
                    Some(ContentBlock::ToolUse { id, name, input })
                }
                _ => None,
            })
            .collect()
    }
}

impl AnthropicProvider {
    pub fn new(api_key: String) -> Self {
        Self::with_stream_idle(api_key, DEFAULT_STREAM_IDLE_SECS)
    }

    pub fn with_stream_idle(api_key: String, stream_idle_secs: u64) -> Self {
        let client = Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(1800))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            client,
            api_key,
            stream_idle_secs,
        }
    }

    fn build_body(&self, request: &LlmRequest, stream: bool) -> serde_json::Value {
        // Reasoning 块来自 OpenAI-compat 推理模型协议，schema 与 Anthropic
        // 自身的 thinking 块不同，发到 Anthropic 会报"unknown content type"。
        // 这里逐条 message 过滤掉 Reasoning，其它 variant 原样保留。
        let messages: Vec<Message> = request
            .messages
            .iter()
            .map(|m| Message {
                role: m.role.clone(),
                content: m
                    .content
                    .iter()
                    .filter(|b| !matches!(b, ContentBlock::Reasoning { .. }))
                    .cloned()
                    .collect(),
                cache_control: m.cache_control.clone(),
            })
            .collect();

        let mut body = json!({
            "model": request.model,
            "max_tokens": request.max_tokens,
            "messages": messages,
            "stream": stream,
        });
        if let Some(system) = &request.system {
            body["system"] = json!(system);
        }
        if !request.tools.is_empty() {
            body["tools"] = json!(request.tools);
        }
        body
    }
}

#[async_trait]
impl LlmProvider for AnthropicProvider {
    fn name(&self) -> &str {
        "anthropic"
    }

    fn endpoint_hint(&self) -> Option<String> {
        Some("https://api.anthropic.com/v1/messages".to_string())
    }

    async fn chat(&self, request: &LlmRequest) -> Result<LlmResponse> {
        let body = self.build_body(request, false);
        let resp = self
            .client
            .post("https://api.anthropic.com/v1/messages")
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("Anthropic API error {status}: {text}");
        }

        let data: serde_json::Value = resp.json().await?;
        // 逐块解析而不是整体 `from_value::<Vec<ContentBlock>>`：Anthropic 会返回
        // 我们没建模的块类型（thinking / redacted_thinking / server_tool_use），
        // 整体解析会因为一个未知块把**整条响应**判为解析失败——一次可恢复的
        // 协议演进变成主链路硬错误。未知块跳过并 warn，已知块照常取用。
        let content: Vec<ContentBlock> = data["content"]
            .as_array()
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|b| match b["type"].as_str() {
                        Some("thinking") => b["thinking"].as_str().map(|t| ContentBlock::Reasoning {
                            text: t.to_string(),
                        }),
                        _ => match serde_json::from_value::<ContentBlock>(b.clone()) {
                            Ok(v) => Some(v),
                            Err(e) => {
                                tracing::warn!(
                                    provider = "anthropic",
                                    block_type = b["type"].as_str().unwrap_or("<none>"),
                                    error = %e,
                                    "skipping unrecognized content block"
                                );
                                None
                            }
                        },
                    })
                    .collect()
            })
            .unwrap_or_default();
        let stop_reason = data["stop_reason"]
            .as_str()
            .unwrap_or("end_turn")
            .to_string();
        let usage = TokenUsage {
            input_tokens: data["usage"]["input_tokens"].as_u64().unwrap_or(0),
            output_tokens: data["usage"]["output_tokens"].as_u64().unwrap_or(0),
            cache_read_input_tokens: data["usage"]["cache_read_input_tokens"]
                .as_u64()
                .unwrap_or(0),
            cache_creation_input_tokens: data["usage"]["cache_creation_input_tokens"]
                .as_u64()
                .unwrap_or(0),
        };

        Ok(LlmResponse {
            content,
            stop_reason,
            usage,
        })
    }

    async fn stream_chat(
        &self,
        request: &LlmRequest,
        tx: mpsc::Sender<StreamChunk>,
    ) -> Result<LlmResponse> {
        let body = self.build_body(request, true);
        let stream_started = std::time::Instant::now();
        tracing::debug!(
            provider = "anthropic",
            model = %request.model,
            msg_count = request.messages.len(),
            tool_count = request.tools.len(),
            max_tokens = request.max_tokens,
            "stream_chat sending HTTP POST"
        );
        let resp = self
            .client
            .post("https://api.anthropic.com/v1/messages")
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await?;

        let connect_ms = stream_started.elapsed().as_millis() as u64;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            tracing::warn!(
                provider = "anthropic",
                model = %request.model,
                connect_ms,
                http_status = %status,
                body_excerpt = %text.chars().take(400).collect::<String>(),
                "stream_chat HTTP error"
            );
            bail!("Anthropic API error {status}: {text}");
        }
        tracing::info!(
            provider = "anthropic",
            model = %request.model,
            connect_ms,
            "stream_chat HTTP connected, awaiting first chunk"
        );

        let mut acc = StreamAccumulator::default();

        let mut stream = resp.bytes_stream();
        let mut buffer = String::new();
        let mut first_byte_logged = false;
        let mut total_bytes: u64 = 0;
        use futures::StreamExt;

        let idle_dur = if self.stream_idle_secs == 0 {
            None
        } else {
            Some(std::time::Duration::from_secs(self.stream_idle_secs))
        };

        loop {
            let next_res = match idle_dur {
                Some(d) => match tokio::time::timeout(d, stream.next()).await {
                    Ok(v) => v,
                    Err(_) => {
                        // 与 openai_compat 同语义：已经吐过内容就把 idle 当自然结束。
                        // 判据是 `has_output()` 而不是"文本非空"——只发 tool_use
                        // 不带文本是完全正常的一轮响应，用文本判据会把已到手的
                        // 工具调用整个丢掉，表现成"模型不干活"。
                        if acc.has_output() {
                            tracing::warn!(
                                provider = "anthropic",
                                model = %request.model,
                                idle_secs = self.stream_idle_secs,
                                text_chars = acc.text_len(),
                                tool_calls = acc.tool_use_count(),
                                "stream idle after receiving partial content; returning what we have"
                            );
                            break;
                        }
                        bail!(
                            "stream_idle_timeout: no chunk for {}s",
                            self.stream_idle_secs
                        );
                    }
                },
                None => stream.next().await,
            };
            let Some(chunk) = next_res else { break };
            let chunk = match chunk {
                Ok(c) => c,
                Err(e) => {
                    // SSE 协议适配：server-initiated close 在 SSE 标准里是合法的 stream end。
                    // 已经吐过 text 就把 connection 错误当自然结束，让上层走 stop_reason=end_turn。
                    // 详细动机见 openai_compat.rs 同位置注释（避免重复，此处简注）。
                    if acc.has_output() {
                        tracing::info!(
                            provider = "anthropic",
                            model = %request.model,
                            text_chars = acc.text_len(),
                            tool_calls = acc.tool_use_count(),
                            total_bytes,
                            elapsed_ms = stream_started.elapsed().as_millis() as u64,
                            error = %e,
                            "SSE stream ended via connection close; treating as natural end-of-stream per SSE protocol"
                        );
                        break;
                    }
                    bail!("网络连接中断，请检查网络后重试 (stream error: {e})");
                }
            };
            total_bytes += chunk.len() as u64;
            if !first_byte_logged {
                first_byte_logged = true;
                tracing::info!(
                    provider = "anthropic",
                    model = %request.model,
                    first_byte_ms = stream_started.elapsed().as_millis() as u64,
                    "stream_chat first SSE bytes received"
                );
            }
            buffer.push_str(&String::from_utf8_lossy(&chunk));

            while let Some(pos) = buffer.find("\n\n") {
                let event_str = buffer[..pos].to_string();
                buffer = buffer[pos + 2..].to_string();

                if let Some(data_line) = event_str.lines().find(|l| l.starts_with("data: ")) {
                    let json_str = &data_line[6..];
                    if let Ok(data) = serde_json::from_str::<serde_json::Value>(json_str) {
                        for chunk in acc.apply(&data) {
                            let _ = tx.send(chunk).await;
                        }
                    }
                }
            }
        }

        let _ = tx
            .send(StreamChunk {
                kind: StreamChunkKind::MessageStop,
                content: String::new(),
            })
            .await;

        let total_ms = stream_started.elapsed().as_millis() as u64;
        let text_chars = acc.text_len();
        let tool_calls = acc.tool_use_count();

        // `event: error` 是 Anthropic 在流中途报错的方式（overloaded_error /
        // rate_limit 等），HTTP 状态已经是 200，不 bail 的话上层只会看到一个
        // 空响应，然后误判成"模型没说话"。已经有产物就保留产物（上层按
        // stop_reason 走截断恢复），没产物才 bail 让 retry policy 接手。
        if let Some(err) = &acc.error {
            if !acc.has_output() {
                tracing::warn!(
                    provider = "anthropic",
                    model = %request.model,
                    total_ms,
                    error = %err,
                    "stream carried an error event with no content"
                );
                bail!("Anthropic stream error: {err}");
            }
            tracing::warn!(
                provider = "anthropic",
                model = %request.model,
                error = %err,
                text_chars,
                tool_calls,
                "stream error event after partial content; returning what we have"
            );
        }

        // stop_reason 缺失时按内容推断：有 tool_use 就是 tool_use，否则 end_turn。
        // 缺失发生在 message_delta 没来（连接中断 / idle 兜底）的路径上，此时
        // 硬写 end_turn 会让 engine 把一轮带工具的响应当成"模型收尾"。
        let stop_reason = acc.stop_reason.clone().unwrap_or_else(|| {
            if tool_calls > 0 {
                "tool_use".to_string()
            } else {
                "end_turn".to_string()
            }
        });
        let usage = acc.usage.clone();

        tracing::info!(
            provider = "anthropic",
            model = %request.model,
            total_ms,
            total_bytes,
            stop_reason = %stop_reason,
            input_tokens = usage.input_tokens,
            output_tokens = usage.output_tokens,
            text_chars,
            tool_calls,
            "stream_chat finished"
        );

        Ok(LlmResponse {
            content: acc.into_content(),
            stop_reason,
            usage,
        })
    }

    fn estimate_cost(&self, model: &str, input_tokens: u64, output_tokens: u64) -> f64 {
        let (input_rate, output_rate) = match model {
            m if m.contains("opus") => (15.0, 75.0),
            m if m.contains("sonnet") => (3.0, 15.0),
            m if m.contains("haiku") => (0.25, 1.25),
            _ => (3.0, 15.0),
        };
        (input_tokens as f64 * input_rate + output_tokens as f64 * output_rate) / 1_000_000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 把一串 SSE data JSON 喂给累积器，返回 (下游 chunk, 最终响应内容)。
    fn drive(events: &[serde_json::Value]) -> (Vec<StreamChunk>, StreamAccumulator) {
        let mut acc = StreamAccumulator::default();
        let mut chunks = Vec::new();
        for e in events {
            chunks.extend(acc.apply(e));
        }
        (chunks, acc)
    }

    fn tool_use_events() -> Vec<serde_json::Value> {
        vec![
            json!({"type":"message_start","message":{"usage":{"input_tokens":120,"cache_read_input_tokens":80}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Let me read that file."}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_01","name":"read_file","input":{}}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"src/main.rs\"}"}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":42}}),
        ]
    }

    /// 回归测试：这条链路以前完全不解析 tool_use，选 Anthropic 的用户
    /// 会看到"模型永远不调用工具"。
    #[test]
    fn stream_parses_tool_use_blocks() {
        let (_, acc) = drive(&tool_use_events());
        assert_eq!(acc.stop_reason.as_deref(), Some("tool_use"));
        assert_eq!(acc.usage.input_tokens, 120);
        assert_eq!(acc.usage.output_tokens, 42);
        assert_eq!(acc.usage.cache_read_input_tokens, 80);

        let content = acc.into_content();
        assert_eq!(content.len(), 2, "text + tool_use: {content:?}");
        match &content[0] {
            ContentBlock::Text { text } => assert_eq!(text, "Let me read that file."),
            other => panic!("expected text first, got {other:?}"),
        }
        match &content[1] {
            ContentBlock::ToolUse { id, name, input } => {
                assert_eq!(id, "toolu_01");
                assert_eq!(name, "read_file");
                assert_eq!(input["path"], "src/main.rs");
            }
            other => panic!("expected tool_use second, got {other:?}"),
        }
    }

    /// streaming executor 依赖 Start/InputDelta/Stop 三件套定位累积桶。
    #[test]
    fn stream_emits_tool_use_chunks_for_streaming_executor() {
        let (chunks, _) = drive(&tool_use_events());
        let starts: Vec<_> = chunks
            .iter()
            .filter_map(|c| match &c.kind {
                StreamChunkKind::ToolUseStart { tool_use_id, name } => {
                    Some((tool_use_id.clone(), name.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(starts, vec![("toolu_01".to_string(), "read_file".to_string())]);

        let deltas: Vec<_> = chunks
            .iter()
            .filter(|c| matches!(c.kind, StreamChunkKind::ToolUseInputDelta { .. }))
            .map(|c| c.content.clone())
            .collect();
        assert_eq!(deltas.concat(), "{\"path\":\"src/main.rs\"}");

        assert_eq!(
            chunks
                .iter()
                .filter(|c| matches!(&c.kind, StreamChunkKind::ToolUseStop { tool_use_id } if tool_use_id == "toolu_01"))
                .count(),
            1
        );
    }

    /// 无参工具一个 input_json_delta 都不发；空串必须当 `{}` 而不是解析失败，
    /// 否则每次调用无参工具都会给 agent 塞一个假的 parse-error。
    #[test]
    fn tool_use_without_input_deltas_becomes_empty_object() {
        let (_, acc) = drive(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_9","name":"list_todos","input":{}}}),
            json!({"type":"content_block_stop","index":0}),
        ]);
        let content = acc.into_content();
        match &content[0] {
            ContentBlock::ToolUse { input, .. } => {
                assert_eq!(*input, json!({}));
                assert!(input.get(crate::llm::ARG_PARSE_ERROR_KEY).is_none());
            }
            other => panic!("expected tool_use, got {other:?}"),
        }
    }

    #[test]
    fn thinking_blocks_map_to_reasoning() {
        let (chunks, acc) = drive(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"weighing options"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"abc"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"done"}}),
        ]);
        assert!(chunks
            .iter()
            .any(|c| matches!(c.kind, StreamChunkKind::ReasoningDelta) && c.content == "weighing options"));
        let content = acc.into_content();
        assert!(matches!(&content[0], ContentBlock::Reasoning { text } if text == "weighing options"));
        assert!(matches!(&content[1], ContentBlock::Text { text } if text == "done"));
    }

    /// 只发工具、不发文本是完全正常的一轮响应。旧的 `full_text.is_empty()`
    /// 判据会在 idle/断连兜底里把这种响应整个丢掉。
    #[test]
    fn has_output_counts_tool_use_not_just_text() {
        let (_, acc) = drive(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t1","name":"bash","input":{}}}),
        ]);
        assert_eq!(acc.text_len(), 0);
        assert!(acc.has_output());
        assert_eq!(acc.tool_use_count(), 1);
    }

    /// stop_reason 丢失（message_delta 没来）时不能硬写 end_turn ——
    /// 带工具的一轮会被上层当成"模型收尾"。
    #[test]
    fn missing_stop_reason_is_inferred_from_content() {
        let (_, acc) = drive(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t1","name":"bash","input":{}}}),
            json!({"type":"content_block_stop","index":0}),
        ]);
        assert!(acc.stop_reason.is_none());
        assert_eq!(acc.tool_use_count(), 1);

        let (_, text_only) = drive(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}),
        ]);
        assert_eq!(text_only.tool_use_count(), 0);
    }

    /// max_tokens 截断必须原样透出，engine/planner 的三级恢复靠它触发。
    #[test]
    fn max_tokens_stop_reason_is_preserved_for_truncation_recovery() {
        let (_, acc) = drive(&[
            json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":4096}}),
        ]);
        let sr = acc.stop_reason.clone().unwrap();
        assert!(crate::agent::stop_reason_is_truncation(&sr));
    }

    /// Anthropic 的中途错误走 HTTP 200 + `event: error`，不认它就会表现成
    /// 一个空响应，上层再误判成"模型没说话"。
    #[test]
    fn mid_stream_error_event_is_captured() {
        let (_, acc) = drive(&[
            json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}),
        ]);
        let err = acc.error.clone().expect("error event should be captured");
        assert!(err.contains("overloaded_error"), "{err}");
        assert!(!acc.has_output());
    }

    /// 多个并行 tool_use 块必须按 index 保序——follow-up message 里
    /// tool_result 的顺序必须匹配 tool_use。
    #[test]
    fn multiple_tool_uses_keep_index_order() {
        let (_, acc) = drive(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"a","name":"read_file","input":{}}}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"b","name":"grep","input":{}}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"q\":\"x\"}"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"a\"}"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_stop","index":1}),
        ]);
        let ids: Vec<String> = acc
            .into_content()
            .into_iter()
            .filter_map(|b| match b {
                ContentBlock::ToolUse { id, .. } => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec!["a".to_string(), "b".to_string()]);
    }

    /// 部分 reseller 省略 `delta.type`，按 text_delta 兜底。
    #[test]
    fn delta_without_type_falls_back_to_text() {
        let (_, acc) = drive(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"text":"hello"}}),
        ]);
        assert_eq!(acc.text_len(), 5);
    }
}
