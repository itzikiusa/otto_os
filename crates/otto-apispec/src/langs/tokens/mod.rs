//! What Rust, C++, Swift, Dart, Zig and PHP have in common for the reader.
//!
//! A file is read into token trees ([`lex`]), the language's own module finds the
//! declarations in them ([`syn::Program`]), and the code that builds routers is
//! followed ([`eval`]). [`out`] turns the result into operations.

#[cfg(test)]
pub(crate) mod check;
#[cfg(test)]
mod deep;
pub(crate) mod eval;
pub(crate) mod generic;
pub(crate) mod lex;
pub(crate) mod out;
pub(crate) mod parse;
pub(crate) mod prune;
pub(crate) mod scan;
pub(crate) mod syn;
pub(crate) mod types;
pub(crate) mod value;
