//! Runs xtask as a program against throwaway repositories. One binary, so it links once.

// Marks everything here as test code; otherwise clippy forbids `unwrap` in helper functions.
#![cfg(test)]

mod check;
mod claims;
mod fixture;
mod hooks;
mod land;
