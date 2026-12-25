//! Folder rights. A normal program must not be able to swap a folder above the installation: what
//! runs from there runs with administrator rights. Only the folder itself is affected, not what is
//! inside it.
use std::io;
use std::path::Path;

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, GetSecurityDescriptorDacl,
    GetSecurityDescriptorOwner, OBJECT_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
};
use windows::core::{BOOL, HSTRING, PWSTR};
use windows_registry::LOCAL_MACHINE;

const OBJECT_INHERIT: u8 = 0x01;
const CONTAINER_INHERIT: u8 = 0x02;
const NO_PROPAGATE: u8 = 0x04;
const INHERIT_ONLY: u8 = 0x08;
/// Delete, delete children, change permissions, take ownership, generic all.
const SWAP_RIGHTS: u32 = 0x40 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x1000_0000;
const SYSTEM: &str = "S-1-5-18";
const ADMINS: &str = "S-1-5-32-544";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Ace {
    deny: bool,
    flags: u8,
    mask: u32,
    sid: String,
}

fn trusted(sid: &str) -> bool {
    sid == SYSTEM || sid == ADMINS || sid == "S-1-3-0"
}

fn trusted_owner(sid: &str) -> bool {
    sid == SYSTEM || sid == ADMINS || sid.starts_with("S-1-5-80-956008885-")
}

/// Lets others swap this folder itself (not only what is below it).
fn open(ace: &Ace) -> bool {
    !ace.deny && !trusted(&ace.sid) && ace.flags & INHERIT_ONLY == 0 && ace.mask & SWAP_RIGHTS != 0
}

/// The same rights for everything below, without the swap rights on the folder itself.
fn closed(aces: &[Ace]) -> Vec<Ace> {
    let mut out = Vec::with_capacity(aces.len() + 2);
    for ace in aces {
        if !open(ace) {
            out.push(ace.clone());
            continue;
        }
        let kept = ace.mask & !SWAP_RIGHTS;
        if kept != 0 {
            out.push(Ace { flags: 0, mask: kept, ..ace.clone() });
        }
        let inherited = ace.flags & (OBJECT_INHERIT | CONTAINER_INHERIT);
        if inherited != 0 {
            out.push(Ace { flags: inherited | (ace.flags & NO_PROPAGATE) | INHERIT_ONLY, ..ace.clone() });
        }
    }
    out
}

fn sddl(aces: &[Ace]) -> String {
    let mut text = String::from("D:P");
    for a in aces {
        let mut flags = String::new();
        for (bit, name) in [(OBJECT_INHERIT, "OI"), (CONTAINER_INHERIT, "CI"), (NO_PROPAGATE, "NP"), (INHERIT_ONLY, "IO")] {
            if a.flags & bit != 0 {
                flags.push_str(name);
            }
        }
        let kind = if a.deny { "D" } else { "A" };
        text.push_str(&format!("({kind};{flags};{:#x};;;{})", a.mask, a.sid));
    }
    text
}

fn win(e: windows::core::Error) -> io::Error {
    io::Error::other(e.message())
}

/// A security descriptor owned by us, freed with LocalFree.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by the API that filled it in.
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

fn take_string(p: PWSTR) -> String {
    // SAFETY: a NUL terminated string the API allocated; freed once.
    unsafe {
        let text = p.to_string().unwrap_or_default();
        LocalFree(Some(HLOCAL(p.0.cast())));
        text
    }
}

fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = PWSTR::null();
    // SAFETY: a valid SID inside a descriptor that outlives the call.
    unsafe { ConvertSidToStringSidW(sid, &mut text) }.map_err(win)?;
    Ok(take_string(text))
}

struct Rights {
    owner: String,
    aces: Vec<Ace>,
    /// Owner and access list as they were, to undo a change by hand.
    text: String,
}

fn read(dir: &Path) -> io::Result<Rights> {
    let name = HSTRING::from(dir.as_os_str());
    let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut owner = PSID::default();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut raw = PSECURITY_DESCRIPTOR::default();
    // SAFETY: out pointers are valid; owner and dacl point into `raw`, which `descriptor` frees.
    unsafe {
        GetNamedSecurityInfoW(&name, SE_FILE_OBJECT, info, Some(&mut owner), None, Some(&mut dacl), None, &mut raw)
            .ok()
            .map_err(win)?;
        let descriptor = Descriptor(raw);
        let mut text = PWSTR::null();
        ConvertSecurityDescriptorToStringSecurityDescriptorW(descriptor.0, SDDL_REVISION_1, info, &mut text, None)
            .map_err(win)?;
        let text = take_string(text);
        // No access list at all means everyone may do everything; refuse rather than guess.
        if dacl.is_null() {
            return Err(io::Error::other("folder has no access list"));
        }
        let mut aces = Vec::new();
        for index in 0..u32::from((*dacl).AceCount) {
            let mut entry = std::ptr::null_mut();
            GetAce(dacl, index, &mut entry).map_err(win)?;
            let header = *entry.cast::<ACE_HEADER>();
            // 0 = allow, 1 = deny; object and conditional entries are not expected on a folder.
            if header.AceType > 1 {
                return Err(io::Error::other("unsupported access list entry"));
            }
            let ace = entry.cast::<ACCESS_ALLOWED_ACE>();
            let sid = PSID(std::ptr::addr_of_mut!((*ace).SidStart).cast());
            aces.push(Ace {
                deny: header.AceType == 1,
                flags: header.AceFlags & 0x0f,
                mask: (*ace).Mask,
                sid: sid_text(sid)?,
            });
        }
        Ok(Rights { owner: sid_text(owner)?, aces, text })
    }
}

/// Owner and access list as SDDL text (for the installation test).
pub fn describe(dir: &Path) -> io::Result<String> {
    read(dir).map(|r| r.text)
}

/// Sets owner and/or a protected access list given as SDDL.
fn write(dir: &Path, text: &str) -> io::Result<()> {
    let name = HSTRING::from(dir.as_os_str());
    let mut raw = PSECURITY_DESCRIPTOR::default();
    // SAFETY: owner and dacl point into `raw`, which `descriptor` frees after the call.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(text), SDDL_REVISION_1, &mut raw, None)
            .map_err(win)?;
        let descriptor = Descriptor(raw);
        let mut owner = PSID::default();
        let mut defaulted = BOOL::default();
        GetSecurityDescriptorOwner(descriptor.0, &mut owner, &mut defaulted).map_err(win)?;
        let mut present = BOOL::default();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut dacl, &mut defaulted).map_err(win)?;
        let mut info = OBJECT_SECURITY_INFORMATION(0);
        if !owner.0.is_null() {
            info |= OWNER_SECURITY_INFORMATION;
        }
        if present.as_bool() {
            info |= DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        }
        SetNamedSecurityInfoW(
            &name,
            SE_FILE_OBJECT,
            info,
            Some(owner),
            None,
            present.as_bool().then_some(dacl.cast_const()),
            None,
        )
        .ok()
        .map_err(win)
    }
}

/// Closes every folder above `root` (not the drive itself) against being renamed or replaced.
pub(super) fn protect_parents(root: &Path, log: &mut dyn FnMut(&str)) -> io::Result<()> {
    // Missing folders are made first: a new one inherits what the drive allows and needs closing too.
    std::fs::create_dir_all(root.parent().ok_or_else(|| io::Error::other("no parent folder"))?)?;
    for dir in root.ancestors().skip(1).filter(|d| d.parent().is_some() && d.is_dir()) {
        let rights = read(dir)?;
        if !rights.aces.iter().any(open) && trusted_owner(&rights.owner) {
            continue;
        }
        log(&format!("Protecting {}, rights before: {}", dir.display(), rights.text));
        let failed = |e: windows_registry::Result<()>| e.map_err(|e| io::Error::other(e.to_string()));
        let kept = LOCAL_MACHINE
            .create(r"SOFTWARE\OmniTune\ProtectedFolders")
            .map_err(|e| io::Error::other(e.to_string()))?;
        let name = dir.display().to_string();
        // The first record is the original state.
        if kept.get_string(&name).is_err() {
            failed(kept.set_string(&name, &rights.text))?;
        }
        write(dir, &format!("O:{ADMINS}{}", sddl(&closed(&rights.aces))))?;
    }
    Ok(())
}

/// The chosen folder: programs and data for administrators, a folder of its own for this account.
pub(super) fn prepare_root(root: &Path) -> io::Result<()> {
    const BASE: &str = "(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
    if !root.is_dir() {
        std::fs::create_dir(root)?;
    }
    write(root, &format!("O:BAD:P{BASE}"))?;
    let sid = crate::optimize::native::own_sid().ok_or_else(|| io::Error::other("own account unknown"))?;
    let mine = root.join("user").join(&sid);
    std::fs::create_dir_all(&mine)?;
    write(&mine, &format!("D:P{BASE}(A;OICI;0x1301bf;;;{sid})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ace(flags: u8, mask: u32, sid: &str) -> Ace {
        Ace { deny: false, flags, mask, sid: sid.into() }
    }

    #[test]
    fn only_the_folder_itself_loses_the_swap_rights() {
        let users = "S-1-5-11";
        let modify = 0x0013_01bf;
        let all = 0x001f_01ff;
        let got = closed(&[
            ace(OBJECT_INHERIT | CONTAINER_INHERIT, modify, users),
            ace(0, all, ADMINS),
            ace(INHERIT_ONLY | OBJECT_INHERIT, modify, users),
        ]);
        assert_eq!(got[0], ace(0, modify & !0x1_0000, users));
        assert_eq!(got[1], ace(INHERIT_ONLY | OBJECT_INHERIT | CONTAINER_INHERIT, modify, users));
        assert_eq!(got[2..], [ace(0, all, ADMINS), ace(INHERIT_ONLY | OBJECT_INHERIT, modify, users)]);
        assert!(!got.iter().any(open));
    }

    #[test]
    fn access_lists_are_written_as_sddl() {
        assert_eq!(
            sddl(&[ace(OBJECT_INHERIT | CONTAINER_INHERIT, 0x1200a9, "S-1-5-32-545")]),
            "D:P(A;OICI;0x1200a9;;;S-1-5-32-545)"
        );
    }

    /// Reading and writing on a real folder of this account: no administrator rights needed.
    #[test]
    fn rights_survive_a_round_trip() {
        let dir = std::env::temp_dir().join(format!("omni-acl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let before = read(&dir).unwrap();
        write(&dir, &sddl(&before.aces)).unwrap();
        assert_eq!(read(&dir).unwrap().aces, before.aces);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
