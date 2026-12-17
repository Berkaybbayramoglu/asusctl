use std::path::PathBuf;
use std::time::Duration;

use config_traits::{StdConfig, StdConfigLoad};
use rog_anime::{ActionLoader, AnimTime, AnimeType, Fade, Sequences as AnimeSequences, Vec2};
use rog_aura::effects::{
    AdvancedEffects as AuraSequences, Breathe, DoomFlicker, Effect, Music, Smart, SmartSource,
    StarryNight, Static,
};
use rog_aura::keyboard::LedCode;
use rog_aura::{Colour, Speed};
use serde::{Deserialize, Serialize};

use crate::error::Error;

const ROOT_CONF_DIR: &str = "rog";

fn root_conf_dir() -> PathBuf {
    let mut dir = dirs::config_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    dir.push(ROOT_CONF_DIR);
    dir
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ConfigAnime {
    pub name: String,
    pub anime: Vec<ActionLoader>,
}

impl ConfigAnime {
    pub fn create(&self, anime_type: AnimeType) -> Result<AnimeSequences, Error> {
        let mut seq = AnimeSequences::new(anime_type);

        for (idx, action) in self.anime.iter().enumerate() {
            seq.insert(idx, action)?;
        }

        Ok(seq)
    }

    pub fn set_name(mut self, name: String) -> Self {
        self.name = name;
        self
    }
}

impl Default for ConfigAnime {
    fn default() -> Self {
        Self {
            name: "anime-default".to_owned(),
            anime: vec![
                ActionLoader::AsusImage {
                    file: "/usr/share/asusd/anime/custom/diagonal-template.png".into(),
                    brightness: 1.0,
                    time: AnimTime::Fade(Fade::new(
                        Duration::from_secs(2),
                        None,
                        Duration::from_secs(2),
                    )),
                },
                ActionLoader::AsusAnimation {
                    file: "/usr/share/asusd/anime/asus/rog/Sunset.gif".into(),
                    brightness: 0.5,
                    time: AnimTime::Fade(Fade::new(
                        Duration::from_secs(6),
                        None,
                        Duration::from_secs(3),
                    )),
                },
                ActionLoader::ImageAnimation {
                    file: "/usr/share/asusd/anime/custom/sonic-run.gif".into(),
                    scale: 0.9,
                    angle: 0.65,
                    translation: Vec2::default(),
                    brightness: 0.5,
                    time: AnimTime::Fade(Fade::new(
                        Duration::from_secs(2),
                        Some(Duration::from_secs(2)),
                        Duration::from_secs(2),
                    )),
                },
                ActionLoader::Image {
                    file: "/usr/share/asusd/anime/custom/rust.png".into(),
                    scale: 1.0,
                    angle: 0.0,
                    translation: Vec2::default(),
                    time: AnimTime::Fade(Fade::new(
                        Duration::from_secs(2),
                        Some(Duration::from_secs(1)),
                        Duration::from_secs(2),
                    )),
                    brightness: 0.6,
                },
                ActionLoader::Pause(Duration::from_secs(1)),
                ActionLoader::ImageAnimation {
                    file: "/usr/share/asusd/anime/custom/sonic-wait.gif".into(),
                    scale: 0.9,
                    angle: 0.0,
                    translation: Vec2::new(3.0, 2.0),
                    brightness: 0.5,
                    time: AnimTime::Count(2),
                },
            ],
        }
    }
}

impl StdConfig for ConfigAnime {
    fn new() -> Self {
        Self::default()
    }

    fn file_name(&self) -> String {
        format!("{}.ron", self.name)
    }

    fn config_dir() -> std::path::PathBuf {
        root_conf_dir()
    }
}

impl StdConfigLoad for ConfigAnime {}

#[derive(Debug, Deserialize, Serialize)]
pub struct ConfigAura {
    pub name: String,
    pub aura: AuraSequences,
}

impl ConfigAura {
    pub fn set_name(mut self, name: String) -> Self {
        self.name = name;
        self
    }
}

impl Default for ConfigAura {
    fn default() -> Self {
        let mut seq = AuraSequences::new(false);
        let mut key = Effect::Breathe(Breathe::new(
            LedCode::W,
            Colour {
                r: 255,
                g: 0,
                b: 20,
            },
            Colour {
                r: 20,
                g: 255,
                b: 0,
            },
            Speed::Low,
        ));

        seq.push(key.clone());
        key.set_led(LedCode::A);
        seq.push(key.clone());
        key.set_led(LedCode::S);
        seq.push(key.clone());
        key.set_led(LedCode::D);
        seq.push(key);

        let key = Effect::Breathe(Breathe::new(
            LedCode::F,
            Colour { r: 255, g: 0, b: 0 },
            Colour { r: 255, g: 0, b: 0 },
            Speed::High,
        ));
        seq.push(key);

        let mut key = Effect::Static(Static::new(LedCode::RCtrl, Colour { r: 0, g: 0, b: 255 }));
        seq.push(key.clone());
        key.set_led(LedCode::LCtrl);
        seq.push(key.clone());
        key.set_led(LedCode::Esc);
        seq.push(key);

        let key = Effect::DoomFlicker(DoomFlicker::new(
            LedCode::N9,
            Colour { r: 0, g: 0, b: 255 },
            80,
            40,
        ));
        seq.push(key);

        Self {
            name: "aura-default".to_owned(),
            aura: seq,
        }
    }
}

/// LEDs on 4-zone and single-zone keyboards that the zoned packet can drive
const ZONED_LEDS: [LedCode; 10] = [
    LedCode::ZonedKbLeft,
    LedCode::ZonedKbLeftMid,
    LedCode::ZonedKbRightMid,
    LedCode::ZonedKbRight,
    LedCode::LightbarLeft,
    LedCode::LightbarLeftCorner,
    LedCode::LightbarLeftBottom,
    LedCode::LightbarRightBottom,
    LedCode::LightbarRightCorner,
    LedCode::LightbarRight,
];

impl ConfigAura {
    /// Names accepted by `preset`
    pub const PRESETS: [&'static str; 3] = [
        "starry-night", "smart", "music",
    ];

    /// Ready-made configs for the Armoury Crate software effects on zoned
    /// keyboards. Used when `active_aura` names one of `PRESETS` and no file
    /// with that name exists yet; the file is then written so it can be edited.
    pub fn preset(name: &str) -> Option<Self> {
        let make: fn(LedCode) -> Effect = match name {
            "starry-night" => |led| {
                Effect::StarryNight(
                    // Two star colours on black, as Armoury Crate does
                    StarryNight::new(
                        led,
                        Colour {
                            r: 255,
                            g: 255,
                            b: 255,
                        },
                        Colour {
                            r: 108,
                            g: 0,
                            b: 166,
                        },
                        Colour { r: 0, g: 0, b: 0 },
                        Speed::Med,
                    ),
                )
            },
            "smart" => |led| Effect::Smart(Smart::new(led, SmartSource::Temperature)),
            "smart-usage" => |led| Effect::Smart(Smart::new(led, SmartSource::Usage)),
            "music" => |led| {
                Effect::Music(Music::new(
                    led,
                    Colour {
                        r: 0,
                        g: 80,
                        b: 255,
                    },
                    Colour {
                        r: 255,
                        g: 0,
                        b: 120,
                    },
                ))
            },
            _ => return None,
        };
        let mut seq = AuraSequences::new(true);
        for led in ZONED_LEDS {
            seq.push(make(led));
        }
        Some(Self {
            name: name.to_owned(),
            aura: seq,
        })
    }

    /// Whether any effect in this config matches `pred`
    pub fn uses(&self, pred: impl Fn(&Effect) -> bool) -> bool {
        self.aura.effects().iter().any(pred)
    }
}

impl StdConfig for ConfigAura {
    fn new() -> Self {
        Self::default()
    }

    fn file_name(&self) -> String {
        format!("{}.ron", self.name)
    }

    fn config_dir() -> std::path::PathBuf {
        root_conf_dir()
    }
}

impl StdConfigLoad for ConfigAura {}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ConfigBase {
    /// Name of active anime config file in the user config directory
    pub active_anime: Option<String>,
    /// Name of active aura config file in the user config directory
    pub active_aura: Option<String>,
}

impl StdConfig for ConfigBase {
    fn new() -> Self {
        Self {
            active_anime: Some("anime-default".to_owned()),
            active_aura: Some("aura-default".to_owned()),
        }
    }

    fn file_name(&self) -> String {
        "rog-user.ron".to_owned()
    }

    fn config_dir() -> std::path::PathBuf {
        root_conf_dir()
    }
}

impl StdConfigLoad for ConfigBase {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_cover_all_zoned_leds() {
        for name in ConfigAura::PRESETS {
            let cfg = ConfigAura::preset(name).unwrap();
            assert_eq!(cfg.name, name);
            let leds: Vec<LedCode> = cfg.aura.effects().iter().map(Effect::led).collect();
            assert_eq!(leds, ZONED_LEDS);
            let packets = cfg.aura.create_packets();
            assert_eq!(packets.len(), 1, "zoned keyboards take a single packet");
            assert_eq!(
                &packets[0][..2],
                &[
                    0x5d, 0xbc
                ]
            );
        }
        assert!(ConfigAura::preset("aura-default").is_none());
    }

    #[test]
    fn preset_inputs_are_detected() {
        let music = ConfigAura::preset("music").unwrap();
        assert!(music.uses(|e| matches!(e, Effect::Music(_))));
        assert!(!music.uses(|e| matches!(e, Effect::Smart(_))));
    }
}
