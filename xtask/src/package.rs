//! Release files from target\release\OmniTune.exe: the ZIP (self update and Alerion Hub), the
//! setup file (the program under another name) and a SHA-256 file for each.
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;

use crate::root;

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn write_hash(file: &Path) -> Result<(), String> {
    let name = file.file_name().ok_or("no file name")?.to_string_lossy().into_owned();
    let hash: String = Sha256::digest(fs::read(file).map_err(text)?).iter().map(|b| format!("{b:02x}")).collect();
    fs::write(file.with_file_name(format!("{name}.sha256")), format!("{hash}  {name}\n")).map_err(text)
}

pub fn run() -> Result<(), String> {
    let root = root();
    let version = env!("CARGO_PKG_VERSION");
    let recorded = fs::read_to_string(root.join("VERSION")).map_err(text)?;
    if recorded.trim() != version {
        return Err("VERSION and the workspace version in Cargo.toml differ".into());
    }
    let exe = root.join(r"target\release\OmniTune.exe");
    let program = fs::read(&exe).map_err(|_| "missing OmniTune.exe (cargo build --release)")?;
    // A fresh Windows has no Visual C++ runtime: the program must not depend on it.
    let lower = program.to_ascii_lowercase();
    if lower.windows(12).any(|w| w == b"vcruntime140") {
        return Err("OmniTune.exe needs the Visual C++ runtime (build with +crt-static)".into());
    }

    let out = root.join("dist");
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(text)?;

    let zip_path = out.join(format!("OmniTune-v{version}.zip"));
    let mut zip = zip::ZipWriter::new(File::create(&zip_path).map_err(text)?);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for name in ["OmniTune.exe", "VERSION", "Install.ps1", "LICENSE", "THIRD_PARTY_LICENSES.txt", "README.md", "CHANGELOG.md"] {
        let content = if name == "OmniTune.exe" { program.clone() } else { fs::read(root.join(name)).map_err(text)? };
        zip.start_file(name, options).map_err(text)?;
        zip.write_all(&content).map_err(text)?;
    }
    zip.finish().map_err(text)?;

    let setup = out.join(format!("OmniTune-Setup-v{version}.exe"));
    fs::write(&setup, &program).map_err(text)?;
    for file in [&zip_path, &setup] {
        write_hash(file)?;
    }
    for entry in fs::read_dir(&out).map_err(text)?.flatten() {
        println!("{:>12}  {}", entry.metadata().map_err(text)?.len(), entry.file_name().to_string_lossy());
    }
    Ok(())
}
