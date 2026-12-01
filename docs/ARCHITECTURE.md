# NoiseToggle architecture

The application targets the behavior of NoiseToggle v0.1.19 at `f85298484a657b50b85218890cf20b87fab2d153`. The implementation boundary is the original executable and its external contracts. Rust may represent the same behavior with different internal types and ownership.

## Cargo crates

| Crate | Responsibility | Dependencies within the workspace |
| --- | --- | --- |
| `noisetoggle-config` | Persistent settings, migrations, normalization, paths, logging and token lifecycle | None |
| `noisetoggle-core` | Noise suppression decisions, previous-state capture and restoration, game transition ordering, application commands and events | Configuration |
| `noisetoggle-platform` | Windows process and foreground enumeration, registry and startup, hotkey and media inputs, WASAPI, endpoint volume and Explorer behavior | Configuration and core contracts where applicable |
| `noisetoggle-integrations` | NVIDIA Broadcast, Discord, Corsair iCUE, and Wave Link, including protocol and maintenance ownership | Configuration, core contracts, platform when required |
| `noisetoggle-presentation` | Win32 shell integration, settings controls, menu, notifications, dialogs and HUD rendering | Configuration and core contracts |
| `noisetoggle` | Windows executable and composition root, thread ownership, startup dispatch and application shutdown | Configuration, core, platform, integrations and presentation |
| `noisetoggle-installer` | Standalone Windows product installer and uninstaller | Shared Windows platform services. Packaging supplies the release executable as an embedded payload. |

Core is headless and performs no rendering, Win32 calls, or bridge transport IO. Presentation receives editable user settings (excluding bridge credentials), snapshots and data-only events. Integrations own localhost and SDK communication and accept input, settings and timing as data. The application executable composes concrete implementations at startup. Separate crates enforce dependency direction even when GUI and platform APIs use the same Windows bindings.

The [dependency check](tools/check-architecture.mjs) checks workspace package edges and direct native or presentation dependencies in core and configuration. Independent review still checks runtime state ownership and whether commands preserve the same observable behavior.

## Runtime ownership

The GUI thread owns the message loop, tray icon, windows, modal operations and their resources. GUI or hardware callbacks hand off application work and return promptly. Commands resulting from a UI action or hardware event enter the application in a defined order. Timers use monotonic elapsed time where the original uses elapsed intervals. External I/O runs outside the UI dispatch path with per-operation deadlines and worker-owned connections. Operations whose ordering affects an observable transition share a serialization boundary. Workers send model and status updates back to the message loop. The shutdown path releases Windows-owned resources on the threads where they were registered.

Keep Discord suppression as three modes throughout capture and restore. The distinction between the selected and observed NVIDIA state belongs in integration/core results. A game snapshot captures individually observed Broadcast and Discord values and persists for the span dictated by the reference. For Wave Link, protocol transport and reconnect timing belong to the integration, input observation to the platform, and HUD timing and rendering to the presentation layer. The controller publishes selection and volume data independently of the view. Follow each original error path where it affects user-visible behavior.

## Native Windows implementation

Use Win32 window classes, the notification area API and GDI+ for the custom surfaces. The reference uses System.Drawing over GDI+, whose font, alpha and antialiasing behavior are relevant to parity. Use Windows common controls for reference controls whose input and focus semantics come from Windows Forms wrappers. Verify metrics, DWM interactions, DPI and layering from screenshots at matched scales. Use typed Windows bindings for COM and feature-scoped Win32 API modules, with resource wrappers at call boundaries. The locally inspected `windows` 0.61.3 bindings contain GDI+, WASAPI session management, and UI Automation. Treat the crate selection as a build dependency decision subject to source and build verification.

References include the [upstream tray application](https://github.com/Extrautior/NoiseToggle/blob/f85298484a657b50b85218890cf20b87fab2d153/NoiseToggle/TrayAppContext.cs), [Microsoft Windows bindings](https://github.com/microsoft/windows-rs), and [Microsoft GDI+ documentation](https://learn.microsoft.com/en-us/windows/win32/gdiplus/-gdiplus-gdi-start).

See [UI architecture](UI_ARCHITECTURE.md) for the data passed to views and for later redesign.
