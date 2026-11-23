use eventsource_stream::{EventStreamError, Eventsource};
use futures::StreamExt;
use log::{error, warn};
use paloma_provider_base::{
    Dispatcher, ENVIRONMENT_CONTEXT, ProviderDecoder, ProviderEncoder, ProviderError, Result,
    SSE_IDLE_TIMEOUT,
};
use paloma_provider_protocol::v1::{
    ChatRequest, ConversationItem, Done, EncodeMode, Model, TextDelta, chat_response,
};
use serde_json::Value;

use crate::{
    constant::{PROVIDER_ID, backend_id},
    runtime::codec::ClaudeCodec,
};

pub(super) const RESPONSES_URL: &str = "https://api.anthropic.com/v1/messages";
pub(super) const MODELS_URL: &str = "https://api.anthropic.com/v1/models";
const CLAUDE_CODE_SYSTEM_PROMPT: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
const EFFORT_ORDER: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// https://platform.claude.com/docs/en/build-with-claude/effort
const MAX_OUTPUT_TOKENS: u32 = 128_000;

/// https://github.com/anthropics/anthropic-sdk-typescript/blob/main/src/resources/messages/messages.ts#L3349-L3358
/// https://github.com/anthropics/anthropic-sdk-typescript/blob/main/src/resources/messages/messages.ts#L3041-L3331
/// https://github.com/anthropics/anthropic-sdk-typescript/blob/main/src/resources/messages/messages.ts#L1776-L1799
/// https://github.com/anthropics/anthropic-sdk-typescript/blob/main/src/resources/messages/messages.ts#L1276-L1287
pub(super) fn build_request_body(request: &ChatRequest, backend_id: String) -> Value {
    let mut tools: Vec<Value> = request
        .tools
        .iter()
        .filter_map(|t| {
            let parameters = match serde_json::from_str::<Value>(&t.parameters) {
                Ok(p) => p,
                Err(e) => {
                    warn!(
                        "tool {:?} has malformed parameters JSON ({e}); skipping tool.",
                        t.name
                    );
                    return None;
                },
            };
            Some(serde_json::json!({
                "name": t.name,
                "description": t.description,
                "input_schema": parameters,
            }))
        })
        .collect();

    tools.push(serde_json::json!({
      "type": "web_search_20250305",
      "name": "web_search",
    }));

    let messages: Vec<Value> = request
        .messages
        .iter()
        .filter_map(|e| {
            let mode = if PROVIDER_ID == e.provider_id {
                EncodeMode::SameProvider
            } else {
                EncodeMode::CrossProvider
            };
            ClaudeCodec.encode_conversation_item(e.item.as_ref()?, mode)
        })
        .collect();

    let mut system_prompt = vec![
        serde_json::json!({
            "type": "text",
            "text": request.instruction
        }),
        ClaudeCodec.encode_env_context(&ENVIRONMENT_CONTEXT),
    ];
    if backend_id == backend_id::CLAUDE_CODE {
        system_prompt.insert(
            0,
            serde_json::json!({
                "type": "text",
                "text": CLAUDE_CODE_SYSTEM_PROMPT,
            }),
        );
    }

    serde_json::json!({
        "max_tokens": MAX_OUTPUT_TOKENS,
        "model": request.model,
        "system": system_prompt,
        "messages": messages,
        "stream": true,
        "tools": tools,
        "thinking": {
            "type": "adaptive"
        },
        "output_config": {
            "effort": request.effort
        }
    })
}

#[derive(Debug)]
enum BlockState {
    Supported(Value),
    Ignored,
}

pub(super) async fn response_event_stream(
    response: reqwest::Response,
    backend_id: String,
    dispatcher: Dispatcher,
) {
    let mut sse = response.bytes_stream().eventsource();
    let mut placeholder: Option<BlockState> = None;
    loop {
        let next = match tokio::time::timeout(SSE_IDLE_TIMEOUT, sse.next()).await {
            Err(_) => {
                dispatcher
                    .send_chat_event(chat_response::Payload::Error(format!(
                        "SSE idle timeout: no activity for {SSE_IDLE_TIMEOUT:?}"
                    )))
                    .await;
                return;
            },
            Ok(None) => {
                dispatcher
                    .send_chat_event(chat_response::Payload::Error(
                        "SSE stream ended without message_stop".into(),
                    ))
                    .await;
                return;
            },
            Ok(Some(frame)) => frame,
        };

        match next {
            Err(EventStreamError::Transport(e)) => {
                dispatcher
                    .send_chat_event(chat_response::Payload::Error(format!(
                        "SSE transport error: {e}"
                    )))
                    .await;
                return;
            },
            Err(e) => {
                dispatcher
                    .send_chat_event(chat_response::Payload::Error(format!(
                        "SSE parse error: {e}"
                    )))
                    .await;
                return;
            },
            // https://docs.claude.com/en/docs/build-with-claude/streaming
            Ok(frame) => match frame.event.as_str() {
                "message_start" => continue,
                "content_block_start" => {
                    if placeholder.is_some() {
                        error!(
                            "unexpected placeholder value exists. This indicates a bug. {:?}",
                            placeholder
                        );
                        dispatcher
                            .send_chat_event(chat_response::Payload::Error(
                                "invalid state during response parsing".into(),
                            ))
                            .await;
                        return;
                    }

                    match serde_json::from_str(&frame.data)
                        .map_err(ProviderError::from)
                        .and_then(|v| parse_content_start_event(&v))
                    {
                        Ok(item) => placeholder = Some(item),
                        Err(e) => {
                            dispatcher
                                .send_chat_event(chat_response::Payload::Error(e.to_string()))
                                .await;
                            return;
                        },
                    }
                },
                "content_block_delta" => {
                    match serde_json::from_str(&frame.data)
                        .map_err(ProviderError::from)
                        .and_then(|v| parse_content_delta(&v, &backend_id, &mut placeholder))
                    {
                        Ok(Some(payload)) => {
                            dispatcher.send_chat_event(payload).await;
                        },
                        Ok(None) => {},
                        Err(e) => {
                            dispatcher
                                .send_chat_event(chat_response::Payload::Error(e.to_string()))
                                .await;
                            return;
                        },
                    }
                },
                "content_block_stop" => match finalize_block_content(placeholder.take()) {
                    Ok(Some(item)) => {
                        dispatcher
                            .send_chat_event(chat_response::Payload::OutputItem(item))
                            .await;
                    },
                    Ok(None) => {},
                    Err(e) => {
                        dispatcher
                            .send_chat_event(chat_response::Payload::Error(e.to_string()))
                            .await;
                        return;
                    },
                },
                "message_delta" => {
                    if let Err(e) = serde_json::from_str(&frame.data)
                        .map_err(ProviderError::from)
                        .and_then(|v| parse_message_delta(&v))
                    {
                        dispatcher
                            .send_chat_event(chat_response::Payload::Error(e.to_string()))
                            .await;
                        return;
                    }
                },
                "message_stop" => {
                    dispatcher
                        .send_chat_event(chat_response::Payload::Done(Done {}))
                        .await;
                    return;
                },
                "ping" => continue,
                "error" => {
                    dispatcher
                        .send_chat_event(chat_response::Payload::Error(
                            parse_stream_error(&frame.data).to_string(),
                        ))
                        .await;
                    return;
                },
                event => {
                    warn!("{backend_id} messages SSE: unknown event type {event:?}; skipping.");
                    continue;
                },
            },
        }
    }
}

fn parse_content_start_event(data: &Value) -> Result<BlockState> {
    let mut content = data
        .get("content_block")
        .ok_or_else(|| ProviderError::Other("missing content block".into()))?
        .clone();

    let content_type = content
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| ProviderError::Other("missing type field in content".into()))?;

    if !ClaudeCodec::SUPPORTED_RESPONSE_TYPES.contains(&content_type) {
        warn!("unsupported response type {}", content_type);
        return Ok(BlockState::Ignored);
    }

    // Proactively add the citations field in text to ease the burden.
    if content_type == "text"
        && let Some(obj) = content.as_object_mut()
    {
        obj.entry("citations")
            .or_insert_with(|| Value::Array(Vec::new()));
    }

    Ok(BlockState::Supported(content))
}

/// https://platform.claude.com/docs/en/build-with-claude/citations#streaming-support
fn parse_content_delta(
    data: &Value,
    backend_id: &str,
    placeholder: &mut Option<BlockState>,
) -> Result<Option<chat_response::Payload>> {
    let placeholder = match placeholder {
        Some(BlockState::Ignored) => return Ok(None),
        Some(BlockState::Supported(value)) => value,
        None => {
            error!("no placeholder value exists. This indicates a bug.");
            return Err(ProviderError::Other(
                "invalid state during response parsing".into(),
            ));
        },
    };

    let content = data
        .get("delta")
        .ok_or_else(|| ProviderError::Other("missing delta block".into()))?;

    let content_type = content
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| ProviderError::Other("missing type field in content".into()))?;

    match content_type {
        "text_delta" => {
            append_delta_field(placeholder, content, "text", "text")?;
            ClaudeCodec
                .decode_output_text_delta(content.clone())
                .map(|delta| {
                    Some(chat_response::Payload::TextDelta(TextDelta {
                        provider_id: PROVIDER_ID.into(),
                        backend_id: backend_id.to_string(),
                        delta,
                    }))
                })
        },
        "thinking_delta" => {
            append_delta_field(placeholder, content, "thinking", "thinking")?;
            ClaudeCodec
                .decode_reasoning_delta(content.clone())
                .map(|text| Some(chat_response::Payload::ReasoningDelta(text)))
        },
        "signature_delta" => {
            append_delta_field(placeholder, content, "signature", "signature")?;
            Ok(None)
        },
        "input_json_delta" => {
            merge_partial_json(placeholder, content)?;
            Ok(None)
        },
        "citations_delta" => {
            append_delta_field(placeholder, content, "citations", "citation")?;
            Ok(None)
        },
        _ => {
            warn!("unknown delta type {}.", content_type);
            Ok(None)
        },
    }
}

fn append_delta_field(
    acc: &mut Value,
    next: &Value,
    target_field: &str,
    source_field: &str,
) -> Result<()> {
    let source = match next.get(source_field) {
        Some(source) => source,
        None => {
            error!("missing source field {source_field} in delta json {next:?}");
            return Err(ProviderError::Other(format!(
                "missing source field {source_field}"
            )));
        },
    };
    let target = match acc.get_mut(target_field) {
        Some(target) => target,
        None => {
            error!("missing target field {target_field} in accumulated json {acc:?}");
            return Err(ProviderError::Other(format!(
                "missing target field {target_field}"
            )));
        },
    };

    match (target, source) {
        (Value::String(target), Value::String(source)) => target.push_str(source),
        (Value::Array(target), Value::Array(source)) => target.extend(source.iter().cloned()),
        (Value::Array(target), Value::Object(_)) => target.push(source.clone()),
        (target, source) => {
            error!(
                "unexpected delta field types for {target_field}: target={target:?}, source={source:?}"
            );
            return Err(ProviderError::Other(format!(
                "invalid delta field type for {target_field}"
            )));
        },
    }

    Ok(())
}

fn merge_partial_json(acc: &mut Value, next: &Value) -> Result<()> {
    let Some(input) = acc.get_mut("input") else {
        error!("missing input block from accumulate json {:?}", acc);
        return Err(ProviderError::Other("missing input block".into()));
    };

    let partial_json = next
        .get("partial_json")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            error!("missing partial json field in delta json {:?}", next);
            ProviderError::Other("missing partial json field in delta".into())
        })?;

    match input {
        Value::String(input) => input.push_str(partial_json),
        Value::Object(map) if map.is_empty() => {
            *input = Value::String(partial_json.to_string());
        },
        other => {
            error!(
                "unexpected input block for partial json accumulation {:?}",
                other
            );
            return Err(ProviderError::Other(
                "invalid input block for partial json accumulation".into(),
            ));
        },
    }

    Ok(())
}

fn finalize_block_content(placeholder: Option<BlockState>) -> Result<Option<ConversationItem>> {
    match placeholder {
        Some(BlockState::Supported(value)) => ClaudeCodec.decode_output_item(value).map(Some),
        Some(BlockState::Ignored) => Ok(None),
        None => {
            error!("no placeholder value exists. This indicates a bug.");
            Err(ProviderError::Other(
                "invalid state during response parsing".into(),
            ))
        },
    }
}

/// `message_delta` carries the reason the turn ended. Anything other than the
/// model finishing on its own is an error, so a reply that was cut short is
/// not reported as a completed one.
/// https://platform.claude.com/docs/en/build-with-claude/handling-stop-reasons
fn parse_message_delta(data: &Value) -> Result<()> {
    match data.pointer("/delta/stop_reason").and_then(Value::as_str) {
        None | Some("end_turn" | "tool_use" | "stop_sequence") => Ok(()),
        Some(other) => Err(ProviderError::Other(format!(
            "model stopped early: {other}"
        ))),
    }
}

/// https://platform.claude.com/docs/en/build-with-claude/streaming#error-events
pub(super) fn parse_stream_error(data: &str) -> ProviderError {
    let message = serde_json::from_str::<Value>(data)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| format!("claude messages stream error: {data}"));
    error!("{} - {}", message, data);
    ProviderError::Other(message)
}

pub(super) enum ClaudeAuth<'a> {
    ApiKey(&'a str),
    AccessToken(&'a str),
}

pub(super) async fn fetch_models(
    request: &reqwest::Client,
    auth: ClaudeAuth<'_>,
) -> Result<Vec<Model>> {
    let request = request
        .get(MODELS_URL)
        .header("anthropic-version", "2023-06-01");
    let request = match auth {
        ClaudeAuth::ApiKey(api_key) => request.header("x-api-key", api_key),
        ClaudeAuth::AccessToken(access_token) => request.bearer_auth(access_token),
    };

    let response = request.send().await?;
    if response.status().is_success() {
        let payload: Value = response.json().await?;
        Ok(parse_model_response(payload))
    } else {
        let error = response.text().await?;
        Err(parse_stream_error(&error))
    }
}

fn parse_model_response(data: Value) -> Vec<Model> {
    data.get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            // filter all models do not support effort
            if !item
                .pointer("/capabilities/effort/supported")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return None;
            }

            // filter all models do not support image
            if !item
                .pointer("/capabilities/image_input/supported")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return None;
            }

            // filter all models do not support adaptive thinking
            if !item
                .pointer("/capabilities/thinking/types/adaptive/supported")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return None;
            }

            let id = item.get("id").and_then(Value::as_str)?;
            let name = item.get("display_name").and_then(Value::as_str)?;
            let effort = item.pointer("/capabilities/effort")?;
            let supported_reasoning_efforts = EFFORT_ORDER
                .iter()
                .filter(|effort_name| {
                    effort
                        .pointer(&format!("/{effort_name}/supported"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                })
                .map(|effort| effort.to_string())
                .collect::<Vec<_>>();
            let default_reasoning_effort = supported_reasoning_efforts
                .get(1)
                .or_else(|| supported_reasoning_efforts.first())
                .cloned()?;

            Some(Model {
                id: id.to_string(),
                name: name.to_string(),
                provider: PROVIDER_ID.to_string(),
                default_reasoning_effort,
                supported_reasoning_efforts,
            })
        })
        .collect::<Vec<_>>()
}

#[cfg(test)]
mod build_request_body_tests {
    use paloma_provider_protocol::v1::{
        ChatRequestMessage, ConversationMessage, MessageContentItem, Reasoning, SummaryItem,
        conversation_item::Item,
    };

    use super::*;

    fn request() -> ChatRequest {
        ChatRequest {
            session_id: "session".into(),
            instruction: "example instruction".into(),
            model: "claude-sonnet-4-6".into(),
            effort: "medium".into(),
            messages: vec![],
            tools: vec![],
        }
    }

    fn reasoning_message(provider: &str, backend: &str) -> ChatRequestMessage {
        ChatRequestMessage {
            provider_id: provider.into(),
            backend_id: backend.into(),
            item: Some(ConversationItem {
                item: Some(Item::Reasoning(Reasoning {
                    reasoning: vec![SummaryItem {
                        content: "ABC".into(),
                        provider_meta: Default::default(),
                    }],
                    provider_meta: [("A".to_string(), serde_json::json!("B").to_string())].into(),
                })),
            }),
        }
    }

    fn text_message(provider: &str, backend: &str) -> ChatRequestMessage {
        ChatRequestMessage {
            provider_id: provider.into(),
            backend_id: backend.into(),
            item: Some(ConversationItem {
                item: Some(Item::Message(ConversationMessage {
                    message: vec![MessageContentItem {
                        content: "ABC".into(),
                        provider_meta: Default::default(),
                    }],
                    provider_meta: [("A".to_string(), serde_json::json!("B").to_string())].into(),
                })),
            }),
        }
    }

    #[test]
    fn claude_code_prepends_claude_code_system_prompt() {
        let body = build_request_body(&request(), backend_id::CLAUDE_CODE.into());

        assert_eq!(
            body.pointer("/system/0/text").and_then(Value::as_str),
            Some(CLAUDE_CODE_SYSTEM_PROMPT)
        );
        assert_eq!(
            body.pointer("/system/1/text").and_then(Value::as_str),
            Some("example instruction")
        );
    }

    #[test]
    fn anthropic_does_not_prepend_claude_code_system_prompt() {
        let body = build_request_body(&request(), backend_id::ANTHROPIC_API.into());

        assert_eq!(
            body.pointer("/system/0/text").and_then(Value::as_str),
            Some("example instruction")
        );
        assert_ne!(
            body.pointer("/system/0/text").and_then(Value::as_str),
            Some(CLAUDE_CODE_SYSTEM_PROMPT)
        );
    }

    #[test]
    fn requests_adaptive_thinking_with_full_output_budget() {
        let body = build_request_body(&request(), backend_id::CLAUDE_CODE.into());

        assert_eq!(
            body.get("thinking"),
            Some(&serde_json::json!({ "type": "adaptive" }))
        );
        assert_eq!(
            body.get("max_tokens").and_then(Value::as_u64),
            Some(128_000)
        );
    }

    #[test]
    fn replays_anthropic_family_metadata_and_drops_foreign_provider_blocks() {
        let mut request = request();
        request.messages = vec![
            reasoning_message(PROVIDER_ID, backend_id::CLAUDE_CODE),
            reasoning_message(PROVIDER_ID, backend_id::ANTHROPIC_API),
            reasoning_message("OpenAI", "Codex"),
            text_message("OpenAI", "Codex"),
        ];

        let body = build_request_body(&request, backend_id::CLAUDE_CODE.into());
        let messages = body.get("messages").and_then(Value::as_array).unwrap();

        assert_eq!(messages.len(), 3);
        for message in &messages[..2] {
            assert_eq!(
                message.pointer("/content/0"),
                Some(&serde_json::json!({
                    "type": "thinking",
                    "thinking": "ABC",
                    "A": "B"
                }))
            );
        }

        assert_eq!(
            messages[2].pointer("/content/0"),
            Some(&serde_json::json!({
                "type": "text",
                "text": "ABC"
            }))
        );
    }
}

#[cfg(test)]
mod parse_model_response_tests {
    use super::*;

    fn payload() -> Value {
        serde_json::from_str(
            r#"{
              "data": [
                {
                  "type": "model",
                  "id": "claude-fable-5",
                  "display_name": "Claude Fable 5",
                  "created_at": "2026-06-07T00:00:00Z",
                  "max_input_tokens": 1000000,
                  "max_tokens": 128000,
                  "capabilities": {
                    "batch": { "supported": true },
                    "citations": { "supported": true },
                    "code_execution": { "supported": true },
                    "context_management": {
                      "supported": true,
                      "clear_tool_uses_20250919": { "supported": true },
                      "clear_thinking_20251015": { "supported": true },
                      "compact_20260112": { "supported": true }
                    },
                    "effort": {
                      "supported": true,
                      "low": { "supported": true },
                      "medium": { "supported": true },
                      "high": { "supported": true },
                      "xhigh": { "supported": true },
                      "max": { "supported": true }
                    },
                    "image_input": { "supported": true },
                    "pdf_input": { "supported": true },
                    "structured_outputs": { "supported": true },
                    "thinking": {
                      "supported": true,
                      "types": {
                        "enabled": { "supported": false },
                        "adaptive": { "supported": true }
                      }
                    }
                  }
                },
                {
                  "type": "model",
                  "id": "claude-opus-4-8",
                  "display_name": "Claude Opus 4.8",
                  "created_at": "2026-05-28T00:00:00Z",
                  "max_input_tokens": 1000000,
                  "max_tokens": 128000,
                  "capabilities": {
                    "batch": { "supported": true },
                    "citations": { "supported": true },
                    "code_execution": { "supported": true },
                    "context_management": {
                      "supported": true,
                      "clear_tool_uses_20250919": { "supported": true },
                      "clear_thinking_20251015": { "supported": true },
                      "compact_20260112": { "supported": true }
                    },
                    "effort": {
                      "supported": true,
                      "low": { "supported": true },
                      "medium": { "supported": true },
                      "high": { "supported": true },
                      "xhigh": { "supported": true },
                      "max": { "supported": true }
                    },
                    "image_input": { "supported": true },
                    "pdf_input": { "supported": true },
                    "structured_outputs": { "supported": true },
                    "thinking": {
                      "supported": true,
                      "types": {
                        "enabled": { "supported": false },
                        "adaptive": { "supported": true }
                      }
                    }
                  }
                },
                {
                  "type": "model",
                  "id": "claude-opus-4-7",
                  "display_name": "Claude Opus 4.7",
                  "created_at": "2026-04-14T00:00:00Z",
                  "max_input_tokens": 1000000,
                  "max_tokens": 128000,
                  "capabilities": {
                    "batch": { "supported": true },
                    "citations": { "supported": true },
                    "code_execution": { "supported": true },
                    "context_management": {
                      "supported": true,
                      "clear_tool_uses_20250919": { "supported": true },
                      "clear_thinking_20251015": { "supported": true },
                      "compact_20260112": { "supported": true }
                    },
                    "effort": {
                      "supported": true,
                      "low": { "supported": true },
                      "medium": { "supported": true },
                      "high": { "supported": true },
                      "xhigh": { "supported": true },
                      "max": { "supported": true }
                    },
                    "image_input": { "supported": true },
                    "pdf_input": { "supported": true },
                    "structured_outputs": { "supported": true },
                    "thinking": {
                      "supported": true,
                      "types": {
                        "enabled": { "supported": false },
                        "adaptive": { "supported": true }
                      }
                    }
                  }
                },
                {
                  "type": "model",
                  "id": "claude-sonnet-4-6",
                  "display_name": "Claude Sonnet 4.6",
                  "created_at": "2026-02-17T00:00:00Z",
                  "max_input_tokens": 1000000,
                  "max_tokens": 128000,
                  "capabilities": {
                    "batch": { "supported": true },
                    "citations": { "supported": true },
                    "code_execution": { "supported": true },
                    "context_management": {
                      "supported": true,
                      "clear_tool_uses_20250919": { "supported": true },
                      "clear_thinking_20251015": { "supported": true },
                      "compact_20260112": { "supported": true }
                    },
                    "effort": {
                      "supported": true,
                      "low": { "supported": true },
                      "medium": { "supported": true },
                      "high": { "supported": true },
                      "xhigh": { "supported": false },
                      "max": { "supported": true }
                    },
                    "image_input": { "supported": true },
                    "pdf_input": { "supported": true },
                    "structured_outputs": { "supported": true },
                    "thinking": {
                      "supported": true,
                      "types": {
                        "enabled": { "supported": true },
                        "adaptive": { "supported": true }
                      }
                    }
                  }
                },
                {
                  "type": "model",
                  "id": "claude-opus-4-6",
                  "display_name": "Claude Opus 4.6",
                  "created_at": "2026-02-04T00:00:00Z",
                  "max_input_tokens": 1000000,
                  "max_tokens": 128000,
                  "capabilities": {
                    "batch": { "supported": true },
                    "citations": { "supported": true },
                    "code_execution": { "supported": true },
                    "context_management": {
                      "supported": true,
                      "clear_tool_uses_20250919": { "supported": true },
                      "clear_thinking_20251015": { "supported": true },
                      "compact_20260112": { "supported": true }
                    },
                    "effort": {
                      "supported": true,
                      "low": { "supported": true },
                      "medium": { "supported": true },
                      "high": { "supported": true },
                      "xhigh": { "supported": false },
                      "max": { "supported": true }
                    },
                    "image_input": { "supported": true },
                    "pdf_input": { "supported": true },
                    "structured_outputs": { "supported": true },
                    "thinking": {
                      "supported": true,
                      "types": {
                        "enabled": { "supported": true },
                        "adaptive": { "supported": true }
                      }
                    }
                  }
                },
                {
                  "type": "model",
                  "id": "claude-opus-4-5-20251101",
                  "display_name": "Claude Opus 4.5",
                  "created_at": "2025-11-24T00:00:00Z",
                  "max_input_tokens": 200000,
                  "max_tokens": 64000,
                  "capabilities": {
                    "batch": { "supported": true },
                    "citations": { "supported": true },
                    "code_execution": { "supported": true },
                    "context_management": {
                      "supported": true,
                      "clear_tool_uses_20250919": { "supported": true },
                      "clear_thinking_20251015": { "supported": true },
                      "compact_20260112": { "supported": false }
                    },
                    "effort": {
                      "supported": true,
                      "low": { "supported": true },
                      "medium": { "supported": true },
                      "high": { "supported": true },
                      "xhigh": { "supported": false },
                      "max": { "supported": false }
                    },
                    "image_input": { "supported": true },
                    "pdf_input": { "supported": true },
                    "structured_outputs": { "supported": true },
                    "thinking": {
                      "supported": true,
                      "types": {
                        "enabled": { "supported": true },
                        "adaptive": { "supported": false }
                      }
                    }
                  }
                },
                {
                  "type": "model",
                  "id": "claude-haiku-4-5-20251001",
                  "display_name": "Claude Haiku 4.5",
                  "created_at": "2025-10-15T00:00:00Z",
                  "max_input_tokens": 200000,
                  "max_tokens": 64000,
                  "capabilities": {
                    "batch": { "supported": true },
                    "citations": { "supported": true },
                    "code_execution": { "supported": false },
                    "context_management": {
                      "supported": true,
                      "clear_tool_uses_20250919": { "supported": true },
                      "clear_thinking_20251015": { "supported": true },
                      "compact_20260112": { "supported": false }
                    },
                    "effort": {
                      "supported": false,
                      "low": { "supported": false },
                      "medium": { "supported": false },
                      "high": { "supported": false },
                      "xhigh": { "supported": false },
                      "max": { "supported": false }
                    },
                    "image_input": { "supported": true },
                    "pdf_input": { "supported": true },
                    "structured_outputs": { "supported": true },
                    "thinking": {
                      "supported": true,
                      "types": {
                        "enabled": { "supported": true },
                        "adaptive": { "supported": false }
                      }
                    }
                  }
                },
                {
                  "type": "model",
                  "id": "claude-sonnet-4-5-20250929",
                  "display_name": "Claude Sonnet 4.5",
                  "created_at": "2025-09-29T00:00:00Z",
                  "max_input_tokens": 1000000,
                  "max_tokens": 64000,
                  "capabilities": {
                    "batch": { "supported": true },
                    "citations": { "supported": true },
                    "code_execution": { "supported": true },
                    "context_management": {
                      "supported": true,
                      "clear_tool_uses_20250919": { "supported": true },
                      "clear_thinking_20251015": { "supported": true },
                      "compact_20260112": { "supported": false }
                    },
                    "effort": {
                      "supported": false,
                      "low": { "supported": false },
                      "medium": { "supported": false },
                      "high": { "supported": false },
                      "xhigh": { "supported": false },
                      "max": { "supported": false }
                    },
                    "image_input": { "supported": true },
                    "pdf_input": { "supported": true },
                    "structured_outputs": { "supported": true },
                    "thinking": {
                      "supported": true,
                      "types": {
                        "enabled": { "supported": true },
                        "adaptive": { "supported": false }
                      }
                    }
                  }
                },
                {
                  "type": "model",
                  "id": "claude-opus-4-1-20250805",
                  "display_name": "Claude Opus 4.1",
                  "created_at": "2025-08-05T00:00:00Z",
                  "max_input_tokens": 200000,
                  "max_tokens": 32000,
                  "capabilities": {
                    "batch": { "supported": true },
                    "citations": { "supported": true },
                    "code_execution": { "supported": false },
                    "context_management": {
                      "supported": true,
                      "clear_tool_uses_20250919": { "supported": true },
                      "clear_thinking_20251015": { "supported": true },
                      "compact_20260112": { "supported": false }
                    },
                    "effort": {
                      "supported": false,
                      "low": { "supported": false },
                      "medium": { "supported": false },
                      "high": { "supported": false },
                      "xhigh": { "supported": false },
                      "max": { "supported": false }
                    },
                    "image_input": { "supported": true },
                    "pdf_input": { "supported": true },
                    "structured_outputs": { "supported": true },
                    "thinking": {
                      "supported": true,
                      "types": {
                        "enabled": { "supported": true },
                        "adaptive": { "supported": false }
                      }
                    }
                  }
                }
              ],
              "has_more": false,
              "first_id": "claude-fable-5",
              "last_id": "claude-opus-4-1-20250805"
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn parses_models_with_effort_and_adaptive_thinking_support() {
        let models = parse_model_response(payload());
        let ids = models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>();

        assert_eq!(
            ids,
            vec![
                "claude-fable-5",
                "claude-opus-4-8",
                "claude-opus-4-7",
                "claude-sonnet-4-6",
                "claude-opus-4-6",
            ]
        );
        assert_eq!(models[0].name, "Claude Fable 5");
    }

    #[test]
    fn parses_supported_efforts_from_capability_object() {
        let models = parse_model_response(payload());
        let sonnet = models
            .iter()
            .find(|model| model.id == "claude-sonnet-4-6")
            .unwrap();
        let mut efforts = sonnet.supported_reasoning_efforts.clone();

        efforts.sort();

        assert_eq!(efforts, vec!["high", "low", "max", "medium"]);
        assert!(
            !sonnet
                .supported_reasoning_efforts
                .iter()
                .any(|effort| effort == "xhigh")
        );
    }

    #[test]
    fn uses_medium_supported_effort_as_default() {
        let models = parse_model_response(payload());

        for model in models {
            assert_eq!(model.default_reasoning_effort, "medium");
        }
    }

    #[test]
    fn uses_first_supported_effort_as_default_when_only_one_exists() {
        let models = parse_model_response(serde_json::json!({
            "data": [
                {
                    "id": "claude-test",
                    "display_name": "Claude Test",
                    "capabilities": {
                        "image_input": { "supported": true },
                        "effort": {
                            "supported": true,
                            "low": { "supported": true },
                            "medium": { "supported": false }
                        },
                        "thinking": {
                            "types": {
                                "adaptive": { "supported": true }
                            }
                        }
                    }
                }
            ]
        }));

        assert_eq!(
            models,
            vec![Model {
                id: "claude-test".to_string(),
                name: "Claude Test".to_string(),
                provider: PROVIDER_ID.to_string(),
                default_reasoning_effort: "low".to_string(),
                supported_reasoning_efforts: vec!["low".to_string()],
            }]
        );
    }
}

#[cfg(test)]
mod parse_content_delta_tests {
    use super::*;

    fn json(data: &str) -> Value {
        serde_json::from_str(data).unwrap()
    }

    fn placeholder(data: &str) -> Option<BlockState> {
        Some(parse_content_start_event(&json(data)).unwrap())
    }

    fn apply_delta(
        placeholder: &mut Option<BlockState>,
        data: &str,
    ) -> Option<chat_response::Payload> {
        parse_content_delta(&json(data), backend_id::CLAUDE_CODE, placeholder).unwrap()
    }

    fn block_value(placeholder: Option<BlockState>) -> Value {
        match placeholder {
            Some(BlockState::Supported(value)) => value,
            other => panic!("expected supported block state, got {other:?}"),
        }
    }

    #[test]
    fn unsupported_content_block_is_ignored_until_stop() {
        let mut placeholder = placeholder(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"unknown_block","text":""}}"#,
        );
        assert!(matches!(placeholder, Some(BlockState::Ignored)));

        let event = apply_delta(
            &mut placeholder,
            &serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {
                    "type": "text_delta",
                    "text": "ignored"
                }
            })
            .to_string(),
        );

        assert!(event.is_none());
        assert!(finalize_block_content(placeholder).unwrap().is_none());
    }

    #[test]
    fn delta_without_placeholder_is_fatal() {
        let mut placeholder = None;

        let error = parse_content_delta(
            &serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {
                    "type": "unknown_delta",
                    "value": "ignored"
                }
            }),
            backend_id::CLAUDE_CODE,
            &mut placeholder,
        )
        .unwrap_err();

        assert!(matches!(error, ProviderError::Other(_)));
    }

    /// https://platform.claude.com/docs/en/build-with-claude/streaming#basic-streaming-request
    #[test]
    fn text_delta_accumulates_text_and_returns_delta_event() {
        let mut placeholder = placeholder(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        );
        let chunks = [
            "Okay",
            ",",
            " let",
            "'s",
            " check",
            " the",
            " weather",
            " for",
            " San",
            " Francisco",
            ",",
            " CA",
            ":",
        ];

        let mut rendered = String::new();
        for chunk in chunks {
            let event = apply_delta(
                &mut placeholder,
                &serde_json::json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {
                        "type": "text_delta",
                        "text": chunk
                    }
                })
                .to_string(),
            );
            let Some(chat_response::Payload::TextDelta(text)) = event else {
                panic!("expected text delta event");
            };
            rendered.push_str(&text.delta);
        }

        let block = block_value(placeholder);
        assert_eq!(
            rendered,
            "Okay, let's check the weather for San Francisco, CA:"
        );
        assert_eq!(
            block,
            serde_json::json!({
                "type": "text",
                "text": "Okay, let's check the weather for San Francisco, CA:",
                "citations": []
            })
        );
    }

    /// https://platform.claude.com/docs/en/build-with-claude/citations#streaming-support
    #[test]
    fn citations_delta_accumulates_single_citation_on_text_block() {
        let mut placeholder = placeholder(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        );

        let text_event = apply_delta(
            &mut placeholder,
            &serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {
                    "type": "text_delta",
                    "text": "the grass is green"
                }
            })
            .to_string(),
        );
        let Some(chat_response::Payload::TextDelta(text)) = text_event else {
            panic!("expected text delta event");
        };
        assert_eq!(text.delta, "the grass is green");

        let citation = serde_json::json!({
            "type": "char_location",
            "cited_text": "The grass is green.",
            "document_index": 0,
            "document_title": "Example Document",
            "start_char_index": 0,
            "end_char_index": 20
        });
        let citation_event = apply_delta(
            &mut placeholder,
            &serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {
                    "type": "citations_delta",
                    "citation": citation
                }
            })
            .to_string(),
        );

        assert!(citation_event.is_none());
        assert_eq!(
            block_value(placeholder),
            serde_json::json!({
                "type": "text",
                "text": "the grass is green",
                "citations": [
                    {
                        "type": "char_location",
                        "cited_text": "The grass is green.",
                        "document_index": 0,
                        "document_title": "Example Document",
                        "start_char_index": 0,
                        "end_char_index": 20
                    }
                ]
            })
        );
    }

    /// https://platform.claude.com/docs/en/build-with-claude/streaming#streaming-request-with-extended-thinking
    #[test]
    fn thinking_and_signature_delta_accumulate_thinking_block() {
        let mut placeholder = placeholder(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
        );
        let chunks = ["I need", " to check", " the weather"];

        let mut rendered = String::new();
        for chunk in chunks {
            let event = apply_delta(
                &mut placeholder,
                &serde_json::json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {
                        "type": "thinking_delta",
                        "thinking": chunk
                    }
                })
                .to_string(),
            );
            let Some(chat_response::Payload::ReasoningDelta(text)) = event else {
                panic!("expected reasoning summary delta event");
            };
            rendered.push_str(&text);
        }

        let event = apply_delta(
            &mut placeholder,
            &serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {
                    "type": "signature_delta",
                    "signature": "example_signature"
                }
            })
            .to_string(),
        );
        assert!(event.is_none());

        let block = block_value(placeholder);
        assert_eq!(rendered, "I need to check the weather");
        assert_eq!(
            block,
            serde_json::json!({
                "type": "thinking",
                "thinking": "I need to check the weather",
                "signature": "example_signature"
            })
        );
    }

    /// https://platform.claude.com/docs/en/build-with-claude/streaming#streaming-request-with-tool-use
    #[test]
    fn input_json_delta_accumulates_tool_use_partial_json() {
        let mut placeholder = placeholder(
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_01T1x1fJ34qAmk2tNTrN7Up6","name":"get_weather","input":{}}}"#,
        );
        let chunks = [
            "",
            r#"{"location":"#,
            r#" "San"#,
            " Francisc",
            "o,",
            r#" CA"}"#,
        ];

        for chunk in chunks {
            let event = apply_delta(
                &mut placeholder,
                &serde_json::json!({
                    "type": "content_block_delta",
                    "index": 1,
                    "delta": {
                        "type": "input_json_delta",
                        "partial_json": chunk
                    }
                })
                .to_string(),
            );
            assert!(event.is_none());
        }

        let block = block_value(placeholder);
        assert_eq!(
            block,
            serde_json::json!({
                "type": "tool_use",
                "id": "toolu_01T1x1fJ34qAmk2tNTrN7Up6",
                "name": "get_weather",
                "input": r#"{"location": "San Francisco, CA"}"#
            })
        );
    }

    #[test]
    fn input_json_delta_accumulates_server_tool_use_partial_json() {
        let mut placeholder = placeholder(
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"server_tool_use","id":"srvtoolu_014hJH82Qum7Td6UV8gDXThB","name":"web_search","input":{}}}"#,
        );
        let chunks = [
            "",
            r#"{"query"#,
            r#"":"#,
            r#" "weather"#,
            " NY",
            "C to",
            r#"day"}"#,
        ];

        for chunk in chunks {
            let event = apply_delta(
                &mut placeholder,
                &serde_json::json!({
                    "type": "content_block_delta",
                    "index": 1,
                    "delta": {
                        "type": "input_json_delta",
                        "partial_json": chunk
                    }
                })
                .to_string(),
            );
            assert!(event.is_none());
        }

        let block = block_value(placeholder);
        assert_eq!(
            block,
            serde_json::json!({
                "type": "server_tool_use",
                "id": "srvtoolu_014hJH82Qum7Td6UV8gDXThB",
                "name": "web_search",
                "input": r#"{"query": "weather NYC today"}"#
            })
        );
    }
}

#[cfg(test)]
mod parse_message_delta_tests {
    use super::*;

    /// https://platform.claude.com/docs/en/build-with-claude/streaming#event-types
    fn message_delta(stop_reason: Value) -> Value {
        serde_json::json!({
            "type": "message_delta",
            "delta": {
                "stop_reason": stop_reason,
                "stop_sequence": null
            },
            "usage": { "output_tokens": 15 }
        })
    }

    fn stop_error(reason: &str) -> String {
        match parse_message_delta(&message_delta(reason.into())) {
            Err(error) => error.to_string(),
            Ok(()) => panic!("stop reason {reason} should not complete the message"),
        }
    }

    #[test]
    fn finished_turn_stop_reasons_complete_the_message() {
        for reason in ["end_turn", "tool_use", "stop_sequence"] {
            assert!(
                parse_message_delta(&message_delta(reason.into())).is_ok(),
                "{reason}"
            );
        }
    }

    #[test]
    fn cut_short_stop_reasons_are_errors_naming_the_reason() {
        for reason in [
            "max_tokens",
            "refusal",
            "pause_turn",
            "model_context_window_exceeded",
        ] {
            assert_eq!(stop_error(reason), format!("model stopped early: {reason}"));
        }
    }

    #[test]
    fn unknown_stop_reason_is_an_error() {
        assert_eq!(
            stop_error("some_future_reason"),
            "model stopped early: some_future_reason"
        );
    }

    #[test]
    fn delta_without_stop_reason_is_not_an_error() {
        assert!(parse_message_delta(&message_delta(Value::Null)).is_ok());
        assert!(parse_message_delta(&serde_json::json!({ "type": "message_delta" })).is_ok());
    }
}

#[cfg(test)]
mod parse_stream_error_tests {
    use paloma_provider_base::ProviderError;

    use super::*;

    fn message(data: &str) -> String {
        match parse_stream_error(data) {
            ProviderError::Other(message) => message,
            other => panic!("expected ProviderError::Other, got {other:?}"),
        }
    }

    #[test]
    fn stream_error_extracts_nested_error_message() {
        let data = r#"{
          "type": "error",
          "error": {
            "type": "overloaded_error",
            "message": "Overloaded"
          }
        }"#;

        assert_eq!(message(data), "Overloaded");
    }

    #[test]
    fn malformed_json_falls_back_to_raw_payload() {
        assert_eq!(
            message("not json at all"),
            "claude messages stream error: not json at all"
        );
    }
}
