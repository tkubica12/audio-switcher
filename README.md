# audio-switcher

[![CI](https://github.com/tkubica12/audio-switcher/actions/workflows/ci.yml/badge.svg)](https://github.com/tkubica12/audio-switcher/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/tkubica12/audio-switcher)](https://github.com/tkubica12/audio-switcher/releases/latest)
[![License: MIT](https://img.shields.io/github/license/tkubica12/audio-switcher)](LICENSE)

**See, switch and adjust the default Windows audio output and input with one click.**

Windows hides this behind a tray flyout, a Settings page and a long list of devices you never use.
audio-switcher puts it where you can see it. One icon next to the clock shows the current input (top
half) and the current output (bottom half) as two short codes. Click it, pick a device from a short
list of *your* devices, and you are done. Volume and mute sit in the same place.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/tray-dark.png">
    <img alt="Six states of the tray icon: a coloured chip with a two-letter code and a volume bar for the input on the top half and for the output on the bottom half" src="docs/tray-light.png" width="400">
  </picture>
  <br>
  <sub>The tray icon in six situations, drawn at 24 pixels as a 150 % display shows it and enlarged
  four times. Top half: the input. Bottom half: the output. Each half has the colour and the
  two-letter code of its device and a bar for the volume. Two headsets share a glyph but have their
  own codes (3rd and 4th icon). A red cross means muted (5th), a grey chip means no device (6th).</sub>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/flyout-dark.png">
    <img alt="The flyout with the outputs and inputs you chose" src="docs/flyout-light.png" width="340">
  </picture>
  <br>
  <sub>The flyout. All names are made up: the screenshots are rendered from demo data
  (<code>tools\make-screenshots.ps1</code>).</sub>
</p>

## Features

- **At a glance.** One tray icon, always current: the input on the top half, the output on the
  bottom half. Each half is a chip in the colour of the device with a two-letter code you choose
  (`NB` notebook, `PH` headphones, `ST` streaming speaker, ...) and a small bar for the volume. A red
  cross means muted and a grey chip means there is no device. The tooltip names both devices and
  their volume.
- **One click to the list, one click to switch.** The flyout opens next to the icon, lists only the
  devices you chose, in your order, and marks the current one. Clicking a device makes it the
  default for every Windows role (default, media and communications; you can narrow that down).
  The flyout stays open, so you can adjust the volume right after.
- **Volume where you switch.** The current output and the current input have a slider and a mute
  button. The mouse wheel, the arrow keys and a middle click on a half of the tray icon work too.
- **Only what you care about.** In Settings you tick the devices to offer, rename them, restyle them,
  give them a tray code and put them in order. Everything else stays out of the way.
- **An equalizer per output.** Give your headphones more bass and leave the laptop speakers flat: a
  10-band equalizer with presets, remembered per device and applied by the free
  [Equalizer APO](#equalizer) whenever audio plays through that device. Optional; nothing changes
  until you turn it on.
- **Reconnect Bluetooth from the list.** A disconnected paired headset or speaker stays grey, but
  offers **Connect Bluetooth** when its driver supports it. Click to reconnect, watch the countdown,
  and the app switches only when that exact endpoint connects. Failed attempts can be retried;
  nothing silently falls back to a different device.
- **Always correct.** When Windows switches on its own (a headset connects), when another app changes
  the default, or when you use the keyboard volume keys, the icons follow at once. The app listens
  to Core Audio notifications; it does not poll while idle.
- **Small and quiet.** One executable of under 1 MB: no installer, no runtime, no admin rights (only
  the optional Equalizer APO needs them to install). Light and dark themes, per-monitor DPI.
- **Versioned.** The version is shown in the flyout, in the tray menu, in Settings and in the file
  properties of the exe. Releases are built by GitHub Actions from a tag.

## Install

Windows 11, 64-bit. No administrator rights are needed.

```powershell
irm https://raw.githubusercontent.com/tkubica12/audio-switcher/main/install.ps1 | iex
```

The script ([read it first](install.ps1), it is short) does this:

1. Downloads `audio-switcher.exe` and its `.sha256` file from the latest GitHub release and checks
   the hash.
2. Asks a running copy to exit, then installs the exe to `%LOCALAPPDATA%\Programs\audio-switcher\`.
3. Adds a Start menu shortcut.
4. On the first install, turns on *Start with Windows* (change it in the tray menu or in Settings).
5. Starts the app.

**Update** by running the same command again. Your settings are not touched.

Options need the script-block form:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/tkubica12/audio-switcher/main/install.ps1))) -Version 0.1.0 -NoAutostart
```

| Option | Effect |
| --- | --- |
| `-Version 0.1.0` | Install that release instead of the latest one. |
| `-InstallDir <folder>` | Install somewhere else. |
| `-NoAutostart` | Do not turn on *Start with Windows* during a first install. |
| `-NoLaunch` | Do not start the app afterwards. |
| `-Uninstall` | Remove the app, the shortcut and the autostart entry. Your settings are kept. |

**Manual install.** Download `audio-switcher.exe` from the
[latest release](https://github.com/tkubica12/audio-switcher/releases/latest), put it anywhere and run
it. To check the download, compare the hash with the `.sha256` file from the same release:

```powershell
(Get-FileHash .\audio-switcher.exe -Algorithm SHA256).Hash
Get-Content .\audio-switcher.exe.sha256
```

The hash proves that the file arrived intact. It does not prove who built it, because it comes from
the same place as the exe. The exe is not code-signed. The release workflow builds it from the
tagged commit, and you can always [build it yourself](#building). A browser download may trigger a
SmartScreen warning; the install script downloads with PowerShell, which does not mark the file.

## Using it

### The tray icon

| Action | Result |
| --- | --- |
| Left click | Opens the flyout (click again to close it). |
| Right click | Opens the menu: the outputs and the inputs as radio items, Disconnect Bluetooth, Settings, Equalizer, Start with Windows, Windows sound settings, About, Exit. |
| Middle click | Mutes or unmutes the device of the half you click: the top half is the input, the bottom half the output. |
| Hover | Shows, for example, `Input: Laptop — 72%` and `Output: Headphones — 42%` on two lines. If the communications default is a different device, a third line says `Output for calls: ...` (when it fits into the 127 characters Windows allows). |

Every half shows a two-letter code. Until you choose one, it comes from the glyph of the device:
`NB` laptop, `SP` speaker, `PH` headphones, `HS` headset, `EB` earbuds, `MI` microphone, `CM` webcam,
`MO` monitor, `US` USB, `BT` Bluetooth, `CR` car, `HM` home, `PJ` projector, `AU` other. Give each
device you use its own code (for example `SC` and `1M` for two Bluetooth headsets, `ST` for a
streaming speaker) in Settings or with the `short` key in the config file. The code and the colour
together tell the devices apart at a glance, even at 16 pixels.

Windows 11 puts new tray icons in the overflow menu. At start the app asks Windows to show its icon
next to the clock (Settings → General → *Keep the tray icon next to the clock*). If it is still
hidden, open *Windows Settings → Personalization → Taskbar → Other system tray icons* and switch
audio-switcher on, or drag the icon out of the overflow menu. Version 0.1.0 had two icons; the
second one is removed the first time 0.2.0 starts.

### The flyout

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/flyout-dark.png">
    <img alt="The flyout" src="docs/flyout-light.png" width="300">
  </picture>
</p>

- Click a device to make it the default. The flyout stays open, so you can set the volume of the new
  device straight away. If the current device is not in your list, it is shown at the top, so the
  flyout never hides what is in use.
- The current device of each section has a slider and a mute button (the speaker icon next to the
  slider). Disconnected Bluetooth devices with **Connect Bluetooth** can be clicked to reconnect;
  other unavailable devices remain disabled. Connected Bluetooth devices have an eject button on the
  right that [disconnects](#bluetooth-reconnect) them.
- When [Equalizer APO](#equalizer) is installed, the current output also has an equalizer button
  (top right, blue while its equalizer is on). It opens the Equalizer tab of Settings for that
  device.
- If the communications default differs from the current device, a click on the current device sets
  all the roles to it.
- Keyboard: <kbd>↑</kbd> <kbd>↓</kbd> or <kbd>Tab</kbd> move the focus, <kbd>Enter</kbd> or
  <kbd>Space</kbd> switch, <kbd>←</kbd> <kbd>→</kbd> change the volume of the focused row by 2 %,
  <kbd>M</kbd> mutes, <kbd>Esc</kbd> closes. The mouse wheel over a row changes that row's volume;
  over anything else in a section, the volume of its current device.
- The flyout closes when it loses focus (you click somewhere else) or when you press <kbd>Esc</kbd>;
  it never closes just because you chose a device. Starting audio-switcher a second time shows the
  flyout of the running copy instead of starting another one.

### Bluetooth reconnect

Pair the speaker or headphones in Windows first and select them in Settings. When the row says
**Connect Bluetooth**, click it (or pick it in the tray menu). The icon stays grey and a
**Connecting...** countdown appears. Once Windows confirms the selected endpoint is active, the
row gains its colour and the app makes it the default for the roles chosen in Settings.
The flyout stays open for volume adjustment.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/bluetooth-connecting-dark.png">
    <img alt="A Bluetooth headset reconnecting with a countdown while the current output remains selected" src="docs/bluetooth-connecting-light.png" width="300">
  </picture>
</p>

If the driver accepts the request but the output is still disconnected after five seconds,
audio-switcher looks up the paired Classic Bluetooth device by its Windows container ID. It can
ask that device for its services [without using the cache](https://learn.microsoft.com/uwp/api/windows.devices.bluetooth.bluetoothdevice.getrfcommservicesasync)
up to three times. This can briefly establish a Bluetooth link. The app retries the audio request
while the link is up, but **only an active audio output counts as success**. The speaker's display
can say *Connected* before Windows can play sound.

The entire attempt still times out after 25 seconds. **Failed - retry** lets you try again; wake
the speaker, check the selected input and disconnect it from another host if necessary. Selecting
another connected device in audio-switcher cancels discovery and the pending automatic switch.
Closing the flyout does not cancel it. A request already sent to the Windows driver cannot be
recalled; Windows may independently auto-select newly connected devices.

This uses Microsoft's documented
[`KSPROPERTY_ONESHOT_RECONNECT`](https://learn.microsoft.com/windows-hardware/drivers/audio/ksproperty-oneshot-reconnect)
on the endpoint's audio adapter. Driver acceptance is **not** reported as a successful connection:
Core Audio endpoint notifications confirm it, with a short-lived fallback check during the attempt.
There is no idle polling. The app neither pairs new devices nor resets the Bluetooth radio, and
never changes volume as part of reconnecting. A powered-off/deeply sleeping device cannot always
be woken remotely. USB, disabled, removed and unsupported endpoints are not offered this action.

**Disconnect.** Click the eject button on a connected Bluetooth row in the flyout, or use the tray
menu's **Disconnect Bluetooth** submenu, which lists every connected Bluetooth audio device once.
Either asks the device's driver to drop the connection
([`KSPROPERTY_ONESHOT_DISCONNECT`](https://learn.microsoft.com/windows-hardware/drivers/audio/ksproperty-oneshot-disconnect)).
The device stays paired and can be reconnected from the list. Use it, for example, to free the
Bluetooth radio for a headset call while a speaker is still connected. The submenu is grey when no
supported Bluetooth device is connected.

### Settings

Open them from the flyout footer or from the tray menu.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/settings-outputs-dark.png">
    <img alt="Settings: the outputs tab" src="docs/settings-outputs-light.png" width="270">
  </picture>
  &nbsp;
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/settings-picker-dark.png">
    <img alt="Settings: the glyph, colour and tray code of a device" src="docs/settings-picker-light.png" width="270">
  </picture>
  &nbsp;
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/settings-general-dark.png">
    <img alt="Settings: the general tab" src="docs/settings-general-light.png" width="270">
  </picture>
</p>

- **Outputs** and **Inputs.** Tick the devices to offer. Selected devices come first, in the order
  they appear in the flyout; the arrows reorder them. The pencil gives a device a short alias. Click
  the icon of a device to choose another glyph or colour and its **tray code**, the two letters (or
  digits) shown on the tray icon while the device is the current one; the preview next to the field
  shows the chip as it will look. Leave the code empty (*Auto*) to use the default of the glyph.
  Every device you select gets its own colour, so two headsets with the same glyph can still be told
  apart. Below, *Other devices* lists everything else Windows knows, connected or not. *Also list
  devices that Windows reports as not present* adds the ones that were removed long ago.
- **General.** Choose the roles that are switched together, *Start with Windows*, and whether the
  app asks Windows to keep its icon next to the clock. The *About* section shows the version and
  opens the config file or folder.
- **Equalizer.** An equalizer for each output; see [below](#equalizer).

Changes are saved immediately.

### Equalizer

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/settings-equalizer-dark.png">
    <img alt="Settings: the equalizer of one output with presets and ten band sliders" src="docs/settings-equalizer-light.png" width="300">
  </picture>
</p>

Every output can have its own equalizer: for example more bass on Bluetooth headphones, a flat
laptop speaker and nothing on a streaming speaker that has its own sound settings. Open it from the
equalizer button of the current output in the flyout, from *Equalizer…* in the tray menu, or from
the Equalizer tab of Settings.

- Pick the output at the top, then a preset (*Flat*, *Bass boost*, *Treble boost*, *Vocal*,
  *Loudness*) or drag the ten bands (31 Hz to 16 kHz, ±12 dB in 0.5 dB steps). Moving a band or
  choosing a preset turns the equalizer of that device on; the switch turns it off without losing
  the bands. The change is heard within a fraction of a second.
- The equalizer follows the device, not the app: it applies to everything that plays through it,
  and it is active whenever the device is, even when audio-switcher is not running.
- A boost never makes anything louder than before: the app lowers the overall level (preamp) by the
  largest boost, so the music cannot clip. Turn the volume up if it sounds quieter.

**Setup.** Windows has no equalizer of its own, so audio-switcher uses
[Equalizer APO](https://sourceforge.net/projects/equalizerapo/), a free, open-source audio
effect that runs inside the Windows audio engine. Install it once (administrator rights needed):

1. Download and run the installer from the Equalizer APO page (*Download Equalizer APO* on the
   Equalizer tab opens it).
2. In its *Device Selector* (also on the Equalizer tab), tick the outputs you want to equalize, for
   example the laptop speakers and the Bluetooth headphones. Bluetooth headphones must be connected
   to appear there.
3. Restart Windows.

The Equalizer tab then shows *Applied by Equalizer APO* for each device you ticked, or what is
missing (*Tick it in the Device Selector, then restart Windows*, *Audio enhancements are off for
this device in Windows*). audio-switcher
writes its settings to `audio-switcher.txt` in the Equalizer APO `config` folder and adds one
`Include:` line, marked as its own, to `config.txt`. Everything else in `config.txt` stays yours,
and the Equalizer APO editor keeps working. Equalizer APO is a separate program: uninstall it from
*Windows Settings → Apps*; audio-switcher does not touch it otherwise.

## Configuration

Everything you set in the app lives in `%APPDATA%\audio-switcher\config.toml`. The first time the
app starts it creates the file with every device that is connected at that moment and opens
Settings, so you can untick the ones you do not want. After that it rewrites the file whenever you
change something in Settings, and keeps the previous version as `config.toml.bak`.

It is plain TOML, so you can edit it by hand too (comments you add are lost the next time the app
saves). Edits are picked up the next time you open the flyout or the tray menu. If the file is not
valid, the flyout says so at the bottom: a running app keeps the last good settings, and an app
that starts with a broken file starts with an empty list. The file is left alone until you change
something in Settings, which writes a new one (the broken one is kept as `config.toml.bak`). The
annotated [`config.example.toml`](config.example.toml) shows every key.

```toml
version = 1

[general]
roles = ["console", "multimedia", "communications"]  # empty = all three
show_not_present = false
promote_tray_icons = true

[[output]]
id = "{0.0.0.00000000}.{00000000-0000-0000-0000-000000000001}"
name = "Speakers (Example High Definition Audio)"
alias = "Laptop"      # optional
short = "NB"          # optional: two letters or digits on the tray icon
icon = "laptop"       # optional: chosen from the name when left out
color = "blue"        # optional: chosen from the name when left out

[output.eq]           # optional: the equalizer of this output
enabled = true
bands = [6, 5, 4, 2, 0, 0, 0, 0, 0, 0]  # dB at 31, 62, 125, 250, 500 Hz, 1, 2, 4, 8, 16 kHz

[[input]]
id = "{0.0.1.00000000}.{00000000-0000-0000-0000-000000000014}"
name = "Microphone Array (Example High Definition Audio)"
alias = "Laptop"
icon = "laptop"
color = "blue"
```

- **Icons:** `laptop`, `speaker`, `headphones`, `headset`, `earbuds`, `microphone`, `webcam`,
  `monitor`, `usb`, `bluetooth`, `car`, `home`, `projector`, `devices`.
- **Colours:** `blue`, `orange`, `teal`, `purple`, `pink`, `green`, `amber`, `slate`, or `#RRGGBB`.
- **Tray code (`short`):** two letters or digits, shown in capitals. If it is left out, the code of
  the icon is used (`NB` for `laptop`, `PH` for `headphones`, ...). Give devices that share a glyph
  their own code, for example `SC` and `1M` for two Bluetooth headsets.
- **Equalizer (`[output.eq]`):** `bands` are ten gains in dB from −12 to 12, for 31 Hz up to 16 kHz;
  missing values count as 0. `enabled = false` keeps the bands but switches the equalizer off. Only
  outputs have one.
- **Matching.** A device is found by its endpoint `id` first. If that id is gone, the app looks for
  the same `name`, and then for a device with the same adapter name (the text in parentheses). So a
  USB device that comes back under a new id, or one that renames its endpoint, is still found. A
  device that is connected always wins over one that is only remembered by Windows.
- Devices that cannot be found stay in the list as "Not found", greyed out.

`audio-switcher.exe --list` prints every endpoint with its id, which helps when you edit the file by
hand.

## Command line

```text
audio-switcher [OPTIONS]

  --config <FILE>   Use FILE instead of %APPDATA%\audio-switcher\config.toml
  --list            Print every audio endpoint (state, default roles, volume) and exit
  --quit            Ask the running instance to exit (exit code 1 if none is running)
  --log             Write diagnostics to %LOCALAPPDATA%\audio-switcher\log.txt
  --theme <MODE>    Use the 'light' or 'dark' palette instead of the Windows setting
  -V, --version     Print the version and exit
  -h, --help        Print this help and exit
```

In the `--list` output, the three marks in front of a device show which roles it is the default
for: `C` default device, `M` default for media, `V` default communications device (voice calls).

## How it works

- **Core Audio.** Devices come from `IMMDeviceEnumerator`; volume and mute use `IAudioEndpointVolume`.
  The app subscribes to `IMMNotificationClient` and to the volume callbacks, so the icons change when
  something changes and the app does nothing in between. There is no polling timer.
- **Setting the default.** Windows has no public API for it. Like other switchers, audio-switcher
  calls the undocumented `IPolicyConfig::SetDefaultEndpoint`, once per selected role. The interface
  has been stable for years, but Microsoft could change it.
- **Equalizer.** The app does not process audio itself. It writes one `Device:` section with a
  `Preamp` and a `GraphicEQ` line per equalized output to `audio-switcher.txt` in the Equalizer APO
  `config` folder; Equalizer APO, loaded by the Windows audio engine for the devices ticked in its
  Device Selector, notices the change and applies it. Whether a device is ready is read from its
  effect registration under `HKLM\...\MMDevices\Audio\Render`.
- **Drawing.** There is no UI toolkit. The tray icon, the flyout and the Settings window are drawn
  with Direct2D and DirectWrite using Windows' own fonts (Segoe UI Variable and Segoe Fluent Icons),
  so they match the system and scale with the DPI of every monitor. The two letters on the tray
  icon come from a small built-in pixel font up to 27 pixels, where no vector font stays sharp, and
  from Segoe UI Semibold on larger icons.
- **Footprint.** On the author's machine the idle app uses no measurable CPU and about 12 MB of
  private memory. It is built with the C runtime linked statically, so it only needs DLLs that ship
  with Windows.

## Limitations

- Tested on Windows 11. Windows 10 has not been tried, and the logic that keeps the tray icon
  visible is specific to Windows 11. x64 only.
- The tray icon is small: each half holds two characters (letters A–Z and digits) and a thin volume
  bar. The full name and the volume are in the tooltip and in the flyout.
- Apps decide for themselves when to use a new default device. Many follow it at once, others only
  when they open the device the next time; a recording that is already running usually stays on the
  microphone it started with.
- The volume is the endpoint volume that Windows' own volume slider changes. A device that does not
  have one (some digital outputs) has no slider.
- Only the current device of each flow has a slider. Switch first, then adjust (or use the keys and
  the wheel on any row).
- The equalizer needs Equalizer APO, ticked for the device in its Device Selector, audio
  enhancements on for the device, and a restart after the first setup. Apps that use exclusive
  mode or ASIO bypass it. Some devices with their own effects (some laptop speakers, some USB
  headsets) may need the *Troubleshooting options* of the Device Selector. A device that pipes audio
  elsewhere over the network may not be equalized at all.
- The config file does not keep comments that you write into it by hand.
- The exe is not code-signed.

## Building

You need the stable Rust toolchain (1.85 or newer) for `x86_64-pc-windows-msvc` and the Visual
Studio C++ Build Tools.

```powershell
git clone https://github.com/tkubica12/audio-switcher.git
cd audio-switcher
cargo build --release        # target\release\audio-switcher.exe
cargo test
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
```

`audio-switcher.exe --demo` starts the app with made-up devices, so you can try the interface
without touching your audio settings (it adds an extra icon to the taskbar while it runs).
`tools\make-screenshots.ps1` renders the images in `docs\` offscreen from the same demo data.

## Releasing

Versions come from `Cargo.toml` and are shown in the app. To release:

1. Raise `version` in `Cargo.toml` and add a section for it to `CHANGELOG.md`.
2. Commit and push to `main`; wait for the CI run to succeed.
3. Tag the commit with that version (`git tag vX.Y.Z && git push origin vX.Y.Z`).

The [release workflow](.github/workflows/release.yml) checks that the tag matches `Cargo.toml` and
that the commit is on `main`, runs the tests, builds the exe, and publishes it with its SHA-256
file as a GitHub release. The release notes come from the changelog. Running the workflow by hand
does the same checks and the build, but publishes nothing.

## License

[MIT](LICENSE) © Tomáš Kubica
