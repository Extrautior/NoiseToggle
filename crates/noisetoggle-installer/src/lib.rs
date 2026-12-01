//! Native Windows install and Apps & Features registration.

#[cfg(windows)]
pub mod bundle;
#[cfg(windows)]
pub mod cli;
#[cfg(windows)]
pub mod clip_studio;
#[cfg(windows)]
pub mod dialog;
#[cfg(all(windows, feature = "e2e-sandbox"))]
pub mod e2e;
#[cfg(windows)]
pub mod plan;
#[cfg(windows)]
pub mod platform_mutex;
#[cfg(windows)]
pub mod registry;
#[cfg(windows)]
pub mod setup_operations;
#[cfg(windows)]
pub mod uninstall_registration;
