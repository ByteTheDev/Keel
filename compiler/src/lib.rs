//! The Keel compiler.
pub mod ast;
pub mod audit;
pub mod diag;
pub mod driver;
pub mod cgen;
pub mod effects;
pub mod fmt;
pub mod iface;
pub mod ir;
pub mod lexer;
pub mod lower;
pub mod ownck;
pub mod parser;
pub mod span;
pub mod typeck;
pub mod resolve;
pub mod types;
