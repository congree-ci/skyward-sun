//! The networks the recovery was told to remember, so that it joins one as it
//! starts without a password typed: kept on /metadata beside the settings and
//! the screen lock, root's alone, since a network's password is the network's.
//!
//! The file is a line a network: its name as the access point sends it and
//! its password, both in hex, so that no name or password needs escaping, and
//! how it is protected, as the supplicant names it. The newest is first.

#[cfg(any(target_os = "android", test))]
use anyhow::{Context, Result};
#[cfg(any(target_os = "android", test))]
use skyward_net::supplicant::Security;
#[cfg(any(target_os = "android", test))]
use std::fs::{self, File};
#[cfg(any(target_os = "android", test))]
use std::io::{ErrorKind, Write};
#[cfg(any(target_os = "android", test))]
use std::os::unix::fs::PermissionsExt;
#[cfg(any(target_os = "android", test))]
use std::path::Path;

#[cfg(target_os = "android")]
const METADATA: &str = "/metadata";
#[cfg(target_os = "android")]
const FOLDER: &str = "/metadata/skyward";
#[cfg(target_os = "android")]
const FILE: &str = "/metadata/skyward/wifi";

/// A network remembered: its name as the access point sends it, how it is
/// protected, and the password it takes. On a computer the format of the
/// file they are kept in is all there is to read: the phone alone reads it.
#[cfg(any(target_os = "android", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub ssid: Vec<u8>,
    pub security: Security,
    pub password: String,
    // The name the pages call it, which is the access point's own where it
    // sends one a reader can read.
    pub name: String,
}

/// The networks remembered, newest first: none where the file is not there,
/// or holds nothing a reader can take.
#[cfg(target_os = "android")]
pub fn read() -> Vec<Saved> {
    match with_metadata(|| read_file(Path::new(FOLDER))) {
        Ok(saved) => saved,
        Err(e) => {
            let _ = skyward_sys::kmsg(&format!("the networks remembered were not read: {e:#}"));
            Vec::new()
        }
    }
}

/// Remember `network`, in place of what was remembered of the same name.
#[cfg(target_os = "android")]
pub fn save(network: &Saved) -> Result<Vec<Saved>> {
    with_metadata(|| {
        let mut saved = read_file(Path::new(FOLDER))?;
        saved.retain(|s| s.ssid != network.ssid);
        saved.insert(0, network.clone());
        skyward_block::mount::with_writable(Path::new(METADATA), || write_file(Path::new(FOLDER), &saved))?;
        Ok(saved)
    })
}

/// Forget every network remembered: the recovery joins none of them by
/// itself any more.
#[cfg(target_os = "android")]
pub fn forget() -> Result<()> {
    with_metadata(|| {
        skyward_block::mount::with_writable(Path::new(METADATA), || {
            match fs::remove_file(FILE) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e).with_context(|| format!("remove {FILE}")),
            }?;
            File::open(FOLDER).and_then(|folder| folder.sync_all()).with_context(|| format!("write {FOLDER}"))
        })
    })
}

/// Forget the network `ssid`: its password goes with it, so no start joins
/// it by itself, and the others remembered stay. The last one gone, the
/// file goes too.
#[cfg(target_os = "android")]
pub fn forget_network(ssid: &[u8]) -> Result<Vec<Saved>> {
    with_metadata(|| skyward_block::mount::with_writable(Path::new(METADATA), || forget_in(Path::new(FOLDER), ssid)))
}

/// [`forget_network`] in `folder`.
#[cfg(any(target_os = "android", test))]
fn forget_in(folder: &Path, ssid: &[u8]) -> Result<Vec<Saved>> {
    let mut saved = read_file(folder)?;
    saved.retain(|s| s.ssid != ssid);
    if saved.is_empty() {
        match fs::remove_file(folder.join("wifi")) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("remove {}", folder.join("wifi").display())),
        }?;
        File::open(folder).and_then(|folder| folder.sync_all()).with_context(|| format!("write {}", folder.display()))?;
    } else {
        write_file(folder, &saved)?;
    }
    Ok(saved)
}

/// What `folder` holds, in the order the file keeps them.
#[cfg(any(target_os = "android", test))]
fn read_file(folder: &Path) -> Result<Vec<Saved>> {
    let text = match fs::read_to_string(folder.join("wifi")) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("read {}", folder.join("wifi").display())),
    };
    let mut saved = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let mut fields = line.split('\t');
        let (Some(ssid), Some(security), Some(password)) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        let (Some(ssid), Some(security), Some(password)) = (from_hex(ssid), by_name(security), from_hex(password)) else {
            continue;
        };
        let password = String::from_utf8(password).unwrap_or_default();
        let name = String::from_utf8_lossy(&ssid).into_owned();
        saved.push(Saved { ssid, security, password, name });
    }
    Ok(saved)
}

#[cfg(any(target_os = "android", test))]
fn write_file(folder: &Path, saved: &[Saved]) -> Result<()> {
    fs::create_dir_all(folder).with_context(|| format!("make {}", folder.display()))?;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).with_context(|| format!("close {}", folder.display()))?;
    let writing = folder.join("wifi.new");
    let mut file = File::create(&writing).with_context(|| format!("make {}", writing.display()))?;
    for network in saved {
        let line = format!(
            "{}\t{}\t{}\n",
            to_hex(&network.ssid),
            name_of(network.security),
            to_hex(network.password.as_bytes())
        );
        file.write_all(line.as_bytes()).with_context(|| format!("write {}", writing.display()))?;
    }
    file.sync_all().with_context(|| format!("write {}", writing.display()))?;
    fs::set_permissions(&writing, fs::Permissions::from_mode(0o600)).with_context(|| format!("close {}", writing.display()))?;
    fs::rename(&writing, folder.join("wifi")).with_context(|| format!("move {} over {}", writing.display(), folder.join("wifi").display()))?;
    File::open(folder).and_then(|folder| folder.sync_all()).with_context(|| format!("write {}", folder.display()))
}

/// How the supplicant names the protection `security`.
#[cfg(any(target_os = "android", test))]
fn name_of(security: Security) -> &'static str {
    match security {
        Security::Open => "open",
        Security::Owe => "owe",
        Security::Wep => "wep",
        Security::Psk => "psk",
        Security::Sae => "sae",
        Security::PskSae => "psk-sae",
        Security::Enterprise => "enterprise",
    }
}

/// The protection named `name`, where it is one this file knows.
#[cfg(any(target_os = "android", test))]
fn by_name(name: &str) -> Option<Security> {
    Some(match name {
        "open" => Security::Open,
        "owe" => Security::Owe,
        "wep" => Security::Wep,
        "psk" => Security::Psk,
        "sae" => Security::Sae,
        "psk-sae" => Security::PskSae,
        "enterprise" => Security::Enterprise,
        _ => return None,
    })
}

/// `bytes` as the pairs of digits the file keeps them in.
#[cfg(any(target_os = "android", test))]
fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes `text` names, where every pair is two digits.
#[cfg(any(target_os = "android", test))]
fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok()).collect()
}

/// Do `work` on /metadata, mounted read-only for the moment where it is not
/// mounted, as in fastboot, and taken away again after.
#[cfg(target_os = "android")]
fn with_metadata<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    use skyward_block::mount;
    let at = Path::new(METADATA);
    if mount::is_mount_point(at)? {
        return work();
    }
    mount::mount_ro(&Path::new(skyward_block::BY_NAME).join("metadata"), at)?;
    let done = work();
    mount::umount(at)?;
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_network_kept_is_read_back_as_it_was_and_the_newest_comes_first() {
        let dir = tempfile::tempdir().unwrap();
        let cafe = Saved { ssid: b"Skyward-Open".to_vec(), name: "Skyward-Open".into(), security: Security::Open, password: String::new() };
        let home = Saved { ssid: b"home".to_vec(), name: "home".into(), security: Security::Psk, password: "secret12".into() };
        write_file(dir.path(), &[home.clone(), cafe.clone()]).unwrap();
        assert_eq!(read_file(dir.path()).unwrap(), [home, cafe]);
    }

    #[test]
    fn a_name_a_password_or_a_protection_that_does_not_read_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let mut text = String::new();
        text.push_str(&format!("{}\tpsk\t{}\n", to_hex(b"good"), to_hex(b"secret12")));
        text.push_str("not hex\tpsk\t\n");
        text.push_str(&format!("{}\tnonsense\t{}\n", to_hex(b"odd"), to_hex(b"x")));
        text.push('\n');
        fs::write(dir.path().join("wifi"), text).unwrap();
        let saved = read_file(dir.path()).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!((saved[0].name.as_str(), saved[0].security), ("good", Security::Psk));
    }

    #[test]
    fn a_network_saved_again_takes_the_place_of_the_one_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut home = Saved { ssid: b"home".to_vec(), name: "home".into(), security: Security::Psk, password: "secret12".into() };
        write_file(dir.path(), &[home.clone()]).unwrap();
        home.password = "secret34".into();
        let mut saved = read_file(dir.path()).unwrap();
        saved.retain(|s| s.ssid != home.ssid);
        saved.insert(0, home.clone());
        write_file(dir.path(), &saved).unwrap();
        assert_eq!(read_file(dir.path()).unwrap(), [home], "one network, its new password");
    }

    #[test]
    fn forgetting_a_network_takes_its_password_and_leaves_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let cafe = Saved { ssid: b"Skyward-Open".to_vec(), name: "Skyward-Open".into(), security: Security::Open, password: String::new() };
        let home = Saved { ssid: b"home".to_vec(), name: "home".into(), security: Security::Psk, password: "secret12".into() };
        write_file(dir.path(), &[home.clone(), cafe.clone()]).unwrap();
        assert_eq!(forget_in(dir.path(), b"home").unwrap().as_slice(), std::slice::from_ref(&cafe), "the other stays");
        assert_eq!(read_file(dir.path()).unwrap().as_slice(), std::slice::from_ref(&cafe));
        // The last one gone, the file goes with it.
        assert_eq!(forget_in(dir.path(), b"Skyward-Open").unwrap(), []);
        assert!(!dir.path().join("wifi").exists(), "no networks, no file");
    }
}
