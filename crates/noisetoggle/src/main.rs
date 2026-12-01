#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    if std::env::args_os()
        .skip(1)
        .any(|argument| argument == "--version")
    {
        println!("NoiseToggle {}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }
    use windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR;
    if let Err(error) = run() {
        message(&error.to_string(), MB_ICONERROR);
    }
}

#[cfg(windows)]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    use noisetoggle_config::AppLog;
    use noisetoggle_core::maintenance_action::{LaunchAction, dispatch_os_args};
    use noisetoggle_platform::{
        com::ComApartment,
        instance::SingleInstance,
        known_folders::{KnownFolder, locate},
    };
    use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
    use windows::Win32::UI::Controls::{
        ICC_PROGRESS_CLASS, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx,
    };
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION;

    let _com = ComApartment::initialize(COINIT_APARTMENTTHREADED)?;
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_PROGRESS_CLASS,
        });
    }

    if let LaunchAction::Maintenance(action) = dispatch_os_args() {
        let log = locate(KnownFolder::RoamingAppData)
            .ok()
            .map(|path| AppLog::new(path.join("NoiseToggle").join("NoiseToggle.log")));
        noisetoggle_presentation::maintenance_dialog::run(action, move |report| {
            let result = noisetoggle::maintenance::run_with_progress(action, report);
            if let (Err(error), Some(log)) = (&result, &log) {
                let verb = format!("{action:?}").to_ascii_lowercase();
                log.error(
                    &format!("NVIDIA Broadcast bridge {verb} failed."),
                    Some(&std::io::Error::other(error.clone())),
                );
            }
            result
        })?;
        return Ok(());
    }

    let Some(_instance) = SingleInstance::acquire()? else {
        message("NoiseToggle is already running.", MB_ICONINFORMATION);
        return Ok(());
    };
    noisetoggle::desktop::run()
}

#[cfg(windows)]
fn message(text: &str, style: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_OK, MessageBoxW};
    use windows::core::{PCWSTR, w};
    let wide: Vec<_> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(wide.as_ptr()),
            w!("NoiseToggle"),
            MB_OK | style,
        )
    };
}

#[cfg(not(windows))]
fn main() {
    eprintln!("NoiseToggle requires Windows.");
}
