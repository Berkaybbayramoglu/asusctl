use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use asusd_user::config::*;
use asusd_user::ctrl_anime::{CtrlAnime, CtrlAnimeInner};
use asusd_user::sensors;
use config_traits::{StdConfig, StdConfigLoad};
use log::{error, info};
use rog_anime::usb::get_anime_type;
use rog_aura::AuraDeviceType;
use rog_aura::aura_detection::LedSupportData;
use rog_aura::effects::{Effect, SmartSource};
use rog_aura::keyboard::KeyLayout;
use rog_dbus::zbus_anime::AnimeProxyBlocking;
use rog_dbus::zbus_aura::AuraProxyBlocking;
use rog_dbus::{DBUS_NAME, find_iface_blocking, list_iface_blocking};
use tokio::signal::unix::{SignalKind, signal};
use zbus::Connection;

#[cfg(not(feature = "local_data"))]
const DATA_DIR: &str = "/usr/share/rog-gui/";
#[cfg(feature = "local_data")]
const DATA_DIR: &str = env!("CARGO_MANIFEST_DIR");
const BOARD_NAME: &str = "/sys/class/dmi/id/board_name";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut logger = env_logger::Builder::new();
    logger
        .filter_level(log::LevelFilter::Info)
        .parse_default_env()
        .target(env_logger::Target::Stdout)
        .format(|buf, record| writeln!(buf, "{}: {}", record.level(), record.args()))
        .init();

    info!("  user daemon v{}", asusd_user::VERSION);
    info!("    rog-anime v{}", rog_anime::VERSION);
    info!("     rog-dbus v{}", rog_dbus::VERSION);
    info!("rog-platform v{}", rog_platform::VERSION);

    let conn = zbus::blocking::Connection::system()?;

    let dbus = zbus::blocking::fdo::DBusProxy::new(&conn)?;
    let name = zbus::names::BusName::try_from(DBUS_NAME)?;
    if !dbus.name_has_owner(name.clone())? {
        info!("  waiting for system daemon to become ready on D-Bus...");
        let mut stream = dbus.receive_name_owner_changed()?;
        if !dbus.name_has_owner(name.clone())? {
            let (tx, rx) = std::sync::mpsc::channel();
            let name_clone = name.clone();
            std::thread::spawn(move || {
                for signal in stream.by_ref() {
                    if let Ok(args) = signal.args()
                        && args.name() == &name_clone
                        && args.new_owner().is_some()
                    {
                        let _ = tx.send(());
                        break;
                    }
                }
            });

            if rx.recv_timeout(std::time::Duration::from_secs(30)).is_err()
                && !dbus.name_has_owner(name.clone())?
            {
                error!("Timed out waiting for system daemon to become ready on D-Bus");
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "Timed out waiting for system daemon on D-Bus",
                )
                .into());
            }
        }
        info!("  system daemon is ready!");
    }

    let supported = list_iface_blocking()?;
    let config = ConfigBase::new().load();

    let early_return = Arc::new(AtomicBool::new(false));
    // Set up the anime data and run loop/thread
    if supported.contains(&"xyz.ljones.Anime".to_string())
        && let Some(cfg) = config.active_anime
    {
        let anime_type = get_anime_type();
        let anime_config = ConfigAnime::new().set_name(cfg).load();
        let anime = anime_config.create(anime_type)?;
        let anime_config = Arc::new(Mutex::new(anime_config));

        let anime_proxy_blocking = AnimeProxyBlocking::new(&conn)?;
        tokio::spawn(async move {
            // Create server
            let mut connection = match Connection::session().await {
                Ok(c) => c,
                Err(e) => {
                    error!("Failed to connect to D-Bus session bus: {e}");
                    return;
                }
            };
            if let Err(e) = connection.request_name(DBUS_NAME).await {
                error!("Failed to request D-Bus name {DBUS_NAME}: {e}");
                return;
            }

            // Inner behind mutex required for thread safety
            let inner = match CtrlAnimeInner::new(
                anime,
                anime_proxy_blocking.clone(),
                early_return.clone(),
            ) {
                Ok(i) => Arc::new(Mutex::new(i)),
                Err(e) => {
                    error!("Failed to initialize AniMe inner controller: {e}");
                    return;
                }
            };
            // Need new client object for dbus control part
            let anime_control = match CtrlAnime::new(
                anime_config,
                inner.clone(),
                anime_proxy_blocking,
                early_return,
            ) {
                Ok(c) => c,
                Err(e) => {
                    error!("Failed to initialize AniMe controller: {e}");
                    return;
                }
            };
            anime_control.add_to_server(&mut connection).await;
            if let Err(e) =
                tokio::task::spawn_blocking(move || -> Result<(), std::convert::Infallible> {
                    loop {
                        if let Ok(inner) = inner.clone().try_lock() {
                            inner.run().ok();
                        }
                    }
                })
                .await
            {
                error!("AniMe task failed: {e}");
            }
        });
    }

    let aura_stop = Arc::new(AtomicBool::new(false));
    let mut aura_task = None;
    // if supported.keyboard_led.per_key_led_mode {
    if let Some(cfg) = config.active_aura {
        let mut aura_config = ConfigAura::preset(&cfg)
            .unwrap_or_default()
            .set_name(cfg)
            .load();
        if aura_config
            .uses(|e| matches!(e, Effect::Smart(s) if s.source() == SmartSource::Temperature))
        {
            sensors::spawn_cpu_temp_feeder();
        }
        if aura_config.uses(|e| matches!(e, Effect::Smart(s) if s.source() == SmartSource::Usage)) {
            sensors::spawn_cpu_usage_feeder();
        }
        if aura_config.uses(|e| matches!(e, Effect::Music(_))) {
            sensors::spawn_audio_feeder();
        }
        // let baord_name = std::fs::read_to_string(BOARD_NAME)?;

        let led_support = LedSupportData::get_data("");

        let layout = KeyLayout::find_layout(led_support, PathBuf::from(DATA_DIR))
            .map_err(|e| {
                error!("{BOARD_NAME}, {e}");
            })
            .unwrap_or_else(|_| KeyLayout::default_layout());

        let mut aura_proxy_blocking = find_keyboard_aura()?;
        let stop = aura_stop.clone();
        aura_task = Some(tokio::task::spawn_blocking(move || {
            while !stop.load(Ordering::Relaxed) {
                aura_config.aura.next_state(&layout);
                let packets = aura_config.aura.create_packets();

                if let Err(e) = aura_proxy_blocking.direct_addressing_raw(packets) {
                    // asusd restarted or the keyboard was re-enumerated: wait
                    // for it to come back instead of leaving the keyboard
                    // frozen on the last frame
                    error!("Aura direct addressing error: {e}, reconnecting");
                    aura_proxy_blocking = loop {
                        std::thread::sleep(std::time::Duration::from_secs(2));
                        if stop.load(Ordering::Relaxed) {
                            return;
                        }
                        if let Ok(p) = find_keyboard_aura() {
                            info!("Aura: reconnected to asusd");
                            break p;
                        }
                    };
                }
                std::thread::sleep(std::time::Duration::from_millis(33));
            }
        }));
    }
    // }

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }

    // Hand the keyboard back to asusd. Without this it keeps the last frame
    // (often dark, with the music effect) after logout or `systemctl stop`.
    if let Some(task) = aura_task {
        aura_stop.store(true, Ordering::Relaxed);
        let _ = task.await;
        let restored = tokio::task::spawn_blocking(|| {
            let aura = find_keyboard_aura().map_err(|e| e.to_string())?;
            let mode = aura.led_mode().map_err(|e| e.to_string())?;
            aura.set_led_mode(mode).map_err(|e| e.to_string())
        })
        .await;
        match restored {
            Ok(Ok(())) => info!("Aura: restored the keyboard's builtin mode"),
            Ok(Err(e)) => error!("Aura: could not restore the builtin mode: {e}"),
            Err(e) => error!("Aura: could not restore the builtin mode: {e}"),
        }
    }
    Ok(())
}

/// asusd publishes each aura device under its own object path, such as
/// `/xyz/ljones/aura/19b6_2_3`, so find the laptop keyboard instead of
/// assuming the proxy's default path.
fn find_keyboard_aura() -> Result<AuraProxyBlocking<'static>, Box<dyn std::error::Error>> {
    find_iface_blocking::<AuraProxyBlocking>("xyz.ljones.Aura")?
        .into_iter()
        .find(|p| {
            matches!(
                p.device_type(),
                Ok(AuraDeviceType::LaptopKeyboard2021
                    | AuraDeviceType::LaptopKeyboardPre2021
                    | AuraDeviceType::LaptopKeyboardTuf)
            )
        })
        .ok_or_else(|| "no laptop keyboard aura device found on D-Bus".into())
}
