//! Port of the pinned NoiseToggle v0.1.19 `BroadcastController` lookups
//! (`FindBroadcastWindow`, `EnsureAudioPage`, `FindNoiseToggle`, `SafeName`).
//!
//! Typed UI Automation via `windows` 0.61.3 / `Win32_UI_Accessibility`.
//! The Windows caller owns the COM apartment (CoInitializeEx + IUIAutomation
//! creation). Nothing here initializes COM, opens processes or drives other
//! applications; the only page-selection step is the same best-effort Invoke
//! of the "Audio" element that upstream performs. Every property read is
//! best effort: a failing getter yields an empty value, like `SafeName`.

use std::time::Duration;

use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::UIA_PROPERTY_ID;
use windows::Win32::UI::Accessibility::{
    IUIAutomation, IUIAutomationCondition, IUIAutomationElement, IUIAutomationInvokePattern,
    TreeScope_Children, TreeScope_Descendants, UIA_AutomationIdPropertyId,
    UIA_CheckBoxControlTypeId, UIA_ControlTypePropertyId, UIA_InvokePatternId,
    UIA_WindowControlTypeId,
};
use windows::core::{BSTR, Result};

// Constants kept lower-case: comparisons lower-case the haystack (ordinal,
// ignore case) and then do a plain `contains`.
const BROADCAST_TITLE: &str = "nvidia broadcast";
const AUDIO_PAGE: &str = "audio";
const MICROPHONE_TOGGLE_ID: &str = "microphoneNoiseRemoval";
const AUDIO_PAGE_SETTLE: Duration = Duration::from_millis(300);

/// Upstream `SafeName`: best-effort name, empty on failure.
fn name_of(element: &IUIAutomationElement) -> String {
    match unsafe { element.CurrentName() } {
        Ok(name) => name.to_string(),
        Err(_) => String::new(),
    }
}

/// Upstream `Properties.AutomationId.ValueOrDefault ?? ""`.
fn automation_id_of(element: &IUIAutomationElement) -> String {
    match unsafe { element.CurrentAutomationId() } {
        Ok(value) => value.to_string(),
        Err(_) => String::new(),
    }
}

fn contains_ci(haystack: &str, lowered_needle: &str) -> bool {
    haystack.to_lowercase().contains(lowered_needle)
}

fn equals_ci(value: &str, lowered_needle: &str) -> bool {
    value.to_lowercase() == lowered_needle
}

fn property_condition(
    automation: &IUIAutomation,
    property: UIA_PROPERTY_ID,
    value: &VARIANT,
) -> Result<IUIAutomationCondition> {
    unsafe { automation.CreatePropertyCondition(property, value) }
}

fn collect(
    array: &windows::Win32::UI::Accessibility::IUIAutomationElementArray,
) -> Vec<IUIAutomationElement> {
    let mut elements = Vec::new();
    let Ok(length) = (unsafe { array.Length() }) else {
        return elements;
    };
    for index in 0..length {
        if let Ok(element) = unsafe { array.GetElement(index) } {
            elements.push(element);
        }
    }
    elements
}

/// Upstream `root.FindAllDescendants()` with an unspecified condition.
fn all_descendants(
    root: &IUIAutomationElement,
    automation: &IUIAutomation,
) -> Vec<IUIAutomationElement> {
    let Ok(condition) = (unsafe { automation.CreateTrueCondition() }) else {
        return Vec::new();
    };
    match unsafe { root.FindAll(TreeScope_Descendants, &condition) } {
        Ok(array) => collect(&array),
        Err(_) => Vec::new(),
    }
}

/// Upstream `FindBroadcastWindow`: desktop children of control type Window,
/// first whose name contains "NVIDIA Broadcast" (ordinal, ignore case).
pub fn find_broadcast_window(automation: &IUIAutomation) -> Result<Option<IUIAutomationElement>> {
    let desktop = unsafe { automation.GetRootElement() }?;
    let value = VARIANT::from(UIA_WindowControlTypeId.0);
    let condition = property_condition(automation, UIA_ControlTypePropertyId, &value)?;
    let windows = unsafe { desktop.FindAll(TreeScope_Children, &condition) }?;
    for window in collect(&windows) {
        if contains_ci(&name_of(&window), BROADCAST_TITLE) {
            return Ok(Some(window));
        }
    }
    Ok(None)
}

/// Upstream `EnsureAudioPage`: find the "Audio" descendant and invoke it,
/// swallowing every failure (the page may already show the microphone
/// controls), then wait 300 ms before the toggle lookup.
pub fn ensure_audio_page(automation: &IUIAutomation, root: &IUIAutomationElement) {
    let audio = all_descendants(root, automation)
        .into_iter()
        .find(|element| equals_ci(&name_of(element), AUDIO_PAGE));
    if let Some(audio) = audio
        && let Ok(invoke) =
            unsafe { audio.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }
    {
        let _ = unsafe { invoke.Invoke() };
    }
    std::thread::sleep(AUDIO_PAGE_SETTLE);
}

/// Upstream `FindNoiseToggle`: automation id first, then checkbox candidates
/// by name, preferring microphone automation id, then "micro" in the name.
pub fn find_noise_toggle(
    automation: &IUIAutomation,
    root: &IUIAutomationElement,
) -> Result<Option<IUIAutomationElement>> {
    let value = VARIANT::from(BSTR::from(MICROPHONE_TOGGLE_ID));
    let condition = property_condition(automation, UIA_AutomationIdPropertyId, &value)?;
    let matches = unsafe { root.FindAll(TreeScope_Descendants, &condition) }?;
    if let Some(toggle) = collect(&matches).into_iter().next() {
        return Ok(Some(toggle));
    }

    let candidates: Vec<IUIAutomationElement> = all_descendants(root, automation)
        .into_iter()
        .filter(|element| {
            let is_checkbox = unsafe { element.CurrentControlType() }
                .map(|control_type| control_type == UIA_CheckBoxControlTypeId)
                .unwrap_or(false);
            if !is_checkbox {
                return false;
            }
            let name = name_of(element);
            contains_ci(&name, "noise")
                || contains_ci(&name, "background")
                || contains_ci(&name, "removal")
        })
        .collect();

    if let Some(found) = candidates
        .iter()
        .find(|element| contains_ci(&automation_id_of(element), "microphone"))
    {
        return Ok(Some(found.clone()));
    }
    if let Some(found) = candidates
        .iter()
        .find(|element| contains_ci(&name_of(element), "micro"))
    {
        return Ok(Some(found.clone()));
    }
    Ok(candidates.into_iter().next())
}
