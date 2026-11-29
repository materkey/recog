//! Update an unpacked release from the same assets the Homebrew formula uses.
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const REPO: &str = "github.com/materkey/recog";

/// gh owns authentication and redirect handling. Bound stdout before decoding
/// metadata or unpacking an asset, including when the remote sends no length.
fn gh(args: &[&str], limit: u64) -> Result<Vec<u8>> {
    let mut child = Command::new("gh")
        .args(["release"])
        .args(args)
        .args(["--repo", REPO])
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Cannot run gh ({e}). Install GitHub CLI and use gh auth login."))?;
    let mut bytes = Vec::new();
    let result = child.stdout.take().unwrap().take(limit + 1).read_to_end(&mut bytes);
    if result.is_err() || bytes.len() as u64 > limit {
        let _ = child.kill();
        let _ = child.wait();
        result?;
        return Err("Release asset exceeds its size limit".into());
    }
    if !child.wait()?.success() {
        return Err("Could not read the private Recog release. Check gh auth status and repository access.".into());
    }
    Ok(bytes)
}

fn asset(tag: &str, name: &str, limit: u64) -> Result<Vec<u8>> {
    gh(&["download", tag, "--pattern", name, "--output", "-"], limit)
}

pub(super) fn update(root: &Path, args: &[String]) -> Result<()> {
    let latest = gh(&["view", "--json", "tagName", "--jq", ".tagName"], 1024)?;
    let tag = release_tag(&latest)?;
    if fs::read_to_string(root.join("recog-release"))?.trim() == tag {
        println!("Already on {tag}");
        return Ok(());
    }
    install(tag, args)
}

/// The release `tag` for this platform, verified, unpacked and set up by its own binary.
fn install(tag: &str, args: &[String]) -> Result<()> {
    let name = format!("recog-{tag}-{}.tar.gz", platform()?);
    let archive = verified_archive(tag, &name)?;
    let staging = tempfile::tempdir()?;
    let next = unpack(staging.path(), &name, &archive, tag)?;
    set_up(&next, args)
}

/// The archive `name` of release `tag`, whose hash must be the one its `SHA256SUMS` lists.
fn verified_archive(tag: &str, name: &str) -> Result<Vec<u8>> {
    let sums = asset(tag, "SHA256SUMS", 1 << 20)?;
    let hash = checksum(std::str::from_utf8(&sums)?, name).ok_or("Release checksum is missing")?;
    let archive = asset(tag, name, 256 << 20)?;
    if format!("{:x}", Sha256::digest(&archive)) != hash {
        return Err("Release checksum mismatch".into());
    }
    Ok(archive)
}

fn set_up(next: &Path, args: &[String]) -> Result<()> {
    let outcome = Command::new(next.join("bin/recog")).arg("setup").args(args).status()?;
    if !outcome.success() {
        return Err(format!("Release setup exited with {outcome}").into());
    }
    Ok(())
}

/// The latest release's tag, refused unless it is a plain `v…` name.
fn release_tag(latest: &[u8]) -> Result<&str> {
    let tag = std::str::from_utf8(latest)?.trim();
    if !tag.starts_with('v') || !tag.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)) {
        return Err("Invalid release tag".into());
    }
    Ok(tag)
}

fn platform() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("macos-arm64"),
        ("linux", "x86_64") => Ok("linux-x86_64"),
        _ => Err("No release archive for this platform".into()),
    }
}

/// The hash `SHA256SUMS` lists for `name`.
fn checksum<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.split_once(' ')?;
        (file.trim().trim_start_matches("./") == name && hash.len() == 64).then_some(hash)
    })
}

/// The verified archive unpacked under `staging`: its `recog` directory, which must
/// hold the release it was downloaded as.
fn unpack(staging: &Path, name: &str, archive: &[u8], tag: &str) -> Result<std::path::PathBuf> {
    let path = staging.join(name);
    fs::write(&path, archive)?;
    let result = Command::new("tar").arg("-xzf").arg(path).arg("-C").arg(staging).status()?;
    if !result.success() {
        return Err(io::Error::other("Could not unpack the verified release").into());
    }
    let next = staging.join("recog");
    if fs::read_to_string(next.join("recog-release"))?.trim() != tag {
        return Err("Archive version does not match release".into());
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_release_when_read_then_only_a_plain_version_tag_is_taken() {
        assert_eq!(release_tag(b"v1.2.3\n").unwrap(), "v1.2.3");
        for bad in [&b"1.2.3"[..], b"v1/../x", b"v1 2", b"\xff"] {
            assert!(release_tag(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn checksums_when_searched_then_the_full_hash_of_that_archive_only() {
        let hash = "a".repeat(64);
        let sums = format!("{hash}  ./recog-v1-linux-x86_64.tar.gz\nshort  recog-v1-macos-arm64.tar.gz\n");
        assert_eq!(checksum(&sums, "recog-v1-linux-x86_64.tar.gz"), Some(hash.as_str()));
        assert_eq!(checksum(&sums, "recog-v1-macos-arm64.tar.gz"), None);
        assert_eq!(checksum(&sums, "other.tar.gz"), None);
    }

    #[test]
    fn unpacked_release_when_set_up_then_its_own_setup_decides_the_outcome() {
        use std::os::unix::fs::PermissionsExt;
        let next = tempfile::tempdir().unwrap();
        fs::create_dir_all(next.path().join("bin")).unwrap();
        let program = next.path().join("bin/recog");
        for (code, ok) in [(0, true), (3, false)] {
            fs::write(&program, format!("#!/bin/sh\n[ \"$1 $2\" = \"setup --force\" ] || exit 9\nexit {code}\n"))
                .unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(set_up(next.path(), &["--force".to_owned()]).is_ok(), ok);
        }
    }

    #[test]
    fn this_host_when_naming_its_archive_then_a_known_platform() {
        assert!(matches!(platform().unwrap(), "macos-arm64" | "linux-x86_64"));
    }

    fn archive(release: &str) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("recog")).unwrap();
        fs::write(dir.path().join("recog/recog-release"), release).unwrap();
        let out = Command::new("tar").arg("-czf").arg("-").arg("-C").arg(dir.path()).arg("recog").output().unwrap();
        assert!(out.status.success());
        out.stdout
    }

    #[test]
    fn verified_archive_when_unpacked_then_its_release_must_be_the_tag() {
        let staging = tempfile::tempdir().unwrap();
        let next = unpack(staging.path(), "a.tar.gz", &archive("v2\n"), "v2").unwrap();
        assert_eq!(next, staging.path().join("recog"));
        let other = tempfile::tempdir().unwrap();
        assert!(unpack(other.path(), "a.tar.gz", &archive("v1\n"), "v2").unwrap_err().to_string().contains("match"));
        assert!(unpack(other.path(), "b.tar.gz", b"not gzip", "v2").is_err());
    }
}
