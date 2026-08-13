use super::types::ModelCapabilities;

/// Built-in model capability configurations.
/// Unknown models get a safe default (all capabilities false except streaming).
pub fn get_capabilities(provider: &str, model: &str) -> ModelCapabilities {
    let lower_model = model.to_lowercase();

    match provider {
        "dashscope" => {
            if lower_model.contains("qwen3.5") || lower_model.contains("qwen-plus") {
                ModelCapabilities {
                    supports_thinking: false,
                    supports_tool_use: true,
                    supports_prompt_caching: true,
                    supports_prefill: false,
                    supports_streaming: true,
                    supports_parallel_tools: true,
                    supports_logprobs: false,
                    thinking_api_param: None,
                    cache_control_syntax: Some("anthropic".into()),
                    context_window: 131072,
                }
            } else if lower_model.contains("qwen3") {
                ModelCapabilities {
                    supports_thinking: true,
                    supports_tool_use: true,
                    supports_prompt_caching: true,
                    supports_prefill: false,
                    supports_streaming: true,
                    supports_parallel_tools: true,
                    supports_logprobs: false,
                    thinking_api_param: Some("enable_thinking".into()),
                    cache_control_syntax: Some("anthropic".into()),
                    context_window: 131072,
                }
            } else {
                dashscope_default()
            }
        }
        "anthropic" => {
            if lower_model.contains("claude") && lower_model.contains("sonnet") {
                ModelCapabilities {
                    supports_thinking: true,
                    supports_tool_use: true,
                    supports_prompt_caching: true,
                    supports_prefill: true,
                    supports_streaming: true,
                    supports_parallel_tools: true,
                    supports_logprobs: false,
                    thinking_api_param: Some("thinking.type".into()),
                    cache_control_syntax: Some("anthropic".into()),
                    context_window: 200000,
                }
            } else {
                ModelCapabilities {
                    supports_thinking: false,
                    supports_tool_use: true,
                    supports_prompt_caching: true,
                    supports_prefill: true,
                    supports_streaming: true,
                    supports_parallel_tools: true,
                    supports_logprobs: false,
                    thinking_api_param: None,
                    cache_control_syntax: Some("anthropic".into()),
                    context_window: 200000,
                }
            }
        }
        "openai" => ModelCapabilities {
            supports_thinking: false,
            supports_tool_use: true,
            supports_prompt_caching: true,
            supports_prefill: false,
            supports_streaming: true,
            supports_parallel_tools: true,
            supports_logprobs: true,
            thinking_api_param: None,
            cache_control_syntax: Some("auto".into()),
            context_window: 128000,
        },
        "deepseek" => {
            if lower_model.contains("r1") {
                ModelCapabilities {
                    supports_thinking: true,
                    supports_tool_use: true,
                    supports_prompt_caching: true,
                    supports_prefill: false,
                    supports_streaming: true,
                    supports_parallel_tools: false,
                    supports_logprobs: false,
                    thinking_api_param: Some("enable_thinking".into()),
                    cache_control_syntax: Some("auto".into()),
                    context_window: 65536,
                }
            } else if lower_model.contains("v4") {
                // 2026-04 发布的 DeepSeek V4 系列：1M context；hybrid attention；
                // OpenAI-compat surface；支持 thinking/non-thinking 模式 + 并行工具调用。
                // flash 与 pro 共享相同 capability set，按 model name 区分模型大小不影响 surface。
                ModelCapabilities {
                    supports_thinking: true,
                    supports_tool_use: true,
                    supports_prompt_caching: true,
                    supports_prefill: false,
                    supports_streaming: true,
                    supports_parallel_tools: true,
                    supports_logprobs: false,
                    thinking_api_param: Some("enable_thinking".into()),
                    cache_control_syntax: Some("auto".into()),
                    context_window: 1_000_000,
                }
            } else {
                ModelCapabilities {
                    supports_thinking: false,
                    supports_tool_use: true,
                    supports_prompt_caching: true,
                    supports_prefill: false,
                    supports_streaming: true,
                    supports_parallel_tools: true,
                    supports_logprobs: false,
                    thinking_api_param: None,
                    cache_control_syntax: Some("auto".into()),
                    context_window: 65536,
                }
            }
        }
        _ => openai_compat_fallback(&lower_model),
    }
}

/// `openai_compat` 是**聚合入口**，不是一个厂商：用户填任意 base_url（reseller /
/// 自建 vLLM / OpenRouter），model 名却仍是 `deepseek-v4-pro`、`qwen3-max`、
/// `glm-5` 这些认得出来的名字。
///
/// 之前这里直接落到 `ModelCapabilities::default()`（ctx=32768，
/// `supports_tool_use=false`），两个后果都不响：
///
/// 1. `compute_escalated_cap` 算出 `upper = 32768/2 = 16384`，正好等于默认
///    `agent_max_output_tokens`。`escalated_cap > current` 为 false →
///    **撞顶升档这条恢复路径被静默关掉**，直接掉到 multi-turn 续写。用户配的是
///    1M context 的 deepseek-v4-pro，却按 32K 模型对待。
/// 2. 走 preflight 的 caps 探测时 `supports_tool_use=false`，能力探测全线偏保守。
///
/// 所以按 model 名再兜一层。认不出来的仍走 `default()`——那是真的未知模型。
fn openai_compat_fallback(lower_model: &str) -> ModelCapabilities {
    let known_ctx = if lower_model.contains("deepseek") {
        // V4 起 1M；R1 / V3 一代是 64K。
        if lower_model.contains("v4") {
            Some(1_000_000)
        } else {
            Some(65536)
        }
    } else if lower_model.contains("qwen3")
        || lower_model.contains("glm")
        || lower_model.contains("kimi")
        || lower_model.contains("moonshot")
    {
        // 这几家的旗舰都是 128K 档（qwen3.5 被 "qwen3" 前缀覆盖）。
        Some(131072)
    } else {
        None
    };

    match known_ctx {
        Some(context_window) => ModelCapabilities {
            supports_thinking: lower_model.contains("r1")
                || lower_model.contains("v4")
                || lower_model.contains("qwen3")
                || lower_model.contains("glm"),
            supports_tool_use: true,
            supports_prompt_caching: true,
            supports_prefill: false,
            supports_streaming: true,
            supports_parallel_tools: true,
            supports_logprobs: false,
            thinking_api_param: None,
            cache_control_syntax: Some("auto".into()),
            context_window,
        },
        None => ModelCapabilities::default(),
    }
}

fn dashscope_default() -> ModelCapabilities {
    ModelCapabilities {
        supports_thinking: false,
        supports_tool_use: true,
        supports_prompt_caching: true,
        supports_prefill: false,
        supports_streaming: true,
        supports_parallel_tools: false,
        supports_logprobs: false,
        thinking_api_param: None,
        cache_control_syntax: Some("anthropic".into()),
        context_window: 32768,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_10_3_7a_qwen35_plus() {
        let caps = get_capabilities("dashscope", "qwen3.5-plus");
        assert!(caps.supports_tool_use);
        assert!(!caps.supports_thinking);
        assert!(caps.supports_prompt_caching);
    }

    #[test]
    fn ut_10_3_7b_qwen3_thinking() {
        let caps = get_capabilities("dashscope", "qwen3");
        assert!(caps.supports_thinking);
        assert_eq!(caps.thinking_api_param, Some("enable_thinking".into()));
    }

    #[test]
    fn ut_10_3_7c_unknown_model() {
        let caps = get_capabilities("unknown", "unknown-model");
        assert!(!caps.supports_tool_use);
        assert!(!caps.supports_thinking);
        assert!(!caps.supports_prompt_caching);
    }

    #[test]
    fn claude_sonnet() {
        let caps = get_capabilities("anthropic", "claude-4-sonnet");
        assert!(caps.supports_thinking);
        assert!(caps.supports_prefill);
        assert!(caps.supports_prompt_caching);
    }

    #[test]
    fn deepseek_r1() {
        let caps = get_capabilities("deepseek", "deepseek-r1");
        assert!(caps.supports_thinking);
        assert!(!caps.supports_prefill);
    }

    /// 回归：`openai_compat` 是聚合入口，model 名认得出来就不该按 32K 未知模型处理。
    ///
    /// 这条守的是**升档恢复路径**：ctx=32768 会让 `compute_escalated_cap` 算出
    /// upper=16384，正好等于默认 cap → `escalated > current` 为 false → 撞顶升档
    /// 被静默关掉。断言 ctx 而非断言 cap，是为了不把 engine 的常量耦合进来。
    #[test]
    fn openai_compat_recognizes_known_model_names() {
        for (model, expect_ctx) in [
            ("deepseek-v4-pro", 1_000_000),
            ("deepseek-v4-flash", 1_000_000),
            ("deepseek-r1", 65536),
            ("qwen3-max", 131072),
            ("glm-5", 131072),
            ("kimi-k2", 131072),
        ] {
            let caps = get_capabilities("openai_compat", model);
            assert_eq!(caps.context_window, expect_ctx, "ctx mismatch for {model}");
            assert!(caps.supports_tool_use, "{model} should support tool use");
        }
    }

    /// 真·未知模型仍走 default()——兜底不能变成"什么都认"。
    #[test]
    fn openai_compat_unknown_model_stays_default() {
        let caps = get_capabilities("openai_compat", "some-local-llm-v0");
        let d = ModelCapabilities::default();
        assert_eq!(caps.context_window, d.context_window);
        assert_eq!(caps.supports_tool_use, d.supports_tool_use);
        assert_eq!(caps.supports_thinking, d.supports_thinking);
    }
}
