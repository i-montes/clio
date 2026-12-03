//! `clio-toolhost`: see [`clio_toolhost::cli`] for the arguments; `ssh serve <dir>` is the broker
//! of Clio's ssh agent ([`clio_toolhost::ssh::agent::serve`]).

use clio_toolhost::ssh::agent;

fn main() {
    if let Some(c) = agent::askpass_main() {
        std::process::exit(c);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.as_slice() {
        [ssh, serve, dir] if ssh == "ssh" && serve == "serve" => {
            agent::serve(std::path::Path::new(dir))
        }
        _ => clio_toolhost::cli::run(args),
    };
    if let Err(e) = r {
        eprintln!("clio-toolhost: {e}");
        std::process::exit(2);
    }
}
