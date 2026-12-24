//! The store at its public surface, on real files.

#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
#![expect(clippy::unwrap_used, reason = "helpers of tests may fail the test")]
#![expect(clippy::print_stdout, reason = "the speed test reports what it measured")]

mod changes;
mod conformance;
mod copies;
mod files;
mod folder_properties;
mod folders;
mod news;
mod outbox;
mod properties;
mod queries;
mod server;
mod speed;
mod support;
