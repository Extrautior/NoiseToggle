use std::ffi::{OsStr, OsString};

pub const INSTALL_ARGUMENT: &str = "--install-broadcast-bridge";
pub const RESTORE_ARGUMENT: &str = "--restore-broadcast-bridge";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BroadcastBridgeMaintenanceAction {
    Install,
    Restore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchAction {
    Maintenance(BroadcastBridgeMaintenanceAction),
    Tray,
}

pub fn try_parse_maintenance_action(argument: &OsStr) -> Option<BroadcastBridgeMaintenanceAction> {
    let argument = argument.to_str()?;
    if argument.eq_ignore_ascii_case(INSTALL_ARGUMENT) {
        Some(BroadcastBridgeMaintenanceAction::Install)
    } else if argument.eq_ignore_ascii_case(RESTORE_ARGUMENT) {
        Some(BroadcastBridgeMaintenanceAction::Restore)
    } else {
        None
    }
}

pub fn dispatch<I>(args: I) -> LaunchAction
where
    I: IntoIterator<Item = OsString>,
{
    let mut args = args.into_iter();
    match (args.next(), args.next()) {
        (Some(argument), None) => try_parse_maintenance_action(&argument)
            .map(LaunchAction::Maintenance)
            .unwrap_or(LaunchAction::Tray),
        _ => LaunchAction::Tray,
    }
}

pub fn dispatch_os_args() -> LaunchAction {
    dispatch(std::env::args_os().skip(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(argument: &str) -> LaunchAction {
        dispatch(vec![OsString::from(argument)])
    }

    #[test]
    fn empty_is_tray() {
        assert_eq!(dispatch(Vec::<OsString>::new()), LaunchAction::Tray);
    }

    #[test]
    fn extra_arguments_are_tray() {
        assert_eq!(
            dispatch(vec![
                OsString::from(INSTALL_ARGUMENT),
                OsString::from("extra"),
            ]),
            LaunchAction::Tray
        );
        assert_eq!(
            dispatch(vec![
                OsString::from("extra"),
                OsString::from(RESTORE_ARGUMENT),
            ]),
            LaunchAction::Tray
        );
    }

    #[test]
    fn recognized_mixed_case_arguments_dispatch() {
        assert_eq!(
            one("--INSTALL-Broadcast-Bridge"),
            LaunchAction::Maintenance(BroadcastBridgeMaintenanceAction::Install)
        );
        assert_eq!(
            one("--restore-BROADCAST-bridge"),
            LaunchAction::Maintenance(BroadcastBridgeMaintenanceAction::Restore)
        );
    }

    #[test]
    fn unknown_or_invalid_argument_is_tray() {
        assert_eq!(one("--install"), LaunchAction::Tray);
        let invalid = OsString::from("\u{0}");
        assert_eq!(dispatch(vec![invalid]), LaunchAction::Tray);
    }
}
