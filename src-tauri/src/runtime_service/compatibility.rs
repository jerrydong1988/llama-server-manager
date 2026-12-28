//! The GUI and the installer protect the same live-host contract. Additive,
//! optional RPCs need not change it. Changing a required capability or the
//! wire version also changes the installer's compatibility rendezvous.
pub const RUNTIME_PROTOCOL_VERSION: u32 = 1;
pub const BACKGROUND_DETACH_CAPABILITY: &str = "background_detach_v1";
pub const RUNTIME_ERROR_ACK_CAPABILITY: &str = "runtime_error_ack_v1";
pub const CONFIG_SYNC_ACK_CAPABILITY: &str = "config_sync_ack_v1";
pub const FLM_ENGINE_CAPABILITY: &str = "fastflowlm_engine_v1";
// A same-version v1 host does not publish live inference frames or completed
// Qwenox requests. The installer and desktop must select the new host image.
pub const QWENOX_ENGINE_CAPABILITY: &str = "qwenox_engine_v2";
pub const GUFO_ENGINE_CAPABILITY: &str = "gufo_engine_v6";
pub const EXIT_PROGRESS_CAPABILITY: &str = "checkpoint_exit_progress_v1";
pub const KV_CHECKPOINT_CAPABILITY: &str = "kv_checkpoint_v5_unverified_reuse";
pub const ROUTER_USAGE_CAPABILITY: &str = "router_usage_v6";
pub const ROUTER_LISTENER_CAPABILITY: &str = "router_listener_no_inherit_v2_authorized_replay";
pub const LIVE_UPGRADE_CAPABILITY: &str = "live_desktop_upgrade_v1";
pub const REQUIRED: &[&str] = &[
    BACKGROUND_DETACH_CAPABILITY,
    CONFIG_SYNC_ACK_CAPABILITY,
    RUNTIME_ERROR_ACK_CAPABILITY,
    KV_CHECKPOINT_CAPABILITY,
    EXIT_PROGRESS_CAPABILITY,
    ROUTER_USAGE_CAPABILITY,
    ROUTER_LISTENER_CAPABILITY,
    GUFO_ENGINE_CAPABILITY,
    FLM_ENGINE_CAPABILITY,
    QWENOX_ENGINE_CAPABILITY,
];

pub fn installer_epoch() -> String {
    // This names a notification, not a credential or a signature.
    let mut value = 0xcbf29ce484222325u64;
    for byte in RUNTIME_PROTOCOL_VERSION.to_le_bytes().into_iter().chain(
        REQUIRED
            .iter()
            .copied()
            .chain([LIVE_UPGRADE_CAPABILITY])
            .flat_map(|s| s.bytes().chain([0])),
    ) {
        value = (value ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    format!("contract-{value:016x}")
}
