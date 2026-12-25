//! `conch-headless`: run a shell or command in a Conch terminal session and print the screen.
//!
//! A tool for development and testing: it exercises the whole stack (pseudo-terminal, IO
//! thread, libghostty-vt, and with `--png` the renderer) without any window. Run `conch-headless --help` for usage.

mod args;
mod run;
mod screenshot;

use std::process::ExitCode;

use args::Parsed;

fn main() -> ExitCode {
    let parsed = args::parse(std::env::args().skip(1), std::env::var("SHELL").ok());
    match parsed {
        Ok(Parsed::Run(options)) => run::run(&options),
        Ok(Parsed::Help) => {
            println!("{}", args::USAGE);
            ExitCode::SUCCESS
        }
        Ok(Parsed::Version) => {
            println!(
                "conch-headless {} (libghostty-vt {})",
                conch_core::VERSION,
                conch_vt::LIBGHOSTTY_VT_VERSION
            );
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("conch-headless: {message}\n\n{}", args::USAGE);
            ExitCode::from(2)
        }
    }
}
