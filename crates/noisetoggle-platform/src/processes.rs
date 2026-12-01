use std::collections::{HashMap, HashSet};
use std::io;
use std::mem::size_of;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetForegroundWindow, GetWindow, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::BOOL;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessChoice {
    pub process_name: String,
    pub window_title: String,
}

impl std::fmt::Display for ProcessChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} - {}", self.process_name, self.window_title)
    }
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn normalize_process_name(name: &str) -> String {
    let name = name.trim();
    if name.to_ascii_lowercase().ends_with(".exe") {
        name[..name.len() - 4].trim().to_string()
    } else {
        name.to_string()
    }
}

// Snapshot order is preserved verbatim; the handle is closed on every path.
fn snapshot_entries() -> io::Result<Vec<(u32, u32, String)>> {
    let snapshot =
        unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.map_err(io::Error::other)?;
    let mut entries = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok() {
        loop {
            entries.push((
                entry.th32ProcessID,
                entry.th32ParentProcessID,
                wide_to_string(&entry.szExeFile),
            ));
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            if unsafe { Process32NextW(snapshot, &mut entry) }.is_err() {
                break;
            }
        }
    }
    let _ = unsafe { CloseHandle(snapshot) };
    Ok(entries)
}

pub fn list_processes() -> io::Result<Vec<ProcessInfo>> {
    Ok(snapshot_entries()?
        .into_iter()
        .map(|(pid, parent_pid, name)| ProcessInfo {
            pid,
            parent_pid,
            name: normalize_process_name(&name),
        })
        .collect())
}

fn tree_from_entries(root: u32, entries: &[(u32, u32)]) -> HashSet<u32> {
    let mut result = HashSet::from([root]);
    let mut added = true;
    while added {
        added = false;
        for &(pid, parent) in entries {
            if result.contains(&parent) && result.insert(pid) {
                added = true;
            }
        }
    }
    result
}

pub fn process_tree(root_pid: u32) -> HashSet<u32> {
    let entries: Vec<(u32, u32)> = snapshot_entries()
        .map(|list| {
            list.into_iter()
                .map(|(pid, parent, _)| (pid, parent))
                .collect()
        })
        .unwrap_or_default();
    tree_from_entries(root_pid, &entries)
}

pub fn foreground_process() -> u32 {
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(foreground, Some(&mut pid));
        pid
    }
}

unsafe extern "system" fn enum_windows(hwnd: HWND, lparam: LPARAM) -> BOOL {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER)
            && !owner.0.is_null()
        {
            return BOOL(1);
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return BOOL(1);
        }
        let mut buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        if title.trim().is_empty() {
            return BOOL(1);
        }
        let titles = &mut *(lparam.0 as *mut HashMap<u32, String>);
        titles.entry(pid).or_insert(title);
    }
    BOOL(1)
}

// First visible, unowned, titled top-level window per PID in Z-order,
// mirroring the main-window title used by the original picker.
fn window_titles() -> HashMap<u32, String> {
    let mut titles = HashMap::new();
    unsafe {
        let _ = EnumWindows(
            Some(enum_windows),
            LPARAM(&mut titles as *mut HashMap<u32, String> as isize),
        );
    }
    titles
}

pub fn running_process_choices() -> io::Result<Vec<ProcessChoice>> {
    let titles = window_titles();
    let mut seen = HashSet::new();
    let mut choices = Vec::new();
    for process in list_processes()? {
        let Some(title) = titles.get(&process.pid) else {
            continue;
        };
        if !seen.insert(process.name.to_ascii_lowercase()) {
            continue;
        }
        choices.push(ProcessChoice {
            process_name: process.name,
            window_title: title.clone(),
        });
    }
    choices.sort_by(|a, b| {
        a.process_name
            .to_ascii_lowercase()
            .cmp(&b.process_name.to_ascii_lowercase())
    });
    Ok(choices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_is_transitive_rooted_and_cycle_safe() {
        let entries = [(10, 1), (11, 10), (12, 11), (20, 1), (11, 10), (10, 12)];
        assert_eq!(tree_from_entries(10, &entries), HashSet::from([10, 11, 12]));
        assert_eq!(tree_from_entries(20, &entries), HashSet::from([20]));
        assert_eq!(tree_from_entries(99, &entries), HashSet::from([99]));
    }
}
