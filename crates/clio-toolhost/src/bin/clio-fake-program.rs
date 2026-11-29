//! The tests' stand-in for a client (S-75, S-76): one native program that only prints. It is never
//! released (the release builds `clio` and `clio-vault` by name). It prints the file it runs from,
//! its size, its `PATH` and its arguments, then does what `$HOME/.fake/<its file's name>` says,
//! one step a line: `cat FILE` prints a file it can read, `write FILE TEXT` writes one, `run NAME`
//! runs a program from `PATH` (`NO-NAME` when there is none), `exit N` ends with that code.
#![allow(
    clippy::disallowed_methods,
    reason = "a test's stand-in for a client: it starts programs as a client would, never for Clio"
)]

use std::process::{Command, exit};

fn main() {
    let me = std::fs::read_link("/proc/self/exe").unwrap_or_default();
    let size = std::fs::metadata(&me).map_or(0, |m| m.len());
    println!("ran {}", me.display());
    println!("size {size}");
    println!("path {}", std::env::var("PATH").unwrap_or_default());
    let args: Vec<String> = std::env::args().skip(1).collect();
    println!("args {}", args.join(" "));
    let (Some(home), Some(name)) = (std::env::var_os("HOME"), me.file_name()) else {
        return;
    };
    let steps = std::path::Path::new(&home).join(".fake").join(name);
    for line in std::fs::read_to_string(steps).unwrap_or_default().lines() {
        match line.split_once(' ') {
            Some(("cat", file)) => {
                if let Ok(text) = std::fs::read_to_string(file) {
                    print!("{text}");
                }
            }
            Some(("write", rest)) => {
                if let Some((file, text)) = rest.split_once(' ') {
                    let _ = std::fs::write(file, text);
                }
            }
            Some(("run", prog)) if Command::new(prog).status().is_err() => {
                println!("NO-{prog}");
            }
            Some(("exit", n)) => exit(n.parse().unwrap_or(1)),
            _ => {}
        }
    }
}
