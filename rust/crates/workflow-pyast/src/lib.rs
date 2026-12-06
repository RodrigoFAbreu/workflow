//! A port of CPython 3.14.10's parser front end (`ast.parse` of a `str` source),
//! standard library only (decision D-017). Derived from CPython's sources under
//! the PSF license: see `LICENSE-PSF` and `NOTICE` in this crate.
//!
//! [`parse`] is `ast.parse`: the tokenizer ([`lexer`]), the generated PEG parser
//! (`generated::parser`, from `grammar/python.gram`), its runtime ([`pegen`],
//! [`actions`], [`strings`]) and the AST ([`ast`], with [`ast::Ast::walk`]).

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

pub mod actions;
pub mod ast;
pub mod errors;
pub mod lexer;
pub mod pegen;
pub mod run;
pub mod strings;
pub mod unicode;

pub use pegen::Options;
pub use run::{parse, Failure, Parsed};

/// Generated tables (`rust/codegen/gen_pyast_tables.py`), kept byte for byte as
/// the generator writes them (a freshness test compares them).
#[rustfmt::skip]
pub mod generated {
    #[allow(clippy::unreadable_literal)]
    pub mod tokens;
    #[allow(clippy::unreadable_literal)]
    pub mod unicode_tables;
    pub mod ast;
    #[allow(
        unused_variables,
        unused_mut,
        unused_assignments,
        unreachable_code,
        unused_parens,
        dead_code,
        non_snake_case,
        clippy::all,
        clippy::pedantic
    )]
    pub mod parser;
}
