//! NoiseToggle composition root and Windows application runtime.

#[cfg(windows)]
pub mod audio_adapters;
#[cfg(windows)]
pub mod audio_worker;
#[cfg(windows)]
pub mod broadcast_lifecycle;
#[cfg(windows)]
pub mod clip_studio_discovery;
#[cfg(windows)]
pub mod clip_studio_hotkeys;
#[cfg(windows)]
pub mod clip_studio_monitor;
#[cfg(windows)]
pub mod desktop;
#[cfg(windows)]
pub mod headset_guard;
#[cfg(windows)]
pub mod integrations_service;
#[cfg(windows)]
pub mod maintenance;
#[cfg(windows)]
pub mod maintenance_launch;
#[cfg(windows)]
pub mod session;
#[cfg(windows)]
pub mod settings_actions;
#[cfg(windows)]
pub mod stream_audio;
#[cfg(windows)]
pub mod update_key;
#[cfg(windows)]
pub mod updater;
#[cfg(windows)]
pub mod wave_activity;
#[cfg(windows)]
pub mod wave_actor;
