//! Certificate pinning for room invitations and paired remote Otto windows.
//!
//! An Otto's network listener serves HTTPS with a SELF-SIGNED certificate.
//! WKWebView refuses it without a prompt (a blank room window), and wry
//! exposes no certificate-challenge hook. The invitation itself carries the
//! host certificate's SHA-256 (`#/room/<id>/<code>/<sha256>`, minted by the
//! host next to the invite code), so the joining app can accept EXACTLY that
//! certificate for EXACTLY that host:port — and nothing else.
//!
//! `-webView:didReceiveAuthenticationChallenge:completionHandler:` is added to
//! wry's navigation-delegate class (it implements none). Every challenge that
//! is not a server-trust challenge for a pinned host:port gets WebKit's
//! default handling, so all other sites keep normal certificate validation.
#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::sync::{Mutex, OnceLock};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};

/// `host:port` → pinned leaf-certificate SHA-256.
static PINS: OnceLock<Mutex<HashMap<String, [u8; 32]>>> = OnceLock::new();
static INSTALLED: OnceLock<()> = OnceLock::new();

/// A paired computer has its own isolated WebKit data store and a
/// single pin scoped to that exact webview. Never add these to room PINS.
pub enum ViewTrust {
    System,
    Pinned {
        host: String,
        port: u16,
        fingerprint: [u8; 32],
        verified: tokio::sync::oneshot::Sender<bool>,
    },
}

struct ViewPin {
    host: String,
    port: u16,
    fingerprint: Option<[u8; 32]>,
    verified: std::cell::Cell<Option<tokio::sync::oneshot::Sender<bool>>>,
}

// Attach the pin to the actual WebKit object. An address reused after its
// deallocation cannot inherit trust, even if a Destroyed event is lost.
define_class!(
    #[unsafe(super(objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ViewPin]
    struct OttoRemoteCertificatePin;
);

static VIEW_PIN_KEY: u8 = 0;

/// SAFETY: WebKit calls this delegate on the main thread with a live view.
/// Only isolate_remote writes under this unique key, once per private view.
unsafe fn view_pin(view: &AnyObject) -> Option<&ViewPin> {
    objc2::ffi::objc_getAssociatedObject(view, std::ptr::addr_of!(VIEW_PIN_KEY).cast())
        .cast::<OttoRemoteCertificatePin>()
        .as_ref()
        .map(DefinedClass::ivars)
}

/// Strip Tauri's bootstrap and IPC handlers before loading any network content.
/// Our macOS minimum is 12.
///
/// # Safety
/// Only call from with_webview on the main thread, on a fresh isolated view.
pub unsafe fn isolate_remote(webview: *mut c_void, trust: ViewTrust) -> Option<()> {
    if webview.is_null() || INSTALLED.get().is_none() {
        return None;
    }
    let view = webview.cast::<AnyObject>();
    let config: *mut AnyObject = msg_send![view, configuration];
    let controller: *mut AnyObject = msg_send![config, userContentController];
    if controller.is_null() {
        return None;
    }
    let _: () = msg_send![controller, removeAllUserScripts];
    let _: () = msg_send![controller, removeAllScriptMessageHandlers];
    // Even a system-trusted view needs its own marker, so that it cannot
    // inherit exceptions granted to a room with the same host and port.
    let pin = MainThreadMarker::new()?
        .alloc::<OttoRemoteCertificatePin>()
        .set_ivars(ViewPin::new(trust));
    let pin: Retained<OttoRemoteCertificatePin> = msg_send![super(pin), init];
    objc2::ffi::objc_setAssociatedObject(
        view,
        std::ptr::addr_of!(VIEW_PIN_KEY).cast(),
        Retained::as_ptr(&pin).cast_mut().cast(),
        objc2::ffi::OBJC_ASSOCIATION_RETAIN_NONATOMIC,
    );
    view_pin(&*view).map(|_| ())
}

impl ViewPin {
    fn new(trust: ViewTrust) -> Self {
        match trust {
            ViewTrust::System => Self {
                host: String::new(),
                port: 0,
                fingerprint: None,
                verified: Default::default(),
            },
            ViewTrust::Pinned {
                host,
                port,
                fingerprint,
                verified,
            } => Self {
                host,
                port,
                fingerprint: Some(fingerprint),
                verified: std::cell::Cell::new(Some(verified)),
            },
        }
    }
}

/// None = WebKit's ordinary validation. A paired window must never inherit a
/// room exception, including on a different origin (e.g. an external image).
fn verify_pin(
    view: Option<&ViewPin>,
    host: &str,
    port: isize,
    leaf: impl FnOnce() -> Option<[u8; 32]>,
) -> Option<bool> {
    let Some(pin) = view else {
        let room = pins()
            .get(&format!(
                "{}:{port}",
                host.trim_matches(['[', ']']).to_ascii_lowercase()
            ))
            .copied()?;
        return Some(leaf() == Some(room));
    };
    let expected = pin.fingerprint?;
    if !host
        .trim_matches(['[', ']'])
        .eq_ignore_ascii_case(&pin.host)
        || u16::try_from(port) != Ok(pin.port)
    {
        return None;
    }
    let verified = pin.verified.take();
    let matched = leaf() == Some(expected);
    if let Some(verified) = verified {
        let _ = verified.send(matched);
    }
    Some(matched)
}

fn pins() -> std::sync::MutexGuard<'static, HashMap<String, [u8; 32]>> {
    PINS.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Lowercase-hex SHA-256 → bytes.
pub fn parse_fingerprint(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Accept `fingerprint` for `host:port` from now on (this app run only).
pub fn pin(host: &str, port: u16, fingerprint: [u8; 32]) {
    pins().insert(
        format!(
            "{}:{port}",
            host.trim_matches(['[', ']']).to_ascii_lowercase()
        ),
        fingerprint,
    );
}

/// Add the challenge handler to the class of `webview`'s navigation delegate
/// (wry's, shared by every Otto webview). Main thread; idempotent. Must run
/// before the pinned window is created: WebKit caches which optional
/// delegate methods exist when the delegate is assigned.
pub fn install(wk_webview: *mut c_void) {
    if INSTALLED.get().is_some() || wk_webview.is_null() {
        return;
    }
    let webview = wk_webview.cast::<AnyObject>();
    // SAFETY: a live WKWebView from Tauri's `with_webview`, on the main thread.
    let delegate: *mut AnyObject = unsafe { msg_send![webview, navigationDelegate] };
    if delegate.is_null() {
        return;
    }
    let cls = unsafe { objc2::ffi::object_getClass(delegate) } as *mut AnyClass;
    let imp: Imp =
        unsafe { std::mem::transmute::<ChallengeImp, Imp>(did_receive_challenge as ChallengeImp) };
    // v@:@@@? — void, self, _cmd, WKWebView*, NSURLAuthenticationChallenge*, block.
    let added = unsafe {
        objc2::ffi::class_addMethod(
            cls,
            sel!(webView:didReceiveAuthenticationChallenge:completionHandler:),
            imp,
            c"v@:@@@?".as_ptr(),
        )
    };
    if added.as_bool() {
        let _ = INSTALLED.set(());
    }
}

type ChallengeImp =
    unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject, *mut Block);

/// The Objective-C block ABI's fixed header; `invoke`'s first argument is the
/// block itself. NSURLSessionAuthChallengeDisposition is an NSInteger.
#[repr(C)]
struct Block {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: unsafe extern "C" fn(*mut Block, isize, *mut AnyObject),
}

const USE_CREDENTIAL: isize = 0;
const DEFAULT_HANDLING: isize = 1;
const CANCEL: isize = 2;

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecTrustGetCertificateCount(trust: *mut c_void) -> isize;
    fn SecTrustGetCertificateAtIndex(trust: *mut c_void, ix: isize) -> *mut c_void;
    fn SecCertificateCopyData(cert: *mut c_void) -> *mut c_void;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFDataGetLength(data: *mut c_void) -> isize;
    fn CFDataGetBytePtr(data: *mut c_void) -> *const u8;
    fn CFRelease(cf: *mut c_void);
}
extern "C" {
    fn CC_SHA256(data: *const c_void, len: u32, md: *mut u8) -> *mut u8;
}

unsafe fn ns_string(s: *mut AnyObject) -> Option<String> {
    if s.is_null() {
        return None;
    }
    let p: *const c_char = msg_send![s, UTF8String];
    (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().into_owned())
}

/// SHA-256 of the trust's leaf certificate (DER).
unsafe fn leaf_sha256(trust: *mut c_void) -> Option<[u8; 32]> {
    if trust.is_null() || SecTrustGetCertificateCount(trust) < 1 {
        return None;
    }
    let cert = SecTrustGetCertificateAtIndex(trust, 0);
    if cert.is_null() {
        return None;
    }
    let data = SecCertificateCopyData(cert);
    if data.is_null() {
        return None;
    }
    let len = CFDataGetLength(data);
    let mut out = [0u8; 32];
    CC_SHA256(CFDataGetBytePtr(data).cast(), len as u32, out.as_mut_ptr());
    CFRelease(data);
    Some(out)
}

unsafe extern "C-unwind" fn did_receive_challenge(
    _this: *mut AnyObject,
    _cmd: Sel,
    webview: *mut AnyObject,
    challenge: *mut AnyObject,
    handler: *mut Block,
) {
    let reply = |disposition: isize, credential: *mut AnyObject| {
        if !handler.is_null() {
            ((*handler).invoke)(handler, disposition, credential);
        }
    };
    let space: *mut AnyObject = msg_send![challenge, protectionSpace];
    let method = ns_string(msg_send![space, authenticationMethod]);
    if method.as_deref() != Some("NSURLAuthenticationMethodServerTrust") {
        return reply(DEFAULT_HANDLING, std::ptr::null_mut());
    }
    let host = ns_string(msg_send![space, host]).unwrap_or_default();
    let port: isize = msg_send![space, port];
    let trust: *mut c_void = msg_send![space, serverTrust];
    let matched = verify_pin(
        webview.as_ref().and_then(|view| view_pin(view)),
        &host,
        port,
        || leaf_sha256(trust),
    );
    let Some(matched) = matched else {
        return reply(DEFAULT_HANDLING, std::ptr::null_mut());
    };
    if !matched {
        // A pinned host presenting any other certificate is refused outright.
        return reply(CANCEL, std::ptr::null_mut());
    }
    let Some(cls) = AnyClass::get(c"NSURLCredential") else {
        return reply(CANCEL, std::ptr::null_mut());
    };
    let credential: *mut AnyObject = msg_send![cls, credentialForTrust: trust];
    reply(USE_CREDENTIAL, credential);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_window_never_grants_trust_to_other_views_or_inherits_room_exceptions() {
        pin("room.invalid", 7701, [1; 32]);
        let (tx, mut verified) = tokio::sync::oneshot::channel();
        let pin = ViewPin {
            host: "mac.invalid".into(),
            port: 7701,
            fingerprint: Some([2; 32]),
            verified: std::cell::Cell::new(Some(tx)),
        };
        let check = |view, host, port, digest| verify_pin(view, host, port, || Some([digest; 32]));
        assert_eq!(check(Some(&pin), "room.invalid", 7701, 1), None);
        assert_eq!(check(Some(&pin), "mac.invalid", 443, 2), None);
        assert_eq!(check(None, "mac.invalid", 7701, 2), None);
        assert_eq!(check(None, "room.invalid", 7701, 1), Some(true));
        assert!(verified.try_recv().is_err());
        assert_eq!(check(Some(&pin), "MAC.INVALID", 7701, 2), Some(true));
        assert!(verified.try_recv().unwrap());
        // Further handshakes remain pinned after the first success.
        assert_eq!(check(Some(&pin), "mac.invalid", 7701, 1), Some(false));
        assert_eq!(
            verify_pin(Some(&pin), "mac.invalid", 7701, || None),
            Some(false)
        );
    }

    #[test]
    fn tailscale_uses_default_validation_even_when_a_room_trusts_the_same_host() {
        let host = "mac.tail42.ts.net";
        pin(host, 443, [9; 32]);
        let system = ViewPin::new(ViewTrust::System);
        assert_eq!(verify_pin(Some(&system), host, 443, || Some([9; 32])), None);
        assert_eq!(verify_pin(Some(&system), host, 443, || None), None);
        assert_eq!(verify_pin(None, host, 443, || Some([9; 32])), Some(true));
    }

    #[test]
    fn ipv6_pin_matches_unbracketed_webkit_host() {
        let fp = [0x42; 32];
        pin("[fd00::1]", 7701, fp);
        assert_eq!(verify_pin(None, "fd00::1", 7701, || Some(fp)), Some(true));
        assert_eq!(verify_pin(None, "[fd00::1]", 7701, || Some(fp)), Some(true));
    }

    #[test]
    fn fingerprints_parse_only_as_64_hex() {
        let hex = "00ff".repeat(16);
        let fp = parse_fingerprint(&hex).unwrap();
        assert_eq!(fp[0], 0x00);
        assert_eq!(fp[1], 0xff);
        assert!(parse_fingerprint(&hex[..62]).is_none());
        assert!(parse_fingerprint(&format!("{}zz", &hex[..62])).is_none());
        assert!(parse_fingerprint(&format!("{hex}00")).is_none());
    }
}
