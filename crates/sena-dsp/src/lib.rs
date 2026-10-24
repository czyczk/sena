//! DSP: FIR crossover (reference coefficient tables), FFT convolution,
//! subtractive complement, zero-phase rational-ratio resampling.

mod conv;
mod crossover;
pub mod fir_tables;
mod resampler;
mod ssb;
mod tilt;
mod window;

pub use crossover::{CrossoverStream, split};
pub use resampler::{Resampler, StreamResampler};
pub use ssb::{HILBERT_DELAY, HILBERT_TAPS, ShiftStream, hilbert_taps, shift_down, shift_up, shift_up_offset};
pub use tilt::{FirStream, lowpass_taps, tilt_taps};

/// Cap on spawned worker threads in the parallel fill loops.
const MAX_WORKERS: usize = 16;

/// Frame count below which the parallel fills run serially (spawning threads
/// costs more than the fill at small sizes).
const PAR_MIN_FRAMES: usize = 16 * 1024;

/// Available parallelism capped at MAX_WORKERS (and optionally `cap`).
fn worker_threads(cap: usize) -> usize {
    std::thread::available_parallelism()
        .map(|t| t.get())
        .unwrap_or(1)
        .min(cap)
        .min(MAX_WORKERS)
}

#[cfg(test)]
mod tests;

/// SRC quality regression pins (card 81): the 44.1k<->48k roundtrip must
/// stay flat through the 12 kHz content band and keep ultrasonic probe
/// leakage below the codec noise floor. Guards future kernel/spec changes.
#[cfg(test)]
mod src_quality;
