//! Shared reading of Java, Kotlin, C# and F#: one program model, one evaluator and
//! one way to describe an operation.

pub(crate) mod annotated;
pub(crate) mod answers;
pub(crate) mod builtin;
mod collect;
pub(crate) mod common;
pub(crate) mod config;
pub(crate) mod eval;
mod fs_core;
mod fs_lex;
pub(crate) mod generic;
pub(crate) mod handler;
pub(crate) mod ir;
mod lower_csharp;
mod lower_fsharp;
mod lower_java;
mod lower_kotlin;
pub(crate) mod program;
mod reflect;
pub(crate) mod room;
pub(crate) mod routes;
pub(crate) mod schema;
pub(crate) mod status;
#[cfg(test)]
pub(crate) mod testing;
pub(crate) mod text;
pub(crate) mod values;
