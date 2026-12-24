//! Otto for scripts in Rust: `mod pm;`.
#![allow(dead_code)]

use std::fs::File;
use std::io::{Read, Write};
use std::mem::ManuallyDrop;
use std::os::fd::FromRawFd;
use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());

#[track_caller]
fn call(texts: &[&str]) -> Option<String> {
    let mut question = format!("{}\0", texts.len());
    for text in texts {
        assert!(!text.contains('\0'), "a text for Otto can't have a NUL character in it");
        question.push_str(text);
        question.push('\0');
    }
    let answer = {
        let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        exchange(question.as_bytes())
    };
    let Ok((tag, text)) = answer else {
        panic!("Otto does not answer any more");
    };
    match tag.as_str() {
        "s" => Some(text),
        "f" => Some(std::fs::read_to_string(text).unwrap_or_default()),
        "e" => panic!("{text}"),
        _ => None,
    }
}

fn exchange(question: &[u8]) -> std::io::Result<(String, String)> {
    // SAFETY: Otto opened both for this script; neither is closed here.
    let mut asks = ManuallyDrop::new(unsafe { File::from_raw_fd(8) });
    let mut answers = ManuallyDrop::new(unsafe { File::from_raw_fd(9) });
    asks.write_all(question)?;
    let mut read = || {
        let (mut out, mut byte) = (Vec::new(), [0]);
        loop {
            answers.read_exact(&mut byte)?;
            if byte[0] == 0 {
                return Ok::<_, std::io::Error>(String::from_utf8_lossy(&out).into_owned());
            }
            out.push(byte[0]);
        }
    };
    Ok((read()?, read()?))
}

/// The variables; a missing one is `None`.
pub mod environment {
    #[track_caller]
    pub fn get(key: &str) -> Option<String> {
        super::call(&["var.get", key])
    }
    #[track_caller]
    pub fn set(key: &str, value: &str) {
        super::call(&["var.set", key, value]);
    }
    #[track_caller]
    pub fn unset(key: &str) {
        super::call(&["var.unset", key]);
    }
    #[track_caller]
    pub fn has(key: &str) -> bool {
        super::call(&["var.has", key]).is_some()
    }
}
pub use environment as variables;
pub use environment as globals;

/// The request about to be sent.
pub mod request {
    #[track_caller]
    pub fn method() -> String {
        super::call(&["request.method"]).unwrap_or_default()
    }
    #[track_caller]
    pub fn set_method(value: &str) {
        super::call(&["request.method", value]);
    }
    #[track_caller]
    pub fn url() -> String {
        super::call(&["request.url"]).unwrap_or_default()
    }
    #[track_caller]
    pub fn set_url(value: &str) {
        super::call(&["request.url", value]);
    }
    #[track_caller]
    pub fn body() -> String {
        super::call(&["request.body"]).unwrap_or_default()
    }
    #[track_caller]
    pub fn set_body(value: &str) {
        super::call(&["request.body", value]);
    }

    pub mod headers {
        use super::super::call;

        #[track_caller]
        pub fn get(name: &str) -> Option<String> {
            call(&["request.header.get", name])
        }
        #[track_caller]
        pub fn upsert(name: &str, value: &str) {
            call(&["request.header.upsert", name, value]);
        }
        #[track_caller]
        pub fn add(name: &str, value: &str) {
            call(&["request.header.add", name, value]);
        }
        #[track_caller]
        pub fn remove(name: &str) {
            call(&["request.header.remove", name]);
        }
    }
}

/// The response to the request.
pub mod response {
    use super::call;

    #[track_caller]
    fn number(op: &str) -> u64 {
        call(&[op]).and_then(|n| n.parse().ok()).unwrap_or(0)
    }
    #[track_caller]
    pub fn code() -> u64 {
        number("response.code")
    }
    #[track_caller]
    pub fn status() -> String {
        call(&["response.status"]).unwrap_or_default()
    }
    #[track_caller]
    pub fn response_time() -> u64 {
        number("response.time")
    }
    #[track_caller]
    pub fn text() -> String {
        call(&["response.text"]).unwrap_or_default()
    }
    /// The value at a path of the body, for example `data.items[0].id`: a text
    /// as it is, anything else as JSON.
    #[track_caller]
    pub fn json(path: &str) -> Option<String> {
        call(&["response.json", path])
    }

    pub mod headers {
        #[track_caller]
        pub fn get(name: &str) -> Option<String> {
            super::call(&["response.header", name])
        }
    }
}

pub mod jwt {
    /// The claims are JSON text; the options are pairs like
    /// `("expiresInMinutes", "5")`.
    #[track_caller]
    pub fn sign(claims: &str, key: &str, options: &[(&str, &str)]) -> String {
        let options: Vec<String> = options.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let mut texts = vec!["jwt", claims, key];
        texts.extend(options.iter().map(String::as_str));
        super::call(&texts).unwrap_or_default()
    }
}

pub mod crypto {
    /// Answers in `hex` or `base64`.
    #[track_caller]
    pub fn hmac_sha256(text: &str, key: &str, encoding: &str) -> String {
        super::call(&["hmac", text, key, encoding]).unwrap_or_default()
    }
}

/// Runs a check; it fails when the check panics (`assert!`).
#[track_caller]
pub fn test(name: &str, check: impl FnOnce()) {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(check));
    std::panic::set_hook(hook);
    match result {
        Ok(()) => call(&["test", name]),
        Err(wrong) => {
            let text = wrong.downcast_ref::<String>().map(String::as_str);
            let text = text.or_else(|| wrong.downcast_ref::<&str>().copied());
            call(&["test", name, text.unwrap_or("it panicked")])
        }
    };
}

/// Writes one line to the log.
pub fn log(text: impl std::fmt::Display) {
    println!("{text}");
}
