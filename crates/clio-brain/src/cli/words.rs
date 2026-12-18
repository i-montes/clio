//! The language of Clio's own words on screen: the one the installer saved (`ui.language`), else
//! English. Set once when a command starts; what the model writes follows the person, not this.
//! `tr!` and `pick` keep both languages next to where the words are used, and `format!` checks
//! the arguments of each.

use std::sync::atomic::{AtomicBool, Ordering};

use super::home::Dirs;
use super::setup::text::Lang;

static SPANISH: AtomicBool = AtomicBool::new(false);

/// Takes the saved language for the rest of this process.
pub fn init(dirs: &Dirs) {
    set(Lang::saved(dirs).unwrap_or(Lang::En));
}

pub fn set(l: Lang) {
    SPANISH.store(l == Lang::Es, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    #[cfg(test)]
    if let Some(l) = HERE.get() {
        return l;
    }
    if SPANISH.load(Ordering::Relaxed) {
        Lang::Es
    } else {
        Lang::En
    }
}

#[cfg(test)]
thread_local! {
    static HERE: std::cell::Cell<Option<Lang>> = const { std::cell::Cell::new(None) };
}

/// Tests: `l` for this thread alone (`None`: the process's again), so a test in Spanish leaves
/// the others, run at the same time, in English.
#[cfg(test)]
pub fn here(l: Option<Lang>) {
    HERE.set(l);
}

/// `es` in Spanish, `en` otherwise.
pub fn pick(es: &'static str, en: &'static str) -> &'static str {
    if lang() == Lang::Es { es } else { en }
}

/// `format!` in the screen's language: `tr!("hola {x}", "hello {x}")`, arguments shared.
/// `tr!(@lang; "hola", "hello")` picks by `lang` instead: one function serves the person and,
/// with `Lang::En`, the model.
#[macro_export]
macro_rules! tr {
    (@$l:expr; $es:literal, $en:literal $($args:tt)*) => {
        if $l == $crate::cli::setup::text::Lang::Es {
            format!($es $($args)*)
        } else {
            format!($en $($args)*)
        }
    };
    ($es:literal, $en:literal $($args:tt)*) => {
        if $crate::cli::words::lang() == $crate::cli::setup::text::Lang::Es {
            format!($es $($args)*)
        } else {
            format!($en $($args)*)
        }
    };
}
