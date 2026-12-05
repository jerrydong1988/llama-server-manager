use super::{read_gguf_string, read_u32, read_u64, GgufParseBudget, GgufReader};
use std::collections::BTreeMap;
use std::io::{Read, Seek};
use std::path::Path;

pub(crate) const PLE: &str = "per_layer_token_embd.weight";

#[derive(Default)]
pub(crate) struct GgufLayout {
    pub tensor_count: u64,
    pub tensors: BTreeMap<String, Vec<u64>>,
    pub split_no: Option<u16>,
    pub split_count: Option<u16>,
    pub total_tensors: Option<u32>,
    pub ple_width: Option<u32>,
    offsets: Vec<u64>,
    sizes: Vec<u64>,
    ple_type: Option<u32>,
    alignment: Option<u32>,
}

impl GgufLayout {
    pub fn read(path: &Path) -> Result<Self, String> {
        let source = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let length = source.metadata().map_err(|e| e.to_string())?.len();
        let mut reader = GgufReader::new(source, length);
        let mut layout = Self::default();
        super::parse_gguf_with_layout(path, &mut reader, &mut layout, true)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(layout)
    }

    pub fn is_engram(&self) -> bool {
        self.tensor_count == 1 && self.tensors.contains_key(PLE)
    }

    pub fn engram_quant(&self) -> Option<&'static str> {
        if !self.is_engram() {
            return None;
        }
        match self.ple_type? {
            0 => Some("F32"),
            1 => Some("F16"),
            6 => Some("Q5_0"),
            7 => Some("Q5_1"),
            8 => Some("Q8_0"),
            20 => Some("IQ4_NL"),
            30 => Some("BF16"),
            _ => None,
        }
    }

    pub fn matches_missing_table(&self, shape: &[u64]) -> bool {
        if self.offsets.is_empty() || self.offsets.len() != self.sizes.len() {
            return false;
        }
        let rows = self
            .offsets
            .iter()
            .zip(&self.sizes)
            .map(|(o, s)| o.saturating_add(*s))
            .max();
        shape.len() == 2
            && self.ple_width.map(u64::from) == Some(shape[0])
            && rows.is_some_and(|required| required > 0 && shape[1] >= required)
    }

    pub(super) fn read_key<R: Read + Seek>(
        &mut self,
        file: &mut GgufReader<R>,
        key: &str,
        ty: u32,
    ) -> Result<bool, String> {
        match (key, ty) {
            ("split.no" | "split.count", 2) => {
                let mut buf = [0; 2];
                file.read_exact(&mut buf).map_err(|e| e.to_string())?;
                let value = u16::from_le_bytes(buf);
                if key == "split.no" {
                    self.split_no = Some(value);
                } else {
                    self.split_count = Some(value);
                }
            }
            ("split.tensors.count", 4 | 5) => self.total_tensors = Some(read_u32(file)?),
            ("general.alignment", 4) => self.alignment = Some(read_u32(file)?),
            (_, 4) if key.ends_with(".embedding_length_per_layer_input") => {
                self.ple_width = Some(read_u32(file)?)
            }
            (_, 9)
                if key.ends_with(".ple.head_offsets") || key.ends_with(".ple.head_vocab_sizes") =>
            {
                let elem = read_u32(file)?;
                let count = read_u64(file)?;
                if count > 4096 || !matches!(elem, 4 | 10) {
                    return Err("invalid PLE head array".into());
                }
                let target = if key.ends_with("head_offsets") {
                    &mut self.offsets
                } else {
                    &mut self.sizes
                };
                for _ in 0..count {
                    target.push(if elem == 4 {
                        u64::from(read_u32(file)?)
                    } else {
                        read_u64(file)?
                    });
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub(super) fn read_tensors<R: Read + Seek>(
        &mut self,
        file: &mut GgufReader<R>,
        budget: &mut GgufParseBudget,
    ) -> Result<(), String> {
        // Metadata-only first shards may end immediately after the last KV value.
        if self.tensor_count == 0 {
            return Ok(());
        }
        if self.tensor_count > 65536 {
            return Err("GGUF tensor directory is too large".into());
        }
        let mut required_bytes = 0;
        for _ in 0..self.tensor_count {
            let name = read_gguf_string(file, budget)?;
            let rank = read_u32(file)?;
            if !(1..=4).contains(&rank) {
                return Err("invalid GGUF tensor rank".into());
            }
            let mut shape = Vec::with_capacity(rank as usize);
            for _ in 0..rank {
                shape.push(read_u64(file)?);
            }
            if shape.contains(&0) {
                return Err("invalid GGUF tensor dimensions".into());
            }
            let ty = read_u32(file)?;
            let offset = read_u64(file)?;
            let mut len = 1;
            if name == PLE {
                self.ple_type = Some(ty);
                let block = match ty {
                    0 => Some((1, 4)),
                    1 | 30 => Some((1, 2)),
                    6 => Some((32, 22)),
                    7 => Some((32, 24)),
                    8 => Some((32, 34)),
                    20 => Some((32, 18)),
                    _ => None,
                };
                if let Some((width, bytes)) = block {
                    if shape[0] % width != 0 {
                        return Err("invalid PLE row width".into());
                    }
                    len = shape
                        .iter()
                        .skip(1)
                        .try_fold(shape[0] / width, |n, d| n.checked_mul(*d))
                        .and_then(|n| n.checked_mul(bytes))
                        .ok_or("invalid PLE table size")?;
                }
            }
            required_bytes = required_bytes.max(
                offset
                    .checked_add(len)
                    .ok_or("invalid GGUF tensor offset")?,
            );
            if self.tensors.insert(name, shape).is_some() {
                return Err("duplicate GGUF tensor".into());
            }
        }
        let align = u64::from(self.alignment.unwrap_or(32));
        if !align.is_power_of_two() || align > 1024 * 1024 {
            return Err("invalid GGUF alignment".into());
        }
        if file
            .position
            .next_multiple_of(align)
            .saturating_add(required_bytes)
            > file.length
        {
            return Err("GGUF tensor data exceeds file size".into());
        }
        Ok(())
    }
}
