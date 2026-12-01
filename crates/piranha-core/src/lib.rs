//! `piranha-core`: Shared sub-second A-share short-term trading quant engine.
//!
//! Provides the Shanghai trading session calendar and lunch-break-seamless
//! effective trading clock (`calendar`), board limit-price/cage rules, `u16`
//! tag interner and Chinese 1/2-gram stopword tokenizer (`dictionary`),
//! fixed 360-slot zero-allocation `TickRingBuffer` with multi-window velocity,
//! 09:15–09:25 call auction tracker, and 3-second seal-withdrawal FSM (`ring_buffer`),
//! 90-day self-calibrating stock personality & severe abnormal deviation engine (`gene_memory`),
//! 6-dimensional real-time cluster aggregator & `RadarFrame` builder (`aggregator`),
//! and SQLite WAL + Zstd Time-Machine persistence (`storage`).

pub mod aggregator;
pub mod calendar;
pub mod dictionary;
pub mod gene_memory;
pub mod providers;
pub mod ring_buffer;
pub mod runtime;
pub mod storage;

pub use aggregator::*;
pub use calendar::*;
pub use dictionary::*;
pub use gene_memory::*;
pub use providers::*;
pub use ring_buffer::*;
pub use runtime::*;
pub use storage::*;
