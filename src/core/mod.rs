//! The parts of Taketwo that don't depend on Windows, so they can be tested anywhere.

pub mod formats;
pub mod helpers;
pub mod mkv;
pub mod pixels;
pub mod resample;
pub mod timeline;

pub const SAMPLE_RATE: usize = 48_000;
