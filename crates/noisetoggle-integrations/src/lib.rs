//! NVIDIA Broadcast, Discord, iCUE and Wave Link host integrations.

pub mod asar_archive;
pub mod asar_header;
pub mod asar_integrity;
pub mod broadcast_backup;
pub mod broadcast_http;
pub mod broadcast_patch_text;
pub mod broadcast_persisted;
pub mod broadcast_recovery;
pub mod broadcast_stage;
pub mod discord;
pub mod discord_install;
pub mod wave_actions;
pub mod wave_activity_policy;
pub mod wave_client;
pub mod wave_codec;
pub mod wave_connect;
pub mod wave_discovery;
pub mod wave_selection;
pub mod wave_supervisor;
pub mod wave_wire;

#[cfg(windows)]
pub mod icue;
