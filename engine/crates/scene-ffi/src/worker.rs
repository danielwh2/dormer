//! One sandboxed child per Scene session. Never retry a request after a lost reply.
use serde_json::Value;
use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::time::Duration;

thread_local! {
    static WORKER: RefCell<Option<Worker>> = const { RefCell::new(None) };
}

struct Worker {
    child: Child,
    socket: UnixStream,
}

// The root is supplied by the embedding process, never by a page or tool argument.
// No network, file writes, or access to the host's home directory by default.
const PROFILE: &str = r#"
(version 1)
(deny default)
(import "system.sb")
(allow process-exec (literal (param "WORKER")))
(allow file-read* (literal (param "WORKER")) (subpath (param "ROOT"))
    (subpath "/System") (subpath "/usr/lib") (subpath "/Library/Fonts"))
(allow file-read-metadata)
(allow sysctl-read)
(allow mach-lookup (global-name "com.apple.FontObjectsServer")
    (global-name "com.apple.fonts"))
"#;

impl Worker {
    fn start(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::other("Expected an absolute worker path"));
        }
        let path = path.canonicalize()?;
        let root = match std::env::var_os("DORMER_SCENE_ROOT") {
            Some(root) => {
                let root = Path::new(&root);
                if !root.is_absolute()
                    || !root.is_dir()
                    || root.parent().is_none()
                    || root.canonicalize()? != root
                {
                    return Err(io::Error::other("Expected a scoped absolute Scene root"));
                }
                root.to_owned()
            }
            None => path.clone(), // no site directory granted
        };
        let js = std::env::var_os("DORMER_SCENE_JS").unwrap_or_else(|| "quickjs".into());
        let (socket, peer) = UnixStream::pair()?;
        let timeout = Some(Duration::from_secs(5));
        socket.set_read_timeout(timeout)?;
        socket.set_write_timeout(timeout)?;
        let mut command = Command::new("/usr/bin/sandbox-exec");
        // A host may keep inheritable files open. Sandbox rules cannot revoke them.
        // Only async-signal-safe fcntl runs in the child before exec.
        unsafe {
            let limit = libc::getdtablesize();
            command.pre_exec(move || {
                for fd in 3..limit {
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                }
                Ok(())
            });
        }
        let child = command
            .env_clear()
            .current_dir("/")
            .arg("-D")
            .arg(format!("WORKER={}", path.display()))
            .arg("-D")
            .arg(format!("ROOT={}", root.display()))
            .arg("-p")
            .arg(PROFILE)
            .arg(path)
            .arg(js)
            .arg(root)
            .stdin(OwnedFd::from(peer.try_clone()?))
            .stdout(OwnedFd::from(peer))
            .spawn()?;
        Ok(Self { child, socket })
    }

    fn request(&mut self, name: &str, args: &Value) -> io::Result<Value> {
        let body = serde_json::to_vec(&(name, args))?;
        self.socket.write_all(&(body.len() as u32).to_be_bytes())?;
        self.socket.write_all(&body)?;
        let mut header = [0; 4];
        self.socket.read_exact(&mut header)?;
        let size = u32::from_be_bytes(header) as usize;
        if !(2..=40 * 1024 * 1024).contains(&size) {
            return Err(io::Error::other("Bad worker reply size"));
        }
        let mut reply = vec![0; size];
        self.socket.read_exact(&mut reply)?;
        let reply: Value = serde_json::from_slice(&reply)?;
        if !reply.is_object() {
            return Err(io::Error::other("Expected worker reply object"));
        }
        Ok(reply)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn call(path: &Path, name: &str, args: &Value) -> io::Result<Value> {
    WORKER.with_borrow_mut(|slot| {
        let mut worker = match slot.take() {
            Some(worker) => worker,
            None => Worker::start(path)?,
        };
        let result = worker.request(name, args)?;
        *slot = Some(worker);
        Ok(result)
    })
}
