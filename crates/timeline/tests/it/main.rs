//! Behavior of the crate at its public surface.

#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>_…")]
#![expect(clippy::unwrap_used, reason = "helpers of tests may fail the test")]
#![expect(clippy::print_stdout, reason = "the speed test reports what it measured")]

mod critical;
mod describe;
mod fixture;
mod geometry;
mod interaction;
mod plan;
mod rows;
mod scale;
mod several;
mod signpost;
mod speed;
