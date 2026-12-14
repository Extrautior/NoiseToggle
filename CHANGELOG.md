# Changelog

All notable changes to NoiseToggle are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [1.0.4] - 2026-12-14

### Fixed

- Discord screen-share audio no longer crackles or pops while a game is running. The routing audio now runs as a real-time ("Pro Audio") task and is paced by the audio device. Opening and closing apps' audio happens on a separate thread, so a game or launcher starting mid-share no longer interrupts the sound.
- Each app's audio is kept in step with the carrier output's clock (an inaudible speed correction of at most 0.3%), so small clock differences between devices such as a USB headset and the onboard output no longer cause periodic pops.
- Loud apps that add up past full volume are turned down smoothly by a limiter instead of being clipped.
- An app's audio stays in the share until the app closes or you exclude it, even if Windows briefly stops listing it, and an app whose audio could not be opened is retried after 2 seconds instead of 10.
- Process-tree checks ignore reused process IDs, so an unrelated new process can no longer cause an app's audio to be dropped or captured twice.

## [1.0.3] - 2026-12-14

### Added

- **Discord screen share without doubled audio (Wave Link).** When you share a whole screen in Discord while Wave Link is running, viewers no longer hear apps twice (once from the app itself and again from Wave Link's mix). NoiseToggle records each app's own audio directly, at the app's own level, including apps routed through Wave Link channels. Wave Link now only changes what you hear, and viewers set their own stream volume in Discord. Window shares keep Discord's normal capture.
- Settings › Integrations › Discord screen share: **Exclude Wave Link from screen share** (on by default) and an optional **Also exclude these apps** list.
- Routing runs only while you share a screen (about 0.1% CPU). It plays into a spare output device (for example Digital Output), which it keeps muted while sharing, so you hear nothing extra.

### Changed

- The Discord (Vencord) bridge is now version 4, with the screen-share audio endpoint. NoiseToggle updates the bridge automatically; restart Discord once after updating. VencordAutoRepair 0.4.2 or later keeps bridge v4.

## [1.0.2] - 2026-12-03

### Added

- Selectable Wave Link HUD themes in Settings › Wave Link › HUD theme, with a live preview of each theme and a **Preview HUD** button that shows the real HUD with the unsaved choice:
  - **Classic**: the original HUD, unchanged (default, including for existing users).
  - **Modern**: a graphite HUD with a channel icon, mix and position details, a segmented volume meter and channel position dots.
  - **Minimal**: a small, unobtrusive pill with the channel icon, name, volume percentage and a thin volume line, suited to gaming.
- Modern and Minimal follow Windows display scaling and have smooth, anti-aliased rounded edges. Opacity, display, auto-hide and channel settings apply to every theme.

### Fixed

- The keyboard and headset (HS80 MAX) media wheels now keep controlling Wave Link while games such as Red Dead Redemption 2 are focused. A game or overlay that installed its own keyboard hook could hide the wheel from NoiseToggle, so the wheel changed the Windows volume instead. NoiseToggle now moves its hook back in front when the foreground application changes (event driven, no polling), without double steps.

## [1.0.1] - 2026-12-01

### Fixed

- The Settings window no longer flickers while the Updates page is open and Wave Link activity is reported. The Updates page now redraws only when the update status or preferences actually change, which also keeps the "App rules" sidebar label from disappearing during the flicker and restores near-zero CPU use while Settings is open.

## [1.0.0] - 2026-12-01

The first native Rust release. NoiseToggle 1.0.0 replaces the .NET application (last released as 0.1.19) while preserving its settings, integrations and observable behavior.

### Added

- Native Rust implementation with no .NET runtime requirement.
- Combined installer with an optional **NoiseToggle Clip Studio** component, plus a NoiseToggle-only installer/update package.
- Automatic updates: HTTPS metadata, an Ed25519-signed manifest verified with an embedded public key, SHA-256 verification, and downgrade protection.
- Signed release manifests and `SHA256SUMS.txt` release assets.
- Per-user installation without elevation, with staged install, backup, post-install verification and rollback.

### Preserved from 0.1.19

- NVIDIA Broadcast and Discord Krisp mode switching.
- Global hotkey support, including single-key hotkeys.
- Per-game and per-application automatic rules with exact pre-game state restore.
- NVIDIA Broadcast bridge install/restore.
- Corsair iCUE noise removal through the local Automation SDK.
- Discord/Vencord bridge installation and BetterDiscord plugin support.
- Elgato Wave Link wheel control and the floating HUD.
- The existing settings schema, startup registration and tray layout.

### Notes

- Noise suppression is provided by NVIDIA Broadcast, Discord Krisp, or Corsair iCUE. AMD Noise Suppression is not supported.
- Windows binaries are not Authenticode-signed; SmartScreen may warn on first run.
