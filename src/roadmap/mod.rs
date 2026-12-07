//! Turns gap analyses into ordered, versioned learning paths and manages progress through them.

pub mod content;
pub mod plan;
pub mod service;

pub use content::{Assignment, Content, Criterion, PASS_SCORE, Prefs};
pub use plan::{Change, Status, Summary, check_transition};
pub use service::{
    Analysis, Event, Path, Service, Stats, Step, TransitionInput, TransitionResult, inputs_hash,
};
