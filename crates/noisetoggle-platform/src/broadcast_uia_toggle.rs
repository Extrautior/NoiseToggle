use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{
    IUIAutomationElement, IUIAutomationInvokePattern, IUIAutomationTogglePattern,
    ToggleState_Off as TOGGLE_STATE_OFF, ToggleState_On as TOGGLE_STATE_ON, UIA_InvokePatternId,
    UIA_TogglePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, mouse_event,
};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SetCursorPos, ShowWindow};
use windows::core::Error as WinError;

const RETRY_DELAY: Duration = Duration::from_millis(600);
const CANCELLATION_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Cooperative cancellation shared with a blocking UI Automation task.
#[derive(Clone, Debug)]
pub struct BroadcastCancellation {
    cancelled: Arc<AtomicBool>,
}

/// Cancels its associated blocking work when the owning caller future is
/// dropped. The guard is deliberately not cloneable.
#[must_use = "keep the cancellation guard alive for the caller future"]
#[derive(Debug)]
pub struct BroadcastCancellationGuard {
    cancelled: Arc<AtomicBool>,
}

impl BroadcastCancellation {
    pub fn new() -> (Self, BroadcastCancellationGuard) {
        let cancelled = Arc::new(AtomicBool::new(false));
        (
            Self {
                cancelled: Arc::clone(&cancelled),
            },
            BroadcastCancellationGuard { cancelled },
        )
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl Drop for BroadcastCancellationGuard {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

#[derive(Debug)]
pub enum BroadcastToggleError {
    Ui(WinError),
    Unverified,
    Unchanged,
    InvalidPosition,
    Cancelled,
}

impl From<WinError> for BroadcastToggleError {
    fn from(err: WinError) -> Self {
        Self::Ui(err)
    }
}

impl std::fmt::Display for BroadcastToggleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ui(error) => formatter.write_str(&error.message()),
            Self::Unverified => formatter.write_str("Found the NVIDIA Broadcast noise-removal control, but Windows UI Automation could not verify its live state."),
            Self::Unchanged => formatter.write_str("Found the NVIDIA Broadcast noise-removal control, but Windows UI Automation could not change its state."),
            Self::InvalidPosition => formatter.write_str("The NVIDIA Broadcast noise-removal control was found, but its screen position was invalid."),
            Self::Cancelled => formatter.write_str("NVIDIA Broadcast UI automation was cancelled."),
        }
    }
}

fn is_cancelled(cancellation: Option<&BroadcastCancellation>) -> bool {
    cancellation.is_some_and(BroadcastCancellation::is_cancelled)
}

fn wait_after_action(
    cancellation: Option<&BroadcastCancellation>,
) -> Result<(), BroadcastToggleError> {
    let Some(cancellation) = cancellation else {
        thread::sleep(RETRY_DELAY);
        return Ok(());
    };

    let deadline = Instant::now() + RETRY_DELAY;
    loop {
        if cancellation.is_cancelled() {
            return Err(BroadcastToggleError::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(());
        }
        thread::sleep((deadline - now).min(CANCELLATION_POLL_INTERVAL));
    }
}

fn toggle_pattern(element: &IUIAutomationElement) -> Option<IUIAutomationTogglePattern> {
    unsafe { element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) }.ok()
}

fn toggle_is_on(pattern: &IUIAutomationTogglePattern) -> Option<bool> {
    match unsafe { pattern.CurrentToggleState() }.ok()? {
        TOGGLE_STATE_ON => Some(true),
        TOGGLE_STATE_OFF => Some(false),
        _ => None,
    }
}

pub fn toggle_element_to_state(
    toggle: &IUIAutomationElement,
    enabled: bool,
) -> Result<(), BroadcastToggleError> {
    toggle_element_to_state_inner(toggle, enabled, None)
}

/// Cancellation-aware `toggle_element_to_state`. A cancellation observed
/// before any pattern action prevents that action. Cancellation during a
/// retry delay stops before the next fallback or verification step.
pub fn toggle_element_to_state_with_cancellation(
    toggle: &IUIAutomationElement,
    enabled: bool,
    cancellation: &BroadcastCancellation,
) -> Result<(), BroadcastToggleError> {
    toggle_element_to_state_inner(toggle, enabled, Some(cancellation))
}

fn toggle_element_to_state_inner(
    toggle: &IUIAutomationElement,
    enabled: bool,
    cancellation: Option<&BroadcastCancellation>,
) -> Result<(), BroadcastToggleError> {
    if is_cancelled(cancellation) {
        return Err(BroadcastToggleError::Cancelled);
    }
    let mut pattern = toggle_pattern(toggle);
    if let Some(active) = &pattern {
        if toggle_is_on(active).is_some_and(|on| on != enabled) {
            if is_cancelled(cancellation) {
                return Err(BroadcastToggleError::Cancelled);
            }
            unsafe { active.Toggle()? };
            wait_after_action(cancellation)?;
        }
        if is_cancelled(cancellation) {
            return Err(BroadcastToggleError::Cancelled);
        }
        if toggle_is_on(active) == Some(enabled) {
            return Ok(());
        }
    }

    if let Ok(invoke) =
        unsafe { toggle.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }
    {
        if is_cancelled(cancellation) {
            return Err(BroadcastToggleError::Cancelled);
        }
        unsafe { invoke.Invoke()? };
        wait_after_action(cancellation)?;
        if is_cancelled(cancellation) {
            return Err(BroadcastToggleError::Cancelled);
        }
        pattern = toggle_pattern(toggle);
        if let Some(active) = &pattern
            && toggle_is_on(active) == Some(enabled)
        {
            return Ok(());
        }
    }

    if is_cancelled(cancellation) {
        return Err(BroadcastToggleError::Cancelled);
    }
    click_element_center_inner(toggle, cancellation)?;
    wait_after_action(cancellation)?;
    if is_cancelled(cancellation) {
        return Err(BroadcastToggleError::Cancelled);
    }

    pattern = toggle_pattern(toggle);
    let Some(active) = pattern else {
        return Err(BroadcastToggleError::Unverified);
    };

    match toggle_is_on(&active) {
        Some(on) if on == enabled => Ok(()),
        Some(_) => Err(BroadcastToggleError::Unchanged),
        None => Err(BroadcastToggleError::Unverified),
    }
}

pub fn click_element_center(element: &IUIAutomationElement) -> Result<(), BroadcastToggleError> {
    click_element_center_inner(element, None)
}

fn click_element_center_inner(
    element: &IUIAutomationElement,
    cancellation: Option<&BroadcastCancellation>,
) -> Result<(), BroadcastToggleError> {
    if is_cancelled(cancellation) {
        return Err(BroadcastToggleError::Cancelled);
    }
    let rectangle = unsafe { element.CurrentBoundingRectangle() }.unwrap_or_default();
    let x = ((f64::from(rectangle.left) + f64::from(rectangle.right)) / 2.0) as i32;
    let y = ((f64::from(rectangle.top) + f64::from(rectangle.bottom)) / 2.0) as i32;

    if x <= 0 || y <= 0 {
        return Err(BroadcastToggleError::InvalidPosition);
    }

    if is_cancelled(cancellation) {
        return Err(BroadcastToggleError::Cancelled);
    }
    unsafe {
        SetCursorPos(x, y)?;
        mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
        mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
    }
    Ok(())
}

pub fn hide_window(window_handle: HWND) {
    if window_handle.0.is_null() {
        return;
    }

    unsafe {
        let _ = ShowWindow(window_handle, SW_HIDE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_guard_signals_existing_clones_when_dropped() {
        let (cancellation, guard) = BroadcastCancellation::new();
        let blocking_copy = cancellation.clone();

        assert!(!cancellation.is_cancelled());
        assert!(!blocking_copy.is_cancelled());

        drop(guard);

        assert!(cancellation.is_cancelled());
        assert!(blocking_copy.is_cancelled());
    }
}
