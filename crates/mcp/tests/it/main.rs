//! Agents from end to end: what they write on their side of `shrike mcp`, what they read there, and
//! what the demo data is afterward.

#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
#![expect(clippy::unwrap_used, clippy::panic, reason = "helpers of tests may fail the test")]

mod asking;
mod changes;
mod closed;
mod left_out;
mod limits;
mod others;
mod reading;
mod register;
mod repairs;
mod rules;
mod snapshots;
mod support;
mod taking_back;
