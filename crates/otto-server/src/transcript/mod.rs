//! Transcript services shared by the conversation routes and the daemon's
//! background hosts (architecture-3-03): [`resolve`] (session → transcript
//! path), [`fold`] (the fold knobs) and [`places`] (where its agent works).

pub mod fold;
pub(crate) mod places;
pub mod resolve;
