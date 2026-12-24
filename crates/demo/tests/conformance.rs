//! The demo keeps the promises every backend makes, however it answers and sends.

use std::sync::Arc;
use std::time::Duration;

use demo::{Clock, DataSet, DemoBackend, Options, Sending};
use model::Backend;

fn with(latency: Duration, sending: Sending) -> Arc<dyn Backend> {
    let clock = Clock::fixed();
    Arc::new(DemoBackend::with(DataSet::new(&clock), clock, Options { latency, sending }))
}

mod sent_at_once {
    model::conformance_tests!(|| std::sync::Arc::new(demo::DemoBackend::new()));
}

mod never_sent {
    use super::*;
    model::conformance_tests!(|| with(Duration::ZERO, Sending::OnRequest));
}

mod slow_answers {
    use super::*;
    const SHORT: Duration = Duration::from_millis(2);
    model::conformance_tests!(|| with(SHORT, Sending::After(SHORT)));
}

mod files {
    model::conformance_file_tests!(|| std::sync::Arc::new(demo::DemoBackend::new()));
}

mod snapshots {
    model::conformance_snapshot_tests!(|| std::sync::Arc::new(demo::DemoBackend::new()));
}
