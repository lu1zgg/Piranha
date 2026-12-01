//! `piranha-core`: Shared sub-second A-share short-term trading quant engine.
//!
//! Provides the Shanghai trading session calendar and lunch-break-seamless
//! effective trading clock (`calendar`), board limit-price/cage rules, `u16`
//! tag interner and Chinese 1/2-gram stopword tokenizer (`dictionary`), and
//! fixed 360-slot zero-allocation `TickRingBuffer` with multi-window velocity,
//! 09:15–09:25 call auction tracker, and 3-second seal-withdrawal FSM (`ring_buffer`).

pub mod calendar;
pub mod dictionary;
pub mod ring_buffer;

pub use calendar::*;
pub use dictionary::*;
pub use ring_buffer::*;
