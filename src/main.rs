mod applet;
mod applet_view;
mod config;
mod launch;
mod settings;
mod settings_cli;
mod settings_page;
mod tailscale;

const APPLET_ID: &str = "io.github.reality2_roycdavies.cosmic-tailscale";

fn main() -> cosmic::iced::Result {
    let args: Vec<String> = std::env::args().collect();

    if args.len() > 1 {
        match args[1].as_str() {
            "--settings" | "-s" => open_settings(),
            "--settings-standalone" => settings::run_settings(),
            "--help" | "-h" => {
                print_help(&args[0]);
                Ok(())
            }
            "--version" | "-v" => {
                println!("cosmic-tailscale {}", env!("CARGO_PKG_VERSION"));
                Ok(())
            }
            "--status" => {
                print_status();
                Ok(())
            }
            "--settings-describe" => {
                settings_cli::describe();
                Ok(())
            }
            "--settings-set" => {
                if args.len() < 4 {
                    eprintln!("Usage: cosmic-tailscale --settings-set <key> <json_value>");
                    std::process::exit(1);
                }
                settings_cli::set(&args[2], &args[3]);
                Ok(())
            }
            "--settings-action" => {
                if args.len() < 3 {
                    eprintln!("Usage: cosmic-tailscale --settings-action <action_id>");
                    std::process::exit(1);
                }
                settings_cli::action(&args[2]);
                Ok(())
            }
            _ => {
                eprintln!("Unknown argument: {}", args[1]);
                eprintln!("Use --help for usage information");
                std::process::exit(1);
            }
        }
    } else {
        applet::run_applet()
    }
}

/// Try to open settings via cosmic-applet-settings hub; fall back to standalone.
fn open_settings() -> cosmic::iced::Result {
    use std::process::Command;
    if Command::new("cosmic-applet-settings")
        .arg(APPLET_ID)
        .spawn()
        .is_ok()
    {
        Ok(())
    } else {
        settings::run_settings()
    }
}

fn print_help(program: &str) {
    println!("Tailscale VPN applet for COSMIC Desktop\n");
    println!("Usage: {} [OPTIONS]\n", program);
    println!("Options:");
    println!("  (none)             Run as COSMIC panel applet");
    println!("  --settings, -s     Open settings (via hub or standalone)");
    println!("  --settings-standalone  Open standalone settings window");
    println!("  --status           Print what the applet knows about Tailscale and exit");
    println!("  --version, -v      Show version information");
    println!("  --help, -h         Show this help message");
}

/// Prints the state the applet would show; useful for troubleshooting.
fn print_status() {
    let status = match tailscale::get_status() {
        Ok(status) => status,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    println!("State:       {}", status.backend.label());
    println!("Version:     {}", status.version);
    println!("Tailnet:     {}", status.tailnet_name);
    println!(
        "This device: {} ({})",
        status.self_node.display_name(),
        status.self_node.ipv4()
    );
    match status.exit_node() {
        Some(peer) => println!("Exit node:   {}", peer.display_name()),
        None => println!("Exit node:   none"),
    }
    for warning in &status.health {
        println!("Warning:     {warning}");
    }

    match tailscale::get_prefs() {
        Ok(prefs) => {
            println!("Account:     {}", prefs.login_name);
            println!("Operator:    {}", prefs.operator);
            for pref in tailscale::Pref::ALL {
                println!("  {:<52} {}", pref.label(), if pref.get(&prefs) { "on" } else { "off" });
            }
        }
        Err(e) => println!("Preferences: {e}"),
    }

    let waiting = tailscale::waiting_files();
    if !waiting.is_empty() {
        println!("Taildrop:    {} waiting ({})", waiting.len(), waiting.join(", "));
    }

    let targets: Vec<(String, String)> = status
        .devices()
        .filter(|p| p.online && !p.ipv4().is_empty())
        .map(|p| (p.id.clone(), p.ipv4().to_string()))
        .collect();
    let services: std::collections::HashMap<_, _> =
        tailscale::probe_many(targets).into_iter().collect();

    println!("\nDevices:");
    for peer in status.devices() {
        let mut found = Vec::new();
        if let Some(svc) = services.get(&peer.id) {
            for (on, name) in [
                (svc.ssh, "ssh"),
                (svc.vnc, "vnc"),
                (svc.rdp, "rdp"),
                (svc.nomachine, "nomachine"),
                (svc.http, "http"),
                (svc.https, "https"),
            ] {
                if on {
                    found.push(name);
                }
            }
        }
        println!(
            "  {} {:<24} {:<16} {:<8} {:<28} {}",
            if peer.online { "●" } else { "○" },
            peer.display_name(),
            peer.ipv4(),
            peer.os,
            peer.connection_label(),
            found.join(" ")
        );
    }
}
