//! OpenAPI documents: reading them, checking them, comparing and joining them.

mod example;
mod merge;
mod own;
mod parse;
mod refs;
#[cfg(test)]
mod tests;
mod tidy;
mod validate;

pub use example::example_for;
pub use parse::parse_spec;
pub use refs::deref;
pub use validate::validate;

pub(crate) use merge::{import, prune, Names};
pub(crate) use own::{find_own_specs, OwnSpec};
pub(crate) use refs::resolve;
pub(crate) use tidy::tidy;

/// Methods an OpenAPI path item can hold.
pub(crate) const METHODS: &[&str] = &[
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];
