//! Test-only helpers.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A unique directory under the OS temp dir, removed on drop.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> TempDir {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sound-babound-test-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempDir { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// `text`'s English rendering, leaked so a test can use it where a
/// `&'static str` constant stood.
pub fn en(text: crate::text::Text) -> &'static str {
    Box::leak(text.render(crate::lang::Lang::En).into_boxed_str())
}

/// An edit that failed to write the config: its English text is
/// [`READ_ONLY_TEXT`].
pub fn read_only_config() -> crate::config_edit::EditFailure {
    crate::config_edit::EditFailure::Update {
        path: PathBuf::from("/cfg/config.toml"),
        step: crate::config::UpdateStep::Write("read-only file system".to_owned()),
    }
}

/// [`read_only_config`]'s English text.
pub const READ_ONLY_TEXT: &str = "failed to write config /cfg/config.toml: read-only file system";

/// Runs `f` with a `tracing` subscriber of its own (on this thread, for the
/// closure only) and returns the lines it logged: the level, the message and
/// the fields, with no time, no target and no ANSI codes, so a test can
/// compare them exactly.
pub fn capture_logs(f: impl FnOnce()) -> Vec<String> {
    let buffer = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let writer = {
        let buffer = std::sync::Arc::clone(&buffer);
        move || LogBuffer(std::sync::Arc::clone(&buffer))
    };
    let subscriber = tracing_subscriber::fmt()
        .with_writer(writer)
        .with_max_level(tracing::Level::TRACE)
        .without_time()
        .with_target(false)
        .with_ansi(false)
        .finish();
    tracing::subscriber::with_default(subscriber, f);
    let bytes = buffer.lock().unwrap_or_else(|e| e.into_inner()).clone();
    String::from_utf8_lossy(&bytes)
        .lines()
        .map(|line| line.trim_start().to_string())
        .collect()
}

/// The writer of [`capture_logs`]: appends to the shared buffer.
struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_logs_hold_the_level_the_message_and_the_fields() {
        let lines = capture_logs(|| {
            tracing::info!(device = "BlackHole", "mic sink running");
            tracing::debug!("a repeat");
        });
        assert_eq!(
            lines,
            [
                "INFO mic sink running device=\"BlackHole\"",
                "DEBUG a repeat"
            ]
        );
        // Nothing is captured outside the closure.
        tracing::info!("not captured");
        assert!(capture_logs(|| {}).is_empty());
    }
}
