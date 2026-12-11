//! CLI settings protocol for cosmic-applet-settings hub integration.

use crate::config::{AppConfig, AppOption};
use crate::tailscale::{self, Pref};

const ADMIN_CONSOLE: &str = "https://login.tailscale.com/admin/machines";

pub fn describe() {
    let prefs = match tailscale::get_prefs() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Failed to get tailscale prefs: {e}");
            std::process::exit(1);
        }
    };
    let config = AppConfig::load();

    let pref_item = |pref: Pref| {
        serde_json::json!({
            "type": "toggle",
            "key": pref.key(),
            "label": pref.label(),
            "value": pref.get(&prefs)
        })
    };
    let option_item = |option: AppOption| {
        serde_json::json!({
            "type": "toggle",
            "key": option.key(),
            "label": option.label(),
            "value": option.get(&config)
        })
    };

    let schema = serde_json::json!({
        "title": "Tailscale Settings",
        "description": "Tailscale preferences for this device. Use the Admin Console for tailnet-wide settings.",
        "sections": [
            {
                "title": "Account",
                "items": [
                    {
                        "type": "info",
                        "key": "login_name",
                        "label": "Login",
                        "value": prefs.login_name
                    }
                ]
            },
            {
                "title": "Network",
                "items": [
                    pref_item(Pref::AcceptDns),
                    pref_item(Pref::AcceptRoutes),
                    pref_item(Pref::ShieldsUp),
                    pref_item(Pref::RunSsh)
                ]
            },
            {
                "title": "Exit node",
                "items": [
                    pref_item(Pref::ExitNodeAllowLan),
                    pref_item(Pref::AdvertiseExitNode)
                ]
            },
            {
                "title": "Applet",
                "items": AppOption::ALL.map(option_item)
            }
        ],
        "actions": [
            {"id": "open_admin_console", "label": "Open Admin Console", "style": "suggested"},
            {"id": "reload", "label": "Reload Settings", "style": "standard"}
        ]
    });

    println!("{}", serde_json::to_string_pretty(&schema).unwrap());
}

pub fn set(key: &str, value: &str) {
    let value = match serde_json::from_str::<bool>(value) {
        Ok(v) => v,
        Err(e) => return print_response(false, &format!("Invalid boolean: {e}")),
    };

    if let Some(pref) = Pref::ALL.into_iter().find(|p| p.key() == key) {
        match tailscale::set_pref(pref, value) {
            Ok(()) => print_response(true, &format!("Updated: {}", pref.label())),
            Err(e) => print_response(false, &e.to_string()),
        }
    } else if let Some(option) = AppOption::ALL.into_iter().find(|o| o.key() == key) {
        let mut config = AppConfig::load();
        option.set(&mut config, value);
        config.save();
        print_response(true, &format!("Updated: {}", option.label()));
    } else {
        print_response(false, &format!("Unknown key: {key}"));
    }
}

pub fn action(id: &str) {
    match id {
        "open_admin_console" => {
            crate::launch::open_url(ADMIN_CONSOLE);
            print_response(true, "Opened admin console");
        }
        "reload" => {
            // Just re-describe will refresh
            print_response(true, "Settings reloaded");
        }
        _ => print_response(false, &format!("Unknown action: {id}")),
    }
}

fn print_response(ok: bool, message: &str) {
    let resp = serde_json::json!({"ok": ok, "message": message});
    println!("{}", resp);
}
