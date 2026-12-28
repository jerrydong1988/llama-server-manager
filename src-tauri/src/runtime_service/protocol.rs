use crate::models::{InstanceConfig, ProxyConfig, ProxyStatus, RunningInstance};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub use super::compatibility::{
    BACKGROUND_DETACH_CAPABILITY, CONFIG_SYNC_ACK_CAPABILITY, GUFO_ENGINE_CAPABILITY,
    KV_CHECKPOINT_CAPABILITY, ROUTER_LISTENER_CAPABILITY, ROUTER_USAGE_CAPABILITY,
    RUNTIME_ERROR_ACK_CAPABILITY, RUNTIME_PROTOCOL_VERSION,
};
pub const RUNTIME_STATE_SCHEMA_VERSION: u32 = 1;
pub const MAX_RUNTIME_FRAME_BYTES: usize = 8 * 1024 * 1024;
pub const LIVE_RATES: &str = "live_rates_v5";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeCheckpointLaunchSpec {
    #[serde(default)]
    pub eligibility_revision: u32,
    pub eligibility: crate::checkpoint::CheckpointEligibility,
    #[serde(default)]
    pub fingerprint: Option<crate::checkpoint::CheckpointFingerprint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeLaunchSpec {
    pub instance_id: String,
    pub config: InstanceConfig,
    pub engine_backend: String,
    /// Captured by the capability-validated Gufo foreground launch. Old specs
    /// retain their explicit draft argument until launched again from the GUI.
    #[serde(default)]
    pub gufo_draft_tokens_ignored: bool,
    pub command: Vec<String>,
    pub command_display: String,
    /// Captured only by a validated foreground launch; legacy replay fails closed.
    #[serde(default)]
    pub executable_sha256: String,
    pub workload: String,
    #[serde(default)]
    pub working_directory: Option<String>,
    #[serde(default)]
    pub checkpoint: Option<RuntimeCheckpointLaunchSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeServiceStatus {
    pub protocol_version: u32,
    pub service_version: String,
    pub service_pid: u32,
    #[serde(default)]
    pub attached_gui_pid: Option<u32>,
    #[serde(default)]
    pub live_upgrade_pending: bool,
    #[serde(default)]
    pub desired_instance_count: usize,
    /// Feature markers let a freshly updated GUI detect an older daemon from
    /// the same package version without breaking the v1 wire protocol.
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub config_revision: u64,
    pub background_enabled: bool,
    pub registered_for_login: bool,
    #[serde(default)]
    pub last_error: Option<String>,
    pub proxy: ProxyStatus,
    pub running: HashMap<String, RunningInstance>,
    #[serde(default)]
    pub health: HashMap<String, String>,
    #[serde(default)]
    pub monitoring: HashMap<String, crate::commands::monitoring::MonitoringFrame>,
    #[serde(default)]
    pub performance: HashMap<String, serde_json::Value>,
    #[serde(default)]
    pub checkpoints: HashMap<String, crate::checkpoint::CheckpointStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "command", content = "payload", rename_all = "snake_case")]
pub enum RuntimeCommand {
    Ping,
    Heartbeat {
        gui_pid: u32,
    },
    GetStatus,
    LiveRates,
    ExitProgress,
    SyncConfig {
        revision: u64,
        proxy_config: ProxyConfig,
        instances: HashMap<String, InstanceConfig>,
    },
    /// Atomically synchronizes the GUI snapshot, verifies that every managed
    /// workload is owned by this daemon, and only then enables detached mode.
    PrepareBackgroundDetach {
        revision: u64,
        proxy_config: ProxyConfig,
        instances: HashMap<String, InstanceConfig>,
        expected_running: HashMap<String, RunningInstance>,
    },
    StartInstance {
        spec: Box<RuntimeLaunchSpec>,
    },
    StopIdleInstance {
        instance_id: String,
        guard: crate::commands::server::service_ops::IdleGuard,
    },
    StopInstance {
        instance_id: String,
    },
    ClearCheckpoint {
        instance_id: String,
    },
    ClearLastError,
    StartProxy,
    StopProxy,
    PrepareLiveUpgrade,
    CancelLiveUpgrade,
    RetireIfIdle,
    SetBackgroundEnabled {
        enabled: bool,
    },
    Shutdown {
        stop_instances: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeRequest {
    pub protocol_version: u32,
    pub request_id: String,
    pub token: String,
    pub command: RuntimeCommand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "result", content = "payload", rename_all = "snake_case")]
pub enum RuntimeReply {
    Pong,
    Ack,
    Status(Box<RuntimeServiceStatus>),
    Instance(Box<RunningInstance>),
    CheckpointStatus(crate::checkpoint::CheckpointStatus),
    ProxyStatus(ProxyStatus),
    LiveRates(Vec<crate::commands::live_rates::LiveView>),
    ExitProgress(Option<crate::exit_progress::Progress>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeResponse {
    pub protocol_version: u32,
    pub request_id: String,
    pub reply: Option<RuntimeReply>,
    pub error: Option<String>,
}

impl RuntimeResponse {
    pub fn success(request_id: String, reply: RuntimeReply) -> Self {
        Self {
            protocol_version: RUNTIME_PROTOCOL_VERSION,
            request_id,
            reply: Some(reply),
            error: None,
        }
    }

    pub fn failure(request_id: String, error: impl Into<String>) -> Self {
        Self {
            protocol_version: RUNTIME_PROTOCOL_VERSION,
            request_id,
            reply: None,
            error: Some(error.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedRuntimeState {
    pub schema_version: u32,
    pub config_revision: u64,
    pub background_enabled: bool,
    pub proxy_config: ProxyConfig,
    pub instances: HashMap<String, InstanceConfig>,
    pub desired_instances: HashMap<String, RuntimeLaunchSpec>,
    pub running: HashMap<String, RunningInstance>,
}

impl Default for PersistedRuntimeState {
    fn default() -> Self {
        Self {
            schema_version: RUNTIME_STATE_SCHEMA_VERSION,
            config_revision: 0,
            background_enabled: false,
            proxy_config: ProxyConfig::default(),
            instances: HashMap::new(),
            desired_instances: HashMap::new(),
            running: HashMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_round_trip_preserves_tagged_command() {
        let request = RuntimeRequest {
            protocol_version: RUNTIME_PROTOCOL_VERSION,
            request_id: "request-1".into(),
            token: "secret".into(),
            command: RuntimeCommand::SetBackgroundEnabled { enabled: true },
        };
        let json = serde_json::to_string(&request).unwrap();
        let decoded: RuntimeRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            decoded.command,
            RuntimeCommand::SetBackgroundEnabled { enabled: true }
        ));
    }

    #[test]
    fn error_acknowledgement_command_uses_a_payload_free_wire_shape() {
        let request = RuntimeRequest {
            protocol_version: RUNTIME_PROTOCOL_VERSION,
            request_id: "request-2".into(),
            token: "secret".into(),
            command: RuntimeCommand::ClearLastError,
        };
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["command"]["command"], "clear_last_error");
        assert!(json["command"].get("payload").is_none());

        let decoded: RuntimeRequest = serde_json::from_value(json).unwrap();
        assert!(matches!(decoded.command, RuntimeCommand::ClearLastError));
    }

    #[test]
    fn checkpoint_clear_command_round_trip_preserves_the_exact_instance() {
        let request = RuntimeRequest {
            protocol_version: RUNTIME_PROTOCOL_VERSION,
            request_id: "checkpoint-clear".into(),
            token: "secret".into(),
            command: RuntimeCommand::ClearCheckpoint {
                instance_id: "instance-1".into(),
            },
        };
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["command"]["command"], "clear_checkpoint");
        assert_eq!(json["command"]["payload"]["instance_id"], "instance-1");
        let decoded: RuntimeRequest = serde_json::from_value(json).unwrap();
        assert!(matches!(
            decoded.command,
            RuntimeCommand::ClearCheckpoint { instance_id } if instance_id == "instance-1"
        ));
    }

    #[test]
    fn persisted_state_accepts_missing_future_fields() {
        let state: PersistedRuntimeState = serde_json::from_str("{}").unwrap();
        assert_eq!(state.schema_version, 1);
        assert!(!state.background_enabled);
        assert!(state.desired_instances.is_empty());
    }

    #[test]
    fn launch_spec_accepts_payloads_without_checkpoint_metadata() {
        let value = serde_json::json!({
            "instance_id": "legacy-instance",
            "config": crate::models::InstanceConfig::default(),
            "engine_backend": "test",
            "command": ["llama-server"],
            "command_display": "llama-server",
            "workload": "inference",
            "working_directory": null,
        });
        let spec: RuntimeLaunchSpec = serde_json::from_value(value).unwrap();
        assert!(spec.checkpoint.is_none());
    }

    #[test]
    fn status_accepts_payloads_from_the_first_runtime_schema() {
        let value = serde_json::json!({
            "protocol_version": RUNTIME_PROTOCOL_VERSION,
            "service_version": "2.9.30",
            "service_pid": 42,
            "background_enabled": false,
            "registered_for_login": false,
            "proxy": ProxyStatus {
                running: false,
                bound_addr: "127.0.0.1:11435".into(),
                active_routes: 0,
                healthy_routes: 0,
                unhealthy_routes: 0,
                in_flight_requests: 0,
                total_requests: 0,
            admission: None,
                last_error: None,
            },
            "running": {},
        });
        let status: RuntimeServiceStatus = serde_json::from_value(value).unwrap();
        assert_eq!(status.config_revision, 0);
        assert!(status.capabilities.is_empty());
        assert!(status.last_error.is_none());
        assert!(status.health.is_empty());
        assert!(status.monitoring.is_empty());
        assert!(status.performance.is_empty());
        assert!(status.checkpoints.is_empty());
    }

    #[test]
    fn background_detach_command_round_trip_preserves_expected_workloads() {
        let expected = RunningInstance {
            private_console: false,
            graceful_exit_safe: false,
            instance_id: "instance-1".into(),
            pid: 42,
            port: 8080,
            host: "127.0.0.1".into(),
            start_time: 100,
            executable_path: "/tmp/llama-server".into(),
            telemetry_session_id: None,
            workload: "inference".into(),
            launch_config: None,
        };
        let request = RuntimeRequest {
            protocol_version: RUNTIME_PROTOCOL_VERSION,
            request_id: "detach-1".into(),
            token: "secret".into(),
            command: RuntimeCommand::PrepareBackgroundDetach {
                revision: 7,
                proxy_config: ProxyConfig::default(),
                instances: HashMap::new(),
                expected_running: [("instance-1".to_string(), expected)].into_iter().collect(),
            },
        };
        let decoded: RuntimeRequest =
            serde_json::from_str(&serde_json::to_string(&request).unwrap()).unwrap();
        match decoded.command {
            RuntimeCommand::PrepareBackgroundDetach {
                revision,
                expected_running,
                ..
            } => {
                assert_eq!(revision, 7);
                assert_eq!(expected_running["instance-1"].pid, 42);
            }
            _ => panic!("unexpected command variant"),
        }
    }
}
