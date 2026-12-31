<p align="center"><img src="app/icon.png" width="112" alt=""></p>

<h1 align="center">Squeegee</h1>

A liquid glass dock for Windows 11, in place of the taskbar. Written in Rust, drawn by itself: no browser engine inside, one file of about 2.5 MB.

![The settings window](app/settings.png)

## What it does

- **Dock and status pill** that bend and blur what is behind them, on every screen. Hover an app to see its windows live, drag an icon out to open the app where you drop it. Drop a file on an app to open it there, or hold it over the app to bring that to the front. They can also stay out of the way until the mouse touches a small glass handle, which grows into the dock, or the bottom edge, so windows get the whole screen. The time, battery, network or sound can stay in the corner meanwhile, and make way for the mouse.
- **Widgets** on the desktop: clock, processor, memory, graphics and network, the apps that use the most, calendar, music, disks. Pick a template or drag them where you like.
- **Glass pop-ups** for volume, brightness and airplane mode.
- **Start** with search, and panels for network, sound, battery, calendar and tray icons.
- **Files**, a file browser with tabs, search, Quick access, zoom, a view of its own for each folder, and undo and redo that also work after a restart. Folders opened from other programs come here too.
- **Settings** laid out like those of Windows 10, and a light **Task Manager**.
- **Glass right-click menus and Alt+Tab.** Hold Shift while dragging an icon out to snap the window.

Nearly all of this can be turned off by itself under Settings > Squeegee.

## Install

1. Download `Squeegee-Setup.exe` from the [latest release](../../releases/latest).
2. Start it and choose **Install**. It needs no administrator.

`squeegee.exe` beside it is the same program for use without installing.

The file is not signed, so SmartScreen may say that it does not know the program: *More info*, then *Run anyway*. If you would rather not trust a stranger's file, build it yourself, see below.

To update, open *Settings > Squeegee*: the button at the top shows the version, or offers a newer one with its list of changes. (0.9.0 has no such button; for that one, download the new file and do the same.) To remove it, use *Settings > Apps > Installed apps* in Windows.

Needs Windows 11 on an x64 processor and a graphics driver with Direct3D 11.

## What it changes on your computer

- The program and its settings are in `%LOCALAPPDATA%\Programs\Squeegee`. There is no service and no driver, nothing is loaded into Explorer, and nothing about you is sent anywhere. Opening *Settings > Squeegee* asks GitHub for the list of versions, and an update is only taken when its SHA-256 is the one GitHub gives for it.
- The Windows taskbar is hidden while Squeegee runs. A second small process waits beside it and brings the taskbar and the volume pop-up of Windows back however Squeegee ends, also after a crash. `squeegee --restore` does it by hand.
- While it runs, it handles the Windows key, Win+E, Win+I, Alt+Tab and Ctrl+Shift+Esc itself, and is set as the program that opens folders. That entry is made so that Windows forgets it at the next restart.
- Squeegee's Settings change the same settings of Windows as its own Settings app. Windows asks for permission where they count for everybody.

## Known limits

- The windows are drawn by hand and screen readers find nothing in them.
- English only.
- Some parts use calls that Microsoft does not document (power mode, choosing the sound output, reading tray icons), so a Windows update can break them.

## Build

With [Rust](https://rustup.rs) and the Visual C++ build tools:

```
cargo build --release
cargo test
```

Tests marked as ignored open windows or change settings for a moment. `app/make.ps1` makes the icon and the file details again.

Your own sounds for the dock and for pop-ups: choose any MP3, WAV and the like under *Settings > Squeegee*.

## License

[MIT](LICENSE). Not connected to Microsoft. Windows is a trademark of Microsoft.
