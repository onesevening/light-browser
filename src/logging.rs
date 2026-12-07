use std::{cell::RefCell, fs::{File, OpenOptions}, io::{self, Write}, path::Path, time::{SystemTime, UNIX_EPOCH}};
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW;

pub struct Logger {
    file: RefCell<Option<File>>,
}

impl Logger {
    pub fn new(directory: &Path) -> Self {
        let file = match open_log(directory) {
            Ok(file) => Some(file),
            Err(error) => {
                debug_log(&format!("{error}; continuing without a file log\n"));
                None
            }
        };
        Self { file: RefCell::new(file) }
    }

    pub fn event(&self, message: &str) {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let message = message.replace(['\n', '\r'], " ");
        let line = format!("{stamp} pid={} {message}\n", std::process::id());
        let mut file = self.file.borrow_mut();
        if let Some(log) = file.as_mut() {
            match log.write_all(line.as_bytes()) {
                Ok(()) => return,
                Err(error) => {
                    debug_log(&format!("Cannot write browser.log: {error}; continuing without a file log\n"));
                    *file = None;
                }
            }
        }
        debug_log(&line);
    }
}

fn open_log(directory: &Path) -> io::Result<File> {
    std::fs::create_dir_all(directory).map_err(|error| io::Error::new(error.kind(),
        format!("cannot create log directory {}: {error}", directory.display())))?;
    let path = directory.join("browser.log");
    OpenOptions::new().create(true).append(true).open(&path).map_err(|error| io::Error::new(error.kind(),
        format!("cannot open log file {}: {error}", path.display())))
}

fn debug_log(message: &str) {
    let message = format!("Light Browser: {message}");
    let wide = message.encode_utf16().chain([0]).collect::<Vec<_>>();
    // SAFETY: the message is NUL-terminated and lives through the call.
    unsafe { OutputDebugStringW(wide.as_ptr()) };
}

#[cfg(test)]
mod tests {
    use super::{Logger, open_log};

    #[test]
    fn persists_events_and_sanitizes_line_breaks() {
        let dir = std::env::temp_dir().join(format!("light-browser-log-test-{}", std::process::id()));
        let log = Logger::new(&dir);
        log.event("startup\nforged");
        log.event("webview-ready");
        let output = std::fs::read_to_string(dir.join("browser.log")).unwrap();
        assert!(output.contains("startup forged\n"));
        assert!(output.contains("webview-ready\n"));
        drop(log);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reopens_existing_log_without_truncation() {
        let dir = std::env::temp_dir().join(format!("light-browser-log-reopen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("browser.log");
        std::fs::write(&path, "previous run\n").unwrap();
        let log = Logger::new(&dir);
        log.event("next run");
        let output = std::fs::read_to_string(path).unwrap();
        assert!(output.starts_with("previous run\n"));
        assert!(output.ends_with("next run\n"));
        drop(log);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn directory_failure_identifies_the_path() {
        let path = std::env::temp_dir().join(format!("light-browser-log-file-{}", std::process::id()));
        std::fs::write(&path, "not a directory").unwrap();
        let error = open_log(&path).expect_err("opening the directory should fail");
        assert!(error.to_string().contains("create log directory"));
        assert!(error.to_string().contains(&path.display().to_string()));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn log_file_failure_identifies_the_path() {
        let path = std::env::temp_dir().join(format!("light-browser-log-dir-{}", std::process::id()));
        std::fs::create_dir_all(path.join("browser.log")).unwrap();
        let error = open_log(&path).expect_err("opening the log file should fail");
        assert!(error.to_string().contains("open log file"));
        assert!(error.to_string().contains(&path.join("browser.log").display().to_string()));
        std::fs::remove_dir_all(path).unwrap();
    }
}
