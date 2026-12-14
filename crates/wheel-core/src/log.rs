//! File logger: one global log file, truncated at `init`, flushed on every line.
use std::fmt::Display;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

struct Logger {
    file: File,
    start: Instant,
}

static LOGGER: OnceLock<Mutex<Logger>> = OnceLock::new();
/// The log's clock (its line prefix) and folder, set by the first successful `init`.
static START: OnceLock<Instant> = OnceLock::new();
static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Create (truncate) the log file. Only the first successful call has effect.
/// Never panics: on I/O failure logging simply stays off.
pub fn init(path: &Path) {
    if LOGGER.get().is_some() {
        return;
    }
    if let Ok(file) = File::create(path) {
        let start = *START.get_or_init(Instant::now);
        if let Some(dir) = path.parent() {
            let _ = DIR.set(dir.to_path_buf());
        }
        let _ = LOGGER.set(Mutex::new(Logger { file, start }));
    }
}

/// Milliseconds on the log's clock (the `[  12.345]` prefix × 1000); 0 before `init`.
pub fn ms() -> u64 {
    START.get().map_or(0, |s| s.elapsed().as_millis() as u64)
}

/// The log's folder (for data files next to it); `None` before `init`.
pub fn dir() -> Option<&'static Path> {
    DIR.get().map(PathBuf::as_path)
}
/// Append a line stamped `[  12.345]` (seconds since `init`). No-op before `init`.
pub fn line(msg: impl Display) {
    if let Some(m) = LOGGER.get() {
        let mut l = m.lock().unwrap_or_else(|e| e.into_inner());
        let t = l.start.elapsed().as_secs_f64();
        let _ = writeln!(l.file, "[{:8.3}] {}", t, msg);
        let _ = l.file.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_before_init_is_noop_then_writes_stamped_lines() {
        line("ignored");
        let path = std::env::temp_dir().join(format!("gta6wheel-log-{}.log", std::process::id()));
        init(&path);
        line("hello");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("["), "{text}");
        assert!(text.contains("] hello\n"), "{text}");
        assert!(!text.contains("ignored"));
        assert_eq!(dir(), path.parent());
        assert!(ms() < 60_000);
        let _ = std::fs::remove_file(&path);
    }
}
