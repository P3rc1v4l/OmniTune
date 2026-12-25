//! Build tasks: `cargo xtask package | sign | licenses | install-test`.
mod install_test;
mod licenses;
mod package;
mod sign;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("workspace folder").to_path_buf()
}

fn main() -> ExitCode {
    let done = match std::env::args().nth(1).as_deref() {
        Some("package") => package::run(),
        Some("sign") => sign::run(),
        Some("licenses") => licenses::run(),
        Some("install-test") => install_test::run(),
        _ => Err("usage: cargo xtask package | sign | licenses | install-test".to_string()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
