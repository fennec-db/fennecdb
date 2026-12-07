//! Whether a side file a swap renames into a database's place is an image
//! whole ([`not_whole`]): what an open that finds no file at its name asks
//! of the image beside it before it renames it in (`fs::finish_swap`,
//! docs/design/durability.md, *A swap half done*). Of the engine's, as it
//! reads the file's records as the open's survey reads them ([`Window`]).

use super::{known, Window, CHECKED, MAGIC, REC_SEQ, REC_SEQ_LEN, SUM, WIDTH};
use crate::codec::get_uvarint;
use crate::crc::crc32c;
use crate::error::Result;

/// Why a side file of `len` bytes, read through `read` as [`super::surveyed`]
/// reads a file, is not an image whole, as a swap renames one into a
/// database's place -- `None` where it is: the signature, the counter's
/// head with its body's length patched in (an image's writer puts a zero
/// there first, [`super::image_head`], and the length last, before its sync)
/// within the file, and every record from the head to the file's last byte
/// whole, of a kind this version knows, carrying a sum that holds. What
/// an open finds where a cut left a swap's rename half done, the file gone
/// and its image beside it (`fs::finish_swap`), to rename that image in
/// only where it is whole. A side file a crash cut short fails it: its
/// head never patched, its length past the bytes, or a record cut short,
/// zeroed or stale. An image holding nothing fails too: it cannot be told
/// from a head whose body a crash took. A side file cut at a record's end
/// past the body its head names passes: nothing in a file says how many
/// records followed it (a database of 119 bytes, a checkpoint and a write
/// of two records past it, passed cut at 98 and at 111 and at no other
/// cut) -- no half swap leaves one, its image synced whole before the
/// rename, so only a hand does, or a disk that lost what it had synced.
/// Among several side files, where the one that reads whole is taken in
/// and the rest are parts (`fs::finish_swap`), the limit takes in no file
/// the rule of one image did not: a cut that halves a swap's rename leaves
/// that swap's image, which reads whole, so a part that passes too makes
/// two, refused; and a hand's leftovers taken in are the one file that
/// passes, which alone beside the name went in all the same. A part a crash
/// leaves passes only with its head patched before its writer's sync -- a
/// follower's `.taking`, whose head comes whole off its primary, cut at the
/// image's end before its follow record -- never a `.beside` or a
/// `.compacting`, whose writer patches the head last, under the lock. A
/// restore's file passes from its archive image's last byte on, a record a
/// write after it: written at `.saving` from the start, a restore killed as
/// it wrote was taken in as the database (#782's review), so it is written
/// at `.restoring`, which the open never takes in, and is at `.saving` only
/// once it is done.
/// Read a window at a time, a
/// record's sum over a mebibyte at most at once: nothing of a large image
/// is held in memory.
pub(crate) fn not_whole(
    read: &mut dyn FnMut(&mut [u8], u64) -> std::io::Result<usize>,
    len: usize,
) -> Result<Option<String>> {
    let mut w = Window {
        read,
        buf: Vec::new(),
        at: 0,
        len,
    };
    let head_end = MAGIC.len() + REC_SEQ_LEN;
    let front = w.bytes(0, head_end)?;
    if front.len() < head_end || front[..MAGIC.len()] != MAGIC[..] || front[MAGIC.len()] != REC_SEQ
    {
        return Ok(Some("it does not begin as an image".into()));
    }
    let mut v = [0u8; 8];
    v.copy_from_slice(&front[MAGIC.len() + 9..head_end]);
    match u64::from_le_bytes(v) {
        0 => {
            return Ok(Some(
                "its head says no length, as a writer puts it first".into(),
            ))
        }
        body if body > (len - head_end) as u64 => {
            return Ok(Some(format!(
                "its head says {body} bytes, and {} follow it",
                len - head_end
            )))
        }
        _ => {}
    }
    let mut pos = head_end;
    while pos < len {
        let head = w.bytes(pos, 1 + 2 * 10)?;
        let byte = head[0];
        let mut q = 1;
        let (Ok(cid), Ok(blen)) = (get_uvarint(head, &mut q), get_uvarint(head, &mut q)) else {
            return Ok(Some(format!("the record at byte {pos} is cut short")));
        };
        if !known(byte) || byte & CHECKED == 0 || cid >= u64::from(u32::MAX) {
            return Ok(Some(format!(
                "the record at byte {pos} is none this version writes with a sum"
            )));
        }
        let trailer = (((byte & WIDTH) >> 5) + 1) as u64 + SUM as u64;
        let start = pos + q;
        if blen < trailer || blen > (len - start) as u64 {
            return Ok(Some(format!("the record at byte {pos} is cut short")));
        }
        // The sum covers the head, the body and the claim, as `Rec::holds`
        // reads it.
        let sum_at = start + blen as usize - SUM;
        let mut sum = 0;
        let mut p = pos;
        while p < sum_at {
            let part = w.bytes(p, (sum_at - p).min(Window::STEP))?;
            if part.is_empty() {
                return Ok(Some(format!("the record at byte {pos} is cut short")));
            }
            sum = crc32c(sum, part);
            p += part.len();
        }
        let s = w.bytes(sum_at, SUM)?;
        if s.len() < SUM || u32::from_le_bytes([s[0], s[1], s[2], s[3]]) != sum {
            return Ok(Some(format!("the record at byte {pos} fails its sum")));
        }
        pos = sum_at + SUM;
    }
    Ok(None)
}
