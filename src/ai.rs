//! Minimal OpenAI-compatible chat client with streaming and run metrics.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::asset::Asset;
use crate::config::AiCfg;
use crate::prompt::{self, PromptStats};

#[derive(Clone, Debug, Default)]
pub struct Usage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Completion {
    pub text: String,
    pub usage: Usage,
    pub latency_ms: u64,
    pub ttft_ms: Option<u64>,
}

#[derive(Debug)]
pub struct Outcome {
    pub prompt: String,
    pub stats: PromptStats,
    pub completion: Completion,
}

fn api_key(cfg: &AiCfg) -> Result<String> {
    let mut names = vec![cfg.api_key_env.as_str()];
    for name in ["ARSENAL_AI_API_KEY", "OPENROUTER_API_KEY", "OPENAI_API_KEY"] {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    for name in &names {
        if let Ok(value) = std::env::var(*name)
            && !value.trim().is_empty()
        {
            return Ok(value);
        }
    }
    bail!("no API key found; set one of: {}", names.join(", "))
}

fn endpoint(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    }
}

fn usage_from(value: &Value) -> Usage {
    let usage = value.get("usage").unwrap_or(&Value::Null);
    Usage {
        prompt_tokens: usage
            .get("prompt_tokens")
            .or_else(|| usage.get("input_tokens"))
            .and_then(Value::as_u64),
        completion_tokens: usage
            .get("completion_tokens")
            .or_else(|| usage.get("output_tokens"))
            .and_then(Value::as_u64),
        total_tokens: usage.get("total_tokens").and_then(Value::as_u64),
    }
}

fn merge_usage(target: &mut Usage, next: Usage) {
    if next.prompt_tokens.is_some() {
        target.prompt_tokens = next.prompt_tokens;
    }
    if next.completion_tokens.is_some() {
        target.completion_tokens = next.completion_tokens;
    }
    if next.total_tokens.is_some() {
        target.total_tokens = next.total_tokens;
    }
}

/// Run a test with the configured API key.
pub fn run(
    asset: &Asset,
    cfg: &AiCfg,
    model: &str,
    args: &BTreeMap<String, String>,
    message: &str,
    on_chunk: &mut dyn FnMut(&str),
) -> Result<Outcome> {
    let key = api_key(cfg)?;
    run_with_key(asset, cfg, model, args, message, &key, on_chunk)
}

/// Run a test with an explicit key (used by tests and MCP callers).
#[allow(clippy::too_many_arguments)]
pub fn run_with_key(
    asset: &Asset,
    cfg: &AiCfg,
    model: &str,
    args: &BTreeMap<String, String>,
    message: &str,
    key: &str,
    on_chunk: &mut dyn FnMut(&str),
) -> Result<Outcome> {
    if message.trim().is_empty() {
        bail!("message is empty");
    }
    let prompt = prompt::build(asset, args, cfg)?;
    let url = endpoint(&cfg.base_url);
    let mut body = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": prompt.system},
            {"role": "user", "content": message}
        ],
        "stream": true,
        "stream_options": {"include_usage": true}
    });
    if let Some(max_tokens) = cfg.max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    if let Some(temperature) = cfg.temperature {
        body["temperature"] = json!(temperature);
    }

    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(cfg.timeout_seconds))
        .build();
    let started = Instant::now();
    let response = match agent
        .post(&url)
        .set("Authorization", &format!("Bearer {key}"))
        .set("Content-Type", "application/json")
        .set("Accept", "text/event-stream")
        .set("X-Title", "Arsenal")
        .send_json(body)
    {
        Ok(response) => response,
        Err(ureq::Error::Status(status, response)) => {
            let body = response.into_string().unwrap_or_default();
            let body = body.trim();
            let body: String = body.chars().take(600).collect();
            bail!("AI provider returned HTTP {status}: {body}");
        }
        Err(error) => return Err(error).context("calling AI provider"),
    };

    let content_type = response
        .header("content-type")
        .unwrap_or("")
        .to_ascii_lowercase();

    let completion = if content_type.contains("application/json") {
        let value: Value = response.into_json().context("parsing JSON response")?;
        if let Some(error) = value.get("error").and_then(|error| error.get("message")) {
            bail!("AI provider error: {error}");
        }
        let text = value["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if text.is_empty() {
            bail!("AI provider returned an empty response");
        }
        on_chunk(&text);
        Completion {
            text,
            usage: usage_from(&value),
            latency_ms: started.elapsed().as_millis() as u64,
            ttft_ms: Some(started.elapsed().as_millis() as u64),
        }
    } else {
        parse_stream(BufReader::new(response.into_reader()), started, on_chunk)?
    };

    Ok(Outcome {
        prompt: prompt.system,
        stats: prompt.stats,
        completion,
    })
}

fn parse_stream<R: BufRead>(
    reader: R,
    started: Instant,
    on_chunk: &mut dyn FnMut(&str),
) -> Result<Completion> {
    let mut completion = Completion::default();
    let mut first_chunk = None;
    let mut finished = false;
    for line in reader.lines() {
        let line = line.context("reading AI stream")?;
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            finished = true;
            break;
        }
        let value: Value =
            serde_json::from_str(data).with_context(|| format!("invalid SSE frame: {data}"))?;
        if let Some(error) = value.get("error").and_then(|error| error.get("message")) {
            bail!("AI provider error: {error}");
        }
        if value["choices"][0]["finish_reason"].as_str().is_some() {
            finished = true;
        }
        merge_usage(&mut completion.usage, usage_from(&value));
        if let Some(text) = value["choices"][0]["delta"]["content"].as_str()
            && !text.is_empty()
        {
            if first_chunk.is_none() {
                first_chunk = Some(started.elapsed().as_millis() as u64);
            }
            completion.text.push_str(text);
            on_chunk(text);
        }
    }
    if completion.text.is_empty() {
        bail!("AI provider returned an empty response");
    }
    if !finished {
        bail!("AI stream ended before a completion marker");
    }
    completion.latency_ms = started.elapsed().as_millis() as u64;
    completion.ttft_ms = first_chunk;
    Ok(completion)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_streaming_sse_and_usage() {
        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\n\
data: [DONE]\n\n";
        let mut streamed = String::new();
        let completion = parse_stream(std::io::Cursor::new(body), Instant::now(), &mut |chunk| {
            streamed.push_str(chunk)
        })
        .unwrap();
        assert_eq!(completion.text, "Hello world");
        assert_eq!(completion.usage.total_tokens, Some(5));
        assert_eq!(streamed, "Hello world");
        assert!(completion.ttft_ms.is_some());
    }

    #[test]
    fn rejects_empty_streams() {
        let error =
            parse_stream(std::io::Cursor::new(""), Instant::now(), &mut |_| {}).unwrap_err();
        assert!(error.to_string().contains("empty"));
    }

    #[test]
    fn rejects_truncated_streams_without_completion() {
        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"PARTIAL\"}}]}\n\n";
        let error =
            parse_stream(std::io::Cursor::new(body), Instant::now(), &mut |_| {}).unwrap_err();
        assert!(error.to_string().contains("completion marker"), "{error:#}");
    }

    #[test]
    fn rejects_malformed_sse_frames() {
        let body = "data: {not json}\n\n";
        let error =
            parse_stream(std::io::Cursor::new(body), Instant::now(), &mut |_| {}).unwrap_err();
        assert!(error.to_string().contains("invalid SSE frame"), "{error:#}");
    }

    #[test]
    fn accepts_finish_reason_without_done() {
        let body =
            "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\n";
        let completion =
            parse_stream(std::io::Cursor::new(body), Instant::now(), &mut |_| {}).unwrap();
        assert_eq!(completion.text, "OK");
    }

    #[test]
    fn endpoint_accepts_full_urls() {
        assert_eq!(
            endpoint("https://example.test/v1/"),
            "https://example.test/v1/chat/completions"
        );
        assert_eq!(
            endpoint("https://example.test/v1/chat/completions"),
            "https://example.test/v1/chat/completions"
        );
    }
}
