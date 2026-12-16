//! In-memory backend used by app/UI tests. It never touches D-Bus.

use std::sync::Mutex;

use async_trait::async_trait;

use crate::backend::{Backend, BackendResult};
use crate::model::{HotspotRequest, Snapshot};

#[derive(Default)]
#[allow(dead_code)]
pub struct MockBackend {
    pub snapshot: Mutex<Snapshot>,
    pub calls: Mutex<Vec<String>>,
}

impl MockBackend {
    #[allow(dead_code)]
    pub fn with_snapshot(snapshot: Snapshot) -> Self {
        Self {
            snapshot: Mutex::new(snapshot),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn record(&self, call: impl Into<String>) {
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(call.into());
    }
}

#[async_trait]
#[allow(dead_code)]
impl Backend for MockBackend {
    async fn snapshot(&self) -> Snapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    async fn wifi_set_enabled(&self, enabled: bool) -> BackendResult<()> {
        self.record(format!("wifi_set_enabled({})", enabled));
        Ok(())
    }
    async fn wifi_scan(&self) -> BackendResult<()> {
        self.record("wifi_scan");
        Ok(())
    }
    async fn wifi_connect(
        &self,
        ssid: &[u8],
        password: Option<String>,
        saved_uuid: Option<String>,
    ) -> BackendResult<()> {
        self.record(format!(
            "wifi_connect({}, pw={}, saved={:?})",
            String::from_utf8_lossy(ssid),
            password.is_some(),
            saved_uuid
        ));
        Ok(())
    }
    async fn wifi_disconnect(&self) -> BackendResult<()> {
        self.record("wifi_disconnect");
        Ok(())
    }
    async fn wifi_forget(&self, uuid: &str) -> BackendResult<()> {
        self.record(format!("wifi_forget({})", uuid));
        Ok(())
    }
    async fn wifi_start_hotspot(&self, request: HotspotRequest) -> BackendResult<()> {
        self.record(format!(
            "wifi_start_hotspot({}, {})",
            String::from_utf8_lossy(&request.ssid),
            request.band.label()
        ));
        Ok(())
    }
    async fn wifi_stop_hotspot(&self) -> BackendResult<()> {
        self.record("wifi_stop_hotspot");
        Ok(())
    }
    async fn bluetooth_set_enabled(&self, enabled: bool) -> BackendResult<()> {
        self.record(format!("bluetooth_set_enabled({})", enabled));
        Ok(())
    }
    async fn bluetooth_scan(&self, enabled: bool) -> BackendResult<()> {
        self.record(format!("bluetooth_scan({})", enabled));
        Ok(())
    }
    async fn bluetooth_pair(&self, device_path: &str) -> BackendResult<()> {
        self.record(format!("bluetooth_pair({})", device_path));
        Ok(())
    }
    async fn bluetooth_connect(&self, device_path: &str) -> BackendResult<()> {
        self.record(format!("bluetooth_connect({})", device_path));
        Ok(())
    }
    async fn bluetooth_disconnect(&self, device_path: &str) -> BackendResult<()> {
        self.record(format!("bluetooth_disconnect({})", device_path));
        Ok(())
    }
    async fn bluetooth_set_trusted(&self, device_path: &str, trusted: bool) -> BackendResult<()> {
        self.record(format!(
            "bluetooth_set_trusted({}, {})",
            device_path, trusted
        ));
        Ok(())
    }
    async fn bluetooth_remove(&self, device_path: &str) -> BackendResult<()> {
        self.record(format!("bluetooth_remove({})", device_path));
        Ok(())
    }
    async fn audio_set_profile(&self, card_name: &str, profile: &str) -> BackendResult<()> {
        self.record(format!("audio_set_profile({}, {})", card_name, profile));
        Ok(())
    }
}
