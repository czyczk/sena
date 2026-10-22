//! Composite block payload sources: whole-file memory or lazy positioned
//! reads through the host's io callbacks.

use crate::demux::{BlockRef, ReadWindow};
use crate::pipeline::DecodeError;

/// Where composite block payloads come from. Both variants share the same
/// `BlockRef` index; only the payload fetch differs.
pub enum BlockStore {
    /// Whole file in memory (non-seekable inputs, examples): payloads are
    /// copied out of the buffer on demand.
    Memory {
        bytes: Vec<u8>,
        blocks: Vec<BlockRef>,
    },
    /// Lazy positioned reads through the host's io callbacks: the index is
    /// the only per-file state, decode fetches one block at a time. A small
    /// read-ahead window keeps linear decode from doing a seek+read syscall
    /// per block.
    Lazy {
        blocks: Vec<BlockRef>,
        read_at: Box<dyn FnMut(u64, usize) -> Result<Vec<u8>, String>>,
        window: ReadWindow,
    },
}

/// Read-ahead for lazy block fetches; blocks are consumed in file order, so
/// one window covers hundreds of blocks.
const LAZY_READ_AHEAD: usize = 256 * 1024;

impl BlockStore {
    pub(crate) fn blocks(&self) -> &[BlockRef] {
        match self {
            BlockStore::Memory { blocks, .. } => blocks,
            BlockStore::Lazy { blocks, .. } => blocks,
        }
    }

    /// Fetch the payload of block `index` (one bounded allocation per call).
    pub(crate) fn read(&mut self, index: usize) -> Result<Vec<u8>, DecodeError> {
        let br = self.blocks()[index];
        match self {
            BlockStore::Memory { bytes, .. } => {
                let start = usize::try_from(br.offset)
                    .map_err(|_| DecodeError::Format("block offset too large".into()))?;
                bytes
                    .get(start..start + br.len as usize)
                    .map(|s| s.to_vec())
                    .ok_or_else(|| DecodeError::Format("block range outside file".into()))
            }
            BlockStore::Lazy {
                read_at, window, ..
            } => {
                let len = br.len as usize;
                window
                    .get(read_at, br.offset, len, LAZY_READ_AHEAD)
                    .map_err(DecodeError::Io)?
                    .map(<[u8]>::to_vec)
                    .ok_or_else(|| DecodeError::Format("truncated block payload".into()))
            }
        }
    }
}
