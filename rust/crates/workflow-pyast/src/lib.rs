//! A port of CPython 3.14.10's parser front end (`ast.parse` of a `str` source),
//! standard library only (decision D-017). Derived from CPython's sources under
//! the PSF license: see `LICENSE-PSF` and `NOTICE` in this crate.
//!
//! This first slice holds the tokenizer ([`lexer`]), the token tables and the
//! Unicode data the parser needs ([`unicode`]).

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

pub mod errors;
pub mod lexer;
pub mod unicode;

/// Generated tables (`rust/codegen/gen_pyast_tables.py`), kept byte for byte as
/// the generator writes them (a freshness test compares them).
#[rustfmt::skip]
pub mod generated {
    #[allow(clippy::unreadable_literal)]
    pub mod tokens;
    #[allow(clippy::unreadable_literal)]
    pub mod unicode_tables;
}
