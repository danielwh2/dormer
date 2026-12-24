use scene_runtime::EngineState;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::panic::catch_unwind;

thread_local! {
    // Direct calls use the main thread. Streaming sessions pin QuickJS to a dedicated thread.
    static ENGINE: RefCell<EngineState> = RefCell::new(EngineState::new());
    static LAST_RESPONSE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static LAST_ERROR: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn store_error(msg: &str) {
    let _ = LAST_ERROR.try_with(|slot| {
        let Ok(mut b) = slot.try_borrow_mut() else {
            return;
        };
        b.clear();
        b.extend_from_slice(msg.as_bytes());
    });
}

#[no_mangle]
pub extern "C" fn dormer_scene_abi_version() -> u32 {
    1
}

/// Run once. If the output is short, drain it on this thread before the next call.
///
/// # Safety
/// For accepted lengths, non-null inputs must be readable for their specified lengths.
/// A non-null output must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn dormer_scene_call(
    name: *const u8,
    name_len: usize,
    args: *const u8,
    args_len: usize,
    out: *mut u8,
    cap: usize,
) -> u64 {
    let result = catch_unwind(|| {
        LAST_RESPONSE.set(Vec::new());
        LAST_ERROR.set(Vec::new());
        if !(1..=128).contains(&name_len) || args_len > 1024 * 1024 {
            store_error("invalid input length");
            return 0;
        }
        if name.is_null() || (args_len > 0 && args.is_null()) {
            store_error("null input pointer");
            return 0u64;
        }
        let name_bytes = unsafe { std::slice::from_raw_parts(name, name_len) };
        let Ok(op) = std::str::from_utf8(name_bytes) else {
            store_error("invalid utf8 tool name");
            return 0u64;
        };
        let parsed: Value = if args_len == 0 {
            json!({})
        } else {
            let arg_bytes = unsafe { std::slice::from_raw_parts(args, args_len) };
            match serde_json::from_slice(arg_bytes) {
                Ok(v) => v,
                Err(e) => {
                    store_error(&format!("invalid json arguments: {e}"));
                    return 0u64;
                }
            }
        };
        if !parsed.is_object() {
            store_error("expected a JSON object");
            return 0;
        }
        let reply = ENGINE.with_borrow_mut(|engine| engine.call(op, &parsed));
        let encoded = match serde_json::to_vec(&reply) {
            Ok(b) => b,
            Err(e) => {
                store_error(&format!("encode failed: {e}"));
                return 0u64;
            }
        };
        let total = encoded.len();
        if !out.is_null() && cap >= total {
            unsafe {
                std::ptr::copy_nonoverlapping(encoded.as_ptr(), out, total);
            }
        } else {
            LAST_RESPONSE.set(encoded);
        }
        total as u64
    });
    match result {
        Ok(n) => n,
        Err(_) => {
            store_error("panic caught at scene FFI boundary");
            0
        }
    }
}

/// A null or short buffer reports the required size without consuming the response.
///
/// # Safety
/// A non-null output must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn dormer_scene_read(out: *mut u8, cap: usize) -> u64 {
    catch_unwind(|| {
        LAST_RESPONSE.with_borrow_mut(|data| {
            let len = data.len() as u64;
            if !out.is_null() && cap >= data.len() && !data.is_empty() {
                unsafe {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
                }
                *data = Vec::new();
            }
            len
        })
    })
    .unwrap_or(0)
}

/// # Safety
/// Non-null outputs must be writable for `cap` bytes and one aligned `usize` respectively.
#[no_mangle]
pub unsafe extern "C" fn dormer_scene_last_error(out: *mut u8, cap: usize, out_len: *mut usize) {
    let _ = catch_unwind(|| {
        LAST_ERROR.with_borrow(|data| {
            let n = data.len().min(cap);
            if !out.is_null() && n > 0 {
                unsafe {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), out, n);
                }
            }
            if !out_len.is_null() {
                unsafe {
                    *out_len = data.len();
                }
            }
        });
    });
}

/// Render the last committed frame into a private surface for an embedded view.
/// The caller must release the returned create-rule reference once.
///
/// # Safety
/// A non-null key must be readable for len bytes. The stamp points to 64
/// initialized, writable bytes owned by this view. An unchanged frame returns null.
#[cfg(target_os = "macos")]
#[no_mangle]
pub unsafe extern "C" fn dormer_scene_copy_surface(
    key: *const u8,
    len: usize,
    stamp: *mut u8,
) -> *mut core::ffi::c_void {
    catch_unwind(|| {
        if key.is_null() || stamp.is_null() || !(1..=128).contains(&len) {
            return None;
        }
        let id = std::str::from_utf8(unsafe { std::slice::from_raw_parts(key, len) }).ok()?;
        ENGINE.with_borrow(|engine| {
            let frame = engine.current_frame(id)?;
            let hash = frame.content_hash.strip_prefix("blake3:")?.as_bytes();
            let previous = unsafe { std::slice::from_raw_parts_mut(stamp, 64) };
            if hash.len() != previous.len() || previous == hash {
                return None;
            }
            let surface = scene_gpu::render_owned_iosurface(&frame.display_list, &[]).ok()?;
            previous.copy_from_slice(hash);
            Some(surface)
        })
    })
    .ok()
    .flatten()
    .unwrap_or(core::ptr::null_mut())
}

#[cfg(target_os = "macos")]
thread_local! {
    static RECORDING: RefCell<Option<scene_runtime::Recording>> = const { RefCell::new(None) };
}

/// # Safety
/// The key must be readable for len bytes. The host owns one recording per thread.
#[cfg(target_os = "macos")]
#[no_mangle]
pub unsafe extern "C" fn dormer_scene_record_begin(key: *const u8, len: usize, fps: u32) -> bool {
    catch_unwind(|| {
        if key.is_null() || !(1..=128).contains(&len) {
            return false;
        }
        let Ok(id) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(key, len) }) else {
            return false;
        };
        match ENGINE.with_borrow(|engine| engine.recording(id, fps)) {
            Ok(recording) => {
                RECORDING.set(Some(recording));
                true
            }
            Err(message) => {
                store_error(&message);
                false
            }
        }
    })
    .unwrap_or(false)
}

/// Transfer one retained IOSurface to the caller. No public handle is created.
#[cfg(target_os = "macos")]
#[no_mangle]
pub extern "C" fn dormer_scene_record_next() -> *mut core::ffi::c_void {
    let result = catch_unwind(|| {
        RECORDING.with_borrow_mut(|slot| {
            let frame = slot.as_mut().ok_or("No active recording")?.next_frame()?;
            scene_gpu::render_owned_iosurface(&frame.display_list, &[])
        })
    });
    match result {
        Ok(Ok(surface)) => surface,
        Ok(Err(message)) => {
            store_error(&message);
            core::ptr::null_mut()
        }
        Err(_) => {
            store_error("Scene recording failed");
            core::ptr::null_mut()
        }
    }
}

#[cfg(target_os = "macos")]
#[no_mangle]
pub extern "C" fn dormer_scene_record_end() {
    let _ = catch_unwind(|| RECORDING.set(None));
}

/// Claim a handle once on the rendering thread. Caller owns one CFRelease on success.
#[no_mangle]
pub extern "C" fn dormer_scene_take_iosurface(surface_id: u32) -> *mut core::ffi::c_void {
    catch_unwind(|| scene_gpu::take_iosurface_raw(surface_id)).unwrap_or(core::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn call(args: &[u8], out: &mut [u8]) -> u64 {
        let name = b"scene_has_tab";
        unsafe {
            dormer_scene_call(
                name.as_ptr(),
                name.len(),
                args.as_ptr(),
                args.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        }
    }

    fn error_len() -> usize {
        let mut len = 0;
        unsafe {
            dormer_scene_last_error(null_mut(), 0, &mut len);
        }
        len
    }

    #[test]
    fn unwinding_does_not_poison_the_next_call() {
        ENGINE.with_borrow_mut(|_| assert_eq!(call(b"{}", &mut []), 0));
        assert!(error_len() > 0);
        assert_ne!(call(b"{}", &mut []), 0);
        assert_eq!(error_len(), 0);
    }

    #[test]
    fn short_reply_drains_exactly_once_on_calling_thread() {
        let required = call(b"{}", &mut []);
        let mut bytes = [0; 64];
        assert!(required > 1);
        std::thread::spawn(|| assert_eq!(unsafe { dormer_scene_read(null_mut(), 0) }, 0))
            .join()
            .unwrap();
        unsafe {
            assert_eq!(dormer_scene_read(null_mut(), 0), required);
            assert_eq!(dormer_scene_read(bytes.as_mut_ptr(), 1), required);
            assert_eq!(dormer_scene_read(bytes.as_mut_ptr(), bytes.len()), required);
            assert_eq!(dormer_scene_read(bytes.as_mut_ptr(), bytes.len()), 0);
        }
        let reply: Value = serde_json::from_slice(&bytes[..required as usize]).unwrap();
        assert_eq!(reply["present"], false);
    }

    #[test]
    fn calls_replace_pending_responses_and_clear_stale_errors() {
        let mut out = [0; 64];
        assert_ne!(call(b"{}", &mut []), 0);
        assert_eq!(call(b"[", &mut []), 0);
        assert!(error_len() > 0);
        assert_eq!(unsafe { dormer_scene_read(out.as_mut_ptr(), out.len()) }, 0);
        assert_ne!(call(b"{}", &mut []), 0);
        assert_eq!(error_len(), 0);
        assert_ne!(call(b"{}", &mut out), 0);
        assert_eq!(unsafe { dormer_scene_read(out.as_mut_ptr(), out.len()) }, 0);
        assert_eq!(call(b"[]", &mut out), 0);
        assert!(error_len() > 0);
    }

    #[test]
    fn null_or_impossible_inputs_do_not_reach_the_engine() {
        unsafe {
            assert_eq!(dormer_scene_call(null(), 0, null(), 0, null_mut(), 0), 0);
            assert_eq!(
                dormer_scene_call(b"x".as_ptr(), 1, null(), 1, null_mut(), 0),
                0
            );
            assert_eq!(
                dormer_scene_call(b"x".as_ptr(), usize::MAX, null(), 0, null_mut(), 0),
                0
            );
            assert_eq!(
                dormer_scene_call(
                    b"x".as_ptr(),
                    1,
                    b"{}".as_ptr(),
                    1024 * 1024 + 1,
                    null_mut(),
                    0
                ),
                0
            );
        }
        assert!(error_len() > 0);
        assert_ne!(call(b"{}", &mut []), 0);
    }
}
