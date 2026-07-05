//! The simon engine: collectors, enrichers, actors, tick loop, event bus.

pub mod collect;
pub mod engine;

pub use engine::{Engine, EngineBuilder, EngineError, Event};
