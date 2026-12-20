//! FastFlowLM bindings share a process and admission budget but not an upstream model tag.
use super::{
    fetch_target_json, Bytes, HeaderMap, HeaderValue, ModelWorkload, ProxyConfig,
    ResolvedProxyTarget,
};
use serde_json::{json, Value};

pub(super) fn bind(
    target: &mut ResolvedProxyTarget,
    role: &str,
    endpoint: Option<ModelWorkload>,
) -> bool {
    let Some(config) = &target.flm else {
        return role.is_empty();
    };
    let f = &config.fastflowlm;
    let selected = match role {
        "" if f.primary_role == "local" => "chat",
        "" if f.primary_role == "on_demand" && f.auto_model => "auto",
        "" => &f.primary_role,
        r => r,
    };
    let (tag, workload) = match selected {
        "chat" if f.primary_role == "local" => (":local", ModelWorkload::Inference),
        "chat" if f.primary_role == "chat" => (f.primary_tag.as_str(), ModelWorkload::Inference),
        "auto" if f.auto_model && !f.auto_models.is_empty() => ("auto", ModelWorkload::Inference),
        "decision" => (f.decision.as_str(), ModelWorkload::Inference),
        "asr" => (f.asr.as_str(), ModelWorkload::Inference),
        "embedding" if f.primary_role == "embedding" => {
            (f.primary_tag.as_str(), ModelWorkload::Embedding)
        }
        "embedding" => (f.embed.as_str(), ModelWorkload::Embedding),
        "rerank" if f.primary_role == "rerank" => (f.primary_tag.as_str(), ModelWorkload::Reranker),
        _ => return false,
    };
    if tag.is_empty() || endpoint.is_some_and(|wanted| workload != wanted) {
        return false;
    }
    target.flm_role = selected.to_owned();
    target.upstream_model_id = tag.to_string();
    target.workload = workload;
    true
}

pub(super) fn supports(target: &ResolvedProxyTarget, path: &str) -> bool {
    let role = target.flm_role.as_str();
    let flm = target.flm.is_some();
    match path {
        "/v1/audio/transcriptions" => flm && role == "asr",
        "/v1/systemone" | "/v1/decisions" => flm && role == "decision",
        "/v1/route" => flm && role == "auto",
        _ if !flm => true,
        "/v1/chat/completions" => matches!(role, "chat" | "auto"),
        "/v1/messages" | "/v1/responses" | "/v1/completions" => role == "chat",
        "/v1/embeddings" | "/embedding" | "/embeddings" => role == "embedding",
        "/v1/rerank" | "/rerank" | "/v1/reranking" | "/reranking" => role == "rerank",
        _ => false,
    }
}

pub(super) async fn resolve_live(
    target: &mut ResolvedProxyTarget,
    proxy: &ProxyConfig,
) -> Result<(), String> {
    let Some(config) = &target.flm else {
        return Ok(());
    };
    let ps = fetch_target_json(target, "/api/ps", proxy).await?;
    let actual = match target.flm_role.as_str() {
        "chat" if config.fastflowlm.primary_role == "local" => {
            let tag = ps["models"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m["name"].as_str())
                .find(|n| n.ends_with(":local"))
                .ok_or("Local model not ready")?;
            target.upstream_model_id = tag.to_owned();
            true
        }
        "chat" => {
            ps["models"]
                .as_array()
                .is_some_and(|a| a.iter().any(|m| m["name"] == target.upstream_model_id))
                || config.fastflowlm.auto_model
        }
        "auto" => ps["slots"]["auto"] == true,
        role => crate::flm_status::role_ready(
            &ps,
            config,
            if role == "embedding" { "embed" } else { role },
        ),
    };
    if !actual {
        return Err("FastFlowLM role is not ready or has changed".into());
    }
    Ok(())
}

pub(super) fn json_body(body: &Bytes, target: &ResolvedProxyTarget) -> Result<Bytes, String> {
    let mut obj: Value = serde_json::from_slice(body).map_err(|_| "Invalid JSON request")?;
    let fields = obj.as_object_mut().ok_or("Expected JSON object")?;
    if [
        "backend",
        "flm_backend",
        "model_dir",
        "model_path",
        "model_extension",
        "auto_models",
    ]
    .iter()
    .any(|k| fields.contains_key(*k))
    {
        return Err("Engine overrides are unavailable through the router".into());
    }
    if target.flm_role == "decision" {
        fields.remove("model");
    } else {
        fields.insert("model".into(), json!(target.upstream_model_id));
    }
    serde_json::to_vec(&obj)
        .map(Bytes::from)
        .map_err(|e| e.to_string())
}

/// Route diagnostics never expose the engine's private candidate catalog.
pub(super) fn public_preview(body: &[u8], alias: &str) -> Bytes {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let count = value["candidates"].as_array().map(Vec::len);
    Bytes::from(json!({"model":alias,"rule":value["rule"],"candidate_count":count}).to_string())
}

pub(super) struct AudioForm {
    fields: Vec<(String, Bytes)>,
    filename: String,
    pub model: String,
    pub streaming: bool,
}

impl AudioForm {
    pub async fn parse(headers: &HeaderMap, body: Bytes) -> Result<Self, String> {
        let mime = headers
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .ok_or("Missing multipart content type")?;
        let boundary = multer::parse_boundary(mime).map_err(|_| "Expected multipart/form-data")?;
        let stream = futures_util::stream::once(async move { Ok::<_, std::io::Error>(body) });
        let mut multipart = multer::Multipart::new(stream, boundary);
        let mut form = Self {
            fields: vec![],
            filename: String::new(),
            model: String::new(),
            streaming: false,
        };
        let mut keys = std::collections::HashSet::new();
        while let Some(field) = multipart
            .next_field()
            .await
            .map_err(|_| "Invalid multipart field")?
        {
            let key = field.name().ok_or("Missing multipart name")?.to_owned();
            if !keys.insert(key.clone()) {
                return Err("Duplicate multipart field".into());
            }
            match key.as_str() {
                "file" => {
                    let ext = field
                        .file_name()
                        .and_then(|s| s.rsplit_once('.'))
                        .map(|(_, ext)| ext.to_ascii_lowercase())
                        .unwrap_or_default();
                    if !matches!(
                        ext.as_str(),
                        "wav" | "mp3" | "mp4" | "m4a" | "flac" | "ogg" | "opus" | "webm"
                    ) {
                        return Err("Unsupported audio format".into());
                    }
                    form.filename = format!("audio.{ext}");
                }
                "model" | "language" | "response_format" | "prompt" | "stream" | "temperature"
                | "chunk_ms" | "lookahead_ms" | "unfixed" | "max_tokens" => {}
                _ => return Err("Unsupported multipart field".into()),
            }
            let data = field.bytes().await.map_err(|_| "Invalid multipart data")?;
            if key != "file" && data.len() > 65536 {
                return Err("Audio metadata too large".into());
            }
            if key == "file" && (data.is_empty() || data.len() > 25 * 1024 * 1024) {
                return Err("Audio must be 1 byte to 25 MiB".into());
            }
            if key == "model" {
                form.model = std::str::from_utf8(&data)
                    .map_err(|_| "Invalid model name")?
                    .trim()
                    .to_owned();
                continue;
            }
            if key == "stream" {
                form.streaming = matches!(data.as_ref(), b"true" | b"1");
            }
            form.fields.push((key, data));
        }
        if form.filename.is_empty()
            || form.model.is_empty()
            || form.model.len() > super::MAX_PROXY_MODEL_SELECTOR_BYTES
        {
            return Err("Audio file and explicit public model are required".into());
        }
        Ok(form)
    }
    pub fn encode(self, tag: &str, headers: &mut HeaderMap) -> Bytes {
        let boundary = format!("flm-{}", uuid::Uuid::new_v4().simple());
        let mut out = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{tag}\r\n"
        )
        .into_bytes();
        for (name, part) in self.fields {
            let file = if name == "file" {
                format!(
                    "; filename=\"{}\"\r\nContent-Type: application/octet-stream",
                    self.filename
                )
            } else {
                String::new()
            };
            out.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"{file}\r\n\r\n"
                )
                .as_bytes(),
            );
            out.extend_from_slice(&part);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        headers.remove("content-length");
        headers.insert(
            "content-type",
            HeaderValue::from_str(&format!("multipart/form-data; boundary={boundary}")).unwrap(),
        );
        Bytes::from(out)
    }
}
