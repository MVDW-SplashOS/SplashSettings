# SplashSettings

The SplashOS Settings app (GTK 4 + libadwaita). SplashOS has its own
desktop, so it doesn't use GNOME Settings.

| Panel | Uses |
|-------|------|
| Wi-Fi & Network | NetworkManager (`nmcli`) |
| Bluetooth | BlueZ (`bluetoothctl`) |
| Displays | the `splash-displays` Wayfire plugin of SplashShell, over Wayfire's IPC (`$WAYFIRE_SOCKET`) |
| Power | screen, sleep and the power button (`gsettings`; SplashShell's `com.splashos.power`), `upower` |
| Sound | PipeWire / PulseAudio (`pactl`) |
| Mouse & Touchpad | GNOME's keys (`gsettings`, `org.gnome.desktop.peripherals`), which SplashShell hands to Wayfire |
| Keyboard | layouts, special characters and repeating keys (`gsettings`, as above), the login screen (`localectl`), Wayfire's shortcuts |
| Appearance | dark style, accent colour, Reduced Animations and Reduced Graphics (`gsettings`; the last is SplashAdwaita's `com.splashos.desktop`) |
| Notifications | Do Not Disturb and what each app may show (GNOME's keys, followed by SplashShell) |
| Default Apps | the user's `mimeapps.list`, through GIO |
| Accessibility | text and pointer size, contrast, animations (`gsettings`) |
| Desktop | the icons on the desktop, declared by SplashShell (`com.splashos.Shell`, see below) |
| Devices | `/sys` and udev, `modprobe -R`, `modinfo` and the kernel log, `splash-devices` (below) |
| Storage | udisks2 over D-Bus, `df` (below) |
| Date & Time | `timedatectl` |
| System Update | the update server, `splash-update` |
| Accounts | who can log in and automatic login, `splash-users` (below); online accounts, a row for each account at a company: YouTube for Media (Surf shows Google's sign-in page) files, through `rclone`, and calendars, which SplashCalendar syncs (Apple and Nextcloud both ways; Google and Microsoft by an address, only to read: they let only registered apps do more); password managers, connected for Passwords (`splash-passwords`) |
| Search | whether files are found by what is in them, by what pictures and videos show, and in which folders ([SplashSearch](https://github.com/MVDW-SplashOS/SplashSearch)) |
| Privacy | problem reporting ([SplashReport](https://github.com/MVDW-SplashOS/SplashReport)) |
| Registry | only with Advanced Settings on: every setting in a tree, through [`registry`](https://github.com/MVDW-SplashOS/registry) |
| About | `hostnamectl`, `/proc` |
| Apps | the settings other apps declare (below) |

The sidebar has System Update at the top and the other pages under headings:
`category` in `src/panels/mod.rs` says which, `all` there has the order.

The **Advanced Settings** switch below the sidebar changes the view
(`src/advanced.rs`; off at first, kept in
`~/.config/splashos/settings/com.splashos.Settings.json`). Off, Devices is a
short list in plain words, and the refresh rate, variable refresh rate and
pointer movement (Displays), the kernel (About) and installing from a file
(System Update) are not shown. Hidden options keep their values.

**Search** (Ctrl+F, or just typing) finds pages, the rows on them, and other
words for a page (`keywords` in `src/search.rs`: add them with a new page).

Most rows are a key of `gsettings`: `src/panels/keys.rs` ties a switch or a
choice to one, and hides it when the image does not have the key.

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

## People and automatic login

The Accounts page adds, changes and removes the accounts of this computer
through the root helper `splash-users` (pkexec; it always asks for an
administrator's password). `/etc` is a volatile overlay, so after each change
the regular accounts, with their password hashes, are saved in
`/var/lib/splashos/users/users.json` (root only). `splash-users.service` puts
them back at boot, before anybody can log in; when the file is damaged the
image's own accounts stay. A password changed with `passwd` is not saved.

Automatic login is greetd's `[initial_session]`: only for the first session
after the start, logging out shows the login screen. The last administrator
and accounts that are logged in cannot be removed. Files that were kept go
back to the account when the same login name is added again.

**Ask for the Administrator Password** (same page) switched off runs
`splash-users ask off`. That writes a polkit rule that says yes to everybody in
`wheel`, for every action: Settings, `pkexec`, `run0`, disks. sudo is not in the
image; when `/etc/sudoers.d` is there, it gets a `NOPASSWD` rule too. The choice
is the file `/var/lib/splashos/no-admin-password`, from which
`splash-users.service` writes the rules again at every start. `su` asks for
root's own password and is not changed. To undo it without Settings:
`run0 splash-users ask on`.

## System settings after a restart

The device name, the time zone, automatic time and the keyboard of the login
screen are in `/etc`, which is the image's again at every start. `splash-keep`
(`src/keep.rs`) saves what differs from the image in `/var/lib/splashos/keep`,
whichever program changed it (`splash-keep-save.path`, and once more when the
system stops), and puts it back early in the boot (`splash-keep.service`).
What is the same as the image's is not kept, so a newer image can change it.

## Connected computers

Accounts › Connected Computers: the other computers of the account, whether
they are connected, files on their way, and what is shared. The work is done by
[SplashLink](https://github.com/MVDW-SplashOS/SplashLink), which also reads the
switches (`link-…` in `sync-options.json`). Without it the row is not there.

## SplashOS account

One account for all devices of somebody, and the website. SplashOS works without
one. The account, its rows and dialogs, and the rules of syncing are the crate
`splash-account` of [SplashKit](https://github.com/MVDW-SplashOS/SplashKit); the
server is [SplashCloud](https://github.com/MVDW-SplashOS/SplashCloud), which
cannot read what is in an account. `src/cloud.rs` is this computer's side:

- `splash-accounts --sync` runs every quarter of an hour
  (`splash-accounts-sync.timer`), and when something changes on the page. It
  makes the linked accounts and the settings in `SETTINGS` the same as in the
  account, tells the other devices which Flatpaks are here, and installs those
  that were sent to this computer. Each of the three has a switch.
- `splash-accounts --wait` (`splash-accounts-wait.service`, started by the first
  sync) keeps one question open at the server, which answers when something
  changes. So an app that is chosen on a phone is installed within seconds. One
  that can't be installed is marked, and whoever sent it reads that.
- The account remembers the apps, also after the computer is gone. An app that
  is installed goes in at once (`splash-accounts-sync.path` watches flatpak);
  one that is removed goes out, unless another device has it. After signing in
  Settings asks which ones to install again; it sends them to this computer
  like any other device would.
- Two devices changed the same thing: the first one to sync wins.
- `~/.local/share/splashos/accounts/splashos.json` (mode 0600) has the key of the
  account. Like the Google session it is not encrypted: programs outside a
  sandbox can read it.

There is no public server yet, so the page does not show the account. To try it
with your own, write `{"server": "https://…"}` in
`~/.config/splashos/account.json`, or set `SPLASH_ACCOUNT_SERVER`.

`SPLASH_CLOUD=http://127.0.0.1:8080 cargo test --test cloud` tries syncing on a
SplashCloud with `SIGN_UP=open`.

## Online accounts

There is one row for each account at a company (`src/online.rs`): Google, Apple,
Microsoft, Dropbox and others. Its dialog has a switch for each thing it is used
for. Somebody can have more than one at the same company, each with a name such
as Work. The names are in `~/.local/share/splashos/accounts/online.json`; what
an account has is kept where the apps look for it. Files can show all of them;
Media uses one YouTube session at a time (`google.cookies`), and those of other
accounts wait beside it (`youtube-<id>.cookies`).

The Accounts page signs in to Google in a window of Surf
(`surf-browser --sign-in=FILE`). `splash-accounts` hands the YouTube session
to apps that ask for it over D-Bus (`com.splashos.Accounts`, started when it
is needed): it asks the user the first time and remembers the answer in
`~/.local/share/splashos/accounts/permissions.json`, which the switches on the
page change. Media is allowed from the start. Who asks is read from
the bus and `/proc`, not from what the app says. Programs that anybody can
replace, and interpreters such as Python, are asked about every time.

This keeps Flatpaks out. A program outside a sandbox runs as the user and can
read the session's file (mode 0600, not encrypted) without asking. The
interface is in the developer manual (`manual` repo,
`developer-manual/accounts.md`) and in `src/accounts.rs`.

### Accounts with files

Google Drive, Dropbox, OneDrive, iCloud Drive, MEGA, pCloud, Box and Nextcloud
are linked on the same page, when `rclone` is installed. The switch of an
account says whether Files shows it; Files follows the file and has no way of
its own to add one. Switching it off closes it, signing out forgets it. The
code is `splash-remote` in SplashKit, which Files uses too (servers are added
there). They are not in the SplashOS account yet: some services give every
device a key of its own that cannot be copied.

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

### Drivers

The Devices page also shows which driver each device has and lists first what
is wrong: none fits, it did not start, or firmware is missing (from the kernel
log, and only if nothing came of the device: drivers try several versions). Drivers are part
of the image, so nothing is installed here. A device's details have the choice
of driver and the restart described below.

Where the kernel has two drivers for a PCI device, another can be chosen
(`splash-devices driver KEY MODULE`, through `driver_override`). It is tried at
once; when it does not start, the kernel's choice comes back and nothing is
remembered. The choice is in `/var/lib/splashos/devices/drivers` and
`splash-devices.service` applies it at boot. Intel sound (`snd_hda_intel` or
SOF) also needs a parameter of `snd_intel_dspcfg`; that is set as well.
Graphics cards and disk controllers keep their driver: the screen and the
system depend on them. `splashos.devices=all` ignores the choices too.
`splash-devices restart KEY` stops a driver and starts it again.

### Additional drivers

Some drivers are not in the image: they are large, or their makers do not let
others pass them on (NVIDIA, DisplayLink, Broadcom Wi-Fi, some HP printers,
Xbox wireless adapters, Razer). The Devices page offers one when the
hardware for it is here, and a notification tells about it once. The root
helper `splash-drivers` (`src/extra.rs`) gets the list from
`https://syspkg.splashos.com/drivers/`, which is made from `drivers/` in the
`configuration` repository and signed (`data/drivers.pem`). The driver itself
comes from its maker and is checked against the list. A copy of the list and the
recipes is in the image (`data/drivers`), and a file of a driver that is on a USB
stick or in Downloads is used, so a Wi-Fi card that needs a driver can get it
without a connection.

`splash-drivers detect` installs and updates fitting drivers without a question:
when a device is plugged in and when the list was fetched. "Install Automatically"
switches that off (the file `by-hand` next to the drivers). Large ones wait for a
connection that is not metered, one that was removed by hand stays away, and
nothing is installed without a data partition. `splash-drivers follow`
tells in notifications how it goes.

It lives in `/var/lib/splashos/drivers/NAME`, as `/usr` is new at every start.
`splash-drivers.service` links it into the system at boot, and kernel modules
are compiled on the computer: when it is installed, and by
`splash-drivers-rebuild.service` after an update with another kernel. The device
works with the driver of SplashOS meanwhile, and also when the driver does not
start, or when the login screen did not appear twice. NVIDIA's takes the place
of `nouveau`: `modprobe` asks `splash-drivers instead nouveau` first
(`data/splashos-drivers.conf`). With `splashos.drivers=off` on the kernel command
line none of them is used. `journalctl -u splash-drivers` and
`/var/lib/splashos/drivers/NAME/build.log` say what went wrong.

Smart card readers have no driver in the kernel. The service `pcscd` talks to
them with the driver of the `ccid` package, and that counts as their driver.
Fingerprint readers (`libfprint`) and scanners (`sane_backends`) work the same way.

### Fingerprints

With a reader, the Accounts page has a group to add and remove the fingers of who
is logged in (`src/fingers.rs`, over D-Bus with `fprintd`, which keeps them in
`/var/lib/fprint`). They log in at the login screen (`greetd-fingerprint` in the
recipe of `greetd`); administrator questions still want the password.

## Storage

The Storage page (`src/disks.rs`, `disks` for `splash-settings`) shows every
disk with its volumes: the total size, what is used and free, and per volume a
bar with how full it is, as `df` counts it (what the file system keeps for
itself is not free). Of volumes that are not mounted, and of the system's own
(it is below an overlay), that is unknown and grey. Below the disk with the files and
apps is what can go (`src/storage.rs`): leftovers of apps, the trash and, when
that disk is almost full, the largest apps to offload; then what every app
takes. The Store does that work: `splash-store --storage`, `--offload`,
`--restore` and `--clean`; with a Store that has no `--storage` it is not shown.
The page also mounts,
renames, checks, formats, deletes and creates them, erases whole disks and
ejects them. udisks2 does the work, so there is no root helper: a USB stick
needs no password, a disk in the computer does. Only the file systems whose
`mkfs` is in the image are offered (FAT32, ext4 and Btrfs now; exFAT and NTFS
once their tools are).

What SplashOS runs from is locked: everything mounted outside `/run/media`,
`/media` and `/mnt`, the root of the kernel command line (it is below an
overlay, udisks does not see it mounted), the boot manager, active swap,
members of a RAID or LVM, and on the system's disk the EFI partition and
everything with a SplashOS label. A disk with something locked cannot be
erased. Right before a change the disks are read again, and nothing happens
when it is not the same disk any more. Making encrypted volumes is not there yet.

### Moving and resizing

The map of a disk (`src/panels/partmap.rs`) can be edited: drag an edge to
resize a partition, its middle to move it, or use "Resize or Move…" for exact
numbers. Nothing changes until Apply, and several changes go together. ext4 and
Btrfs can get another size, FAT, exFAT and NTFS can only move. The system,
the boot manager, EFI and swap stay where they are.

udisks can resize but not move, so that is the work of the root helper
`splash-disks` (pkexec; `src/disks/mover.rs`):

- `usage` says how full partitions are that are not mounted, from their
  superblocks (no password; it takes nothing from who runs it).
- `apply PLAN` gets the disk as the page saw it and as it should be, looks at
  the disk again, makes the plan itself (`src/disks/arrange.rs`) and refuses
  when the disk is another one or anything does not fit.
- `boot` (`splash-disks.service`) does what could not be done while SplashOS
  ran, before /var is mounted, and restarts. `cancel` takes that back.

A partition only moves into free space or over itself, in pieces that are never
larger than the distance, and its place in the partition table changes when the
copy is complete. How far it is stands in a journal on the boot manager's
partition (`splashos/partitions.json`), so after a power cut it goes on at the
next start. When the disk gives errors the copy is put back.

One volume that only changes size where it is goes through udisks: smaller does
the file system first, larger the partition first. `splashos-data` can grow
that way while the system runs. Without `splash-disks`, `sfdisk` or the boot
manager's partition nothing can be moved.

## Passwords

polkit needs an agent to ask for a password and the desktop has none, so
Settings is the agent for its own process (`src/polkit.rs`): for udisks and
for its `pkexec` helpers. The password goes to polkit's own
`polkit-agent-helper-1`, which checks it.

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

It installs `splash-settings`, `splash-accounts`, `splash-users`, `splash-update`, `splash-devices`, `splash-disks` and `splash-drivers`, plus the files in `data/`:
- the desktop entry and the D-Bus service files
- the polkit actions for `splash-update`, `splash-devices`, `splash-disks` and `splash-users`
- the service that puts the accounts back at boot
- the service that moves partitions at boot
- the udev rule and the service that keep devices off
- rules that let administrators at the computer update, switch devices,
  set the time and rename it without a password

The BuildScripts package is `splash_settings`.

## Tests

```sh
cargo test --offline --lib
env -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a cargo test --offline --test gui
```

`tests/disks_live.rs` runs the Storage page's steps against the real udisks, on
a disk image it makes itself, so it needs no password:

```sh
cargo test --offline --test disks_live --no-run
target/debug/.../disks_live-... --ignored --nocapture --test-threads=1
```

`tests/vm/partitions.py` moves partitions in a virtual machine of the whole
system (`tests/e2e/image.py` of SplashShell makes the image): live, at a
restart, and with the power cut while /var is copied:

```sh
QEMU=qemu-system-x86_64 tests/vm/partitions.py IMAGEDIR WORKDIR live   # or start, cut, halfway, udisks
```

The GUI tests drive every panel against scripted system tools; `-- devices
drivers` at the end runs only those scenarios. Unset
`WAYLAND_DISPLAY`, or GTK opens the test windows on your real desktop.
