//! A zlib stream compressed in parallel, pigz style.
//!
//! Each chunk of input is deflated by its own compressor (so chunks can run on different
//! threads). Every chunk but the last ends with a *sync flush*: a non-final, byte-aligned
//! empty stored block. Raw deflate block sequences like that can simply be concatenated,
//! and the result is one valid deflate stream. The zlib header and the Adler-32 trailer
//! over the whole uncompressed data are added around it.
//!
//! The cost is a slightly worse ratio (each chunk starts with an empty dictionary), which
//! is negligible for chunks of hundreds of kilobytes.

use std::io::Write;

use anyhow::{Context, Result};
use flate2::{Compress, FlushCompress, Status};
use rayon::prelude::*;

/// Running Adler-32 checksum (RFC 1950).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Adler32 {
    a: u32,
    b: u32,
}

impl Adler32 {
    pub fn new() -> Self {
        Self { a: 1, b: 0 }
    }

    pub fn update(&mut self, data: &[u8]) {
        const MOD: u32 = 65521;
        // 5552 is the largest n such that 255n(n+1)/2 + (n+1)(MOD-1) fits in u32.
        for chunk in data.chunks(5552) {
            for &byte in chunk {
                self.a += byte as u32;
                self.b += self.a;
            }
            self.a %= MOD;
            self.b %= MOD;
        }
    }

    pub fn value(&self) -> u32 {
        (self.b << 16) | self.a
    }
}

/// Deflates `input` as raw deflate (no zlib header). If `last` the stream is finished,
/// otherwise it ends with a sync flush so another chunk's output can follow it.
pub(crate) fn deflate_chunk(input: &[u8], level: u32, last: bool) -> Result<Vec<u8>> {
    let mut c = Compress::new(flate2::Compression::new(level), false);
    let flush = if last {
        FlushCompress::Finish
    } else {
        FlushCompress::Sync
    };
    let mut out = Vec::with_capacity(input.len() / 2 + 1024);
    loop {
        if out.len() == out.capacity() {
            out.reserve(out.capacity().max(64 * 1024));
        }
        let consumed = c.total_in() as usize;
        let status = c
            .compress_vec(&input[consumed..], &mut out, flush)
            .context("deflate failed")?;
        let all_in = c.total_in() as usize == input.len();
        let done = if last {
            status == Status::StreamEnd
        } else {
            // zlib semantics: a flush is complete once the call returns with output space left.
            all_in && out.len() < out.capacity()
        };
        if done {
            return Ok(out);
        }
    }
}

/// Writes a zlib stream to `out` chunk by chunk.
pub(crate) struct ParallelZlib {
    level: u32,
    adler: Adler32,
    finished: bool,
}

impl ParallelZlib {
    /// Starts a stream: writes the 2-byte zlib header.
    pub fn start(out: &mut impl Write, level: u32) -> Result<Self> {
        // CMF 0x78 = deflate, 32 KiB window; FLG 0x9C (default level, checksum valid).
        out.write_all(&[0x78, 0x9C])?;
        Ok(Self {
            level,
            adler: Adler32::new(),
            finished: false,
        })
    }

    /// Compresses `chunks` in parallel and writes them in order. Set `last` on the final
    /// call (its last chunk finishes the deflate stream); then call [`Self::finish`].
    pub fn write_chunks(
        &mut self,
        out: &mut impl Write,
        chunks: &[Vec<u8>],
        last: bool,
    ) -> Result<()> {
        debug_assert!(!self.finished, "write after the last chunk");
        let n = chunks.len();
        let level = self.level;
        let compressed: Vec<Vec<u8>> = chunks
            .par_iter()
            .enumerate()
            .map(|(i, c)| deflate_chunk(c, level, last && i + 1 == n))
            .collect::<Result<_>>()?;
        for (raw, packed) in chunks.iter().zip(&compressed) {
            self.adler.update(raw);
            out.write_all(packed)?;
        }
        if last {
            if n == 0 {
                // Nothing to carry the final block: emit an empty finished stream.
                out.write_all(&deflate_chunk(&[], level, true)?)?;
            }
            self.finished = true;
        }
        Ok(())
    }

    /// Writes the Adler-32 trailer.
    pub fn finish(self, out: &mut impl Write) -> Result<()> {
        anyhow::ensure!(self.finished, "zlib stream finished without a last chunk");
        out.write_all(&self.adler.value().to_be_bytes())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn adler32_known_value() {
        let mut a = Adler32::new();
        a.update(b"Wikipedia");
        assert_eq!(a.value(), 0x11E60398);
    }

    #[test]
    fn incompressible_chunks_grow_output_buffer_and_round_trip() {
        // xorshift noise: deflate output exceeds the initial `len/2 + 1024` capacity, so
        // the buffer-growth path runs for non-final (sync-flushed) chunks too.
        let mut s = 0x2545F4914F6CDD1Du64;
        let data: Vec<u8> = (0..500_000)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                s as u8
            })
            .collect();
        let chunks: Vec<Vec<u8>> = data.chunks(100_000).map(|c| c.to_vec()).collect();
        let first = deflate_chunk(&chunks[0], 6, false).unwrap();
        assert!(
            first.len() > chunks[0].len() / 2 + 1024,
            "growth path not exercised"
        );
        for level in [1, 9] {
            let mut out = Vec::new();
            let mut z = ParallelZlib::start(&mut out, level).unwrap();
            z.write_chunks(&mut out, &chunks[..2], false).unwrap();
            z.write_chunks(&mut out, &chunks[2..], true).unwrap();
            z.finish(&mut out).unwrap();
            let mut back = Vec::new();
            flate2::read::ZlibDecoder::new(&out[..])
                .read_to_end(&mut back)
                .unwrap();
            assert_eq!(back, data);
        }
    }

    #[test]
    fn concatenated_chunks_inflate_to_input() {
        let data: Vec<u8> = (0..300_000u32)
            .map(|i| (i.wrapping_mul(i) / 7) as u8)
            .collect();
        let mut out = Vec::new();
        let mut z = ParallelZlib::start(&mut out, 6).unwrap();
        let chunks: Vec<Vec<u8>> = data.chunks(40_000).map(|c| c.to_vec()).collect();
        let (a, b) = chunks.split_at(3);
        z.write_chunks(&mut out, a, false).unwrap();
        z.write_chunks(&mut out, b, true).unwrap();
        z.finish(&mut out).unwrap();
        let mut back = Vec::new();
        flate2::read::ZlibDecoder::new(&out[..])
            .read_to_end(&mut back)
            .unwrap();
        assert_eq!(back, data);
    }
}
