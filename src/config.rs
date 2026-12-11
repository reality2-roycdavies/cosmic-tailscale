use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Credentials {
    pub username: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub ssh_usernames: HashMap<String, String>,
    /// Credentials keyed by "service:dns_name" (e.g. "rdp:myhost.tail1234.ts.net")
    #[serde(default)]
    pub credentials: HashMap<String, Credentials>,
    /// Look for SSH / VNC / RDP / NoMachine / web servers on online devices.
    #[serde(default = "default_true")]
    pub probe_services: bool,
    /// Show a notification when a device comes online.
    #[serde(default)]
    pub notify_devices: bool,
    /// Save incoming Taildrop files as soon as they arrive.
    #[serde(default)]
    pub auto_receive: bool,
    /// Where Taildrop files are saved; the Downloads folder when empty.
    #[serde(default)]
    pub taildrop_dir: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            ssh_usernames: HashMap::new(),
            credentials: HashMap::new(),
            probe_services: true,
            notify_devices: false,
            auto_receive: false,
            taildrop_dir: String::new(),
        }
    }
}

impl AppConfig {
    fn config_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("~/.config"))
            .join("cosmic-tailscale")
            .join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        match std::fs::read_to_string(&path) {
            Ok(contents) => serde_json::from_str(&contents).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            if let Err(e) = std::fs::write(&path, json) {
                eprintln!("Failed to save config: {e}");
            }
        }
    }

    pub fn get_creds(&self, service: &str, dns_name: &str) -> Option<&Credentials> {
        let key = format!("{service}:{dns_name}");
        self.credentials.get(&key)
    }

    pub fn save_creds(&mut self, service: &str, dns_name: &str, creds: Credentials) {
        let key = format!("{service}:{dns_name}");
        self.credentials.insert(key, creds);
        self.save();
    }

    /// The folder Taildrop files are saved to.
    pub fn taildrop_dir(&self) -> PathBuf {
        if self.taildrop_dir.is_empty() {
            dirs::download_dir()
                .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
                .unwrap_or_else(|| PathBuf::from("."))
        } else {
            PathBuf::from(&self.taildrop_dir)
        }
    }
}

/// An on/off option of the applet itself (as opposed to a Tailscale preference).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AppOption {
    ProbeServices,
    NotifyDevices,
    AutoReceive,
}

impl AppOption {
    pub const ALL: [Self; 3] = [Self::ProbeServices, Self::NotifyDevices, Self::AutoReceive];

    /// Key used by the settings hub protocol.
    pub fn key(self) -> &'static str {
        match self {
            Self::ProbeServices => "probe_services",
            Self::NotifyDevices => "notify_devices",
            Self::AutoReceive => "auto_receive",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ProbeServices => "Detect SSH, remote desktop and web servers",
            Self::NotifyDevices => "Notify when a device comes online",
            Self::AutoReceive => "Save Taildrop files automatically",
        }
    }

    pub fn get(self, config: &AppConfig) -> bool {
        match self {
            Self::ProbeServices => config.probe_services,
            Self::NotifyDevices => config.notify_devices,
            Self::AutoReceive => config.auto_receive,
        }
    }

    pub fn set(self, config: &mut AppConfig, value: bool) {
        match self {
            Self::ProbeServices => config.probe_services = value,
            Self::NotifyDevices => config.notify_devices = value,
            Self::AutoReceive => config.auto_receive = value,
        }
    }
}
