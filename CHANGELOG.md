# Changelog

All notable changes are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the version numbers follow
[Semantic Versioning](https://semver.org/).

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
