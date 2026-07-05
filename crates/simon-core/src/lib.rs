//! The simon engine: collectors, enrichers, actors, tick loop, event bus.

pub mod act;
pub mod collect;
pub mod engine;
pub mod enrich;

pub use engine::{Engine, EngineBuilder, EngineError, Event};
