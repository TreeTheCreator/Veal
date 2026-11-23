//! `pane_wait_output` (plan-21 task 3): wait for a pattern in a session's
//! output. Each waiter sees only text that arrives after it was added, with
//! escape sequences taken out, so a pattern is written against what the user
//! reads rather than against how the terminal drew it.

use regex::bytes::{Regex, RegexBuilder};
use tokio::sync::oneshot;

/// The most text one waiter keeps; older text falls off the front.
pub const BUF_CAP: usize = 64 * 1024;

/// A longer pattern is refused before it is compiled.
pub const MAX_PATTERN: usize = 1024;

/// `$` and `^` match at line ends, which is what a pattern for a terminal
/// means. The size limit stops a short pattern compiling into a huge program.
pub fn compile(pattern: &str) -> Result<Regex, String> {
    if pattern.len() > MAX_PATTERN {
        return Err(format!("pattern is over {MAX_PATTERN} bytes"));
    }
    RegexBuilder::new(pattern).multi_line(true).size_limit(1 << 20).build().map_err(|e| e.to_string())
}

#[derive(Default, Clone, Copy, PartialEq)]
enum St {
    #[default]
    Ground,
    Esc,
    Csi,
    /// OSC, DCS, APC, PM or SOS: up to BEL or ST.
    Str,
    StrEsc,
}

/// Turns a stream into the text it shows: escapes and CRs dropped. A cursor
/// move to another row reads as a newline and a move right as a space, since
/// ConPTY draws line breaks and runs of spaces that way.
#[derive(Default)]
pub struct Strip {
    st: St,
}

impl Strip {
    pub fn feed(&mut self, data: &[u8], out: &mut Vec<u8>) {
        for &c in data {
            self.st = match self.st {
                St::Ground => match c {
                    0x1b => St::Esc,
                    b'\n' | b'\t' => {
                        out.push(c);
                        St::Ground
                    }
                    0..=0x1f | 0x7f => St::Ground,
                    _ => {
                        out.push(c);
                        St::Ground
                    }
                },
                St::Esc => match c {
                    b'[' => St::Csi,
                    b']' | b'P' | b'_' | b'^' | b'X' => St::Str,
                    0x20..=0x2f => St::Esc,
                    _ => St::Ground,
                },
                St::Csi => match c {
                    b'H' | b'f' | b'd' | b'E' | b'F' => {
                        out.push(b'\n');
                        St::Ground
                    }
                    b'C' => {
                        out.push(b' ');
                        St::Ground
                    }
                    0x40..=0x7e => St::Ground,
                    _ => St::Csi,
                },
                St::Str => match c {
                    0x07 => St::Ground,
                    0x1b => St::StrEsc,
                    _ => St::Str,
                },
                St::StrEsc => match c {
                    b'\\' => St::Ground,
                    _ => St::Str,
                },
            };
        }
    }
}

struct Waiter {
    id: u64,
    re: Regex,
    buf: Vec<u8>,
    reply: oneshot::Sender<String>,
}

/// One session's waiters. Lives under the session's lock, so a waiter added
/// between two feeds sees exactly the second one onward.
#[derive(Default)]
pub struct Waiters {
    strip: Strip,
    next: u64,
    all: Vec<Waiter>,
    scratch: Vec<u8>,
}

impl Waiters {
    /// The receiver gets the matched text, or an error if the session ends
    /// first.
    pub fn add(&mut self, re: Regex) -> (u64, oneshot::Receiver<String>) {
        let (reply, rx) = oneshot::channel();
        self.next += 1;
        self.all.push(Waiter { id: self.next, re, buf: Vec::new(), reply });
        (self.next, rx)
    }

    /// A waiter whose caller gave up (timeout).
    pub fn cancel(&mut self, id: u64) {
        self.all.retain(|w| w.id != id);
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Output from the child. The stripper always runs, so it is never lost
    /// in the middle of a sequence when a waiter arrives.
    pub fn feed(&mut self, data: &[u8]) {
        self.scratch.clear();
        self.strip.feed(data, &mut self.scratch);
        if self.all.is_empty() || self.scratch.is_empty() {
            return;
        }
        let text = &self.scratch;
        let mut i = 0;
        while i < self.all.len() {
            let w = &mut self.all[i];
            w.buf.extend_from_slice(text);
            if w.buf.len() > BUF_CAP {
                w.buf.drain(..w.buf.len() - BUF_CAP);
            }
            if let Some(m) = w.re.find(&w.buf) {
                let found = String::from_utf8_lossy(m.as_bytes()).into_owned();
                let w = self.all.swap_remove(i);
                let _ = w.reply.send(found);
            } else {
                i += 1;
            }
        }
    }

    /// The session ended: every waiter's receiver gets an error.
    pub fn close(&mut self) {
        self.all.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(data: &[u8]) -> String {
        let mut out = Vec::new();
        Strip::default().feed(data, &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn escapes_go_and_text_stays() {
        assert_eq!(strip(b"\x1b[1;32mok\x1b[0m\r\n"), "ok\n");
        assert_eq!(strip(b"\x1b]0;title\x07a\x1b]8;;http://x\x1b\\b"), "ab");
        assert_eq!(strip(b"\x1b(Bx\x1b=y\x1b[?25l"), "xy");
        assert_eq!(strip(b"a\x1b[3Cb\x1b[5;1Hc"), "a b\nc");
        assert_eq!(strip("é→\u{7}".as_bytes()), "é→");
    }

    #[test]
    fn a_sequence_split_across_feeds_is_still_dropped() {
        let mut s = Strip::default();
        let mut out = Vec::new();
        s.feed(b"a\x1b[3", &mut out);
        s.feed(b"1mb\x1b]0;t", &mut out);
        s.feed(b"itle\x07c", &mut out);
        assert_eq!(out, b"abc");
    }

    #[test]
    fn a_waiter_sees_only_what_comes_after_it() {
        let mut w = Waiters::default();
        w.feed(b"done\r\n");
        let (_, mut rx) = w.add(compile(r"^done$").unwrap());
        w.feed(b"working\r\n");
        assert!(rx.try_recv().is_err());
        w.feed(b"do");
        w.feed(b"ne\r\n");
        assert_eq!(rx.try_recv().unwrap(), "done");
        assert!(w.is_empty());
    }

    #[test]
    fn a_match_can_span_feeds_and_escapes() {
        let mut w = Waiters::default();
        let (_, mut rx) = w.add(compile(r"tests? passed: \d+").unwrap());
        w.feed(b"tests \x1b[32mpas");
        w.feed(b"sed\x1b[0m: 42\r\n");
        assert_eq!(rx.try_recv().unwrap(), "tests passed: 42");
    }

    #[test]
    fn cancel_and_close() {
        let mut w = Waiters::default();
        let (a, mut ra) = w.add(compile("x").unwrap());
        let (_, mut rb) = w.add(compile("y").unwrap());
        w.cancel(a);
        assert_eq!(w.len(), 1);
        w.feed(b"x");
        assert!(ra.try_recv().is_err(), "cancelled");
        w.close();
        assert!(matches!(rb.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
    }

    #[test]
    fn the_buffer_is_capped() {
        let mut w = Waiters::default();
        let (_, _rx) = w.add(compile("never").unwrap());
        for _ in 0..100 {
            w.feed(&[b'a'; 4096]);
        }
        assert_eq!(w.all[0].buf.len(), BUF_CAP);
    }

    #[test]
    fn patterns_are_checked() {
        assert!(compile(&"a".repeat(MAX_PATTERN)).is_ok());
        assert!(compile(&"a".repeat(MAX_PATTERN + 1)).unwrap_err().contains("over"));
        assert!(compile("(").is_err());
        // Small to write, enormous to compile.
        assert!(compile(r"\w{1000}\w{1000}").is_err());
    }
}
