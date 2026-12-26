#[cfg(target_os = "macos")]
mod worker;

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
        let local = || ENGINE.with_borrow_mut(|engine| engine.call(op, &parsed));
        #[cfg(not(target_os = "macos"))]
        let reply = local();
        #[cfg(target_os = "macos")]
        let reply = match std::env::var_os("DORMER_SCENE_WORKER") {
            Some(path) if op != "scene_can_open" => {
                match worker::call(path.as_ref(), op, &parsed) {
                    Ok(reply) => reply,
                    Err(e) => {
                        store_error(&format!("Scene worker lost: {e}"));
                        return 0;
                    }
                }
            }
            _ => local(),
        };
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

/// Script and layout stay in order on the owning thread. Finished frames are immutable,
/// so several paint at once while the encoder works on earlier ones.
#[cfg(target_os = "macos")]
mod recorder {
    use super::{store_error, ENGINE};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::panic::catch_unwind;
    use std::sync::Arc;
    use std::thread::{self, JoinHandle};

    const PAINTERS: usize = 4;
    const MAX_BYTES: usize = 256 * 1024 * 1024;

    struct Surface(*mut core::ffi::c_void);
    // One owner at a time. IOSurface reference counting is thread safe.
    unsafe impl Send for Surface {}

    impl Drop for Surface {
        fn drop(&mut self) {
            extern "C" {
                fn CFRelease(value: *mut core::ffi::c_void);
            }
            unsafe { CFRelease(self.0) }
        }
    }

    struct Recorder {
        recording: scene_runtime::Recording,
        left: u32,
        painting: VecDeque<JoinHandle<Result<Surface, String>>>,
    }

    impl Recorder {
        fn next(&mut self) -> Result<Surface, String> {
            let mut limit = PAINTERS;
            while self.left > 0 && self.painting.len() < limit {
                let list = match self.recording.next_frame() {
                    Ok(frame) => Ok(Arc::clone(&frame.display_list)),
                    // Script cannot continue. Frames already painting still come first.
                    Err(message) => {
                        self.left = 1;
                        Err(message)
                    }
                };
                self.left -= 1;
                if let Ok(list) = &list {
                    let view = list.viewport;
                    let bytes = (view.width * view.height * view.dpr * view.dpr * 4.0) as usize;
                    limit = (MAX_BYTES / bytes.max(1)).clamp(1, PAINTERS);
                }
                self.painting.push_back(
                    thread::Builder::new()
                        .name("dormer.paint".into())
                        .spawn(move || scene_gpu::render_owned_iosurface(&*list?, &[]).map(Surface))
                        .map_err(|_| "Cannot start a paint thread")?,
                );
            }
            self.painting
                .pop_front()
                .ok_or("No frames left")?
                .join()
                .map_err(|_| "Scene painting failed")?
        }
    }

    impl Drop for Recorder {
        fn drop(&mut self) {
            for paint in self.painting.drain(..) {
                let _ = paint.join();
            }
        }
    }

    thread_local! {
        static RECORDER: RefCell<Option<Recorder>> = const { RefCell::new(None) };
    }

    /// # Safety
    /// The key must be readable for len bytes. The host owns one recording per thread.
    #[no_mangle]
    pub unsafe extern "C" fn dormer_scene_record_begin(
        key: *const u8,
        len: usize,
        fps: u32,
        frames: u32,
    ) -> bool {
        catch_unwind(|| {
            if key.is_null() || !(1..=128).contains(&len) {
                return false;
            }
            let Ok(id) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(key, len) })
            else {
                return false;
            };
            match ENGINE.with_borrow(|engine| engine.recording(id, fps)) {
                Ok(recording) => {
                    RECORDER.set(Some(Recorder {
                        recording,
                        left: frames,
                        painting: VecDeque::new(),
                    }));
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
    #[no_mangle]
    pub extern "C" fn dormer_scene_record_next() -> *mut core::ffi::c_void {
        let result = catch_unwind(|| {
            RECORDER.with_borrow_mut(|slot| slot.as_mut().ok_or("No active recording")?.next())
        });
        match result {
            Ok(Ok(surface)) => std::mem::ManuallyDrop::new(surface).0,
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

    #[no_mangle]
    pub extern "C" fn dormer_scene_record_end() {
        let _ = catch_unwind(|| RECORDER.set(None));
    }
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

    #[cfg(target_os = "macos")]
    #[test]
    fn parallel_painting_keeps_order_pixels_and_errors() {
        use recorder::*;
        extern "C" {
            fn IOSurfaceLock(s: *mut core::ffi::c_void, options: u32, seed: *mut u32) -> i32;
            fn IOSurfaceUnlock(s: *mut core::ffi::c_void, options: u32, seed: *mut u32) -> i32;
            fn IOSurfaceGetBaseAddress(s: *mut core::ffi::c_void) -> *const u8;
            fn IOSurfaceGetAllocSize(s: *mut core::ffi::c_void) -> usize;
            fn CFRelease(s: *mut core::ffi::c_void);
        }
        // Copy the pixels, then release the surface.
        let pixels = |s: *mut core::ffi::c_void| unsafe {
            assert!(!s.is_null());
            assert_eq!(IOSurfaceLock(s, 1, null_mut()), 0);
            let bytes =
                std::slice::from_raw_parts(IOSurfaceGetBaseAddress(s), IOSurfaceGetAllocSize(s))
                    .to_vec();
            IOSurfaceUnlock(s, 1, null_mut());
            CFRelease(s);
            bytes
        };
        let call = |name: &str, args: Value| {
            let out = ENGINE.with_borrow_mut(|e| e.call(name, &args));
            assert!(out.get("error").is_none(), "{out}");
        };
        call(
            "preview_open",
            json!({"url":"about:blank","clock":"manual","width":160,"height":90}),
        );
        call(
            "preview_evaluate",
            json!({"expression":"let n=0;const f=()=>{document.body.innerHTML='<p>Frame '+(++n)+'</p>';if(n===9)crypto.getRandomValues(new Uint8Array(1));requestAnimationFrame(f)};requestAnimationFrame(f)"}),
        );
        let begin =
            |frames| unsafe { dormer_scene_record_begin(b"default".as_ptr(), 7, 60, frames) };
        let mut serial = ENGINE.with_borrow(|e| e.recording("default", 60)).unwrap();
        assert!(begin(20));
        let mut seen = std::collections::HashSet::new();
        for _ in 0..9 {
            let list = serial.next_frame().unwrap().display_list.clone();
            let expected = pixels(scene_gpu::render_owned_iosurface(&list, &[]).unwrap());
            assert!(pixels(dormer_scene_record_next()) == expected);
            assert!(seen.insert(expected));
        }
        // The script fails on frame 10. Every earlier frame was still delivered.
        assert!(dormer_scene_record_next().is_null());
        assert!(error_len() > 0);
        assert!(dormer_scene_record_next().is_null());
        // Stop with frames still painting, then record exactly as many as requested.
        assert!(begin(20));
        pixels(dormer_scene_record_next());
        dormer_scene_record_end();
        assert!(begin(2));
        pixels(dormer_scene_record_next());
        pixels(dormer_scene_record_next());
        assert!(dormer_scene_record_next().is_null());
        dormer_scene_record_end();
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
