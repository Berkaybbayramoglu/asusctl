//! Feed live system data to the reactive keyboard effects in
//! `rog_aura::effects` (CPU temperature for Smart, audio levels for Music).
//!
//! Each feeder runs on its own thread and is only started when the active
//! aura config contains an effect that reads it.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::thread;
use std::time::Duration;

use log::{info, warn};
use rog_aura::effects::inputs::{self, AUDIO_BANDS};

/// hwmon drivers that report the CPU package temperature as `temp1`.
const CPU_HWMON_NAMES: [&str; 3] = [
    "coretemp", "k10temp", "zenpower",
];

/// Find the CPU package temperature input in sysfs.
pub fn find_cpu_temp_input() -> Option<PathBuf> {
    find_cpu_temp_input_in(Path::new("/sys/class/hwmon"))
}

fn find_cpu_temp_input_in(hwmon_root: &Path) -> Option<PathBuf> {
    let mut found = None;
    for entry in fs::read_dir(hwmon_root).ok()?.flatten() {
        let dir = entry.path();
        let name = fs::read_to_string(dir.join("name")).unwrap_or_default();
        if let Some(rank) = CPU_HWMON_NAMES.iter().position(|n| *n == name.trim()) {
            let input = dir.join("temp1_input");
            if input.exists() && found.as_ref().is_none_or(|(r, _)| rank < *r) {
                found = Some((rank, input));
            }
        }
    }
    found.map(|(_, p)| p)
}

/// Read a sysfs millidegree file as °C.
fn read_millidegrees(path: &Path) -> Option<f32> {
    let raw = fs::read_to_string(path).ok()?;
    raw.trim().parse::<f32>().ok().map(|m| m / 1000.0)
}

/// Poll the CPU temperature twice a second.
pub fn spawn_cpu_temp_feeder() {
    let Some(input) = find_cpu_temp_input() else {
        warn!("Smart lighting: no CPU temperature sensor found (coretemp/k10temp/zenpower)");
        return;
    };
    info!(
        "Smart lighting: reading CPU temperature from {}",
        input.display()
    );
    // First reading before returning, so the effect never starts on the
    // "no sensor" colour and jumps a frame later
    let read = move || {
        if let Some(t) = read_millidegrees(&input) {
            inputs::set_cpu_temp(t);
        }
    };
    read();
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_millis(500));
            read();
        }
    });
}

/// Busy and total jiffies from the aggregate `cpu` line of `/proc/stat`.
fn parse_proc_stat(stat: &str) -> Option<(u64, u64)> {
    let line = stat.lines().find(|l| l.starts_with("cpu "))?;
    let v: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|x| x.parse().ok())
        .collect();
    if v.len() < 4 {
        return None;
    }
    let total: u64 = v.iter().take(8).sum();
    // idle + iowait
    let idle = v[3] + v.get(4).copied().unwrap_or(0);
    Some((total - idle, total))
}

/// Usage in percent between two `/proc/stat` samples.
fn usage_between(prev: (u64, u64), now: (u64, u64)) -> Option<f32> {
    let busy = now.0.checked_sub(prev.0)?;
    let total = now.1.checked_sub(prev.1)?;
    (total > 0).then(|| busy as f32 * 100.0 / total as f32)
}

/// Sample CPU usage twice a second.
pub fn spawn_cpu_usage_feeder() {
    info!("Smart lighting: reading CPU usage from /proc/stat");
    let read = || {
        fs::read_to_string("/proc/stat")
            .ok()
            .and_then(|s| parse_proc_stat(&s))
    };
    // A short first sample before returning, so the effect starts on a real
    // value instead of jumping from the "no sensor" colour
    let first = read();
    thread::sleep(Duration::from_millis(100));
    let mut prev = read();
    if let (Some(p), Some(n)) = (first, prev)
        && let Some(u) = usage_between(p, n)
    {
        inputs::set_cpu_usage(u);
    }
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_millis(500));
            let now = read();
            if let (Some(p), Some(n)) = (prev, now)
                && let Some(u) = usage_between(p, n)
            {
                inputs::set_cpu_usage(u);
            }
            prev = now;
        }
    });
}

const SAMPLE_RATE: u32 = 22050;
/// Samples per analysis block, about 23 ms
const BLOCK: usize = 512;

/// Capture what is playing (the default sink's monitor) as mono 16-bit PCM.
/// `pw-record` comes first: its stream has no fixed target, so PipeWire moves
/// it along when the default output changes (headphones, HDMI). `parec`
/// covers PulseAudio, but stays on the sink that was default when it started.
fn spawn_capture() -> Option<(Child, ChildStdout)> {
    let rate = SAMPLE_RATE.to_string();
    let candidates: [(&str, Vec<&str>); 2] = [
        (
            "pw-record",
            vec![
                "-P",
                "{ stream.capture.sink=true }",
                // Small buffer: the default adds about 100 ms of lag
                "--latency",
                "256",
                "--format",
                "s16",
                "--channels",
                "1",
                "--rate",
                &rate,
                "-",
            ],
        ),
        (
            "parec",
            vec![
                "--raw",
                "--format=s16le",
                "--channels=1",
                "--latency-msec=30",
                "--device=@DEFAULT_MONITOR@",
                "--rate",
                &rate,
            ],
        ),
    ];
    for (cmd, args) in candidates {
        match Command::new(cmd)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                if let Some(out) = child.stdout.take() {
                    info!("Music lighting: capturing audio with {cmd}");
                    return Some((child, out));
                }
            }
            Err(e) => info!("Music lighting: {cmd} unavailable: {e}"),
        }
    }
    None
}

/// Second-order (biquad) Butterworth section, from the RBJ audio EQ cookbook.
#[derive(Clone, Copy)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    fn new(high_pass: bool, fc: f32, sample_rate: f32) -> Self {
        let w = 2.0 * std::f32::consts::PI * fc / sample_rate;
        let alpha = w.sin() / std::f32::consts::SQRT_2;
        let cos = w.cos();
        let b = if high_pass {
            [
                (1.0 + cos) / 2.0,
                -(1.0 + cos),
                (1.0 + cos) / 2.0,
            ]
        } else {
            [
                (1.0 - cos) / 2.0,
                1.0 - cos,
                (1.0 - cos) / 2.0,
            ]
        };
        let a0 = 1.0 + alpha;
        Self {
            b: b.map(|x| x / a0),
            a: [
                -2.0 * cos / a0,
                (1.0 - alpha) / a0,
            ],
            z: [0.0; 2],
        }
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Crossover frequencies between the four bands, in Hz
const CROSSOVERS: [f32; 3] = [
    150.0, 600.0, 2500.0,
];
/// Per-block decay of each band's peak. At 43 blocks a second this lets the
/// gain catch up with a 20 dB drop in volume in about 3.5 s.
const PEAK_DECAY: f32 = 0.985;
/// A band is never scaled up past this fraction of the loudest band's peak,
/// so an almost empty band shows as dim instead of amplifying what leaks into
/// it from its neighbours.
const BAND_FLOOR: f32 = 0.25;

/// Splits audio into four bands (bass to treble) and tracks their levels.
///
/// Each band is a pair of cascaded Butterworth sections (24 dB/octave), so a
/// tone lights its own zone and not the next. Each band has its own automatic
/// gain: music puts most of its energy in the bass, and one shared gain left
/// the middle zones dark nearly all the time.
pub struct BandAnalyzer {
    /// Filter chain per band: low-pass, band-pass, band-pass, high-pass
    filters: [Vec<Biquad>; AUDIO_BANDS],
    peak: [f32; AUDIO_BANDS],
}

impl Default for BandAnalyzer {
    fn default() -> Self {
        Self::new(SAMPLE_RATE as f32)
    }
}

impl BandAnalyzer {
    pub fn new(sample_rate: f32) -> Self {
        let stage = |hp: bool, fc: f32| {
            let f = Biquad::new(hp, fc, sample_rate);
            [f, f]
        };
        let [
            c0,
            c1,
            c2,
        ] = CROSSOVERS;
        Self {
            filters: [
                stage(false, c0).to_vec(),
                [
                    stage(true, c0),
                    stage(false, c1),
                ]
                .concat(),
                [
                    stage(true, c1),
                    stage(false, c2),
                ]
                .concat(),
                stage(true, c2).to_vec(),
            ],
            peak: [0.01; AUDIO_BANDS],
        }
    }

    /// Analyse one block of samples in `-1.0..=1.0`. Returns the overall level
    /// and the per-band levels, each in `0.0..=1.0`.
    pub fn process(&mut self, samples: &[f32]) -> (f32, [f32; AUDIO_BANDS]) {
        let mut energy = [0.0f32; AUDIO_BANDS];
        for &x in samples {
            for (e, chain) in energy.iter_mut().zip(self.filters.iter_mut()) {
                let y = chain.iter_mut().fold(x, |v, f| f.run(v));
                *e += y * y;
            }
        }
        let n = samples.len().max(1) as f32;
        let rms = energy.map(|e| (e / n).sqrt());
        for (p, r) in self.peak.iter_mut().zip(rms) {
            *p = if r > *p {
                r
            } else {
                (*p * PEAK_DECAY).max(1e-3)
            };
        }
        // Silence (below about -60 dBFS) reads as zero, not as noise
        if rms.iter().all(|&r| r < 0.001) {
            return (0.0, [0.0; AUDIO_BANDS]);
        }
        let loudest_peak = self.peak.iter().copied().fold(0.0, f32::max);
        let mut bands = [0.0; AUDIO_BANDS];
        for ((b, r), p) in bands.iter_mut().zip(rms).zip(self.peak) {
            *b = (r / p.max(loudest_peak * BAND_FLOOR)).clamp(0.0, 1.0);
        }
        let level = bands.iter().sum::<f32>() / AUDIO_BANDS as f32;
        (level, bands)
    }
}

/// Capture audio and publish band levels. If the capture tool stops (for
/// example when the sound server restarts) it is started again.
pub fn spawn_audio_feeder() {
    thread::spawn(|| {
        loop {
            let Some((mut child, mut out)) = spawn_capture() else {
                warn!("Music lighting: no audio capture tool found (install parec or pw-record)");
                return;
            };
            let mut analyzer = BandAnalyzer::default();
            let mut raw = [0u8; BLOCK * 2];
            let mut samples = [0.0f32; BLOCK];
            while out.read_exact(&mut raw).is_ok() {
                for (s, pair) in samples.iter_mut().zip(raw.chunks_exact(2)) {
                    *s = i16::from_le_bytes([
                        pair[0], pair[1],
                    ]) as f32
                        / i16::MAX as f32;
                }
                let (level, bands) = analyzer.process(&samples);
                inputs::set_audio(level, bands);
            }
            inputs::set_audio(0.0, [0.0; AUDIO_BANDS]);
            let _ = child.kill();
            let _ = child.wait();
            warn!("Music lighting: audio capture stopped, retrying in 5 s");
            thread::sleep(Duration::from_secs(5));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32, amp: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| {
                amp * (2.0 * std::f32::consts::PI * freq * i as f32 / SAMPLE_RATE as f32).sin()
            })
            .collect()
    }

    /// Feed `blocks` consecutive blocks of a continuous signal, return the
    /// last result
    fn feed(a: &mut BandAnalyzer, signal: &[f32]) -> [f32; AUDIO_BANDS] {
        signal
            .chunks_exact(BLOCK)
            .map(|b| a.process(b).1)
            .last()
            .unwrap()
    }

    fn loudest_band(bands: [f32; AUDIO_BANDS]) -> usize {
        (0..AUDIO_BANDS)
            .max_by(|a, b| bands[*a].total_cmp(&bands[*b]))
            .unwrap()
    }

    #[test]
    fn tones_land_in_their_band() {
        for (freq, band) in [
            (60.0, 0),
            (350.0, 1),
            (1200.0, 2),
            (4500.0, 3),
        ] {
            let mut a = BandAnalyzer::default();
            let bands = feed(&mut a, &tone(freq, 0.5, BLOCK * 20));
            assert_eq!(loudest_band(bands), band, "{freq} Hz -> {bands:?}");
        }
    }

    #[test]
    fn cpu_usage_from_proc_stat() {
        let a = parse_proc_stat("cpu  100 0 100 700 100 0 0 0 0 0\ncpu0 1 2 3 4\n").unwrap();
        let b = parse_proc_stat("cpu  200 0 200 750 150 0 0 0 0 0\n").unwrap();
        assert_eq!(a, (200, 1000));
        // 200 busy out of 300 elapsed jiffies
        assert_eq!(usage_between(a, b), Some(200.0 * 100.0 / 300.0));
        assert_eq!(usage_between(b, a), None);
        assert_eq!(parse_proc_stat("intr 1 2 3"), None);
    }

    #[test]
    fn tones_stay_out_of_distant_bands() {
        for (freq, far) in [
            (60.0, [2, 3]),
            (4500.0, [0, 1]),
        ] {
            let mut a = BandAnalyzer::default();
            let bands = feed(&mut a, &tone(freq, 0.5, BLOCK * 20));
            for b in far {
                assert!(bands[b] < 0.1, "{freq} Hz leaks into band {b}: {bands:?}");
            }
        }
    }

    #[test]
    fn quiet_bands_still_move_next_to_loud_bass() {
        // Loud bass with a mid tone 20 dB below it, as in most music
        let n = BLOCK * 40;
        let mix: Vec<f32> = tone(60.0, 0.5, n)
            .iter()
            .zip(tone(1200.0, 0.05, n))
            .map(|(x, y)| x + y)
            .collect();
        let bands = feed(&mut BandAnalyzer::default(), &mix);
        assert!(bands[0] > 0.9, "{bands:?}");
        assert!(bands[2] > 0.3, "mid zone stays dark: {bands:?}");
    }

    #[test]
    fn gain_recovers_after_volume_drop() {
        let mut a = BandAnalyzer::default();
        feed(&mut a, &tone(350.0, 0.5, BLOCK * 50));
        // About 4 s at 43 blocks a second, 20 dB quieter
        let bands = feed(&mut a, &tone(350.0, 0.05, BLOCK * 172));
        assert!(bands[1] > 0.8, "{bands:?}");
    }

    #[test]
    fn silence_is_zero() {
        let mut a = BandAnalyzer::default();
        assert_eq!(a.process(&[0.0; BLOCK]), (0.0, [0.0; AUDIO_BANDS]));
    }

    #[test]
    fn finds_coretemp_over_others() {
        let root = std::env::temp_dir().join(format!("asusd-user-hwmon-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (dir, name) in [
            ("hwmon0", "acpitz"),
            ("hwmon1", "k10temp"),
            ("hwmon2", "coretemp"),
        ] {
            let d = root.join(dir);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("name"), format!("{name}\n")).unwrap();
            fs::write(d.join("temp1_input"), "54000\n").unwrap();
        }
        let found = find_cpu_temp_input_in(&root).unwrap();
        assert_eq!(found, root.join("hwmon2/temp1_input"));
        assert_eq!(read_millidegrees(&found), Some(54.0));
        fs::remove_dir_all(&root).unwrap();
    }
}
