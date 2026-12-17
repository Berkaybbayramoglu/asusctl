//! Software versions of the Armoury Crate lighting effects that the keyboard
//! firmware doesn't run itself: Starry Night, Smart (CPU temperature or usage)
//! and Music. They work on any LED the packet builder can address, so on 4-zone
//! keyboards each zone and light bar LED is driven separately.

use serde::{Deserialize, Serialize};

use super::{EffectState, inputs};
use crate::keyboard::{KeyLayout, LedCode};
use crate::{Colour, Speed};

const BLACK: Colour = Colour { r: 0, g: 0, b: 0 };

/// Small per-effect random generator (xorshift32). The shared `p_random`
/// table isn't used, so each LED twinkles independently and other effects'
/// sequences are left untouched.
fn next_random(state: &mut u32) -> u32 {
    if *state == 0 {
        *state = fresh_seed(state as *const u32 as u64);
    }
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    x
}

/// Seed from the clock and a per-instance value, passed through splitmix64 so
/// that nearby inputs (LEDs started in the same frame, neighbouring
/// addresses) give unrelated streams. Plain xorshift on similar seeds produces
/// visibly correlated patterns.
fn fresh_seed(salt: u64) -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    mix_seed(nanos ^ salt.rotate_left(32))
}

/// splitmix64 finaliser, reduced to a non-zero xorshift32 state.
fn mix_seed(x: u64) -> u32 {
    let mut z = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    (z as u32) | 1
}

/// Fully saturated colour for `hue` in `0..360`.
fn hue_colour(hue: u32) -> Colour {
    let h = (hue % 360) as f32 / 60.0;
    let x = ((1.0 - (h % 2.0 - 1.0).abs()) * 255.0).round() as u8;
    let (r, g, b) = match h as u32 {
        0 => (255, x, 0),
        1 => (x, 255, 0),
        2 => (0, 255, x),
        3 => (0, x, 255),
        4 => (x, 0, 255),
        _ => (255, 0, x),
    };
    Colour { r, g, b }
}

/// Blend `from` towards `to` by `t` in `0.0..=1.0`.
fn mix(from: Colour, to: Colour, t: f32) -> Colour {
    let t = t.clamp(0.0, 1.0);
    let ch = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Colour {
        r: ch(from.r, to.r),
        g: ch(from.g, to.g),
        b: ch(from.b, to.b),
    }
}

/// Where an LED sits from left (0.0) to right (1.0), for effects that spread
/// across the keyboard. Zone LEDs are fixed. Light bar LEDs use the side they
/// are on. Anything else is treated as the middle.
fn horizontal_position(led: LedCode) -> f32 {
    match led {
        LedCode::ZonedKbLeft | LedCode::LightbarLeft | LedCode::LightbarLeftCorner => 0.0,
        LedCode::ZonedKbLeftMid | LedCode::LightbarLeftBottom => 1.0 / 3.0,
        LedCode::ZonedKbRightMid | LedCode::LightbarRightBottom => 2.0 / 3.0,
        LedCode::ZonedKbRight | LedCode::LightbarRight | LedCode::LightbarRightCorner => 1.0,
        _ => 0.5,
    }
}

fn is_lightbar(led: LedCode) -> bool {
    matches!(
        led,
        LedCode::LightbarLeft
            | LedCode::LightbarLeftCorner
            | LedCode::LightbarLeftBottom
            | LedCode::LightbarRight
            | LedCode::LightbarRightCorner
            | LedCode::LightbarRightBottom
    )
}

/// Starry Night, modelled on a USB capture of Armoury Crate driving a 4-zone
/// Strix keyboard (g-helper issue 3120). Each LED waits a random 5 to 10
/// frames, then swells to a star colour and back along a smooth bell curve,
/// independently of the other LEDs. Every star picks one of two colours at
/// random, or a random hue when `random_colour` is set.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StarryNight {
    led: LedCode,
    /// First star colour
    star: Colour,
    /// Second star colour, picked at random against `star`
    star2: Colour,
    /// Colour between stars
    background: Colour,
    /// Length of one twinkle
    speed: Speed,
    /// Give every star its own random hue instead of `star`/`star2`
    #[serde(default)]
    random_colour: bool,
    #[serde(skip)]
    frame: u32,
    #[serde(skip)]
    wait: u32,
    #[serde(skip)]
    started: bool,
    /// Frame at which the current twinkle is cut short
    #[serde(skip)]
    cut: u32,
    /// Frames left in a quick fade-out after a cut
    #[serde(skip)]
    release: u32,
    /// Brightness when the cut happened
    #[serde(skip)]
    released_at: f32,
    #[serde(skip)]
    rng: u32,
    #[serde(skip)]
    current_star: Colour,
    #[serde(skip)]
    colour: Colour,
}

/// Peak brightness of a twinkle relative to the star colour (239/255 in the
/// capture).
const STAR_PEAK: f32 = 0.94;

/// Frames used to fade out a twinkle that is cut short.
const RELEASE_FRAMES: u32 = 6;

impl StarryNight {
    pub fn new(
        address: LedCode,
        star: Colour,
        star2: Colour,
        background: Colour,
        speed: Speed,
    ) -> Self {
        Self {
            led: address,
            star,
            star2,
            background,
            speed,
            random_colour: false,
            frame: 0,
            wait: 0,
            started: false,
            cut: 0,
            release: 0,
            released_at: 0.0,
            rng: 0,
            current_star: star,
            colour: background,
        }
    }

    /// Give every star its own random hue instead of the two set colours
    pub fn with_random_colour(mut self, random: bool) -> Self {
        self.random_colour = random;
        self
    }

    /// Frames in one twinkle. Medium matches the capture (36 frames).
    fn twinkle_frames(&self) -> u32 {
        match self.speed {
            Speed::Low => 54,
            Speed::Med => 36,
            Speed::High => 24,
        }
    }

    /// Brightness at `frame` of a twinkle `len` frames long: a symmetric bell
    /// fitted to the captured curve.
    fn bell(frame: u32, len: u32) -> f32 {
        let t = (frame as f32 + 0.5) / len as f32;
        (std::f32::consts::PI * t).sin().powf(2.3) * STAR_PEAK
    }
}

impl EffectState for StarryNight {
    fn get_colour(&self) -> Colour {
        self.colour
    }

    fn get_led(&self) -> LedCode {
        self.led
    }

    fn set_led(&mut self, address: LedCode) {
        self.led = address;
    }

    fn next_colour_state(&mut self, _layout: &KeyLayout) {
        let len = self.twinkle_frames();
        if !self.started {
            // Start each LED at a random point of its cycle. Starting them
            // together keeps them in step for a long time, since every cycle is
            // about the same length, and the keyboard pulses as one block.
            self.started = true;
            let offset = next_random(&mut self.rng) % (len + 10);
            if offset < len {
                self.frame = offset + 1;
                self.cut = len;
                self.current_star = self.star;
            } else {
                self.wait = offset - len + 1;
            }
        }
        if self.frame == 0 {
            if self.wait == 0 {
                // First run, or a twinkle just ended: schedule the next one
                self.wait = 5 + next_random(&mut self.rng) % 6;
            }
            self.wait -= 1;
            if self.wait == 0 {
                self.frame = 1;
                // In the capture about 37% of twinkles run their full
                // length and the rest stop at a random frame. Armoury Crate
                // drops those to black in one frame; a short fade is used here
                // instead because the hard cut reads as a glitch.
                let c = next_random(&mut self.rng);
                self.cut = if c.is_multiple_of(4) {
                    len
                } else {
                    1 + (c >> 8) % len
                };
                let r = next_random(&mut self.rng);
                self.current_star = if self.random_colour {
                    hue_colour(r % 360)
                } else if r & 1 == 0 {
                    self.star
                } else {
                    self.star2
                };
            }
            self.colour = self.background;
            return;
        }
        if self.release > 0 {
            // Steps of 1/(RELEASE_FRAMES + 1) from where the cut happened
            let level = self.released_at * self.release as f32 / (RELEASE_FRAMES + 1) as f32;
            self.release -= 1;
            self.colour = mix(self.background, self.current_star, level);
            if self.release == 0 {
                self.frame = 0;
            }
            return;
        }
        let level = Self::bell(self.frame - 1, len);
        self.colour = mix(self.background, self.current_star, level);
        self.frame += 1;
        if self.frame > len {
            self.frame = 0;
        } else if self.frame > self.cut && len + 1 - self.frame > RELEASE_FRAMES {
            // Near the end the bell is already fading faster than a release
            self.release = RELEASE_FRAMES;
            self.released_at = level;
        }
    }
}

/// What the Smart effect follows, as offered by Armoury Crate.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum SmartSource {
    /// CPU package temperature in °C
    #[default]
    Temperature,
    /// CPU usage in percent, all cores
    Usage,
}

/// Smart: colour follows CPU temperature or usage, from `cool` at `low` to
/// `hot` at `high`, passing through `warm` halfway. The colours match the
/// Armoury Crate description (green, yellow, red). The temperature range is
/// 55 to 95 °C: laptop CPUs idle far above desktop ones (a G614JIR sits at
/// 80 °C browsing on the Performance profile and at 95 °C under load), and a
/// 40 to 90 °C range showed both as near-identical red.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Smart {
    led: LedCode,
    #[serde(default)]
    source: SmartSource,
    cool: Colour,
    warm: Colour,
    hot: Colour,
    /// Reading at which the colour is fully `cool`
    low: f32,
    /// Reading at which the colour is fully `hot`
    high: f32,
    #[serde(skip)]
    shown: Option<f32>,
    #[serde(skip)]
    colour: Colour,
}

impl Smart {
    pub fn new(address: LedCode, source: SmartSource) -> Self {
        let (low, high) = match source {
            SmartSource::Temperature => (55.0, 95.0),
            SmartSource::Usage => (10.0, 90.0),
        };
        Self {
            led: address,
            source,
            cool: Colour { r: 0, g: 255, b: 0 },
            warm: Colour {
                r: 255,
                g: 200,
                b: 0,
            },
            hot: Colour { r: 255, g: 0, b: 0 },
            low,
            high,
            shown: None,
            colour: BLACK,
        }
    }

    /// The input this effect reads
    pub fn source(&self) -> SmartSource {
        self.source
    }

    fn colour_for(&self, value: f32) -> Colour {
        let span = (self.high - self.low).max(1.0);
        let t = ((value - self.low) / span).clamp(0.0, 1.0);
        if t < 0.5 {
            mix(self.cool, self.warm, t * 2.0)
        } else {
            mix(self.warm, self.hot, (t - 0.5) * 2.0)
        }
    }
}

impl EffectState for Smart {
    fn get_colour(&self) -> Colour {
        self.colour
    }

    fn get_led(&self) -> LedCode {
        self.led
    }

    fn set_led(&mut self, address: LedCode) {
        self.led = address;
    }

    fn next_colour_state(&mut self, _layout: &KeyLayout) {
        let reading = match self.source {
            SmartSource::Temperature => inputs::cpu_temp(),
            SmartSource::Usage => inputs::cpu_usage(),
        };
        let Some(value) = reading else {
            self.colour = self.cool;
            return;
        };
        // Ease towards the reading so short spikes don't flash the keyboard
        let shown = match self.shown {
            Some(s) => s + (value - s) * 0.05,
            None => value,
        };
        self.shown = Some(shown);
        self.colour = self.colour_for(shown);
    }
}

/// Music: the keyboard follows the sound playing. On zoned keyboards each zone
/// shows one band, from bass (left) to treble (right), and the light bar shows
/// the overall level. Colour runs from `low` on the left to `high` on the right.
/// Brightness is the square of the level, so quiet passages dim and beats
/// stand out without the zones sitting dark most of the time.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Music {
    led: LedCode,
    low: Colour,
    high: Colour,
    #[serde(skip)]
    level: f32,
    #[serde(skip)]
    colour: Colour,
}

impl Music {
    pub fn new(address: LedCode, low: Colour, high: Colour) -> Self {
        Self {
            led: address,
            low,
            high,
            level: 0.0,
            colour: BLACK,
        }
    }
}

impl EffectState for Music {
    fn get_colour(&self) -> Colour {
        self.colour
    }

    fn get_led(&self) -> LedCode {
        self.led
    }

    fn set_led(&mut self, address: LedCode) {
        self.led = address;
    }

    fn next_colour_state(&mut self, _layout: &KeyLayout) {
        let position = horizontal_position(self.led);
        let target = if is_lightbar(self.led) {
            inputs::audio_level()
        } else {
            let band = (position * (inputs::AUDIO_BANDS - 1) as f32).round();
            inputs::audio_band(band as usize)
        };
        // Fast attack, slower release, like a VU meter
        self.level = if target > self.level {
            target
        } else {
            self.level + (target - self.level) * 0.25
        };
        let hue = mix(self.low, self.high, position);
        self.colour = mix(BLACK, hue, self.level * self.level);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Colour = Colour {
        r: 255,
        g: 255,
        b: 255,
    };

    #[test]
    fn mix_endpoints_and_middle() {
        assert_eq!(mix(BLACK, WHITE, 0.0), BLACK);
        assert_eq!(mix(BLACK, WHITE, 1.0), WHITE);
        assert_eq!(
            mix(BLACK, WHITE, 0.5),
            Colour {
                r: 128,
                g: 128,
                b: 128
            }
        );
        assert_eq!(mix(BLACK, WHITE, 7.0), WHITE);
    }

    #[test]
    fn starry_night_matches_capture_timing() {
        let layout = KeyLayout::default_layout();
        let red = Colour { r: 255, g: 0, b: 0 };
        let mut star = StarryNight::new(LedCode::ZonedKbLeft, red, red, BLACK, Speed::Med);
        star.rng = 0x2545_f491;
        let (mut lit, mut gaps, mut peaks) = (Vec::new(), Vec::new(), Vec::new());
        let (mut run, mut gap, mut peak) = (0u32, 0u32, 0u8);
        for _ in 0..20000 {
            star.next_colour_state(&layout);
            let r = star.get_colour().r;
            if r > 0 {
                if gap > 0 {
                    gaps.push(gap);
                }
                gap = 0;
                run += 1;
                peak = peak.max(r);
            } else {
                if run > 0 {
                    lit.push(run);
                    peaks.push(peak);
                }
                (run, peak) = (0, 0);
                gap += 1;
            }
        }
        // Skip the first twinkle, it starts at a random phase
        let (lit, peaks) = (&lit[1..], &peaks[1..]);
        // Capture: twinkles never exceed 36 frames or 239/255
        assert!(lit.iter().all(|&l| l <= 36), "{lit:?}");
        assert!(peaks.iter().all(|&p| p <= 241));
        // Capture: 37% last 32..=36 frames. Here a quarter run in full, and
        // late cuts plus their short fade land in that range too (~45%).
        let full = lit.iter().filter(|&&l| l >= 32).count() * 100 / lit.len();
        assert!((30..=55).contains(&full), "{full}% long twinkles");
        // Mostly 5 to 10 dark frames between twinkles. A twinkle cut in its
        // first frames stays dark and joins two pauses (capture max: 35).
        let median = {
            let mut g = gaps.clone();
            g.sort_unstable();
            g[g.len() / 2]
        };
        assert!((5..=10).contains(&median), "median gap {median}");
        assert!(gaps.iter().all(|&g| g <= 40), "{gaps:?}");
    }

    #[test]
    fn starry_night_never_drops_abruptly() {
        let layout = KeyLayout::default_layout();
        let white = Colour {
            r: 255,
            g: 255,
            b: 255,
        };
        let mut star = StarryNight::new(LedCode::ZonedKbLeft, white, white, BLACK, Speed::High);
        star.rng = 0x9e37_79b9;
        let mut prev = 0i32;
        for _ in 0..20000 {
            star.next_colour_state(&layout);
            let r = star.get_colour().r as i32;
            // Fastest fall on the bell at High speed is ~40/frame, and a cut
            // fades in steps of 1/7 of its level (at most ~35)
            assert!(prev - r <= 60, "dropped from {prev} to {r}");
            prev = r;
        }
    }

    #[test]
    fn starry_night_leds_are_out_of_step() {
        // Like Armoury Crate, the zones should rarely all be lit or all dark
        let layout = KeyLayout::default_layout();
        let red = Colour { r: 255, g: 0, b: 0 };
        let zones = [
            LedCode::ZonedKbLeft,
            LedCode::ZonedKbLeftMid,
            LedCode::ZonedKbRightMid,
            LedCode::ZonedKbRight,
        ];
        let mut all_same = 0;
        let mut trials = 0;
        let mut seed = 1u64;
        for _ in 0..20 {
            let mut leds: Vec<_> = zones
                .iter()
                .map(|z| StarryNight::new(*z, red, red, BLACK, Speed::Med))
                .collect();
            for l in leds.iter_mut() {
                l.rng = mix_seed(seed);
                seed += 1;
            }
            for _ in 0..200 {
                let lit = leds
                    .iter_mut()
                    .map(|l| {
                        l.next_colour_state(&layout);
                        l.get_colour().r > 30
                    })
                    .filter(|x| *x)
                    .count();
                trials += 1;
                if lit == 0 || lit == 4 {
                    all_same += 1;
                }
            }
        }
        // Capture: 196 of 1111 frames (18%); four LEDs in lockstep would be 100%
        assert!(all_same * 100 / trials < 40, "{all_same}/{trials}");
    }

    #[test]
    fn hue_colour_primaries() {
        assert_eq!(hue_colour(0), Colour { r: 255, g: 0, b: 0 });
        assert_eq!(hue_colour(120), Colour { r: 0, g: 255, b: 0 });
        assert_eq!(hue_colour(240), Colour { r: 0, g: 0, b: 255 });
        assert_eq!(hue_colour(360), hue_colour(0));
    }

    #[test]
    fn neighbouring_seeds_are_unrelated() {
        // Streams from adjacent salts must not share their low bits, which is
        // what the twinkle decision uses
        let mut a = mix_seed(0x1000);
        let mut b = mix_seed(0x1030);
        let same = (0..256)
            .filter(|_| next_random(&mut a) % 256 == next_random(&mut b) % 256)
            .count();
        assert!(same < 16, "{same} of 256 draws matched");
    }

    #[test]
    fn random_colour_stars_vary() {
        let layout = KeyLayout::default_layout();
        let mut star = StarryNight::new(LedCode::ZonedKbLeft, WHITE, WHITE, BLACK, Speed::High)
            .with_random_colour(true);
        star.rng = 0x1234_5679;
        let mut peaks = Vec::new();
        for _ in 0..20000 {
            star.next_colour_state(&layout);
            if star.frame == 1 && peaks.last() != Some(&star.current_star) {
                peaks.push(star.current_star);
            }
        }
        peaks.dedup();
        assert!(
            peaks.len() > 3,
            "only {} distinct star colours",
            peaks.len()
        );
    }

    #[test]
    fn smart_colour_scale() {
        let t = Smart::new(LedCode::ZonedKbLeft, SmartSource::Temperature);
        assert_eq!(t.colour_for(20.0), t.cool);
        assert_eq!(t.colour_for(75.0), t.warm);
        assert_eq!(t.colour_for(120.0), t.hot);
        let u = Smart::new(LedCode::ZonedKbLeft, SmartSource::Usage);
        assert_eq!(u.colour_for(0.0), u.cool);
        assert_eq!(u.colour_for(50.0), u.warm);
        assert_eq!(u.colour_for(100.0), u.hot);
    }

    #[test]
    fn smart_follows_its_source() {
        let layout = KeyLayout::default_layout();
        inputs::set_cpu_usage(95.0);
        let mut usage = Smart::new(LedCode::ZonedKbLeft, SmartSource::Usage);
        usage.next_colour_state(&layout);
        assert_eq!(usage.get_colour(), usage.hot);
        inputs::set_cpu_usage(0.0);
    }

    #[test]
    fn music_maps_zones_to_bands() {
        assert_eq!(horizontal_position(LedCode::ZonedKbLeft), 0.0);
        assert_eq!(horizontal_position(LedCode::ZonedKbRight), 1.0);
        let layout = KeyLayout::default_layout();
        let low = Colour { r: 0, g: 0, b: 255 };
        let high = Colour { r: 255, g: 0, b: 0 };
        let mut bass = Music::new(LedCode::ZonedKbLeft, low, high);
        let mut treble = Music::new(LedCode::ZonedKbRight, low, high);
        inputs::set_audio(
            0.0,
            [
                1.0, 0.0, 0.0, 0.0,
            ],
        );
        bass.next_colour_state(&layout);
        treble.next_colour_state(&layout);
        // Bass zone at full level shows its own end of the gradient
        assert_eq!(bass.get_colour(), low);
        assert_eq!(treble.get_colour(), BLACK);
        // Half level is a quarter brightness (square curve)
        inputs::set_audio(
            0.0,
            [
                0.5, 0.0, 0.0, 0.0,
            ],
        );
        let mut half = Music::new(LedCode::ZonedKbLeft, low, high);
        half.next_colour_state(&layout);
        assert_eq!(half.get_colour(), Colour { r: 0, g: 0, b: 64 });
        inputs::set_audio(0.0, [0.0; 4]);
    }
}
