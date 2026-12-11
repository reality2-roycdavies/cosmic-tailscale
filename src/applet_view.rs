//! The popup's pages.

use cosmic::iced::{Alignment, Color, Length};
use cosmic::widget::{self, container, text, Column, Row, Space};
use cosmic::Element;

use crate::applet::{CredDialog, CredService, Message, Page, TailscaleApplet, ADMIN_CONSOLE};
use crate::config::AppOption;
use crate::tailscale::{self, Backend, PeerInfo, Pref, TsError, VncType};

const ICON_PREFIX: &str = "io.github.reality2_roycdavies.cosmic-tailscale";
/// Show the device search box once the list is longer than this.
const SEARCH_THRESHOLD: usize = 8;

fn hspace<'a>() -> Element<'a, Message> {
    Space::new().width(Length::Fill).into()
}

fn divider<'a>() -> Element<'a, Message> {
    container(Space::new().width(Length::Fill).height(Length::Fixed(1.0)))
        .class(cosmic::style::iced::Container::custom(|theme: &cosmic::Theme| {
            let cosmic = theme.cosmic();
            cosmic::iced::widget::container::Style {
                background: Some(cosmic::iced::Background::Color(Color::from(
                    cosmic.palette.neutral_5,
                ))),
                ..Default::default()
            }
        }))
        .into()
}

fn icon<'a>(name: &str, symbolic: bool) -> Element<'a, Message> {
    widget::icon::from_name(name)
        .symbolic(symbolic)
        .size(16)
        .into()
}

/// A small icon-only button.
fn icon_btn<'a>(name: &str, symbolic: bool, msg: Message) -> Element<'a, Message> {
    widget::button::custom(icon(name, symbolic))
        .on_press(msg)
        .padding([4, 4])
        .class(cosmic::theme::Button::MenuItem)
        .into()
}

/// A full-width menu row: label on the left, value and a chevron on the right.
fn nav_row<'a>(label: &str, value: String, msg: Message) -> Element<'a, Message> {
    widget::button::custom(
        Row::new()
            .push(text::body(label.to_string()))
            .push(hspace())
            .push(text::caption(value))
            .push(icon("go-next-symbolic", true))
            .spacing(8)
            .align_y(Alignment::Center),
    )
    .on_press(msg)
    .padding([6, 8])
    .width(Length::Fill)
    .class(cosmic::theme::Button::MenuItem)
    .into()
}

/// A label with a toggle on the right; `on_toggle` of `None` disables it.
fn toggle_row<'a>(
    label: &str,
    value: bool,
    on_toggle: Option<impl Fn(bool) -> Message + 'a>,
) -> Element<'a, Message> {
    Row::new()
        .push(text::body(label.to_string()).width(Length::Fill))
        .push(widget::toggler(value).on_toggle_maybe(on_toggle))
        .spacing(8)
        .padding([2, 8])
        .align_y(Alignment::Center)
        .into()
}

/// A page title with a back button.
fn back_header<'a>(title: String) -> Element<'a, Message> {
    Row::new()
        .push(icon_btn(
            "go-previous-symbolic",
            true,
            Message::Navigate(Page::Main),
        ))
        .push(text::heading(title))
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
}

fn section_title<'a>(title: String) -> Element<'a, Message> {
    container(text::caption(title)).padding([4, 8, 0, 8]).into()
}

/// A row in a pick-one list, with a check mark when selected.
fn choice_row<'a>(
    title: String,
    subtitle: String,
    selected: bool,
    msg: Option<Message>,
) -> Element<'a, Message> {
    let mut labels = Column::new().push(text::body(title)).width(Length::Fill);
    if !subtitle.is_empty() {
        labels = labels.push(text::caption(subtitle));
    }
    let mut row = Row::new().push(labels).spacing(8).align_y(Alignment::Center);
    if selected {
        row = row.push(icon("object-select-symbolic", true));
    }
    widget::button::custom(row)
        .on_press_maybe(msg)
        .padding([6, 8])
        .width(Length::Fill)
        .class(cosmic::theme::Button::MenuItem)
        .into()
}

fn matches(peer: &PeerInfo, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let query = query.to_lowercase();
    peer.display_name().to_lowercase().contains(&query)
        || peer.hostname.to_lowercase().contains(&query)
        || peer.os.to_lowercase().contains(&query)
        || peer.owner.to_lowercase().contains(&query)
        || peer.tailscale_ips.iter().any(|ip| ip.contains(&query))
        || peer.tags.iter().any(|t| t.to_lowercase().contains(&query))
        || peer.location.as_ref().is_some_and(|l| {
            l.country.to_lowercase().contains(&query) || l.city.to_lowercase().contains(&query)
        })
}

impl TailscaleApplet {
    pub(crate) fn popup_content(&self) -> Element<'_, Message> {
        // The credential dialog replaces whatever page is open.
        if let Some(dialog) = &self.cred_dialog {
            return self.cred_dialog_view(dialog);
        }

        let page = match &self.page {
            Page::Main => self.main_page(),
            Page::ExitNodes => self.exit_node_page(),
            Page::Device(id) => match self.status.peer(id) {
                Some(peer) => self.device_page(peer),
                None => self.main_page(),
            },
            Page::Preferences => self.preferences_page(),
            Page::Accounts => self.accounts_page(),
        };

        let mut content = Column::new().push(self.header()).spacing(8).padding(12);
        if let Some((toast, _)) = &self.toast {
            content = content.push(text::caption(toast.clone()));
        }
        content
            .push(divider())
            .push(widget::scrollable(page).width(Length::Fill))
            .into()
    }

    /// Title, state and the connect toggle; shown above every page.
    fn header(&self) -> Element<'_, Message> {
        let state = if let Some(busy) = &self.busy {
            busy.clone()
        } else if let Some(error) = &self.error {
            match error {
                TsError::NotInstalled => "Not installed".to_string(),
                TsError::DaemonDown => "Service not running".to_string(),
                _ => "Unavailable".to_string(),
            }
        } else if !self.loaded {
            "Loading…".to_string()
        } else {
            self.status.backend.label().to_string()
        };

        // The toggle only makes sense when connecting is one step away.
        let can_toggle = self.busy.is_none()
            && self.error.is_none()
            && !self.read_only()
            && matches!(self.status.backend, Backend::Running | Backend::Stopped);

        Row::new()
            .push(
                Column::new()
                    .push(text::heading("Tailscale"))
                    .push(text::caption(state))
                    .width(Length::Fill),
            )
            .push(
                widget::toggler(self.status.connected())
                    .on_toggle_maybe(can_toggle.then_some(Message::SetConnected)),
            )
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
    }

    /// Problems that need the user's attention, most blocking first.
    fn notices(&self) -> Vec<Element<'_, Message>> {
        let mut notices: Vec<Element<Message>> = Vec::new();
        let idle = self.busy.is_none();

        let notice = |message: String, button: Option<(&'static str, Message)>| -> Element<Message> {
            let mut col = Column::new().push(text::body(message)).spacing(6);
            if let Some((label, msg)) = button {
                col = col.push(widget::button::suggested(label).on_press_maybe(idle.then_some(msg)));
            }
            container(col).padding([4, 8]).width(Length::Fill).into()
        };

        match &self.error {
            Some(TsError::NotInstalled) => {
                notices.push(notice(
                    "Tailscale is not installed on this computer.".into(),
                    Some((
                        "Installation instructions",
                        Message::OpenUrl("https://tailscale.com/download/linux".into()),
                    )),
                ));
                return notices;
            }
            Some(TsError::DaemonDown) => {
                notices.push(notice(
                    "The Tailscale service (tailscaled) is not running.".into(),
                    Some(("Start service", Message::StartDaemon)),
                ));
                return notices;
            }
            Some(error) => {
                notices.push(notice(error.to_string(), None));
                return notices;
            }
            None => {}
        }

        if self.read_only() {
            notices.push(notice(
                "Read-only: your user is not allowed to manage Tailscale. Granting access runs \
                 “tailscale set --operator” once, with your administrator password."
                    .into(),
                Some(("Grant access", Message::GrantOperator)),
            ));
        }

        match self.status.backend {
            Backend::NeedsLogin => notices.push(notice(
                "This device is not logged in to a tailnet.".into(),
                Some(("Log in…", Message::Login)),
            )),
            Backend::NeedsApproval => notices.push(notice(
                "Logged in. An administrator of the tailnet has to approve this device.".into(),
                Some(("Open admin console", Message::OpenUrl(ADMIN_CONSOLE.into()))),
            )),
            _ => {}
        }

        if !self.waiting_files.is_empty() {
            let n = self.waiting_files.len();
            notices.push(notice(
                format!(
                    "Taildrop: {n} file{} waiting ({})",
                    if n == 1 { "" } else { "s" },
                    self.waiting_files.join(", ")
                ),
                Some(("Save to Downloads", Message::ReceiveFiles)),
            ));
        }

        if !self.status.health.is_empty() {
            let n = self.status.health.len();
            let mut col = Column::new().push(
                widget::button::custom(
                    Row::new()
                        .push(icon("dialog-warning-symbolic", true))
                        .push(text::body(format!(
                            "{n} warning{}",
                            if n == 1 { "" } else { "s" }
                        )))
                        .push(hspace())
                        .push(icon(
                            if self.show_health {
                                "go-up-symbolic"
                            } else {
                                "go-down-symbolic"
                            },
                            true,
                        ))
                        .spacing(8)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::ToggleHealth)
                .padding([6, 8])
                .width(Length::Fill)
                .class(cosmic::theme::Button::MenuItem),
            );
            if self.show_health {
                for warning in &self.status.health {
                    col = col.push(container(text::caption(warning.clone())).padding([2, 8]));
                }
            }
            notices.push(col.into());
        }

        if !self.status.update_available.is_empty() {
            notices.push(
                container(text::caption(format!(
                    "Tailscale {} is available (installed: {})",
                    self.status.update_available, self.status.version
                )))
                .padding([2, 8])
                .into(),
            );
        }

        notices
    }

    fn main_page(&self) -> Element<'_, Message> {
        let mut col = Column::new().spacing(4);

        for notice in self.notices() {
            col = col.push(notice);
        }

        if self.error.is_none() && self.loaded {
            if self.status.connected() {
                col = col.push(self.this_device());
            }

            if matches!(self.status.backend, Backend::Running | Backend::Stopped) {
                let exit_node = match self.status.exit_node() {
                    Some(peer) => peer.display_name().to_string(),
                    None => "None".to_string(),
                };
                if self.status.connected() {
                    col = col.push(nav_row(
                        "Exit node",
                        exit_node,
                        Message::Navigate(Page::ExitNodes),
                    ));
                }
                col = col
                    .push(nav_row(
                        "Account",
                        self.prefs.login_name.clone(),
                        Message::Navigate(Page::Accounts),
                    ))
                    .push(nav_row(
                        "Preferences",
                        String::new(),
                        Message::Navigate(Page::Preferences),
                    ));
            }

            if self.status.connected() {
                col = col.push(divider()).push(self.device_list());
            }
        }

        col.push(divider())
            .push(
                Row::new()
                    .push(
                        widget::button::standard("Admin Console")
                            .on_press(Message::OpenUrl(ADMIN_CONSOLE.into())),
                    )
                    .push(hspace())
                    .push(widget::button::standard("Settings…").on_press(Message::OpenSettings))
                    .spacing(8)
                    .padding([4, 0, 0, 0])
                    .align_y(Alignment::Center),
            )
            .into()
    }

    /// Name and addresses of this computer, each one click to copy.
    fn this_device(&self) -> Element<'_, Message> {
        let me = &self.status.self_node;
        let mut col = Column::new().push(section_title(format!(
            "This device · {}",
            me.display_name()
        )));

        let mut values = vec![me.ipv4().to_string(), me.dns_display()];
        if !self.status.self_https_url.is_empty() {
            values.push(self.status.self_https_url.clone());
        }
        for value in values.into_iter().filter(|v| !v.is_empty()) {
            col = col.push(self.copy_row(value));
        }
        col.into()
    }

    /// A value that is copied when clicked.
    fn copy_row(&self, value: String) -> Element<'_, Message> {
        let copied = self.copied_text.as_deref() == Some(value.as_str());
        widget::button::custom(
            Row::new()
                .push(text::body(value.clone()).width(Length::Fill))
                .push(icon(
                    if copied {
                        "object-select-symbolic"
                    } else {
                        "edit-copy-symbolic"
                    },
                    true,
                ))
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .on_press(Message::CopyToClipboard(value))
        .padding([4, 8])
        .width(Length::Fill)
        .class(cosmic::theme::Button::MenuItem)
        .into()
    }

    fn device_list(&self) -> Element<'_, Message> {
        let total = self.status.devices().count();
        let online_total = self.status.devices().filter(|p| p.online).count();

        let mut col = Column::new().spacing(2).push(section_title(format!(
            "Devices · {online_total} of {total} online"
        )));

        if total > SEARCH_THRESHOLD {
            col = col.push(
                container(
                    widget::text_input("Search devices", &self.search)
                        .on_input(Message::Search)
                        .width(Length::Fill),
                )
                .padding([2, 8]),
            );
        }

        let shown: Vec<&PeerInfo> = self
            .status
            .devices()
            .filter(|p| matches(p, &self.search))
            .collect();
        let searching = !self.search.is_empty();

        for peer in shown.iter().filter(|p| p.online) {
            col = col.push(self.device_row(peer));
        }

        let offline: Vec<&&PeerInfo> = shown.iter().filter(|p| !p.online).collect();
        if !offline.is_empty() {
            // Offline devices stay folded away unless asked for or searched.
            let expanded = self.show_offline || searching;
            if !searching {
                col = col.push(
                    widget::button::custom(
                        Row::new()
                            .push(text::caption(format!("Offline · {}", offline.len())))
                            .push(hspace())
                            .push(icon(
                                if expanded {
                                    "go-up-symbolic"
                                } else {
                                    "go-down-symbolic"
                                },
                                true,
                            ))
                            .spacing(8)
                            .align_y(Alignment::Center),
                    )
                    .on_press(Message::ToggleOffline)
                    .padding([6, 8])
                    .width(Length::Fill)
                    .class(cosmic::theme::Button::MenuItem),
                );
            }
            if expanded {
                for peer in offline {
                    col = col.push(self.device_row(peer));
                }
            }
        }

        if shown.is_empty() {
            col = col.push(
                container(text::caption(if searching {
                    "No devices match"
                } else {
                    "No other devices in this tailnet"
                }))
                .padding([4, 8]),
            );
        }

        col.into()
    }

    /// One device: opens its page when clicked, with shortcuts for the
    /// services found on it.
    fn device_row(&self, peer: &PeerInfo) -> Element<'_, Message> {
        let mut detail = peer.os.clone();
        if !peer.owner.is_empty() {
            detail = format!("{detail} · {}", peer.owner);
        }
        if peer.exit_node {
            detail = format!("{detail} · exit node in use");
        }

        let name = format!(
            "{} {}",
            if peer.online { "●" } else { "○" },
            peer.display_name()
        );

        let main = widget::button::custom(
            Column::new()
                .push(text::body(name))
                .push(text::caption(detail)),
        )
        .on_press(Message::Navigate(Page::Device(peer.id.clone())))
        .padding([4, 8])
        .width(Length::Fill)
        .class(cosmic::theme::Button::MenuItem);

        let mut row = Row::new().push(main).spacing(2).align_y(Alignment::Center);
        if peer.online {
            for (button, _) in self.service_buttons(peer) {
                row = row.push(button);
            }
        }
        row.push(icon("go-next-symbolic", true))
            .padding([0, 8, 0, 0])
            .into()
    }

    /// Shortcut buttons (with a label for each) for the services detected on a peer.
    fn service_buttons(&self, peer: &PeerInfo) -> Vec<(Element<'_, Message>, &'static str)> {
        let default = Default::default();
        let svc = self.services.get(&peer.id).unwrap_or(&default);
        let host = peer.address();
        let ip = peer.ipv4().to_string();
        let mut buttons = Vec::new();

        let cred = |service: CredService, vnc_type: VncType| Message::ShowCredDialog {
            service,
            dns_name: host.clone(),
            ip: ip.clone(),
            vnc_type,
        };

        if svc.ssh || peer.ssh_enabled {
            buttons.push((
                icon_btn(
                    "utilities-terminal-symbolic",
                    true,
                    cred(CredService::Ssh, VncType::None),
                ),
                "SSH",
            ));
        }
        if svc.vnc {
            let name = if svc.vnc_type == VncType::RealVnc {
                format!("{ICON_PREFIX}-realvnc")
            } else {
                format!("{ICON_PREFIX}-vnc")
            };
            buttons.push((
                icon_btn(&name, false, cred(CredService::Vnc, svc.vnc_type.clone())),
                "VNC",
            ));
        }
        if svc.rdp {
            buttons.push((
                icon_btn(
                    "folder-remote-symbolic",
                    true,
                    cred(CredService::Rdp, VncType::None),
                ),
                "Remote Desktop",
            ));
        }
        if svc.nomachine {
            buttons.push((
                icon_btn(
                    &format!("{ICON_PREFIX}-nomachine"),
                    false,
                    cred(CredService::NoMachine, VncType::None),
                ),
                "NoMachine",
            ));
        }
        if svc.http {
            buttons.push((
                icon_btn(
                    "web-browser-symbolic",
                    true,
                    Message::LaunchHttp(host.clone()),
                ),
                "Web",
            ));
        }
        if svc.https && !peer.https_url().is_empty() {
            buttons.push((
                icon_btn(
                    "channel-secure-symbolic",
                    true,
                    Message::OpenUrl(peer.https_url()),
                ),
                "Web (HTTPS)",
            ));
        }
        buttons
    }

    fn device_page(&self, peer: &PeerInfo) -> Element<'_, Message> {
        let mut col = Column::new()
            .spacing(4)
            .push(back_header(peer.display_name().to_string()));

        // Addresses, click to copy.
        col = col.push(section_title("Addresses".into()));
        for value in [peer.ipv4().to_string(), peer.dns_display(), peer.ipv6().to_string()]
            .into_iter()
            .filter(|v| !v.is_empty())
        {
            col = col.push(self.copy_row(value));
        }

        // Facts about the device.
        let now = tailscale::now_unix();
        let mut facts: Vec<(&str, String)> = vec![("Connection", peer.connection_label())];
        if !peer.os.is_empty() {
            facts.push(("System", peer.os.clone()));
        }
        if !peer.owner.is_empty() {
            facts.push(("Owner", peer.owner.clone()));
        }
        if !peer.tags.is_empty() {
            facts.push(("Tags", peer.tags.join(", ")));
        }
        if !peer.online && peer.last_seen > 0 {
            facts.push((
                "Last seen",
                format!("{} ago", tailscale::format_duration(now - peer.last_seen)),
            ));
        }
        if peer.rx_bytes > 0 || peer.tx_bytes > 0 {
            facts.push((
                "Traffic",
                format!(
                    "↓ {}  ↑ {}",
                    tailscale::format_bytes(peer.rx_bytes),
                    tailscale::format_bytes(peer.tx_bytes)
                ),
            ));
        }
        if peer.key_expiry > 0 {
            facts.push((
                "Key",
                if peer.key_expiry <= now {
                    "Expired".to_string()
                } else {
                    format!(
                        "Expires in {}",
                        tailscale::format_duration(peer.key_expiry - now)
                    )
                },
            ));
        }
        if peer.ssh_enabled {
            facts.push(("Tailscale SSH", "Enabled".to_string()));
        }
        if let Some((id, result)) = &self.ping {
            if id == &peer.id {
                facts.push(("Ping", result.clone()));
            }
        }

        col = col.push(section_title("Details".into()));
        for (label, value) in facts {
            col = col.push(
                Row::new()
                    .push(text::caption(label.to_string()).width(Length::Fixed(110.0)))
                    .push(text::body(value).width(Length::Fill))
                    .spacing(8)
                    .padding([2, 8]),
            );
        }

        // Things to do with it.
        if peer.online {
            let services = self.service_buttons(peer);
            if !services.is_empty() {
                col = col.push(section_title("Connect".into()));
                let mut row = Row::new().spacing(8).padding([2, 8]).align_y(Alignment::Center);
                for (button, label) in services {
                    row = row.push(
                        Column::new()
                            .push(button)
                            .push(text::caption(label))
                            .align_x(Alignment::Center),
                    );
                }
                col = col.push(row);
            } else if self.config.probe_services && !self.services.contains_key(&peer.id) {
                col = col.push(container(text::caption("Looking for services…")).padding([2, 8]));
            }

            let can_change = !self.read_only() && self.busy.is_none();
            let mut actions = Row::new()
                .spacing(8)
                .padding([6, 8])
                .push(widget::button::standard("Ping").on_press(Message::Ping(peer.id.clone())));
            if peer.taildrop {
                actions = actions.push(
                    widget::button::standard("Send files…")
                        .on_press(Message::SendFiles(peer.id.clone())),
                );
            }
            col = col.push(actions);

            if peer.exit_node_option {
                let button = if peer.exit_node {
                    widget::button::standard("Stop using as exit node")
                        .on_press_maybe(can_change.then_some(Message::SetExitNode(None)))
                } else {
                    widget::button::standard("Use as exit node").on_press_maybe(
                        can_change.then(|| Message::SetExitNode(Some(peer.ipv4().to_string()))),
                    )
                };
                col = col.push(container(button).padding([0, 8]));
            }
        }

        col.into()
    }

    fn exit_node_page(&self) -> Element<'_, Message> {
        let can_change = !self.read_only() && self.busy.is_none();
        let current = self.status.exit_node();
        let pick = |peer: &PeerInfo| {
            (can_change && peer.online && !peer.exit_node)
                .then(|| Message::SetExitNode(Some(peer.ipv4().to_string())))
        };

        let mut col = Column::new()
            .spacing(2)
            .push(back_header("Exit node".to_string()))
            .push(choice_row(
                "None".into(),
                "Use this computer's own internet connection".into(),
                current.is_none(),
                (can_change && current.is_some()).then_some(Message::SetExitNode(None)),
            ));

        // Tailscale's recommendation, when it has one.
        if let Some(peer) = self
            .status
            .peers
            .iter()
            .find(|p| !self.suggested_exit_node.is_empty() && p.dns_display() == self.suggested_exit_node)
        {
            col = col.push(choice_row(
                format!("Recommended: {}", peer.display_name()),
                "Chosen by Tailscale for this network".into(),
                false,
                pick(peer),
            ));
        }

        // The tailnet's own exit nodes.
        let own: Vec<&PeerInfo> = self
            .status
            .peers
            .iter()
            .filter(|p| p.exit_node_option && !p.is_located_exit_node())
            .collect();
        if !own.is_empty() {
            col = col.push(section_title("Your exit nodes".into()));
            for peer in own {
                col = col.push(choice_row(
                    peer.display_name().to_string(),
                    if peer.online {
                        peer.os.clone()
                    } else {
                        "Offline".to_string()
                    },
                    peer.exit_node,
                    pick(peer),
                ));
            }
        }

        // Mullvad: one entry per city, searchable.
        let mut located: Vec<&PeerInfo> = self
            .status
            .peers
            .iter()
            .filter(|p| p.exit_node_option && p.online && p.is_located_exit_node())
            .collect();
        if !located.is_empty() {
            located.sort_by_key(|p| {
                let l = p.location.clone().unwrap_or_default();
                // The node in use sorts first within its city so it survives the dedup.
                (l.country, l.city, !p.exit_node)
            });
            located.dedup_by(|a, b| a.location == b.location);
            let cities = located.len();

            col = col
                .push(section_title(format!("Mullvad VPN · {cities} locations")))
                .push(
                    container(
                        widget::text_input("Search countries and cities", &self.search)
                            .on_input(Message::Search)
                            .width(Length::Fill),
                    )
                    .padding([2, 8]),
                );

            for peer in located.into_iter().filter(|p| matches(p, &self.search)) {
                let l = peer.location.clone().unwrap_or_default();
                col = col.push(choice_row(
                    format!("{} · {}", l.country, l.city),
                    String::new(),
                    peer.exit_node,
                    pick(peer),
                ));
            }
        }

        col.push(divider())
            .push(self.pref_toggle(Pref::ExitNodeAllowLan, "Allow local network access"))
            .push(self.pref_toggle(Pref::AdvertiseExitNode, "Offer this device as an exit node"))
            .into()
    }

    fn pref_toggle(&self, pref: Pref, label: &str) -> Element<'_, Message> {
        toggle_row(
            label,
            pref.get(&self.prefs),
            (!self.read_only()).then_some(move |v| Message::SetPref(pref, v)),
        )
    }

    fn preferences_page(&self) -> Element<'_, Message> {
        let mut col = Column::new()
            .spacing(2)
            .push(back_header("Preferences".to_string()))
            .push(section_title("Network".into()))
            .push(self.pref_toggle(Pref::AcceptDns, "Use Tailscale DNS (MagicDNS)"))
            .push(self.pref_toggle(Pref::AcceptRoutes, "Use subnet routes"))
            .push(self.pref_toggle(Pref::ShieldsUp, "Block incoming connections"))
            .push(self.pref_toggle(Pref::RunSsh, "Run Tailscale SSH server"))
            .push(section_title("Applet".into()));

        for (option, label) in [
            (AppOption::ProbeServices, "Detect services on devices"),
            (AppOption::NotifyDevices, "Notify when a device comes online"),
            (AppOption::AutoReceive, "Save Taildrop files automatically"),
        ] {
            col = col.push(toggle_row(
                label,
                option.get(&self.config),
                Some(move |v| Message::SetOption(option, v)),
            ));
        }

        col.push(
            container(text::caption(format!(
                "Taildrop files are saved to {}",
                self.config.taildrop_dir().display()
            )))
            .padding([2, 8]),
        )
        .push(
            container(text::caption(format!(
                "Tailscale {}",
                self.status.version
            )))
            .padding([2, 8]),
        )
        .into()
    }

    fn accounts_page(&self) -> Element<'_, Message> {
        let can_change = !self.read_only() && self.busy.is_none();
        let mut col = Column::new()
            .spacing(2)
            .push(back_header("Account".to_string()));

        for profile in &self.profiles {
            let subtitle = if profile.tailnet == profile.account {
                String::new()
            } else {
                profile.tailnet.clone()
            };
            col = col.push(choice_row(
                profile.account.clone(),
                subtitle,
                profile.current,
                (can_change && !profile.current)
                    .then(|| Message::SwitchProfile(profile.id.clone())),
            ));
        }

        if self.profiles.is_empty() {
            col = col.push(container(text::caption("Not logged in")).padding([4, 8]));
        }

        col.push(
            container(
                widget::button::standard("Add another account…")
                    .on_press_maybe(can_change.then_some(Message::Login)),
            )
            .padding([6, 8]),
        )
        .into()
    }

    fn cred_dialog_view<'a>(&'a self, dialog: &'a CredDialog) -> Element<'a, Message> {
        let title = format!("{} Connect", dialog.service.label());

        let username_input = widget::text_input("username", &dialog.username)
            .on_input(Message::CredUsername)
            .on_submit(|_| Message::CredConnect)
            .width(Length::Fill);

        Column::new()
            .push(text::heading(title))
            .push(text::caption(dialog.dns_name.clone()))
            .push(
                Row::new()
                    .push(text::caption("Username"))
                    .push(username_input)
                    .spacing(8)
                    .align_y(Alignment::Center),
            )
            .push(
                Row::new()
                    .push(text::caption("Remember"))
                    .push(widget::toggler(dialog.remember).on_toggle(Message::CredRemember))
                    .spacing(8)
                    .align_y(Alignment::Center),
            )
            .push(
                Row::new()
                    .push(widget::button::standard("Cancel").on_press(Message::CredCancel))
                    .push(hspace())
                    .push(widget::button::suggested("Connect").on_press(Message::CredConnect))
                    .spacing(8)
                    .align_y(Alignment::Center),
            )
            .spacing(8)
            .padding(12)
            .into()
    }
}
