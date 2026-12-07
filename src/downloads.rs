use std::{
    fs, io::{self, BufRead, BufReader, Write},
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf}, process::{Child, Command, Stdio},
    sync::{Arc, Mutex, atomic::{AtomicU64, Ordering}}, thread, time::Duration,
};
use url::Url;
use windows_sys::Win32::{Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS}, Storage::FileSystem::MoveFileW};

pub fn safe_name(path: &str) -> String {
    let mut name: String = path.rsplit(['/', '\\']).next().unwrap_or_default().chars().take(120)
        .map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c }).collect();
    name = name.trim_matches([' ', '.']).into();
    let base = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|prefix| base.strip_prefix(prefix)
            .is_some_and(|suffix| matches!(suffix, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))) {
        name.insert(0, '_');
    }
    if name.is_empty() { "download".into() } else { name }
}

pub fn replayable(uri: &str, method: &str, headers: &[(String, String)]) -> bool {
    method == "GET" && !uri.chars().any(char::is_control)
        && Url::parse(uri).is_ok_and(|url| matches!(url.scheme(), "http" | "https")
            && url.has_host() && url.username().is_empty() && url.password().is_none())
        && !headers.iter().any(|(name, _)| ["cookie", "authorization", "proxy-authorization", "range"]
            .iter().any(|header| name.eq_ignore_ascii_case(header)))
}

pub fn engine_path() -> Option<PathBuf> {
    let path = std::env::current_exe().ok()?.with_file_name("aria2c.exe");
    path.is_file().then_some(path)
}

#[derive(Clone, Debug)]
pub enum Status {
    Preparing, Downloading(Option<u8>), Complete(String), Failed(&'static str),
}

pub struct Transfer {
    state: Mutex<(Status, bool, Option<Child>)>,
}

impl Transfer {
    pub fn status(&self) -> Status { self.state.lock().unwrap().0.clone() }

    pub fn cancel(&self) {
        let mut state = self.state.lock().unwrap();
        state.1 = true;
        if let Some(child) = &mut state.2 { let _ = child.kill(); }
    }
}

pub fn start(engine: PathBuf, directory: PathBuf, uri: String, name: String, expected_size: i64) -> io::Result<Arc<Transfer>> {
    let transfer = Arc::new(Transfer { state: Mutex::new((Status::Preparing, false, None)) });
    let job = Arc::clone(&transfer);
    thread::Builder::new().name("aria2-download".into()).spawn(move || {
        let result = run(&job, &engine, &directory, &uri, &name, expected_size);
        job.state.lock().unwrap().0 = match result {
            Ok(name) => Status::Complete(name),
            Err(reason) => Status::Failed(reason),
        };
    })?;
    Ok(transfer)
}

fn summary_percent(line: &str) -> Option<u8> {
    let line = line.trim_start();
    if !line.starts_with("[#") { return None; }
    let (_, rest) = line.split_once('(')?;
    let (digits, _) = rest.split_once("%)")?;
    digits.parse::<u8>().ok().filter(|percent| *percent <= 100)
}

struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

fn prepare(directory: &Path) -> io::Result<Stage> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(directory)?;
    loop {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(".light-browser-{}-{number}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(Stage(path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

fn publish(payload: &Path, directory: &Path, name: &str) -> io::Result<String> {
    let wide = |path: &Path| path.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let source = wide(payload);
    let (stem, extension) = name.rsplit_once('.').map_or((name, String::new()),
        |(stem, ext)| (stem, format!(".{ext}")));
    for n in 0..10_000 {
        let candidate = if n == 0 { name.to_owned() } else { format!("{stem} ({n}){extension}") };
        let destination = wide(&directory.join(&candidate));
        // SAFETY: both paths are nul-terminated. MoveFileW refuses to replace an existing file.
        if unsafe { MoveFileW(source.as_ptr(), destination.as_ptr()) } != 0 { return Ok(candidate); }
        let error = io::Error::last_os_error();
        if !matches!(error.raw_os_error().map(|n| n as u32), Some(ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS)) {
            return Err(error);
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "no available download filename"))
}

fn run(job: &Arc<Transfer>, engine: &Path, directory: &Path, uri: &str, name: &str, expected_size: i64) -> Result<String, &'static str> {
    let proxy = crate::proxy::system_proxy(uri)?;
    let stage = prepare(directory).map_err(|_| "Cannot create a file in Downloads")?;
    let mut command = Command::new(engine);
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    command.current_dir(&stage.0).creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .args(["--no-conf=true", "--input-file=-",
            "--auto-file-renaming=false", "--allow-overwrite=false", "--file-allocation=none",
            "--split=8", "--max-connection-per-server=8", "--min-split-size=1M",
            "--download-result=hide", "--summary-interval=1", "--show-console-readout=false",
            "--enable-color=false", "--check-certificate=true", "--follow-metalink=false",
            "--follow-torrent=false", "--max-tries=2", "--connect-timeout=15", "--timeout=30"]);
    for name in ["http_proxy", "https_proxy", "all_proxy", "ftp_proxy", "no_proxy"] { command.env_remove(name); }
    if let Some(proxy) = &proxy { command.arg(format!("--all-proxy={proxy}")); }

    let (mut stdin, stdout) = {
        let mut state = job.state.lock().unwrap();
        if state.1 { return Err("Download cancelled"); }
        let mut child = command.spawn().map_err(|_| "Cannot start aria2")?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        state.0 = Status::Downloading(None);
        state.2 = Some(child);
        (stdin, stdout)
    };
    // Input-file mode keeps signed URLs out of command-line arguments. Never
    // hold the status lock while writing to the child's pipe.
    let sent = writeln!(stdin, "{uri}\n  out=payload.part").is_ok();
    drop(stdin);
    if !sent { job.cancel(); }

    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if let Some(percent) = summary_percent(&line) {
            job.state.lock().unwrap().0 = Status::Downloading(Some(percent.min(99)));
        }
    }
    // stdout closes on process exit; do not hold the mutex across a blocking wait.
    let success = loop {
        let outcome = {
            let mut state = job.state.lock().unwrap();
            let result = state.2.as_mut().unwrap().try_wait();
            if !matches!(result, Ok(None)) { state.2.take(); }
            result
        };
        match outcome {
            Ok(Some(status)) => break status.success(),
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(_) => return Err("Cannot read aria2 result"),
        }
    };
    if !sent { return Err("Cannot send the download URL to aria2"); }
    if !success { return Err("aria2 could not download this file"); }
    if job.state.lock().unwrap().1 { return Err("Download cancelled"); }
    let payload = stage.0.join("payload.part");
    let file = fs::metadata(&payload).map_err(|_| "Download produced no file")?;
    if expected_size > 0 && file.len() != expected_size as u64 {
        return Err("The downloaded file size did not match the original response");
    }
    // Keep Windows' Internet-origin warning on files finished outside WebView2.
    fs::write(stage.0.join("payload.part:Zone.Identifier"), b"[ZoneTransfer]\r\nZoneId=3\r\n")
        .map_err(|_| "Cannot add the Windows Internet security mark")?;
    publish(&payload, directory, name).map_err(|_| "Cannot save the finished file to Downloads")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_only_a_safe_basename() {
        assert_eq!(safe_name(r"C:\Users\Alice\Downloads\some file.zip"), "some file.zip");
        assert_eq!(safe_name(r"..\bad:name.txt"), "bad_name.txt");
        assert_eq!(safe_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_name("..."), "download");
    }

    #[test]
    fn publishing_never_overwrites_existing_files() {
        let base = prepare(&std::env::temp_dir()).unwrap();
        let source = base.0.join("part");
        fs::write(&source, b"new").unwrap();
        fs::write(base.0.join("file.txt"), b"original").unwrap();
        assert_eq!(publish(&source, &base.0, "file.txt").unwrap(), "file (1).txt");
        assert_eq!(fs::read(base.0.join("file.txt")).unwrap(), b"original");
        assert_eq!(fs::read(base.0.join("file (1).txt")).unwrap(), b"new");
    }

    #[test]
    fn only_anonymous_http_get_can_be_replayed() {
        assert!(replayable("https://example.org/archive.zip", "GET", &[]));
        assert!(!replayable("https://example.org/archive.zip", "POST", &[]));
        assert!(!replayable("https://user:pass@example.org/file", "GET", &[]));
        assert!(!replayable("blob:https://example.org/a", "GET", &[]));
        assert!(!replayable("https://example.org/file", "GET", &[("Cookie".into(), "session=redacted".into())]));
    }

    #[test]
    fn reads_aria2_summary_without_using_raw_logs() {
        assert_eq!(summary_percent("[#abc123 8.0MiB/12MiB(66%) CN:4 DL:1MiB]"), Some(66));
        assert_eq!(summary_percent("ERROR something(60%)"), None);
        assert_eq!(summary_percent("[#abc123 0B/0B CN:1 DL:0B]"), None);
    }
}
