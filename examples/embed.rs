//! The application must issue calls on the AppKit main thread.
use std::{ffi::c_void, ptr::NonNull};

#[link(name = "dormer")]
unsafe extern "C" {
    fn blood_thread_enter() -> i32;
    fn blood_thread_leave();
    fn dormer_call(name: *const u8, len: usize, args: *const u8, size: usize,
                   out: *mut u8, capacity: usize) -> u64;
    fn dormer_read(out: *mut u8, capacity: usize) -> u64;
    fn dormer_view(tab: *const u8, len: usize) -> u64;
}

pub fn call(name: &str, json: &str) -> Result<String, &'static str> {
    let mut out = vec![0; 4096];
    let n = unsafe { dormer_call(name.as_ptr(), name.len(), json.as_ptr(), json.len(),
                                 out.as_mut_ptr(), out.len()) } as usize;
    if n == 0 { return Err("Blood trap"); }
    if n > out.len() {
        out.resize(n, 0);
        if unsafe { dormer_read(out.as_mut_ptr(), n) } as usize != n { return Err("expired response"); }
    }
    out.truncate(n);
    String::from_utf8(out).map_err(|_| "invalid UTF-8")
}

/// Borrowed until preview_close. Detach the native child before closing its tab.
pub fn native_view(tab: &str) -> Option<NonNull<c_void>> {
    NonNull::new(unsafe { dormer_view(tab.as_ptr(), tab.len()) } as *mut c_void)
}

fn main() {
    let url = std::env::args().nth(1).expect("pass an HTTP URL");
    assert!(!url.contains(['"', '\\']) && !url.chars().any(char::is_control));
    assert_eq!(unsafe { blood_thread_enter() }, 0);
    let args = format!(r#"{{"url":"{url}","lockOrigin":true}}"#);
    println!("{}", call("preview_open", &args).unwrap());
    let _view = native_view("default").expect("tab open");
    // In a GPUI window, use the SDK gpui.rs attach helper for this tab.
    println!("{}", call("preview_close", "{}").unwrap());
    assert!(native_view("default").is_none());
    unsafe { blood_thread_leave() };
}
