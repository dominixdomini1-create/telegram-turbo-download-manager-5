//! Telegram-compatible chunk geometry.
//!
//! Rules for `upload.getFile` (https://core.telegram.org/api/files#downloading-files):
//! * `offset` and `limit` must be divisible by 4 KiB,
//! * `limit` must divide 1 MiB (so it is at most 1 MiB),
//! * the requested range must not cross a 1 MiB boundary of the file.
//!
//! The plan uses a fixed chunk size (default 512 KiB, the same size TeleWire and grammers use)
//! at chunk-aligned offsets. Every request, including the last short one, asks for a full chunk;
//! the server returns only the remaining bytes at end-of-file.

use crate::error::EngineError;

pub const KIB: u64 = 1024;
pub const CHUNK_SIZE_256K: u64 = 256 * KIB;
pub const CHUNK_SIZE_512K: u64 = 512 * KIB;
pub const CHUNK_SIZE_1M: u64 = 1024 * KIB;
pub const CHUNK_SIZE: u64 = CHUNK_SIZE_512K;
pub const MAX_LIMIT: u64 = CHUNK_SIZE_1M;
pub const ALIGN: u64 = 4 * KIB;

/// User-selectable protocol-compliant chunk sizes supported by the desktop UI and engine.
pub const SUPPORTED_CHUNK_SIZES: [u64; 3] = [CHUNK_SIZE_256K, CHUNK_SIZE_512K, CHUNK_SIZE_1M];

/// Returns true iff `bytes` is one of the officially supported configurable chunk sizes
/// (`256 KiB`, `512 KiB`, or `1 MiB`).
pub fn is_supported_chunk_size(bytes: u64) -> bool {
    SUPPORTED_CHUNK_SIZES.contains(&bytes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkPlan {
    size: u64,
    chunk: u64,
    count: u32,
}

impl ChunkPlan {
    pub fn new(size: u64, chunk: u64) -> Result<Self, EngineError> {
        if chunk == 0 || chunk % ALIGN != 0 || chunk > MAX_LIMIT || MAX_LIMIT % chunk != 0 {
            return Err(EngineError::Config(format!(
                "chunk size {chunk} is not a valid Telegram request size (must be a multiple of 4096 that divides 1 MiB)"
            )));
        }
        let count = u32::try_from(size.div_ceil(chunk)).map_err(|_| {
            EngineError::Config(format!("file of {size} bytes has too many chunks"))
        })?;
        Ok(Self { size, chunk, count })
    }

    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn chunk(&self) -> u64 {
        self.chunk
    }
    pub fn count(&self) -> u32 {
        self.count
    }
    /// Byte offset of chunk `i`.
    pub fn offset(&self, i: u32) -> u64 {
        i as u64 * self.chunk
    }
    /// Number of bytes chunk `i` must contain (the last chunk may be short).
    pub fn len(&self, i: u32) -> u64 {
        self.size.saturating_sub(self.offset(i)).min(self.chunk)
    }
    /// `limit` parameter to send for every chunk request.
    pub fn request_limit(&self) -> u32 {
        self.chunk as u32
    }

    /// Validate an arbitrary request against Telegram's rules.
    pub fn validate_request(offset: u64, limit: u64) -> Result<(), EngineError> {
        let bad = |why: &str| {
            Err(EngineError::Config(format!(
                "invalid getFile request offset={offset} limit={limit}: {why}"
            )))
        };
        if limit == 0 || limit > MAX_LIMIT {
            return bad("limit out of range");
        }
        if limit % ALIGN != 0 || offset % ALIGN != 0 {
            return bad("offset and limit must be multiples of 4096");
        }
        if MAX_LIMIT % limit != 0 {
            return bad("limit must divide 1 MiB");
        }
        if offset / MAX_LIMIT != (offset + limit - 1) / MAX_LIMIT {
            return bad("request crosses a 1 MiB boundary");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_covers_file_exactly() {
        let p = ChunkPlan::new(1_300_000, CHUNK_SIZE).unwrap();
        assert_eq!(p.count(), 3);
        let total: u64 = (0..p.count()).map(|i| p.len(i)).sum();
        assert_eq!(total, 1_300_000);
        assert_eq!(p.len(2), 1_300_000 - 2 * CHUNK_SIZE);
    }

    #[test]
    fn zero_and_exact_multiples() {
        assert_eq!(ChunkPlan::new(0, CHUNK_SIZE).unwrap().count(), 0);
        let p = ChunkPlan::new(CHUNK_SIZE * 4, CHUNK_SIZE).unwrap();
        assert_eq!(p.count(), 4);
        assert_eq!(p.len(3), CHUNK_SIZE);
    }

    #[test]
    fn all_supported_chunk_sizes_cover_edge_cases() {
        assert!(is_supported_chunk_size(CHUNK_SIZE_256K));
        assert!(is_supported_chunk_size(CHUNK_SIZE_512K));
        assert!(is_supported_chunk_size(CHUNK_SIZE_1M));
        assert!(!is_supported_chunk_size(128 * KIB));
        assert!(!is_supported_chunk_size(768 * KIB));
        assert!(!is_supported_chunk_size(2 * CHUNK_SIZE_1M));

        for chunk in SUPPORTED_CHUNK_SIZES {
            // Zero-byte file
            let zero = ChunkPlan::new(0, chunk).unwrap();
            assert_eq!(zero.count(), 0);
            assert_eq!(zero.request_limit() as u64, chunk);

            // Very small file (< 1 chunk)
            let small = ChunkPlan::new(137, chunk).unwrap();
            assert_eq!(small.count(), 1);
            assert_eq!(small.offset(0), 0);
            assert_eq!(small.len(0), 137);
            ChunkPlan::validate_request(small.offset(0), small.request_limit() as u64).unwrap();

            // Exact multiple of chunk size
            let exact = ChunkPlan::new(chunk * 5, chunk).unwrap();
            assert_eq!(exact.count(), 5);
            for i in 0..exact.count() {
                assert_eq!(exact.offset(i), i as u64 * chunk);
                assert_eq!(exact.len(i), chunk);
                ChunkPlan::validate_request(exact.offset(i), exact.request_limit() as u64).unwrap();
            }

            // Non-multiple size
            let non_mult_size = chunk * 3 + 12_345;
            let non_mult = ChunkPlan::new(non_mult_size, chunk).unwrap();
            assert_eq!(non_mult.count(), 4);
            let sum: u64 = (0..non_mult.count()).map(|i| non_mult.len(i)).sum();
            assert_eq!(sum, non_mult_size);
            assert_eq!(non_mult.len(3), 12_345);
            for i in 0..non_mult.count() {
                ChunkPlan::validate_request(non_mult.offset(i), non_mult.request_limit() as u64)
                    .unwrap();
            }
        }
    }

    #[test]
    fn ten_gib_file_offsets_and_requests_are_valid() {
        let size = 10 * 1024 * 1024 * 1024u64;
        for chunk in SUPPORTED_CHUNK_SIZES {
            let p = ChunkPlan::new(size, chunk).unwrap();
            let last = p.count() - 1;
            assert!(p.offset(last) > u32::MAX as u64);
            assert!(p.offset(last) <= i64::MAX as u64);
            assert_eq!(p.offset(last) + p.len(last), size);
            // Validate boundary offsets and sample chunks across 10 GiB range
            for i in [0, 1, 2, 3, 4, last / 2, last - 1, last] {
                ChunkPlan::validate_request(p.offset(i), p.request_limit() as u64).unwrap();
            }
        }
        let p = ChunkPlan::new(size, CHUNK_SIZE).unwrap();
        assert_eq!(p.count(), 20480);
    }

    #[test]
    fn rejects_invalid_requests() {
        assert!(ChunkPlan::validate_request(0, 3 * ALIGN).is_err()); // does not divide 1 MiB
        assert!(ChunkPlan::validate_request(100, ALIGN).is_err()); // unaligned offset
        assert!(ChunkPlan::validate_request(768 * KIB, 512 * KIB).is_err()); // crosses 1 MiB
        assert!(ChunkPlan::validate_request(0, 2 * MAX_LIMIT).is_err());
        assert!(ChunkPlan::validate_request(0, 0).is_err());
        assert!(ChunkPlan::new(10, 3000).is_err());
        assert!(ChunkPlan::new(10, 2 * MAX_LIMIT).is_err());
        ChunkPlan::validate_request(MAX_LIMIT, MAX_LIMIT).unwrap();
    }
}
