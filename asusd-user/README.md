# daemon-user

This crate is for the binary of `asusd-user` and its helper lib.

The purpose of `asusd-user` is to run in userland and provide the user + third-party apps an interface for such things as creating AniMe sequences (and more in future, see todo list).

`asusd-user` should try to be as simple as possible while allowing a decent degree of control.

## Keyboard effects

`asusd-user` can drive software lighting effects on laptop keyboards through
`asusd`'s direct addressing. The active effect file is named by `active_aura`
in `~/.config/rog/rog-user.ron`:

```ron
(
    active_anime: None,
    active_aura: Some("starry-night"),
)
```

These names are built in. The first time one is used it is written to
`~/.config/rog/<name>.ron`, where colours, speed and thresholds can be edited:

| Name | Effect |
|---|---|
| `starry-night` | Zones and light bar twinkle independently between two colours, timed after Armoury Crate's Starry Night |
| `smart` | Colour follows CPU temperature: green at 55 °C, yellow at 75 °C, red at 95 °C |
| `smart-usage` | As `smart`, following CPU usage (10 % to 90 %) |
| `music` | Zones show bass to treble of the audio playing, the light bar the overall level. Needs `parec` or `pw-record` |

The presets address the four zones and light bar of zoned keyboards. Run the
daemon with `systemctl --user enable --now asusd-user`. Setting a builtin mode
with `asusctl` or ROG Control Center while it runs is overridden on the next
frame, so stop the service first.

## TODO

- [ ] CLI for basic settings/interaction
- [ ] RGB keyboard per-key programs
- [ ] User profiles (fan, cpu etc). These would be replacing the system-daemon profiles only when the user is active, otherwise system-daemon defaults to system settings.
- [ ] Audio EQ visualiser - for use with anime (keyboard: see `music` above)