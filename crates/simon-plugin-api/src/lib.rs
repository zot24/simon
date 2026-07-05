//! The stable contract crate for the simon ecosystem.
//!
//! Everything in the ecosystem depends on this crate, so it stays tiny:
//! serde-only data types plus the three plugin traits. No trait may leak
//! non-serializable types — everything crossing a boundary is plain data.
