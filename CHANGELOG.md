# Changelog

All notable changes are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the version numbers follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Fixed
- If a paired Bluetooth output stays disconnected after the driver accepts a reconnect request,
  audio-switcher now tries to reach that device directly and retries audio when the link comes
  up. The original 25-second timeout still applies.

## [0.5.1] - 2026-12-08

### Added
- **Disconnect Bluetooth from the flyout.** Connected Bluetooth rows show an eject button on the
  right that drops the device's connection, same as the tray menu's *Disconnect Bluetooth*.

## [0.5.0] - 2026-12-08

### Added
- **Disconnect Bluetooth from the tray menu.** The *Disconnect Bluetooth* submenu lists each
  connected Bluetooth audio device once (a headset's output and microphone are one entry) and asks
  its driver to drop the connection with `KSPROPERTY_ONESHOT_DISCONNECT`. Handy for freeing the
  radio for a headset call while a speaker is still connected. The device stays paired.

## [0.4.0] - 2026-12-08

### Added
- **Reconnect Bluetooth audio with one click.** A disconnected paired speaker or headset with
  driver support offers *Connect Bluetooth* in the flyout and tray menu. The request runs off the
  UI thread; a countdown shows progress for up to 25 seconds. The app switches the selected roles
  only after Windows reports that exact audio endpoint as active.
- Failed requests show *Failed - retry* and a diagnostic notice. Clicking another available device
  cancels the pending automatic switch; late driver results do not take over your selection.
- `--list` marks endpoints whose audio drivers support Bluetooth reconnect. No new pairing,
  radio reset, administrator rights or background reconnect loop is used.

### Notes
- A sleeping device must still accept Bluetooth connections. A powered-off device, disabled radio
  or unsupported audio driver may require Windows Bluetooth settings or waking the device manually.
- Mouse wheel, mute and volume keys on a disconnected Bluetooth row do not change another device.

## [0.3.0] - 2026-12-02

### Added
- **An equalizer per output.** Every output can have its own 10-band graphic equalizer (31 Hz to
  16 kHz, ±12 dB) with the presets *Flat*, *Bass boost*, *Treble boost*, *Vocal* and *Loudness*,
  for example more bass on Bluetooth headphones and a flat laptop speaker. It is set on the new
  **Equalizer** tab of Settings, opened also from *Equalizer…* in the tray menu and from a button on
  the current output in the flyout. The settings are stored per device in `config.toml`
  (`[output.eq]`).
- The audio processing is done by the free [Equalizer APO](https://sourceforge.net/projects/equalizerapo/),
  which has to be installed separately. audio-switcher writes `audio-switcher.txt` to its `config`
  folder and adds one marked `Include:` line to `config.txt`; nothing is written until an equalizer
  is turned on. The Equalizer tab shows for each device whether Equalizer APO applies it, and opens
  the download page, the Device Selector and the Equalizer APO editor.
- A boost never raises the level: the app lowers the overall level by the largest boost, so the
  sound cannot clip.

## [0.2.0] - 2026-12-01

### Changed
- **One tray icon instead of two.** The top half shows the current input, the bottom half the
  current output. Each half is a chip in the colour of the device with a two-letter code (`NB`
  notebook, `PH` headphones, `ST` streaming speaker, ...) and a small volume bar; a red cross means
  muted and a grey chip means no device. The two letters come from a built-in pixel font so they
  stay sharp at 16 to 24 pixels. The tooltip lists both devices and their volume, and a middle click
  mutes the half under the pointer.
- **The flyout stays open after you pick a device**, so you can set its volume right away. It closes
  when it loses focus or on <kbd>Esc</kbd>. The option to close it after a switch is gone; an old
  `close_on_switch` line in the config file is ignored.
- The Windows 11 option that pins the tray icon next to the clock now says *icon*, not *icons*.

### Added
- A per-device **tray code**: two letters or digits, set in Settings (click the icon of a device) or
  with the `short` key in `config.toml`. Without one, the code of the glyph is used. Two Bluetooth
  headsets with the same glyph can now be told apart by their codes and colours.
- When the new version starts for the first time, the leftover second tray icon of 0.1.0 is removed
  from the Windows notification-area settings.

## [0.1.0] - 2026-11-30

First release.

### Added
- Two tray icons that show the current default **output** and **input** at a glance. Each icon
  has a per-device glyph and colour, plus a volume or mute badge, and follows the Windows light
  or dark taskbar. They update live when the default device, the volume or the device list
  changes anywhere in Windows (no polling).
- A one-click flyout (left click on either icon) that lists only the devices you chose. One click
  on a row makes it the default; the current device has a volume slider and a mute button.
  Mouse wheel and keyboard volume control, Esc to close.
- A right-click menu with radio items to switch the output and the input directly, plus Settings,
  Start with Windows, Windows sound settings, About and Exit.
- A Settings window to choose the devices to offer, their order, alias, icon and colour, which
  Windows roles to switch (default, media, communications) and a few options. Devices that are
  not connected right now can be chosen too; they stay in the list, greyed out.
- Persistent settings in `%APPDATA%\audio-switcher\config.toml`. Devices are matched by endpoint
  id first and by name second, so a USB device that re-enumerates is still found.
- Single instance: starting the app again opens the flyout of the running one.
- Windows 11: the two tray icons are pinned next to the clock instead of the overflow menu.
- Command line: `--version`, `--list`, `--quit`, `--config`, `--theme`, `--log`.
- `install.ps1` to install or update the app for the current user from a GitHub Release.
