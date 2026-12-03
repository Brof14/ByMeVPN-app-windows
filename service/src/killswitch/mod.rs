//! Kernel kill switch: state machine, filter plan and (on Windows) the WFP
//! engine that applies the plan.

pub mod plan;
pub mod state;

pub use plan::{Family, Policy, Rule, RuleKind};
pub use state::{Event, State};
