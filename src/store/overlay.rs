//! A database file that can be opened for writing without a byte of it being changed.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::{Mutex, PoisonError},
};

use redb::{BackendError, StorageBackend};

use crate::platform::open_to_read;

const BLOCK: u64 = 4096;

/// Reads from the file and keeps what is written in memory. A database that was not closed cleanly
/// is repaired as it opens: here it can be looked at first, and the file stays as it is.
#[derive(Debug)]
pub(super) struct Overlay(Mutex<Inner>);

#[derive(Debug)]
struct Inner {
    file: File,
    /// How much of the file is still part of the whole.
    file_len: u64,
    len: u64,
    /// The blocks that were written, by their number.
    written: BTreeMap<u64, Vec<u8>>,
}

impl Overlay {
    pub(super) fn over(path: &Path) -> io::Result<Self> {
        let file = open_to_read(path)?;
        let len = file.metadata()?.len();
        Ok(Self(Mutex::new(Inner {
            file,
            file_len: len,
            len,
            written: BTreeMap::new(),
        })))
    }

    fn with<T>(&self, work: impl FnOnce(&mut Inner) -> io::Result<T>) -> Result<T, BackendError> {
        let mut inner = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        work(&mut inner).map_err(BackendError::Io)
    }
}

impl Inner {
    /// One block as it is now, zeros behind the end.
    fn block(&mut self, number: u64) -> io::Result<Vec<u8>> {
        if let Some(block) = self.written.get(&number) {
            return Ok(block.clone());
        }
        let start = number.saturating_mul(BLOCK);
        let there = self.file_len.saturating_sub(start).min(BLOCK);
        let mut block = Vec::new();
        if there > 0 {
            self.file.seek(SeekFrom::Start(start))?;
            Read::by_ref(&mut self.file)
                .take(there)
                .read_to_end(&mut block)?;
        }
        block.resize(usize::try_from(BLOCK).map_err(io::Error::other)?, 0);
        Ok(block)
    }

    /// The parts of blocks that lie in this range: the number, where it starts in the block, and
    /// where it starts in the range.
    fn parts(offset: u64, len: usize) -> Vec<(u64, usize, std::ops::Range<usize>)> {
        let block_len = usize::try_from(BLOCK).unwrap_or(usize::MAX);
        let mut parts = Vec::new();
        let mut done = 0;
        while done < len {
            let at = offset + u64::try_from(done).unwrap_or(u64::MAX);
            let inside = usize::try_from(at % BLOCK).unwrap_or_default();
            let end = len.min(done + block_len - inside);
            parts.push((at / BLOCK, inside, done..end));
            done = end;
        }
        parts
    }
}

impl StorageBackend for Overlay {
    fn len(&self) -> Result<u64, BackendError> {
        self.with(|inner| Ok(inner.len))
    }

    fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), BackendError> {
        self.with(|inner| {
            let end = u64::try_from(out.len())
                .ok()
                .and_then(|len| offset.checked_add(len));
            if end.is_none_or(|end| end > inner.len) {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            for (number, inside, range) in Inner::parts(offset, out.len()) {
                let block = inner.block(number)?;
                let part = &mut out[range];
                part.copy_from_slice(&block[inside..inside + part.len()]);
            }
            Ok(())
        })
    }

    fn set_len(&self, len: u64) -> Result<(), BackendError> {
        self.with(|inner| {
            if len < inner.len {
                // What is cut off reads as zeros when the whole grows again.
                let last = len / BLOCK;
                let mut block = inner.block(last)?;
                let keep = usize::try_from(len % BLOCK).map_err(io::Error::other)?;
                block[keep..].fill(0);
                inner.written.split_off(&last);
                inner.written.insert(last, block);
                inner.file_len = inner.file_len.min(last.saturating_mul(BLOCK));
            }
            inner.len = len;
            Ok(())
        })
    }

    fn sync_data(&self) -> Result<(), BackendError> {
        Ok(())
    }

    fn write(&self, offset: u64, data: &[u8]) -> Result<(), BackendError> {
        self.with(|inner| {
            for (number, inside, range) in Inner::parts(offset, data.len()) {
                let mut block = inner.block(number)?;
                let part = &data[range];
                block[inside..inside + part.len()].copy_from_slice(part);
                inner.written.insert(number, block);
            }
            Ok(())
        })
    }
}
