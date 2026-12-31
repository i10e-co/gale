//! Front end of the Gale compiler: source text to syntax tree.
//!
//! Pipeline: [`lexer::lex`] turns text into tokens, then [`parser::parse`]
//! turns tokens into an [`ast::Module`]. Both report problems as
//! [`Diagnostic`] values instead of stopping at the first error.

pub mod ast;
pub mod diagnostic;
pub mod lexer;
pub mod parser;
pub mod token;

pub use diagnostic::Diagnostic;
pub use lexer::lex;
pub use parser::{parse, parse_expr};
