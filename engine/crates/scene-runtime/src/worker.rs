//! Private, length-prefixed protocol. The host grants one site root per child.
use scene_runtime::EngineState;
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

// A disconnected client cannot kill a wedged VM. Sleep between requests and
// sample peak resident memory only while the worker is busy.
fn watchdog() -> SyncSender<()> {
    let (send, events) = sync_channel(0);
    std::thread::spawn(move || {
        while events.recv().is_ok() {
            let start = Instant::now();
            while let Err(RecvTimeoutError::Timeout) =
                events.recv_timeout(Duration::from_millis(50))
            {
                if start.elapsed() >= Duration::from_secs(4) {
                    std::process::exit(124);
                }
                #[cfg(target_os = "macos")]
                unsafe {
                    // Darwin reports ru_maxrss in bytes, including native DOM and paint buffers.
                    let mut usage = std::mem::zeroed();
                    if libc::getrusage(libc::RUSAGE_SELF, &mut usage) == 0
                        && usage.ru_maxrss > 768 * 1024 * 1024
                    {
                        std::process::exit(125);
                    }
                }
            }
        }
    });
    send
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let js = args.next().unwrap_or_default();
    let factory = match js.as_str() {
        "quickjs" => scene_js::make_engine,
        #[cfg(target_os = "macos")]
        "jsc" => scene_js::javascriptcore,
        _ => return Err(io::Error::other("Unknown Scene JavaScript engine")),
    };
    // Frame IDs issued by a previous worker must not resolve after a crash.
    let mut engine = EngineState::with_js(factory, u64::from(std::process::id()) << 32);
    let root = args
        .next()
        .ok_or_else(|| io::Error::other("Missing root"))?;
    let watch = watchdog();
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let mut header = [0; 4];
        if input.read(&mut header[..1])? == 0 {
            return Ok(());
        }
        input.read_exact(&mut header[1..])?;
        let len = u32::from_be_bytes(header) as usize;
        if !(1..=2 * 1024 * 1024).contains(&len) {
            return Err(io::Error::other("Invalid worker request size"));
        }
        let mut body = vec![0; len];
        input.read_exact(&mut body)?;
        let (name, args): (String, Value) = serde_json::from_slice(&body)?;
        watch.send(()).map_err(io::Error::other)?;
        let mut result = if args.get("root").is_some_and(|r| r != &root) {
            json!({"error":"Root outside worker grant","code":"invalid_arguments"})
        } else if args.get("output").is_some() || args["format"] == "iosurface" {
            json!({"error":"Worker supports inline PNG only","code":"unsupported_backend"})
        } else {
            engine.call(&name, &args)
        };
        if matches!(
            name.as_str(),
            "preview_open" | "preview_status" | "tab_fork"
        ) && result["backend"] == "scene"
        {
            result["jsEngine"] = json!(js);
            result["worker"] = json!(true);
        }
        let bytes = serde_json::to_vec(&result)?;
        output.write_all(
            &u32::try_from(bytes.len())
                .map_err(io::Error::other)?
                .to_be_bytes(),
        )?;
        output.write_all(&bytes)?;
        output.flush()?;
        watch.send(()).map_err(io::Error::other)?;
    }
}
