//! Minimal safe LZ4 block codec and varint helpers, zero external dependencies.
use std::fmt;

/// Maximum decompressed size accepted by `decompress` (well above swarmd's 8 MB file cap).
const MAX_DECOMPRESS: usize = 64 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    TooLarge,
    Truncated,
    BadOffset,
    LengthOverflow,
    OutputOverflow,
    LengthMismatch,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooLarge => "lz4 output exceeds limit",
            Self::Truncated => "lz4 input truncated",
            Self::BadOffset => "lz4 match offset out of range",
            Self::LengthOverflow => "lz4 length integer overflow",
            Self::OutputOverflow => "lz4 output exceeded expected length",
            Self::LengthMismatch => "lz4 decoded length mismatch",
        })
    }
}

pub fn compress(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() / 2 + 16);
    if src.is_empty() { return out; }
    let mut table = [0u32; 4096];
    let (mut ip, mut anchor) = (0usize, 0usize);
    let limit = src.len().saturating_sub(12);
    let mflimit = src.len().saturating_sub(5);
    let hash4 = |p: usize| -> usize {
        let v = u32::from_ne_bytes([src[p], src[p + 1], src[p + 2], src[p + 3]]);
        (v.wrapping_mul(2654435761) >> 20) as usize
    };
    while ip < limit {
        let h = hash4(ip);
        let cand = table[h] as usize;
        if let Ok(ip32) = u32::try_from(ip) {
            table[h] = ip32;
        }
        if cand < ip && ip - cand <= 65535 && src[cand..cand + 4] == src[ip..ip + 4] {
            let lit = ip - anchor;
            let mut mlen = 4;
            while ip + mlen < mflimit && src[cand + mlen] == src[ip + mlen] { mlen += 1; }
            out.push(((lit.min(15) as u8) << 4) | ((mlen - 4).min(15) as u8));
            if lit >= 15 {
                let mut rem = lit - 15;
                while rem >= 255 { out.push(255); rem -= 255; }
                out.push(rem as u8);
            }
            out.extend_from_slice(&src[anchor..ip]);
            out.extend_from_slice(&((ip - cand) as u16).to_le_bytes());
            if mlen - 4 >= 15 {
                let mut rem = mlen - 19;
                while rem >= 255 { out.push(255); rem -= 255; }
                out.push(rem as u8);
            }
            ip += mlen;
            anchor = ip;
            if ip < limit {
                if let Ok(prev32) = u32::try_from(ip - 2) {
                    table[hash4(ip - 2)] = prev32;
                }
            }
            continue;
        }
        ip += 1;
    }
    let lit = src.len() - anchor;
    out.push((lit.min(15) as u8) << 4);
    if lit >= 15 {
        let mut rem = lit - 15;
        while rem >= 255 { out.push(255); rem -= 255; }
        out.push(rem as u8);
    }
    out.extend_from_slice(&src[anchor..]);
    out
}

pub fn decompress(src: &[u8], orig_len: usize) -> Result<Vec<u8>, Error> {
    if orig_len > MAX_DECOMPRESS { return Err(Error::TooLarge); }
    if orig_len == 0 {
        return if src.is_empty() || src == [0] { Ok(Vec::new()) } else { Err(Error::LengthMismatch) };
    }
    let mut out = Vec::with_capacity(orig_len);
    let mut i = 0usize;
    while i < src.len() {
        let tok = src[i];
        i += 1;
        let mut lit = (tok >> 4) as usize;
        if lit == 15 {
            loop {
                let &b = src.get(i).ok_or(Error::Truncated)?;
                i += 1;
                lit = lit.checked_add(b as usize).ok_or(Error::LengthOverflow)?;
                if b != 255 { break; }
            }
        }
        let lit_end = i.checked_add(lit).ok_or(Error::LengthOverflow)?;
        let lit_slice = src.get(i..lit_end).ok_or(Error::Truncated)?;
        if out.len().checked_add(lit).is_none_or(|n| n > orig_len) {
            return Err(Error::OutputOverflow);
        }
        out.extend_from_slice(lit_slice);
        i = lit_end;
        if i >= src.len() {
            if (tok & 0x0f) != 0 { return Err(Error::Truncated); }
            break;
        }
        let off_bytes = src.get(i..i + 2).ok_or(Error::Truncated)?;
        let off = u16::from_le_bytes([off_bytes[0], off_bytes[1]]) as usize;
        i += 2;
        if off == 0 || off > out.len() { return Err(Error::BadOffset); }
        let mut mlen = ((tok & 0x0f) as usize) + 4;
        if (tok & 0x0f) == 15 {
            loop {
                let &b = src.get(i).ok_or(Error::Truncated)?;
                i += 1;
                mlen = mlen.checked_add(b as usize).ok_or(Error::LengthOverflow)?;
                if b != 255 { break; }
            }
        }
        if out.len().checked_add(mlen).is_none_or(|n| n > orig_len) {
            return Err(Error::OutputOverflow);
        }
        let start = out.len() - off;
        if off >= mlen {
            out.extend_from_within(start..start + mlen);
        } else {
            for k in 0..mlen {
                let b = out[start + k];
                out.push(b);
            }
        }
    }
    if out.len() != orig_len { return Err(Error::LengthMismatch); }
    Ok(out)
}

/// Compress only when it actually saves bytes.
pub fn pack(src: &[u8]) -> (Box<[u8]>, bool) {
    if src.len() >= 48 {
        let c = compress(src);
        if c.len() + 8 < src.len() {
            return (c.into_boxed_slice(), true);
        }
    }
    (src.to_vec().into_boxed_slice(), false)
}

pub fn unpack(data: &[u8], orig_len: usize, compressed: bool) -> Result<Vec<u8>, Error> {
    if compressed {
        decompress(data, orig_len)
    } else if data.len() == orig_len {
        Ok(data.to_vec())
    } else {
        Err(Error::LengthMismatch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn byte(&mut self) -> u8 { (self.next() >> 24) as u8 }
    }

    fn check_roundtrip(src: &[u8]) {
        let z = compress(src);
        let back = decompress(&z, src.len()).expect("valid lz4 failed to decompress");
        assert_eq!(back, src, "lz4 roundtrip mismatch for len={}", src.len());
        let (p, flag) = pack(src);
        let back2 = unpack(&p, src.len(), flag).expect("pack/unpack failed");
        assert_eq!(back2, src, "pack/unpack mismatch for len={}", src.len());
    }

    #[test]
    fn roundtrip_edge_cases_and_8mb() {
        let mut r = Rng(0x9E37_79B9_7F4A_7C15);

        // Empty, 1 byte, and every length up to 64 + exact token/varint/window boundaries.
        for len in (0..=64)
            .chain([127, 128, 254, 255, 256, 269, 270, 271, 524, 525, 4095, 4096, 65534, 65535, 65536, 65540])
        {
            // All-same (long RLE run, off == 1)
            check_roundtrip(&vec![b'A'; len]);
            // Incompressible random bytes (non-UTF-8)
            let rnd: Vec<u8> = (0..len).map(|_| r.byte()).collect();
            check_roundtrip(&rnd);
        }

        // Exact overlapping match offsets: 1, 2, 3, 4, 7, 15, 16, 17, 255, 65535.
        for off in [1usize, 2, 3, 4, 7, 15, 16, 17, 255, 65535] {
            let pat: Vec<u8> = (0..off).map(|i| (i.wrapping_mul(37) ^ 0xA5) as u8).collect();
            let mut v = Vec::with_capacity(off * 3 + 500);
            while v.len() < (off * 3).max(2000) { v.extend_from_slice(&pat); }
            check_roundtrip(&v);
        }

        // Non-UTF-8 invalid byte sequences + NUL bytes + all 256 byte values.
        let mut non_utf8: Vec<u8> = (0..=255u8).collect();
        non_utf8.extend_from_slice(&[0xff, 0xfe, 0x80, 0xc0, 0x00, 0xff, 0xfe, 0x80, 0xc0, 0x00]);
        check_roundtrip(&non_utf8.repeat(40));

        // 8 MB compressible, 8 MB incompressible, and 8 MB mixed (source-like + random chunks).
        let big_comp = include_bytes!("daemon.rs").repeat((8 << 20) / include_bytes!("daemon.rs").len() + 1);
        check_roundtrip(&big_comp[..8 << 20]);
        let mut big_incomp = vec![0u8; 8 << 20];
        for chunk in big_incomp.chunks_exact_mut(8) {
            chunk.copy_from_slice(&r.next().to_le_bytes());
        }
        check_roundtrip(&big_incomp);
        let mut big_mixed = big_comp[..8 << 20].to_vec();
        big_mixed[2 << 20..3 << 20].copy_from_slice(&big_incomp[..1 << 20]);
        big_mixed[5 << 20..6 << 20].fill(0x00);
        check_roundtrip(&big_mixed);

        // 500 randomized inputs across sizes and alphabets (binary + text).
        for _ in 0..500 {
            let len = (r.next() as usize) % 20_000;
            let alphabet = match r.next() % 4 {
                0 => 2u8,
                1 => 8,
                2 => 64,
                _ => 255,
            };
            let mut v = Vec::with_capacity(len);
            while v.len() < len {
                if r.next() % 10 == 0 && !v.is_empty() {
                    let back = (r.next() as usize % v.len().min(70_000)) + 1;
                    let take = (r.next() as usize % 400).min(len - v.len());
                    let start = v.len() - back;
                    for k in 0..take {
                        let b = v[start + (k % back)];
                        v.push(b);
                    }
                } else {
                    v.push(r.byte() % alphabet.max(1));
                }
            }
            check_roundtrip(&v);
        }
    }

    #[test]
    fn damaged_inputs_return_error_never_panic() {
        // Explicit malformed streams.
        assert_eq!(decompress(&[], 1), Err(Error::LengthMismatch));
        assert_eq!(decompress(&[0x10], 1), Err(Error::Truncated)); // missing literal byte
        assert_eq!(decompress(&[0xf0, 255, 255], 1000), Err(Error::Truncated)); // unterminated lit len
        assert_eq!(decompress(&[0x10, b'a', 0x00], 10), Err(Error::Truncated)); // 1-byte offset
        assert_eq!(decompress(&[0x10, b'a', 0x00, 0x00], 10), Err(Error::BadOffset)); // off == 0
        assert_eq!(decompress(&[0x10, b'a', 0x05, 0x00], 10), Err(Error::BadOffset)); // off > out.len()
        assert_eq!(decompress(&[0x1f, b'a', 0x01, 0x00, 255, 255], 1000), Err(Error::Truncated)); // unterminated match len
        assert_eq!(decompress(&[0x10, b'a', 0x01, 0x00], 3), Err(Error::OutputOverflow)); // match exceeds orig_len
        assert_eq!(decompress(&[0x10, b'a'], 2), Err(Error::LengthMismatch)); // short output
        assert_eq!(decompress(&[0x00], MAX_DECOMPRESS + 1), Err(Error::TooLarge));
        assert_eq!(decompress(&[0x11, b'a'], 1), Err(Error::Truncated)); // non-zero match nibble at EOF
        assert_eq!(unpack(b"abc", 4, false), Err(Error::LengthMismatch));

        // Every prefix truncation of valid compressed payloads must return Err.
        let sample = include_bytes!("daemon.rs");
        let valid = compress(sample);
        for cut in 0..valid.len() {
            assert!(decompress(&valid[..cut], sample.len()).is_err(), "cut={cut} should fail");
        }
        // Extra trailing garbage must fail.
        let mut with_tail = valid.clone();
        with_tail.extend_from_slice(&[0x10, b'Z']);
        assert!(decompress(&with_tail, sample.len()).is_err());

        // 2,000 random corruptions (bit flips, random byte overwrites, truncations, bogus orig_len)
        // must never panic; if a bit-flip happens to decode to orig_len bytes, it's still safe.
        let mut r = Rng(0xDEAD_BEEF_CAFE_BABEu64);
        let small = b"fn main() {\n    println!(\"hello world\");\n}\n".repeat(30);
        let zsmall = compress(&small);
        for _ in 0..2000 {
            let mut bad = zsmall.clone();
            let flips = (r.next() % 5) + 1;
            for _ in 0..flips {
                let idx = r.next() as usize % bad.len();
                bad[idx] ^= 1u8 << (r.next() % 8);
            }
            if r.next() % 4 == 0 {
                let n = r.next() as usize % bad.len();
                bad.truncate(n);
            }
            let target = match r.next() % 4 {
                0 => small.len(),
                1 => small.len().saturating_sub(1 + (r.next() as usize % 64)),
                2 => small.len() + 1 + (r.next() as usize % 256),
                _ => usize::MAX,
            };
            let _ = decompress(&bad, target);
        }

        // Completely random junk buffers must never panic.
        for _ in 0..1000 {
            let len = r.next() as usize % 512;
            let junk: Vec<u8> = (0..len).map(|_| r.byte()).collect();
            let target = r.next() as usize % 4096;
            let _ = decompress(&junk, target);
        }

    }
}
