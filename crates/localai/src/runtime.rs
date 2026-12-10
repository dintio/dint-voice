//! The llama.cpp server binary ("runtime"): one pinned release per platform,
//! downloaded from the official GitHub release, verified (archive and server
//! binary SHA-256) and unpacked into the app's data directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use dint_plugin::{PluginError, Result};

/// Pinned llama.cpp release.
pub const VERSION: &str = "b13132";

/// One prebuilt llama.cpp release archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Release {
    pub archive: &'static str,
    pub archive_size: u64,
    pub archive_sha256: &'static str,
    /// Server binary inside the unpacked archive.
    pub server: &'static str,
    pub server_sha256: &'static str,
}

impl Release {
    pub fn url(&self) -> String {
        format!("https://github.com/ggml-org/llama.cpp/releases/download/{VERSION}/{}", self.archive)
    }
    fn is_zip(&self) -> bool {
        self.archive.ends_with(".zip")
    }
}

const fn release(
    archive: &'static str,
    archive_size: u64,
    archive_sha256: &'static str,
    server: &'static str,
    server_sha256: &'static str,
) -> Release {
    Release { archive, archive_size, archive_sha256, server, server_sha256 }
}

/// The release for `os`/`arch` (`std::env::consts` names), if llama.cpp ships one.
pub fn release_for(os: &str, arch: &str) -> Option<Release> {
    Some(match (os, arch) {
        ("macos", "aarch64") => release(
            "llama-b13132-bin-macos-arm64.tar.gz",
            17_266_103,
            "32af61fb235f2cced4a291977c425926884e6f2dc59bdd72017fa8285cabe7db",
            "llama-b13132/llama-server",
            "4f93ed7028b726f0df2db407d81621d939c7afff92625abd48ae1bba8f74bed6",
        ),
        ("macos", "x86_64") => release(
            "llama-b13132-bin-macos-x64.tar.gz",
            12_840_545,
            "74bfdbd08e8443ed6773c5027c9b2b9b71a5c557da68e95fffae665fa7d7cc34",
            "llama-b13132/llama-server",
            "83e211eeb61dc75f459b0e0f1b95af286ecf7eca054471201a71f341a6fd618c",
        ),
        ("linux", "x86_64") => release(
            "llama-b13132-bin-ubuntu-x64.tar.gz",
            23_861_853,
            "881768c96a88784bfd9e90e68855612ab3929a03c2e58c80b5492fa396588529",
            "llama-b13132/llama-server",
            "01a846f3c478d48f3254abb754b9c88fc808991b0b195f476dc193fbac9f3f64",
        ),
        ("linux", "aarch64") => release(
            "llama-b13132-bin-ubuntu-arm64.tar.gz",
            19_395_987,
            "105f9a985ce132f829be58218726fa32b23a5ab438953769ae76ba25cec7bd1c",
            "llama-b13132/llama-server",
            "ec24811beb304672fedf82397a36528c7bbda374a907a8241ab13ebae1a1c055",
        ),
        ("windows", "x86_64") => release(
            "llama-b13132-bin-win-cpu-x64.zip",
            25_646_806,
            "a6e7c6fc3473e09dd2af53cb6a1ee5db97278afa27e8e423d88098e698819938",
            "llama-server.exe",
            "dbd2dcc9891c7c88565d42cbb37580fa1ac1b70bd9a5a6d4198259547f6be178",
        ),
        ("windows", "aarch64") => release(
            "llama-b13132-bin-win-cpu-arm64.zip",
            13_661_978,
            "e85df35da88f54d442ac70f3189ed18a815c6b8f12c609590139e5003e5dfee0",
            "llama-server.exe",
            "84e08dbf993fa45571aadd4e0b564174aff7631dcf0d28029b2a20412b4b6e2b",
        ),
        _ => return None,
    })
}

/// The release for this computer.
pub fn current() -> Option<Release> {
    release_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn failed(msg: impl Into<String>) -> PluginError {
    PluginError::Failed(msg.into())
}

/// `<root>/runtime/<VERSION>`.
pub fn install_dir(root: &Path) -> PathBuf {
    root.join("runtime").join(VERSION)
}

/// Path of the server binary (whether or not it is installed).
pub fn server_path(root: &Path, rel: &Release) -> PathBuf {
    install_dir(root).join(rel.server)
}

/// The runtime is unpacked (the binary checksum is checked again at every start).
pub fn is_installed(root: &Path, rel: &Release) -> bool {
    server_path(root, rel).is_file()
}

/// Download, verify and unpack `rel` into [`install_dir`]. Older versions are removed.
pub fn install(
    root: &Path,
    rel: &Release,
    progress: &mut dyn FnMut(u64, Option<u64>),
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    let server = server_path(root, rel);
    if server.is_file() {
        return Ok(server);
    }
    let runtime = root.join("runtime");
    fs::create_dir_all(&runtime).map_err(|e| failed(format!("cannot create {}: {e}", runtime.display())))?;
    let archive = runtime.join(rel.archive);
    dint_engine::fetch(
        &archive,
        &rel.url(),
        Some(rel.archive_size),
        Some(rel.archive_sha256),
        progress,
        cancel,
    )?;
    let staging = runtime.join(format!("{VERSION}.unpacking"));
    let _ = fs::remove_dir_all(&staging);
    let unpacked = unpack(&archive, &staging, rel.is_zip());
    let _ = fs::remove_file(&archive);
    if let Err(e) = unpacked {
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }
    let staged_server = staging.join(rel.server);
    let sum = dint_exec::sha256_file(&staged_server)
        .map_err(|e| failed(format!("llama-server missing in {}: {e}", rel.archive)))?;
    if !sum.eq_ignore_ascii_case(rel.server_sha256) {
        let _ = fs::remove_dir_all(&staging);
        return Err(failed(format!(
            "llama-server checksum mismatch: expected {}, got {sum}",
            rel.server_sha256
        )));
    }
    let dest = install_dir(root);
    let _ = fs::remove_dir_all(&dest);
    fs::rename(&staging, &dest).map_err(|e| failed(format!("cannot move runtime into place: {e}")))?;
    remove_old_versions(&runtime);
    Ok(server)
}

fn remove_old_versions(runtime: &Path) {
    let Ok(entries) = fs::read_dir(runtime) else { return };
    for e in entries.flatten() {
        let name = e.file_name();
        if name != VERSION && e.path().is_dir() {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

/// Unpack a `.tar.gz` or `.zip`. Both readers refuse entries outside `dest`.
fn unpack(archive: &Path, dest: &Path, zip: bool) -> Result<()> {
    let f = fs::File::open(archive).map_err(|e| failed(format!("cannot open {}: {e}", archive.display())))?;
    fs::create_dir_all(dest).map_err(|e| failed(format!("cannot create {}: {e}", dest.display())))?;
    if zip {
        let mut z = zip::ZipArchive::new(f).map_err(|e| failed(format!("bad runtime archive: {e}")))?;
        z.extract(dest).map_err(|e| failed(format!("unpacking the runtime failed: {e}")))?;
    } else {
        let mut t = tar::Archive::new(flate2::read::GzDecoder::new(f));
        t.set_preserve_permissions(true);
        t.unpack(dest).map_err(|e| failed(format!("unpacking the runtime failed: {e}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_desktop_platform_has_a_release() {
        for (os, arch) in [
            ("macos", "aarch64"),
            ("macos", "x86_64"),
            ("linux", "x86_64"),
            ("linux", "aarch64"),
            ("windows", "x86_64"),
            ("windows", "aarch64"),
        ] {
            let r = release_for(os, arch).unwrap();
            assert!(r.archive.contains(VERSION), "{os}/{arch}");
            assert_eq!(r.archive_sha256.len(), 64);
            assert_eq!(r.server_sha256.len(), 64);
            assert_eq!(r.server.ends_with(".exe"), os == "windows");
            assert!(r.url().starts_with("https://github.com/ggml-org/llama.cpp/releases/download/"));
        }
        assert!(release_for("freebsd", "x86_64").is_none());
    }

    #[test]
    fn unpacks_tar_gz_and_keeps_the_mode() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("a.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(fs::File::create(&archive).unwrap(), Default::default());
            let mut b = tar::Builder::new(gz);
            let data = b"#!/bin/sh\n";
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o755);
            h.set_cksum();
            b.append_data(&mut h, "llama-x/llama-server", &data[..]).unwrap();
            b.into_inner().unwrap().finish().unwrap();
        }
        let out = dir.path().join("out");
        unpack(&archive, &out, false).unwrap();
        let p = out.join("llama-x/llama-server");
        assert!(p.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o111, 0o111);
        }
    }

    #[test]
    fn unpacks_zip() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("a.zip");
        {
            let mut z = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
            z.start_file("llama-server.exe", zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"MZ").unwrap();
            z.finish().unwrap();
        }
        let out = dir.path().join("out");
        unpack(&archive, &out, true).unwrap();
        assert_eq!(fs::read(out.join("llama-server.exe")).unwrap(), b"MZ");
    }
}
