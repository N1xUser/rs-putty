<div align="center">

<img src="previews/icon.png" alt="RS-Putty icon" width="128">

# RS-Putty

**A native Windows client for SSH, Telnet, Rlogin, SUPDUP, raw TCP and serial, written in Rust.**<br>The configuration PuTTY users already know, with a modern terminal window.

[![Latest release](https://img.shields.io/github/v/release/N1xUser/rs-putty?label=release&color=E86A33)](https://github.com/N1xUser/rs-putty/releases/latest) [![Windows 10 and 11, x64](https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-111827)](#download) [![Written in Rust](https://img.shields.io/badge/written%20in-Rust-111827)](#build-and-test)

[**Download**](#download) &nbsp;·&nbsp; [Open a session](#open-a-session) &nbsp;·&nbsp; [Comparison with PuTTY](#screenshot-comparison) &nbsp;·&nbsp; [Source files](#source-files)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="previews/session-dark.png">
  <img src="previews/session.png" alt="RS-Putty session panel" width="450">
</picture>

<img src="previews/terminal.png" alt="RS-Putty terminal with emoji, many languages, box drawing and a transparent background" width="780">

</div>

> [!WARNING]
> Download RS-Putty only from https://github.com/N1xUser/rs-putty. Copies from any other site may be infected or part of a scam.

## At a glance

- **Familiar layout.** The configuration window has the 32 panels of PuTTY, plus one for the effects of the terminal window.
- **Its own terminal window.** Colour emoji, complex scripts, right-to-left text, ligatures, transparency, acrylic and mica, drawn by the graphics card. Windows Terminal can still be used instead.
- **PuTTY's tools and files.** PPK and OpenSSH keys, an agent that works with PuTTY's programs, and the command-line options of `plink`, `pscp`, `psftp` and `puttygen`.
- **Forwarding and proxies.** Local, remote and dynamic tunnels, X11, agent forwarding, shared connections, and SOCKS, HTTP, Telnet, SSH or local command proxies.
- **Light and dark mode.** The configuration window follows the Windows setting.
- **Native controls.** Built with Tauri 2, Win32, Direct2D and russh, without WebView, Electron, JavaScript or HTML.

> [!NOTE]
> RS-Putty is an independent program and is not affiliated with the PuTTY project. Its configuration layout is based on PuTTY 0.81, by Simon Tatham and contributors, whose licence is included in [LICENCE-PuTTY.txt](LICENCE-PuTTY.txt). The icon is original.

## Contents

- [Download](#download)
- [Open a session](#open-a-session)
- [Using the terminal](#using-the-terminal)
- [Differences from PuTTY](#differences-from-putty)
- [Screenshot comparison](#screenshot-comparison)
- [Measurements](#measurements)
- [Features](#features)
- [Configuration panels](#configuration-panels)
- [Dark mode](#dark-mode)
- [Limitations](#limitations)
- [Source files](#source-files)
- [Build and test](#build-and-test)

## Download

You do not need to compile anything. The only official source is https://github.com/N1xUser/rs-putty, and the configuration window shows the same address next to the **About** button.

1. Download the ZIP file from the [latest release](https://github.com/N1xUser/rs-putty/releases/latest).
2. Extract everything into its own folder.
3. Open `rs-putty.exe`. Keep the programs in the same folder.

It requires 64-bit Windows 10 or 11. Acrylic and mica need Windows 11. The executables are not digitally signed, so Windows may show a SmartScreen warning the first time. The release includes a SHA-256 file to check the download.

## Open a session

1. In **Session**, enter the host name or IP address. You can use `user@server`. The default SSH port is 22.
2. To set the user separately, go to **Connection → Data → Auto-login username**. If it is empty, the terminal asks for it.
3. To use a key, go to **Connection → SSH → Auth → Credentials** and press **Browse**. PPK and OpenSSH files both work. Keys loaded in `rs-pageant`, in PuTTY's Pageant or in the Windows OpenSSH agent are tried first.
4. To save the configuration, return to **Session**, enter a name in **Saved Sessions** and press **Save**. Double-click a name to open it.
5. Press **Open**. On the first SSH connection, compare the SHA-256 fingerprint with the one your administrator gave you.

If the key of a known server has changed, a warning appears with **Cancel** as the default. Verify the new fingerprint through another channel before you accept it.

Telnet, Rlogin, SUPDUP and raw TCP send data without encryption.

### Saved data

Saved sessions are stored in `%LOCALAPPDATA%\rs-putty\sessions.json` and accepted host keys in `%LOCALAPPDATA%\rs-putty\known_hosts`. Passwords and passphrases are never saved, not even the one of the proxy. Sessions saved by earlier versions keep working. Sessions saved in PuTTY are not imported.

## Using the terminal

| Action | How |
| --- | --- |
| Copy | Select with the mouse. The text is copied at once, as in PuTTY. Ctrl+Shift+C also copies |
| Paste | Right button, Shift+Insert or Ctrl+Shift+V. Control characters in the pasted text are removed |
| Select a word or a line | Double or triple click. Hold Alt for a rectangle |
| Open a link | Ctrl+click on an address or on a link sent by the program |
| Text size | Ctrl+wheel, Ctrl+plus, Ctrl+minus. Ctrl+0 restores it |
| Opacity | Ctrl+Shift+wheel |
| Scroll back | Wheel, scrollbar, Shift+Page Up, Shift+Page Down |
| Menu | Ctrl+right button, or the icon of the window: new, duplicated or saved session, change settings, event log, copy all, restart, clear, full screen |

### Appearance

**Window → Effects** holds what PuTTY does not have:

![Effects panel](previews/effects.png)

- **Opacity** from 10 to 100, with nothing, acrylic or mica behind the window.
- **Ligatures**, for fonts that have them, such as Cascadia Code.
- **Lines and blocks drawn by the program**, so that boxes, blocks, braille and powerline signs join without gaps in any font.
- **Emoji and compound letters** share their columns: families, skin tones, flags and keycaps are one symbol. Turn this off if a remote program counts columns the old way.
- **Long lines** are rearranged when the width changes.
- **Sets of colours**: Campbell, PuTTY, One Half, Solarized, Tango and Vintage. Each colour can also be changed in **Colours**.

The default look is Courier New 10, the Campbell colours and an opacity of 87. For the look of PuTTY, set the opacity to 100 and use the PuTTY colours. Text in scripts that the chosen font lacks uses the fonts of Windows. Windows has no pictures for the flags of countries, so they appear as two letters.

### Windows Terminal

To open sessions in Windows Terminal, as version 0.4.0 did, select it in **Window → Behaviour**. The font, colours and shortcuts are then those of Windows Terminal, and the options of the Window panels do not apply.

## Differences from PuTTY

| Area | PuTTY | RS-Putty 0.5.0 |
| --- | --- | --- |
| Drawing | GDI | Direct2D and DirectWrite, with transparency, colour emoji and ligatures |
| Text styles | Bold, underline, strikethrough | Also italic, overline, and double, curly, dotted and dashed underlines in their own colour |
| Links | Plain text | Ctrl+click opens them |
| Width of the window | Long lines are cut | Long lines are rearranged. This can be turned off |
| Agent | Pageant | `rs-pageant`, Pageant or the OpenSSH agent of Windows |
| Saved sessions | Windows registry | One JSON file |
| Proxy password | Saved as plain text | Never saved |
| Terminal type | `xterm` | `xterm-256color` |

What PuTTY has and RS-Putty does not is listed under [Limitations](#limitations).

Rust also checks memory safety at compile time for most of the program. The exceptions are the `unsafe` blocks that call the Windows API.

## Screenshot comparison

PuTTY 0.81 is on the left and RS-Putty 0.5.0 on the right. Both were captured on the same computer at 96 DPI, without the title bar. The names of saved PuTTY sessions were cleared from the list before the capture.

### Session

| PuTTY 0.81 | RS-Putty |
| --- | --- |
| ![PuTTY session panel](previews/session-original.png) | ![RS-Putty session panel](previews/session.png) |

The layout is the same, so there is nothing new to learn. The name, icon and window titles are RS-Putty's own, and the About window states where the layout comes from.

![About RS-Putty](previews/about.png)

### Terminal

PuTTY 0.81:

![PuTTY terminal](previews/terminal-original.png)

RS-Putty, with Cascadia Mono 12 and an opacity of 80, over a test background:

![RS-Putty terminal](previews/terminal.png)

The two captures show different text.

### First connection to a server

| PuTTY 0.81 | RS-Putty |
| --- | --- |
| ![PuTTY host key prompt](previews/hostkey-original.png) | ![RS-Putty host key prompt](previews/hostkey.png) |

Both show the SHA-256 fingerprint. **Cancel** is the default answer.

### SSH authentication

| PuTTY 0.81 | RS-Putty |
| --- | --- |
| ![PuTTY authentication panel](previews/auth-original.png) | ![RS-Putty authentication panel](previews/auth.png) |

Options that are not implemented are greyed out.

### Credentials

| PuTTY 0.81 | RS-Putty |
| --- | --- |
| ![PuTTY credentials panel](previews/credentials-original.png) | ![RS-Putty credentials panel](previews/credentials.png) |

### Logging

| PuTTY 0.81 | RS-Putty |
| --- | --- |
| ![PuTTY logging panel](previews/logging-original.png) | ![RS-Putty logging panel](previews/logging.png) |

### Serial

| PuTTY 0.81 | RS-Putty |
| --- | --- |
| ![PuTTY serial panel](previews/serial-original.png) | ![RS-Putty serial panel](previews/serial.png) |

The default flow control differs: XON/XOFF in PuTTY and None in RS-Putty.

### Tunnels

| PuTTY 0.81 | RS-Putty |
| --- | --- |
| ![PuTTY tunnels panel](previews/tunnels-original.png) | ![RS-Putty tunnels panel](previews/tunnels.png) |

Local, remote and dynamic forwarding work, and can be changed while the session is open.

## Measurements

Taken on one computer on 29 December 2026. They describe that computer and are not a general benchmark.

| Measurement | PuTTY 0.81 | RS-Putty 0.5.0 |
| --- | ---: | ---: |
| Time until the configuration window is visible, median of five launches | 79 ms | 78 ms |
| Resident memory, configuration window | 16.5 MiB | 22.3 MiB |
| Resident memory, open SSH session | 20.0 MiB, measured on 28 December | 65.0 MiB |
| Main executable size | 1.24 MiB | 7.35 MiB |

PuTTY is the smaller program and needs less memory. The delay between a key and its letter has not been measured in this version.

## Features

| Program | Purpose | Example |
| --- | --- | --- |
| `rs-putty.exe` | Configuration, saved sessions and the terminal window. It accepts PuTTY's options, such as `-load`, `-ssh`, `-L` and `-pw` | `rs-putty.exe -load server` |
| `rs-plink.exe` | A session or a remote command in a console or a script | `rs-plink.exe -batch -i key.ppk user@host hostname` |
| `rs-pscp.exe` | Copies files and folders over SFTP or SCP. Like `pscp`, it replaces existing files | `rs-pscp.exe -r folder user@host:/tmp` |
| `rs-psftp.exe` | Interactive SFTP, or a file of commands with `-b` | `rs-psftp.exe user@host` |
| `rs-puttygen.exe` | Creates, converts and inspects keys. Without arguments it opens its window | `rs-puttygen.exe -t ed25519 -o key.ppk` |
| `rs-pageant.exe` | Keeps keys in memory, with an icon in the notification area. Works with PuTTY's programs and with OpenSSH for Windows | `rs-pageant.exe key.ppk` |

Every console program lists its options with `--help`. A password given with `-pw` can be seen in the list of processes, so `-pwfile` is safer.

`rs-plink.exe` returns the exit code of the remote command. In batch mode the server must already be known.

## Configuration panels

The window has the 32 panels of PuTTY and **Effects**. All their options work except these, which are greyed out:

| Panel | Options that do not work |
| --- | --- |
| Logging | Omit known password fields, omit session data |
| Translation | Fonts with XWindows encoding, OEM fonts |
| Colours | Logical palettes |
| SSH | Protocol version 1 |
| Kex | GSSAPI key exchange |
| Cipher | Single DES |
| Auth | TIS and CryptoCard, which belong to SSH-1 |
| GSSAPI | Key exchange, order of the libraries, a library of your own |
| X11 | Choice of protocol. MIT-Magic-Cookie-1 is always used |
| Bugs, More bugs | Most of the workarounds for old servers |

The menu of an open session has **Change Settings**, which applies most options without reconnecting.

## Dark mode

The configuration window uses the light or dark mode chosen in **Windows Settings → Personalisation → Colours**, and changes with it while it is open. To force one mode, start the program with an option:

```powershell
.\rs-putty.exe --dark
.\rs-putty.exe --light
```

Dark mode needs Windows 10 version 1903 or later. When a Windows high-contrast theme is active, its colours are used instead. Message boxes and the windows of `rs-puttygen` and `rs-pageant` stay light. The title bar of the terminal follows its own colours.

## Limitations

- SSH-1, the bare ssh-connection protocol, GSSAPI key exchange, Blowfish, Arcfour, single DES, RSA key exchange, Ed448, XDM-AUTHORIZATION-1 and HTTP Digest proxy login are not supported.
- The SSH log lists events, not the contents of the packets.
- `rs-puttygen` does not read or write ssh.com keys or the old PEM format, and only creates DSA keys of 1024 bits.
- The terminal has no tabs and no text search. Bitmap fonts cannot be used.
- Sessions saved in PuTTY are not imported.
- The executables are not digitally signed.
- Not tested against a real service: serial devices, GSSAPI, X11 forwarding, authentication plugins, and Telnet, HTTP and SOCKS servers of other makers.

## Source files

| File | Contents |
| --- | --- |
| `src/lib.rs` | Profiles, options with their initial values, and saved data |
| `src/ssh.rs` | SSH: algorithms, host keys and certificates, login, tunnels, X11 and agent forwarding |
| `src/transport.rs` | The other protocols, and the movement of data between a session and its terminal |
| `src/net.rs` | Network connections, direct or through a proxy |
| `src/share.rs` | Several windows over one SSH connection |
| `src/gssapi.rs`, `src/plugin.rs` | Kerberos login, and helper programs that answer login questions |
| `src/terminal.rs` | The terminal emulator: screen, scrollback, escape sequences, selection and sets of colours |
| `src/bidi.rs`, `src/charset.rs` | Right-to-left text, and character sets of the server |
| `src/render.rs` | Drawing with Direct2D and DirectWrite, and the shapes of lines and blocks |
| `src/window.rs` | The terminal window: keyboard, mouse, clipboard, menu, scrollbar and effects |
| `src/keys.rs`, `src/ldisc.rs` | Compose key and Cyrillic layout, local echo and line editing |
| `src/logging.rs` | Session logs |
| `src/console.rs` | Sessions inside a console and in Windows Terminal |
| `src/cmdline.rs`, `src/cli.rs`, `src/usage/` | Command-line options, the console tools and their help |
| `src/files.rs` | SFTP and SCP |
| `src/keygen.rs` | Key files and the key generator |
| `src/agent.rs`, `src/pipe.rs` | The key agent, and pipes that only the current user can open |
| `src/dialog.rs`, `src/theme.rs` | Message boxes and small windows, light and dark colours |
| `src/panels.json`, `src/bin/rs-putty.rs` | The panels and the configuration window |

## Build and test

You need stable Rust for Windows MSVC and the Visual Studio build tools. Run these commands in the project folder.

```powershell
cargo build --release --locked --bins
cargo test --release --locked --lib
cargo fmt --check
```

The executables are written to `target\release`. Version 0.5.0 passes its 61 unit tests, which include logins with a password and with a second step against a server in memory.

These were also checked against a local OpenSSH server: keys, certificates, both agents, agent forwarding, tunnels, environment variables, terminal modes, exit codes, file copies, changes to an open session, duplicated and restarted sessions, and a dropped connection. Keys made by `rs-puttygen` were accepted by PuTTY's `plink` and by OpenSSH.
