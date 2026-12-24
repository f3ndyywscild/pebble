//! Downloads Spotify Soloist and keeps it running while Pebble is open.

use crate::outputs::Choice;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Cursor, ErrorKind, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use win32job::Job;

pub const DEVICE_NAME: &str = "Pebble";
const DOWNLOAD_URL: &str = "https://soloist-builds.spotifycdn.com/soloist_release_windows_x86_64.zip";
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const LARGEST_DOWNLOAD: u64 = 200 * 1024 * 1024;
const LARGEST_PROGRAM: u64 = 500 * 1024 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Soloist builds stop working 90 days after they were made.
const EXIT_EXPIRED: i32 = 10;
const MAX_QUICK_EXITS: u32 = 5;
const QUICK_EXIT: Duration = Duration::from_secs(30);
const UPDATE_RETRY: Duration = Duration::from_secs(60);
const SETUP_CHECK: Duration = Duration::from_millis(500);
const DELETE_PATIENCE: Duration = Duration::from_secs(3);

/// What Soloist logs when Spotify does not accept the user's key.
const KEY_REFUSED: &str = "login failed while API key is configured";

pub enum Notice {
    /// Something Pebble is still working on; empty once it is solved.
    Problem(String),
    KeyRefused,
}

pub struct Engine {
    folder: PathBuf,
    /// Held while the program or key is replaced, so nothing starts meanwhile.
    setup: Mutex<()>,
    child: Mutex<Option<Child>>,
    stopped_for_setup: AtomicBool,
    output: Arc<Choice>,
}

impl Engine {
    pub fn new(root: &Path, output: Arc<Choice>) -> Self {
        Engine {
            folder: root.join("soloist"),
            setup: Mutex::default(),
            child: Mutex::default(),
            stopped_for_setup: AtomicBool::new(false),
            output,
        }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.folder.join("data")
    }

    fn exe(&self) -> PathBuf {
        self.folder.join("soloist.exe")
    }

    /// True once Soloist is downloaded and has been given a key.
    pub fn is_ready(&self) -> bool {
        self.exe().is_file() && self.folder.join("key-saved").is_file()
    }

    pub fn is_paired(&self) -> bool {
        self.folder.join("paired").is_file()
    }

    pub fn mark_paired(&self) {
        let _ = fs::write(self.folder.join("paired"), "");
    }

    /// Installs the current Soloist and gives it this key. A running Soloist
    /// is stopped first; `run` starts it again afterwards.
    pub fn set_up(&self, key: &str) -> Result<(), String> {
        let _setup = self.setup.lock().unwrap();
        self.stop();
        self.install()?;
        self.save_key(key)
    }

    /// Stops Soloist and deletes everything it has: its key, its sign-in and
    /// the songs it keeps. `run` goes on after the next `set_up`.
    pub fn forget(&self) -> Result<(), String> {
        let _setup = self.setup.lock().unwrap();
        self.stop();
        let deadline = Instant::now() + DELETE_PATIENCE;
        loop {
            match fs::remove_dir_all(&self.folder) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
                Err(e) if Instant::now() > deadline => return Err(format!("Could not delete Soloist's data: {e}")),
                // Windows, or a virus scanner, may still hold a file.
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    /// Lets a running Soloist start again, which is how it learns of a new
    /// sound output.
    pub fn restart(&self) {
        let _setup = self.setup.lock().unwrap();
        self.stop();
    }

    fn stop(&self) {
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            self.stopped_for_setup.store(true, SeqCst);
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn install(&self) -> Result<(), String> {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(DOWNLOAD_TIMEOUT)).build().into();
        let archive = agent
            .get(DOWNLOAD_URL)
            .call()
            .and_then(|mut r| r.body_mut().with_config().limit(LARGEST_DOWNLOAD).read_to_vec())
            .map_err(|e| format!("Could not download Soloist: {e}"))?;

        fs::create_dir_all(self.data_dir()).map_err(|e| format!("Could not create a folder: {e}"))?;
        let fresh = self.folder.join("soloist-new.exe");
        let result = unpack(&archive, &fresh)
            .and_then(|()| check_signature(&fresh))
            .and_then(|()| fs::rename(&fresh, self.exe()).map_err(|e| format!("Could not install Soloist: {e}")));
        if result.is_err() {
            let _ = fs::remove_file(&fresh);
        }
        result
    }

    /// Hands the key to Soloist, which stores it. Pebble keeps no copy.
    fn save_key(&self, key: &str) -> Result<(), String> {
        let mut child = Command::new(self.exe())
            .arg("setup-api-key")
            .arg("--data-dir")
            .arg(self.data_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Could not start Soloist: {e}"))?;
        if let Some(mut input) = child.stdin.take() {
            let _ = writeln!(input, "{key}");
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("Soloist did not accept the key. Copy it again.".into());
        }
        fs::write(self.folder.join("key-saved"), "").map_err(|e| format!("Could not save: {e}"))
    }

    /// Runs Soloist until Pebble closes, restarting it when it stops.
    /// Returns only when it keeps failing.
    pub fn run(&self, report: impl Fn(Notice)) -> String {
        let job = match kill_on_close_job() {
            Ok(job) => job,
            Err(e) => return format!("Could not prepare Soloist: {e}"),
        };
        let mut quick_exits = 0;
        while quick_exits < MAX_QUICK_EXITS {
            // After signing out there is nothing to run until the next setup.
            while !self.is_ready() {
                std::thread::sleep(SETUP_CHECK);
            }
            let started = Instant::now();
            let code = self.run_once(&job, &report);
            if self.stopped_for_setup.swap(false, SeqCst) {
                quick_exits = 0;
                continue;
            }
            if code == Some(EXIT_EXPIRED) {
                // Often just a missing connection, so keep trying.
                while let Err(e) = self.update() {
                    report(Notice::Problem(format!("Soloist needs an update. {e}")));
                    std::thread::sleep(UPDATE_RETRY);
                }
                report(Notice::Problem(String::new()));
                quick_exits += 1;
                continue;
            }
            quick_exits = if started.elapsed() < QUICK_EXIT { quick_exits + 1 } else { 0 };
            std::thread::sleep(Duration::from_secs(2 * u64::from(quick_exits)));
        }
        "Soloist keeps stopping. Restart Pebble to try again.".into()
    }

    fn update(&self) -> Result<(), String> {
        let _setup = self.setup.lock().unwrap();
        // Signed out while waiting to try again.
        if !self.is_ready() {
            return Ok(());
        }
        self.install()
    }

    /// Starts Soloist, follows its log until it ends and returns its exit code.
    fn run_once(&self, job: &Job, report: &impl Fn(Notice)) -> Option<i32> {
        let output = {
            let _setup = self.setup.lock().unwrap();
            let mut child = self.spawn(job).ok()?;
            let output = child.stdout.take();
            *self.child.lock().unwrap() = Some(child);
            output
        };
        if let Some(output) = output {
            watch_log(output, || {
                // Pairing has to be done again with the next key.
                let _ = fs::remove_file(self.folder.join("paired"));
                report(Notice::KeyRefused);
            });
        }
        let mut child = self.child.lock().unwrap();
        let code = child.as_mut().and_then(|c| c.wait().ok()).and_then(|status| status.code());
        *child = None;
        code
    }

    fn spawn(&self, job: &Job) -> std::io::Result<Child> {
        // Left over after a crash, these would point at a port that is not ours.
        let _ = fs::remove_file(self.data_dir().join("ws.addr"));
        let _ = fs::remove_file(self.data_dir().join("ws.port"));
        let mut child = Command::new(self.exe())
            .args(["--device-name", DEVICE_NAME, "--integrator-name", "pebble"])
            .args(["--ws", "127.0.0.1:0", "--cache-size", "256"])
            .arg("--data-dir")
            .arg(self.data_dir())
            .arg("--cache-dir")
            .arg(self.folder.join("cache"))
            .args(self.output.device().map(|(id, _)| ["--audio-device".to_owned(), id]).into_iter().flatten())
            // Until pairing worked, the full log is needed to notice a bad key.
            .args((!self.is_paired()).then_some("--verbose"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(File::create(self.folder.join("soloist.log")).map_or_else(|_| Stdio::null(), Stdio::from))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        if let Err(e) = job.assign_process(child.as_raw_handle() as isize) {
            let _ = child.kill();
            return Err(std::io::Error::other(e.to_string()));
        }
        Ok(child)
    }
}

/// Reads the log to its end, keeping none of it.
fn watch_log(output: impl Read, on_key_refused: impl Fn()) {
    let mut reader = BufReader::new(output);
    let mut line = Vec::new();
    while matches!(reader.read_until(b'\n', &mut line), Ok(n) if n > 0) {
        if String::from_utf8_lossy(&line).contains(KEY_REFUSED) {
            on_key_refused();
        }
        line.clear();
    }
}

/// Windows ends every process in this job when Pebble exits, even in a crash.
fn kill_on_close_job() -> Result<Job, win32job::JobError> {
    let job = Job::create()?;
    let mut info = job.query_extended_limit_info()?;
    info.limit_kill_on_job_close();
    job.set_extended_limit_info(&info)?;
    Ok(job)
}

fn unpack(archive: &[u8], target: &Path) -> Result<(), String> {
    let broken = |e: &dyn std::fmt::Display| format!("The Soloist download is damaged: {e}");
    let mut zip = zip::ZipArchive::new(Cursor::new(archive)).map_err(|e| broken(&e))?;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(|e| broken(&e))?;
        // Only the program is taken, and never to a path chosen by the archive.
        let is_program = entry.name().map_err(|e| broken(&e))?.rsplit(['/', '\\']).next() == Some("soloist.exe");
        if is_program {
            let mut file = File::create(target).map_err(|e| broken(&e))?;
            // A program that was cut off here fails the check of its signature.
            std::io::copy(&mut entry.take(LARGEST_PROGRAM), &mut file).map_err(|e| broken(&e))?;
            return Ok(());
        }
    }
    Err("The Soloist download has no program in it".into())
}

/// Accepts the program only when Windows confirms Spotify signed it.
fn check_signature(file: &Path) -> Result<(), String> {
    let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let output = Command::new(system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg("$s = Get-AuthenticodeSignature -LiteralPath $env:PEBBLE_FILE; \"$($s.Status)|$($s.SignerCertificate.Subject)\"")
        .env("PEBBLE_FILE", file)
        .env_remove("PSModulePath")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Could not check Soloist's signature: {e}"))?;
    if signed_by_spotify(&String::from_utf8_lossy(&output.stdout)) {
        Ok(())
    } else {
        Err("The Soloist download is not signed by Spotify, so it was not installed".into())
    }
}

fn signed_by_spotify(answer: &str) -> bool {
    answer.trim().strip_prefix("Valid|").is_some_and(|subject| {
        subject.starts_with("CN=Spotify AB,") && subject.split(", ").any(|part| part == "O=Spotify AB")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_a_valid_spotify_signature() {
        assert!(signed_by_spotify("Valid|CN=Spotify AB, O=Spotify AB, L=Stockholm, C=SE\r\n"));
        assert!(!signed_by_spotify("HashMismatch|CN=Spotify AB, O=Spotify AB, L=Stockholm, C=SE"));
        assert!(!signed_by_spotify("Valid|CN=Not Spotify AB, O=Someone, C=SE"));
        assert!(!signed_by_spotify("NotSigned|"));
        assert!(!signed_by_spotify(""));
    }

    /// Downloads about 10 MB from Spotify, so it only runs when asked for:
    /// cargo test -- --ignored
    #[test]
    #[ignore]
    fn installs_the_real_soloist() {
        let root = std::env::temp_dir().join(format!("pebble-install-{}", std::process::id()));
        let engine = Engine::new(&root, Arc::new(Choice::load(root.join("output"))));
        let result = engine.install();
        let installed = engine.exe().is_file();
        let ready = engine.is_ready();
        let _ = fs::remove_dir_all(&root);
        assert_eq!(result, Ok(()));
        assert!(installed && !ready, "a key is still needed after installing");
    }

    #[test]
    fn forgetting_deletes_the_key_and_the_sign_in() {
        let root = std::env::temp_dir().join(format!("pebble-forget-{}", std::process::id()));
        let engine = Engine::new(&root, Arc::new(Choice::load(root.join("output"))));
        assert_eq!(engine.forget(), Ok(()), "nothing to delete is fine");
        fs::create_dir_all(engine.data_dir()).unwrap();
        for file in ["soloist.exe", "key-saved", "paired", "data/session"] {
            fs::write(engine.folder.join(file), "").unwrap();
        }
        assert!(engine.is_ready() && engine.is_paired());
        assert_eq!(engine.forget(), Ok(()));
        assert!(!engine.folder.exists() && !engine.is_ready() && !engine.is_paired());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn notices_a_refused_key_in_the_log() {
        let refusals = std::cell::Cell::new(0);
        let log =
            b"I ready\n\xff\xfe odd bytes\nW [/f:628 ] login failed while API key is configured (action_id=1)\nI end";
        watch_log(&log[..], || refusals.set(refusals.get() + 1));
        assert_eq!(refusals.get(), 1);
        watch_log(&b"I waiting for login\n"[..], || refusals.set(9));
        assert_eq!(refusals.get(), 1);
    }

    #[test]
    fn unsigned_files_and_bad_archives_are_refused() {
        let folder = std::env::temp_dir().join(format!("pebble-engine-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("fake.exe");
        fs::write(&file, b"not a program").unwrap();
        assert!(check_signature(&file).is_err());
        assert!(unpack(b"not a zip", &file).is_err());
        let _ = fs::remove_dir_all(&folder);
    }
}
