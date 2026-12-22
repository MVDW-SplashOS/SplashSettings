# SplashSettings

The SplashOS Settings app (GTK 4 + libadwaita). SplashOS has its own
desktop, so it doesn't use GNOME Settings.

| Panel | Uses |
|-------|------|
| Wi-Fi & Network | NetworkManager (`nmcli`) |
| Bluetooth | BlueZ (`bluetoothctl`) |
| Displays | the `splash-displays` Wayfire plugin of SplashShell, over Wayfire's IPC (`$WAYFIRE_SOCKET`) |
| Sound | PipeWire / PulseAudio (`pactl`) |
| Appearance | dark style and accent colour (`gsettings`) |
| Devices | `/sys` and udev, `splash-devices` (below) |
| Date & Time | `timedatectl` |
| System Update | the update server, `splash-update` |
| Accounts | Google, for YouTube in Media Player; Surf shows Google's sign-in page |
| Privacy | problem reporting ([SplashReport](https://github.com/MVDW-SplashOS/SplashReport)) |
| About | `hostnamectl`, `/proc` |
| Apps | the settings other apps declare (below) |

The **Advanced Settings** switch below the sidebar changes the view
(`src/advanced.rs`; off at first, kept in
`~/.config/splashos/settings/com.splashos.Settings.json`). Off, Devices is a
short list in plain words, and the refresh rate, variable refresh rate and
pointer movement (Displays), the kernel (About) and installing from a file
(System Update) are not shown. Hidden options keep their values.

## Settings of apps

An app (a Flatpak too) declares its settings in
`share/splashos/settings/<app id>.json`. Settings shows a page for it under
**Apps** and writes the user's choices to `splashos/settings/<app id>.json`
below the XDG_CONFIG_HOME the app sees: `~/.config` for an app of the system,
`~/.var/app/<app id>/config` for a Flatpak. Buttons and `changed_action` run
actions of the app over D-Bus (`org.freedesktop.Application.ActivateAction`).
The format is in the developer manual (`manual` repo,
`developer-manual/settings.md`); `src/appsettings.rs` reads it. Change both
together.

`splash-settings <panel>` opens a panel (`app/<app id>` for an app), also in
a Settings that is already running. Apps open a panel over D-Bus: the action
`show-panel` on `com.splashos.Settings`, which is D-Bus activatable
(`data/com.splashos.Settings.service`).

## Devices

The Devices page lists what is in and on the computer and switches it off
through the root helper `splash-devices` (pkexec). A USB device has a row
for each thing it does, so a webcam's microphone can be off while the
camera works. Off is the kernel's own: no driver may bind (PCI), the
interfaces are not authorized (USB), the input is inhibited (built-in
keyboards and touchpads). `/var/lib/splashos/devices/disabled` remembers
it; `splash-devices.service` applies that at boot and a udev rule when a
device is plugged in. Graphics cards, disks in use and the last input device
cannot be switched off. If somebody locks themselves out: start with
`splashos.devices=all` on the kernel command line, everything stays on.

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

It installs `splash-settings`, `splash-update` and `splash-devices`, plus the files in `data/`:
- the desktop entry and the D-Bus service file
- the polkit actions for `splash-update` and `splash-devices`
- the udev rule and the service that keep devices off
- rules that let administrators at the computer update, switch devices,
  set the time and rename it without a password

The BuildScripts package is `splash_settings`.

## Tests

```sh
cargo test --offline --lib
env -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a cargo test --offline --test gui
```

The GUI tests drive every panel against scripted system tools. Unset
`WAYLAND_DISPLAY`, or GTK opens the test windows on your real desktop.
