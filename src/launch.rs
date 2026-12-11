//! Starting other programs: remote-access clients, the browser, the
//! clipboard helper and desktop notifications. Nothing here blocks the UI;
//! everything is spawned and left to run.

use crate::tailscale::VncType;
use std::process::{Command, Stdio};

/// Spawns a program detached from the applet; `true` if it started.
fn spawn(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut child| {
            // Reap the child when it exits so it does not linger as a zombie.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        })
        .is_ok()
}

pub fn open_url(url: &str) {
    if !spawn("xdg-open", &[url]) {
        eprintln!("Failed to open {url}: xdg-open not available");
    }
}

/// Copies text with `wl-copy`; `false` when it is not installed.
pub fn copy_to_clipboard(text: &str) -> bool {
    spawn("wl-copy", &["--", text])
}

/// Shows a desktop notification.
pub fn notify(summary: &str, body: &str) {
    const ICON: &str = "io.github.reality2_roycdavies.cosmic-tailscale";
    if spawn("notify-send", &["-a", "Tailscale", "-i", ICON, "--", summary, body]) {
        return;
    }
    // No notify-send: talk to the notification service with gdbus instead.
    let quote = |s: &str| format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"));
    spawn(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest=org.freedesktop.Notifications",
            "--object-path=/org/freedesktop/Notifications",
            "--method=org.freedesktop.Notifications.Notify",
            "--",
            "'Tailscale'",
            "uint32 0",
            &quote(ICON),
            &quote(summary),
            &quote(body),
            "@as []",
            "@a{sv} {}",
            "int32 5000",
        ],
    );
}

pub fn ssh(username: &str, host: &str) {
    let target = if username.is_empty() {
        host.to_string()
    } else {
        format!("{username}@{host}")
    };
    let terminals: [(&str, [&str; 3]); 4] = [
        ("cosmic-term", ["-e", "ssh", &target]),
        ("gnome-terminal", ["--", "ssh", &target]),
        ("konsole", ["-e", "ssh", &target]),
        ("xterm", ["-e", "ssh", &target]),
    ];
    if !terminals.iter().any(|(term, args)| spawn(term, args)) {
        eprintln!("Failed to launch ssh: no terminal emulator found");
    }
}

fn safe_name(host: &str) -> String {
    host.replace(|c: char| !c.is_alphanumeric(), "_")
}

/// Runs Remmina, natively or as a Flatpak.
fn remmina(args: &[&str]) {
    if spawn("remmina", args) {
        return;
    }
    let mut flatpak_args = vec!["run", "org.remmina.Remmina"];
    flatpak_args.extend_from_slice(args);
    if !spawn("flatpak", &flatpak_args) {
        eprintln!("Failed to launch remmina");
    }
}

pub fn rdp(username: &str, host: &str) {
    let remmina_dir = dirs::home_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp"))
        .join(".local/share/remmina");
    let _ = std::fs::create_dir_all(&remmina_dir);
    let profile = remmina_dir.join(format!("tailscale-rdp-{}.remmina", safe_name(host)));

    // Only create the file if it doesn't exist yet;
    // reuse any existing file so user customisations persist.
    if !profile.exists() {
        let content = format!(
            "[remmina]\n\
             name={host}\n\
             protocol=RDP\n\
             server={host}\n\
             username={username}\n\
             colordepth=32\n\
             quality=2\n\
             glyph-cache=true\n\
             network=lan\n\
             gfx=false\n\
             rfx=false\n\
             disableautoreconnect=0\n"
        );
        if let Err(e) = std::fs::write(&profile, content) {
            eprintln!("Failed to write remmina profile: {e}");
            return;
        }
    }
    remmina(&["-c", &profile.to_string_lossy()]);
}

pub fn vnc(username: &str, host: &str, vnc_type: &VncType) {
    if *vnc_type == VncType::RealVnc && spawn("vncviewer", &[host]) {
        return;
    }
    let target = if username.is_empty() {
        format!("vnc://{host}")
    } else {
        format!("vnc://{username}@{host}")
    };
    remmina(&[&target]);
}

pub fn nomachine(username: &str, host: &str, ip: &str) {
    let nx_dir = dirs::home_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp"))
        .join(".nx");
    let _ = std::fs::create_dir_all(&nx_dir);
    let nxs_file = nx_dir.join(format!("tailscale-nx-{}.nxs", safe_name(host)));

    // Only create the file if it doesn't exist yet;
    // reuse any existing file so user customisations persist.
    if !nxs_file.exists() {
        let content = format!(
            r#"<!DOCTYPE NXClientSettings>
<NXClientSettings version="2.3" application="nxclient" >
 <group name="General" >
  <option key="Connection service" value="nx" />
  <option key="NoMachine daemon port" value="4000" />
 </group>
 <group name="Local Settings" >
  <option key="Server name" value="{host}" />
  <option key="List of hosts" value="{ip}" />
  <option key="List of ports" value="4000" />
  <option key="List of protocols" value="nx" />
 </group>
 <group name="Login" >
  <option key="Server authentication method" value="system" />
  <option key="System login method" value="password" />
  <option key="User" value="{username}" />
 </group>
</NXClientSettings>
"#
        );
        if let Err(e) = std::fs::write(&nxs_file, content) {
            eprintln!("Failed to write .nxs file: {e}");
            return;
        }
    }

    let nxs = nxs_file.to_string_lossy();
    if spawn("nxplayer", &["--session", &nxs]) {
        return;
    }
    if !spawn(
        "flatpak",
        &["run", "--nosocket=wayland", "com.nomachine.nxplayer", "--session", &nxs],
    ) {
        eprintln!("Failed to launch nxplayer");
    }
}
