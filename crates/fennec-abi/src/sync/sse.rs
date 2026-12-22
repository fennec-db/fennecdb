//! Server-Sent Events read off the bytes as they come, in whatever pieces
//! the platform's client hands them over: a binding feeds the stream's
//! body and never parses it, so the reading is written once, here.
//!
//! What fennec-server writes, its events each one named line of JSON: an
//! event is the lines up to a blank one, `event:` naming it and each
//! `data:` line's text appended, `\r\n` read as `\n`; a comment (`:
//! keepalive`) and an event with no name are no event. `web/http.js`'s
//! `sseEvents` is exported and reads any stream as the HTML standard does
//! -- a lone `\r`, `data:` lines joined by `\n`, a nameless event a
//! `message` -- which reads the server's the same; this is fed only those,
//! and the sync passes by a name it does not know.
//!
//! An event is held to [`ANSWER_MOST`]: what one holds at once -- its name,
//! its `data:` so far and the line not yet ended -- past it, the stream is
//! read no further ([`Frames::past`]) and the sync ends it, naming the
//! figure. The server's largest event is under it (a seed's part is
//! `SEED_PART` and a row, a change past it goes as a seed in parts), so
//! only a broken or hostile server or a proxy's page meets it, never a good
//! shape -- which, refused at every open, would be opened again for good.

use super::ANSWER_MOST;

/// A stream's bytes not yet read into an event.
#[derive(Default)]
pub struct Frames {
    buf: Vec<u8>,
    /// How far `buf` is known to hold no `\n`: a seed is one line of
    /// megabytes, arriving in pieces of kilobytes, and searched from the
    /// start for each piece it was read over hundreds of times.
    scanned: usize,
    name: String,
    data: String,
    /// An event held past [`ANSWER_MOST`]: nothing more is read.
    past: bool,
}

/// One event: its name and its data.
pub struct Event {
    pub name: String,
    pub data: String,
}

impl Frames {
    /// The events `bytes` completes, those before an event held past
    /// [`ANSWER_MOST`] among them; that one and everything after it are
    /// none, the bytes let go.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Event> {
        if self.past {
            return Vec::new();
        }
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut start = 0;
        let mut from = self.scanned;
        while let Some(at) = self.buf[from..].iter().position(|&b| b == b'\n') {
            let end = from + at;
            let mut line = &self.buf[start..end];
            if let [rest @ .., b'\r'] = line {
                line = rest;
            }
            if line.is_empty() {
                // Ended in the piece that brought it whole, an event is
                // held to the figure all the same.
                if self.held(0) {
                    return out;
                }
                let name = std::mem::take(&mut self.name);
                let data = std::mem::take(&mut self.data);
                if !name.is_empty() {
                    out.push(Event { name, data });
                }
            } else if let Some(v) = line.strip_prefix(b"event:") {
                self.name = String::from_utf8_lossy(v).trim().to_string();
            } else if let Some(v) = line.strip_prefix(b"data:") {
                self.data.push_str(String::from_utf8_lossy(v).trim());
            }
            start = end + 1;
            from = start;
        }
        self.buf.drain(..start);
        self.scanned = self.buf.len();
        self.held(self.buf.len());
        out
    }

    /// Whether the stream sent an event past [`ANSWER_MOST`]: it ends.
    pub fn past(&self) -> bool {
        self.past
    }

    /// Whether the event read so far, with `line` bytes of a line not yet
    /// ended, holds past [`ANSWER_MOST`]: then [`Frames::past`], all of it
    /// let go.
    fn held(&mut self, line: usize) -> bool {
        let held = self.name.len() + self.data.len() + line;
        if held > ANSWER_MOST {
            *self = Frames {
                past: true,
                ..Frames::default()
            };
        }
        self.past
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pieces cut anywhere -- inside a name, between `\r` and `\n` -- read
    /// as the whole does.
    #[test]
    fn events_read_the_same_however_the_bytes_are_cut() {
        let text = b"event: seed\r\ndata: {\"seq\":1,\r\n\r\n: keepalive\n\nevent: change\ndata: {\"seq\":2}\n\ndata: lost\n\n";
        for cut in 1..text.len() {
            let mut f = Frames::default();
            let mut got = Vec::new();
            for piece in text.chunks(cut) {
                got.extend(f.push(piece).into_iter().map(|e| (e.name, e.data)));
            }
            assert_eq!(
                got,
                [
                    ("seed".to_string(), "{\"seq\":1,".to_string()),
                    ("change".to_string(), "{\"seq\":2}".to_string())
                ],
                "cut every {cut}"
            );
        }
    }

    /// The events of `text`, fed a mebibyte at a time, and whether the
    /// stream went past the figure.
    fn read(text: &[u8]) -> (Vec<(String, usize)>, bool) {
        let mut f = Frames::default();
        let mut got = Vec::new();
        for piece in text.chunks(1 << 20) {
            got.extend(f.push(piece).into_iter().map(|e| (e.name, e.data.len())));
        }
        (got, f.past())
    }

    /// An event whose text is the figure, its framing and all, is read; one
    /// whose `data:` line alone passes it ends the stream there, whether
    /// the line ends or not, the events before it read and nothing after.
    #[test]
    fn an_event_is_held_to_the_figure() {
        let framed = |n: usize, end: &[u8]| {
            let mut t = b"event: seed\ndata: ".to_vec();
            t.resize(t.len() + n, b'x');
            t.extend_from_slice(end);
            t
        };
        let whole = framed(ANSWER_MOST - 20, b"\n\n");
        assert_eq!(whole.len(), ANSWER_MOST);
        assert_eq!(
            read(&whole),
            (vec![("seed".into(), ANSWER_MOST - 20)], false)
        );
        for end in [&b""[..], b"\n", b"\n\nevent: change\ndata: {}\n\n"] {
            let mut text = b"event: change\ndata: {}\n\n".to_vec();
            text.extend(framed(ANSWER_MOST + 1, end));
            assert_eq!(read(&text), (vec![("change".into(), 2)], true));
        }
        // Brought whole in one piece, as a binding may hand one over.
        let mut f = Frames::default();
        assert!(f.push(&framed(ANSWER_MOST + 1, b"\n\n")).is_empty());
        assert!(f.past());
        assert!(f.push(b"event: change\ndata: {}\n\n").is_empty());
    }
}
