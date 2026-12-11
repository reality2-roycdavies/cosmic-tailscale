//! The panel applet: state, messages and update logic. The popup's pages are
//! drawn in `applet_view`.

use cosmic::app::{Core, Task};
use cosmic::iced::window;
use cosmic::iced::window::Id;
use cosmic::iced::{Limits, Rectangle};
use cosmic::surface::action::{app_popup, destroy_popup};
use cosmic::widget;
use cosmic::Element;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::config::{AppConfig, AppOption, Credentials};
use crate::launch;
use crate::tailscale::{
    self, Backend, Pref, Profile, ServiceInfo, TailscalePrefs, TailscaleStatus, TsError, VncType,
};

const APP_ID: &str = "io.github.reality2_roycdavies.cosmic-tailscale";
pub(crate) const ADMIN_CONSOLE: &str = "https://login.tailscale.com/admin/machines";

const POPUP_WIDTH: f32 = 380.0;
const POPUP_MAX_HEIGHT: f32 = 720.0;

/// How often the status is refreshed while the popup is open / closed.
const REFRESH_OPEN: Duration = Duration::from_secs(2);
const REFRESH_CLOSED: Duration = Duration::from_secs(8);
/// How long service probe results stay fresh.
const PROBE_INTERVAL: Duration = Duration::from_secs(60);
/// How long a feedback message stays visible.
const TOAST_TIME: Duration = Duration::from_secs(5);

/// Which service a credential dialog is for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CredService {
    Ssh,
    Rdp,
    Vnc,
    NoMachine,
}

impl CredService {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Ssh => "SSH",
            Self::Rdp => "RDP",
            Self::Vnc => "VNC",
            Self::NoMachine => "NoMachine",
        }
    }
    fn key(&self) -> &'static str {
        match self {
            Self::Ssh => "ssh",
            Self::Rdp => "rdp",
            Self::Vnc => "vnc",
            Self::NoMachine => "nomachine",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CredDialog {
    pub(crate) service: CredService,
    pub(crate) dns_name: String,
    pub(crate) ip: String,
    pub(crate) username: String,
    pub(crate) remember: bool,
    pub(crate) vnc_type: VncType,
}

/// The page shown in the popup.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) enum Page {
    #[default]
    Main,
    ExitNodes,
    /// Details of the peer with this node ID.
    Device(String),
    Preferences,
    Accounts,
}

/// Everything one refresh collects.
#[derive(Debug, Clone)]
pub struct Refresh {
    status: Result<TailscaleStatus, TsError>,
    prefs: Option<TailscalePrefs>,
    profiles: Option<Vec<Profile>>,
    waiting_files: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Tick,
    Refreshed(Box<Refresh>),
    Probed(Vec<(String, ServiceInfo)>),
    // Connection
    SetConnected(bool),
    Login,
    LoginStarted(Result<String, TsError>),
    GrantOperator,
    StartDaemon,
    /// A background action finished; `Ok` carries a message to show.
    ActionDone(Result<String, TsError>),
    // Navigation and list controls
    Navigate(Page),
    Search(String),
    ToggleOffline,
    ToggleHealth,
    // Tailscale settings
    SetExitNode(Option<String>),
    SuggestedExitNode(String),
    SetPref(Pref, bool),
    SetOption(AppOption, bool),
    SwitchProfile(String),
    // Per-device actions
    Ping(String),
    PingDone(String, String),
    SendFiles(String),
    FilesChosen(String, Vec<String>),
    ReceiveFiles,
    CopyToClipboard(String),
    OpenUrl(String),
    // Service launches (direct, no dialog)
    LaunchHttp(String),
    // Credential dialog
    ShowCredDialog {
        service: CredService,
        dns_name: String,
        ip: String,
        vnc_type: VncType,
    },
    CredUsername(String),
    CredRemember(bool),
    CredConnect,
    CredCancel,
    // Settings
    OpenSettings,
    // Popup
    PopupClosed(Id),
    Surface(cosmic::surface::Action<Message>),
}

pub struct TailscaleApplet {
    core: Core,
    pub(crate) popup: Option<Id>,
    // Tailscale state
    pub(crate) status: TailscaleStatus,
    pub(crate) prefs: TailscalePrefs,
    pub(crate) profiles: Vec<Profile>,
    /// Why the last status refresh failed, if it did.
    pub(crate) error: Option<TsError>,
    /// At least one refresh has completed.
    pub(crate) loaded: bool,
    refreshing: bool,
    /// A write was refused: the user is not the Tailscale operator.
    pub(crate) access_denied: bool,
    /// Label of the action in progress ("Connecting…").
    pub(crate) busy: Option<String>,
    /// Short-lived feedback line.
    pub(crate) toast: Option<(String, Instant)>,
    // Popup UI state
    pub(crate) page: Page,
    pub(crate) search: String,
    pub(crate) show_offline: bool,
    pub(crate) show_health: bool,
    pub(crate) copied_text: Option<String>,
    pub(crate) suggested_exit_node: String,
    /// Latest ping result: (peer id, text).
    pub(crate) ping: Option<(String, String)>,
    pub(crate) cred_dialog: Option<CredDialog>,
    // Service detection
    pub(crate) services: HashMap<String, ServiceInfo>,
    probed_at: Option<Instant>,
    probing: bool,
    // Taildrop
    pub(crate) waiting_files: Vec<String>,
    receiving: bool,
    notified_files: Vec<String>,
    // Device notifications: IDs that were online at the last refresh.
    known_online: Option<HashSet<String>>,
    pub(crate) config: AppConfig,
}

/// Runs blocking work on its own thread and awaits the result, so that it
/// works whatever executor drives the applet.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.await.ok()
}

/// A task that runs `work` off the UI thread and turns its result into a message.
fn background<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) -> Message + Send + 'static,
) -> Task<Message> {
    cosmic::task::future(async move {
        match blocking(work).await {
            Some(result) => cosmic::Action::App(done(result)),
            None => cosmic::Action::App(Message::ActionDone(Err(TsError::Other(
                "Background task failed".into(),
            )))),
        }
    })
}

/// A task for an action whose only result is success (with a message) or an error.
fn action(
    work: impl FnOnce() -> Result<(), TsError> + Send + 'static,
    success: impl Into<String>,
) -> Task<Message> {
    let success = success.into();
    background(work, move |result| Message::ActionDone(result.map(|()| success)))
}

fn refresh() -> Refresh {
    let status = tailscale::get_status();
    let (prefs, profiles, waiting_files) = match &status {
        Ok(status) => (
            tailscale::get_prefs().ok(),
            tailscale::list_profiles().ok(),
            if status.connected() {
                tailscale::waiting_files()
            } else {
                Vec::new()
            },
        ),
        Err(_) => (None, None, Vec::new()),
    };
    Refresh {
        status,
        prefs,
        profiles,
        waiting_files,
    }
}

pub(crate) fn current_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_default()
}

impl TailscaleApplet {
    fn start_refresh(&mut self) -> Task<Message> {
        if self.refreshing {
            return Task::none();
        }
        self.refreshing = true;
        background(refresh, |r| Message::Refreshed(Box::new(r)))
    }

    fn set_toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }

    /// The user can read the state but not change it.
    pub(crate) fn read_only(&self) -> bool {
        if self.access_denied {
            return true;
        }
        let user = current_user();
        self.loaded
            && self.error.is_none()
            && !user.is_empty()
            && user != "root"
            && self.prefs.operator != user
    }

    fn apply_refresh(&mut self, refresh: Refresh) -> Task<Message> {
        self.refreshing = false;
        self.loaded = true;
        // Pick up changes made in the settings window.
        self.config = AppConfig::load();

        match refresh.status {
            Ok(status) => {
                self.error = None;
                self.notify_new_devices(&status);
                self.status = status;
                if let Some(prefs) = refresh.prefs {
                    if prefs.operator == current_user() {
                        self.access_denied = false;
                    }
                    self.prefs = prefs;
                }
                if let Some(profiles) = refresh.profiles {
                    self.profiles = profiles;
                }
            }
            Err(e) => {
                self.error = Some(e);
                self.status = TailscaleStatus::default();
                self.known_online = None;
            }
        }

        // A device page for a peer that no longer exists has nothing to show.
        if let Page::Device(id) = &self.page {
            if self.status.peer(id).is_none() {
                self.page = Page::Main;
            }
        }

        self.waiting_files = refresh.waiting_files;
        Task::batch([self.handle_waiting_files(), self.maybe_probe()])
    }

    fn notify_new_devices(&mut self, status: &TailscaleStatus) {
        let online: HashSet<String> = status
            .devices()
            .filter(|p| p.online)
            .map(|p| p.id.clone())
            .collect();

        if self.config.notify_devices && status.connected() {
            if let Some(known) = &self.known_online {
                let mut names: Vec<&str> = status
                    .devices()
                    .filter(|p| p.online && !known.contains(&p.id))
                    .map(|p| p.display_name())
                    .collect();
                names.sort_unstable();
                match names.as_slice() {
                    [] => {}
                    [name] => launch::notify("Device online", &format!("{name} is now online")),
                    _ => launch::notify("Devices online", &names.join(", ")),
                }
            }
        }

        // Only remember a baseline while connected, so that reconnecting does
        // not announce every device.
        self.known_online = status.connected().then_some(online);
    }

    fn handle_waiting_files(&mut self) -> Task<Message> {
        if self.waiting_files.is_empty() {
            self.notified_files.clear();
            return Task::none();
        }
        if self.config.auto_receive && !self.read_only() {
            return self.receive_files();
        }
        if self.waiting_files != self.notified_files {
            self.notified_files = self.waiting_files.clone();
            let n = self.waiting_files.len();
            launch::notify(
                "Taildrop",
                &format!(
                    "{n} file{} waiting: {}",
                    if n == 1 { "" } else { "s" },
                    self.waiting_files.join(", ")
                ),
            );
        }
        Task::none()
    }

    fn receive_files(&mut self) -> Task<Message> {
        if self.receiving {
            return Task::none();
        }
        self.receiving = true;
        let dir = self.config.taildrop_dir();
        let files = self.waiting_files.clone();
        background(
            move || tailscale::receive_files(&dir).map(|()| (dir, files)),
            |result| {
                Message::ActionDone(result.map(|(dir, files)| {
                    let n = files.len();
                    let text = format!(
                        "Saved {n} file{} to {}",
                        if n == 1 { "" } else { "s" },
                        dir.display()
                    );
                    launch::notify("Taildrop", &format!("{text}: {}", files.join(", ")));
                    text
                }))
            },
        )
    }

    /// Looks for services on online devices while the popup is open.
    fn maybe_probe(&mut self) -> Task<Message> {
        let fresh = self.probed_at.is_some_and(|t| t.elapsed() < PROBE_INTERVAL);
        if self.popup.is_none()
            || self.probing
            || fresh
            || !self.config.probe_services
            || !self.status.connected()
        {
            return Task::none();
        }

        let targets: Vec<(String, String)> = self
            .status
            .devices()
            .filter(|p| p.online && !p.ipv4().is_empty())
            .map(|p| (p.id.clone(), p.ipv4().to_string()))
            .collect();
        if targets.is_empty() {
            return Task::none();
        }

        self.probing = true;
        background(move || tailscale::probe_many(targets), Message::Probed)
    }

    fn launch_with_credentials(&mut self, dialog: CredDialog) {
        if dialog.remember {
            // Reload first so that options changed in the settings window are kept.
            self.config = AppConfig::load();
            self.config.save_creds(
                dialog.service.key(),
                &dialog.dns_name,
                Credentials {
                    username: dialog.username.clone(),
                },
            );
        }

        let CredDialog {
            service,
            dns_name,
            ip,
            username,
            vnc_type,
            ..
        } = dialog;

        // Launchers may write profile files; keep that off the UI thread.
        std::thread::spawn(move || match service {
            CredService::Ssh => launch::ssh(&username, &dns_name),
            CredService::Rdp => launch::rdp(&username, &dns_name),
            CredService::Vnc => launch::vnc(&username, &dns_name, &vnc_type),
            CredService::NoMachine => launch::nomachine(&username, &dns_name, &ip),
        });
    }
}

impl cosmic::Application for TailscaleApplet {
    type Executor = cosmic::SingleThreadExecutor;
    type Flags = ();
    type Message = Message;

    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, _flags: Self::Flags) -> (Self, Task<Self::Message>) {
        let mut applet = Self {
            core,
            popup: None,
            status: TailscaleStatus::default(),
            prefs: TailscalePrefs::default(),
            profiles: Vec::new(),
            error: None,
            loaded: false,
            refreshing: false,
            access_denied: false,
            busy: None,
            toast: None,
            page: Page::Main,
            search: String::new(),
            show_offline: false,
            show_health: false,
            copied_text: None,
            suggested_exit_node: String::new(),
            ping: None,
            cred_dialog: None,
            services: HashMap::new(),
            probed_at: None,
            probing: false,
            waiting_files: Vec::new(),
            receiving: false,
            notified_files: Vec::new(),
            known_online: None,
            config: AppConfig::load(),
        };

        // The first status arrives asynchronously; the panel icon must not
        // wait for tailscaled.
        let task = applet.start_refresh();
        (applet, task)
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    fn update(&mut self, message: Self::Message) -> Task<Self::Message> {
        match message {
            Message::Tick => {
                if self.toast.as_ref().is_some_and(|(_, at)| at.elapsed() > TOAST_TIME) {
                    self.toast = None;
                    self.copied_text = None;
                }
                return self.start_refresh();
            }

            Message::Refreshed(refresh) => return self.apply_refresh(*refresh),

            Message::Probed(results) => {
                self.probing = false;
                self.probed_at = Some(Instant::now());
                self.services = results.into_iter().collect();
            }

            Message::SetConnected(connect) => {
                if self.busy.is_some() {
                    return Task::none();
                }
                if connect {
                    self.busy = Some("Connecting…".into());
                    return action(tailscale::connect, "");
                }
                self.busy = Some("Disconnecting…".into());
                return action(tailscale::disconnect, "");
            }

            Message::Login => {
                // A login already in progress only needs its page reopened.
                if !self.status.auth_url.is_empty() {
                    launch::open_url(&self.status.auth_url);
                    return Task::none();
                }
                self.busy = Some("Starting login…".into());
                return background(tailscale::login, Message::LoginStarted);
            }

            Message::LoginStarted(result) => {
                self.busy = None;
                match result {
                    Ok(url) if url.is_empty() => self.set_toast("Already logged in"),
                    Ok(url) => {
                        launch::open_url(&url);
                        self.set_toast("Finish logging in in your browser");
                    }
                    Err(TsError::AccessDenied) => {
                        self.access_denied = true;
                        self.set_toast(TsError::AccessDenied.to_string());
                    }
                    Err(e) => self.set_toast(e.to_string()),
                }
                return self.start_refresh();
            }

            Message::GrantOperator => {
                self.busy = Some("Waiting for authorization…".into());
                return action(tailscale::grant_operator, "You can now manage Tailscale");
            }

            Message::StartDaemon => {
                self.busy = Some("Starting Tailscale…".into());
                return action(tailscale::start_daemon, "");
            }

            Message::ActionDone(result) => {
                self.busy = None;
                self.receiving = false;
                match result {
                    Ok(text) if text.is_empty() => {}
                    Ok(text) => self.set_toast(text),
                    Err(TsError::AccessDenied) => {
                        self.access_denied = true;
                        self.set_toast(TsError::AccessDenied.to_string());
                    }
                    Err(e) => self.set_toast(e.to_string()),
                }
                // Show the real state straight away (also undoes an optimistic
                // toggle when the action failed).
                self.refreshing = false;
                return self.start_refresh();
            }

            Message::Navigate(page) => {
                self.search.clear();
                let task = match &page {
                    Page::ExitNodes => background(tailscale::suggest_exit_node, |r| {
                        Message::SuggestedExitNode(r.unwrap_or_default())
                    }),
                    _ => Task::none(),
                };
                self.page = page;
                return task;
            }

            Message::Search(text) => self.search = text,
            Message::ToggleOffline => self.show_offline = !self.show_offline,
            Message::ToggleHealth => self.show_health = !self.show_health,

            Message::SetExitNode(node) => {
                self.busy = Some("Changing exit node…".into());
                let text = if node.is_some() {
                    "Exit node enabled"
                } else {
                    "Exit node disabled"
                };
                return action(move || tailscale::set_exit_node(node.as_deref()), text);
            }

            Message::SuggestedExitNode(name) => self.suggested_exit_node = name,

            Message::SetPref(pref, value) => {
                // Show the new value immediately; the refresh that follows the
                // action corrects it if the change was refused.
                pref.set_local(&mut self.prefs, value);
                return action(move || tailscale::set_pref(pref, value), "");
            }

            Message::SetOption(option, value) => {
                self.config = AppConfig::load();
                option.set(&mut self.config, value);
                self.config.save();
                if option == AppOption::ProbeServices && !value {
                    self.services.clear();
                    self.probed_at = None;
                }
                return Task::batch([self.handle_waiting_files(), self.maybe_probe()]);
            }

            Message::SwitchProfile(id) => {
                self.busy = Some("Switching account…".into());
                self.page = Page::Main;
                return action(move || tailscale::switch_profile(&id), "Account switched");
            }

            Message::Ping(id) => {
                let Some(peer) = self.status.peer(&id) else {
                    return Task::none();
                };
                let target = peer.ipv4().to_string();
                self.ping = Some((id.clone(), "Pinging…".into()));
                return background(
                    move || tailscale::ping(&target),
                    move |result| {
                        Message::PingDone(
                            id,
                            result.unwrap_or_else(|e| match e {
                                TsError::Timeout => "No reply".to_string(),
                                e => e.to_string(),
                            }),
                        )
                    },
                );
            }

            Message::PingDone(id, text) => self.ping = Some((id, text)),

            Message::SendFiles(id) => {
                return cosmic::task::future(async move {
                    let dialog = cosmic::dialog::file_chooser::open::Dialog::new()
                        .title("Send files with Taildrop");
                    let files = match dialog.open_files().await {
                        Ok(response) => response
                            .urls()
                            .iter()
                            .filter_map(|url| url.to_file_path().ok())
                            .map(|path| path.to_string_lossy().into_owned())
                            .collect(),
                        // Cancelled, or no portal available.
                        Err(_) => Vec::new(),
                    };
                    cosmic::Action::App(Message::FilesChosen(id, files))
                });
            }

            Message::FilesChosen(id, files) => {
                let Some(peer) = self.status.peer(&id) else {
                    return Task::none();
                };
                if files.is_empty() {
                    return Task::none();
                }
                let name = peer.display_name().to_string();
                let target = peer.ipv4().to_string();
                let n = files.len();
                self.set_toast(format!("Sending to {name}…"));
                return action(
                    move || tailscale::send_files(&files, &target),
                    format!("Sent {n} file{} to {name}", if n == 1 { "" } else { "s" }),
                );
            }

            Message::ReceiveFiles => return self.receive_files(),

            Message::CopyToClipboard(text) => {
                self.copied_text = Some(text.clone());
                self.set_toast("Copied to clipboard");
                // wl-copy works from an applet popup; fall back to the
                // toolkit's clipboard when it is not installed.
                if !launch::copy_to_clipboard(&text) {
                    return cosmic::iced::clipboard::write(text);
                }
            }

            Message::OpenUrl(url) => launch::open_url(&url),

            Message::LaunchHttp(host) => launch::open_url(&format!("http://{host}")),

            Message::ShowCredDialog {
                service,
                dns_name,
                ip,
                vnc_type,
            } => {
                let saved = self.config.get_creds(service.key(), &dns_name);
                self.cred_dialog = Some(CredDialog {
                    username: saved.map(|c| c.username.clone()).unwrap_or_default(),
                    remember: true,
                    service,
                    dns_name,
                    ip,
                    vnc_type,
                });
            }

            Message::CredUsername(val) => {
                if let Some(ref mut d) = self.cred_dialog {
                    d.username = val;
                }
            }

            Message::CredRemember(val) => {
                if let Some(ref mut d) = self.cred_dialog {
                    d.remember = val;
                }
            }

            Message::CredConnect => {
                if let Some(dialog) = self.cred_dialog.take() {
                    self.launch_with_credentials(dialog);
                }
            }

            Message::CredCancel => self.cred_dialog = None,

            Message::OpenSettings => {
                std::thread::spawn(|| {
                    let unified = std::process::Command::new("cosmic-applet-settings")
                        .arg(APP_ID)
                        .spawn();
                    if unified.is_err() {
                        let exe =
                            std::env::current_exe().unwrap_or_else(|_| "cosmic-tailscale".into());
                        if let Err(e) = std::process::Command::new(exe)
                            .arg("--settings-standalone")
                            .spawn()
                        {
                            eprintln!("Failed to launch settings: {e}");
                        }
                    }
                });
            }

            Message::PopupClosed(id) => {
                if self.popup == Some(id) {
                    self.popup = None;
                    self.page = Page::Main;
                    self.cred_dialog = None;
                    self.search.clear();
                }
            }

            Message::Surface(action) => {
                return cosmic::task::message(cosmic::Action::Surface(action));
            }
        }

        Task::none()
    }

    fn subscription(&self) -> cosmic::iced::Subscription<Self::Message> {
        let interval = if self.popup.is_some() {
            REFRESH_OPEN
        } else {
            REFRESH_CLOSED
        };
        cosmic::iced::time::every(interval).map(|_| Message::Tick)
    }

    fn view(&self) -> Element<'_, Message> {
        let connected = self.status.connected();
        let exit_node = self.status.exit_node().map(|p| p.display_name().to_string());

        let icon_name = match (connected, &exit_node) {
            (true, Some(_)) => "io.github.reality2_roycdavies.cosmic-tailscale-exit-symbolic",
            (true, None) => "io.github.reality2_roycdavies.cosmic-tailscale-connected-symbolic",
            (false, _) => "io.github.reality2_roycdavies.cosmic-tailscale-disconnected-symbolic",
        };

        let icon: Element<Message> = widget::icon::from_name(icon_name).symbolic(true).into();

        let have_popup = self.popup;
        let btn = self
            .core
            .applet
            .button_from_element(icon, true)
            .on_press_with_rectangle(move |offset, bounds| {
                if let Some(id) = have_popup {
                    Message::Surface(destroy_popup(id))
                } else {
                    Message::Surface(app_popup::<TailscaleApplet>(
                        // live_settings: no live overrides needed
                        |_| Default::default(),
                        move |state: &mut TailscaleApplet| {
                            let new_id = Id::unique();
                            state.popup = Some(new_id);
                            state.page = Page::Main;

                            let parent = state.core.main_window_id().unwrap_or(Id::RESERVED);
                            let mut popup_settings = state.core.applet.get_popup_settings(
                                parent,
                                new_id,
                                Some((POPUP_WIDTH as u32, 500)),
                                None,
                                None,
                            );
                            popup_settings.positioner.anchor_rect = Rectangle {
                                x: (bounds.x - offset.x) as i32,
                                y: (bounds.y - offset.y) as i32,
                                width: bounds.width as i32,
                                height: bounds.height as i32,
                            };
                            popup_settings
                        },
                        Some(Box::new(|state: &TailscaleApplet| {
                            Element::from(
                                state
                                    .core
                                    .applet
                                    .popup_container(state.popup_content())
                                    .limits(
                                        Limits::NONE
                                            .min_width(POPUP_WIDTH)
                                            .max_width(POPUP_WIDTH)
                                            .min_height(1.0)
                                            .max_height(POPUP_MAX_HEIGHT),
                                    ),
                            )
                            .map(cosmic::Action::App)
                        })),
                    ))
                }
            });

        let tooltip = if let Some(error) = &self.error {
            format!("Tailscale: {error}")
        } else if !self.loaded {
            "Tailscale".to_string()
        } else {
            match (&self.status.backend, exit_node) {
                (Backend::Running, Some(node)) => format!("Tailscale: connected via {node}"),
                (backend, _) => format!("Tailscale: {}", backend.label().to_lowercase()),
            }
        };

        Element::from(self.core.applet.applet_tooltip::<Message>(
            btn,
            tooltip,
            self.popup.is_some(),
            Message::Surface,
            None,
        ))
    }

    fn view_window(&self, _id: Id) -> Element<'_, Message> {
        "".into()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }
}

pub fn run_applet() -> cosmic::iced::Result {
    cosmic::applet::run::<TailscaleApplet>(())
}
