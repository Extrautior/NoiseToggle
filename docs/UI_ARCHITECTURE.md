# NoiseToggle presentation contracts

The presentation crate implements the native Win32 views. Settings, the tray and secondary dialogs follow the approved NoiseToggle redesign. The floating Wave Link HUD retains its original visual and behavior baseline.

## Inputs and outputs

| View | Data from the application | Actions sent to the application |
| --- | --- | --- |
| Settings | Draft of editable settings, validation outcome, game discovery results, running process choices, display choices | Apply or cancel settings, scan installed games, list processes, capture a hotkey |
| Tray | Mode and operation status, startup selection, integration selection, Wave Link status | Toggle suppression, select provider, open settings, toggle startup, install or restore a bridge, preview HUD, exit |
| Maintenance and confirmation dialogs | Action, textual status, progress and completion, title and prompt context | Close after maintenance, accept or cancel setup and picker dialogs |
| Wave Link HUD | Channel label, selected and active channel counts, selected index, current level, peak, adjustment/browsing state, mix label, optional status, visibility intent and configurable timing/placement | Render or hide from presentation events. Media input arrives separately through the Windows platform. |
| Notifications | Reference title and message, severity and duration | User dismissal and shell events as required by the reference |

Settings stage editor changes in an editable draft. Configuration owns serialization and migration. Capability and integration results come through app contracts, while presentation decides layout, painting, focus, keyboard traversal and animation. A command treatment may be asynchronous even when initiated by a modal window. Bridge tokens and protocol bodies stay outside the views.

The native window thread owns each view and its display resources. Route posted messages to snapshot/event handling on that thread. A snapshot is a value, with no HWND, SDK handle or borrowed mutable controller data. The HUD owns its animation interpolation and hide timer. Preserve reference time, frame ordering, monitor coordinates, z-order, click/focus behavior and default font metrics during this port.

## Current entry points

| Interface | Source and ownership |
| --- | --- |
| `settings_dialog::show_with_status` | Accepts a `SettingsDraft` and a read-only status callback. Each Apply submits the edited draft to the application while the window stays open. `AppActions` handles process selection, scans and key formatting. The audio worker persists the submitted drafts. |
| `tray_items::menu` and `tray_surface::show` | Build a menu from `TraySnapshot` and return a selected `Action`. The desktop owns execution and subscribes to `AudioNotice`, while the coordinator selects and restores suppression modes. |
| `HudWindow` and `HudModel` | The desktop translates `WaveEvent` into `update`, `show`, or settings changes. `hud_window` computes placement and timing. `hud_paint` owns rendering. |
| `maintenance_dialog::run` | A scoped progress callback presents the native maintenance operation. The application maintenance module coordinates archive staging and the Broadcast lifecycle. |
| `Desktop` | Owns the native message window and routes the platform callbacks. Worker messages carry values through queues to that thread. |

The presentation code is under `crates/noisetoggle-presentation/src`. The redesign palette lives in `settings_general::palette`. Settings styling lives in `settings_paint`, `settings_controls` and the individual page modules. Settings and the tray share `ui_icons`. Tray painting lives in `tray_surface`. Native controls continue to receive focus and dispatch their existing command IDs.

## HUD isolation

The HUD owns its own palette, typography, timing, placement and layered-window renderer in `hud_paint`, `hud_window` and `hud_native`. The settings tokens and components are for the shell, tray, and dialogs. Continue exercising the HUD paint and native window tests alongside game-state restoration, configuration compatibility, media input, and endpoint volume restoration.
