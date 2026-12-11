# Tailscale VPN Applet for COSMIC Desktop

A Tailscale VPN status and control applet for the [COSMIC desktop environment](https://system76.com/cosmic) on Linux.

![License](https://img.shields.io/badge/license-MIT-blue.svg)
![Rust](https://img.shields.io/badge/rust-2021-orange.svg)
![COSMIC](https://img.shields.io/badge/desktop-COSMIC-purple.svg)

## Features

- **Native COSMIC Panel Applet**: Integrates directly into the COSMIC panel; the icon shows disconnected, connected, or connected through an exit node
- **Connect / disconnect** with one toggle, and a guided **login** that opens the sign-in page in your browser
- **Exit nodes**: pick one of your own, Tailscale's recommended one, or a Mullvad location (grouped by city, searchable); allow local network access; offer this device as an exit node
- **Devices**: scrollable, searchable list with offline devices folded away. Each device has a page with its addresses (click to copy), direct/relayed connection, traffic, last seen, key expiry, owner and tags, plus **ping**
- **Service shortcuts**: SSH, VNC, RDP, NoMachine and web servers found on a device get one-click launch buttons (all devices are checked in parallel, only while the popup is open)
- **Taildrop**: send files to a device from its page; get notified of incoming files and save them to Downloads, automatically if you like
- **Accounts**: switch between logged-in accounts or add another
- **Preferences**: MagicDNS, subnet routes, block incoming connections, Tailscale SSH server
- **Warnings**: Tailscale's health warnings and available updates are shown in the popup
- **Permission help**: if your user is not the Tailscale operator the applet says so and offers a one-click fix (runs `tailscale set --operator=$USER` once through polkit) instead of failing silently
- **Settings Page**: Configurable via the unified COSMIC applet settings app
- `cosmic-tailscale --status` prints what the applet knows, for troubleshooting

## Screenshots

![Tailscale settings in cosmic-applet-settings hub](screenshots/settings-inline.png)
*Tailscale settings in the cosmic-applet-settings hub*

## Installation

### Prerequisites

- [Rust](https://rustup.rs/) toolchain (1.75+)
- [just](https://github.com/casey/just) command runner
- [Tailscale](https://tailscale.com/download/linux) installed and configured
- System libraries:

```bash
# Debian/Ubuntu/Pop!_OS
sudo apt install libwayland-dev libxkbcommon-dev libssl-dev pkg-config just

# Fedora
sudo dnf install wayland-devel libxkbcommon-devel openssl-devel just

# Arch
sudo pacman -S wayland libxkbcommon openssl just
```

### Build and Install

```bash
git clone https://github.com/reality2-roycdavies/cosmic-tailscale.git
cd cosmic-tailscale

# Build release binary
just build-release

# Install binary, desktop entry, and icons to ~/.local
just install-local
```

Then add the applet to your COSMIC panel via **Settings -> Desktop -> Panel -> Applets**.

### Other just commands

```bash
just build-debug       # Debug build
just run               # Build debug and run
just run-release       # Build release and run
just check             # Run clippy checks
just fmt               # Format code
just clean             # Clean build artifacts
just uninstall-local   # Remove installed files
```

### Uninstalling

```bash
just uninstall-local
```

## Related COSMIC Applets

This is part of a suite of custom applets for the COSMIC desktop, configurable via the [unified settings app](https://github.com/reality2-roycdavies/cosmic-applet-settings):

| Applet | Description |
|--------|-------------|
| **[cosmic-applet-settings](https://github.com/reality2-roycdavies/cosmic-applet-settings)** | Unified settings app for the applet suite |
| **[cosmic-runkat](https://github.com/reality2-roycdavies/cosmic-runkat)** | Animated running cat CPU indicator for the panel |
| **[cosmic-bing-wallpaper](https://github.com/reality2-roycdavies/cosmic-bing-wallpaper)** | Daily Bing wallpaper manager with auto-update |
| **[cosmic-pie-menu](https://github.com/reality2-roycdavies/cosmic-pie-menu)** | Radial/pie menu app launcher with gesture support |
| **[cosmic-hotspot](https://github.com/reality2-roycdavies/cosmic-hotspot)** | WiFi hotspot toggle applet |

### Other Related Projects

| Project | Description |
|---------|-------------|
| **[cosmic-konnect](https://github.com/reality2-roycdavies/cosmic-konnect)** | Device connectivity and sync between Linux and Android |
| **[cosmic-konnect-android](https://github.com/reality2-roycdavies/cosmic-konnect-android)** | Android companion app for Cosmic Konnect |

## License

MIT License - See [LICENSE](LICENSE) for details.

## Acknowledgments

- [System76](https://system76.com/) for the COSMIC desktop environment
- [Tailscale](https://tailscale.com/) for the mesh VPN
