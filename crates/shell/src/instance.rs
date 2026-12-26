//! `app.requestSingleInstanceLock()`: a lock file, and a socket on which later runs of the app
//! leave a message before they end.

use crate::main_process::MainHandle;
use std::fs::File;
use std::path::{Path, PathBuf};

/// Held until dropped or the process ends.
pub struct Lock {
    _file: File,
}

/// Takes the lock of the app whose data is in `dir`, or hands `message` to the run that has it.
pub fn lock(dir: &Path, message: &str, main: MainHandle) -> Option<Lock> {
    let file = File::options().create(true).append(true).open(dir.join("SingletonLock"));
    let socket = socket(dir);
    match file {
        Ok(f) if f.try_lock().is_ok() => {
            listen(&socket, main);
            Some(Lock { _file: f })
        }
        Ok(_) => {
            tell(&socket, message);
            None
        }
        Err(e) => {
            eprintln!("newww: single instance lock: {e}");
            None
        }
    }
}

/// In the folder itself, unless that makes the path longer than sockets allow.
fn socket(dir: &Path) -> PathBuf {
    let near = dir.join("SingletonSocket");
    if near.as_os_str().len() < 100 {
        return near;
    }
    let hash = dir.as_os_str().as_encoded_bytes().iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    let run = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
    run.join(format!("newww-{hash:016x}"))
}

#[cfg(unix)]
fn listen(socket: &Path, main: MainHandle) {
    use std::io::Read;
    // Left behind by a run that ended.
    let _ = std::fs::remove_file(socket);
    let listener = match std::os::unix::net::UnixListener::bind(socket) {
        Ok(l) => l,
        Err(e) => return eprintln!("newww: single instance lock: {e}"),
    };
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let mut message = String::new();
            // Another app of the same user could connect; it can do no more than start the app twice.
            if s.take(1 << 20).read_to_string(&mut message).is_ok() {
                main.emit(0, "second-instance", vec![message.into()]);
            }
        }
    });
}
#[cfg(unix)]
fn tell(socket: &Path, message: &str) {
    use std::io::Write;
    let sent = std::os::unix::net::UnixStream::connect(socket).and_then(|mut s| s.write_all(message.as_bytes()));
    if let Err(e) = sent {
        eprintln!("newww: cannot reach the running app: {e}");
    }
}
#[cfg(not(unix))]
fn listen(_: &Path, _: MainHandle) {}
#[cfg(not(unix))]
fn tell(_: &Path, _: &str) {}
