//! Backend abstraction: production D-Bus implementation, hidden privilege
//! helper protocol, and test mock.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::Notify;
use zeroize::Zeroize;

use crate::model::{AudioState, BluetoothState, HotspotRequest, Snapshot, WifiState};

pub mod audio;
pub mod dbus;
#[cfg(test)]
pub mod mock;

#[derive(Debug, Error)]
pub enum BackendError {
    #[error("{0}")]
    Message(String),
    #[error("authorization required: {0}")]
    Auth(String),
    #[error("service unavailable: {0}")]
    Unavailable(String),
}

impl BackendError {
    pub fn is_auth(&self) -> bool {
        matches!(self, Self::Auth(_))
    }

    pub fn message(&self) -> String {
        self.to_string()
    }
}

pub type BackendResult<T> = Result<T, BackendError>;

#[derive(Debug, Clone)]
pub enum PairingPromptKind {
    ConfirmPasskey(u32),
    RequestPin,
    RequestPasskey,
    DisplayPin(String),
    DisplayPasskey { passkey: u32, entered: u32 },
    AuthorizeService(String),
    Authorize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingReply {
    Accept,
    Reject,
    Text(String),
}

#[derive(Debug, Default)]
struct PromptSlot {
    reply: Mutex<Option<PairingReply>>,
    notify: Notify,
}

/// Shared answer slot for a single pairing question. The UI calls `answer`;
/// BlueZ's Cancel callback can also reject it through the broker.
#[derive(Debug, Clone, Default)]
pub struct PairingResponder {
    slot: Arc<PromptSlot>,
}

impl PairingResponder {
    pub fn answer(&self, reply: PairingReply) {
        let mut guard = self.slot.reply.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(reply);
            self.slot.notify.notify_one();
        }
    }

    pub fn cancel(&self) {
        self.answer(PairingReply::Reject);
    }

    pub async fn wait(&self) -> PairingReply {
        loop {
            if let Some(reply) = self
                .slot
                .reply
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                return reply;
            }
            self.slot.notify.notified().await;
        }
    }
}

#[derive(Debug)]
pub struct PairingPrompt {
    pub id: u64,
    pub device: String,
    pub kind: PairingPromptKind,
    pub responder: PairingResponder,
}

#[derive(Debug)]
pub enum PairingMessage {
    Prompt(PairingPrompt),
    Cancelled,
}

#[async_trait]
pub trait Backend: Send + Sync {
    async fn snapshot(&self) -> Snapshot;

    async fn wifi_set_enabled(&self, enabled: bool) -> BackendResult<()>;
    async fn wifi_scan(&self) -> BackendResult<()>;
    async fn wifi_connect(
        &self,
        ssid: &[u8],
        password: Option<String>,
        saved_uuid: Option<String>,
    ) -> BackendResult<()>;
    async fn wifi_disconnect(&self) -> BackendResult<()>;
    async fn wifi_forget(&self, uuid: &str) -> BackendResult<()>;
    async fn wifi_start_hotspot(&self, request: HotspotRequest) -> BackendResult<()>;
    async fn wifi_stop_hotspot(&self) -> BackendResult<()>;

    async fn bluetooth_set_enabled(&self, enabled: bool) -> BackendResult<()>;
    async fn bluetooth_scan(&self, enabled: bool) -> BackendResult<()>;
    async fn bluetooth_pair(&self, device_path: &str) -> BackendResult<()>;
    async fn bluetooth_connect(&self, device_path: &str) -> BackendResult<()>;
    async fn bluetooth_disconnect(&self, device_path: &str) -> BackendResult<()>;
    async fn bluetooth_set_trusted(&self, device_path: &str, trusted: bool) -> BackendResult<()>;
    async fn bluetooth_remove(&self, device_path: &str) -> BackendResult<()>;

    async fn audio_set_profile(&self, card_name: &str, profile: &str) -> BackendResult<()>;
}

pub fn unavailable_snapshot(reason: &str) -> Snapshot {
    Snapshot {
        wifi: WifiState {
            available: false,
            error: Some(reason.to_string()),
            ..Default::default()
        },
        bluetooth: BluetoothState {
            available: false,
            error: Some(reason.to_string()),
            ..Default::default()
        },
        audio: AudioState {
            available: false,
            error: Some(reason.to_string()),
            ..Default::default()
        },
    }
}

/// Used when the system D-Bus is not reachable at startup. The TUI still opens
/// and explains what is wrong instead of exiting silently.
pub struct UnavailableBackend {
    pub reason: String,
}

#[async_trait]
impl Backend for UnavailableBackend {
    async fn snapshot(&self) -> Snapshot {
        unavailable_snapshot(&self.reason)
    }
    async fn wifi_set_enabled(&self, _: bool) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn wifi_scan(&self) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn wifi_connect(
        &self,
        _: &[u8],
        _: Option<String>,
        _: Option<String>,
    ) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn wifi_disconnect(&self) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn wifi_forget(&self, _: &str) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn wifi_start_hotspot(&self, _: HotspotRequest) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn wifi_stop_hotspot(&self) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn bluetooth_set_enabled(&self, _: bool) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn bluetooth_scan(&self, _: bool) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn bluetooth_pair(&self, _: &str) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn bluetooth_connect(&self, _: &str) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn bluetooth_disconnect(&self, _: &str) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn bluetooth_set_trusted(&self, _: &str, _: bool) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn bluetooth_remove(&self, _: &str) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
    async fn audio_set_profile(&self, _: &str, _: &str) -> BackendResult<()> {
        Err(BackendError::Unavailable(self.reason.clone()))
    }
}

/// Single privileged operation executed by the hidden `wbt __helper` mode.
/// Secrets are kept in `HelperRequest::secret`, never inside the operation enum,
/// so the request can be zeroized on drop.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HelperOp {
    WifiSetEnabled {
        enabled: bool,
    },
    WifiConnect {
        ssid: Vec<u8>,
        saved_uuid: Option<String>,
    },
    WifiDisconnect,
    WifiForget {
        uuid: String,
    },
    WifiStartHotspot {
        ssid: Vec<u8>,
        band: String,
        channel: u32,
    },
    WifiStopHotspot,
    BtSetEnabled {
        enabled: bool,
    },
    BtConnect {
        path: String,
    },
    BtDisconnect {
        path: String,
    },
    BtSetTrusted {
        path: String,
        trusted: bool,
    },
    BtRemove {
        path: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub struct HelperRequest {
    #[serde(flatten)]
    pub op: HelperOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
}

impl std::fmt::Debug for HelperRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelperRequest")
            .field("op", &self.op)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl Drop for HelperRequest {
    fn drop(&mut self) {
        if let Some(secret) = self.secret.as_mut() {
            secret.zeroize();
        }
    }
}

impl HelperRequest {
    pub fn new(op: HelperOp, secret: Option<String>) -> Self {
        Self { op, secret }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelperResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl HelperResponse {
    pub fn ok() -> Self {
        Self {
            ok: true,
            error: None,
        }
    }
    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(message.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_request_redacts_secret_in_debug() {
        let req = HelperRequest::new(
            HelperOp::WifiConnect {
                ssid: b"net".to_vec(),
                saved_uuid: None,
            },
            Some("hunter2-secret".into()),
        );
        let debug = format!("{:?}", req);
        assert!(debug.contains("redacted"));
        assert!(!debug.contains("hunter2-secret"));
    }

    #[test]
    fn helper_request_json_roundtrip() {
        let req = HelperRequest::new(
            HelperOp::WifiStartHotspot {
                ssid: b"hotspot".to_vec(),
                band: "bg".into(),
                channel: 6,
            },
            Some("password123".into()),
        );
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"op\":\"wifi_start_hotspot\""));
        let back: HelperRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.op, req.op);
        assert_eq!(back.secret.as_deref(), Some("password123"));
    }
}
