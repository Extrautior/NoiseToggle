//! Windows user interface and notification-area presentation.

#[cfg(windows)]
pub mod game_dialogs;
#[cfg(windows)]
pub mod game_scan_dialog;
#[cfg(windows)]
pub mod graphics_shapes;
#[cfg(windows)]
pub mod graphics_text;
#[cfg(windows)]
pub mod hud_icons;
#[cfg(windows)]
pub mod hud_native;
#[cfg(windows)]
pub mod hud_paint;
#[cfg(windows)]
pub mod hud_paint_minimal;
#[cfg(windows)]
pub mod hud_paint_modern;
#[cfg(windows)]
pub mod hud_theme;
#[cfg(windows)]
pub mod hud_window;
#[cfg(windows)]
pub mod icon;
#[cfg(windows)]
pub mod maintenance_dialog;
#[cfg(windows)]
pub mod message_window;
pub mod settings_apps;
#[cfg(windows)]
pub mod settings_apps_native;
#[cfg(windows)]
pub mod settings_controls;
#[cfg(windows)]
pub mod settings_dialog;
pub mod settings_general;
#[cfg(windows)]
pub mod settings_general_native;
#[cfg(windows)]
pub mod settings_integrations;
#[cfg(windows)]
pub mod settings_integrations_native;
#[cfg(windows)]
mod settings_list_paint;
#[cfg(windows)]
pub mod settings_paint;
pub mod settings_updates;
#[cfg(windows)]
pub mod settings_updates_native;
pub mod settings_wave;
#[cfg(windows)]
pub mod settings_wave_native;
#[cfg(windows)]
pub mod tray;
pub mod tray_items;
#[cfg(windows)]
pub mod tray_popup;
#[cfg(windows)]
pub mod tray_surface;
#[cfg(windows)]
pub mod ui_icons;
