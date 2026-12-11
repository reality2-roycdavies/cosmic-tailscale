//! Everything that talks to Tailscale: the `tailscale` CLI, the LocalAPI
//! socket (for the Taildrop inbox) and TCP probes of peers.
//!
//! All functions here block. The applet runs them off the UI thread (see
//! `applet::blocking`); the settings CLI calls them directly.

use serde::Deserialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PROBE_TIMEOUT: Duration = Duration::from_millis(400);
/// Default limit for a CLI call that should answer straight away.
const QUICK: Duration = Duration::from_secs(8);
const LOCALAPI_SOCKET: &str = "/var/run/tailscale/tailscaled.sock";

// --- Errors ---------------------------------------------------------------

/// Why a Tailscale call failed, sorted into the cases the UI treats differently.
#[derive(Debug, Clone, PartialEq)]
pub enum TsError {
    /// The `tailscale` binary is not installed / not on PATH.
    NotInstalled,
    /// `tailscaled` is not running.
    DaemonDown,
    /// The user may read but not change settings (not the operator).
    AccessDenied,
    /// The command did not finish in time.
    Timeout,
    Other(String),
}

impl std::fmt::Display for TsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotInstalled => write!(f, "Tailscale is not installed"),
            Self::DaemonDown => write!(f, "The Tailscale service (tailscaled) is not running"),
            Self::AccessDenied => write!(f, "Permission denied: this user is not the Tailscale operator"),
            Self::Timeout => write!(f, "Tailscale did not respond in time"),
            Self::Other(msg) => write!(f, "{msg}"),
        }
    }
}

fn classify(stderr: &str) -> TsError {
    let lower = stderr.to_lowercase();
    if lower.contains("access denied") || lower.contains("permission denied") {
        TsError::AccessDenied
    } else if lower.contains("is tailscaled running")
        || lower.contains("failed to connect to local tailscaled")
        || lower.contains("tailscaled.sock")
    {
        TsError::DaemonDown
    } else {
        // Keep the first meaningful line; CLI errors can be long.
        let line = stderr
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("tailscale command failed");
        TsError::Other(line.to_string())
    }
}

/// Runs `tailscale <args>` and returns its stdout, killing it after `timeout`.
fn run(args: &[&str], timeout: Duration) -> Result<String, TsError> {
    let mut child = Command::new("tailscale")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                TsError::NotInstalled
            } else {
                TsError::Other(format!("Failed to run tailscale: {e}"))
            }
        })?;

    // Drain the pipes on their own threads so a chatty child cannot block.
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(s) = stdout.as_mut() {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(s) = stderr.as_mut() {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(TsError::Timeout);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(TsError::Other(format!("Failed to wait for tailscale: {e}"))),
        }
    };

    let stdout = String::from_utf8_lossy(&out_thread.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err_thread.join().unwrap_or_default()).into_owned();

    if status.success() {
        Ok(stdout)
    } else if stderr.trim().is_empty() {
        Err(classify(&stdout))
    } else {
        Err(classify(&stderr))
    }
}

// --- Status ---------------------------------------------------------------

/// The state of the Tailscale backend, as the UI needs it.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Backend {
    Running,
    Stopped,
    NeedsLogin,
    /// Logged in, but an admin has to approve this device.
    NeedsApproval,
    Starting,
    #[default]
    Unknown,
}

impl Backend {
    fn parse(state: &str) -> Self {
        match state {
            "Running" => Self::Running,
            "Stopped" => Self::Stopped,
            "NeedsLogin" | "NoState" => Self::NeedsLogin,
            "NeedsMachineAuth" => Self::NeedsApproval,
            "Starting" => Self::Starting,
            _ => Self::Unknown,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Running => "Connected",
            Self::Stopped => "Disconnected",
            Self::NeedsLogin => "Not logged in",
            Self::NeedsApproval => "Waiting for admin approval",
            Self::Starting => "Starting…",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ServiceInfo {
    pub ssh: bool,
    pub vnc: bool,
    pub vnc_type: VncType,
    pub rdp: bool,
    pub nomachine: bool,
    pub http: bool,
    pub https: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum VncType {
    #[default]
    None,
    RealVnc,
    Other,
}

/// Where a Mullvad (or other located) exit node is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Location {
    pub country: String,
    pub city: String,
}

#[derive(Debug, Clone, Default)]
pub struct PeerInfo {
    /// Stable node ID; used as the key for caches and selection.
    pub id: String,
    pub hostname: String,
    pub dns_name: String,
    pub tailscale_ips: Vec<String>,
    pub os: String,
    pub online: bool,
    /// This peer is the exit node currently in use.
    pub exit_node: bool,
    /// This peer offers itself as an exit node.
    pub exit_node_option: bool,
    /// The peer runs Tailscale SSH.
    pub ssh_enabled: bool,
    /// Home DERP region of the peer.
    pub relay: String,
    /// Direct endpoint in use, empty when relayed or idle.
    pub cur_addr: String,
    /// Traffic has flowed recently.
    pub active: bool,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    /// Unix seconds; 0 when unknown.
    pub last_seen: i64,
    /// Unix seconds; 0 when the key does not expire.
    pub key_expiry: i64,
    pub tags: Vec<String>,
    /// Login name of the owner when it is not the current user.
    pub owner: String,
    /// Files can be sent to this peer with Taildrop.
    pub taildrop: bool,
    pub location: Option<Location>,
}

impl PeerInfo {
    /// The display name: first label of DNSName if available, otherwise hostname.
    pub fn display_name(&self) -> &str {
        if !self.dns_name.is_empty() {
            self.dns_name.split('.').next().unwrap_or(&self.hostname)
        } else {
            &self.hostname
        }
    }

    /// Full DNS name without trailing dot.
    pub fn dns_display(&self) -> String {
        self.dns_name.trim_end_matches('.').to_string()
    }

    pub fn ipv4(&self) -> &str {
        self.tailscale_ips
            .iter()
            .find(|ip| !ip.contains(':'))
            .or_else(|| self.tailscale_ips.first())
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn ipv6(&self) -> &str {
        self.tailscale_ips
            .iter()
            .find(|ip| ip.contains(':'))
            .map(String::as_str)
            .unwrap_or("")
    }

    /// MagicDNS name when there is one, otherwise the IPv4 address.
    pub fn address(&self) -> String {
        let dns = self.dns_display();
        if dns.is_empty() {
            self.ipv4().to_string()
        } else {
            dns
        }
    }

    /// HTTPS URL for this peer (requires MagicDNS).
    pub fn https_url(&self) -> String {
        let dns = self.dns_display();
        if dns.is_empty() {
            String::new()
        } else {
            format!("https://{dns}")
        }
    }

    /// A Mullvad-style exit node rather than one of the tailnet's own devices.
    pub fn is_located_exit_node(&self) -> bool {
        self.location.is_some()
    }

    /// "Direct", "Relay (syd)", "Idle" or "Offline".
    pub fn connection_label(&self) -> String {
        if !self.online {
            "Offline".to_string()
        } else if !self.cur_addr.is_empty() {
            format!("Direct ({})", self.cur_addr)
        } else if self.active && !self.relay.is_empty() {
            format!("Relayed via {}", self.relay)
        } else {
            "Idle".to_string()
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TailscaleStatus {
    pub backend: Backend,
    pub version: String,
    /// Set while a login is in progress.
    pub auth_url: String,
    pub self_node: PeerInfo,
    /// HTTPS URL of this device, when HTTPS certificates are enabled for it.
    pub self_https_url: String,
    pub peers: Vec<PeerInfo>,
    pub tailnet_name: String,
    pub health: Vec<String>,
    /// A newer Tailscale release, empty when up to date or unknown.
    pub update_available: String,
}

impl TailscaleStatus {
    pub fn connected(&self) -> bool {
        self.backend == Backend::Running
    }

    pub fn exit_node(&self) -> Option<&PeerInfo> {
        self.peers.iter().find(|p| p.exit_node)
    }

    /// The tailnet's devices, without Mullvad-style exit nodes.
    pub fn devices(&self) -> impl Iterator<Item = &PeerInfo> {
        self.peers.iter().filter(|p| !p.is_located_exit_node())
    }

    pub fn peer(&self, id: &str) -> Option<&PeerInfo> {
        self.peers.iter().find(|p| p.id == id)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawStatus {
    #[serde(default)]
    backend_state: String,
    #[serde(default)]
    version: String,
    #[serde(default, rename = "AuthURL")]
    auth_url: String,
    #[serde(default, rename = "Self")]
    self_node: Option<RawPeer>,
    #[serde(default)]
    peer: Option<HashMap<String, RawPeer>>,
    #[serde(default)]
    user: Option<HashMap<String, RawUser>>,
    #[serde(default)]
    current_tailnet: Option<RawTailnet>,
    #[serde(default)]
    cert_domains: Option<Vec<String>>,
    #[serde(default)]
    health: Option<Vec<String>>,
    #[serde(default)]
    client_version: Option<RawClientVersion>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct RawPeer {
    #[serde(default, rename = "ID")]
    id: String,
    #[serde(default)]
    host_name: String,
    #[serde(default, rename = "DNSName")]
    dns_name: String,
    #[serde(default, rename = "TailscaleIPs")]
    tailscale_ips: Option<Vec<String>>,
    #[serde(default, rename = "OS")]
    os: String,
    #[serde(default, rename = "UserID")]
    user_id: i64,
    #[serde(default)]
    online: bool,
    #[serde(default)]
    exit_node: bool,
    #[serde(default)]
    exit_node_option: bool,
    #[serde(default)]
    relay: String,
    #[serde(default)]
    cur_addr: String,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    rx_bytes: u64,
    #[serde(default)]
    tx_bytes: u64,
    #[serde(default)]
    last_seen: Option<String>,
    #[serde(default)]
    key_expiry: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default, rename = "sshHostKeys")]
    ssh_host_keys: Option<Vec<String>>,
    #[serde(default)]
    taildrop_target: i64,
    #[serde(default)]
    location: Option<RawLocation>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawLocation {
    #[serde(default)]
    country: String,
    #[serde(default)]
    city: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawUser {
    #[serde(default)]
    login_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawTailnet {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawClientVersion {
    #[serde(default)]
    running_latest: bool,
    #[serde(default)]
    latest_version: String,
}

fn convert_peer(raw: RawPeer, self_user: i64, users: &HashMap<String, RawUser>) -> PeerInfo {
    let owner = if raw.user_id != 0 && raw.user_id != self_user {
        users
            .get(&raw.user_id.to_string())
            .map(|u| u.login_name.clone())
            .unwrap_or_default()
    } else {
        String::new()
    };

    PeerInfo {
        id: raw.id,
        hostname: raw.host_name,
        dns_name: raw.dns_name,
        tailscale_ips: raw.tailscale_ips.unwrap_or_default(),
        os: raw.os,
        online: raw.online,
        exit_node: raw.exit_node,
        exit_node_option: raw.exit_node_option,
        ssh_enabled: raw.ssh_host_keys.is_some_and(|k| !k.is_empty()),
        relay: raw.relay,
        cur_addr: raw.cur_addr,
        active: raw.active,
        rx_bytes: raw.rx_bytes,
        tx_bytes: raw.tx_bytes,
        last_seen: raw.last_seen.as_deref().and_then(parse_rfc3339).unwrap_or(0),
        key_expiry: raw.key_expiry.as_deref().and_then(parse_rfc3339).unwrap_or(0),
        tags: raw.tags.unwrap_or_default(),
        owner,
        // ipnstate.TaildropTargetAvailable == 1
        taildrop: raw.taildrop_target == 1,
        location: raw.location.map(|l| Location {
            country: l.country,
            city: l.city,
        }),
    }
}

/// Parses the JSON printed by `tailscale status --json`.
pub fn parse_status(json: &str) -> Result<TailscaleStatus, TsError> {
    let raw: RawStatus = serde_json::from_str(json)
        .map_err(|e| TsError::Other(format!("Could not read Tailscale status: {e}")))?;

    let users = raw.user.unwrap_or_default();
    let self_raw = raw.self_node.unwrap_or_default();
    let self_user = self_raw.user_id;
    let self_node = convert_peer(self_raw, self_user, &users);

    let self_dns = self_node.dns_display();
    let self_https_url = if !self_dns.is_empty()
        && raw.cert_domains.unwrap_or_default().iter().any(|d| d == &self_dns)
    {
        format!("https://{self_dns}")
    } else {
        String::new()
    };

    let mut peers: Vec<PeerInfo> = raw
        .peer
        .unwrap_or_default()
        .into_values()
        .map(|p| convert_peer(p, self_user, &users))
        .collect();

    // Online first, then alphabetical by the name that is shown.
    peers.sort_by(|a, b| {
        b.online.cmp(&a.online).then_with(|| {
            a.display_name()
                .to_lowercase()
                .cmp(&b.display_name().to_lowercase())
        })
    });

    // "1.106.4-t88274021a-g0d21e28df" -> "1.106.4"
    let version = raw.version.split('-').next().unwrap_or("").to_string();

    let update_available = raw
        .client_version
        .filter(|v| !v.running_latest && !v.latest_version.is_empty())
        .map(|v| v.latest_version)
        .unwrap_or_default();

    Ok(TailscaleStatus {
        backend: Backend::parse(&raw.backend_state),
        version,
        auth_url: raw.auth_url,
        self_node,
        self_https_url,
        peers,
        tailnet_name: raw.current_tailnet.map(|t| t.name).unwrap_or_default(),
        health: raw.health.unwrap_or_default(),
        update_available,
    })
}

pub fn get_status() -> Result<TailscaleStatus, TsError> {
    parse_status(&run(&["status", "--json"], QUICK)?)
}

// --- Preferences ----------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct TailscalePrefs {
    pub accept_dns: bool,
    pub accept_routes: bool,
    pub shields_up: bool,
    pub run_ssh: bool,
    pub exit_node_allow_lan: bool,
    pub advertise_exit_node: bool,
    pub operator: String,
    pub login_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPrefs {
    #[serde(default, rename = "CorpDNS")]
    corp_dns: bool,
    #[serde(default)]
    route_all: bool,
    #[serde(default)]
    shields_up: bool,
    #[serde(default, rename = "RunSSH")]
    run_ssh: bool,
    #[serde(default, rename = "ExitNodeAllowLANAccess")]
    exit_node_allow_lan_access: bool,
    #[serde(default)]
    advertise_routes: Option<Vec<String>>,
    #[serde(default)]
    operator_user: String,
    #[serde(default)]
    config: Option<RawConfig>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawConfig {
    #[serde(default)]
    user_profile: Option<RawUserProfile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawUserProfile {
    #[serde(default)]
    login_name: String,
}

pub fn parse_prefs(json: &str) -> Result<TailscalePrefs, TsError> {
    let raw: RawPrefs = serde_json::from_str(json)
        .map_err(|e| TsError::Other(format!("Could not read Tailscale preferences: {e}")))?;

    let routes = raw.advertise_routes.unwrap_or_default();

    Ok(TailscalePrefs {
        accept_dns: raw.corp_dns,
        accept_routes: raw.route_all,
        shields_up: raw.shields_up,
        run_ssh: raw.run_ssh,
        exit_node_allow_lan: raw.exit_node_allow_lan_access,
        advertise_exit_node: routes.iter().any(|r| r == "0.0.0.0/0" || r == "::/0"),
        operator: raw.operator_user,
        login_name: raw
            .config
            .and_then(|c| c.user_profile)
            .map(|u| u.login_name)
            .unwrap_or_default(),
    })
}

pub fn get_prefs() -> Result<TailscalePrefs, TsError> {
    parse_prefs(&run(&["debug", "prefs"], QUICK)?)
}

/// A boolean preference that `tailscale set` can change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pref {
    AcceptDns,
    AcceptRoutes,
    ShieldsUp,
    RunSsh,
    ExitNodeAllowLan,
    AdvertiseExitNode,
}

impl Pref {
    pub const ALL: [Self; 6] = [
        Self::AcceptDns,
        Self::AcceptRoutes,
        Self::ShieldsUp,
        Self::RunSsh,
        Self::ExitNodeAllowLan,
        Self::AdvertiseExitNode,
    ];

    /// Key used by the settings hub protocol.
    pub fn key(self) -> &'static str {
        match self {
            Self::AcceptDns => "accept_dns",
            Self::AcceptRoutes => "accept_routes",
            Self::ShieldsUp => "shields_up",
            Self::RunSsh => "run_ssh",
            Self::ExitNodeAllowLan => "exit_node_allow_lan",
            Self::AdvertiseExitNode => "advertise_exit_node",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AcceptDns => "Use Tailscale DNS (MagicDNS)",
            Self::AcceptRoutes => "Use subnet routes from other devices",
            Self::ShieldsUp => "Block incoming connections",
            Self::RunSsh => "Run Tailscale SSH server",
            Self::ExitNodeAllowLan => "Allow local network access while using an exit node",
            Self::AdvertiseExitNode => "Offer this device as an exit node",
        }
    }

    pub fn get(self, prefs: &TailscalePrefs) -> bool {
        match self {
            Self::AcceptDns => prefs.accept_dns,
            Self::AcceptRoutes => prefs.accept_routes,
            Self::ShieldsUp => prefs.shields_up,
            Self::RunSsh => prefs.run_ssh,
            Self::ExitNodeAllowLan => prefs.exit_node_allow_lan,
            Self::AdvertiseExitNode => prefs.advertise_exit_node,
        }
    }

    pub fn set_local(self, prefs: &mut TailscalePrefs, value: bool) {
        match self {
            Self::AcceptDns => prefs.accept_dns = value,
            Self::AcceptRoutes => prefs.accept_routes = value,
            Self::ShieldsUp => prefs.shields_up = value,
            Self::RunSsh => prefs.run_ssh = value,
            Self::ExitNodeAllowLan => prefs.exit_node_allow_lan = value,
            Self::AdvertiseExitNode => prefs.advertise_exit_node = value,
        }
    }

    pub fn flag(self) -> &'static str {
        match self {
            Self::AcceptDns => "accept-dns",
            Self::AcceptRoutes => "accept-routes",
            Self::ShieldsUp => "shields-up",
            Self::RunSsh => "ssh",
            Self::ExitNodeAllowLan => "exit-node-allow-lan-access",
            Self::AdvertiseExitNode => "advertise-exit-node",
        }
    }
}

pub fn set_pref(pref: Pref, value: bool) -> Result<(), TsError> {
    run(&["set", &format!("--{}={value}", pref.flag())], QUICK).map(|_| ())
}

// --- Actions --------------------------------------------------------------

pub fn connect() -> Result<(), TsError> {
    // `up` waits for the Running state; give up after a while so that a
    // pending login cannot hang the applet (see `login`).
    run(&["up", "--timeout=20s"], Duration::from_secs(25)).map(|_| ())
}

pub fn disconnect() -> Result<(), TsError> {
    run(&["down"], QUICK).map(|_| ())
}

/// Uses `node` (an IP or MagicDNS name) as the exit node; `None` stops using one.
pub fn set_exit_node(node: Option<&str>) -> Result<(), TsError> {
    run(&["set", &format!("--exit-node={}", node.unwrap_or(""))], QUICK).map(|_| ())
}

/// Asks Tailscale which exit node it recommends. Returns its MagicDNS name.
pub fn suggest_exit_node() -> Result<String, TsError> {
    let out = run(&["exit-node", "suggest"], Duration::from_secs(12))?;
    Ok(parse_suggested_exit_node(&out))
}

fn parse_suggested_exit_node(out: &str) -> String {
    out.lines()
        .find_map(|l| l.strip_prefix("Suggested exit node:"))
        .map(|s| s.trim().trim_end_matches('.').to_string())
        .unwrap_or_default()
}

/// Starts an interactive login and returns the URL to open in a browser.
///
/// `tailscale login` keeps running until the login completes, so it is left
/// running in the background (it gives up by itself after `--timeout`).
pub fn login() -> Result<String, TsError> {
    let mut child = Command::new("tailscale")
        .args(["login", "--timeout=10m"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                TsError::NotInstalled
            } else {
                TsError::Other(format!("Failed to run tailscale: {e}"))
            }
        })?;

    let stderr = child.stderr.take();
    let (tx, rx) = std::sync::mpsc::channel::<Result<String, TsError>>();

    // Reads the child's output for the login URL, then keeps draining it and
    // reaps the child when it exits.
    std::thread::spawn(move || {
        use std::io::BufRead;
        let mut seen = String::new();
        let mut sent = false;
        if let Some(stderr) = stderr {
            for line in std::io::BufReader::new(stderr).lines().map_while(Result::ok) {
                if sent {
                    continue;
                }
                if let Some(url) = line.split_whitespace().find(|w| w.starts_with("https://")) {
                    let _ = tx.send(Ok(url.to_string()));
                    sent = true;
                } else {
                    seen.push_str(&line);
                    seen.push('\n');
                }
            }
        }
        let status = child.wait();
        if !sent {
            let _ = tx.send(match status {
                // Already logged in: nothing to open.
                Ok(s) if s.success() => Ok(String::new()),
                _ => Err(classify(&seen)),
            });
        }
    });

    rx.recv_timeout(Duration::from_secs(20))
        .unwrap_or(Err(TsError::Timeout))
}

/// Makes the current user the Tailscale operator, asking for the admin
/// password through polkit. Needed once before settings can be changed.
pub fn grant_operator() -> Result<(), TsError> {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .map_err(|_| TsError::Other("Could not determine the current user".into()))?;

    let output = Command::new("pkexec")
        .args(["tailscale", "set", &format!("--operator={user}")])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| TsError::Other(format!("Failed to run pkexec: {e}")))?;

    if output.status.success() {
        Ok(())
    } else {
        match output.status.code() {
            // pkexec: 126 = dismissed, 127 = not authorized
            Some(126) | Some(127) => Err(TsError::Other("Authorization was cancelled".into())),
            _ => Err(classify(&String::from_utf8_lossy(&output.stderr))),
        }
    }
}

/// Starts the `tailscaled` system service, asking for the admin password
/// through polkit when needed.
pub fn start_daemon() -> Result<(), TsError> {
    let output = Command::new("systemctl")
        .args(["start", "tailscaled"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| TsError::Other(format!("Failed to run systemctl: {e}")))?;

    if output.status.success() {
        Ok(())
    } else {
        Err(TsError::Other(
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .next()
                .unwrap_or("Could not start tailscaled")
                .to_string(),
        ))
    }
}

/// One-shot ping; returns a short description such as "12ms, direct".
pub fn ping(target: &str) -> Result<String, TsError> {
    let out = run(
        &["ping", "--c=1", "--timeout=4s", target],
        Duration::from_secs(8),
    )?;
    Ok(parse_ping(&out))
}

/// "pong from host (100.x) via DERP(syd) in 23ms" -> "23ms via relay (syd)"
fn parse_ping(out: &str) -> String {
    let Some(line) = out.lines().find(|l| l.starts_with("pong from")) else {
        return out.lines().next().unwrap_or("No reply").trim().to_string();
    };
    let time = line.rsplit(" in ").next().unwrap_or("").trim();
    let via = line
        .split(" via ")
        .nth(1)
        .and_then(|rest| rest.split(" in ").next())
        .unwrap_or("")
        .trim();
    if let Some(region) = via.strip_prefix("DERP(").and_then(|r| r.strip_suffix(')')) {
        format!("{time} via relay ({region})")
    } else if via.is_empty() {
        time.to_string()
    } else {
        format!("{time}, direct ({via})")
    }
}

// --- Accounts -------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub id: String,
    pub tailnet: String,
    pub account: String,
    pub current: bool,
}

/// Parses the table printed by `tailscale switch --list`.
fn parse_profiles(out: &str) -> Vec<Profile> {
    out.lines()
        .skip(1)
        .filter_map(|line| {
            let mut cols = line.split_whitespace();
            let id = cols.next()?;
            let tailnet = cols.next()?;
            let account = cols.next().unwrap_or(tailnet);
            Some(Profile {
                id: id.to_string(),
                tailnet: tailnet.to_string(),
                account: account.trim_end_matches('*').to_string(),
                current: account.ends_with('*'),
            })
        })
        .collect()
}

pub fn list_profiles() -> Result<Vec<Profile>, TsError> {
    Ok(parse_profiles(&run(&["switch", "--list"], QUICK)?))
}

pub fn switch_profile(id: &str) -> Result<(), TsError> {
    run(&["switch", id], Duration::from_secs(15)).map(|_| ())
}

// --- Taildrop -------------------------------------------------------------

/// Sends files to a peer. `target` is its IP or MagicDNS name.
pub fn send_files(files: &[String], target: &str) -> Result<(), TsError> {
    let mut args: Vec<&str> = vec!["file", "cp", "--update-interval=0"];
    args.extend(files.iter().map(String::as_str));
    let dest = format!("{target}:");
    args.push(&dest);
    run(&args, Duration::from_secs(600)).map(|_| ())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawWaitingFile {
    #[serde(default)]
    name: String,
}

/// Names of the files waiting in the Taildrop inbox.
///
/// Asks tailscaled's LocalAPI directly; the CLI can only move them out.
/// Any failure (old tailscaled, no permission) just means "none".
pub fn waiting_files() -> Vec<String> {
    localapi_get("/localapi/v0/files/")
        .and_then(|body| serde_json::from_str::<Option<Vec<RawWaitingFile>>>(&body).ok())
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .map(|f| f.name)
        .filter(|n| !n.is_empty())
        .collect()
}

/// Minimal HTTP/1.0 GET over tailscaled's unix socket.
fn localapi_get(path: &str) -> Option<String> {
    use std::os::unix::net::UnixStream;

    let mut stream = UnixStream::connect(LOCALAPI_SOCKET).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    stream.set_write_timeout(Some(Duration::from_secs(3))).ok()?;
    write!(
        stream,
        "GET {path} HTTP/1.0\r\nHost: local-tailscaled.sock\r\nConnection: close\r\n\r\n"
    )
    .ok()?;

    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;

    let (head, body) = response.split_once("\r\n\r\n")?;
    let status = head.lines().next()?.split_whitespace().nth(1)?;
    (status == "200").then(|| body.to_string())
}

/// Moves everything in the Taildrop inbox into `dir` (renaming on conflict).
pub fn receive_files(dir: &std::path::Path) -> Result<(), TsError> {
    std::fs::create_dir_all(dir)
        .map_err(|e| TsError::Other(format!("Could not create {}: {e}", dir.display())))?;
    run(
        &["file", "get", "--conflict=rename", &dir.to_string_lossy()],
        Duration::from_secs(120),
    )
    .map(|_| ())
}

// --- Service probing ------------------------------------------------------

fn check_port(ip: &str, port: u16) -> bool {
    let Ok(ip) = ip.parse::<std::net::IpAddr>() else {
        return false;
    };
    TcpStream::connect_timeout(&SocketAddr::new(ip, port), PROBE_TIMEOUT).is_ok()
}

fn detect_vnc_server(ip: &str) -> VncType {
    let Ok(ip) = ip.parse::<std::net::IpAddr>() else {
        return VncType::None;
    };
    let mut stream = match TcpStream::connect_timeout(&SocketAddr::new(ip, 5900), PROBE_TIMEOUT) {
        Ok(s) => s,
        Err(_) => return VncType::None,
    };
    let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(PROBE_TIMEOUT));

    // Read RFB version banner (12 bytes like "RFB 003.008\n")
    let mut banner = [0u8; 12];
    if stream.read_exact(&mut banner).is_err() {
        // The port is open but did not speak RFB in time: still a VNC port.
        return VncType::Other;
    }
    // Echo back the banner as our version reply
    if stream.write_all(&banner).is_err() {
        return VncType::Other;
    }
    // Read security types
    let mut buf = [0u8; 64];
    match stream.read(&mut buf) {
        Ok(n) if n > 1 => {
            let num_types = buf[0] as usize;
            let sec_types = &buf[1..1 + num_types.min(n - 1)];
            // Type 30 = RealVNC authentication
            if sec_types.contains(&30) {
                VncType::RealVnc
            } else {
                VncType::Other
            }
        }
        _ => VncType::Other,
    }
}

/// Checks which well-known services answer on `ip`. All ports are tried at
/// once, so this takes about one probe timeout.
pub fn probe_services(ip: &str) -> ServiceInfo {
    std::thread::scope(|s| {
        let ssh = s.spawn(|| check_port(ip, 22));
        let vnc = s.spawn(|| detect_vnc_server(ip));
        let rdp = s.spawn(|| check_port(ip, 3389));
        let nomachine = s.spawn(|| check_port(ip, 4000));
        let http = s.spawn(|| check_port(ip, 80));
        let https = s.spawn(|| check_port(ip, 443));

        let vnc_type = vnc.join().unwrap_or_default();
        ServiceInfo {
            ssh: ssh.join().unwrap_or(false),
            vnc: vnc_type != VncType::None,
            vnc_type,
            rdp: rdp.join().unwrap_or(false),
            nomachine: nomachine.join().unwrap_or(false),
            http: http.join().unwrap_or(false),
            https: https.join().unwrap_or(false),
        }
    })
}

/// Probes several peers at once. Takes `(peer id, ip)` pairs.
pub fn probe_many(targets: Vec<(String, String)>) -> Vec<(String, ServiceInfo)> {
    std::thread::scope(|s| {
        let handles: Vec<_> = targets
            .iter()
            .map(|(id, ip)| (id.clone(), s.spawn(move || probe_services(ip))))
            .collect();
        handles
            .into_iter()
            .map(|(id, h)| (id, h.join().unwrap_or_default()))
            .collect()
    })
}

// --- Small formatting helpers ---------------------------------------------

/// Parses an RFC 3339 timestamp ("2026-12-11T08:30:00.1Z", with or without
/// fraction and offset) into unix seconds. Go's zero time maps to `None`.
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let (date, rest) = s.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (year, month, day) = (d.next()??, d.next()??, d.next()??);
    if year <= 1 {
        return None;
    }

    // Split the time from its zone designator.
    let (time, offset_secs) = if let Some(t) = rest.strip_suffix('Z') {
        (t, 0)
    } else if let Some(pos) = rest.rfind(['+', '-']) {
        let (t, zone) = rest.split_at(pos);
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let (h, m) = zone[1..].split_once(':')?;
        (t, sign * (h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60))
    } else {
        (rest, 0)
    };

    let mut t = time.split(':');
    let hour = t.next()?.parse::<i64>().ok()?;
    let minute = t.next()?.parse::<i64>().ok()?;
    let second = t.next()?.split('.').next()?.parse::<i64>().ok()?;

    // Days from civil (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs)
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// "5 minutes", "3 hours", "12 days"
pub fn format_duration(secs: i64) -> String {
    let secs = secs.max(0);
    let (n, unit) = if secs < 90 {
        (1, "minute")
    } else if secs < 3600 {
        (secs / 60, "minute")
    } else if secs < 86_400 * 2 {
        (secs / 3600, "hour")
    } else {
        (secs / 86_400, "day")
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// "1.2 MB"
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_variants() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("2026-12-11T08:30:00.1Z"), Some(1_796_977_800));
        // 07:15:38 at +13:00 is 18:15:38 UTC the day before.
        assert_eq!(
            parse_rfc3339("2026-12-12T07:15:38.949174984+13:00"),
            Some(1_797_012_938)
        );
        assert_eq!(parse_rfc3339("2026-12-11T18:15:38-00:00"), Some(1_797_012_938));
        // Go's zero time means "never".
        assert_eq!(parse_rfc3339("0001-01-01T00:00:00Z"), None);
        assert_eq!(parse_rfc3339("garbage"), None);
    }

    #[test]
    fn ping_output() {
        assert_eq!(
            parse_ping("pong from macmini (100.1.2.3) via DERP(syd) in 23ms\n"),
            "23ms via relay (syd)"
        );
        assert_eq!(
            parse_ping("pong from macmini (100.1.2.3) via 192.168.1.24:41641 in 2ms\n"),
            "2ms, direct (192.168.1.24:41641)"
        );
        assert_eq!(parse_ping("ping \"x\" timed out\n"), "ping \"x\" timed out");
    }

    #[test]
    fn profiles_table() {
        let out = "ID    Tailnet                Account\n\
                   a9f2  user@example.com       user@example.com*\n\
                   b1c3  example.org            other@example.org\n";
        let profiles = parse_profiles(out);
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].id, "a9f2");
        assert_eq!(profiles[0].account, "user@example.com");
        assert!(profiles[0].current);
        assert_eq!(profiles[1].tailnet, "example.org");
        assert!(!profiles[1].current);
    }

    #[test]
    fn suggested_exit_node() {
        let out = "Suggested exit node: macmini.tail1234.ts.net.\nTo accept this suggestion, use `tailscale set --exit-node=macmini.tail1234.ts.net.`.\n";
        assert_eq!(parse_suggested_exit_node(out), "macmini.tail1234.ts.net");
        assert_eq!(parse_suggested_exit_node("No exit node suggestion is available.\n"), "");
    }

    #[test]
    fn status_json() {
        let json = r#"{
            "Version": "1.106.4-t88274021a-g0d21e28df",
            "BackendState": "Running",
            "AuthURL": "",
            "Self": {"ID": "self", "HostName": "laptop", "DNSName": "laptop.tail1234.ts.net.",
                     "TailscaleIPs": ["100.1.1.1", "fd7a::1"], "UserID": 1, "Online": true},
            "Health": ["something is off"],
            "CurrentTailnet": {"Name": "user@example.com"},
            "CertDomains": ["laptop.tail1234.ts.net"],
            "Peer": {
                "k1": {"ID": "p1", "HostName": "zeta", "DNSName": "zeta.tail1234.ts.net.",
                       "TailscaleIPs": ["fd7a::2", "100.1.1.2"], "UserID": 1, "Online": false,
                       "LastSeen": "2026-12-11T08:30:00Z", "TaildropTarget": 5},
                "k2": {"ID": "p2", "HostName": "alpha", "DNSName": "alpha.tail1234.ts.net.",
                       "TailscaleIPs": ["100.1.1.3"], "UserID": 2, "Online": true,
                       "ExitNode": true, "ExitNodeOption": true, "sshHostKeys": ["ssh-ed25519 AAAA"],
                       "CurAddr": "192.168.1.5:41641", "TaildropTarget": 1, "Tags": null},
                "k3": {"ID": "p3", "HostName": "se-sto-wg-001", "DNSName": "se-sto-wg-001.mullvad.ts.net.",
                       "TailscaleIPs": ["100.2.2.2"], "Online": true, "ExitNodeOption": true,
                       "Location": {"Country": "Sweden", "City": "Stockholm"}}
            },
            "User": {"1": {"LoginName": "user@example.com"}, "2": {"LoginName": "friend@example.com"}},
            "ClientVersion": {"RunningLatest": false, "LatestVersion": "1.108.0"}
        }"#;

        let status = parse_status(json).unwrap();
        assert!(status.connected());
        assert_eq!(status.version, "1.106.4");
        assert_eq!(status.self_https_url, "https://laptop.tail1234.ts.net");
        assert_eq!(status.update_available, "1.108.0");
        assert_eq!(status.health.len(), 1);

        // Online peers first, alphabetical.
        let names: Vec<_> = status.peers.iter().map(|p| p.display_name()).collect();
        assert_eq!(names, ["alpha", "se-sto-wg-001", "zeta"]);

        let alpha = status.peer("p2").unwrap();
        assert!(alpha.ssh_enabled && alpha.taildrop && alpha.exit_node);
        assert_eq!(alpha.owner, "friend@example.com");
        assert_eq!(alpha.connection_label(), "Direct (192.168.1.5:41641)");
        assert_eq!(status.exit_node().unwrap().id, "p2");

        let zeta = status.peer("p1").unwrap();
        assert_eq!(zeta.ipv4(), "100.1.1.2");
        assert_eq!(zeta.ipv6(), "fd7a::2");
        assert!(zeta.owner.is_empty() && !zeta.taildrop);
        assert!(zeta.last_seen > 0);

        // Mullvad nodes are exit nodes but not devices.
        assert_eq!(status.devices().count(), 2);
    }

    #[test]
    fn status_json_logged_out() {
        // A logged-out daemon reports almost nothing.
        let status = parse_status(r#"{"BackendState": "NeedsLogin", "Self": {}, "Peer": null}"#).unwrap();
        assert_eq!(status.backend, Backend::NeedsLogin);
        assert!(status.peers.is_empty());
    }

    #[test]
    fn prefs_json() {
        let prefs = parse_prefs(
            r#"{"CorpDNS": true, "RouteAll": false, "ShieldsUp": true, "RunSSH": true,
                "ExitNodeAllowLANAccess": true, "AdvertiseRoutes": ["0.0.0.0/0", "::/0"],
                "OperatorUser": "me",
                "Config": {"UserProfile": {"LoginName": "user@example.com"}}}"#,
        )
        .unwrap();
        assert!(prefs.accept_dns && !prefs.accept_routes && prefs.shields_up && prefs.run_ssh);
        assert!(prefs.exit_node_allow_lan && prefs.advertise_exit_node);
        assert_eq!(prefs.operator, "me");
        assert_eq!(prefs.login_name, "user@example.com");

        let prefs = parse_prefs(r#"{"AdvertiseRoutes": null}"#).unwrap();
        assert!(!prefs.advertise_exit_node);
    }

    #[test]
    fn error_classification() {
        assert_eq!(classify("Access denied: prefs write access denied"), TsError::AccessDenied);
        assert_eq!(
            classify("failed to connect to local tailscaled; it doesn't appear to be running"),
            TsError::DaemonDown
        );
        assert_eq!(classify("\nsomething else\nmore"), TsError::Other("something else".into()));
    }

    /// Read-only calls against the real tailscaled.
    /// Run with `cargo test -- --ignored --nocapture` on a logged-in machine.
    #[test]
    #[ignore]
    fn live_read_only() {
        let status = get_status().unwrap();
        println!("state: {:?}, {} peers", status.backend, status.peers.len());
        println!("prefs: {:?}", get_prefs().unwrap());
        println!("profiles: {:?}", list_profiles().unwrap());
        println!("suggested exit node: {:?}", suggest_exit_node());
        println!("waiting files: {:?}", waiting_files());
        let online = status.devices().find(|p| p.online).cloned();
        if let Some(peer) = online {
            println!("ping {}: {:?}", peer.display_name(), ping(peer.ipv4()));
        }
    }

    #[test]
    fn formatting() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(5_857_368), "5.6 MB");
        assert_eq!(format_duration(30), "1 minute");
        assert_eq!(format_duration(600), "10 minutes");
        assert_eq!(format_duration(3 * 86_400), "3 days");
    }
}
