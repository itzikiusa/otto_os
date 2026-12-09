//! Security Review: person-confirmed targets (local or remote), Keychain-backed
//! auth profiles, and the one guarded path every request to a target takes
//! (docs/design/security-review-flow.md §a–§b).

pub mod cases;
pub mod checks;
#[cfg(any(test, feature = "fixture"))]
pub mod fixture;
pub mod log;
pub mod probes;
pub mod profiles;
mod redact;
pub mod send;
pub mod targets;

pub use send::{LoginTest, SecurityClient, SendOutcome, SendRequest, Tamper};

#[cfg(test)]
mod tests;
