//! Production backend: NetworkManager and BlueZ over the system D-Bus.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::sleep;
use zbus::fdo::ObjectManagerProxy;
use zbus::proxy;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::Connection;

use crate::backend::audio::{fetch_audio_state, set_audio_profile};
use crate::backend::{
    Backend, BackendError, BackendResult, HelperOp, HelperRequest, HelperResponse, PairingMessage,
    PairingPrompt, PairingPromptKind, PairingReply, PairingResponder,
};
use crate::model::{
    classify_security, display_bytes, ActiveWifi, BluetoothState, BtDevice, Connectivity,
    HotspotRequest, HotspotState, SecurityKind, Snapshot, WifiNetwork, WifiState,
};
use crate::privilege::run_helper;

const BLUEZ_DEST: &str = "org.bluez";
const AGENT_PATH: &str = "/org/wbt/agent";

const NM_DEVICE_TYPE_WIFI: u32 = 2;
const AC_STATE_ACTIVATED: u32 = 2;
const AC_STATE_DEACTIVATED: u32 = 4;

#[proxy(
    interface = "org.freedesktop.NetworkManager",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager"
)]
trait NmManager {
    fn get_devices(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    fn activate_connection(
        &self,
        connection: &OwnedObjectPath,
        device: &OwnedObjectPath,
        specific_object: &OwnedObjectPath,
    ) -> zbus::Result<OwnedObjectPath>;
    fn add_and_activate_connection2(
        &self,
        connection: HashMap<String, HashMap<String, OwnedValue>>,
        device: &OwnedObjectPath,
        specific_object: &OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::Result<(
        OwnedObjectPath,
        OwnedObjectPath,
        HashMap<String, OwnedValue>,
    )>;
    fn deactivate_connection(&self, connection: &OwnedObjectPath) -> zbus::Result<()>;

    #[zbus(property)]
    fn wireless_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_wireless_enabled(&self, value: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn wireless_hardware_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn connectivity(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn active_connections(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.Device",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/Device"
)]
trait NmDevice {
    #[zbus(property)]
    fn device_type(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn interface(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn ip4_config(&self) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.Device.Wireless",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/Device/Wireless"
)]
trait NmWireless {
    fn request_scan(&self, options: HashMap<String, OwnedValue>) -> zbus::Result<()>;
    #[zbus(property)]
    fn access_points(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    #[zbus(property)]
    fn active_access_point(&self) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.AccessPoint",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/AccessPoint/0"
)]
trait NmAccessPoint {
    #[zbus(property)]
    fn ssid(&self) -> zbus::Result<Vec<u8>>;
    #[zbus(property)]
    fn strength(&self) -> zbus::Result<u8>;
    #[zbus(property)]
    fn flags(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn wpa_flags(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn rsn_flags(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn frequency(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn hw_address(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn max_bitrate(&self) -> zbus::Result<u32>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.Connection.Active",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/ActiveConnection/0"
)]
trait NmActiveConnection {
    #[zbus(property)]
    fn connection(&self) -> zbus::Result<OwnedObjectPath>;
    #[zbus(property)]
    fn specific_object(&self) -> zbus::Result<OwnedObjectPath>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.Settings",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/Settings"
)]
trait NmSettings {
    fn list_connections(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.Settings.Connection",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/Settings/0"
)]
trait NmConnection {
    fn get_settings(&self) -> zbus::Result<HashMap<String, HashMap<String, OwnedValue>>>;
    fn delete(&self) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.IP4Config",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/IP4Config/0"
)]
trait NmIp4Config {
    #[zbus(property)]
    fn addresses(&self) -> zbus::Result<Vec<Vec<u32>>>;
    #[zbus(property)]
    fn gateway(&self) -> zbus::Result<String>;
}

#[proxy(
    interface = "org.bluez.Adapter1",
    default_service = "org.bluez",
    default_path = "/org/bluez/hci0"
)]
trait BtAdapter {
    fn start_discovery(&self) -> zbus::Result<()>;
    fn stop_discovery(&self) -> zbus::Result<()>;
    fn remove_device(&self, device: &OwnedObjectPath) -> zbus::Result<()>;

    #[zbus(property)]
    fn powered(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_powered(&self, value: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn discovering(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn address(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn alias(&self) -> zbus::Result<String>;
}

#[proxy(
    interface = "org.bluez.Device1",
    default_service = "org.bluez",
    default_path = "/org/bluez/hci0/dev_00_00_00_00_00_00"
)]
trait BtDevice1 {
    fn pair(&self) -> zbus::Result<()>;
    fn connect(&self) -> zbus::Result<()>;
    fn disconnect(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn connected(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn trusted(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_trusted(&self, value: bool) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.bluez.AgentManager1",
    default_service = "org.bluez",
    default_path = "/org/bluez"
)]
trait BtAgentManager {
    fn register_agent(&self, agent: &OwnedObjectPath, capability: &str) -> zbus::Result<()>;
    fn unregister_agent(&self, agent: &OwnedObjectPath) -> zbus::Result<()>;
    fn set_default_agent(&self, agent: &OwnedObjectPath) -> zbus::Result<()>;
}

// ---------------------------------------------------------------------------
// Helpers

fn ov<T>(value: T) -> OwnedValue
where
    Value<'static>: From<T>,
{
    OwnedValue::try_from(Value::from(value)).expect("owned value conversion")
}

fn prop<T>(props: &HashMap<String, OwnedValue>, key: &str) -> Option<T>
where
    T: TryFrom<OwnedValue>,
{
    let value = props.get(key)?.try_clone().ok()?;
    T::try_from(value).ok()
}

fn root_path() -> OwnedObjectPath {
    OwnedObjectPath::try_from("/").expect("root object path")
}

fn friendly_error(name: &str, detail: &str) -> String {
    let n = name.to_ascii_lowercase();
    if n.ends_with(".notallowed") {
        return "scan requested too soon; wait a few seconds and try again".to_string();
    }
    if n.contains("notauthorized") || n.contains("accessdenied") {
        return "not authorized (polkit agent missing and sudo fallback unavailable)".to_string();
    }
    if n.contains("notready") || n.contains("notavailable") {
        return "adapter is not ready (check that it is powered and not rfkill-blocked)"
            .to_string();
    }
    if n.contains("authenticationcanceled") {
        return "pairing was canceled".to_string();
    }
    if n.contains("authenticationrejected") {
        return "pairing was rejected by the device".to_string();
    }
    if n.contains("authenticationtimeout") {
        return "pairing timed out".to_string();
    }
    if n.contains("alreadyexists") || n.contains("inprogress") {
        return "operation already in progress".to_string();
    }
    if n.contains("doesnotexist") || n.contains("unknownobject") {
        return "the device or network is no longer present".to_string();
    }
    if n.contains("invalidarguments") || n.contains("invalidargs") {
        return format!("invalid request: {}", detail);
    }
    if detail.trim().is_empty() {
        name.to_string()
    } else {
        detail.trim().to_string()
    }
}

fn map_zbus_error(context: &str, err: zbus::Error) -> BackendError {
    match err {
        zbus::Error::MethodError(name, detail, _) => {
            let name_str = name.as_str();
            let detail_str = detail.unwrap_or_default();
            let friendly = friendly_error(name_str, &detail_str);
            if name_str.contains("AccessDenied")
                || name_str.contains("NotAuthorized")
                || name_str.contains("InteractiveAuthorizationRequired")
                || name_str.contains("AuthFailed")
            {
                BackendError::Auth(format!("{}: {}", context, friendly))
            } else {
                BackendError::Message(format!("{}: {}", context, friendly))
            }
        }
        zbus::Error::FDO(fdo_err) => {
            let text = fdo_err.to_string();
            let lower = text.to_ascii_lowercase();
            if lower.contains("access denied") || lower.contains("not authorized") {
                BackendError::Auth(format!("{}: {}", context, text))
            } else {
                BackendError::Message(format!("{}: {}", context, text))
            }
        }
        other => {
            let text = other.to_string();
            if text.contains("AccessDenied") || text.contains("NotAuthorized") {
                BackendError::Auth(format!("{}: {}", context, text))
            } else {
                BackendError::Message(format!("{}: {}", context, text))
            }
        }
    }
}

fn is_in_progress_like(err: &zbus::Error) -> bool {
    match err {
        zbus::Error::MethodError(name, detail, _) => {
            let n = name.as_str();
            n.contains("InProgress")
                || n.contains("AlreadyExists")
                || detail
                    .as_deref()
                    .map(|d| d.to_ascii_lowercase().contains("already"))
                    .unwrap_or(false)
        }
        _ => false,
    }
}

fn nm_device_state_label(state: u32) -> String {
    match state {
        0 => "unknown",
        10 => "unmanaged",
        20 => "unavailable",
        30 => "disconnected",
        40 => "preparing",
        50 => "configuring",
        60 => "needs authentication",
        70 => "getting IP address",
        80 => "checking connectivity",
        90 => "connected (secondary)",
        100 => "connected",
        110 => "disconnecting",
        120 => "failed",
        _ => "unknown",
    }
    .to_string()
}

fn address_from_bt_path(path: &str) -> String {
    let suffix = path.rsplit('/').next().unwrap_or(path);
    let suffix = suffix.strip_prefix("dev_").unwrap_or(suffix);
    if suffix.len() == 17 && suffix.contains('_') {
        suffix.replace('_', ":").to_ascii_uppercase()
    } else {
        suffix.to_string()
    }
}

#[derive(Debug, Clone)]
struct WifiProfile {
    path: OwnedObjectPath,
    uuid: String,
    ssid: Vec<u8>,
    mode: String,
}

impl WifiProfile {
    fn is_hotspot(&self) -> bool {
        self.mode.eq_ignore_ascii_case("ap")
    }
}

struct WifiTarget {
    device_path: OwnedObjectPath,
    ap_path: Option<OwnedObjectPath>,
    security: SecurityKind,
}

// ---------------------------------------------------------------------------
// Pairing agent (BlueZ Agent1)

pub struct PairingBroker {
    tx: UnboundedSender<PairingMessage>,
    pending: Mutex<Option<PairingResponder>>,
    names: Arc<Mutex<HashMap<String, String>>>,
    next_id: AtomicU64,
}

impl PairingBroker {
    fn new(
        tx: UnboundedSender<PairingMessage>,
        names: Arc<Mutex<HashMap<String, String>>>,
    ) -> Self {
        Self {
            tx,
            pending: Mutex::new(None),
            names,
            next_id: AtomicU64::new(1),
        }
    }

    async fn ask(&self, device: &str, kind: PairingPromptKind) -> zbus::fdo::Result<PairingReply> {
        let responder = PairingResponder::default();
        {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if pending.is_some() {
                return Err(zbus::fdo::Error::Failed(
                    "another pairing prompt is already pending".to_string(),
                ));
            }
            *pending = Some(responder.clone());
        }
        let name = self
            .names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(device)
            .cloned()
            .unwrap_or_else(|| address_from_bt_path(device));
        let prompt = PairingPrompt {
            id: self.next_id.fetch_add(1, Ordering::SeqCst),
            device: name,
            kind,
            responder: responder.clone(),
        };
        if self.tx.send(PairingMessage::Prompt(prompt)).is_err() {
            *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return Err(zbus::fdo::Error::Failed(
                "wbt UI is not available for pairing".to_string(),
            ));
        }
        let reply = responder.wait().await;
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(reply)
    }

    fn cancel(&self) {
        if let Some(responder) = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            responder.cancel();
        }
        let _ = self.tx.send(PairingMessage::Cancelled);
    }
}

struct PairingAgent {
    broker: Arc<PairingBroker>,
}

fn rejected() -> zbus::fdo::Error {
    zbus::fdo::Error::Failed("rejected by user".to_string())
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl PairingAgent {
    async fn request_confirmation(
        &self,
        device: OwnedObjectPath,
        passkey: u32,
    ) -> zbus::fdo::Result<()> {
        match self
            .broker
            .ask(device.as_str(), PairingPromptKind::ConfirmPasskey(passkey))
            .await?
        {
            PairingReply::Accept => Ok(()),
            _ => Err(rejected()),
        }
    }

    async fn request_pin_code(&self, device: OwnedObjectPath) -> zbus::fdo::Result<String> {
        match self
            .broker
            .ask(device.as_str(), PairingPromptKind::RequestPin)
            .await?
        {
            PairingReply::Text(text) => Ok(text),
            _ => Err(rejected()),
        }
    }

    async fn request_passkey(&self, device: OwnedObjectPath) -> zbus::fdo::Result<u32> {
        match self
            .broker
            .ask(device.as_str(), PairingPromptKind::RequestPasskey)
            .await?
        {
            PairingReply::Text(text) => text
                .trim()
                .parse::<u32>()
                .map_err(|_| zbus::fdo::Error::InvalidArgs("passkey must be a number".to_string())),
            _ => Err(rejected()),
        }
    }

    async fn display_pin_code(
        &self,
        device: OwnedObjectPath,
        pincode: String,
    ) -> zbus::fdo::Result<()> {
        let _ = self
            .broker
            .ask(device.as_str(), PairingPromptKind::DisplayPin(pincode))
            .await?;
        Ok(())
    }

    async fn display_passkey(
        &self,
        device: OwnedObjectPath,
        passkey: u32,
        entered: u16,
    ) -> zbus::fdo::Result<()> {
        let _ = self
            .broker
            .ask(
                device.as_str(),
                PairingPromptKind::DisplayPasskey {
                    passkey,
                    entered: entered as u32,
                },
            )
            .await?;
        Ok(())
    }

    async fn authorize_service(
        &self,
        device: OwnedObjectPath,
        uuid: String,
    ) -> zbus::fdo::Result<()> {
        match self
            .broker
            .ask(device.as_str(), PairingPromptKind::AuthorizeService(uuid))
            .await?
        {
            PairingReply::Accept => Ok(()),
            _ => Err(rejected()),
        }
    }

    async fn request_authorization(&self, device: OwnedObjectPath) -> zbus::fdo::Result<()> {
        match self
            .broker
            .ask(device.as_str(), PairingPromptKind::Authorize)
            .await?
        {
            PairingReply::Accept => Ok(()),
            _ => Err(rejected()),
        }
    }

    async fn cancel(&self) -> zbus::fdo::Result<()> {
        self.broker.cancel();
        Ok(())
    }

    async fn release(&self) -> zbus::fdo::Result<()> {
        self.broker.cancel();
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Backend

pub struct DbusBackend {
    conn: Connection,
    allow_sudo: bool,
    broker: Option<Arc<PairingBroker>>,
    names: Arc<Mutex<HashMap<String, String>>>,
    scan_timeout_secs: u64,
    scan_generation: Arc<AtomicU64>,
}

impl DbusBackend {
    pub async fn connect(
        allow_sudo: bool,
        prompt_tx: Option<UnboundedSender<PairingMessage>>,
        scan_timeout_secs: u64,
    ) -> BackendResult<Self> {
        let conn = Connection::system()
            .await
            .map_err(|e| BackendError::Unavailable(format!("system D-Bus unavailable: {}", e)))?;
        let names = Arc::new(Mutex::new(HashMap::new()));
        let mut broker = None;

        if let Some(tx) = prompt_tx {
            let b = Arc::new(PairingBroker::new(tx, names.clone()));
            let agent = PairingAgent { broker: b.clone() };
            if conn
                .object_server()
                .at(AGENT_PATH, agent)
                .await
                .unwrap_or(false)
            {
                let agent_path = OwnedObjectPath::try_from(AGENT_PATH).expect("agent object path");
                if let Ok(mgr) = BtAgentManagerProxy::builder(&conn).build().await {
                    if let Ok(()) = mgr.register_agent(&agent_path, "KeyboardDisplay").await {
                        let _ = mgr.set_default_agent(&agent_path).await;
                        broker = Some(b);
                    }
                }
            }
        }

        Ok(Self {
            conn,
            allow_sudo,
            broker,
            names,
            scan_timeout_secs,
            scan_generation: Arc::new(AtomicU64::new(0)),
        })
    }

    fn note_names(&self, entries: impl IntoIterator<Item = (String, String)>) {
        let mut map = self.names.lock().unwrap_or_else(|e| e.into_inner());
        for (k, v) in entries {
            map.insert(k, v);
        }
    }

    // ---- Wi-Fi snapshot -------------------------------------------------

    async fn wifi_profiles(&self) -> BackendResult<Vec<WifiProfile>> {
        let settings = NmSettingsProxy::builder(&self.conn)
            .build()
            .await
            .map_err(|e| map_zbus_error("NetworkManager Settings", e))?;
        let paths = settings
            .list_connections()
            .await
            .map_err(|e| map_zbus_error("list saved connections", e))?;
        let mut profiles = Vec::new();
        for path in paths {
            let Ok(builder) = NmConnectionProxy::builder(&self.conn).path(path.as_str()) else {
                continue;
            };
            let Ok(proxy) = builder.build().await else {
                continue;
            };
            let Ok(settings) = proxy.get_settings().await else {
                continue;
            };
            let Some(conn_settings) = settings.get("connection") else {
                continue;
            };
            let conn_type = prop::<String>(conn_settings, "type").unwrap_or_default();
            if conn_type != "802-11-wireless" {
                continue;
            }
            let Some(wifi_settings) = settings.get("802-11-wireless") else {
                continue;
            };
            let ssid = prop::<Vec<u8>>(wifi_settings, "ssid").unwrap_or_default();
            if ssid.is_empty() {
                continue;
            }
            let mode = prop::<String>(wifi_settings, "mode")
                .unwrap_or_else(|| "infrastructure".to_string());
            let uuid =
                prop::<String>(conn_settings, "uuid").unwrap_or_else(|| path.as_str().to_string());
            profiles.push(WifiProfile {
                path,
                uuid,
                ssid,
                mode,
            });
        }
        Ok(profiles)
    }

    async fn active_nm_connections(
        &self,
    ) -> BackendResult<Vec<(OwnedObjectPath, OwnedObjectPath, OwnedObjectPath, u32)>> {
        let mgr = NmManagerProxy::builder(&self.conn)
            .build()
            .await
            .map_err(|e| map_zbus_error("NetworkManager", e))?;
        let paths = mgr
            .active_connections()
            .await
            .map_err(|e| map_zbus_error("active connections", e))?;
        let mut out = Vec::new();
        for path in paths {
            let Ok(proxy) = NmActiveConnectionProxy::builder(&self.conn)
                .path(path.as_str())
                .map_err(|e| map_zbus_error("active connection", e))?
                .build()
                .await
            else {
                continue;
            };
            let Ok(settings_path) = proxy.connection().await else {
                continue;
            };
            let specific = proxy
                .specific_object()
                .await
                .unwrap_or_else(|_| root_path());
            let state = proxy.state().await.unwrap_or(0);
            out.push((path, settings_path, specific, state));
        }
        Ok(out)
    }

    async fn wifi_snapshot(&self) -> WifiState {
        match self.wifi_snapshot_inner().await {
            Ok(state) => state,
            Err(e) => WifiState {
                available: false,
                error: Some(e.message()),
                ..Default::default()
            },
        }
    }

    async fn wifi_snapshot_inner(&self) -> BackendResult<WifiState> {
        let mgr = NmManagerProxy::builder(&self.conn)
            .build()
            .await
            .map_err(|e| map_zbus_error("NetworkManager", e))?;
        let enabled = mgr.wireless_enabled().await.unwrap_or(false);
        let hardware_enabled = mgr.wireless_hardware_enabled().await.unwrap_or(false);
        let connectivity = mgr
            .connectivity()
            .await
            .map(Connectivity::from_nm)
            .unwrap_or_default();
        let device_paths = mgr
            .get_devices()
            .await
            .map_err(|e| map_zbus_error("list network devices", e))?;
        let profiles = self.wifi_profiles().await.unwrap_or_default();
        let active_conns = self.active_nm_connections().await.unwrap_or_default();

        let mut state = WifiState {
            available: true,
            enabled,
            hardware_enabled,
            connectivity,
            ..Default::default()
        };

        // Identify active station and hotspot connections.
        let mut active_station: Option<(String, String)> = None; // (uuid, active path)
        for (active_path, settings_path, _specific, ac_state) in &active_conns {
            if *ac_state != AC_STATE_ACTIVATED {
                continue;
            }
            let Some(profile) = profiles.iter().find(|p| p.path == *settings_path) else {
                continue;
            };
            if profile.is_hotspot() {
                if state.hotspot.is_none() {
                    state.hotspot = Some(HotspotState {
                        ssid: display_bytes(&profile.ssid),
                        active_connection_path: active_path.as_str().to_string(),
                        settings_path: Some(profile.path.as_str().to_string()),
                        uuid: Some(profile.uuid.clone()),
                    });
                }
            } else if active_station.is_none() {
                active_station = Some((profile.uuid.clone(), active_path.as_str().to_string()));
            }
        }

        // Primary Wi-Fi device.
        let mut wifi_device: Option<(OwnedObjectPath, String, u32, String)> = None;
        for path in device_paths {
            let Ok(proxy) = NmDeviceProxy::builder(&self.conn)
                .path(path.as_str())
                .map_err(|e| map_zbus_error("network device", e))?
                .build()
                .await
            else {
                continue;
            };
            if proxy.device_type().await.unwrap_or(0) != NM_DEVICE_TYPE_WIFI {
                continue;
            }
            let iface = proxy.interface().await.unwrap_or_default();
            let dev_state = proxy.state().await.unwrap_or(0);
            let ip4_path = proxy
                .ip4_config()
                .await
                .map(|p| p.as_str().to_string())
                .unwrap_or_default();
            wifi_device = Some((path, iface, dev_state, ip4_path));
            break;
        }

        let mut networks: HashMap<Vec<u8>, WifiNetwork> = HashMap::new();
        let mut active_ssid_from_ap: Option<Vec<u8>> = None;

        if let Some((dev_path, iface, dev_state, ip4_path)) = &wifi_device {
            state.device_path = Some(dev_path.as_str().to_string());
            state.device_interface = Some(iface.clone());
            state.device_state = nm_device_state_label(*dev_state);

            if let Ok(wireless) = NmWirelessProxy::builder(&self.conn)
                .path(dev_path.as_str())
                .map_err(|e| map_zbus_error("wireless device", e))?
                .build()
                .await
            {
                let active_ap_path = wireless
                    .active_access_point()
                    .await
                    .ok()
                    .map(|p| p.as_str().to_string());
                let aps = wireless.access_points().await.unwrap_or_default();
                for ap_path in aps {
                    let Ok(ap) = NmAccessPointProxy::builder(&self.conn)
                        .path(ap_path.as_str())
                        .map_err(|e| map_zbus_error("access point", e))?
                        .build()
                        .await
                    else {
                        continue;
                    };
                    let ssid = ap.ssid().await.unwrap_or_default();
                    if ssid.is_empty() {
                        continue;
                    }
                    let strength = ap.strength().await.unwrap_or(0);
                    let flags = ap.flags().await.unwrap_or(0);
                    let wpa = ap.wpa_flags().await.unwrap_or(0);
                    let rsn = ap.rsn_flags().await.unwrap_or(0);
                    let frequency = ap.frequency().await.unwrap_or(0);
                    let bssid = ap.hw_address().await.unwrap_or_default();
                    let max_bitrate = ap.max_bitrate().await.unwrap_or(0);
                    let security = classify_security(flags, wpa, rsn);
                    let is_active_ap = active_ap_path.as_deref() == Some(ap_path.as_str());
                    if is_active_ap {
                        active_ssid_from_ap = Some(ssid.clone());
                    }
                    let candidate = WifiNetwork {
                        name: display_bytes(&ssid),
                        ssid: ssid.clone(),
                        bssid,
                        strength,
                        security,
                        frequency,
                        max_bitrate,
                        saved_uuid: None,
                        in_range: true,
                        active: false,
                        ap_path: Some(ap_path.as_str().to_string()),
                        device_path: Some(dev_path.as_str().to_string()),
                    };
                    networks
                        .entry(ssid)
                        .and_modify(|existing| {
                            if is_active_ap
                                || (!existing.active && candidate.strength > existing.strength)
                            {
                                *existing = candidate.clone();
                                existing.active = false;
                            }
                        })
                        .or_insert(candidate);
                }
            }

            // Active station details (IPv4).
            if let Some((uuid, active_path)) = &active_station {
                let profile = profiles.iter().find(|p| &p.uuid == uuid);
                let ssid_bytes = profile
                    .map(|p| p.ssid.clone())
                    .or_else(|| active_ssid_from_ap.clone())
                    .unwrap_or_default();
                let mut ipv4 = None;
                let mut gateway = None;
                if !ip4_path.is_empty() && ip4_path != "/" {
                    if let Ok(ip4) = NmIp4ConfigProxy::builder(&self.conn)
                        .path(ip4_path.as_str())
                        .map_err(|e| map_zbus_error("IP configuration", e))?
                        .build()
                        .await
                    {
                        if let Ok(addrs) = ip4.addresses().await {
                            if let Some(first) = addrs.first() {
                                if first.len() >= 2 {
                                    let addr = Ipv4Addr::from(u32::from_be(first[0]));
                                    ipv4 = Some(format!("{}/{}", addr, first[1]));
                                }
                            }
                        }
                        if let Ok(gw) = ip4.gateway().await {
                            if !gw.is_empty() {
                                gateway = Some(gw);
                            }
                        }
                    }
                }
                state.active = Some(ActiveWifi {
                    ssid: display_bytes(&ssid_bytes),
                    uuid: Some(uuid.clone()),
                    ipv4,
                    gateway,
                    active_connection_path: active_path.clone(),
                });
            }
        }

        // Attach saved profile info and active markers.
        for profile in profiles.iter().filter(|p| !p.is_hotspot()) {
            if let Some(net) = networks.get_mut(&profile.ssid) {
                net.saved_uuid = Some(profile.uuid.clone());
            } else {
                networks.insert(
                    profile.ssid.clone(),
                    WifiNetwork {
                        ssid: profile.ssid.clone(),
                        name: display_bytes(&profile.ssid),
                        bssid: String::new(),
                        strength: 0,
                        security: SecurityKind::Unknown,
                        frequency: 0,
                        max_bitrate: 0,
                        saved_uuid: Some(profile.uuid.clone()),
                        in_range: false,
                        active: false,
                        ap_path: None,
                        device_path: state.device_path.clone(),
                    },
                );
            }
        }
        if let Some(active) = &state.active {
            for net in networks.values_mut() {
                if let Some(uuid) = &net.saved_uuid {
                    if active.uuid.as_deref() == Some(uuid.as_str()) {
                        net.active = true;
                    }
                } else if active.uuid.is_none()
                    && net.in_range
                    && active_ssid_from_ap.as_ref() == Some(&net.ssid)
                {
                    net.active = true;
                }
            }
        }

        state.networks = networks.into_values().collect();
        state.sort_networks();
        Ok(state)
    }

    // ---- Wi-Fi operations ----------------------------------------------

    async fn wifi_manager(&self) -> BackendResult<NmManagerProxy<'_>> {
        NmManagerProxy::builder(&self.conn)
            .build()
            .await
            .map_err(|e| map_zbus_error("NetworkManager", e))
    }

    async fn wifi_target(&self, ssid: &[u8]) -> BackendResult<WifiTarget> {
        let mgr = self.wifi_manager().await?;
        if !mgr.wireless_enabled().await.unwrap_or(false) {
            return Err(BackendError::Message(
                "Wi-Fi is turned off. Press Space to enable it.".to_string(),
            ));
        }
        let device_paths = mgr
            .get_devices()
            .await
            .map_err(|e| map_zbus_error("list network devices", e))?;
        let mut device_path = None;
        for path in device_paths {
            let Ok(proxy) = NmDeviceProxy::builder(&self.conn)
                .path(path.as_str())
                .map_err(|e| map_zbus_error("network device", e))?
                .build()
                .await
            else {
                continue;
            };
            if proxy.device_type().await.unwrap_or(0) == NM_DEVICE_TYPE_WIFI {
                device_path = Some(path);
                break;
            }
        }
        let device_path = device_path
            .ok_or_else(|| BackendError::Message("No Wi-Fi adapter found".to_string()))?;

        let wireless = NmWirelessProxy::builder(&self.conn)
            .path(device_path.as_str())
            .map_err(|e| map_zbus_error("wireless device", e))?
            .build()
            .await
            .map_err(|e| map_zbus_error("wireless device", e))?;
        let aps = wireless
            .access_points()
            .await
            .map_err(|e| map_zbus_error("list access points", e))?;
        let mut best: Option<(u8, OwnedObjectPath, SecurityKind)> = None;
        for ap_path in aps {
            let Ok(ap) = NmAccessPointProxy::builder(&self.conn)
                .path(ap_path.as_str())
                .map_err(|e| map_zbus_error("access point", e))?
                .build()
                .await
            else {
                continue;
            };
            let ap_ssid = ap.ssid().await.unwrap_or_default();
            if ap_ssid != ssid {
                continue;
            }
            let strength = ap.strength().await.unwrap_or(0);
            let security = classify_security(
                ap.flags().await.unwrap_or(0),
                ap.wpa_flags().await.unwrap_or(0),
                ap.rsn_flags().await.unwrap_or(0),
            );
            if best.as_ref().map(|(s, _, _)| strength > *s).unwrap_or(true) {
                best = Some((strength, ap_path, security));
            }
        }

        let profiles = self.wifi_profiles().await.unwrap_or_default();
        let saved = profiles
            .iter()
            .find(|p| !p.is_hotspot() && p.ssid == ssid)
            .cloned();

        match best {
            Some((_, ap_path, security)) => Ok(WifiTarget {
                device_path,
                ap_path: Some(ap_path),
                security,
            }),
            None => {
                if saved.is_some() {
                    Ok(WifiTarget {
                        device_path,
                        ap_path: None,
                        security: SecurityKind::Unknown,
                    })
                } else {
                    Err(BackendError::Message(
                        "Network is no longer in range; rescan and try again".to_string(),
                    ))
                }
            }
        }
    }

    async fn wait_active_connection(&self, active_path: &OwnedObjectPath) -> BackendResult<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
        loop {
            let proxy = NmActiveConnectionProxy::builder(&self.conn)
                .path(active_path.as_str())
                .map_err(|e| map_zbus_error("active connection", e))?
                .build()
                .await
                .map_err(|e| map_zbus_error("active connection", e))?;
            match proxy.state().await.unwrap_or(1) {
                AC_STATE_ACTIVATED => return Ok(()),
                AC_STATE_DEACTIVATED => {
                    return Err(BackendError::Message(
                        "Connection failed. Check the password and signal, then try again."
                            .to_string(),
                    ))
                }
                _ => {}
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(BackendError::Message(
                    "Timed out waiting for the connection to activate".to_string(),
                ));
            }
            sleep(Duration::from_millis(250)).await;
        }
    }

    fn build_wifi_settings(
        ssid: &[u8],
        security: SecurityKind,
        password: Option<&str>,
    ) -> BackendResult<HashMap<String, HashMap<String, OwnedValue>>> {
        let name = display_bytes(ssid);
        let mut connection = HashMap::new();
        connection.insert("id".to_string(), ov(name));
        connection.insert("type".to_string(), ov("802-11-wireless".to_string()));
        connection.insert("autoconnect".to_string(), ov(true));

        let mut wireless = HashMap::new();
        wireless.insert("ssid".to_string(), ov(ssid.to_vec()));
        wireless.insert("mode".to_string(), ov("infrastructure".to_string()));

        let mut settings = HashMap::new();
        settings.insert("connection".to_string(), connection);

        if security.needs_password() {
            let password = password
                .filter(|p| !p.is_empty())
                .ok_or_else(|| BackendError::Message("A password is required".to_string()))?;
            wireless.insert(
                "security".to_string(),
                ov("802-11-wireless-security".to_string()),
            );
            let mut sec = HashMap::new();
            let key_mgmt = match security {
                SecurityKind::Wpa3Sae => "sae",
                _ => "wpa-psk",
            };
            sec.insert("key-mgmt".to_string(), ov(key_mgmt.to_string()));
            sec.insert("psk".to_string(), ov(password.to_string()));
            settings.insert("802-11-wireless-security".to_string(), sec);
        }
        settings.insert("802-11-wireless".to_string(), wireless);
        Ok(settings)
    }

    async fn direct_wifi_set_enabled(&self, enabled: bool) -> BackendResult<()> {
        let mgr = self.wifi_manager().await?;
        mgr.set_wireless_enabled(enabled)
            .await
            .map_err(|e| map_zbus_error("toggle Wi-Fi", e))
    }

    async fn direct_wifi_scan(&self) -> BackendResult<()> {
        let mgr = self.wifi_manager().await?;
        if !mgr.wireless_enabled().await.unwrap_or(false) {
            return Err(BackendError::Message(
                "Wi-Fi is turned off. Press Space to enable it.".to_string(),
            ));
        }
        let device_paths = mgr
            .get_devices()
            .await
            .map_err(|e| map_zbus_error("list network devices", e))?;
        let mut found = false;
        let mut last_err = None;
        for path in device_paths {
            let Ok(dev) = NmDeviceProxy::builder(&self.conn)
                .path(path.as_str())
                .map_err(|e| map_zbus_error("network device", e))?
                .build()
                .await
            else {
                continue;
            };
            if dev.device_type().await.unwrap_or(0) != NM_DEVICE_TYPE_WIFI {
                continue;
            }
            found = true;
            let Ok(wireless) = NmWirelessProxy::builder(&self.conn)
                .path(path.as_str())
                .map_err(|e| map_zbus_error("wireless device", e))?
                .build()
                .await
            else {
                continue;
            };
            match wireless.request_scan(HashMap::new()).await {
                Ok(()) => return Ok(()),
                Err(e) if is_in_progress_like(&e) => return Ok(()),
                Err(e) => last_err = Some(map_zbus_error("scan Wi-Fi", e)),
            }
        }
        if !found {
            return Err(BackendError::Message("No Wi-Fi adapter found".to_string()));
        }
        Err(last_err.unwrap_or_else(|| BackendError::Message("Wi-Fi scan failed".to_string())))
    }

    async fn direct_wifi_connect(
        &self,
        ssid: &[u8],
        password: Option<String>,
        saved_uuid: Option<String>,
    ) -> BackendResult<()> {
        let mgr = self.wifi_manager().await?;
        let profiles = self.wifi_profiles().await.unwrap_or_default();
        let file_ssid = display_bytes(ssid);

        // Prefer an explicitly requested saved profile, otherwise reuse a saved
        // profile with the same SSID.
        let saved = saved_uuid
            .as_deref()
            .and_then(|uuid| profiles.iter().find(|p| p.uuid == uuid && !p.is_hotspot()))
            .or_else(|| profiles.iter().find(|p| !p.is_hotspot() && p.ssid == ssid))
            .cloned();

        let target = self.wifi_target(ssid).await?;
        if !target.security.connectable() && saved.is_none() {
            return Err(BackendError::Message(format!(
                "{} uses {} security, which wbt does not support. Use nmcli or nm-applet.",
                file_ssid,
                target.security.label()
            )));
        }

        let specific = target.ap_path.clone().unwrap_or_else(root_path);

        if let Some(profile) = saved {
            let active_path = mgr
                .activate_connection(&profile.path, &target.device_path, &specific)
                .await
                .map_err(|e| map_zbus_error("activate saved Wi-Fi profile", e))?;
            return self.wait_active_connection(&active_path).await;
        }

        let password = password.filter(|p| !p.is_empty());
        let settings = Self::build_wifi_settings(ssid, target.security, password.as_deref())?;
        let ap_path = target.ap_path.ok_or_else(|| {
            BackendError::Message("Network is no longer in range; rescan and try again".to_string())
        })?;
        let (_settings_path, active_path, _result) = mgr
            .add_and_activate_connection2(settings, &target.device_path, &ap_path, HashMap::new())
            .await
            .map_err(|e| map_zbus_error("connect to Wi-Fi", e))?;
        self.wait_active_connection(&active_path).await
    }

    async fn direct_wifi_disconnect(&self) -> BackendResult<()> {
        let mgr = self.wifi_manager().await?;
        let profiles = self.wifi_profiles().await.unwrap_or_default();
        let active_conns = self.active_nm_connections().await.unwrap_or_default();
        let mut hotspot_active = false;
        for (active_path, settings_path, _specific, ac_state) in &active_conns {
            if *ac_state != AC_STATE_ACTIVATED {
                continue;
            }
            let Some(profile) = profiles.iter().find(|p| p.path == *settings_path) else {
                continue;
            };
            if profile.is_hotspot() {
                hotspot_active = true;
                continue;
            }
            mgr.deactivate_connection(active_path)
                .await
                .map_err(|e| map_zbus_error("disconnect Wi-Fi", e))?;
            return Ok(());
        }
        if hotspot_active {
            Err(BackendError::Message(
                "A hotspot is active. Press h on the Wi-Fi tab to stop it.".to_string(),
            ))
        } else {
            Err(BackendError::Message("Not connected to Wi-Fi".to_string()))
        }
    }

    async fn direct_wifi_forget(&self, uuid: &str) -> BackendResult<()> {
        let profiles = self.wifi_profiles().await.unwrap_or_default();
        let profile = profiles
            .iter()
            .find(|p| p.uuid == uuid)
            .ok_or_else(|| BackendError::Message("Saved profile no longer exists".to_string()))?;
        let proxy = NmConnectionProxy::builder(&self.conn)
            .path(profile.path.as_str())
            .map_err(|e| map_zbus_error("saved profile", e))?
            .build()
            .await
            .map_err(|e| map_zbus_error("saved profile", e))?;
        proxy
            .delete()
            .await
            .map_err(|e| map_zbus_error("forget Wi-Fi profile", e))
    }

    async fn direct_wifi_start_hotspot(&self, request: &HotspotRequest) -> BackendResult<()> {
        if request.ssid.is_empty() || request.ssid.len() > 32 {
            return Err(BackendError::Message(
                "Hotspot SSID must be 1-32 bytes".to_string(),
            ));
        }
        if request.password.len() < 8 || request.password.len() > 63 {
            return Err(BackendError::Message(
                "Hotspot password must be 8-63 characters".to_string(),
            ));
        }
        let mgr = self.wifi_manager().await?;
        if !mgr.wireless_enabled().await.unwrap_or(false) {
            return Err(BackendError::Message(
                "Wi-Fi is turned off. Press Space to enable it.".to_string(),
            ));
        }
        let device_paths = mgr
            .get_devices()
            .await
            .map_err(|e| map_zbus_error("list network devices", e))?;
        let mut device_path = None;
        for path in device_paths {
            let Ok(dev) = NmDeviceProxy::builder(&self.conn)
                .path(path.as_str())
                .map_err(|e| map_zbus_error("network device", e))?
                .build()
                .await
            else {
                continue;
            };
            if dev.device_type().await.unwrap_or(0) == NM_DEVICE_TYPE_WIFI {
                device_path = Some(path);
                break;
            }
        }
        let device_path = device_path
            .ok_or_else(|| BackendError::Message("No Wi-Fi adapter found".to_string()))?;

        let ssid_name = display_bytes(&request.ssid);
        let mut connection = HashMap::new();
        connection.insert("id".to_string(), ov(format!("wbt hotspot {}", ssid_name)));
        connection.insert("type".to_string(), ov("802-11-wireless".to_string()));
        connection.insert("autoconnect".to_string(), ov(false));

        let mut wireless = HashMap::new();
        wireless.insert("ssid".to_string(), ov(request.ssid.clone()));
        wireless.insert("mode".to_string(), ov("ap".to_string()));
        wireless.insert("band".to_string(), ov(request.band.nm_band().to_string()));
        wireless.insert("channel".to_string(), ov(request.band.channel()));
        wireless.insert(
            "security".to_string(),
            ov("802-11-wireless-security".to_string()),
        );

        let mut sec = HashMap::new();
        sec.insert("key-mgmt".to_string(), ov("wpa-psk".to_string()));
        sec.insert("psk".to_string(), ov(request.password.clone()));

        let mut ipv4 = HashMap::new();
        ipv4.insert("method".to_string(), ov("shared".to_string()));
        let mut ipv6 = HashMap::new();
        ipv6.insert("method".to_string(), ov("shared".to_string()));

        let mut settings = HashMap::new();
        settings.insert("connection".to_string(), connection);
        settings.insert("802-11-wireless".to_string(), wireless);
        settings.insert("802-11-wireless-security".to_string(), sec);
        settings.insert("ipv4".to_string(), ipv4);
        settings.insert("ipv6".to_string(), ipv6);

        let (_settings_path, active_path, _result) = mgr
            .add_and_activate_connection2(settings, &device_path, &root_path(), HashMap::new())
            .await
            .map_err(|e| map_zbus_error("start hotspot", e))?;
        self.wait_active_connection(&active_path).await
    }

    async fn direct_wifi_stop_hotspot(&self) -> BackendResult<()> {
        let mgr = self.wifi_manager().await?;
        let profiles = self.wifi_profiles().await.unwrap_or_default();
        let active_conns = self.active_nm_connections().await.unwrap_or_default();
        let mut target = None;
        for (active_path, settings_path, _specific, ac_state) in active_conns {
            if ac_state != AC_STATE_ACTIVATED {
                continue;
            }
            if let Some(profile) = profiles
                .iter()
                .find(|p| p.path == settings_path && p.is_hotspot())
            {
                target = Some((active_path, profile.path.clone()));
                break;
            }
        }
        let (active_path, settings_path) =
            target.ok_or_else(|| BackendError::Message("No hotspot is active".to_string()))?;
        mgr.deactivate_connection(&active_path)
            .await
            .map_err(|e| map_zbus_error("stop hotspot", e))?;
        sleep(Duration::from_millis(300)).await;
        if let Ok(proxy) = NmConnectionProxy::builder(&self.conn)
            .path(settings_path.as_str())
            .map_err(|e| map_zbus_error("hotspot profile", e))?
            .build()
            .await
        {
            let _ = proxy.delete().await;
        }
        Ok(())
    }

    // ---- Bluetooth snapshot --------------------------------------------

    async fn bt_adapter_path(&self) -> BackendResult<OwnedObjectPath> {
        let om = ObjectManagerProxy::builder(&self.conn)
            .destination(BLUEZ_DEST)
            .map_err(|e| map_zbus_error("BlueZ", e))?
            .path("/")
            .map_err(|e| map_zbus_error("BlueZ", e))?
            .build()
            .await
            .map_err(|e| map_zbus_error("BlueZ", e))?;
        let objects = om
            .get_managed_objects()
            .await
            .map_err(|e| map_zbus_error("BlueZ", e.into()))?;
        objects
            .iter()
            .find(|(_, ifaces)| ifaces.keys().any(|k| k.as_str() == "org.bluez.Adapter1"))
            .map(|(path, _)| path.clone())
            .ok_or_else(|| BackendError::Message("No Bluetooth adapter found".to_string()))
    }

    async fn bluetooth_snapshot(&self) -> BluetoothState {
        match self.bluetooth_snapshot_inner().await {
            Ok(state) => state,
            Err(e) => BluetoothState {
                available: false,
                error: Some(e.message()),
                ..Default::default()
            },
        }
    }

    async fn bluetooth_snapshot_inner(&self) -> BackendResult<BluetoothState> {
        let om = ObjectManagerProxy::builder(&self.conn)
            .destination(BLUEZ_DEST)
            .map_err(|e| map_zbus_error("BlueZ", e))?
            .path("/")
            .map_err(|e| map_zbus_error("BlueZ", e))?
            .build()
            .await
            .map_err(|e| map_zbus_error("Bluetooth service", e))?;
        let objects = om
            .get_managed_objects()
            .await
            .map_err(|e| map_zbus_error("Bluetooth service", e.into()))?;

        let mut state = BluetoothState {
            available: true,
            ..Default::default()
        };

        let adapter_entry = objects
            .iter()
            .find(|(_, ifaces)| ifaces.contains_key("org.bluez.Adapter1"));
        let Some((adapter_path, adapter_ifaces)) = adapter_entry else {
            return Ok(state);
        };
        let Some(adapter_props) = adapter_ifaces.get("org.bluez.Adapter1") else {
            return Ok(state);
        };
        state.adapter_path = Some(adapter_path.as_str().to_string());
        state.enabled = prop::<bool>(adapter_props, "Powered").unwrap_or(false);
        state.discovering = prop::<bool>(adapter_props, "Discovering").unwrap_or(false);
        state.adapter_address = prop::<String>(adapter_props, "Address").unwrap_or_default();
        state.adapter_name = prop::<String>(adapter_props, "Alias")
            .or_else(|| prop::<String>(adapter_props, "Name"))
            .unwrap_or_else(|| "Bluetooth adapter".to_string());

        let mut name_entries = Vec::new();
        let adapter_path_str = adapter_path.as_str().to_string();
        for (path, ifaces) in &objects {
            let Some(props) = ifaces.get("org.bluez.Device1") else {
                continue;
            };
            let device_adapter = prop::<OwnedObjectPath>(props, "Adapter")
                .map(|p| p.as_str().to_string())
                .unwrap_or_default();
            if !device_adapter.is_empty() && device_adapter != adapter_path_str {
                continue;
            }
            let address = prop::<String>(props, "Address")
                .unwrap_or_else(|| address_from_bt_path(path.as_str()));
            let name = prop::<String>(props, "Name").unwrap_or_default();
            let alias = prop::<String>(props, "Alias").unwrap_or_default();
            let battery = ifaces
                .get("org.bluez.Battery1")
                .and_then(|b| prop::<u8>(b, "Percentage"));
            let device = BtDevice {
                path: path.as_str().to_string(),
                address: address.clone(),
                name,
                alias,
                paired: prop::<bool>(props, "Paired").unwrap_or(false),
                bonded: prop::<bool>(props, "Bonded").unwrap_or(false),
                trusted: prop::<bool>(props, "Trusted").unwrap_or(false),
                connected: prop::<bool>(props, "Connected").unwrap_or(false),
                rssi: prop::<i16>(props, "RSSI"),
                battery,
                icon: prop::<String>(props, "Icon"),
                uuids: prop::<Vec<String>>(props, "UUIDs").unwrap_or_default(),
                adapter: device_adapter,
            };
            if !device.name.is_empty() || !device.alias.is_empty() || device.is_known() {
                name_entries.push((device.path.clone(), device.display_name()));
            }
            state.devices.push(device);
        }
        self.note_names(name_entries);
        state.sort_devices();
        Ok(state)
    }

    async fn bt_adapter_at<'a>(
        &'a self,
        path: &'a OwnedObjectPath,
    ) -> BackendResult<BtAdapterProxy<'a>> {
        BtAdapterProxy::builder(&self.conn)
            .path(path.as_str())
            .map_err(|e| map_zbus_error("Bluetooth adapter", e))?
            .build()
            .await
            .map_err(|e| map_zbus_error("Bluetooth adapter", e))
    }

    async fn direct_bluetooth_set_enabled(&self, enabled: bool) -> BackendResult<()> {
        let path = self.bt_adapter_path().await?;
        let adapter = self.bt_adapter_at(&path).await?;
        adapter
            .set_powered(enabled)
            .await
            .map_err(|e| map_zbus_error("toggle Bluetooth", e))?;
        if !enabled {
            self.scan_generation.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }

    async fn direct_bluetooth_scan(&self, enabled: bool) -> BackendResult<()> {
        let path = self.bt_adapter_path().await?;
        let adapter = self.bt_adapter_at(&path).await?;
        if enabled {
            if !adapter.powered().await.unwrap_or(false) {
                return Err(BackendError::Message(
                    "Bluetooth is turned off. Press Space to enable it.".to_string(),
                ));
            }
            match adapter.start_discovery().await {
                Ok(()) => {}
                Err(e) if is_in_progress_like(&e) => {}
                Err(e) => return Err(map_zbus_error("start Bluetooth scan", e)),
            }
            let generation = self.scan_generation.fetch_add(1, Ordering::SeqCst) + 1;
            let scan_generation = self.scan_generation.clone();
            let timeout = self.scan_timeout_secs;
            let conn = self.conn.clone();
            let path_str = path.as_str().to_string();
            tokio::spawn(async move {
                sleep(Duration::from_secs(timeout)).await;
                if scan_generation.load(Ordering::SeqCst) == generation {
                    let builder = BtAdapterProxy::builder(&conn).path(path_str.as_str());
                    if let Ok(builder) = builder {
                        if let Ok(proxy) = builder.build().await {
                            let _ = proxy.stop_discovery().await;
                        }
                    }
                }
            });
        } else {
            self.scan_generation.fetch_add(1, Ordering::SeqCst);
            match adapter.stop_discovery().await {
                Ok(()) => {}
                Err(e) => {
                    // Stopping a scan that is already stopped is harmless.
                    let text = e.to_string().to_ascii_lowercase();
                    if !text.contains("no discovery") && !is_in_progress_like(&e) {
                        return Err(map_zbus_error("stop Bluetooth scan", e));
                    }
                }
            }
        }
        Ok(())
    }

    async fn bt_device_proxy<'a>(&'a self, path: &'a str) -> BackendResult<BtDevice1Proxy<'a>> {
        BtDevice1Proxy::builder(&self.conn)
            .path(path)
            .map_err(|e| map_zbus_error("Bluetooth device", e))?
            .build()
            .await
            .map_err(|e| map_zbus_error("Bluetooth device", e))
    }

    async fn direct_bluetooth_pair(&self, device_path: &str) -> BackendResult<()> {
        if self.broker.is_none() {
            return Err(BackendError::Message(
                "Pairing agent is unavailable; restart wbt with BlueZ running".to_string(),
            ));
        }
        let proxy = self.bt_device_proxy(device_path).await?;
        match tokio::time::timeout(Duration::from_secs(120), proxy.pair()).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(map_zbus_error("pair Bluetooth device", e)),
            Err(_) => Err(BackendError::Message(
                "Pairing timed out after 120 seconds".to_string(),
            )),
        }
    }

    async fn direct_bluetooth_connect(&self, device_path: &str) -> BackendResult<()> {
        let proxy = self.bt_device_proxy(device_path).await?;
        match tokio::time::timeout(Duration::from_secs(30), proxy.connect()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(map_zbus_error("connect Bluetooth device", e)),
            Err(_) => {
                return Err(BackendError::Message(
                    "Timed out connecting Bluetooth device".to_string(),
                ))
            }
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if proxy.connected().await.unwrap_or(false) {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(BackendError::Message(
                    "Device did not report a connected state".to_string(),
                ));
            }
            sleep(Duration::from_millis(250)).await;
        }
    }

    async fn direct_bluetooth_disconnect(&self, device_path: &str) -> BackendResult<()> {
        let proxy = self.bt_device_proxy(device_path).await?;
        match tokio::time::timeout(Duration::from_secs(15), proxy.disconnect()).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => {
                let text = e.to_string().to_ascii_lowercase();
                if text.contains("notconnected") || text.contains("not connected") {
                    Ok(())
                } else {
                    Err(map_zbus_error("disconnect Bluetooth device", e))
                }
            }
            Err(_) => Err(BackendError::Message(
                "Timed out disconnecting Bluetooth device".to_string(),
            )),
        }
    }

    async fn direct_bluetooth_set_trusted(
        &self,
        device_path: &str,
        trusted: bool,
    ) -> BackendResult<()> {
        let proxy = self.bt_device_proxy(device_path).await?;
        proxy
            .set_trusted(trusted)
            .await
            .map_err(|e| map_zbus_error("update trust setting", e))
    }

    async fn direct_bluetooth_remove(&self, device_path: &str) -> BackendResult<()> {
        let adapter_path = self.bt_adapter_path().await?;
        let adapter = self.bt_adapter_at(&adapter_path).await?;
        let device_obj = OwnedObjectPath::try_from(device_path)
            .map_err(|e| BackendError::Message(format!("invalid device path: {}", e)))?;
        adapter
            .remove_device(&device_obj)
            .await
            .map_err(|e| map_zbus_error("remove Bluetooth device", e))
    }
}

// ---------------------------------------------------------------------------
// Backend trait implementation with narrow sudo fallback

#[async_trait]
impl Backend for DbusBackend {
    async fn snapshot(&self) -> Snapshot {
        let (wifi, bluetooth, audio) = tokio::join!(
            self.wifi_snapshot(),
            self.bluetooth_snapshot(),
            fetch_audio_state()
        );
        Snapshot {
            wifi,
            bluetooth,
            audio,
        }
    }

    async fn wifi_set_enabled(&self, enabled: bool) -> BackendResult<()> {
        match self.direct_wifi_set_enabled(enabled).await {
            Err(e) if e.is_auth() && self.allow_sudo => {
                run_helper(&HelperRequest::new(
                    HelperOp::WifiSetEnabled { enabled },
                    None,
                ))
                .await
            }
            other => other,
        }
    }

    async fn wifi_scan(&self) -> BackendResult<()> {
        self.direct_wifi_scan().await
    }

    async fn wifi_connect(
        &self,
        ssid: &[u8],
        password: Option<String>,
        saved_uuid: Option<String>,
    ) -> BackendResult<()> {
        match self
            .direct_wifi_connect(ssid, password.clone(), saved_uuid.clone())
            .await
        {
            Err(e) if e.is_auth() && self.allow_sudo => {
                let secret = if saved_uuid.is_some() { None } else { password };
                let op = HelperOp::WifiConnect {
                    ssid: ssid.to_vec(),
                    saved_uuid,
                };
                run_helper(&HelperRequest::new(op, secret)).await
            }
            other => other,
        }
    }

    async fn wifi_disconnect(&self) -> BackendResult<()> {
        match self.direct_wifi_disconnect().await {
            Err(e) if e.is_auth() && self.allow_sudo => {
                run_helper(&HelperRequest::new(HelperOp::WifiDisconnect, None)).await
            }
            other => other,
        }
    }

    async fn wifi_forget(&self, uuid: &str) -> BackendResult<()> {
        match self.direct_wifi_forget(uuid).await {
            Err(e) if e.is_auth() && self.allow_sudo => {
                run_helper(&HelperRequest::new(
                    HelperOp::WifiForget {
                        uuid: uuid.to_string(),
                    },
                    None,
                ))
                .await
            }
            other => other,
        }
    }

    async fn wifi_start_hotspot(&self, request: HotspotRequest) -> BackendResult<()> {
        match self.direct_wifi_start_hotspot(&request).await {
            Err(e) if e.is_auth() && self.allow_sudo => {
                let op = HelperOp::WifiStartHotspot {
                    ssid: request.ssid.clone(),
                    band: request.band.nm_band().to_string(),
                    channel: request.band.channel(),
                };
                run_helper(&HelperRequest::new(op, Some(request.password.clone()))).await
            }
            other => other,
        }
    }

    async fn wifi_stop_hotspot(&self) -> BackendResult<()> {
        match self.direct_wifi_stop_hotspot().await {
            Err(e) if e.is_auth() && self.allow_sudo => {
                run_helper(&HelperRequest::new(HelperOp::WifiStopHotspot, None)).await
            }
            other => other,
        }
    }

    async fn bluetooth_set_enabled(&self, enabled: bool) -> BackendResult<()> {
        match self.direct_bluetooth_set_enabled(enabled).await {
            Err(e) if e.is_auth() && self.allow_sudo => {
                run_helper(&HelperRequest::new(
                    HelperOp::BtSetEnabled { enabled },
                    None,
                ))
                .await
            }
            other => other,
        }
    }

    async fn bluetooth_scan(&self, enabled: bool) -> BackendResult<()> {
        self.direct_bluetooth_scan(enabled).await
    }

    async fn bluetooth_pair(&self, device_path: &str) -> BackendResult<()> {
        // Pairing is interactive and needs our registered Agent1, so it is never
        // routed through the non-interactive root helper.
        self.direct_bluetooth_pair(device_path).await
    }

    async fn bluetooth_connect(&self, device_path: &str) -> BackendResult<()> {
        match self.direct_bluetooth_connect(device_path).await {
            Err(e) if e.is_auth() && self.allow_sudo => {
                run_helper(&HelperRequest::new(
                    HelperOp::BtConnect {
                        path: device_path.to_string(),
                    },
                    None,
                ))
                .await
            }
            other => other,
        }
    }

    async fn bluetooth_disconnect(&self, device_path: &str) -> BackendResult<()> {
        match self.direct_bluetooth_disconnect(device_path).await {
            Err(e) if e.is_auth() && self.allow_sudo => {
                run_helper(&HelperRequest::new(
                    HelperOp::BtDisconnect {
                        path: device_path.to_string(),
                    },
                    None,
                ))
                .await
            }
            other => other,
        }
    }

    async fn bluetooth_set_trusted(&self, device_path: &str, trusted: bool) -> BackendResult<()> {
        match self
            .direct_bluetooth_set_trusted(device_path, trusted)
            .await
        {
            Err(e) if e.is_auth() && self.allow_sudo => {
                run_helper(&HelperRequest::new(
                    HelperOp::BtSetTrusted {
                        path: device_path.to_string(),
                        trusted,
                    },
                    None,
                ))
                .await
            }
            other => other,
        }
    }

    async fn bluetooth_remove(&self, device_path: &str) -> BackendResult<()> {
        match self.direct_bluetooth_remove(device_path).await {
            Err(e) if e.is_auth() && self.allow_sudo => {
                run_helper(&HelperRequest::new(
                    HelperOp::BtRemove {
                        path: device_path.to_string(),
                    },
                    None,
                ))
                .await
            }
            other => other,
        }
    }

    async fn audio_set_profile(&self, card_name: &str, profile: &str) -> BackendResult<()> {
        set_audio_profile(card_name, profile).await
    }
}

/// Execute a single request in the privileged helper process.
pub async fn execute_helper_request(request: &HelperRequest) -> HelperResponse {
    let backend = match DbusBackend::connect(false, None, 10).await {
        Ok(b) => b,
        Err(e) => return HelperResponse::err(e.message()),
    };
    let secret = request.secret.clone();
    let result = match &request.op {
        HelperOp::WifiSetEnabled { enabled } => backend.direct_wifi_set_enabled(*enabled).await,
        HelperOp::WifiConnect { ssid, saved_uuid } => {
            backend
                .direct_wifi_connect(ssid, secret, saved_uuid.clone())
                .await
        }
        HelperOp::WifiDisconnect => backend.direct_wifi_disconnect().await,
        HelperOp::WifiForget { uuid } => backend.direct_wifi_forget(uuid).await,
        HelperOp::WifiStartHotspot {
            ssid,
            band,
            channel: _,
        } => {
            let band = if band == "a" {
                crate::model::HotspotBand::A
            } else {
                crate::model::HotspotBand::Bg
            };
            let req = HotspotRequest {
                ssid: ssid.clone(),
                password: secret.unwrap_or_default(),
                band,
            };
            backend.direct_wifi_start_hotspot(&req).await
        }
        HelperOp::WifiStopHotspot => backend.direct_wifi_stop_hotspot().await,
        HelperOp::BtSetEnabled { enabled } => backend.direct_bluetooth_set_enabled(*enabled).await,
        HelperOp::BtConnect { path } => backend.direct_bluetooth_connect(path).await,
        HelperOp::BtDisconnect { path } => backend.direct_bluetooth_disconnect(path).await,
        HelperOp::BtSetTrusted { path, trusted } => {
            backend.direct_bluetooth_set_trusted(path, *trusted).await
        }
        HelperOp::BtRemove { path } => backend.direct_bluetooth_remove(path).await,
    };
    match result {
        Ok(()) => HelperResponse::ok(),
        Err(e) => HelperResponse::err(e.message()),
    }
}
