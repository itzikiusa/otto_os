//! Keep the server's public fan-out API for stream producers and observers.
//! Every caller shares the same per-bus registry in the events library.

pub use otto_events::fanout::*;
