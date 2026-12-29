use crate::models::{GgufMetadataSummary, ModelCapabilities};
use crate::vector_policy::{classify_model_workload, ModelWorkload};
use std::io::{BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub(crate) mod gguf_layout;
use gguf_layout::GgufLayout;

const MAX_GGUF_STRING_BYTES: u64 = 10_000_000;
const MAX_GGUF_ARRAY_ITEMS: u64 = 10_000_000;
const MAX_GGUF_METADATA_ITEMS: u64 = 65_536;
const MAX_GGUF_STRING_ITEMS: u64 = 65_536;
const MAX_GGUF_SKIPPED_STRING_ITEMS: u64 = 1_000_000;
const MAX_GGUF_TOTAL_STRING_BYTES: u64 = 16 * 1024 * 1024;
const MAX_GGUF_TAG_ARRAY_ITEMS: u64 = 4_096;
const MAX_GGUF_STORED_TAGS: u64 = 256;
const MAX_GGUF_TAG_BYTES: u64 = 4_096;
const MAX_GGUF_TAG_TOTAL_BYTES: u64 = 65_536;
static DATA_DIR_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();
pub const DEFAULT_MODELS_DIR_NAME: &str = "models";

struct GgufParseBudget {
    remaining_string_items: u64,
    remaining_string_bytes: u64,
    remaining_skipped_string_items: u64,
}

impl Default for GgufParseBudget {
    fn default() -> Self {
        Self {
            remaining_string_items: MAX_GGUF_STRING_ITEMS,
            remaining_string_bytes: MAX_GGUF_TOTAL_STRING_BYTES,
            remaining_skipped_string_items: MAX_GGUF_SKIPPED_STRING_ITEMS,
        }
    }
}

impl GgufParseBudget {
    fn consume_string(&mut self, len: u64) -> Result<(), String> {
        if len > MAX_GGUF_STRING_BYTES {
            return Err("GGUF string is too large".into());
        }
        self.remaining_string_items = self
            .remaining_string_items
            .checked_sub(1)
            .ok_or_else(|| "GGUF contains too many strings".to_string())?;
        self.remaining_string_bytes = self
            .remaining_string_bytes
            .checked_sub(len)
            .ok_or_else(|| "GGUF cumulative string data is too large".to_string())?;
        Ok(())
    }

    fn consume_skipped_string(&mut self, len: u64) -> Result<(), String> {
        if len > MAX_GGUF_STRING_BYTES {
            return Err("GGUF string is too large".into());
        }
        self.remaining_skipped_string_items = self
            .remaining_skipped_string_items
            .checked_sub(1)
            .ok_or_else(|| "GGUF contains too many skipped strings".to_string())?;
        Ok(())
    }
}

pub fn set_data_dir_override(path: PathBuf) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("runtime data directory override must be absolute".into());
    }
    DATA_DIR_OVERRIDE
        .set(path)
        .map_err(|_| "runtime data directory override was already configured".to_string())
}

/// On-demand tensor index inspection. Inventory scans keep their header-only budget.
pub(crate) fn inspect_gufo_model(path:&Path) -> Result<GgufMetadataSummary,String> {
    let source = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let length = source.metadata().map_err(|e| e.to_string())?.len();
    let mut reader = GgufReader::new(source,length);
    parse_gguf_with_layout(path,&mut reader,&mut GgufLayout::default(),true)
}

pub fn parse_gguf_metadata(path: &Path) -> Result<GgufMetadataSummary, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}", e))?;
    let file_size = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut file = GgufReader::new(file, file_size);
    let summary = parse_gguf_metadata_reader(path, &mut file)?;
    // A skipped final value must not hide a file truncated during parsing.
    let final_size = file.source.get_ref().metadata().map_err(|e| e.to_string())?.len();
    if file.position > final_size {
        return Err("GGUF value extends beyond the file".into());
    }
    Ok(summary)
}

// Token vocabularies contain hundreds of thousands of small strings. Keep
// bounds and position in memory, and skip within the buffer when possible.
// Querying metadata/seek position for every token stalls normal GUI saves.
struct GgufReader<R: Read + Seek> {
    source: BufReader<R>,
    length: u64,
    position: u64,
}

impl<R: Read + Seek> GgufReader<R> {
    fn new(source: R, length: u64) -> Self {
        Self {
            source: BufReader::with_capacity(64 * 1024, source),
            length,
            position: 0,
        }
    }
}

impl<R: Read + Seek> Read for GgufReader<R> {
    fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
        let read = self.source.read(output)?;
        self.position += read as u64;
        Ok(read)
    }
}

fn parse_gguf_metadata_reader<R: Read + Seek>(
    path: &Path,
    file: &mut GgufReader<R>,
) -> Result<GgufMetadataSummary, String> {
    parse_gguf_with_layout(path, file, &mut GgufLayout::default(), false)
}

// Distinguish a missing dimension (legacy fallback allowed) from a
// malformed one. Metadata order must not decide which value wins.
#[derive(Default)]
struct GgufDimensions(std::collections::HashMap<String, Option<u32>>);

impl GgufDimensions {
    fn observe(&mut self, key: &str, raw: Option<i128>) {
        let (prefix, field) = key.rsplit_once('.').unwrap_or(("", key));
        if prefix.contains('.') || key.starts_with('.')
            || !matches!(field, "context_length" | "nextn_predict_layers")
        {
            return;
        }
        let value = raw.and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0);
        self.0.entry(key.to_owned())
            .and_modify(|old| { if *old != value { *old = None; } })
            .or_insert(value);
    }

    fn resolve(&self, architecture: Option<&str>, field: &str) -> Option<u32> {
        if let Some(arch) = architecture {
            if let Some(value) = self.0.get(&format!("{}.{field}", arch.to_ascii_lowercase())) {
                return *value;
            }
        }
        if let Some(value) = self.0.get(field) { return *value; }
        if architecture.is_some() { return None; }
        let suffix = format!(".{field}");
        let mut candidates = self.0.iter().filter(|(key, _)| key.ends_with(&suffix));
        let (_, value) = candidates.next()?;
        if candidates.next().is_none() { *value } else { None }
    }
}

fn parse_gguf_with_layout<R: Read + Seek>(
    path: &Path,
    file: &mut GgufReader<R>,
    layout: &mut GgufLayout,
    full_layout: bool,
) -> Result<GgufMetadataSummary, String> {
    let file_size = file.length;
    if file_size < 24 {
        return Err("file is too small".into());
    }

    let mut header = [0u8; 24];
    file.read_exact(&mut header).map_err(|e| format!("{}", e))?;
    if &header[0..4] != b"GGUF" {
        return Err("not a valid GGUF file".into());
    }

    layout.tensor_count = u64::from_le_bytes(header[8..16].try_into().unwrap());
    let metadata_kv_count = u64::from_le_bytes(header[16..24].try_into().unwrap());
    if metadata_kv_count > MAX_GGUF_METADATA_ITEMS {
        return Err("GGUF metadata entry count is too large".into());
    }
    let maximum_entries_for_file = file_size.saturating_sub(24) / 12;
    if metadata_kv_count > maximum_entries_for_file {
        return Err("GGUF metadata entry count exceeds the available file data".into());
    }
    let metadata_kv_count = usize::try_from(metadata_kv_count)
        .map_err(|_| "GGUF metadata entry count is invalid".to_string())?;
    let mut budget = GgufParseBudget::default();
    let mut architecture: Option<String> = None;
    let mut dimensions = GgufDimensions::default();
    let mut file_type: Option<u32> = None;
    let mut shape = std::collections::BTreeMap::<String,u32>::new();
    let mut has_swa: Option<bool> = None;
    let mut general_type: Option<String> = None;
    let mut model_name: Option<String> = None;
    let mut model_basename: Option<String> = None;
    let mut model_repo: Option<String> = None;
    let mut base_model_name: Option<String> = None;
    let mut base_model_repo: Option<String> = None;
    let mut tags = Vec::new();
    let mut projector_type: Option<String> = None;
    let mut projector_has_vision = false;
    let mut template_has_vision = false;
    let mut has_vision_key = false;
    let mut has_projector_key = false;
    let mut family_hint = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(detect_model_family);

    for _ in 0..metadata_kv_count {
        let key = read_gguf_string(file, &mut budget)?;
        let key_lower = key.to_lowercase();
        let value_type = read_u32(file)?;
        if !matches!(value_type, 4 | 5 | 10 | 11) {
            dimensions.observe(&key_lower, None);
        }
        let is_swa_key = key_lower.ends_with("attention.sliding_window");

        if key_lower.contains("vision")
            || key_lower.contains("image")
            || key_lower.contains("mmproj")
            || key_lower.contains("clip")
            || key_lower.contains("patch")
        {
            has_vision_key = true;
        }
        if key_lower.contains("mmproj")
            || key_lower.contains("projector")
            || key_lower.contains("clip")
        {
            has_projector_key = true;
        }
        if family_hint.is_none() {
            family_hint = detect_model_family(&key_lower);
        }

        if (full_layout || layout.tensor_count == 1) && layout.read_key(file, &key_lower, value_type)? {
            continue;
        }
        match value_type {
            7 => {
                let value = read_bool(file)?;
                if key_lower == "clip.has_vision_encoder" && value {
                    projector_has_vision = true;
                }
            }
            8 => {
                let value = read_gguf_string(file, &mut budget)?;
                if key_lower == "general.architecture" {
                    architecture = Some(value.clone());
                }
                match key_lower.as_str() {
                    "general.type" => general_type = Some(value.clone()),
                    "general.name" => model_name = Some(value.clone()),
                    "general.basename" => model_basename = Some(value.clone()),
                    "general.repo_url" => model_repo = Some(value.clone()),
                    "general.base_model.0.name" => base_model_name = Some(value.clone()),
                    "general.base_model.0.repo_url" => base_model_repo = Some(value.clone()),
                    "clip.projector_type" | "clip.vision.projector_type" => {
                        projector_type = Some(value.clone())
                    }
                    "tokenizer.chat_template" => {
                        template_has_vision = chat_template_has_vision_markers(&value)
                    }
                    _ => {}
                }
                if family_hint.is_none() {
                    family_hint = detect_model_family(&value);
                }
            }
            9 if key_lower == "general.tags" => {
                tags = read_gguf_string_array(file, &mut budget)?;
            }
            4 | 5 | 10 | 11 => {
                let raw = match value_type {
                    4 => i128::from(read_u32(file)?),
                    5 => i128::from(read_i32(file)?),
                    10 => i128::from(read_u64(file)?),
                    _ => i128::from(read_i64(file)?),
                };
                if is_swa_key {
                    has_swa = Some(raw > 0);
                }
                dimensions.observe(&key_lower, Some(raw));
                if value_type != 4 { continue; }
                let Ok(value) = u32::try_from(raw) else { continue };
                // Keep only the unsigned architecture dimensions, never tensor data.
                if ["block_count", "embedding_length", "attention.head_count", "attention.head_count_kv",
                    "attention.key_length", "attention.value_length", "full_attention_interval"]
                    .iter().any(|s|key_lower.ends_with(s)) {
                    shape.insert(key_lower.clone(), value);
                }
                if key == "general.file_type" {
                    file_type = Some(value);
                }
            }
            _ => skip_gguf_value(file, value_type, &mut budget)?,
        }
    }

    if full_layout || layout.tensor_count == 1 {
        layout.read_tensors(file, &mut budget)?;
    }
    let context_length = dimensions.resolve(architecture.as_deref(), "context_length");
    let mtp_layers = dimensions.resolve(architecture.as_deref(), "nextn_predict_layers");
    let dims = |key:&str| shape.get(&format!("{}.{key}",architecture.as_deref()?.to_ascii_lowercase())).copied().filter(|x|*x>0);
    let embedded_mtp_tensor = if full_layout {
        match (dims("block_count"),mtp_layers) {
            (Some(n),Some(m)) if n>m => Some(layout.tensors.contains_key(&format!("blk.{}.nextn.eh_proj.weight",n-m))),
            (Some(_),None) => Some(false),
            _ => None,
        }
    } else {None};
    let kv_bytes_per_token_f16 = (|| {
        if has_swa==Some(true) {return None;}
        let layers=dims("block_count")?.checked_sub(mtp_layers.unwrap_or_default())?;
        let layers=layers / dims("full_attention_interval").unwrap_or(1);
        let heads=dims("attention.head_count_kv")?;
        let key=dims("attention.key_length").or_else(||dims("embedding_length")?.checked_div(dims("attention.head_count")?))?;
        let value=dims("attention.value_length").unwrap_or(key);
        [layers,heads,key.checked_add(value)?,2].into_iter().try_fold(1u64,|a,b|a.checked_mul(b as u64)).filter(|v|*v>0&&*v<1<<30)
    })();
    let file_kind = classify_gguf_file(path);
    let arch_family = architecture.as_deref().and_then(detect_model_family);
    let family = arch_family.or(family_hint);
    let is_mmproj = file_kind == "mmproj"
        || general_type
            .as_deref()
            .map(|value| value.eq_ignore_ascii_case("mmproj"))
            .unwrap_or(false)
        || has_projector_key && architecture.is_none();
    let tags_have_vision = tags.iter().any(|tag| tag_indicates_vision(tag));
    let family_has_vision = is_vision_family(family.as_deref());
    let is_vision_model = !is_mmproj
        && (has_vision_key || tags_have_vision || template_has_vision || family_has_vision);
    let mut vision_evidence = Vec::new();
    if has_vision_key && !is_mmproj {
        vision_evidence.push("metadata-key".to_string());
    }
    if tags_have_vision {
        vision_evidence.push("general.tags".to_string());
    }
    if template_has_vision {
        vision_evidence.push("chat-template".to_string());
    }
    if family_has_vision {
        vision_evidence.push("architecture-family".to_string());
    }
    if projector_has_vision {
        vision_evidence.push("projector-vision-encoder".to_string());
    }
    let inferred_family = architecture
        .as_deref()
        .and_then(infer_visual_family)
        .or_else(|| model_name.as_deref().and_then(infer_visual_family))
        .or_else(|| base_model_name.as_deref().and_then(infer_visual_family));
    let vision_family = if is_vision_model {
        family.clone().or(inferred_family)
    } else {
        None
    };
    let projector_family = if is_mmproj {
        projector_type
            .as_deref()
            .and_then(infer_visual_family)
            .or_else(|| family.clone())
    } else {
        None
    };
    let workload = classify_model_workload(architecture.as_deref(), path);

    Ok(GgufMetadataSummary {
        is_engram: layout.is_engram(),
        architecture,
        context_length,
        quant_type: layout.engram_quant().map(str::to_owned).or_else(|| quant_type_from_file_type(file_type, path)),
        capabilities: ModelCapabilities {
            metadata_complete: true,
            is_embedding_model: Some(workload == ModelWorkload::Embedding),
            is_reranker_model: Some(workload == ModelWorkload::Reranker),
            has_builtin_mtp: mtp_layers.unwrap_or(0) > 0,
            kv_bytes_per_token_f16,
            embedded_mtp_tensor,
            mtp_layers,
            has_swa,
            is_vision_model,
            vision_status: Some(
                if is_vision_model {
                    "confirmed"
                } else {
                    "unknown"
                }
                .into(),
            ),
            vision_evidence,
            vision_family,
            is_mmproj,
            projector_family,
            projector_type,
            model_name,
            model_basename,
            model_repo,
            base_model_name,
            base_model_repo,
            tags,
        },
    })
}

fn read_u32<R: Read + Seek>(file: &mut GgufReader<R>) -> Result<u32, String> {
    let mut buf = [0u8; 4];
    file.read_exact(&mut buf).map_err(|e| format!("{}", e))?;
    Ok(u32::from_le_bytes(buf))
}

fn read_bool<R: Read + Seek>(file: &mut GgufReader<R>) -> Result<bool, String> {
    let mut buf = [0u8; 1];
    file.read_exact(&mut buf).map_err(|e| format!("{}", e))?;
    Ok(buf[0] != 0)
}

fn read_i32<R: Read + Seek>(file: &mut GgufReader<R>) -> Result<i32, String> {
    let mut buf = [0u8; 4];
    file.read_exact(&mut buf).map_err(|e| format!("{}", e))?;
    Ok(i32::from_le_bytes(buf))
}

fn read_u64<R: Read + Seek>(file: &mut GgufReader<R>) -> Result<u64, String> {
    let mut buf = [0u8; 8];
    file.read_exact(&mut buf).map_err(|e| format!("{}", e))?;
    Ok(u64::from_le_bytes(buf))
}

fn read_i64<R: Read + Seek>(file: &mut GgufReader<R>) -> Result<i64, String> {
    let mut buf = [0u8; 8];
    file.read_exact(&mut buf).map_err(|e| format!("{}", e))?;
    Ok(i64::from_le_bytes(buf))
}

fn read_gguf_string<R: Read + Seek>(
    file: &mut GgufReader<R>,
    budget: &mut GgufParseBudget,
) -> Result<String, String> {
    let len = read_u64(file)?;
    budget.consume_string(len)?;
    ensure_bytes_available(file, len)?;
    let len = usize::try_from(len).map_err(|_| "GGUF string length is invalid".to_string())?;
    let mut bytes = vec![0u8; len];
    file.read_exact(&mut bytes).map_err(|e| format!("{}", e))?;
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

fn read_gguf_string_array<R: Read + Seek>(
    file: &mut GgufReader<R>,
    budget: &mut GgufParseBudget,
) -> Result<Vec<String>, String> {
    let array_type = read_u32(file)?;
    let array_len = read_u64(file)?;
    if array_len > MAX_GGUF_TAG_ARRAY_ITEMS {
        return Err("GGUF tag array is too large".into());
    }
    if array_type != 8 {
        skip_gguf_array(file, array_type, array_len, budget)?;
        return Ok(Vec::new());
    }
    let mut values = Vec::with_capacity(array_len.min(MAX_GGUF_STORED_TAGS) as usize);
    let mut retained_bytes = 0_u64;
    for index in 0..array_len {
        let len = read_u64(file)?;
        budget.consume_string(len)?;
        ensure_bytes_available(file, len)?;
        let next_total = retained_bytes.checked_add(len);
        if index < MAX_GGUF_STORED_TAGS
            && len <= MAX_GGUF_TAG_BYTES
            && next_total.is_some_and(|total| total <= MAX_GGUF_TAG_TOTAL_BYTES)
        {
            let len = usize::try_from(len).map_err(|_| "GGUF tag length is invalid".to_string())?;
            let mut bytes = vec![0_u8; len];
            file.read_exact(&mut bytes).map_err(|e| format!("{}", e))?;
            retained_bytes = next_total.unwrap_or(retained_bytes);
            values.push(String::from_utf8_lossy(&bytes).to_string());
        } else {
            skip_bytes(file, len)?;
        }
    }
    Ok(values)
}

fn skip_bytes<R: Read + Seek>(file: &mut GgufReader<R>, bytes: u64) -> Result<(), String> {
    ensure_bytes_available(file, bytes)?;
    let offset = i64::try_from(bytes).map_err(|_| "GGUF value offset overflow".to_string())?;
    file.source
        .seek_relative(offset)
        .map_err(|e| format!("{}", e))?;
    file.position += bytes;
    Ok(())
}

fn ensure_bytes_available<R: Read + Seek>(file: &mut GgufReader<R>, bytes: u64) -> Result<(), String> {
    let target = file
        .position
        .checked_add(bytes)
        .ok_or_else(|| "GGUF value offset overflow".to_string())?;
    if target > file.length {
        return Err("GGUF value extends beyond the file".into());
    }
    Ok(())
}

fn skip_gguf_string<R: Read + Seek>(
    file: &mut GgufReader<R>,
    budget: &mut GgufParseBudget,
) -> Result<(), String> {
    let len = read_u64(file)?;
    budget.consume_skipped_string(len)?;
    skip_bytes(file, len)
}

fn skip_gguf_array<R: Read + Seek>(
    file: &mut GgufReader<R>,
    array_type: u32,
    array_len: u64,
    budget: &mut GgufParseBudget,
) -> Result<(), String> {
    let scaled_bytes = |item_bytes: u64| {
        array_len
            .checked_mul(item_bytes)
            .ok_or_else(|| "GGUF array byte length overflow".to_string())
    };
    match array_type {
        0 | 1 | 7 => skip_bytes(file, array_len),
        2 | 3 => skip_bytes(file, scaled_bytes(2)?),
        4..=6 => skip_bytes(file, scaled_bytes(4)?),
        10..=12 => skip_bytes(file, scaled_bytes(8)?),
        8 => {
            if array_len > budget.remaining_skipped_string_items {
                return Err("GGUF string array is too large".into());
            }
            for _ in 0..array_len {
                skip_gguf_string(file, budget)?;
            }
            Ok(())
        }
        _ => Err(format!("unsupported GGUF array type {}", array_type)),
    }
}

fn skip_gguf_value<R: Read + Seek>(
    file: &mut GgufReader<R>,
    value_type: u32,
    budget: &mut GgufParseBudget,
) -> Result<(), String> {
    match value_type {
        0 | 1 | 7 => skip_bytes(file, 1),
        2 | 3 => skip_bytes(file, 2),
        4..=6 => skip_bytes(file, 4),
        10..=12 => skip_bytes(file, 8),
        8 => {
            let _ = read_gguf_string(file, budget)?;
            Ok(())
        }
        9 => {
            let array_type = read_u32(file)?;
            let array_len = read_u64(file)?;
            if array_len > MAX_GGUF_ARRAY_ITEMS {
                return Err("GGUF array is too large".into());
            }
            skip_gguf_array(file, array_type, array_len, budget)
        }
        _ => Err(format!("unsupported GGUF value type {}", value_type)),
    }
}

fn tag_indicates_vision(tag: &str) -> bool {
    matches!(
        tag.trim().to_lowercase().as_str(),
        "multimodal" | "image-text-to-text" | "any-to-any" | "vision"
    )
}

fn chat_template_has_vision_markers(template: &str) -> bool {
    let normalized = template.to_lowercase();
    [
        "image_url",
        "<|vision_start|>",
        "<|image_pad|>",
        "<image>",
        "image_token",
        "video_url",
    ]
    .iter()
    .any(|marker| normalized.contains(marker))
}

fn infer_visual_family(text: &str) -> Option<String> {
    if let Some(family) = detect_model_family(text) {
        return Some(family);
    }
    let normalized = text.to_lowercase().replace(['_', '-', '.'], "");
    let families = [
        ("qwen35", "qwen-vl"),
        ("qwen36", "qwen-vl"),
        ("gemma4", "gemma-vision"),
        ("mistral3", "pixtral"),
        ("ministral3", "pixtral"),
        ("pixtral", "pixtral"),
    ];
    families
        .iter()
        .find(|(needle, _)| normalized.contains(*needle))
        .map(|(_, family)| (*family).to_string())
}

fn detect_model_family(text: &str) -> Option<String> {
    let normalized = text.to_lowercase().replace(['_', '-', '.'], "");
    let families = [
        ("qwen25vl", "qwen-vl"),
        ("qwen2vl", "qwen-vl"),
        ("qwen3vl", "qwen-vl"),
        ("llava", "llava"),
        ("minicpmv", "minicpm-v"),
        ("internvl", "intern-vl"),
        ("gemma3", "gemma-vision"),
        ("glm4v", "glm-v"),
        ("phi3v", "phi-v"),
        ("phi4v", "phi-v"),
        ("smolvlm", "smolvlm"),
        ("idefics", "idefics"),
        ("moondream", "moondream"),
        ("clip", "clip"),
        ("vit", "vit"),
    ];
    families
        .iter()
        .find(|(needle, _)| normalized.contains(*needle))
        .map(|(_, family)| (*family).to_string())
}

fn is_vision_family(family: Option<&str>) -> bool {
    matches!(
        family,
        Some(
            "qwen-vl"
                | "llava"
                | "minicpm-v"
                | "intern-vl"
                | "gemma-vision"
                | "glm-v"
                | "phi-v"
                | "smolvlm"
                | "idefics"
                | "moondream"
        )
    )
}

fn quant_type_from_file_type(file_type: Option<u32>, path: &Path) -> Option<String> {
    if let Some(named_quant) = quant_type_from_name(path) {
        return Some(named_quant);
    }

    match file_type {
        Some(0) => Some("F32".into()),
        Some(1) => Some("F16".into()),
        Some(2) => Some("Q4_0".into()),
        Some(3) => Some("Q4_1".into()),
        Some(7) => Some("Q8_0".into()),
        Some(8) => Some("Q5_0".into()),
        Some(9) => Some("Q5_1".into()),
        Some(10) => Some("Q2_K".into()),
        Some(11) => Some("Q3_K_S".into()),
        Some(12) => Some("Q3_K_M".into()),
        Some(13) => Some("Q3_K_L".into()),
        Some(14) => Some("Q4_K_S".into()),
        Some(15) => Some("Q4_K_M".into()),
        Some(16) => Some("Q5_K_S".into()),
        Some(17) => Some("Q5_K_M".into()),
        Some(18) => Some("Q6_K".into()),
        Some(19) => Some("IQ2_XXS".into()),
        Some(20) => Some("IQ2_XS".into()),
        Some(21) => Some("Q2_K_S".into()),
        Some(22) => Some("IQ3_XS".into()),
        Some(23) => Some("IQ3_XXS".into()),
        Some(24) => Some("IQ1_S".into()),
        Some(25) => Some("IQ4_NL".into()),
        Some(26) => Some("IQ3_S".into()),
        Some(27) => Some("IQ3_M".into()),
        Some(28) => Some("IQ2_S".into()),
        Some(29) => Some("IQ2_M".into()),
        Some(30) => Some("IQ4_XS".into()),
        Some(31) => Some("IQ1_M".into()),
        Some(32) => Some("BF16".into()),
        Some(33) => Some("Q4_0_4_4".into()),
        Some(34) => Some("Q4_0_4_8".into()),
        Some(35) => Some("Q4_0_8_8".into()),
        Some(36) => Some("TQ1_0".into()),
        Some(37) => Some("TQ2_0".into()),
        Some(38) => Some("MXFP4_MOE".into()),
        Some(39) => Some("NVFP4".into()),
        Some(40) => Some("Q1_0".into()),
        Some(41) => Some("Q2_0".into()),
        _ => quant_type_from_name(path),
    }
}

pub fn normalize_quant_type_for_path(quant_type: Option<String>, path: &Path) -> Option<String> {
    quant_type_from_name(path).or(quant_type)
}

fn quant_type_from_name(path: &Path) -> Option<String> {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let normalized = fname.replace(['-', '.', ' '], "_");
    let patterns = [
        ("mxfp4_moe", "MXFP4_MOE"),
        ("mxfp4", "MXFP4"),
        ("mxfp6", "MXFP6"),
        ("mxfp8", "MXFP8"),
        ("nvfp4", "NVFP4"),
        ("tq1_0", "TQ1_0"),
        ("tq2_0", "TQ2_0"),
        ("iq4_xs", "IQ4_XS"),
        ("iq4_nl", "IQ4_NL"),
        ("iq3_xxs", "IQ3_XXS"),
        ("iq3_xs", "IQ3_XS"),
        ("iq3_m", "IQ3_M"),
        ("iq3_s", "IQ3_S"),
        ("iq2_xxs", "IQ2_XXS"),
        ("iq2_xs", "IQ2_XS"),
        ("iq2_m", "IQ2_M"),
        ("iq2_s", "IQ2_S"),
        ("iq1_m", "IQ1_M"),
        ("iq1_s", "IQ1_S"),
        ("iq4", "IQ4"),
        ("iq3", "IQ3"),
        ("iq2", "IQ2"),
        ("iq1", "IQ1"),
        ("q8_k", "Q8_K"),
        ("q8k", "Q8_K"),
        ("q8_0", "Q8_0"),
        ("q8o", "Q8_0"),
        ("q6_k", "Q6_K"),
        ("q6k", "Q6_K"),
        ("q5_k_m", "Q5_K_M"),
        ("q5k_m", "Q5_K_M"),
        ("q5_k_s", "Q5_K_S"),
        ("q5k_s", "Q5_K_S"),
        ("q5_k", "Q5_K"),
        ("q5k", "Q5_K"),
        ("q5_1", "Q5_1"),
        ("q5_0", "Q5_0"),
        ("q4_k_xl", "Q4_K_XL"),
        ("q4k_xl", "Q4_K_XL"),
        ("q4_k_l", "Q4_K_L"),
        ("q4k_l", "Q4_K_L"),
        ("q4_k_m", "Q4_K_M"),
        ("q4k_m", "Q4_K_M"),
        ("q4_k_s", "Q4_K_S"),
        ("q4k_s", "Q4_K_S"),
        ("q4_k", "Q4_K"),
        ("q4k", "Q4_K"),
        ("q4_1", "Q4_1"),
        ("q4_0", "Q4_0"),
        ("q3_k_l", "Q3_K_L"),
        ("q3k_l", "Q3_K_L"),
        ("q3_k_m", "Q3_K_M"),
        ("q3k_m", "Q3_K_M"),
        ("q3_k_s", "Q3_K_S"),
        ("q3k_s", "Q3_K_S"),
        ("q3_k", "Q3_K"),
        ("q3k", "Q3_K"),
        ("q2_k_s", "Q2_K_S"),
        ("q2k_s", "Q2_K_S"),
        ("q2_k", "Q2_K"),
        ("q2k", "Q2_K"),
        ("q2_0", "Q2_0"),
        ("q1_0", "Q1_0"),
        ("bf16", "BF16"),
        ("f16", "F16"),
        ("f32", "F32"),
    ];

    if let Some((_, label)) = patterns
        .iter()
        .find(|(needle, _)| normalized.contains(*needle))
    {
        Some((*label).into())
    } else if fname.contains("apex") {
        Some("IQ (APEX)".into())
    } else if fname.contains("-i-compact") || fname.contains("_i-compact") {
        Some("IQ (Compact)".into())
    } else if fname.contains("-i-static") || fname.contains("_i-static") {
        Some("IQ (Static)".into())
    } else if fname.contains("-i-dynamic") || fname.contains("_i-dynamic") {
        Some("IQ (Dynamic)".into())
    } else {
        None
    }
}

pub fn classify_gguf_file(path: &Path) -> &'static str {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    if name.ends_with(".gguf_file") {
        "attachment"
    } else if name.contains("mmproj") || name.contains("clip") {
        "mmproj"
    } else if name.contains("imatrix") {
        "imatrix"
    } else {
        "model"
    }
}

pub fn detect_backend(dir: &Path) -> String {
    let entries: Vec<String> = std::fs::read_dir(dir)
        .ok()
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let joined = entries.join(" ");
    if joined.contains("roc") || joined.contains("hip") || joined.contains("amd") {
        "ROCm".into()
    } else if joined.contains("vulkan") || joined.contains("vk") {
        "Vulkan".into()
    } else if joined.contains("cuda") || joined.contains("cublas") {
        "CUDA".into()
    } else {
        "CPU".into()
    }
}

pub fn get_app_dir() -> PathBuf {
    std::env::current_exe()
        .unwrap_or_else(|_| PathBuf::from("."))
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf()
}

fn unbracket_host(host: &str) -> &str {
    let trimmed = host.trim();
    trimmed
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(trimmed)
}

pub(crate) fn is_loopback_bind_host(host: &str) -> bool {
    let host = unbracket_host(host);
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|address| address.is_loopback())
}

pub fn format_host_port(host: &str, port: u16) -> String {
    let normalized = unbracket_host(host);
    if normalized.contains(':') {
        format!("[{}]:{}", normalized, port)
    } else {
        format!("{}:{}", normalized, port)
    }
}

pub fn service_url(scheme: &str, host: &str, port: u16, api_prefix: &str, path: &str) -> String {
    let scheme = if scheme.eq_ignore_ascii_case("https") {
        "https"
    } else {
        "http"
    };
    let prefix = api_prefix.trim_matches('/');
    let path = path.trim_start_matches('/');
    let suffix = match (prefix.is_empty(), path.is_empty()) {
        (true, true) => String::new(),
        (true, false) => format!("/{path}"),
        (false, true) => format!("/{prefix}"),
        (false, false) => format!("/{prefix}/{path}"),
    };
    format!("{scheme}://{}{}", format_host_port(host, port), suffix)
}

pub fn resolve_socket_addrs(host: &str, port: u16) -> Result<Vec<std::net::SocketAddr>, String> {
    use std::net::ToSocketAddrs;

    let normalized = unbracket_host(host);
    let addresses = (normalized, port)
        .to_socket_addrs()
        .map_err(|e| {
            format!(
                "Unable to resolve {}: {}",
                format_host_port(normalized, port),
                e
            )
        })?
        .collect::<Vec<_>>();
    if addresses.is_empty() {
        Err(format!(
            "No address found for {}",
            format_host_port(normalized, port)
        ))
    } else {
        Ok(addresses)
    }
}

pub fn connect_tcp(host: &str, port: u16, timeout: std::time::Duration) -> Result<(), String> {
    let addresses = resolve_socket_addrs(host, port)?;
    let mut last_error = None;
    for address in addresses {
        match std::net::TcpStream::connect_timeout(&address, timeout) {
            Ok(_) => return Ok(()),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error
        .map(|error| error.to_string())
        .unwrap_or_else(|| "Connection failed".to_string()))
}

pub fn get_data_dir() -> PathBuf {
    if let Some(path) = DATA_DIR_OVERRIDE.get() {
        return path.clone();
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(appdata).join("LlamaServerManager");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join("Library/Application Support/LlamaServerManager");
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            return PathBuf::from(xdg).join("LlamaServerManager");
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".local/share/LlamaServerManager");
        }
    }
    get_app_dir()
}

pub fn data_dir_override() -> Option<&'static Path> {
    DATA_DIR_OVERRIDE.get().map(PathBuf::as_path)
}

pub fn get_default_models_dir() -> PathBuf {
    get_data_dir().join(DEFAULT_MODELS_DIR_NAME)
}

/// Split a managed command-line fragment while preserving ordinary Windows
/// path separators. This intentionally mirrors CommandLineToArgvW-style quote
/// handling closely enough for llama-server custom argument rows and manual
/// commands without interpreting shell metacharacters.
pub(crate) fn split_command_line_checked(input: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut token_started = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                token_started = true;
            }
            '\\' => {
                token_started = true;
                let mut count = 1;
                while chars.peek() == Some(&'\\') {
                    chars.next();
                    count += 1;
                }
                if chars.peek() == Some(&'"') {
                    for _ in 0..count / 2 {
                        current.push('\\');
                    }
                    chars.next();
                    if count % 2 == 0 {
                        in_quotes = !in_quotes;
                    } else {
                        current.push('"');
                    }
                } else {
                    for _ in 0..count {
                        current.push('\\');
                    }
                }
            }
            ' ' | '\t' | '\r' | '\n' if !in_quotes => {
                if token_started {
                    args.push(std::mem::take(&mut current));
                    token_started = false;
                }
            }
            _ => {
                token_started = true;
                current.push(ch);
            }
        }
    }
    if in_quotes {
        return Err("命令参数包含未闭合的双引号。".to_string());
    }
    if token_started {
        args.push(current);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    enum TestMetadataValue<'a> {
        String(&'a str),
        Bool(bool),
        U32(u32),
        U64(u64),
        I64(i64),
        Strings(&'a [&'a str]),
    }

    fn push_test_string(bytes: &mut Vec<u8>, value: &str) {
        bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
        bytes.extend_from_slice(value.as_bytes());
    }

    fn write_test_gguf(path: &Path, entries: &[(&str, TestMetadataValue<'_>)]) {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&(entries.len() as u64).to_le_bytes());
        for (key, value) in entries {
            push_test_string(&mut bytes, key);
            match value {
                TestMetadataValue::String(value) => {
                    bytes.extend_from_slice(&8_u32.to_le_bytes());
                    push_test_string(&mut bytes, value);
                }
                TestMetadataValue::Bool(value) => {
                    bytes.extend_from_slice(&7_u32.to_le_bytes());
                    bytes.push(u8::from(*value));
                }
                TestMetadataValue::U32(value) => {
                    bytes.extend_from_slice(&4_u32.to_le_bytes());
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                TestMetadataValue::U64(value) => {
                    bytes.extend_from_slice(&10_u32.to_le_bytes());
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                TestMetadataValue::I64(value) => {
                    bytes.extend_from_slice(&11_u32.to_le_bytes());
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                TestMetadataValue::Strings(values) => {
                    bytes.extend_from_slice(&9_u32.to_le_bytes());
                    bytes.extend_from_slice(&8_u32.to_le_bytes());
                    bytes.extend_from_slice(&(values.len() as u64).to_le_bytes());
                    for value in *values {
                        push_test_string(&mut bytes, value);
                    }
                }
            }
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn invalid_explicit_dimensions_do_not_inherit_legacy_defaults() {
        use TestMetadataValue::*;
        let path = std::env::temp_dir().join(format!("invalid-dims-{}.gguf", uuid::Uuid::new_v4()));
        for bad in [U64(1 << 32), I64(-1), U32(0), String("8192")] {
            write_test_gguf(&path, &[
                ("context_length", U32(4096)), ("llama.context_length", bad),
                ("llama.nextn_predict_layers", U32(1)), ("llama.nextn_predict_layers", U32(2)),
                ("nextn_predict_layers", U32(3)), ("general.architecture", String("llama")),
            ]);
            let model = parse_gguf_metadata(&path).unwrap();
            assert_eq!((model.context_length,model.capabilities.mtp_layers),(None,None));
        }
        write_test_gguf(&path, &[("general.architecture", String("llama")), ("context_length", U32(4096))]);
        assert_eq!(parse_gguf_metadata(&path).unwrap().context_length, Some(4096));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn dimensions_ignore_overflow_extensions_and_metadata_order() {
        use TestMetadataValue::*;
        let path = std::env::temp_dir().join(format!("dims-{}.gguf", uuid::Uuid::new_v4()));
        let mut entries = [
            ("llama.context_length", U64(131072)),
            ("llama.nextn_predict_layers", I64(2)),
            ("general.architecture", String("llama")),
            ("vision.context_length", U32(256)),
            ("llama.rope.original_context_length", U32(4096)),
            ("context_length", U32(1024)),
        ];
        for _ in 0..2 {
            write_test_gguf(&path, &entries);
            let model = parse_gguf_metadata(&path).unwrap();
            assert_eq!(model.context_length, Some(131072));
            assert_eq!(model.capabilities.mtp_layers, Some(2));
            entries.reverse();
        }
        write_test_gguf(&path, &[
            ("llama.context_length", U64(1 << 32)),
            ("llama.nextn_predict_layers", I64((1 << 32) + 1)),
        ]);
        let model = parse_gguf_metadata(&path).unwrap();
        assert_eq!((model.context_length, model.capabilities.mtp_layers), (None, None));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn multimodal_metadata_uses_tags_templates_and_projector_source_identity() {
        let dir = std::env::temp_dir().join(format!(
            "lsm-multimodal-capability-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let model_path = dir.join("Qwen3.6-35B-A3B-Q8_0.gguf");
        write_test_gguf(
            &model_path,
            &[
                (
                    "general.architecture",
                    TestMetadataValue::String("qwen35moe"),
                ),
                ("general.type", TestMetadataValue::String("model")),
                ("general.name", TestMetadataValue::String("Qwen3.6-35B-A3B")),
                (
                    "general.base_model.0.repo_url",
                    TestMetadataValue::String("https://huggingface.co/Qwen/Qwen3.6-35B-A3B"),
                ),
                (
                    "general.tags",
                    TestMetadataValue::Strings(&["qwen3_5_moe", "image-text-to-text"]),
                ),
            ],
        );
        let model = parse_gguf_metadata(&model_path).unwrap();
        assert!(model.capabilities.is_vision_model);
        assert_eq!(
            model.capabilities.vision_status.as_deref(),
            Some("confirmed")
        );
        assert_eq!(model.capabilities.vision_family.as_deref(), Some("qwen-vl"));
        assert!(model
            .capabilities
            .vision_evidence
            .contains(&"general.tags".into()));
        assert_eq!(
            model.capabilities.base_model_repo.as_deref(),
            Some("https://huggingface.co/Qwen/Qwen3.6-35B-A3B")
        );

        let projector_path = dir.join("mmproj-BF16.gguf");
        write_test_gguf(
            &projector_path,
            &[
                ("general.architecture", TestMetadataValue::String("clip")),
                ("general.type", TestMetadataValue::String("mmproj")),
                ("general.name", TestMetadataValue::String("Qwen3.6-35B-A3B")),
                (
                    "general.base_model.0.repo_url",
                    TestMetadataValue::String("https://huggingface.co/Qwen/Qwen3.6-35B-A3B"),
                ),
                ("clip.has_vision_encoder", TestMetadataValue::Bool(true)),
                (
                    "clip.projector_type",
                    TestMetadataValue::String("qwen3vl_merger"),
                ),
            ],
        );
        let projector = parse_gguf_metadata(&projector_path).unwrap();
        assert!(projector.capabilities.is_mmproj);
        assert_eq!(
            projector.capabilities.projector_type.as_deref(),
            Some("qwen3vl_merger")
        );
        assert_eq!(
            projector.capabilities.projector_family.as_deref(),
            Some("qwen-vl")
        );
        assert!(projector
            .capabilities
            .vision_evidence
            .contains(&"projector-vision-encoder".into()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn multimodal_metadata_recognizes_chat_templates_and_new_projector_keys() {
        let dir = std::env::temp_dir().join(format!(
            "lsm-multimodal-template-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let model_path = dir.join("Ministral-3-8B.gguf");
        write_test_gguf(
            &model_path,
            &[
                (
                    "general.architecture",
                    TestMetadataValue::String("mistral3"),
                ),
                ("general.type", TestMetadataValue::String("model")),
                (
                    "tokenizer.chat_template",
                    TestMetadataValue::String("{{ image_url }}"),
                ),
            ],
        );
        let model = parse_gguf_metadata(&model_path).unwrap();
        assert!(model.capabilities.is_vision_model);
        assert_eq!(model.capabilities.vision_family.as_deref(), Some("pixtral"));

        let projector_path = dir.join("mmproj.gguf");
        write_test_gguf(
            &projector_path,
            &[
                ("general.architecture", TestMetadataValue::String("clip")),
                ("general.type", TestMetadataValue::String("mmproj")),
                (
                    "clip.vision.projector_type",
                    TestMetadataValue::String("gemma4uv"),
                ),
            ],
        );
        let projector = parse_gguf_metadata(&projector_path).unwrap();
        assert_eq!(
            projector.capabilities.projector_type.as_deref(),
            Some("gemma4uv")
        );
        assert_eq!(
            projector.capabilities.projector_family.as_deref(),
            Some("gemma-vision")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gguf_tags_are_bounded_without_losing_following_metadata() {
        let dir =
            std::env::temp_dir().join(format!("lsm-gguf-tag-count-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bounded-tags.gguf");
        let tags: Vec<String> = (0..300).map(|index| format!("tag-{index}")).collect();
        let tag_refs: Vec<&str> = tags.iter().map(String::as_str).collect();
        write_test_gguf(
            &path,
            &[
                ("general.tags", TestMetadataValue::Strings(&tag_refs)),
                ("general.architecture", TestMetadataValue::String("qwen3")),
            ],
        );

        let metadata = parse_gguf_metadata(&path).unwrap();

        assert_eq!(
            metadata.capabilities.tags.len(),
            MAX_GGUF_STORED_TAGS as usize
        );
        assert_eq!(metadata.architecture.as_deref(), Some("qwen3"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn oversized_gguf_tags_are_skipped_without_allocating_or_losing_alignment() {
        let dir =
            std::env::temp_dir().join(format!("lsm-gguf-tag-size-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("oversized-tag.gguf");
        let oversized = "x".repeat((MAX_GGUF_TAG_BYTES + 1) as usize);
        let tags = [oversized.as_str(), "vision"];
        write_test_gguf(
            &path,
            &[
                ("general.tags", TestMetadataValue::Strings(&tags)),
                ("general.architecture", TestMetadataValue::String("qwen3")),
            ],
        );

        let metadata = parse_gguf_metadata(&path).unwrap();

        assert_eq!(metadata.capabilities.tags, vec!["vision"]);
        assert!(metadata.capabilities.is_vision_model);
        assert_eq!(metadata.architecture.as_deref(), Some("qwen3"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn excessive_gguf_tag_counts_are_rejected_before_iteration() {
        let dir =
            std::env::temp_dir().join(format!("lsm-gguf-tag-array-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("too-many-tags.gguf");
        let tags = vec!["tag"; (MAX_GGUF_TAG_ARRAY_ITEMS + 1) as usize];
        write_test_gguf(
            &path,
            &[("general.tags", TestMetadataValue::Strings(&tags))],
        );

        let error = parse_gguf_metadata(&path).unwrap_err();

        assert!(error.contains("tag array is too large"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn large_tokenizer_string_arrays_are_streamed_without_losing_alignment() {
        let dir = std::env::temp_dir().join(format!(
            "lsm-gguf-tokenizer-array-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("large-tokenizer.gguf");
        let tokens = vec![""; (MAX_GGUF_STRING_ITEMS + 1) as usize];
        write_test_gguf(
            &path,
            &[
                ("tokenizer.ggml.tokens", TestMetadataValue::Strings(&tokens)),
                (
                    "general.architecture",
                    TestMetadataValue::String("qwen4exp"),
                ),
            ],
        );

        let metadata = parse_gguf_metadata(&path).unwrap();

        assert_eq!(metadata.architecture.as_deref(), Some("qwen4exp"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tokenizer_skips_use_buffered_io_and_preserve_following_metadata() {
        use std::io::{Cursor, SeekFrom};

        struct CountedReader {
            input: Cursor<Vec<u8>>,
            reads: usize,
            seeks: usize,
        }
        impl Read for CountedReader {
            fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
                self.reads += 1;
                self.input.read(output)
            }
        }
        impl Seek for CountedReader {
            fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
                self.seeks += 1;
                self.input.seek(position)
            }
        }

        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&2_u64.to_le_bytes());
        push_test_string(&mut bytes, "tokenizer.ggml.tokens");
        bytes.extend_from_slice(&9_u32.to_le_bytes());
        bytes.extend_from_slice(&8_u32.to_le_bytes());
        bytes.extend_from_slice(&262_144_u64.to_le_bytes());
        for index in 0..262_144 {
            push_test_string(&mut bytes, if index % 2 == 0 { "token" } else { "中文 token" });
        }
        push_test_string(&mut bytes, "general.architecture");
        bytes.extend_from_slice(&8_u32.to_le_bytes());
        push_test_string(&mut bytes, "qwen35");
        let length = bytes.len() as u64;
        let mut reader = GgufReader::new(CountedReader {
            input: Cursor::new(bytes), reads: 0, seeks: 0,
        }, length);
        let summary = parse_gguf_metadata_reader(Path::new("model.gguf"), &mut reader).unwrap();
        assert_eq!(summary.architecture.as_deref(), Some("qwen35"));
        let source = reader.source.get_ref();
        // Bound system I/O, not wall time: this remains deterministic on slow CI machines.
        assert!(source.reads < 128, "{} underlying reads", source.reads);
        assert!(source.seeks < 128, "{} underlying seeks", source.seeks);
        assert_eq!(reader.position, length);
    }

    #[test]
    fn buffered_gguf_skip_checks_bounds_and_handles_large_offsets() {
        use std::io::Cursor;
        let bytes = vec![42; 200_000];
        let mut reader = GgufReader::new(Cursor::new(bytes), 200_000);
        assert_eq!(read_u32(&mut reader).unwrap(), u32::from_le_bytes([42; 4]));
        skip_bytes(&mut reader, 100_000).unwrap();
        assert_eq!(read_u32(&mut reader).unwrap(), u32::from_le_bytes([42; 4]));
        assert!(skip_bytes(&mut reader, u64::MAX).unwrap_err().contains("overflow"));
        assert!(skip_bytes(&mut reader, 100_000).unwrap_err().contains("beyond the file"));
        skip_bytes(&mut reader, 200_000 - 100_008).unwrap();
        skip_bytes(&mut reader, 0).unwrap();
        assert!(read_u32(&mut reader).is_err());
    }

    #[test]
    fn excessive_skipped_string_arrays_are_rejected_before_iteration() {
        let dir = std::env::temp_dir().join(format!(
            "lsm-gguf-skipped-string-budget-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("excessive-tokenizer.gguf");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&1_u64.to_le_bytes());
        push_test_string(&mut bytes, "tokenizer.ggml.tokens");
        bytes.extend_from_slice(&9_u32.to_le_bytes());
        bytes.extend_from_slice(&8_u32.to_le_bytes());
        bytes.extend_from_slice(&(MAX_GGUF_SKIPPED_STRING_ITEMS + 1).to_le_bytes());
        std::fs::write(&path, bytes).unwrap();

        let error = parse_gguf_metadata(&path).unwrap_err();

        assert!(error.contains("string array is too large"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn security_regression_gguf_metadata_count_is_bounded_before_iteration() {
        let dir = std::env::temp_dir().join(format!(
            "lsm-gguf-metadata-budget-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("excessive-metadata.gguf");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&(65_537_u64).to_le_bytes());
        std::fs::write(&path, bytes).unwrap();

        let error = parse_gguf_metadata(&path).unwrap_err();
        let _ = std::fs::remove_dir_all(dir);

        assert!(
            error.contains("metadata entry count"),
            "metadata count must be rejected before any entry parsing: {error}"
        );
    }

    #[test]
    fn security_regression_gguf_string_bounds_are_checked_before_allocation() {
        let dir = std::env::temp_dir().join(format!(
            "lsm-gguf-string-availability-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("truncated-string.gguf");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&1_u64.to_le_bytes());
        bytes.extend_from_slice(&MAX_GGUF_STRING_BYTES.to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();

        let error = parse_gguf_metadata(&path).unwrap_err();
        let _ = std::fs::remove_dir_all(dir);

        assert!(
            error.contains("extends beyond the file"),
            "the parser must verify remaining file bytes before allocating a declared string: {error}"
        );
    }

    #[test]
    fn multimodal_metadata_parses_external_corpus() {
        struct GeneratedCorpus(std::path::PathBuf);

        impl Drop for GeneratedCorpus {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let mut generated_root = None;
        let root = std::env::var("LLAMA_MULTIMODAL_TEST_ROOT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                let nonce = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                let dir = std::env::temp_dir().join(format!(
                    "lsm-multimodal-corpus-smoke-test-{}-{nonce}",
                    std::process::id(),
                ));
                std::fs::create_dir_all(&dir).unwrap();
                let source = "https://huggingface.co/Qwen/Qwen3.6-35B-A3B";
                write_test_gguf(
                    &dir.join("Qwen3.6-35B-A3B-Q8_0.gguf"),
                    &[
                        (
                            "general.architecture",
                            TestMetadataValue::String("qwen35moe"),
                        ),
                        ("general.type", TestMetadataValue::String("model")),
                        (
                            "general.base_model.0.repo_url",
                            TestMetadataValue::String(source),
                        ),
                        (
                            "general.tags",
                            TestMetadataValue::Strings(&["image-text-to-text"]),
                        ),
                    ],
                );
                write_test_gguf(
                    &dir.join("mmproj-Qwen3.6-BF16.gguf"),
                    &[
                        ("general.architecture", TestMetadataValue::String("clip")),
                        ("general.type", TestMetadataValue::String("mmproj")),
                        (
                            "general.base_model.0.repo_url",
                            TestMetadataValue::String(source),
                        ),
                        ("clip.has_vision_encoder", TestMetadataValue::Bool(true)),
                        (
                            "clip.projector_type",
                            TestMetadataValue::String("qwen3vl_merger"),
                        ),
                    ],
                );
                generated_root = Some(GeneratedCorpus(dir.clone()));
                dir
            });
        let mut parsed = 0_u32;
        let mut vision_models = 0_u32;
        let mut projectors = 0_u32;
        let mut vision_sources = std::collections::HashSet::new();
        let mut projector_sources = std::collections::HashSet::new();
        for entry in walkdir::WalkDir::new(&root)
            .into_iter()
            .filter_map(Result::ok)
        {
            let path = entry.path();
            if !entry.file_type().is_file()
                || !path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .map(|extension| extension.eq_ignore_ascii_case("gguf"))
                    .unwrap_or(false)
            {
                continue;
            }
            let metadata = parse_gguf_metadata(path)
                .unwrap_or_else(|error| panic!("failed to parse {}: {error}", path.display()));
            parsed += 1;
            vision_models += u32::from(metadata.capabilities.is_vision_model);
            projectors += u32::from(metadata.capabilities.is_mmproj);
            if let Some(source) = metadata.capabilities.base_model_repo.as_deref() {
                let normalized = source.trim().trim_end_matches('/').to_lowercase();
                if metadata.capabilities.is_mmproj {
                    projector_sources.insert(normalized);
                } else if metadata.capabilities.is_vision_model {
                    vision_sources.insert(normalized);
                }
            }
        }
        assert!(parsed > 0, "the external corpus contains no GGUF files");
        assert!(
            vision_models > 0,
            "the external corpus contains no recognized vision model"
        );
        assert!(
            projectors > 0,
            "the external corpus contains no recognized projector"
        );
        assert!(
            vision_sources
                .iter()
                .any(|source| projector_sources.contains(source)),
            "the external corpus contains no source-confirmed model/projector pair"
        );
        drop(generated_root);
    }

    #[test]
    fn parsed_metadata_sets_explicit_vector_capabilities() {
        let dir =
            std::env::temp_dir().join(format!("lsm-vector-capability-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("model.gguf");
        let key = b"general.architecture";
        let value = b"bert";
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&1_u64.to_le_bytes());
        bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
        bytes.extend_from_slice(key);
        bytes.extend_from_slice(&8_u32.to_le_bytes());
        bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
        bytes.extend_from_slice(value);
        std::fs::write(&path, bytes).unwrap();

        let summary = parse_gguf_metadata(&path).unwrap();

        assert_eq!(summary.capabilities.is_embedding_model, Some(true));
        assert_eq!(summary.capabilities.is_reranker_model, Some(false));
        assert!(!summary.capabilities.is_vision_model);
        assert_eq!(
            summary.capabilities.vision_status.as_deref(),
            Some("unknown")
        );
        assert!(summary.capabilities.vision_evidence.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parsed_metadata_reports_sliding_window_attention_capability() {
        let dir =
            std::env::temp_dir().join(format!("lsm-swa-capability-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let swa_path = dir.join("swa.gguf");
        let dense_path = dir.join("dense.gguf");
        write_test_gguf(
            &swa_path,
            &[(
                "llama.attention.sliding_window",
                TestMetadataValue::U32(4096),
            )],
        );
        write_test_gguf(
            &dense_path,
            &[("llama.attention.sliding_window", TestMetadataValue::U32(0))],
        );

        assert_eq!(
            parse_gguf_metadata(&swa_path).unwrap().capabilities.has_swa,
            Some(true)
        );
        assert_eq!(
            parse_gguf_metadata(&dense_path)
                .unwrap()
                .capabilities
                .has_swa,
            Some(false)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    fn path(name: &str) -> PathBuf {
        PathBuf::from(name)
    }

    #[test]
    fn quant_name_preserves_extended_q4_k_variants_over_metadata() {
        assert_eq!(
            quant_type_from_file_type(
                Some(15),
                &path("nvidia_Nemotron-3-Super-120B-A12B-Q4_K_L-00001-of-00003.gguf")
            )
            .as_deref(),
            Some("Q4_K_L")
        );
        assert_eq!(
            quant_type_from_file_type(Some(15), &path("model-Q4_K_XL.gguf")).as_deref(),
            Some("Q4_K_XL")
        );
        assert_eq!(
            quant_type_from_file_type(Some(15), &path("plain-model.gguf")).as_deref(),
            Some("Q4_K_M")
        );
    }

    #[test]
    fn quant_name_detects_specific_k_quant_suffixes() {
        let cases = [
            ("model-Q5_K_M.gguf", "Q5_K_M"),
            ("model-Q5_K_S.gguf", "Q5_K_S"),
            ("model-Q4_K_M.gguf", "Q4_K_M"),
            ("model-Q4_K_S.gguf", "Q4_K_S"),
            ("model-Q3_K_L.gguf", "Q3_K_L"),
            ("model-Q3_K_M.gguf", "Q3_K_M"),
            ("model-Q3_K_S.gguf", "Q3_K_S"),
            ("model-Q2_K_S.gguf", "Q2_K_S"),
            ("model-Q2_K.gguf", "Q2_K"),
        ];

        for (name, expected) in cases {
            assert_eq!(
                quant_type_from_name(&path(name)).as_deref(),
                Some(expected),
                "{name}"
            );
        }
    }

    #[test]
    fn quant_name_detects_newer_and_iq_variants() {
        let cases = [
            ("model-IQ4_XS.gguf", "IQ4_XS"),
            ("model-IQ4_NL.gguf", "IQ4_NL"),
            ("model-IQ3_XXS.gguf", "IQ3_XXS"),
            ("model-IQ3_XS.gguf", "IQ3_XS"),
            ("model-IQ3_M.gguf", "IQ3_M"),
            ("model-IQ3_S.gguf", "IQ3_S"),
            ("model-IQ2_XXS.gguf", "IQ2_XXS"),
            ("model-IQ2_XS.gguf", "IQ2_XS"),
            ("model-IQ2_M.gguf", "IQ2_M"),
            ("model-IQ2_S.gguf", "IQ2_S"),
            ("model-IQ1_M.gguf", "IQ1_M"),
            ("model-IQ1_S.gguf", "IQ1_S"),
            ("model-TQ1_0.gguf", "TQ1_0"),
            ("model-TQ2_0.gguf", "TQ2_0"),
            ("model-MXFP4_MOE.gguf", "MXFP4_MOE"),
            ("model-NVFP4.gguf", "NVFP4"),
            ("model-Q1_0.gguf", "Q1_0"),
            ("model-Q2_0.gguf", "Q2_0"),
        ];

        for (name, expected) in cases {
            assert_eq!(
                quant_type_from_name(&path(name)).as_deref(),
                Some(expected),
                "{name}"
            );
        }
    }

    #[test]
    fn quant_name_does_not_guess_precision_for_unknown_gguf() {
        assert_eq!(quant_type_from_name(&path("model.gguf")), None);
    }

    #[test]
    fn classify_file_distinguishes_models_projectors_and_imatrix() {
        assert_eq!(classify_gguf_file(&path("mmproj-model-f16.gguf")), "mmproj");
        assert_eq!(
            classify_gguf_file(&path("model-imatrix.dat.gguf")),
            "imatrix"
        );
        assert_eq!(classify_gguf_file(&path("model-Q4_K_M.gguf")), "model");
    }

    #[test]
    fn loopback_auth_policy_accepts_only_explicit_local_addresses() {
        for host in [" LOCALHOST ", "[::1]", "127.3.2.1", "::1"] {
            assert!(is_loopback_bind_host(host), "{host}");
        }
        for host in ["0.0.0.0", "::", "localhost.", "::ffff:127.0.0.1", "192.168.1.2", ""] {
            assert!(!is_loopback_bind_host(host), "{host}");
        }
    }

    #[test]
    fn network_authority_brackets_ipv6_hosts() {
        assert_eq!(format_host_port("127.0.0.1", 8080), "127.0.0.1:8080");
        assert_eq!(
            format_host_port("worker.local", 50052),
            "worker.local:50052"
        );
        assert_eq!(format_host_port("::1", 50052), "[::1]:50052");
        assert_eq!(format_host_port("[::1]", 50052), "[::1]:50052");
        assert_eq!(
            service_url("http", "::1", 8080, "", "/health"),
            "http://[::1]:8080/health"
        );
    }

    #[test]
    fn socket_resolution_accepts_ipv6_and_hostnames() {
        assert!(resolve_socket_addrs("::1", 50052)
            .unwrap()
            .iter()
            .any(std::net::SocketAddr::is_ipv6));
        assert!(!resolve_socket_addrs("localhost", 50052).unwrap().is_empty());
    }
}
