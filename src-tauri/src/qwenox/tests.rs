use super::*;
fn config() -> InstanceConfig {
    InstanceConfig {
        engine_kind: EngineKind::Qwenox,
        host: "127.0.0.1".into(),
        port: 18871,
        ctx_size: 32768,
        parallel: 2,
        alias: "route-name".into(),
        qwenox: QwenoxConfig {
            api_model: "local-35b".into(),
            ..Default::default()
        },
        ..Default::default()
    }
}
#[test]
fn old_instances_default_to_llama_and_qwenox_requires_its_own_engine() {
    let legacy: InstanceConfig = serde_json::from_value(json!({"id":"prior"})).unwrap();
    assert_eq!(legacy.engine_kind, EngineKind::LlamaCpp);
    assert_eq!(legacy.qwenox, QwenoxConfig::default());
    assert!(!enabled(&legacy));
    assert_eq!(
        EngineKind::for_executable("qwenox-engine-win.exe"),
        if cfg!(windows) {
            EngineKind::Qwenox
        } else {
            EngineKind::LlamaCpp
        }
    );
    assert_eq!(
        EngineKind::for_executable("my-qwenox-engine-win.exe"),
        EngineKind::LlamaCpp
    );
    assert!(serde_json::from_value::<QwenoxConfig>(json!({"extra_env":{"PATH":"bogus"}})).is_err());
}
#[test]
fn api_list_and_http_status_are_not_proof_of_readiness() {
    let mut c = config();
    let h = json!({"status":"ok","engine_info_ready":true,"api_key_required":false,"slot_ctx":32768,"model":"local-35b","slots":2});
    let models = json!({"data":[{"id":"local-35b"},{"id":"local-35b-greedy"}]});
    let kv = json!({"nslots":2,"slot_ctx":32768,"pool_tokens":65536,"slots":[{"slot":0,"busy":true,"tokens":256},{"slot":1,"busy":false,"tokens":0}]});
    assert!(status::matches(&c, &h, &models, &kv));
    assert!(!status::matches(&c, &h, &models, &Value::Null));
    assert!(!status::matches(
        &c,
        &h,
        &json!({"data":[{"id":"local-35b-greedy"}]}),
        &kv
    ));
    let mut stale = h.clone();
    stale["engine_info_ready"] = json!(false);
    assert!(!status::matches(&c, &stale, &models, &kv));
    c.api_key = "test".into();
    assert!(!status::matches(&c, &h, &models, &kv));
    assert_eq!(status::slots(&kv)[0]["is_processing"], true);
    assert_eq!(status::slots(&kv)[0]["n_past"], 256);
    assert!(!status::owned(&c));
}
#[test]
fn capacity_and_bind_conflicts_are_explicit() {
    let mut c = config();
    assert_eq!(internal_port(&c), 18870);
    assert_eq!(pool(&c), 65536);
    c.qwenox.kv_pool_mode = "shared".into();
    c.qwenox.kv_pool_tokens = 32768;
    assert_eq!(pool(&c), 32768);
    c.qwenox.engine_port = c.port;
    assert!(validate(&c).is_err());
    c.qwenox.engine_port = 0;
    c.host = "0.0.0.0".into();
    assert!(validate(&c).is_err());
    c.host = "127.0.0.1".into();
    c.kv_checkpoint.enabled = true;
    assert!(validate(&c).is_err());
    assert_eq!(model(&c), "local-35b");
}
#[test]
fn versioned_discovery_and_profiles_keep_credentials_out() {
    let root = std::env::temp_dir().join(format!("qx-test-{}", uuid::Uuid::new_v4()));
    let dir = root.join("build/runtime/aaaaaaa");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("qwenox-engine-win.exe"), b"not an executable").unwrap();
    let mut doc = json!({"schema_version":1,"gpu_arch":"gfx1151","version":"aaaaaaa","upstream_commit":"a".repeat(40),"sha256":{},
  "active":{"directory":"build/runtime/aaaaaaa","engine":"qwenox-engine-win.exe","api_flash":"qwenox-api-flash-win.exe","api_35b":"qwenox-api-35b-win.exe"}});
    let manifest = root.join("runtime.json");
    std::fs::write(&manifest, doc.to_string()).unwrap();
    let install = Installation::load(&root).unwrap();
    assert!(install.verify_package().is_err());
    std::fs::create_dir(root.join("data")).unwrap();
    std::fs::write(root.join("data/launcher-profiles.json"),json!({"profiles":{"Flash":{"weights_ver":"gguf",
 "API_KEY":"never-export","API_MODEL":"flash","GGUF_FILE":"models/m.gguf","MAX_CONTEXT":"393216","PARALLEL":"2","GDEC_API_ADMIN_KEY":"never-export","KVSNAP_DIR":"never-export","ENGINE_HOST":"never-export"}}}).to_string()).unwrap();
    let profiles = install.profiles().unwrap();
    assert!(!profiles.to_string().contains("never-export"));
    assert_eq!(profiles[0]["parallel"], 2);
    assert_eq!(profiles[0]["ctx_size"], 393216);
    assert_eq!(profiles[0]["qwenox"]["family"], "flash");
    doc["active"]["directory"] = json!("../../outside");
    std::fs::write(manifest, doc.to_string()).unwrap();
    assert!(Installation::load(&root).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}
