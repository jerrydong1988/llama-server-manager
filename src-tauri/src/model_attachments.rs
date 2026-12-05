use crate::model_artifacts::parse_model_shard_name;
use crate::models::InstanceConfig;
use crate::utils::gguf_layout::{GgufLayout, PLE};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub(crate) fn supported_file(path: &Path) -> bool {
    path.extension()
        .and_then(|v| v.to_str())
        .is_some_and(|v| v.eq_ignore_ascii_case("gguf") || v.eq_ignore_ascii_case("gguf_file"))
}

pub(crate) fn csv_field(path: &str) -> String {
    if path.contains([',', '"']) {
        format!("\"{}\"", path.replace('"', "\"\""))
    } else {
        path.to_owned()
    }
}

fn authorized(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() || !supported_file(path) {
        return Err(format!("Expected a local GGUF file: {}", path.display()));
    }
    crate::security::require_authorized_model_path(path)
        .map_err(|e| format!("{}: {e}", path.display()))
}

// Resolve the same numbered siblings, relocated splits and appended tensors as llama.cpp.
// Only a single pure external PLE may substitute a missing table-only numbered shard.
pub(crate) fn resolve(model: &Path, extras: &[String]) -> Result<Vec<PathBuf>, String> {
    resolve_with(model, extras, authorized)
}

fn resolve_with(
    model: &Path,
    extras: &[String],
    authorized: impl Fn(&Path) -> Result<PathBuf, String>,
) -> Result<Vec<PathBuf>, String> {
    let main = authorized(model)?;
    let layout = GgufLayout::read(&main)?;
    let total = layout.split_count.unwrap_or(1);
    if layout.is_engram()
        || (layout.tensor_count == 0 && total <= 1)
        || layout.split_no.unwrap_or(0) != 0
    {
        return Err(format!(
            "Select the first backbone GGUF: {}",
            model.display()
        ));
    }
    let filename = model
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or("Invalid model filename")?;
    let mut backbones = vec![model.to_owned()];
    if total > 1 {
        let shard = parse_model_shard_name(filename)
            .filter(|s| s.index == 1 && s.total == u32::from(total))
            .ok_or_else(|| format!("Invalid first shard name: {filename}"))?;
        backbones
            .extend((2..=total).map(|i| {
                model.with_file_name(format!("{}-{i:05}-of-{total:05}.gguf", shard.base))
            }));
    }
    let backbone_names: HashMap<_, _> = backbones
        .iter()
        .enumerate()
        .map(|(i, p)| (p.file_name().unwrap().to_owned(), i))
        .collect();
    let mut seen = HashSet::from([crate::path_utils::path_identity_key(&main)]);
    let mut replaced_slots = HashSet::new();
    let mut appended = Vec::new();
    let mut external_shape = None;
    for value in extras {
        let input = Path::new(value);
        let path = authorized(input)?;
        if !seen.insert(crate::path_utils::path_identity_key(&path)) {
            return Err(format!("Duplicate model file: {value}"));
        }
        if let Some(&index) = input.file_name().and_then(|n| backbone_names.get(n)) {
            if index == 0 || !replaced_slots.insert(index) {
                return Err(format!("Duplicate backbone split: {value}"));
            }
            backbones[index] = path;
        } else {
            let extra = GgufLayout::read(&path)?;
            if extra.tensor_count == 0 {
                return Err(format!("Empty GGUF attachment: {value}"));
            }
            if extra.is_engram() && external_shape.replace(extra.tensors[PLE].clone()).is_some() {
                return Err(format!("Only one Engram table can be selected: {value}"));
            }
            appended.push((path, extra));
        }
    }

    let mut effective = vec![main];
    let mut tensors: HashSet<_> = layout.tensors.keys().cloned().collect();
    let mut original_shape = layout.tensors.get(PLE).cloned();
    let mut skipped = 0;
    let mut missing = None;
    for (i, candidate) in backbones.iter().enumerate().skip(1) {
        if !candidate
            .try_exists()
            .map_err(|e| format!("{}: {e}", candidate.display()))?
        {
            if external_shape.is_none() {
                return Err(format!("Missing backbone shard: {}", candidate.display()));
            }
            skipped += 1;
            missing = Some(candidate);
            continue;
        }
        let path = authorized(candidate)?;
        let shard = GgufLayout::read(&path)?;
        if shard.split_no.map(usize::from) != Some(i)
            || shard.split_count.is_some_and(|n| n != total)
        {
            return Err(format!("Invalid split numbering: {}", path.display()));
        }
        if let Some(shape) = shard.tensors.get(PLE) {
            original_shape = Some(shape.clone());
        }
        if external_shape.is_some() && shard.is_engram() {
            skipped += 1;
            continue;
        }
        for name in shard.tensors.keys() {
            if !tensors.insert(name.clone()) {
                return Err(format!("Duplicate tensor {name}: {}", path.display()));
            }
        }
        effective.push(path);
    }
    if let Some(shape) = external_shape.as_ref() {
        let compatible = original_shape.as_ref().map_or_else(
            || layout.matches_missing_table(shape),
            |original| original == shape,
        );
        if !compatible
            || (missing.is_some() && original_shape.is_some())
            || (skipped > 0
                && (skipped != 1 || layout.total_tensors != Some(tensors.len() as u32 + 1)))
        {
            return Err(format!(
                "Engram shape or backbone tensor count mismatch: {} ({shape:?})",
                missing.map_or(model, PathBuf::as_path).display()
            ));
        }
        tensors.remove(PLE);
    }
    for (path, extra) in appended {
        for name in extra.tensors.into_keys() {
            if !tensors.insert(name.clone()) {
                return Err(format!("Conflicting tensor {name}: {}", path.display()));
            }
        }
        effective.push(path);
    }
    Ok(effective)
}

fn attachment_only(path: &Path) -> bool {
    use std::io::Read;
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf_file"))
    {
        return true;
    }
    // A full GGUF metadata walk is unnecessary for ordinary multi-tensor backbones.
    let mut header = [0; 16];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_ok()
        && &header[..4] == b"GGUF"
        && u64::from_le_bytes(header[8..].try_into().unwrap()) == 1
        && GgufLayout::read(path).is_ok_and(|layout| layout.is_engram())
}

pub(crate) fn validate_command(config: &InstanceConfig, args: &[String]) -> Result<(), String> {
    if crate::gufo::is_gufo(config) || config.launch_mode.eq_ignore_ascii_case("manual") {
        return Ok(());
    }
    let mut actual = Vec::new();
    let mut model_values = Vec::new();
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
        match flag {
            "--ple" | "--shard" | "-m" | "--model" => {
                let value = inline
                    .or_else(|| iter.next().map(String::as_str))
                    .ok_or("Missing GGUF argument value")?;
                if matches!(flag, "-m" | "--model") {
                    model_values.push(value);
                } else {
                    actual.push(value);
                }
            }
            _ => {}
        }
    }
    let expected: Vec<_> = config
        .model_extra_files
        .iter()
        .map(|p| csv_field(p))
        .collect();
    if actual != expected {
        return Err("Command attachments differ from the configured GGUF files".into());
    }
    for path in [config.model_path.as_str(), config.draft_model_path.as_str()] {
        if !path.is_empty() && attachment_only(Path::new(path)) {
            return Err(format!(
                "Select a backbone model and add this file under Engram: {path}"
            ));
        }
    }
    let main = Path::new(&config.model_path);
    if expected.is_empty()
        && main.is_file()
        && main
            .file_name()
            .and_then(|f| f.to_str())
            .and_then(parse_model_shard_name)
            .is_some()
        && crate::model_artifacts::resolve_model_artifacts(main).is_err()
    {
        return Err(format!(
            "Incomplete numbered GGUF set; select the missing shard or a compatible Engram: {}",
            main.display()
        ));
    }
    if !expected.is_empty() {
        if args.iter().any(|arg| {
            matches!(
                arg.split('=').next(),
                Some(
                    "-hf"
                        | "--hf-repo"
                        | "-hfr"
                        | "--model-url"
                        | "-mu"
                        | "--docker-repo"
                        | "-dr"
                        | "--models-preset"
                        | "--models-dir"
                )
            )
        }) {
            return Err("GGUF attachments require a local backbone path".into());
        }
        if model_values != [config.model_path.as_str()] {
            return Err("GGUF attachments require one local backbone".into());
        }
        resolve(Path::new(&config.model_path), &config.model_extra_files)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Directory(PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn directory() -> Directory {
        let path = std::env::temp_dir().join(format!("lsm-附件, files-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Directory(path)
    }
    fn string(b: &mut Vec<u8>, s: &str) {
        b.extend((s.len() as u64).to_le_bytes());
        b.extend(s.bytes());
    }
    fn key(b: &mut Vec<u8>, name: &str, ty: u32) {
        string(b, name);
        b.extend(ty.to_le_bytes());
    }
    fn fixture(path: &Path, split: (u16, u16), count: i32, tensor: &str, width: u64) {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(1u64.to_le_bytes());
        b.extend(6u64.to_le_bytes());
        for (name, n) in [("split.no", split.0), ("split.count", split.1)] {
            key(&mut b, name, 2);
            b.extend(n.to_le_bytes());
        }
        key(&mut b, "split.tensors.count", 5);
        b.extend(count.to_le_bytes());
        key(&mut b, "qwen4exp.embedding_length_per_layer_input", 4);
        b.extend(32u32.to_le_bytes());
        for (name, n) in [
            ("qwen4exp.ple.head_offsets", 0u64),
            ("qwen4exp.ple.head_vocab_sizes", 2),
        ] {
            key(&mut b, name, 9);
            b.extend(10u32.to_le_bytes());
            b.extend(1u64.to_le_bytes());
            b.extend(n.to_le_bytes());
        }
        string(&mut b, tensor);
        b.extend(2u32.to_le_bytes());
        b.extend(width.to_le_bytes());
        b.extend(2u64.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.resize(b.len().next_multiple_of(32) + width as usize * 8, 0);
        fs::write(path, b).unwrap();
    }
    fn resolved(model: &Path, extras: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
        let paths = extras
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        resolve_with(model, &paths, |p| {
            fs::canonicalize(p).map_err(|e| e.to_string())
        })
    }
    #[test]
    fn replaced_table_may_be_absent_but_other_weights_must_be_complete() {
        let dir = directory();
        let main = dir.0.join("model-00001-of-00004.gguf");
        let b = dir.0.join("model-00002-of-00004.gguf");
        let c = dir.0.join("model-00003-of-00004.gguf");
        let bundled = dir.0.join("model-00004-of-00004.gguf");
        let q8 = dir.0.join("outside table.gguf_file");
        for (i, p, name) in [
            (0, &main, "a"),
            (1, &b, "b"),
            (2, &c, "c"),
            (3, &bundled, PLE),
        ] {
            fixture(p, (i, 4), 4, name, 32);
        }
        fixture(&q8, (0, 1), 1, PLE, 32);
        let extras = std::slice::from_ref(&q8);
        let effective = resolved(&main, extras).unwrap();
        assert_eq!(effective.len(), 4);
        assert_eq!(effective.last(), Some(&fs::canonicalize(&q8).unwrap()));
        assert!(!effective.contains(&fs::canonicalize(&bundled).unwrap()));
        fs::remove_file(&bundled).unwrap();
        assert_eq!(resolved(&main, extras).unwrap(), effective);
        assert!(resolved(&main, &[]).is_err());
        assert!(resolved(&main, &[q8.clone(), q8.clone()]).is_err());
        let other = dir.0.join("different.gguf");
        fixture(&other, (0, 1), 1, PLE, 32);
        assert!(resolved(&main, &[q8.clone(), other.clone()]).is_err());
        fixture(&other, (0, 1), 1, PLE, 64);
        assert!(resolved(&main, &[other]).is_err());
        let store = crate::checkpoint::CheckpointStore::new(&dir.0);
        let before = store.hash_model_attachment_files(&effective).unwrap();
        let mut bytes = fs::read(&q8).unwrap();
        *bytes.last_mut().unwrap() = 3;
        fs::write(&q8, bytes).unwrap();
        assert_ne!(
            before,
            store.hash_model_attachment_files(&effective).unwrap()
        );
        fs::remove_file(&b).unwrap();
        assert!(resolved(&main, extras).is_err());
        assert!(attachment_only(&q8));
    }
    #[test]
    fn metadata_only_first_shard_accepts_a_replacement_for_the_fourth_file() {
        let dir = directory();
        let first = dir.0.join("Flash-00001-of-00004.gguf");
        fixture(&first, (0, 4), 3, "backbone.weight", 32);
        let mut bytes = fs::read(&first).unwrap();
        let tensor = b"backbone.weight";
        let start = bytes
            .windows(tensor.len())
            .position(|s| s == tensor)
            .unwrap()
            - 8;
        bytes.truncate(start);
        bytes[8..16].copy_from_slice(&0u64.to_le_bytes());
        fs::write(&first, bytes).unwrap();
        for (i, name) in [(1, "block_a"), (2, "block_b")] {
            fixture(
                &dir.0.join(format!("Flash-{:05}-of-00004.gguf", i + 1)),
                (i, 4),
                3,
                name,
                32,
            );
        }
        let q8 = dir.0.join("external.gguf_file");
        fixture(&q8, (0, 1), 1, PLE, 32);
        let paths = resolved(&first, std::slice::from_ref(&q8)).unwrap();
        assert_eq!(paths.len(), 4);
        assert_eq!(paths.first(), Some(&fs::canonicalize(&first).unwrap()));
        assert_eq!(paths.last(), Some(&fs::canonicalize(&q8).unwrap()));
    }

    #[test]
    fn paths_are_single_csv_fields_for_each_engine_argument() {
        assert_eq!(
            csv_field(r"D:\中文 folder\Q8.gguf_file"),
            r"D:\中文 folder\Q8.gguf_file"
        );
        assert_eq!(csv_field("models/a,b.gguf"), "\"models/a,b.gguf\"");
        assert_eq!(csv_field("a\"b"), "\"a\"\"b\"");
    }
}
