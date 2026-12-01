//! `piranha-proto`: Zero-HTTP encrypted binary wire protocol (`PRNH`) and
//! A-share short-term trading domain models shared across `piranha-core`,
//! `piranha-server`, and `piranha-desktop`.

pub mod admin;
pub mod market;
pub mod wire;

pub use admin::*;
pub use market::*;
pub use wire::*;
