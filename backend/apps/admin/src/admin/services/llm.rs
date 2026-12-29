//! The LLM adapter — the OpenAI-compatible HTTP face (/chat/completions +
//! /embeddings) via plain reqwest; the provider row carries base_url (cloud)
//! or local_host+port (local) and the decrypted api_key. Same semantics as
//! the reference go-openai SDK calls: a non-200 reads the first 512 bytes
//! of body into the error, timeouts follow provider.timeout_seconds
//! (default 60), and the usage's prompt/completion tokens return to the
//! caller for booking.

use crate::admin::data::sys_ai_providers::Model as ProviderRow;

pub struct ChatMessage {
    pub role: &'static str, // system | user | assistant
    pub content: String,
}

pub struct ChatResult {
    pub content: String,
    pub model: String,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub duration_ms: u32,
}

fn base_of(row: &ProviderRow) -> String {
    if let Some(url) = row
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return url.trim_end_matches('/').to_string();
    }
    // Local models (Ollama et al): http://host:port
    format!(
        "http://{}:{}",
        row.local_host.as_deref().unwrap_or("127.0.0.1"),
        row.local_port.unwrap_or(11434)
    )
}

fn api_key_of(row: &ProviderRow) -> String {
    row.api_key
        .as_deref()
        .map(crate::admin::crypto::decrypt_if_needed)
        .transpose()
        .unwrap_or(None)
        .unwrap_or_default()
}

fn client(row: &ProviderRow) -> reqwest::Client {
    let timeout =
        std::time::Duration::from_secs(row.timeout_seconds.unwrap_or(60).clamp(1, 600) as u64);
    reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .unwrap_or_default()
}

/// OpenAI-compatible /chat/completions (non-streaming; no SSE need on this service face).
pub async fn chat_completion(
    row: &ProviderRow,
    messages: Vec<ChatMessage>,
) -> Result<ChatResult, String> {
    let url = format!("{}/chat/completions", base_of(row));
    let body = serde_json::json!({
        "model": row.model_name.clone().unwrap_or_default(),
        "messages": messages
            .iter()
            .map(|m| serde_json::json!({"role": m.role, "content": m.content}))
            .collect::<Vec<_>>(),
    });
    let started = std::time::Instant::now();
    let mut req = client(row).post(&url).json(&body);
    let key = api_key_of(row);
    if !key.is_empty() {
        req = req.bearer_auth(&key);
    }
    if let Some(org) = row.organization.as_deref().filter(|s| !s.is_empty()) {
        req = req.header("OpenAI-Organization", org);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("llm chat request: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let head = resp.text().await.unwrap_or_default();
        let head: String = head.chars().take(512).collect();
        return Err(format!("llm chat returned {status}: {head}"));
    }
    #[derive(serde::Deserialize)]
    struct Choice {
        message: ChoiceMessage,
    }
    #[derive(serde::Deserialize)]
    struct ChoiceMessage {
        content: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Usage {
        #[serde(default)]
        prompt_tokens: u32,
        #[serde(default)]
        completion_tokens: u32,
    }
    #[derive(serde::Deserialize)]
    struct ChatResp {
        model: Option<String>,
        choices: Vec<Choice>,
        usage: Option<Usage>,
    }
    let parsed: ChatResp = resp
        .json()
        .await
        .map_err(|e| format!("llm chat decode: {e}"))?;
    // An empty choices array is a provider failure, not an empty reply —
    // surface it instead of echoing a blank message downstream.
    if parsed.choices.is_empty() {
        return Err("llm chat returned empty choices".into());
    }
    let content = parsed
        .choices
        .first()
        .and_then(|c| c.message.content.clone())
        .unwrap_or_default();
    let (pt, ct) = parsed
        .usage
        .map(|u| (u.prompt_tokens, u.completion_tokens))
        .unwrap_or((0, 0));
    Ok(ChatResult {
        content,
        model: parsed
            .model
            .unwrap_or_else(|| row.model_name.clone().unwrap_or_default()),
        prompt_tokens: pt,
        completion_tokens: ct,
        duration_ms: started.elapsed().as_millis() as u32,
    })
}

/// The monthly AI_TOKENS quota gate (the checkAiTokenQuota semantics,
/// shared by chat/content/generate): the platform tenant (0) is unlimited;
/// a plan without the AI_TOKENS dimension is unlimited; the month's
/// accumulated tokens ≥ the ceiling denies. The month starts in the local
/// timezone (the ledger month_summary's same doctrine).
pub async fn check_token_quota(
    db: &sea_orm::DatabaseConnection,
    tenant_id: i64,
) -> Result<(), crate::admin::state::StatusError> {
    use chrono::Datelike as _;
    if tenant_id == 0 {
        return Ok(()); // platform users unlimited (operator-side own use)
    }
    let repo = crate::admin::data::repos::AiUsageLogRepo::new(db);
    let Some(limit) = repo.tenant_token_quota_limit(tenant_id).await? else {
        return Ok(());
    };
    if limit <= 0 {
        return Ok(());
    }
    let month_start = crate::admin::data::now()
        .date_naive()
        .with_day(1)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|dt| dt.and_utc().fixed_offset())
        .unwrap_or_else(crate::admin::data::now);
    let used = repo
        .sum_tokens_by_tenant_since(tenant_id, month_start)
        .await?;
    if used >= limit as u32 {
        return Err(crate::admin::state::status_error(
            "BAD_REQUEST",
            "ai token quota exceeded for this month",
        ));
    }
    Ok(())
}

/// OpenAI-compatible /embeddings: batch vectorization (shared by knowledge
/// ingestion and query retrieval; the RAG channel joins pgvector in 3.10c —
/// this piece lands the adapter face first).
#[allow(dead_code)]
pub async fn embeddings(
    row: &ProviderRow,
    model: &str,
    inputs: Vec<String>,
) -> Result<Vec<Vec<f32>>, String> {
    let url = format!("{}/embeddings", base_of(row));
    let body = serde_json::json!({ "model": model, "input": inputs });
    let mut req = client(row).post(&url).json(&body);
    let key = api_key_of(row);
    if !key.is_empty() {
        req = req.bearer_auth(&key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("llm embeddings request: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let head = resp.text().await.unwrap_or_default();
        let head: String = head.chars().take(512).collect();
        return Err(format!("llm embeddings returned {status}: {head}"));
    }
    #[derive(serde::Deserialize)]
    struct Item {
        embedding: Vec<f32>,
    }
    #[derive(serde::Deserialize)]
    struct EmbedResp {
        data: Vec<Item>,
    }
    let parsed: EmbedResp = resp
        .json()
        .await
        .map_err(|e| format!("llm embeddings decode: {e}"))?;
    Ok(parsed.data.into_iter().map(|d| d.embedding).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(base: Option<&str>, host: Option<&str>, port: Option<i32>) -> ProviderRow {
        ProviderRow {
            id: 1,
            tenant_id: Some(0),
            name: Some("t".into()),
            model_type: Some("OPENAI_COMPATIBLE".into()),
            model_name: Some("gpt-x".into()),
            base_url: base.map(|s| s.into()),
            organization: None,
            api_key: None,
            api_key_hint: None,
            local_host: host.map(|s| s.into()),
            local_port: port,
            timeout_seconds: None,
            system_prompt: None,
            is_default: Some(false),
            remark: None,
            is_enabled: Some(true),
            created_by: None,
            updated_by: None,
            deleted_by: None,
            created_at: None,
            updated_at: None,
            deleted_at: None,
        }
    }

    #[test]
    fn base_url_prefers_cloud_then_local_fallback() {
        assert_eq!(
            base_of(&provider(Some("https://api.x.com/v1/"), None, None)),
            "https://api.x.com/v1"
        );
        assert_eq!(
            base_of(&provider(None, Some("10.0.0.8"), Some(11434))),
            "http://10.0.0.8:11434"
        );
        assert_eq!(
            base_of(&provider(None, None, None)),
            "http://127.0.0.1:11434"
        );
    }
}
