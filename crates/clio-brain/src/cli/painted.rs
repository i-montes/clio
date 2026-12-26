//! What a program painted on its terminal, as the person sees it. A full-screen program (Claude
//! Code) moves the cursor instead of writing spaces and line ends, and skips the letters that were
//! already there: read as a stream, its words lose letters or run together.

/// Past this many rows or columns the cursor goes no further.
const FAR: usize = 9_999;
/// An escape sequence longer than this is dropped.
const LONG: usize = 64 * 1024;

/// A screen as tall and wide as what is painted needs; nothing scrolls and no line wraps.
#[derive(Default)]
pub struct Painted {
    rows: Vec<Vec<char>>,
    row: usize,
    col: usize,
    saved: (usize, usize),
    /// The start of a character or an escape sequence whose end has not come.
    rest: Vec<u8>,
}

impl Painted {
    pub fn feed(&mut self, bytes: &[u8]) {
        let mut src = std::mem::take(&mut self.rest);
        src.extend_from_slice(bytes);
        let mut at = 0;
        while let Some(n) = self.one(&src[at..]) {
            at += n;
        }
        if src.len() - at < LONG {
            self.rest = src[at..].to_vec();
        }
        src.fill(0);
    }

    /// Every row, without the spaces at its end.
    pub fn rows(&self) -> Vec<String> {
        self.rows
            .iter()
            .map(|r| r.iter().collect::<String>().trim_end().to_owned())
            .collect()
    }

    /// The row the cursor is on.
    pub fn row(&self) -> usize {
        self.row
    }

    /// Paints what `b` starts with; how many bytes it was (`None`: its end has not come).
    fn one(&mut self, b: &[u8]) -> Option<usize> {
        let long = match *b.first()? {
            0x1b => return self.escape(b),
            b'\r' => {
                self.col = 0;
                1
            }
            b'\n' => {
                self.go(self.row + 1, self.col);
                1
            }
            0x08 => {
                self.col = self.col.saturating_sub(1);
                1
            }
            b'\t' => {
                self.go(self.row, (self.col / 8 + 1) * 8);
                1
            }
            0..=0x1f | 0x7f => 1,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => 1,
        };
        let c = b.get(..long)?;
        if c[0] >= 0x20 && c[0] != 0x7f {
            let c = std::str::from_utf8(c)
                .ok()
                .and_then(|s| s.chars().next())
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            let col = self.col;
            self.cells(col + 1)[col] = c;
            self.go(self.row, col + 1);
        }
        Some(long)
    }

    fn go(&mut self, row: usize, col: usize) {
        (self.row, self.col) = (row.min(FAR), col.min(FAR));
    }

    /// The cursor's row, at least `wide` long.
    fn cells(&mut self, wide: usize) -> &mut Vec<char> {
        if self.rows.len() <= self.row {
            self.rows.resize(self.row + 1, vec![]);
        }
        let r = &mut self.rows[self.row];
        if r.len() < wide {
            r.resize(wide, ' ');
        }
        r
    }

    fn escape(&mut self, b: &[u8]) -> Option<usize> {
        match *b.get(1)? {
            b'[' => {
                let end = 2 + b[2..].iter().position(|c| (0x40..=0x7e).contains(c))?;
                self.csi(&b[2..end], b[end]);
                Some(end + 1)
            }
            // A string (a title, a link): up to BEL or ESC \.
            b']' | b'P' | b'_' | b'^' | b'X' => (2..b.len()).find_map(|i| match b[i] {
                0x07 => Some(i + 1),
                0x1b => b.get(i + 1).map(|_| i + 2),
                _ => None,
            }),
            b' '..=b'/' => b.get(2).map(|_| 3),
            c => {
                match c {
                    b'7' => self.saved = (self.row, self.col),
                    b'8' => (self.row, self.col) = self.saved,
                    b'D' => self.go(self.row + 1, self.col),
                    b'E' => self.go(self.row + 1, 0),
                    b'M' => self.row = self.row.saturating_sub(1),
                    _ => {}
                }
                Some(2)
            }
        }
    }

    fn csi(&mut self, params: &[u8], last: u8) {
        // `?`, `>`, `<`: a mode or a question, nothing painted.
        if !params.iter().all(|c| c.is_ascii_digit() || *c == b';') {
            return;
        }
        let mut p = params
            .split(|c| *c == b';')
            .map(|n| std::str::from_utf8(n).ok().and_then(|n| n.parse().ok()));
        let (first, second): (Option<usize>, Option<usize>) =
            (p.next().flatten(), p.next().flatten());
        let n = first.unwrap_or(1).clamp(1, FAR);
        let (row, col) = (self.row, self.col);
        match last {
            b'A' => self.row = row.saturating_sub(n),
            b'B' | b'e' => self.go(row + n, col),
            b'C' | b'a' => self.go(row, col + n),
            b'D' => self.col = col.saturating_sub(n),
            b'E' => self.go(row + n, 0),
            b'F' => (self.row, self.col) = (row.saturating_sub(n), 0),
            b'G' | b'`' => self.go(row, n - 1),
            b'd' => self.go(n - 1, col),
            b'H' | b'f' => self.go(n - 1, second.unwrap_or(1).max(1) - 1),
            b'J' => match first.unwrap_or(0) {
                0 => {
                    self.cells(0).truncate(col);
                    self.rows.truncate(row + 1);
                }
                1 => {
                    self.rows.iter_mut().take(row).for_each(Vec::clear);
                    self.cells(col + 1)[..=col].fill(' ');
                }
                _ => self.rows.clear(),
            },
            b'K' => match first.unwrap_or(0) {
                0 => self.cells(0).truncate(col),
                1 => self.cells(col + 1)[..=col].fill(' '),
                _ => self.cells(0).clear(),
            },
            b'X' => self.cells(col + n)[col..col + n].fill(' '),
            b'P' => {
                self.cells(col + n).drain(col..col + n);
            }
            b'@' => {
                self.cells(col)
                    .splice(col..col, std::iter::repeat_n(' ', n));
            }
            _ => {}
        }
    }
}

/// A key was on it: nothing of it stays in memory.
impl Drop for Painted {
    fn drop(&mut self) {
        self.rows.iter_mut().for_each(|r| r.fill('\0'));
        self.rest.fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(s: &str) -> Vec<String> {
        // Byte by byte: a sequence may come cut anywhere.
        let mut p = Painted::default();
        s.as_bytes().iter().for_each(|b| p.feed(&[*b]));
        let mut whole = Painted::default();
        whole.feed(s.as_bytes());
        assert_eq!(p.rows(), whole.rows());
        p.rows()
    }

    #[test]
    fn it_is_read_as_the_person_sees_it() {
        // Letters already there are skipped, spaces are jumps, and lines are cursor moves.
        assert_eq!(
            of("\x1b[2GPaste code\r\n\r\x1b[1C\x1b[1Ask-ant-\x1b[10Gat01"),
            [" sk-ant-oat01"]
        );
        assert_eq!(
            of("one\x1b[6Gtwo\r\x1b[2B\x1b[1Cthree"),
            ["one  two", "", " three"]
        );
        assert_eq!(of("a long line\rshort\x1b[K"), ["short"]);
        assert_eq!(of("old\r\nold\x1b[2J\x1b[Hnew"), ["new"]);
        assert_eq!(of("abcdef\r\x1b[2Pxy\x1b[1@\x1b[2X"), ["xy  f"]);
        assert_eq!(of("\x1b7a\x1b8b\x08c"), ["c"]);
        assert_eq!(
            of("\x1b]8;;https://x.y\x07link\x1b]8;;\x1b\\ \x1b[?25h\x1b(B✓\t."),
            ["link ✓  ."]
        );
    }

    #[test]
    fn a_far_cursor_and_an_endless_sequence_cost_nothing() {
        assert_eq!(of("\x1b[99999999999999999999Ba").len(), 2);
        assert_eq!(of("\x1b[99999Ba").len(), FAR + 1);
        let mut p = Painted::default();
        p.feed(b"\x1b]");
        p.feed(&vec![b'x'; LONG]);
        p.feed(b"\r\nhere");
        assert_eq!(p.rows().last().map(String::as_str), Some("here"));
    }
}
