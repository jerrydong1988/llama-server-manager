use super::*;
use crate::engine_process::launch_path;
use std::{fs, io::Read, process::Stdio};

fn read_json(file: &Path) -> Result<Value, String> {
    let mut bytes = Vec::new();
    fs::File::open(file)
        .and_then(|f| f.take(1_048_577).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > 1_048_576 {
        return Err("Qwenox metadata exceeds 1 MiB".into());
    }
    serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes))
        .map_err(|e| e.to_string())
}
fn plain(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(['\\', ':']) {
            return Err("Invalid Qwenox component path".into());
        }
        path.push(part);
        let m = fs::symlink_metadata(&path)
            .map_err(|_| format!("Missing Qwenox component: {relative}"))?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes() & 1024 != 0 {
                return Err("Qwenox runtime cannot use reparse points".into());
            }
        }
        if m.is_symlink() {
            return Err("Qwenox runtime cannot use links".into());
        }
    }
    security::require_path_within_root(&path, root)?;
    Ok(path)
}
pub struct Installation {
    pub root: PathBuf,
    pub dir: PathBuf,
    pub version: String,
    pub digest: String,
    pub engine: PathBuf,
    hashes: BTreeMap<String, String>,
}
fn path_str(p: &Path) -> String {
    launch_path(&p.to_string_lossy())
}
impl Installation {
    pub fn load(root: &Path) -> Result<Self, String> {
        let manifest = plain(root, "runtime.json")?;
        let j = read_json(&manifest)?;
        let version = j["version"].as_str().ok_or("No Qwenox version")?;
        let rev = j["upstream_commit"].as_str().unwrap_or_default();
        let dir = format!("build/runtime/{version}");
        let b = &j["active"];
        if j["schema_version"] != 1
            || j["gpu_arch"] != "gfx1151"
            || !rev.starts_with(version)
            || rev.len() != 40
            || !rev.bytes().all(|x| x.is_ascii_hexdigit())
            || version.len() < 7
            || b["directory"] != dir
            || b["engine"] != "qwenox-engine-win.exe"
            || b["api_flash"] != "qwenox-api-flash-win.exe"
            || b["api_35b"] != "qwenox-api-35b-win.exe"
        {
            return Err("Unsupported Qwenox runtime.json layout".into());
        }
        let hashes: BTreeMap<String, String> =
            serde_json::from_value(j["sha256"].clone()).map_err(|e| e.to_string())?;
        let engine = plain(root, &format!("{dir}/qwenox-engine-win.exe"))?;
        Ok(Self {
            root: root.to_owned(),
            dir: root.join(dir),
            version: version.into(),
            engine,
            hashes,
            digest: security::executable_sha256(&manifest)?,
        })
    }
    pub fn from_exe(exe: &str) -> Result<Self, String> {
        let path = Path::new(exe);
        let root = path
            .ancestors()
            .nth(4)
            .ok_or("Select the Qwenox installation root")?;
        security::require_authorized_engine_root(root)?;
        let b = Self::load(root)?;
        if !crate::path_utils::paths_equal(&b.engine, path) {
            return Err("Qwenox engine path does not match runtime.json".into());
        }
        Ok(b)
    }
    pub fn api(&self, family: &str) -> String {
        path_str(&self.dir.join(if family == "35b" {
            "qwenox-api-35b-win.exe"
        } else {
            "qwenox-api-flash-win.exe"
        }))
    }
    fn verify(&self, path: &str) -> Result<PathBuf, String> {
        let file = plain(&self.root, path)?;
        let hash = self
            .hashes
            .get(path)
            .ok_or_else(|| format!("Qwenox hash missing for {path}"))?;
        if !hash.eq_ignore_ascii_case(&security::executable_sha256(&file)?) {
            return Err(format!("Qwenox file changed: {path}"));
        }
        Ok(file)
    }
    pub fn verify_package(&self) -> Result<(), String> {
        let prefix = format!("build/runtime/{}/", self.version);
        for name in [
            "qwenox-engine-win.exe",
            "qwenox-api-35b-win.exe",
            "qwenox-api-flash-win.exe",
            "amdhip64_7.dll",
            "amd_comgr.dll",
            "libhipblaslt.dll",
            "msvcp140.dll",
            "origami.dll",
            "rocblas.dll",
            "rocm_kpack.dll",
            "vcruntime140.dll",
            "vcruntime140_1.dll",
        ] {
            self.verify(&format!("{prefix}{name}"))?;
        }
        for lib in ["rocblas", "hipblaslt"] {
            let name = format!("{prefix}{lib}/library/gfx1151");
            let dir = plain(&self.root, &name)?;
            if !dir.is_dir()
                || !self
                    .hashes
                    .keys()
                    .any(|p| p.starts_with(&format!("{name}/")))
            {
                return Err(format!("Qwenox kernel database missing: {lib}"));
            }
        }
        self.verify("build/qwenox-memory-probe.exe")?;
        Ok(())
    }
    pub fn profiles(&self) -> Result<Value, String> {
        let file = self.root.join("data/launcher-profiles.json");
        if !file.exists() {
            return Ok(json!([]));
        }
        let j = read_json(&plain(&self.root, "data/launcher-profiles.json")?)?;
        let profiles = j["profiles"]
            .as_object()
            .ok_or("Unsupported Qwenox profiles")?;
        Ok(Value::Array(profiles.iter().take(256).map(|(name,v)|{
 let strval=|k:&str|v[k].as_str().unwrap_or_default().to_string();
 let path=|k:&str|{let p=strval(k); if p.is_empty(){p}else{path_str(&self.root.join(p))}};
 let num=|k:&str,default:u32|strval(k).parse::<u32>().unwrap_or(default);
 let gguf=v["weights_ver"]=="gguf";
 let id=strval("API_MODEL");
 let family=if id.to_ascii_lowercase().contains("35b")||num("ROPE_ORIGINAL_CTX",0)==1048576{"35b"}else{"flash"};
 let opt=|k:&str,d:&str|{let x=strval(k);if x.is_empty(){d.to_string()}else{x}};
 let q=QwenoxConfig{family:family.into(),api_model:id.clone(),
 tokenizer_path:path("TOKENIZER_DIR"),mtp_path:path(if gguf{"GGUF_MTP_FILE"}else{"MTP_FILE"}),
 ngram_path:if gguf{String::new()}else{path("NGRAM_FILE")},overlay_path:if gguf{String::new()}else{path("OVERLAY_FILE")},
 kv_pool_mode:opt("KV_POOL_MODE","auto"),kv_pool_tokens:num("KV_POOL_TOKENS",0),
 prefill_chunk:num("PREFILL_CHUNK",2048),mtp_gamma:num("MTP_GAMMA",0).try_into().unwrap_or(255),
 drafter:opt("GDEC_DRAFTER","auto"),gguf_native:opt("GGUF_NATIVE","bf16"),router_q8:num("ROUTER_Q8",0)!=0,
 rope_factor:num("ROPE_FACTOR",1),max_images:num("MAX_IMAGES",8),ram_checkpoints:num("RCKPT_MAX",8),
 disk_cache_gib:num("KVSNAP_MAX_GB",0),token_cache:strval("GDEC_API_TOKCACHE")!="0",
 startup_timeout_seconds:num("START_TIMEOUT",1800),..Default::default()};
 json!({"name":name,"model_path":path(if gguf{"GGUF_FILE"}else{"MODEL_FILE"}),"mmproj_path":path(if gguf{"GGUF_VISION_FILE"}else{"VISION_FILE"}),"ctx_size":num("MAX_CONTEXT",32768),"parallel":num("PARALLEL",1),"alias":id,"qwenox":q})
 }).collect()))
    }
    pub fn estimate(&self, c: &InstanceConfig) -> Result<Value, String> {
        let helper = self.verify("build/qwenox-memory-probe.exe")?;
        let q = &c.qwenox;
        let gguf = is_gguf(c);
        let mut values = json!({"MAX_CONTEXT":c.ctx_size.to_string(),"PARALLEL":c.parallel.to_string(),"KV_PAGED":"1","KV_POOL_TOKENS":pool(c).to_string(),"KV_POOL_MODE":q.kv_pool_mode,
 "PREFILL_CHUNK":q.prefill_chunk.to_string(),"MTP_GAMMA":q.mtp_gamma.to_string(),"GGUF_NATIVE":q.gguf_native,"ROUTER_Q8":u8::from(q.router_q8).to_string(),
 "NGRAM_FILE":q.ngram_path,"OVERLAY_FILE":q.overlay_path});
        for (k, p) in [
            ("FILE", &c.model_path),
            ("MTP_FILE", &q.mtp_path),
            ("VISION_FILE", &c.mmproj_path),
        ] {
            let name = if gguf {
                format!("GGUF_{k}")
            } else if k == "FILE" {
                "MODEL_FILE".into()
            } else {
                k.to_string()
            };
            values[name] = json!(p);
        }
        let temp = crate::utils::get_data_dir().join("qwenox").join("probe");
        fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
        let stem = uuid::Uuid::new_v4().to_string();
        let input = temp.join(format!("{stem}.request.json"));
        let result = temp.join(format!("{stem}.result.json"));
        let work = || -> Result<Value, String> {
            fs::write(
                &input,
                json!({"weights_ver":if gguf{"gguf"}else{"v2"},"values":values}).to_string(),
            )
            .map_err(|e| e.to_string())?;
            let mut cmd = crate::process_environment::external_command(helper);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000);
            }
            for (key, _) in std::env::vars_os() {
                let k = key.to_string_lossy().to_uppercase();
                if k.starts_with("GDEC_")
                    || k.starts_with("QWENOX_")
                    || k.starts_with("API_")
                    || k.starts_with("GGUF_")
                    || k.ends_with("_FILE")
                    || matches!(
                        k.as_str(),
                        "MAX_CONTEXT"
                            | "PARALLEL"
                            | "PREFILL_CHUNK"
                            | "KV_PAGED"
                            | "KV_POOL_TOKENS"
                            | "KV_POOL_MODE"
                    )
                {
                    cmd.env_remove(key);
                }
            }
            let mut child = cmd
                .current_dir(&temp)
                .arg("--request")
                .arg(&input)
                .arg(&result)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
            let start = std::time::Instant::now();
            loop {
                if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                    if !status.success() {
                        return Err("Qwenox memory probe failed".into());
                    }
                    break;
                }
                if start.elapsed() > Duration::from_secs(30) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Qwenox memory probe timed out".into());
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let mut v = read_json(&result)?;
            let expected = match (q.family.as_str(), gguf) {
                ("35b", true) => "qwen4_35b_gguf",
                ("35b", false) => "qwen4_35b_hgn",
                (_, true) => "flash_gguf",
                _ => "flash_hgn",
            };
            if v["available"] == true && v["backend"] != expected {
                v["allowed"] = json!(false);
                v["error"] = json!(format!(
                    "模型类型不匹配 / Expected {expected}, detected {}",
                    v["backend"]
                ));
            }
            Ok(v)
        };
        let response = work();
        let _ = fs::remove_file(input);
        let _ = fs::remove_file(result);
        response
    }
}
pub fn discover(root: &Path) -> Option<PathBuf> {
    if !cfg!(all(windows, target_arch = "x86_64")) || !root.join("runtime.json").is_file() {
        return None;
    }
    Installation::load(root).ok().map(|i| i.engine)
}
pub fn fingerprint(exe: &str) -> String {
    let Ok(b) = Installation::from_exe(exe) else {
        return String::new();
    };
    let mut key = format!("qx1:{}", b.digest);
    for path in [
        b.engine.clone(),
        b.api("35b").into(),
        b.api("flash").into(),
        b.root.join("build/qwenox-memory-probe.exe"),
    ] {
        let Ok(m) = fs::metadata(path) else {
            return String::new();
        };
        let Ok(t) = m.modified() else {
            return String::new();
        };
        key.push_str(&format!(":{}:{t:?}", m.len()));
    }
    key
}
