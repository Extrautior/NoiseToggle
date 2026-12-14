//! Windows platform services for the application's integration ports.

pub mod game_launchers;
pub mod game_scoring;
pub mod hs80_volume;

#[cfg(windows)]
pub mod audio_devices;
#[cfg(windows)]
pub mod audio_sessions;
#[cfg(windows)]
pub mod broadcast_start;
#[cfg(windows)]
pub mod broadcast_uia_find;
#[cfg(windows)]
pub mod broadcast_uia_toggle;
#[cfg(windows)]
pub mod com;
#[cfg(windows)]
pub mod endpoint_volume;
#[cfg(windows)]
pub mod file_version;
#[cfg(windows)]
pub mod foreground_events;
#[cfg(windows)]
pub mod game_registry;
#[cfg(windows)]
pub mod game_scanner;
#[cfg(windows)]
pub mod hotkey;
#[cfg(windows)]
mod hotkey_names;
#[cfg(windows)]
pub mod hs80_raw;
#[cfg(windows)]
pub mod instance;
#[cfg(windows)]
pub mod known_folders;
#[cfg(windows)]
pub mod media_key_hook;
#[cfg(windows)]
pub mod process_wait;
#[cfg(windows)]
pub mod process_window_close;
#[cfg(windows)]
pub mod processes;
#[cfg(windows)]
pub mod replace_file;
#[cfg(windows)]
pub mod shell_links;

#[cfg(windows)]
pub mod startup;

#[cfg(windows)]
pub mod volume_flyout;

#[cfg(windows)]
pub mod stream_audio_router;
