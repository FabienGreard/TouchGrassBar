// Codex compresses closed rollouts as a single Zstandard frame. Keep the
// index, lineage checkpoints and scan budgets in decoded JSONL bytes.
use std::{
    fs::{File, Metadata},
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

pub(super) fn compressed(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.ends_with(".jsonl.zst"))
}

pub(super) fn supported(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "jsonl") || compressed(path)
}

pub(super) fn size(path: &Path, metadata: &Metadata) -> io::Result<u64> {
    if !compressed(path) {
        return Ok(metadata.len());
    }
    // Read only the frame header during discovery. Do not inflate a whole
    // archive to find its length, or allocate from an untrusted size.
    let mut header = Vec::with_capacity(18);
    File::open(path)?.take(18).read_to_end(&mut header)?;
    zstd::zstd_safe::get_frame_content_size(&header)
        .ok()
        .flatten()
        .filter(|&length| length > 0 && length <= i64::MAX as u64)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
}

pub(super) fn open_at(path: &Path, offset: u64) -> io::Result<Box<dyn Read>> {
    let mut file = File::open(path)?;
    if !compressed(path) {
        file.seek(SeekFrom::Start(offset))?;
        return Ok(Box::new(file));
    }
    let mut decoder = zstd::stream::read::Decoder::new(file)?;
    decoder.window_log_max(27)?;
    // Zstandard frames do not support random access. Replay only to the
    // saved cursor. Never write a decoded transcript to disk.
    if io::copy(&mut decoder.by_ref().take(offset), &mut io::sink())? != offset {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Box::new(decoder))
}
