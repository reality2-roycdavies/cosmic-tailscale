use cosmic::widget::{button, settings, text, toggler};
use cosmic::Element;

use crate::config::{AppConfig, AppOption};
use crate::tailscale::{self, Pref, TailscalePrefs};

pub struct State {
    pub prefs: TailscalePrefs,
    pub config: AppConfig,
    pub status_message: String,
}

#[derive(Debug, Clone)]
pub enum Message {
    SetPref(Pref, bool),
    SetOption(AppOption, bool),
    OpenAdminConsole,
    Reload,
}

pub fn init() -> State {
    let (prefs, status_message) = match tailscale::get_prefs() {
        Ok(p) => (p, String::new()),
        Err(e) => (
            TailscalePrefs::default(),
            format!("Failed to load preferences: {e}"),
        ),
    };

    State {
        prefs,
        config: AppConfig::load(),
        status_message,
    }
}

pub fn update(state: &mut State, message: Message) {
    match message {
        Message::SetPref(pref, value) => match tailscale::set_pref(pref, value) {
            Ok(()) => {
                pref.set_local(&mut state.prefs, value);
                state.status_message = format!("Updated: {}", pref.label());
            }
            Err(tailscale::TsError::AccessDenied) => {
                state.status_message = "Permission denied. Run once: sudo tailscale set --operator=$USER".to_string();
            }
            Err(e) => state.status_message = format!("Error: {e}"),
        },
        Message::SetOption(option, value) => {
            // Reload first so that credentials saved by the applet are kept.
            state.config = AppConfig::load();
            option.set(&mut state.config, value);
            state.config.save();
            state.status_message = format!("Updated: {}", option.label());
        }
        Message::OpenAdminConsole => {
            crate::launch::open_url("https://login.tailscale.com/admin/machines");
        }
        Message::Reload => {
            state.config = AppConfig::load();
            match tailscale::get_prefs() {
                Ok(prefs) => {
                    state.prefs = prefs;
                    state.status_message = "Settings reloaded".to_string();
                }
                Err(e) => state.status_message = format!("Error reloading: {e}"),
            }
        }
    }
}

pub fn view(state: &State) -> Element<'_, Message> {
    let page_title = text::title1("Tailscale Settings");

    // Account section
    let account_label = if state.prefs.login_name.is_empty() {
        "Not logged in".to_string()
    } else {
        state.prefs.login_name.clone()
    };

    let account_section = settings::section()
        .title("Account")
        .add(settings::item("Logged in as", text::body(account_label)));

    let pref_item = |pref: Pref| {
        settings::item(
            pref.label(),
            toggler(pref.get(&state.prefs)).on_toggle(move |v| Message::SetPref(pref, v)),
        )
    };

    let network_section = settings::section()
        .title("Network")
        .add(pref_item(Pref::AcceptDns))
        .add(pref_item(Pref::AcceptRoutes))
        .add(pref_item(Pref::ShieldsUp))
        .add(pref_item(Pref::RunSsh));

    let exit_section = settings::section()
        .title("Exit node")
        .add(pref_item(Pref::ExitNodeAllowLan))
        .add(pref_item(Pref::AdvertiseExitNode));

    let mut applet_section = settings::section().title("Applet");
    for option in AppOption::ALL {
        applet_section = applet_section.add(settings::item(
            option.label(),
            toggler(option.get(&state.config)).on_toggle(move |v| Message::SetOption(option, v)),
        ));
    }

    // Actions section
    let actions_section = settings::section()
        .title("Management")
        .add(settings::item(
            "Tailnet-wide settings are in the admin console",
            button::suggested("Open Admin Console").on_press(Message::OpenAdminConsole),
        ))
        .add(settings::item_row(vec![button::standard("Reload Settings")
            .on_press(Message::Reload)
            .into()]));

    let mut content_items: Vec<Element<'_, Message>> = vec![
        page_title.into(),
        account_section.into(),
        network_section.into(),
        exit_section.into(),
        applet_section.into(),
        actions_section.into(),
    ];

    if !state.status_message.is_empty() {
        content_items.push(text::body(&state.status_message).into());
    }

    settings::view_column(content_items).into()
}
