//! Live inputs for effects that react to the system rather than run on their
//! own clock.
//!
//! The effect runner (`asusd-user`) owns the sensors and writes the latest
//! values here; effects only read them. Atomics keep this lock-free and keep
//! file and audio I/O out of `rog-aura`.

use std::sync::atomic::{AtomicU32, Ordering};

/// Number of audio bands, one per keyboard zone on 4-zone keyboards.
pub const AUDIO_BANDS: usize = 4;

static CPU_TEMP_MILLI_C: AtomicU32 = AtomicU32::new(0);
/// CPU usage in percent as f32 bits, `u32::MAX` until first set
static CPU_USAGE: AtomicU32 = AtomicU32::new(u32::MAX);
static AUDIO_LEVEL: AtomicU32 = AtomicU32::new(0);
static AUDIO_BAND: [AtomicU32; AUDIO_BANDS] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

/// Set the current CPU package temperature in degrees Celsius.
pub fn set_cpu_temp(celsius: f32) {
    CPU_TEMP_MILLI_C.store((celsius.max(0.0) * 1000.0) as u32, Ordering::Relaxed);
}

/// The last CPU temperature written, `None` until a sensor reported one.
pub fn cpu_temp() -> Option<f32> {
    match CPU_TEMP_MILLI_C.load(Ordering::Relaxed) {
        0 => None,
        m => Some(m as f32 / 1000.0),
    }
}

/// Set the current CPU usage in percent, all cores.
pub fn set_cpu_usage(percent: f32) {
    CPU_USAGE.store(percent.clamp(0.0, 100.0).to_bits(), Ordering::Relaxed);
}

/// The last CPU usage written, `None` until a sensor reported one.
pub fn cpu_usage() -> Option<f32> {
    match CPU_USAGE.load(Ordering::Relaxed) {
        u32::MAX => None,
        bits => Some(f32::from_bits(bits)),
    }
}

/// Set the audio levels, each in `0.0..=1.0`. `bands` go from bass (index 0)
/// to treble.
pub fn set_audio(level: f32, bands: [f32; AUDIO_BANDS]) {
    AUDIO_LEVEL.store(level.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    for (slot, v) in AUDIO_BAND.iter().zip(bands) {
        slot.store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
}

/// Overall audio level in `0.0..=1.0`.
pub fn audio_level() -> f32 {
    f32::from_bits(AUDIO_LEVEL.load(Ordering::Relaxed))
}

/// Level of one audio band in `0.0..=1.0`. Out of range bands read as `0.0`.
pub fn audio_band(band: usize) -> f32 {
    AUDIO_BAND
        .get(band)
        .map(|b| f32::from_bits(b.load(Ordering::Relaxed)))
        .unwrap_or(0.0)
}
