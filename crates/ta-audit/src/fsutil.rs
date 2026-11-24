// fsutil.rs — small file helpers shared by the audit writers.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Create `path` (which must not exist) readable and writable by the owner
/// only, and write `bytes` to it. The mode is set when the file is created, so
/// the contents are never visible under a looser mode.
pub(crate) fn write_new_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file: File = opts.open(path)?;
    file.write_all(bytes)
}

/// Open an append-only ledger for reading its tail and appending to it.
pub(crate) fn open_append(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(path)
}

/// An exclusive advisory lock on a ledger file, held while a writer reads the
/// chain head and appends the next entry so that two writers never link to the
/// same previous entry. Released on drop.
pub(crate) struct AppendLock(Option<File>);

impl AppendLock {
    /// Block until the lock is held. A filesystem that cannot lock at all
    /// (`Unsupported`) is tolerated: the writer then still re-reads the file
    /// before every append, which only leaves a narrow window.
    pub(crate) fn acquire(file: &File) -> io::Result<Self> {
        let handle = file.try_clone()?;
        match handle.lock() {
            Ok(()) => Ok(Self(Some(handle))),
            Err(e) if e.kind() == io::ErrorKind::Unsupported => Ok(Self(None)),
            Err(e) => Err(e),
        }
    }
}

impl Drop for AppendLock {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            let _ = handle.unlock();
        }
    }
}

/// The last line of `file` that is not blank, without its line terminator,
/// found by reading backwards from the end so the cost does not grow with the
/// size of the file.
pub(crate) fn last_nonblank_line(file: &mut File) -> io::Result<Option<String>> {
    const CHUNK: u64 = 8 * 1024;
    let mut start = file.metadata()?.len();
    let mut tail: Vec<u8> = Vec::new();
    while start > 0 {
        let from = start.saturating_sub(CHUNK);
        let mut chunk = vec![0u8; (start - from) as usize];
        file.seek(SeekFrom::Start(from))?;
        file.read_exact(&mut chunk)?;
        chunk.extend_from_slice(&tail);
        tail = chunk;
        start = from;
        if let Some(line) = last_complete_nonblank(&tail, start == 0)? {
            return Ok(Some(line));
        }
    }
    Ok(None)
}

/// The last non-blank line in `buf`. The first segment of `buf` is only a
/// whole line when `buf` begins at the start of the file.
fn last_complete_nonblank(buf: &[u8], starts_at_file_start: bool) -> io::Result<Option<String>> {
    let segments: Vec<&[u8]> = buf.split(|b| *b == b'\n').collect();
    for (i, segment) in segments.iter().enumerate().rev() {
        if i == 0 && !starts_at_file_start {
            break;
        }
        let segment = segment.strip_suffix(b"\r").unwrap_or(segment);
        let line = std::str::from_utf8(segment)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if !line.trim().is_empty() {
            return Ok(Some(line.to_string()));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tail_of(content: &[u8]) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, content).unwrap();
        let mut file = File::open(&path).unwrap();
        last_nonblank_line(&mut file).unwrap()
    }

    #[test]
    fn last_nonblank_line_handles_blank_crlf_and_unterminated_tails() {
        assert_eq!(tail_of(b""), None);
        assert_eq!(tail_of(b"\n\n  \n"), None);
        assert_eq!(tail_of(b"a\nb\n").as_deref(), Some("b"));
        assert_eq!(tail_of(b"a\nb\n\n \n").as_deref(), Some("b"));
        assert_eq!(tail_of(b"a\r\nb\r\n").as_deref(), Some("b"));
        assert_eq!(tail_of(b"a\nb").as_deref(), Some("b"));
        assert_eq!(tail_of(b"only").as_deref(), Some("only"));
    }

    #[test]
    fn last_nonblank_line_spans_several_read_chunks() {
        let long = "x".repeat(20_000);
        let content = format!("first\n{long}\n\n");
        assert_eq!(tail_of(content.as_bytes()), Some(long));
    }
}
