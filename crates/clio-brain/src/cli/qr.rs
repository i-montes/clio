//! A web address as a QR code on the terminal, to open it with a phone's camera.

use qrcode::{Color, EcLevel, QrCode};

use super::ui::{self, Style};

/// Black on white whatever the terminal's theme: two of the 256 colours no theme changes.
pub const BLACK: u8 = 16;
pub const WHITE: u8 = 231;
/// The white modules around the code: half the standard's four, which cameras read all the same,
/// so that the code, its address and a few words fit 24 rows.
const QUIET: usize = 2;

/// `url` as rows of half blocks, two modules a character, with the white around it; none when it
/// is too long for a code.
pub fn rows(url: &str) -> Vec<String> {
    let Ok(code) = QrCode::with_error_correction_level(url, EcLevel::L) else {
        return Vec::new();
    };
    let inside = QUIET..QUIET + code.width();
    let dark = |x: usize, y: usize| {
        inside.contains(&x) && inside.contains(&y) && code[(x - QUIET, y - QUIET)] == Color::Dark
    };
    let size = code.width() + 2 * QUIET;
    let row = |y: usize| {
        (0..size)
            .map(|x| match (dark(x, y), dark(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            })
            .collect()
    };
    (0..size).step_by(2).map(row).collect()
}

/// `url`'s code for standard output, under the address it opens: nothing where it would not read
/// (no terminal, one without these characters, or one narrower than the code).
pub fn shown(url: &str) -> Vec<String> {
    if Style::stdout().unicode {
        in_columns(url, ui::columns())
    } else {
        Vec::new()
    }
}

fn in_columns(url: &str, columns: usize) -> Vec<String> {
    let rows = rows(url);
    if rows.iter().any(|r| r.chars().count() + 2 > columns) {
        return Vec::new();
    }
    rows.iter()
        .map(|r| format!("  \u{1b}[38;5;{BLACK};48;5;{WHITE}m{r}\u{1b}[0m"))
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const URL: &str = "https://vps.tail1234.ts.net:8443";

    /// `rows` hold `url`'s own code and nothing else, module by module, with the white around it.
    pub(crate) fn is_code_of(rows: &[String], url: &str) -> bool {
        let code = QrCode::with_error_correction_level(url, EcLevel::L).expect("a code");
        let (n, quiet) = (code.width(), QUIET);
        let read = |x: usize, y: usize| {
            let c = rows
                .get(y / 2)
                .and_then(|r| r.chars().nth(x))
                .unwrap_or('?');
            c == '█' || c == if y.is_multiple_of(2) { '▀' } else { '▄' }
        };
        rows.len() == (n + 2 * quiet).div_ceil(2)
            && (0..n + 2 * quiet).all(|y| {
                (0..n + 2 * quiet).all(|x| {
                    let real = (quiet..quiet + n).contains(&x) && (quiet..quiet + n).contains(&y);
                    read(x, y) == (real && code[(x - quiet, y - quiet)] == Color::Dark)
                })
            })
    }

    #[test]
    fn the_code_is_the_addresss_own_with_white_around_it() {
        let r = rows(URL);
        assert!(is_code_of(&r, URL), "{r:#?}");
        assert!(!is_code_of(&r, "https://vps.tail1234.ts.net:8444"));
        assert!(r[0].trim().is_empty(), "{r:#?}");
        assert!(rows(&"x".repeat(5000)).is_empty());
    }

    // Fixed black on fixed white, on a dark terminal and on a light one; not cut: a terminal
    // narrower than the code gets none.
    #[test]
    fn it_is_black_on_white_and_only_where_it_fits() {
        let wide = rows(URL)[0].chars().count() + 2;
        let r = in_columns(URL, wide);
        assert_eq!(r.len(), rows(URL).len());
        assert!(
            r.iter()
                .all(|l| l.starts_with("  \u{1b}[38;5;16;48;5;231m") && l.ends_with("\u{1b}[0m"))
        );
        assert!(in_columns(URL, wide - 1).is_empty());
    }
}
