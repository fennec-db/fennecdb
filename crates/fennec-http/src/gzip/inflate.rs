//! A gzip member inflated (RFC 1952 over RFC 1951), fennecdb's own as its
//! compressor is: a studio file's identity bytes, for a client whose
//! `Accept-Encoding` takes no gzip, out of the member the build embedded
//! (`studio.rs`; studio/CLAUDE.md).
//!
//! Its input is never a request's or a peer's: only the members
//! `build.rs` made in the same build, each inflated with this there and
//! held to its file byte for byte before it is embedded -- bytes this
//! crate made, not untrusted ones, so no fuzz target is owed
//! (crates/CLAUDE.md). It refuses rather than panics all the same: every
//! read is bounded, a code or a distance deflate does not define is an
//! error, and its tests hand it every truncation and corruption of a member.
//!
//! One table a code, as long as the code's longest length, filled with each
//! symbol at every index its reversed code begins: one lookup a symbol.

use super::deflate::{crc32, CL_ORDER, DIST_BASE, DIST_EXTRA, FIXED_LIT, LEN_BASE, LEN_EXTRA};

/// Why a member could not be inflated.
pub type Refusal = &'static str;

/// The one member `member` holds, inflated onto `out`: its header read past
/// (a name, a comment, an extra field or a header CRC taken as RFC 1952
/// allows them), its CRC-32 and length checked, nothing after it.
pub fn gunzip(member: &[u8], out: &mut Vec<u8>) -> Result<(), Refusal> {
    let at = header(member)?;
    let base = out.len();
    let mut input = Bits {
        data: member,
        pos: at,
        acc: 0,
        n: 0,
    };
    // deflate inflates 1 032 to 1 at most: what the trailer says is
    // reserved, never more than the member could hold.
    if let Some(t) = member.len().checked_sub(4).and_then(|i| member.get(i..)) {
        let said = u32::from_le_bytes(t.try_into().unwrap_or([0; 4])) as usize;
        out.reserve(said.min(member.len().saturating_mul(1032)));
    }
    inflate(&mut input, out, base)?;
    // The bytes still held are the trailer's.
    let end = input.pos - (input.n / 8) as usize;
    let trailer = member.get(end..).ok_or("a member past its end")?;
    if trailer.len() < 8 {
        return Err("a member cut before its trailer");
    }
    if trailer.len() > 8 {
        return Err("bytes after the member");
    }
    let crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    let size = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
    let got = &out[base..];
    if crc32(0, got) != crc {
        return Err("a member whose CRC-32 is not its bytes'");
    }
    if got.len() as u32 != size {
        return Err("a member whose length is not its bytes'");
    }
    Ok(())
}

/// Where the deflate stream starts, past the member's header.
fn header(m: &[u8]) -> Result<usize, Refusal> {
    if m.len() < 10 || m[0] != 0x1f || m[1] != 0x8b || m[2] != 8 {
        return Err("not a gzip member of deflate");
    }
    let flags = m[3];
    if flags & 0xe0 != 0 {
        return Err("a gzip header with reserved flags set");
    }
    let mut at = 10;
    if flags & 4 != 0 {
        let xlen = m.get(at..at + 2).ok_or("a gzip header cut short")?;
        at += 2 + u16::from_le_bytes([xlen[0], xlen[1]]) as usize;
    }
    // A name, then a comment: each ends at a zero.
    for flag in [8u8, 16] {
        if flags & flag != 0 {
            let rest = m.get(at..).ok_or("a gzip header cut short")?;
            at += 1 + rest
                .iter()
                .position(|&b| b == 0)
                .ok_or("a gzip header cut short")?;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    if at > m.len() {
        return Err("a gzip header cut short");
    }
    Ok(at)
}

/// Bits in, least significant first, as deflate packs them.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
}

impl Bits<'_> {
    /// As many whole bytes into `acc` as it holds.
    #[inline(always)]
    fn fill(&mut self) {
        while self.n <= 56 {
            let Some(&b) = self.data.get(self.pos) else {
                return;
            };
            self.acc |= (b as u64) << self.n;
            self.pos += 1;
            self.n += 8;
        }
    }

    /// `k` bits, at most 32.
    #[inline(always)]
    fn take(&mut self, k: u32) -> Result<u32, Refusal> {
        if self.n < k {
            self.fill();
            if self.n < k {
                return Err("a member cut short");
            }
        }
        let v = (self.acc & ((1u64 << k) - 1)) as u32;
        self.acc >>= k;
        self.n -= k;
        Ok(v)
    }

    /// The next symbol of `t`'s code.
    #[inline(always)]
    fn decode(&mut self, t: &Table) -> Result<usize, Refusal> {
        if self.n < t.bits {
            self.fill();
        }
        let e = t.entries[(self.acc & t.mask) as usize];
        let len = (e & 15) as u32;
        if len == 0 {
            return Err("a code the block does not define");
        }
        if len > self.n {
            return Err("a member cut short");
        }
        self.acc >>= len;
        self.n -= len;
        Ok((e >> 4) as usize)
    }
}

/// A canonical code (RFC 1951 3.2.2) as one lookup: the entry at an index
/// whose low bits are a symbol's code, reversed, is `symbol << 4 | length`;
/// 0 where no code begins.
struct Table {
    entries: Vec<u16>,
    bits: u32,
    mask: u64,
}

impl Table {
    /// The code `lens` makes, refused where it is oversubscribed. One left
    /// incomplete is taken: a code it does not define is refused where it
    /// is read, as zlib takes a lone distance code.
    fn new(lens: &[u8]) -> Result<Table, Refusal> {
        let mut count = [0u16; 16];
        for &l in lens {
            count[l as usize & 15] += 1;
        }
        count[0] = 0;
        let mut left: i32 = 1;
        for &c in &count[1..] {
            left = (left << 1) - c as i32;
            if left < 0 {
                return Err("an oversubscribed code");
            }
        }
        let mut next = [0u16; 16];
        let mut code = 0u16;
        for len in 1..16 {
            code = (code + count[len - 1]) << 1;
            next[len] = code;
        }
        let bits = (1..16).rev().find(|&l| count[l] != 0).unwrap_or(1) as u32;
        let size = 1usize << bits;
        let mut entries = vec![0u16; size];
        for (sym, &l) in lens.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let c = next[l as usize];
            next[l as usize] += 1;
            let rev = (c.reverse_bits() >> (16 - l)) as usize;
            let mut i = rev;
            while i < size {
                entries[i] = (sym as u16) << 4 | l as u16;
                i += 1 << l;
            }
        }
        Ok(Table {
            entries,
            bits,
            mask: size as u64 - 1,
        })
    }
}

/// The deflate stream at `input` onto `out`, its distances reaching back no
/// further than `base`.
fn inflate(input: &mut Bits, out: &mut Vec<u8>, base: usize) -> Result<(), Refusal> {
    let mut fixed: Option<(Table, Table)> = None;
    loop {
        let last = input.take(1)? == 1;
        match input.take(2)? {
            0 => stored(input, out)?,
            1 => {
                if fixed.is_none() {
                    fixed = Some((Table::new(&FIXED_LIT)?, Table::new(&[5u8; 30])?));
                }
                let (lit, dist) = fixed.as_ref().ok_or("no fixed code")?;
                symbols(input, out, base, lit, dist)?;
            }
            2 => {
                let (lit, dist) = dynamic(input)?;
                symbols(input, out, base, &lit, &dist)?;
            }
            _ => return Err("a block of the reserved type"),
        }
        if last {
            return Ok(());
        }
    }
}

/// A stored block: to the next byte, its length and that length's
/// complement, then its bytes as they are.
fn stored(input: &mut Bits, out: &mut Vec<u8>) -> Result<(), Refusal> {
    // The whole bytes still held go back to the input.
    input.pos -= (input.n / 8) as usize;
    input.acc = 0;
    input.n = 0;
    let at = input.pos;
    let head = input.data.get(at..at + 4).ok_or("a member cut short")?;
    let len = u16::from_le_bytes([head[0], head[1]]);
    if len != !u16::from_le_bytes([head[2], head[3]]) {
        return Err("a stored block whose length is not its complement's");
    }
    let body = input
        .data
        .get(at + 4..at + 4 + len as usize)
        .ok_or("a member cut short")?;
    out.extend_from_slice(body);
    input.pos = at + 4 + len as usize;
    Ok(())
}

/// A dynamic block's two codes, read from its header (RFC 1951 3.2.7).
fn dynamic(input: &mut Bits) -> Result<(Table, Table), Refusal> {
    let hlit = input.take(5)? as usize + 257;
    let hdist = input.take(5)? as usize + 1;
    let hclen = input.take(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err("a block with more codes than deflate has");
    }
    let mut cl = [0u8; 19];
    for &i in &CL_ORDER[..hclen] {
        cl[i] = input.take(3)? as u8;
    }
    let cl = Table::new(&cl)?;
    let mut lens = [0u8; 316];
    let mut i = 0;
    while i < hlit + hdist {
        let sym = input.decode(&cl)?;
        let (value, times) = match sym {
            0..=15 => (sym as u8, 1),
            16 => {
                let prior = *lens[..i].last().ok_or("a repeat with nothing before it")?;
                (prior, 3 + input.take(2)? as usize)
            }
            17 => (0, 3 + input.take(3)? as usize),
            _ => (0, 11 + input.take(7)? as usize),
        };
        if i + times > hlit + hdist {
            return Err("a repeat past the block's codes");
        }
        lens[i..i + times].fill(value);
        i += times;
    }
    if lens[256] == 0 {
        return Err("a block with no code for its end");
    }
    Ok((
        Table::new(&lens[..hlit])?,
        Table::new(&lens[hlit..hlit + hdist])?,
    ))
}

/// A block's symbols onto `out`, to its end code.
fn symbols(
    input: &mut Bits,
    out: &mut Vec<u8>,
    base: usize,
    lit: &Table,
    dist: &Table,
) -> Result<(), Refusal> {
    loop {
        let sym = input.decode(lit)?;
        if sym < 256 {
            out.push(sym as u8);
            continue;
        }
        if sym == 256 {
            return Ok(());
        }
        let l = sym - 257;
        if l >= 29 {
            return Err("a length code deflate does not define");
        }
        let len = LEN_BASE[l] as usize + input.take(LEN_EXTRA[l] as u32)? as usize;
        let d = input.decode(dist)?;
        if d >= 30 {
            return Err("a distance code deflate does not define");
        }
        let back = DIST_BASE[d] as usize + input.take(DIST_EXTRA[d] as u32)? as usize;
        if back > out.len() - base {
            return Err("a distance past the start");
        }
        let from = out.len() - back;
        if back >= len {
            out.extend_from_within(from..from + len);
        } else {
            // An overlapping copy repeats what it copies.
            for k in 0..len {
                let b = out[from + k];
                out.push(b);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::deflate::{compress, compress_best};
    use super::*;

    /// A deterministic stream of bytes (xorshift64*), `bits` of entropy a
    /// byte at most.
    fn noise(seed: u64, n: usize, bits: u32) -> Vec<u8> {
        let mut x = seed | 1;
        (0..n)
            .map(|_| {
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                ((x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8) >> (8 - bits)
            })
            .collect()
    }

    fn inputs() -> Vec<Vec<u8>> {
        let text = "fennec studio's files, served as the gzip the build made. "
            .repeat(2000)
            .into_bytes();
        vec![
            Vec::new(),
            b"a".to_vec(),
            b"abcabcabcabcabcabcabcabc".to_vec(),
            vec![0u8; 100_000],
            noise(1, 70_000, 8),
            noise(2, 70_000, 2),
            text,
            // Long enough for many blocks, and matches across them.
            [noise(3, 40_000, 3), noise(3, 40_000, 3), noise(4, 300, 8)].concat(),
        ]
    }

    #[test]
    fn what_ours_deflates_inflates_to_itself() {
        for (i, input) in inputs().iter().enumerate() {
            for best in [false, true] {
                let mut gz = Vec::new();
                if best {
                    compress_best(input, &mut gz);
                } else {
                    compress(input, &mut gz);
                }
                let mut out = b"before".to_vec();
                gunzip(&gz, &mut out).unwrap_or_else(|e| panic!("{i} {best}: {e}"));
                assert_eq!(&out[..6], b"before");
                assert!(out[6..] == input[..], "{i} {best}");
            }
        }
    }

    /// Python's zlib deflates with every kind of block -- stored (level 0),
    /// fixed codes (`Z_FIXED`), Huffman alone (`Z_HUFFMAN_ONLY`), level 1's
    /// and 9's dynamic -- and a header with a name, a comment, an extra
    /// field and its CRC: an inflater held to a compressor not ours.
    #[test]
    fn what_zlib_deflates_inflates_to_itself() {
        use std::io::{Read, Write};
        use std::process::{Command, Stdio};
        const SCRIPT: &str = r#"
import sys, zlib, struct
data = sys.stdin.buffer.read()
def member(level, strategy):
    c = zlib.compressobj(level, zlib.DEFLATED, -15, 9, strategy)
    raw = c.compress(data) + c.flush()
    return b'\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\xff' + raw + struct.pack('<II', zlib.crc32(data), len(data) & 0xffffffff)
out = [member(0, zlib.Z_DEFAULT_STRATEGY), member(6, zlib.Z_FIXED), member(6, zlib.Z_HUFFMAN_ONLY),
       member(1, zlib.Z_DEFAULT_STRATEGY), member(9, zlib.Z_DEFAULT_STRATEGY), member(9, zlib.Z_RLE)]
head = b'\x1f\x8b\x08\x1e\x00\x00\x00\x00\x00\xff' + struct.pack('<H', 3) + b'xyz' + b'name.js\x00' + b'a comment\x00'
head += struct.pack('<H', zlib.crc32(head) & 0xffff)
m = out[4]
out.append(head + m[10:])
for m in out:
    sys.stdout.buffer.write(struct.pack('<I', len(m)) + m)
"#;
        for (i, input) in inputs().iter().enumerate() {
            let mut child = match Command::new("python3")
                .args(["-I", "-c", SCRIPT])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
            {
                Ok(c) => c,
                Err(e) => {
                    assert!(
                        std::env::var_os("CI").is_none_or(|v| v.is_empty()),
                        "no python3 to deflate with under CI ({e}): the test would check nothing"
                    );
                    eprintln!("no python3 to deflate with ({e}): skipped");
                    return;
                }
            };
            let mut stdin = child.stdin.take().unwrap();
            let data = input.clone();
            let writer = std::thread::spawn(move || stdin.write_all(&data));
            let mut members = Vec::new();
            child
                .stdout
                .take()
                .unwrap()
                .read_to_end(&mut members)
                .unwrap();
            writer.join().unwrap().unwrap();
            assert!(child.wait().unwrap().success());
            let mut at = 0;
            let mut seen = 0;
            while at < members.len() {
                let n = u32::from_le_bytes(members[at..at + 4].try_into().unwrap()) as usize;
                let m = &members[at + 4..at + 4 + n];
                let mut out = Vec::new();
                gunzip(m, &mut out).unwrap_or_else(|e| panic!("input {i}, member {seen}: {e}"));
                assert!(out == *input, "input {i}, member {seen}");
                at += 4 + n;
                seen += 1;
            }
            assert_eq!(seen, 7);
        }
    }

    /// Every cut of a member and a flipped bit at every place in it is
    /// refused or inflated, never a panic; a cut never inflates.
    #[test]
    fn a_broken_member_is_refused_never_a_panic() {
        let input = [noise(5, 3_000, 3), b"the studio ".repeat(300)].concat();
        for best in [false, true] {
            let mut gz = Vec::new();
            if best {
                compress_best(&input, &mut gz);
            } else {
                compress(&input, &mut gz);
            }
            for cut in 0..gz.len() {
                assert!(gunzip(&gz[..cut], &mut Vec::new()).is_err(), "{cut}");
            }
            let mut longer = gz.clone();
            longer.push(0);
            assert!(gunzip(&longer, &mut Vec::new()).is_err());
            for i in 0..gz.len() {
                for bit in [1u8, 0x10, 0x80] {
                    let mut bad = gz.clone();
                    bad[i] ^= bit;
                    let mut out = Vec::new();
                    // Bits it never reads -- the header's time, setting,
                    // system and text flag, the last byte's padding -- may
                    // change and still inflate, to the same bytes.
                    if gunzip(&bad, &mut out).is_ok() {
                        assert!(out == input, "byte {i} bit {bit:#x}");
                    }
                }
            }
        }
        // A code that oversubscribes; one incomplete is taken.
        assert!(Table::new(&[1, 1, 1]).is_err());
        assert!(Table::new(&[1, 2, 2]).is_ok());
    }
}
