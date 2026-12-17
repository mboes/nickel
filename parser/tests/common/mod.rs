//! Code shared by the parser test suites (`differential` and `fixtures`).
//!
//! Each test binary includes this module with `#[path]`, and doesn't necessarily use all of it.
#![allow(dead_code)]

pub mod parsers;
pub mod spans;
