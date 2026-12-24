use scene_runtime::EngineState;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Mutex, OnceLock};

fn engine() -> &'static Mutex<EngineState> {
    static INSTANCE: OnceLock<Mutex<EngineState>> = OnceLock::new();
    INSTANCE.get_or_init(|| Mutex::new(EngineState::new()))
}

thread_local! {
    static LAST_RESPONSE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static LAST_ERROR: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn store_error(msg: &str) {
    LAST_ERROR.with(|slot| {
        let mut b = slot.borrow_mut();
        b.clear();
        b.extend_from_slice(msg.as_bytes());
    });
}

#[no_mangle]
pub extern "C" fn bnk_scene_abi_version() -> u32 {
    1
}

#[no_mangle]
pub extern "C" fn bnk_scene_call(
    name: *const u8,
    name_len: usize,
    args: *const u8,
    args_len: usize,
    out: *mut u8,
    cap: usize,
) -> u64 {
    let result = catch_unwind(AssertUnwindSafe(|| {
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
        let reply = {
            let Ok(mut guard) = engine().lock() else {
                store_error("scene engine mutex poisoned");
                return 0u64;
            };
            guard.call(op, &parsed)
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
            unsafe { std::ptr::copy_nonoverlapping(encoded.as_ptr(), out, total); }
        } else {
            LAST_RESPONSE.with(|slot| *slot.borrow_mut() = encoded);
        }
        total as u64
    }));
    match result {
        Ok(n) => n,
        Err(_) => {
            store_error("panic caught at scene FFI boundary");
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn bnk_scene_read(out: *mut u8, cap: usize) -> u64 {
    if out.is_null() { return 0; }
    catch_unwind(AssertUnwindSafe(|| {
        LAST_RESPONSE.with(|slot| {
            let data = slot.borrow();
            if cap < data.len() { return data.len() as u64; }
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len()); }
            let len = data.len() as u64;
            drop(data);
            slot.borrow_mut().clear();
            len
        })
    })).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn bnk_scene_last_error(out: *mut u8, cap: usize, out_len: *mut usize) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        LAST_ERROR.with(|slot| {
            let data = slot.borrow();
            let n = data.len().min(cap);
            if !out.is_null() && n > 0 {
                unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), out, n); }
            }
            if !out_len.is_null() {
                unsafe { *out_len = data.len(); }
            }
        });
    }));
}

#[no_mangle]
pub extern "C" fn bnk_scene_take_iosurface(surface_id: u32) -> *mut core::ffi::c_void {
    catch_unwind(AssertUnwindSafe(|| scene_gpu::take_iosurface_raw(surface_id)))
        .unwrap_or(core::ptr::null_mut())
}
