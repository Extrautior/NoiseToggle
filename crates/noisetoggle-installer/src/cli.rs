//! Command-line parsing for `NoiseToggleSetup`.

use std::ffi::OsString;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Options {
    pub silent: bool,
    pub update: bool,
    pub wait_pid: Option<u32>,
    pub relaunch: bool,
    /// Explicit silent-mode choice for the optional Clip Studio component.
    /// `None` keeps the previous choice (fresh install: checked). Interactive
    /// installs always use the dialog and ignore this value.
    pub clip_studio: Option<bool>,
}

pub const EXIT_INVALID_ARGUMENTS: i32 = 2;

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(argument) = args.next() {
        match argument.to_str() {
            Some("--silent") => options.silent = true,
            Some("--update") => options.update = true,
            Some("--relaunch") => options.relaunch = true,
            Some("--with-clip-studio") => options.clip_studio = Some(true),
            Some("--without-clip-studio") => options.clip_studio = Some(false),
            Some("--wait-pid") => {
                let value = args
                    .next()
                    .ok_or_else(|| "Supply a process id after --wait-pid".to_owned())?;
                let text = value
                    .to_str()
                    .ok_or_else(|| "--wait-pid requires an ASCII process id".to_owned())?;
                options.wait_pid = Some(
                    text.parse()
                        .map_err(|_| format!("Invalid process id after --wait-pid: {text}"))?,
                );
            }
            Some("--help") | Some("-h") | Some("/?") => return Err(help_text()),
            Some(other) => return Err(format!("Unknown NoiseToggle setup argument: {other}")),
            None => return Err("Setup arguments must be valid Unicode".to_owned()),
        }
    }
    Ok(options)
}

pub fn help_text() -> String {
    "NoiseToggle Setup\n\n\
     Usage: NoiseToggleSetup [--silent] [--update] [--wait-pid <pid>] [--relaunch]\n\
     \x20                     [--with-clip-studio | --without-clip-studio]\n\n\
     --silent          Install without prompting (unattended).\n\
     --update          Update only NoiseToggle files; never touches Clip Studio\n\
     \x20                 (legacy or standalone). Equal version is a no-op.\n\
     --wait-pid <pid>  Wait up to 60 s for the given process to exit first.\n\
     --relaunch        Start NoiseToggle after a successful install.\n\
     --with-clip-studio     Silent mode: install the bundled Clip Studio.\n\
     --without-clip-studio  Silent mode: skip the bundled Clip Studio."
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_documented_modes() {
        let options = parse(args(&[
            "--silent",
            "--update",
            "--wait-pid",
            "7",
            "--relaunch",
        ]))
        .unwrap();
        assert!(options.silent);
        assert!(options.update);
        assert_eq!(options.wait_pid, Some(7));
        assert!(options.relaunch);
        assert_eq!(options.clip_studio, None);
    }

    #[test]
    fn parses_explicit_component_choices() {
        assert_eq!(
            parse(args(&["--silent", "--without-clip-studio"]))
                .unwrap()
                .clip_studio,
            Some(false)
        );
        assert_eq!(
            parse(args(&["--silent", "--with-clip-studio"]))
                .unwrap()
                .clip_studio,
            Some(true)
        );
    }

    #[test]
    fn rejects_unknown_and_incomplete_arguments() {
        assert!(parse(args(&["--bogus"])).is_err());
        assert!(parse(args(&["--wait-pid"])).is_err());
        assert!(parse(args(&["--wait-pid", "nope"])).is_err());
        assert!(parse(args(&["--help"])).unwrap_err().contains("Usage"));
    }
}
