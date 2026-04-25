use anyhow::{Context, Result};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, Mutex};

/// A unified LLM client that speaks OpenAI-compatible completions.
/// Routage exposes /v1/chat/completions, so this is the primary backend.
#[derive(Clone)]
pub struct LlmClient {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: Arc<Mutex<String>>,
}

impl LlmClient {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.into(),
            api_key,
            model: Arc::new(Mutex::new(model.into())),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn model_name(&self) -> String {
        self.model.lock().unwrap().clone()
    }

    pub fn set_model(&self, model: impl Into<String>) {
        *self.model.lock().unwrap() = model.into();
    }

    async fn stream_impl(
        &self,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<tokio::sync::mpsc::Receiver<StreamEvent>> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let req_body = CompletionRequest {
            model: self.model.lock().unwrap().clone(),
            messages: messages.to_vec(),
            tools: if tools.is_empty() {
                None
            } else {
                Some(tools.to_vec())
            },
            stream: Some(true),
        };

        let mut req = self.client.post(&url).json(&req_body.to_json());
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }

        let resp = req.send().await.context("LLM stream request failed")?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("LLM API error {status}: {text}");
        }

        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let bytes_stream = resp.bytes_stream();
        tokio::spawn(parse_sse_stream(bytes_stream, tx));
        Ok(rx)
    }

    #[allow(dead_code)]
    pub async fn complete(
        &self,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<CompletionResponse> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let req_body = CompletionRequest {
            model: self.model.lock().unwrap().clone(),
            messages: messages.to_vec(),
            tools: if tools.is_empty() {
                None
            } else {
                Some(tools.to_vec())
            },
            stream: Some(false),
        };

        let mut req = self.client.post(&url).json(&req_body.to_json());
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }

        let resp = req.send().await.context("LLM request failed")?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("LLM API error {status}: {text}");
        }

        let body: CompletionResponse = resp.json().await.context("failed to parse LLM response")?;
        Ok(body)
    }

    #[allow(dead_code)]
    pub async fn stream(
        &self,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<tokio::sync::mpsc::Receiver<StreamEvent>> {
        self.stream_impl(messages, tools).await
    }
}

fn find_sse_boundary(buf: &str) -> Option<usize> {
    let mut pos = None;
    if let Some(i) = buf.find("\r\n\r\n") {
        pos = Some(i);
    }
    if let Some(i) = buf.find("\n\n") {
        if pos.is_none_or(|p| i < p) {
            pos = Some(i);
        }
    }
    pos
}

async fn parse_sse_stream(
    mut stream: impl futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin,
    tx: tokio::sync::mpsc::Sender<StreamEvent>,
) {
    let mut buf = String::new();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(bytes) => {
                buf.push_str(&String::from_utf8_lossy(&bytes));
                // SSE events are separated by blank lines (\n\n or \r\n\r\n)
                while let Some(pos) = find_sse_boundary(&buf) {
                    let rest = buf.split_off(pos);
                    let _ = process_sse_event(&buf, &tx).await;
                    buf = rest;
                    // strip the separator
                    if buf.starts_with("\r\n\r\n") {
                        buf.drain(..4);
                    } else if buf.starts_with("\n\n") {
                        buf.drain(..2);
                    }
                }
            }
            Err(e) => {
                let _ = tx
                    .send(StreamEvent::Error {
                        message: e.to_string(),
                    })
                    .await;
                break;
            }
        }
    }
    let _ = tx.send(StreamEvent::Done).await;
}

async fn process_sse_event(data: &str, tx: &tokio::sync::mpsc::Sender<StreamEvent>) -> Result<()> {
    for line in data.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(":") {
            continue;
        }
        if let Some(json_str) = line.strip_prefix("data: ") {
            if json_str == "[DONE]" {
                let _ = tx.send(StreamEvent::Done).await;
                return Ok(());
            }
            let chunk: StreamChunk = serde_json::from_str(json_str)?;
            if let Some(delta) = chunk
                .choices
                .and_then(|c| c.into_iter().next())
                .and_then(|c| c.delta)
            {
                // Some reasoning models (e.g. Kimi K2.5 via Moonshot) put
                // their output in `reasoning_content` with an empty `content`.
                if let Some(content) = delta.content.filter(|s| !s.is_empty()) {
                    let _ = tx.send(StreamEvent::TextDelta { content }).await;
                } else if let Some(content) = delta.reasoning_content.filter(|s| !s.is_empty()) {
                    let _ = tx.send(StreamEvent::TextDelta { content }).await;
                }
                if let Some(tool_calls) = delta.tool_calls {
                    for tc in tool_calls {
                        let _ = tx.send(StreamEvent::ToolCallDelta { tool_call: tc }).await;
                    }
                }
            }
            if let Some(usage) = chunk.usage {
                let _ = tx
                    .send(StreamEvent::Usage {
                        prompt_tokens: usage.prompt_tokens,
                        completion_tokens: usage.completion_tokens,
                    })
                    .await;
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub mime_type: String,
    pub base64_data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "name")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub images: Vec<ImageAttachment>,
}

impl Message {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: Some(text.into()),
            tool_calls: None,
            tool_call_id: None,
            tool_name: None,
            images: Vec::new(),
        }
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: "assistant".into(),
            content: Some(text.into()),
            tool_calls: None,
            tool_call_id: None,
            tool_name: None,
            images: Vec::new(),
        }
    }

    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            content: Some(text.into()),
            tool_calls: None,
            tool_call_id: None,
            tool_name: None,
            images: Vec::new(),
        }
    }

    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: "tool".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
            tool_name: None,
            images: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tool {
    #[serde(rename = "type")]
    pub tool_type: String,
    pub function: FunctionTool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionTool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolCall {
    pub id: Option<String>,
    #[serde(rename = "type")]
    pub call_type: Option<String>,
    pub function: Option<FunctionCall>,
    pub index: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FunctionCall {
    pub name: Option<String>,
    pub arguments: String,
}

#[derive(Debug, Clone)]
struct CompletionRequest {
    model: String,
    messages: Vec<Message>,
    tools: Option<Vec<Tool>>,
    stream: Option<bool>,
}

impl CompletionRequest {
    fn to_json(&self) -> Value {
        let messages: Vec<Value> = self
            .messages
            .iter()
            .map(|m| {
                let mut obj = serde_json::Map::new();
                obj.insert("role".into(), Value::String(m.role.clone()));

                // Handle content: text-only vs text + images
                if m.images.is_empty() {
                    if let Some(content) = &m.content {
                        obj.insert("content".into(), Value::String(content.clone()));
                    }
                } else {
                    let mut blocks = Vec::new();
                    if let Some(content) = &m.content {
                        blocks.push(serde_json::json!({
                            "type": "text",
                            "text": content
                        }));
                    }
                    for img in &m.images {
                        blocks.push(serde_json::json!({
                            "type": "image_url",
                            "image_url": {
                                "url": format!("data:{};base64,{}", img.mime_type, img.base64_data)
                            }
                        }));
                    }
                    obj.insert("content".into(), Value::Array(blocks));
                }

                if let Some(tool_calls) = &m.tool_calls {
                    obj.insert(
                        "tool_calls".into(),
                        serde_json::to_value(tool_calls).unwrap(),
                    );
                }
                if let Some(tool_call_id) = &m.tool_call_id {
                    obj.insert("tool_call_id".into(), Value::String(tool_call_id.clone()));
                }
                if let Some(tool_name) = &m.tool_name {
                    obj.insert("name".into(), Value::String(tool_name.clone()));
                }
                Value::Object(obj)
            })
            .collect();

        let mut req = serde_json::Map::new();
        req.insert("model".into(), Value::String(self.model.clone()));
        req.insert("messages".into(), Value::Array(messages));
        if let Some(tools) = &self.tools {
            req.insert("tools".into(), serde_json::to_value(tools).unwrap());
        }
        if let Some(stream) = self.stream {
            req.insert("stream".into(), Value::Bool(stream));
        }
        Value::Object(req)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionResponse {
    pub id: Option<String>,
    pub choices: Vec<Choice>,
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Choice {
    pub message: Message,
    pub finish_reason: Option<String>,
    pub index: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StreamChunk {
    choices: Option<Vec<StreamChoice>>,
    usage: Option<Usage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StreamChoice {
    delta: Option<StreamDelta>,
    finish_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StreamDelta {
    content: Option<String>,
    /// Kimi K2.5 and other reasoning models emit thinking tokens here
    /// instead of (or in addition to) `content`.
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<String>,
}

#[async_trait::async_trait]
pub trait LlmBackend: Send + Sync {
    async fn stream(
        &self,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<tokio::sync::mpsc::Receiver<StreamEvent>>;
    fn base_url(&self) -> &str;
    fn model_name(&self) -> String;
    fn set_model(&self, model: String);
}

#[async_trait::async_trait]
impl LlmBackend for LlmClient {
    async fn stream(
        &self,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<tokio::sync::mpsc::Receiver<StreamEvent>> {
        self.stream_impl(messages, tools).await
    }
    fn base_url(&self) -> &str {
        LlmClient::base_url(self)
    }
    fn model_name(&self) -> String {
        LlmClient::model_name(self)
    }
    fn set_model(&self, model: String) {
        LlmClient::set_model(self, model);
    }
}

#[derive(Debug, Clone)]
pub enum StreamEvent {
    TextDelta {
        content: String,
    },
    ToolCallDelta {
        tool_call: ToolCall,
    },
    Usage {
        prompt_tokens: u64,
        completion_tokens: u64,
    },
    Error {
        message: String,
    },
    Done,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_message_user() {
        let m = Message::user("hello");
        assert_eq!(m.role, "user");
        assert_eq!(m.content, Some("hello".into()));
        assert!(m.images.is_empty());
    }

    #[test]
    fn test_completion_request_text_only() {
        let req = CompletionRequest {
            model: "gpt-4".into(),
            messages: vec![Message::user("hello")],
            tools: None,
            stream: None,
        };
        let json = req.to_json();
        assert_eq!(json["model"], "gpt-4");
        let msgs = json["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["content"], "hello");
    }

    #[test]
    fn test_completion_request_with_image() {
        let mut msg = Message::user("what is this?");
        msg.images.push(ImageAttachment {
            mime_type: "image/png".into(),
            base64_data: "abc123".into(),
        });
        let req = CompletionRequest {
            model: "gpt-4".into(),
            messages: vec![msg],
            tools: None,
            stream: None,
        };
        let json = req.to_json();
        let content = json["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "image_url");
        assert!(content[1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .contains("data:image/png;base64,abc123"));
    }
}
