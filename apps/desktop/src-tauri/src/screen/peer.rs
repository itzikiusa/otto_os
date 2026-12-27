//! Is the program behind desktop.sock really Otto's own daemon? What it asks
//! for runs with the Screen Recording and control permissions a person gave
//! Otto.app, so another program of the same user must not be able to borrow
//! them with a socket of its own.

use objc2_foundation::{NSData, NSDictionary, NSString};
use std::ffi::c_void;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::ptr::null;
use std::sync::OnceLock;

type Cf = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(object: *mut c_void);
}
#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecGuestAttributeAudit: Cf;
    fn SecCodeCopySelf(flags: u32, code: *mut Cf) -> i32;
    fn SecCodeCopyStaticCode(code: Cf, flags: u32, on_disk: *mut Cf) -> i32;
    fn SecCodeCopyDesignatedRequirement(on_disk: Cf, flags: u32, requirement: *mut Cf) -> i32;
    fn SecRequirementCopyString(requirement: Cf, flags: u32, text: *mut Cf) -> i32;
    fn SecRequirementCreateWithString(text: Cf, flags: u32, requirement: *mut Cf) -> i32;
    fn SecCodeCopyGuestWithAttributes(host: Cf, who: Cf, flags: u32, code: *mut Cf) -> i32;
    fn SecCodeCheckValidity(code: Cf, flags: u32, requirement: Cf) -> i32;
}

/// An object from a "Copy" or "Create" function, released once.
struct Owned(Cf);

impl Owned {
    fn from(call: impl FnOnce(*mut Cf) -> i32) -> Option<Self> {
        let mut object = null();
        let status = call(&mut object);
        // Lazy: a `Self` around nothing would be released, which ends the app.
        (status == 0 && !object.is_null()).then(|| Self(object))
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: owned since `from`, and released only here.
        unsafe { CFRelease(self.0.cast_mut()) };
    }
}

/// What macOS knows this app by: its identifier and certificate.
fn own_requirement() -> Option<String> {
    // SAFETY: each call gets live objects and a place for one new object.
    unsafe {
        let code = Owned::from(|out| SecCodeCopySelf(0, out))?;
        let on_disk = Owned::from(|out| SecCodeCopyStaticCode(code.0, 0, out))?;
        let requirement = Owned::from(|out| SecCodeCopyDesignatedRequirement(on_disk.0, 0, out))?;
        let text = Owned::from(|out| SecRequirementCopyString(requirement.0, 0, out))?;
        // A CFString is an NSString.
        Some((*text.0.cast::<NSString>()).to_string())
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Expect {
    /// A development build without a certificate has nothing to compare.
    AnyProgram,
    Signed(String),
    Nobody,
}

/// The daemon is signed with the app's certificate under the name `ottod`.
fn expected(own: Option<&str>) -> Expect {
    const APP: &str = "identifier \"com.otto.app\"";
    match own {
        Some(own) if own.contains("certificate") || own.contains("anchor") => {
            if own.contains(APP) {
                Expect::Signed(own.replace(APP, "identifier \"ottod\""))
            } else {
                Expect::Nobody
            }
        }
        _ => Expect::AnyProgram,
    }
}

/// The process at the other end, in a form that a reused process id cannot fake.
fn audit_token(socket: BorrowedFd<'_>) -> Option<[u8; 32]> {
    let mut token = [0u8; 32];
    let mut length = token.len() as libc::socklen_t;
    // SAFETY: an open socket and room for an audit_token_t (eight u32).
    let status = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERTOKEN,
            token.as_mut_ptr().cast(),
            &mut length,
        )
    };
    (status == 0 && length as usize == token.len()).then_some(token)
}

fn meets(token: &[u8; 32], requirement: &str) -> bool {
    let text = NSString::from_str(requirement);
    let token = NSData::with_bytes(token);
    // SAFETY: Foundation objects stand in for their Core Foundation types and
    // live until the end of this block.
    unsafe {
        let who =
            NSDictionary::from_slices(&[&*kSecGuestAttributeAudit.cast::<NSString>()], &[&*token]);
        let Some(requirement) = Owned::from(|out| {
            SecRequirementCreateWithString(std::ptr::from_ref(&*text).cast(), 0, out)
        }) else {
            return false;
        };
        let Some(code) = Owned::from(|out| {
            SecCodeCopyGuestWithAttributes(null(), std::ptr::from_ref(&*who).cast(), 0, out)
        }) else {
            return false;
        };
        SecCodeCheckValidity(code.0, 0, requirement.0) == 0
    }
}

/// Reads the program's signature from disk: not for an async thread.
pub fn is_daemon(socket: BorrowedFd<'_>) -> bool {
    static EXPECTED: OnceLock<Expect> = OnceLock::new();
    match EXPECTED.get_or_init(|| expected(own_requirement().as_deref())) {
        Expect::AnyProgram => true,
        Expect::Nobody => false,
        Expect::Signed(requirement) => {
            audit_token(socket).is_some_and(|token| meets(&token, requirement))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;

    #[test]
    fn the_daemon_must_carry_the_apps_certificate() {
        let own = r#"identifier "com.otto.app" and anchor apple generic and certificate leaf[subject.OU] = NSKUVJ8W7A"#;
        assert_eq!(
            expected(Some(own)),
            Expect::Signed(
                r#"identifier "ottod" and anchor apple generic and certificate leaf[subject.OU] = NSKUVJ8W7A"#
                    .into()
            )
        );
        let local = r#"identifier "com.otto.app" and certificate leaf = H"aa11""#;
        assert_eq!(
            expected(Some(local)),
            Expect::Signed(r#"identifier "ottod" and certificate leaf = H"aa11""#.into())
        );
    }

    #[test]
    fn only_a_build_without_a_certificate_skips_the_check() {
        assert_eq!(expected(None), Expect::AnyProgram);
        assert_eq!(expected(Some(r#"cdhash H"0011""#)), Expect::AnyProgram);
        // Signed, but not as Otto: nothing to trust it for.
        assert_eq!(
            expected(Some(r#"identifier "other" and certificate leaf = H"aa""#)),
            Expect::Nobody
        );
    }

    #[test]
    fn macos_tells_who_is_at_the_other_end() {
        let (here, _there) = UnixStream::pair().unwrap();
        let token = audit_token(here.as_fd()).expect("a connected local socket has a peer");
        // This test is the peer, and it is not signed by Apple.
        assert!(!meets(&token, "anchor apple"));
        assert!(!meets(&token, "not a requirement ("));
    }
}
