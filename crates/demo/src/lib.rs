//! Invented data set and an in-memory Backend for UI work and golden images.
//!
//! Start with [`DemoBackend`]: `new` for tests and golden images, `interactive` for trying things
//! out by hand, `with` for everything else, such as slow answers or thousands of generated tasks.
//! [`known`] lists the ids of the awkward cases. [`Script`] makes colleagues do things.

mod backend;
mod builder;
mod check;
mod clock;
mod data;
mod dataset;
mod describe;
mod downloads;
mod files;
mod generate;
pub mod known;
mod plan;
mod rank;
mod script;
mod search;
mod shared;
mod snapshots;
mod timer;
mod typos;
mod world;

pub use backend::{DemoBackend, Options, Sending};
pub use clock::Clock;
pub use data::mention;
pub use dataset::{DataSet, Record, Seed};
pub use script::{Script, Step};
