use std::io;
use std::path::Path;
use std::process::Command;

fn is_broadcast_process_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("NVIDIA Broadcast")
        || name.eq_ignore_ascii_case("NVIDIA Broadcast.exe")
}

/// Starts NVIDIA Broadcast with `--launch-hidden` only when it is not already
/// running and the supplied executable path exists.
///
/// The child inherits the executable's parent directory as its working
/// directory, matching the original bridge behavior. `__COMPAT_LAYER` is
/// removed from the child environment.
pub fn start_hidden_if_missing(executable: &Path) -> io::Result<bool> {
    if !executable.is_file() {
        return Ok(false);
    }

    let processes = crate::processes::list_processes()?;
    if processes
        .iter()
        .any(|name| is_broadcast_process_name(&name.name))
    {
        return Ok(false);
    }

    let working_directory = match executable.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };

    let mut command = Command::new(executable);
    command
        .arg("--launch-hidden")
        .current_dir(working_directory)
        .env_remove("__COMPAT_LAYER");

    command.spawn()?;
    Ok(true)
}
