//! Makes sure only one Pebble runs: two would fight over Soloist's data.

use std::fs::{self, File, TryLockError};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(5);

pub struct Instance {
    lock: Option<File>,
    listener: Option<TcpListener>,
}

/// Returns `None` when Pebble already runs; that one is then asked to show
/// its window.
pub fn claim(folder: &Path) -> Option<Instance> {
    let _ = fs::create_dir_all(folder);
    let port_file = folder.join("pebble.port");
    let deadline = Instant::now() + PATIENCE;
    loop {
        // Without a usable lock file, starting unguarded beats not starting.
        let Ok(file) = File::options().create(true).write(true).truncate(false).open(folder.join("pebble.lock")) else {
            return Some(Instance { lock: None, listener: None });
        };
        match file.try_lock() {
            Ok(()) => {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok();
                if let Some(address) = listener.as_ref().and_then(|l| l.local_addr().ok()) {
                    let _ = fs::write(&port_file, address.port().to_string());
                }
                return Some(Instance { lock: Some(file), listener });
            }
            Err(TryLockError::Error(_)) => return Some(Instance { lock: None, listener: None }),
            Err(TryLockError::WouldBlock) => {}
        }
        // The other Pebble may still be starting or just closing.
        if knock(&port_file) || Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn knock(port_file: &Path) -> bool {
    let port = fs::read_to_string(port_file).ok().and_then(|p| p.trim().parse::<u16>().ok());
    port.is_some_and(|port| {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_ok()
    })
}

impl Instance {
    /// Holds the claim until Pebble ends and runs `action` whenever somebody
    /// starts it again.
    pub fn on_second_start(self, action: impl Fn() + Send + 'static) {
        std::thread::spawn(move || {
            let _lock = self.lock;
            for connection in self.listener.iter().flat_map(TcpListener::incoming) {
                if connection.is_ok() {
                    action();
                } else {
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            // Without a listener the lock still has to be held.
            loop {
                std::thread::park();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn a_second_start_wakes_the_first() {
        let folder = std::env::temp_dir().join(format!("pebble-instance-{}", std::process::id()));
        let first = claim(&folder).expect("nothing else runs here");
        assert!(first.lock.is_some());
        let (sender, woken) = channel();
        first.on_second_start(move || {
            let _ = sender.send(());
        });
        assert!(claim(&folder).is_none());
        assert!(woken.recv_timeout(Duration::from_secs(5)).is_ok());
    }
}
