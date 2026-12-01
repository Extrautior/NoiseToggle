# NoiseToggle

NoiseToggle is a lightweight Windows tray utility for switching microphone noise suppression between NVIDIA Broadcast and Discord Krisp. It can apply saved rules automatically when games or selected applications run, control Corsair iCUE noise removal, and drive Elgato Wave Link channels from a media wheel with an optional floating HUD.

Version 1.0.0 is a native Rust rewrite of the previous .NET application (v0.1.19). It preserves the existing settings, integrations, tray behavior and Wave Link HUD, while removing the .NET runtime requirement.

| Tray menu | Settings |
|---|---|
| ![NoiseToggle tray menu](docs/screenshots/tray-menu.png) | ![General settings](docs/screenshots/settings-general.png) |
| ![App rules](docs/screenshots/settings-app-rules.png) | ![Wave Link settings](docs/screenshots/settings-wave-link.png) |
| ![Integrations](docs/screenshots/settings-integrations.png) | ![Updates](docs/screenshots/settings-updates.png) |

## What it does

NoiseToggle keeps a single "audio mode" for your microphone and lets you change it instantly:

- **Broadcast mode** selects **None** in Discord's noise suppression and relies on NVIDIA Broadcast noise removal.
- **Krisp mode** selects **Krisp** in Discord and turns Broadcast noise removal off.
- **App and game rules** apply a saved mode when a matching process starts and restore the exact previous state when it exits — including the Discord suppression mode that was active before the game started (None, Krisp or Standard).

You can switch with a global hotkey (single-key hotkeys are supported), from the tray menu, or automatically through app rules.

## Features

- Tray application with the current mode, readiness and manual toggle.
- Global hotkey, including modifier-free single-key shortcuts.
- Per-game and per-application automatic switching, with installed-game scanning and a running-process picker.
- Exact restore of the pre-game Broadcast and Discord state when the game exits.
- NVIDIA Broadcast control through its local bridge, including an installer and restore action from the tray menu.
- Corsair iCUE noise removal through the local Automation SDK (for example an HS80 MAX Wireless headset).
- Discord and Vencord bridge installation from the tray menu, with BetterDiscord support through `NoiseToggleBridge.plugin.js`.
- Elgato Wave Link wheel control for the active channel, with a topmost translucent HUD.
- Wave Link wheel, display, opacity, volume-step, active-channel and HUD timing settings.
- Optional focused-application follow mode that prefers an app that is actually producing audio.
- Dark Windows 11-style settings with sidebar navigation.
- Optional [NoiseToggle Clip Studio](https://github.com/Extrautior/ClipStudio) installation from the combined installer.
- Automatic updates with a signed update manifest.

## Requirements

- Windows 10 or Windows 11, x64.
- For Broadcast mode: NVIDIA Broadcast installed and running, or a supported Corsair iCUE setup with the Automation SDK enabled.
- For Discord control: Discord with BetterDiscord or Vencord patch support.
- For Wave Link control: Elgato Wave Link running locally with a `Personal Mix`.
- No .NET runtime is required. Clip Studio, if installed, downloads its own media tools on first use.

## Installation

Download `NoiseToggle-1.0.0-x64-Setup.exe` from the [latest release](https://github.com/Extrautior/NoiseToggle/releases/latest) and run it. The installer is per-user and does not request elevation. It installs to:

```text
%LOCALAPPDATA%\Programs\NoiseToggle
```

It creates a Start Menu shortcut and starts the tray application. Running the installer over an existing installation upgrades it and keeps your settings.

The combined installer also offers **NoiseToggle Clip Studio**, the optional gameplay clip editor, as a checkbox that is selected by default on a fresh installation. Clip Studio is installed exactly as its own [standalone installer](https://github.com/Extrautior/ClipStudio/releases/latest) would install it: into its own folder, with its own uninstall entry and its own automatic updates. Uncheck it to install the audio utility only, or use `NoiseToggle-1.0.0-x64-Update.exe`, which contains NoiseToggle alone.

- If Clip Studio is already installed in the same or a newer version, the installer leaves it alone and never downgrades it.
- Upgrading NoiseToggle remembers whether you chose to install Clip Studio.
- Uninstalling NoiseToggle does not remove Clip Studio or its data, and uninstalling Clip Studio does not affect NoiseToggle.
- Installations created by the earlier combined installer, which placed Clip Studio inside the NoiseToggle folder, are migrated to the standalone layout. The media tools that were already there are reused when their checksums match the pinned builds.

### Windows SmartScreen

The Windows binaries are not Authenticode-signed. Windows SmartScreen may show an "Unknown publisher" warning on first run. Verify the download against the `SHA256SUMS.txt` asset published with the release if you want to confirm integrity.

## Usage

### Hotkey and tray

The default switching hotkey can be changed in **Settings → General**. The tray menu shows the current mode, opens settings, launches Clip Studio, and exposes bridge maintenance actions.

### App and game rules

Open **Settings → App Rules** to add an executable, choose the mode it should apply, and optionally pick from the installed-game scan or the running-process list. When the process starts, NoiseToggle applies the rule and records the current Broadcast and Discord state. When it exits, NoiseToggle restores that state exactly.

### NVIDIA Broadcast

Use **Install NVIDIA Broadcast bridge** from the tray menu. The bridge modifies only the local Broadcast installation and keeps a clean backup named for the installed Broadcast version. **Restore NVIDIA Broadcast backup** removes the patch. The installer validates the Broadcast version, archive layout, generated bridge block and SHA-256 integrity before replacing the archive.

### Corsair iCUE

For a compatible Corsair headset, enable **Use iCUE for NVIDIA noise removal** in the tray menu. Keep iCUE running with its SDK enabled and select **Noise Removal** as the only NVIDIA Broadcast effect in iCUE. The hotkey and app rules then use iCUE's local Automation SDK.

### Discord and Vencord

Use **Install Discord/Vencord bridge** from the tray menu. The bridge normalizes outdated NoiseToggle blocks and inserts the current one. If Discord or Vencord is reinstalled, run the action again. [VencordAutoRepair](https://github.com/Extrautior/VencordAutoRepair) can keep the Vencord bridge repaired automatically.

### Wave Link and HUD

Wave Link wheel control communicates only with the local Wave Link service. It discovers the service's WebSocket port, reconnects after restarts, and refreshes channel state periodically. On Windows 11 the Explorer volume flyout is kept transparent while headset wheel capture is active. Configure the display, opacity, volume step, active channel and HUD timing under **Settings → Wave Link**.

## Automatic updates

NoiseToggle checks for updates about 60 seconds after startup when the last successful check is more than 20 hours old, then every 24 hours while running. You can also check manually from **Settings → Updates**.

Updates are safe by construction:

- Metadata is fetched over HTTPS only, with no tokens.
- Each release is described by `update-manifest.json` and an Ed25519 `update-manifest.json.sig`. The app verifies the signature with a public key embedded in the binary before parsing the manifest.
- The manifest must name NoiseToggle's app id and repository, the matching version and x64 architecture. Equal or lower versions are never installed (downgrade protection).
- The update package is downloaded over HTTPS from a restricted set of GitHub hosts, its size and SHA-256 are checked while streaming, and the hash is checked again immediately before launch.
- You can disable automatic checking or automatic downloading, or set updates to "ask first".

## Configuration and data locations

| Data | Location |
|---|---|
| Settings | `%APPDATA%\NoiseToggle\settings.json` |
| UI state (window/panel state) | `%APPDATA%\NoiseToggle\ui_state.json` |
| Log | `%APPDATA%\NoiseToggle\NoiseToggle.log` |
| Clip Studio data (if installed) | `%LOCALAPPDATA%\NoiseToggle\ClipStudio` |

Settings use the same schema as the previous .NET releases, so an upgrade keeps your modes, hotkey, app rules and Wave Link preferences.

## Troubleshooting

- **The hotkey does nothing.** Check that another application has not registered the same hotkey, and that NoiseToggle is running in the notification area.
- **Broadcast mode reports a failure.** Confirm NVIDIA Broadcast is running, then run **Install NVIDIA Broadcast bridge** again. If Broadcast is running but its audio pipeline does not enable the effect, NoiseToggle restarts it hidden once and retries.
- **Discord mode does not change.** Discord control requires BetterDiscord or Vencord. Re-run **Install Discord/Vencord bridge** after any Discord update.
- **iCUE mode is unavailable.** Keep iCUE running in the tray with its SDK enabled and confirm the headset exposes Noise Removal.
- **Wave Link is not detected.** Start Wave Link, confirm a `Personal Mix` exists, and try the reconnect action. NoiseToggle retries with backoff instead of repeatedly opening the HUD.
- **SmartScreen warns about the installer.** The binaries are unsigned; verify `SHA256SUMS.txt` from the release.
- **Something else.** Check `%APPDATA%\NoiseToggle\NoiseToggle.log`.

## Building from source

Requirements:

- Windows 10/11 x64.
- A recent stable Rust toolchain (edition 2024).
- The Windows SDK (for the Win32 bindings).

```powershell
cargo build --release --bin NoiseToggle
cargo test --workspace
```

The executable is written to `target\release\NoiseToggle.exe`. Release installers are built by GitHub Actions from a version tag; see [docs/RELEASING.md](docs/RELEASING.md).

## License

MIT. See [LICENSE](LICENSE).

Third-party components and their licenses are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
