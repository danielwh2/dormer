//! Include this module in a macOS GPUI 0.3 app linked with libbnk.
use gpui::{App, NativeView, Window};
use std::{ffi::c_void, ptr::NonNull};

#[link(name = "bnk")]
unsafe extern "C" {
    fn bnk_view(tab: *const u8, len: usize) -> u64;
}

/// Attach a detached tab to one GPUI window. Render with `.child(view.clone())`.
///
/// # Safety
/// The tab must be open, detached, and owned by this window. Drop every clone
/// before moving, resizing, handing off or closing the tab through the kit.
pub unsafe fn attach(tab: &str, window: &mut Window, cx: &mut App) -> Result<NativeView, String> {
    let address = unsafe { bnk_view(tab.as_ptr(), tab.len()) };
    let view = NonNull::new(address as *mut c_void).ok_or("Unknown tab or wrong thread")?;
    unsafe { NativeView::new(view, window, cx) }.map_err(|error| error.to_string())
}
