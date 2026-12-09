# SplashSettings

The SplashOS Settings app (GTK 4 + libadwaita). SplashOS has its own
desktop, so it doesn't use GNOME Settings.

| Panel | Uses |
|-------|------|
| Wi-Fi & Network | NetworkManager (`nmcli`) |
| Bluetooth | BlueZ (`bluetoothctl`) |
| Sound | PipeWire / PulseAudio (`pactl`) |
| Appearance | dark style and accent colour (`gsettings`) |
| Date & Time | `timedatectl` |
| System Update | the update server, `splash-update` |
| Privacy | problem reporting ([SplashReport](https://github.com/MVDW-SplashOS/SplashReport)) |
| About | `hostnamectl`, `/proc` |

## System updates

Settings reads `https://syspkg.splashos.com/update/<VERSION_ID>/latest.json`,
which SplashBuilder's `mkupdate.sh` publishes.
- **Download:** it fetches the patch for the running image (`IMAGE_VERSION`
  in os-release) when there is one, otherwise the full image. Downloads
  resume after an interruption.
- **Staging:** the root helper `splash-update` (run through pkexec) checks
  the file and stores it on the data partition. It then queues it on the
  boot manager partition (label `SplashBootloader`).
- **Installing:** at the next start the
  [Splash Boot Manager](https://github.com/MVDW-SplashOS/SplashBootManager)
  installs it.

An image or patch can also be installed from a file.
`/etc/splashos/update.conf` can set `server=URL`, `server=none` or a
`channel=` manifest URL.

## Building

```sh
cargo build --release --offline     # crates are vendored (vendor/)
```

It installs `splash-settings` and `splash-update`, plus the files in `data/`:
- the desktop entry
- the polkit action for `splash-update`
- rules that let administrators at the computer update, set the time and
  rename it without a password

The BuildScripts package is `splash_settings`.

## Tests

```sh
cargo test --offline --lib
env -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a cargo test --offline --test gui
```

The GUI tests drive every panel against scripted system tools. Unset
`WAYLAND_DISPLAY`, or GTK opens the test windows on your real desktop.
