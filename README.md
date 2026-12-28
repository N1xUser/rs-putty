<div align="center">

<img src="previews/icon.png" alt="rs-putty icon" width="128">

# rs-putty

**A native Windows client for SSH, Telnet, raw TCP and serial, written in Rust.**<br>The compact window PuTTY users already know, with sessions in Windows Terminal.

[![Latest release](https://img.shields.io/github/v/release/N1xUser/rs-putty?label=release&color=E86A33)](https://github.com/N1xUser/rs-putty/releases/latest) [![Windows 10 and 11, x64](https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-111827)](#download) [![Written in Rust](https://img.shields.io/badge/written%20in-Rust-111827)](#build-and-test)

[**Download**](#download) &nbsp;·&nbsp; [Open a session](#open-a-session) &nbsp;·&nbsp; [Comparison with PuTTY](#screenshot-comparison) &nbsp;·&nbsp; [Function reference](#function-reference)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="previews/session-dark.png">
  <img src="previews/session.png" alt="rs-putty session panel" width="450">
</picture>

</div>

**The only benefit over PuTTY is lower latency when using the terminal.**

> [!WARNING]
> Download rs-putty only from https://github.com/N1xUser/rs-putty. Copies from any other site may be infected or part of a scam.

## At a glance

- **Familiar layout.** The configuration window follows PuTTY 0.81, so there is nothing new to learn.
- **Light and dark mode.** The configuration window follows the Windows setting.
- **Windows Terminal sessions.** Your fonts, colour schemes, shortcuts and scrollback apply to remote sessions.
- **OpenSSH keys, used as they are.** The same key file works with `ssh`, Git and rs-putty, with no conversion.
- **Careful defaults.** A changed host key blocks the connection, and passwords are never saved.
- **Complete toolset.** Five companion programs cover remote commands, file transfer, key generation and the Windows SSH agent.
- **Native controls.** Built with Tauri 2, Win32 and russh, without WebView, Electron, JavaScript or HTML.

> [!NOTE]
> rs-putty is an independent program and is not affiliated with the PuTTY project. Its configuration layout is based on PuTTY 0.81, by Simon Tatham and contributors, whose licence is included in [LICENCE-PuTTY.txt](LICENCE-PuTTY.txt). The icon is original.

## Contents

- [Download](#download)
- [Open a session](#open-a-session)
- [Using the terminal](#using-the-terminal)
- [Benefit](#benefit)
- [Differences from PuTTY](#differences-from-putty)
- [Screenshot comparison](#screenshot-comparison)
- [Measurements](#measurements)
- [Features](#features)
- [Configuration panels](#configuration-panels)
- [Dark mode](#dark-mode)
- [Limitations](#limitations)
- [Function reference](#function-reference)
- [Build and test](#build-and-test)

## Download

You do not need to compile anything. The only official source is https://github.com/N1xUser/rs-putty, and the configuration window shows the same address next to the **About** button.

1. Download the ZIP file from the [latest release](https://github.com/N1xUser/rs-putty/releases/latest).
2. Extract everything into its own folder.
3. Open `rs-putty.exe`. Keep it in the same folder as `rs-plink.exe`.

It requires 64-bit Windows 10 or 11. Windows Terminal is installed separately. The executables are not digitally signed, so Windows may show a SmartScreen warning the first time. The release includes a SHA-256 file to check the download.

## Open a session

1. In **Session**, enter the host name or IP address. You can use `user@server`. The default SSH port is 22.
2. To set the user separately, go to **Connection → Data → Auto-login username**. If it is empty, the console asks for the user when the session opens.
3. To use an OpenSSH key, go to **Connection → SSH → Auth → Credentials** and press **Browse**. To use the Windows agent, select the OpenSSH check box in **Auth**. If you choose neither, the console asks for the password.
4. To save the configuration, return to **Session**, enter a name in **Saved Sessions** and press **Save**. Use **Load** to recover a profile, or double-click it to open it.
5. Press **Open**. On the first SSH connection, compare the SHA-256 fingerprint with the one your administrator gave you. The console asks for the password or passphrase without showing the characters.

A server key that differs from the saved one blocks the connection. Verify the new fingerprint through another channel before updating its entry in `known_hosts`.

**Serial** sets the COM port, speed, data and stop bits, parity and flow control. **Other** offers basic Telnet and raw TCP. Both send data without encryption.

The configuration window closes once Windows Terminal receives the session. Each window opens one session, so open another instance to start a second connection.

### Saved data

Saved sessions are stored in `%LOCALAPPDATA%\rs-putty\sessions.json` and accepted host keys in `%LOCALAPPDATA%\rs-putty\known_hosts`. A profile can include the path of a key and the remote command. Passwords and passphrases are never saved. On its first run, rs-putty copies both files from `%LOCALAPPDATA%\PuttyRust`, the folder used by earlier versions, and leaves the originals in place.

## Using the terminal

The session opens in a Windows Terminal window of 120 columns and 30 rows, with the **Command Prompt** profile. The font, opacity, colours, history and shortcuts of that profile apply. The Rust client exchanges data directly with the server. Remote commands do not run through the local CMD.

With the settings used on the development computer, drag to select, press **Ctrl+C** to copy and **Ctrl+V** to paste. Without a selection, Ctrl+C can interrupt the remote program. **Ctrl+Shift+A** selects everything. Windows Terminal controls paste warnings and mouse behaviour.

The client handles UTF-8 and UTF-16 even when a character arrives split between reads. How text looks depends on the installed fonts and text engine, and the remote system must also use UTF-8. If Windows Terminal or `rs-plink.exe` is unavailable, the program uses the standard Windows console, whose graphics support may vary.

**Close window on exit** can always close the console, keep it open, or close it only when the session ends without errors.

## Benefit

The only benefit of rs-putty over PuTTY is lower latency when using the terminal.

## Differences from PuTTY

These are differences in behaviour, not reasons to switch.

| Area | PuTTY 0.81 | rs-putty 0.4.0 | Effect |
| --- | --- | --- | --- |
| Terminal | Its own terminal window | Windows Terminal | Your existing fonts, colour schemes, shortcuts and scrollback apply to remote sessions |
| Private keys | PPK files; OpenSSH keys must be converted | OpenSSH files, used as they are | The same key file works with `ssh`, Git and rs-putty |
| SSH agent | Pageant | The OpenSSH agent built into Windows | One agent for `ssh`, Git and rs-putty |
| Changed host key | Shows a warning that you can accept | Blocks the connection | A changed key cannot be accepted by a hurried click |
| Unencrypted protocols | Connects directly | Asks before opening Telnet or raw TCP | You always know when traffic is not encrypted |
| Passwords in scripts | Accepts `-pw` on the command line | Has no password option | Passwords do not end up in shell history or process lists |
| New keys | A passphrase is optional | A passphrase is required | A private key is never written to disk unencrypted |
| File copy | `pscp` overwrites an existing destination | `rs-pscp` refuses to overwrite | An existing file is not lost by mistake |
| Saved sessions | Windows registry | One JSON file | Easy to read, back up and move to another computer |
| Terminal type | `xterm` | `xterm-256color` | Remote programs detect 256-colour support by default |

Rust also checks memory safety at compile time for most of the program. The exceptions are the `unsafe` blocks that call the Windows API.

## Screenshot comparison

PuTTY 0.81 is on the left and rs-putty on the right. The panels show version 0.4.0. The terminal and host key captures come from version 0.3.0, which behaves the same there. Both were captured on the same computer at 96 DPI, without the title bar. The names of saved PuTTY sessions were cleared from the list before the capture.

### Session

| PuTTY 0.81 | rs-putty |
| --- | --- |
| ![PuTTY session panel](previews/session-original.png) | ![rs-putty session panel](previews/session.png) |

The layout is the same, so there is nothing new to learn. The name, icon and window titles are rs-putty's own, and the About window states where the layout comes from.

![About rs-putty](previews/about.png)

### Terminal

Both programs are connected to the same local test server and receive the same bytes.

PuTTY 0.81, 80 columns by 24 rows:

![PuTTY terminal](previews/terminal-original.png)

rs-putty in Windows Terminal, 120 columns by 30 rows:

![rs-putty terminal](previews/terminal.png)

Both show the 16 ANSI colours, the 256-colour palette and 24-bit colour. rs-putty also shows italic text, which PuTTY displays as regular text. PuTTY is better with Arabic: it joins the letters and orders them from right to left, while Windows Terminal does not.

### First connection to a server

| PuTTY 0.81 | rs-putty |
| --- | --- |
| ![PuTTY host key prompt](previews/hostkey-original.png) | ![rs-putty host key prompt](previews/hostkey.png) |

Both show the same SHA-256 fingerprint. rs-putty asks one question, and **No** is the default answer. The Yes and No buttons follow the language of Windows.

### SSH authentication

| PuTTY 0.81 | rs-putty |
| --- | --- |
| ![PuTTY authentication panel](previews/auth-original.png) | ![rs-putty authentication panel](previews/auth.png) |

rs-putty offers the Windows OpenSSH agent in place of Pageant. Options that are not implemented are greyed out.

### Credentials

| PuTTY 0.81 | rs-putty |
| --- | --- |
| ![PuTTY credentials panel](previews/credentials-original.png) | ![rs-putty credentials panel](previews/credentials.png) |

### Logging

| PuTTY 0.81 | rs-putty |
| --- | --- |
| ![PuTTY logging panel](previews/logging-original.png) | ![rs-putty logging panel](previews/logging.png) |

### Serial

| PuTTY 0.81 | rs-putty |
| --- | --- |
| ![PuTTY serial panel](previews/serial-original.png) | ![rs-putty serial panel](previews/serial.png) |

The default flow control differs: XON/XOFF in PuTTY and None in rs-putty.

### Tunnels

| PuTTY 0.81 | rs-putty |
| --- | --- |
| ![PuTTY tunnels panel](previews/tunnels-original.png) | ![rs-putty tunnels panel](previews/tunnels.png) |

Port forwarding is not implemented in rs-putty, so the whole panel is greyed out. Use PuTTY or `ssh` when you need a tunnel.

## Measurements

Taken on one computer on 28 December 2026 with version 0.3.0. They describe that computer and are not a general benchmark.

| Measurement | PuTTY 0.81 | rs-putty 0.3.0 |
| --- | ---: | ---: |
| Time until the configuration window is visible, median of five launches | 101 ms | 68 ms |
| Resident memory, configuration window | 16.6 MiB | 19.9 MiB |
| Resident memory, open SSH session | 20.0 MiB | 16.4 MiB in `rs-plink.exe`, plus Windows Terminal |
| Main executable size | 1.24 MiB | 5.21 MiB |

The first launch of each program was left out of the median. It took 113 ms in PuTTY and 174 ms in rs-putty. PuTTY remains the smaller program and, because Windows Terminal needs its own memory, it also uses less in total for a session. An earlier version was measured with 80.1 MiB in the Windows Terminal process, which may have included other windows. The Rust client showed 0.0% CPU in a three-second idle sample.

## Features

| Program | Purpose | Example |
| --- | --- | --- |
| `rs-putty.exe` | Configuration window, saved sessions and session launch | Open it from Explorer |
| `rs-plink.exe` | Remote command, or a shell without a PTY, from a script. It also hosts the sessions opened by `rs-putty.exe` | `rs-plink.exe -P 22 -i key user@host hostname` |
| `rs-pscp.exe` | Copies one file over SFTP, in either direction. Give the full name of the destination. Existing destinations are rejected | `rs-pscp.exe report.txt user@host:/tmp/report.txt` |
| `rs-psftp.exe` | Interactive SFTP with `pwd`, `cd`, `ls`, `mkdir`, `get remote local`, `put local remote` and `quit`. Arguments are separated by spaces | `rs-psftp.exe user@host` |
| `rs-puttygen.exe` | Creates an Ed25519 key pair in OpenSSH format, with a required passphrase. `--gui` uses dialogs | `rs-puttygen.exe -t ed25519 -o key` |
| `rs-pageant.exe` | Lists fingerprints and adds keys in the Windows OpenSSH Authentication Agent service, which must be running. `--gui` uses dialogs | `rs-pageant.exe key` |

PowerShell examples, run from the folder that contains the executables:

```powershell
.\rs-puttygen.exe --gui
.\rs-pageant.exe --gui
.\rs-plink.exe -P 22 -i "$HOME\.ssh\id_ed25519" user@server hostname
.\rs-pscp.exe .\report.txt user@server:/tmp/report.txt
.\rs-psftp.exe user@server
```

The three connection tools share these options:

| Option | Meaning |
| --- | --- |
| `-P port` | Server port. The default is 22 |
| `-l user` | User name, when it is not part of `user@host` |
| `-i file` | OpenSSH private key |
| `-agent` | Use the Windows OpenSSH agent. It cannot be combined with `-i` |
| `-batch` | Never ask questions. The server must already be known, and login needs the agent or a key without a passphrase |

To use batch mode, first register the server through an interactive connection. `rs-plink.exe` returns the exit code of the remote command.

## Configuration panels

The window has 32 panels. This table lists every option that works. All other options are visible but greyed out.

| Panel | Working options |
| --- | --- |
| Session | Host or serial line, port or speed, connection type, saved sessions (Load, Save, Delete), Close window on exit |
| Logging | None or all session output, file name, Browse, what to do if the file exists, frequent flush, header |
| Terminal | Auto wrap, implicit CR in every LF, implicit LF in every CR, local echo |
| Keyboard | Backspace key: Control-H or Control-? (127) |
| Bell | Disabled or system sound |
| Appearance | Cursor shape and blinking |
| Behaviour | Window title |
| Connection | Seconds between keepalives (SSH), TCP_NODELAY |
| Data | Auto-login username, prompt or system username, terminal type |
| SSH | Remote command |
| Auth | Authentication with the OpenSSH agent |
| Credentials | Private key file and Browse |
| TTY | Do not allocate a pseudo-terminal |
| Serial | Line, speed, data bits, stop bits, parity (None, Odd, Even), flow control |
| Telnet | Return key sends Telnet New Line |

These 17 panels have no working options yet: Features, Window, Translation, Selection, Copy, Colours, Proxy, Kex, Host keys, Cipher, GSSAPI, X11, Tunnels, Bugs, More bugs, Rlogin and SUPDUP. Fonts, colours, scrollback and the clipboard are configured in Windows Terminal.

## Dark mode

The configuration window uses the light or dark mode chosen in **Windows Settings → Personalisation → Colours**, and changes with it while it is open. To force one mode, start the program with an option:

```powershell
.\rs-putty.exe --dark
.\rs-putty.exe --light
```

Dark mode needs Windows 10 version 1903 or later. When a Windows high-contrast theme is active, its colours are used instead. Message boxes, such as **About** and the security questions, and the dialogs of `rs-puttygen` and `rs-pageant` stay light. The colours of the terminal are set in Windows Terminal.

## Limitations

- PPK keys, the Pageant protocol, SSH tunnels, X11 forwarding, proxies, Rlogin, SUPDUP, multi-step interactive login, classic SCP, recursive copies and several advanced options are not supported.
- Sessions saved in PuTTY are not imported.
- The executables are not digitally signed.
- A serial device, a real Telnet server and the Windows agent service have not been tested.

## Function reference

This section covers every function in the source. Names in parentheses after a heading are the source files.

### Profiles, host keys and login (`src/lib.rs`)

| Function | What it does |
| --- | --- |
| `Options::default` | Supplies the initial value of every session option, such as `xterm-256color`, TCP_NODELAY enabled and 8 data bits |
| `Profile::default` | Creates an SSH profile on port 22 with the current Windows user name |
| `Profile::validate` | Rejects an empty or malformed host, an invalid port or COM name, and an SSH profile without a user |
| `config_dir` | Returns `%LOCALAPPDATA%\rs-putty`, creating it when needed |
| `migrate` | Copies saved sessions and host keys from the earlier data folder, only when the new folder does not exist |
| `HostCheck::check_server_key` | Accepts a known key, asks about a new server and blocks a changed key. Host certificates are rejected |
| `connect` | Opens an SSH session with a password or passphrase that is already available |
| `connect_with` | Opens the TCP connection, checks the host key and logs in with the agent, a private key or a password. It asks for the secret only when it is needed. The TCP connection has a 15-second limit |

### Session transport (`src/transport.rs`)

| Function | What it does |
| --- | --- |
| `run` | Runs an SSH, serial, Telnet or raw TCP session. It moves data between the keyboard and the remote end and forwards window size changes over SSH |
| `escape_iac` | Doubles byte 255 in outgoing Telnet data so that it is not read as a command |
| `Telnet::decode` | Separates text from Telnet commands, even when a command arrives in pieces, and prepares the negotiation replies |

### Terminal session (`src/console.rs`)

| Function | What it does |
| --- | --- |
| `wide` | Converts text to the null-terminated UTF-16 that Windows expects |
| `ask` | Shows a Yes/No security prompt with **No** as the default |
| `ok` | Turns a failed Windows call into a Rust error |
| `input`, `output` | Return the console input and output handles |
| `dimensions` | Reads the visible console size, or returns 120 by 30 if it is unavailable |
| `write_text` | Writes text to the console in blocks without splitting a character |
| `prompt` | Reads one line, optionally hiding what is typed, and clears its buffer from memory afterwards |
| `Utf8Stream::decode` | Decodes UTF-8 that may arrive split between reads and replaces invalid bytes |
| `Keyboard::push` | Joins the two UTF-16 halves of characters outside the basic range |
| `read_input` | Converts key presses to terminal sequences, applies the Backspace, Return and echo options, and reports size changes |
| `open_log` | Opens the session log and applies the overwrite, append or ask setting |
| `session` | Prepares the user, title, password prompt, log and cursor, then runs the transport |
| `output_mode` | Builds the console output flags, including line wrapping |
| `run` | Sets the console to UTF-8, runs the session, shows any error and applies the Close window on exit option |
| `pipe_name` | Builds the name of the private pipe used to hand over one session |
| `receive` | Runs in `rs-plink.exe`. It checks the session identifier, reads the profile from the pipe and starts the session |
| `launch` | Opens Windows Terminal and sends the profile through a local pipe with a random name, so that connection details do not appear on the command line. Falls back to the standard console |

### Command-line tools (`src/cli.rs`)

| Function | What it does |
| --- | --- |
| `confirm` | Asks a yes/no question, and answers no when there is no interactive console |
| `secret` | Reads a password without showing it |
| `login` | Splits `user@host`, asks for a secret if required and connects. In batch mode it never asks |
| `execute` | Runs a remote command or shell, connects standard input, output and error, and returns the exit code |
| `files` | Opens an SFTP channel on an existing SSH session |
| `copy` | Uploads or downloads one file and refuses to replace an existing one |
| `remote` | Recognises `host:path` and tells it apart from a Windows path such as `D:\file.txt` |
| `sftp` | Runs the interactive `rs-psftp` prompt and its commands |
| `generate` | Asks for a new passphrase twice, creates the key pair and shows the result |
| `write_key` | Creates an Ed25519 pair and writes the encrypted private key and the public key without replacing existing files |
| `agent` | Lists the keys in the Windows OpenSSH agent or adds one, in a console or in dialogs |
| `main_for` | Entry point shared by the five tools. It reads the options and starts the right one |

### Dialogs (`src/dialog.rs`)

| Function | What it does |
| --- | --- |
| `w` | Converts text to null-terminated UTF-16 |
| `graphical` | Detects whether the program was opened outside an existing console, and closes the console created for it |
| `notify` | Shows an information or error message |
| `add_key` | Shows the agent keys and asks whether to add another |
| `file` | Opens the Windows dialog for choosing or saving a key file |
| `dialog` | Handles the events of the passphrase window |
| `password` | Opens the passphrase window and returns the text in memory that is cleared after use |

### Light and dark mode (`src/theme.rs`)

| Function | What it does |
| --- | --- |
| `rgb` | Builds a Windows colour value |
| `dark` | Tells whether dark mode is active |
| `requested` | Reads the `--dark` and `--light` options |
| `high_contrast`, `windows_build`, `windows_is_dark` | Read the high-contrast setting, the Windows build number and the Windows colour mode |
| `uxtheme` | Finds a Windows theme function that has no public name |
| `update` | Chooses the mode and reports whether it changed |
| `set_theme`, `style` | Apply the mode to one control |
| `class`, `button_kind`, `caption` | Read the type, button style and text of a control |
| `fill`, `frame`, `text`, `hide_accel` | Draw backgrounds, borders and text, with or without the underlined shortcut letters |
| `border`, `group`, `toggle` | Draw the borders of lists, the group boxes, and the check boxes, radio buttons and disabled buttons in dark mode |
| `heading`, `link` | Draw the panel heading and the download link |
| `paint` | Answers the painting messages of the window |

### Configuration window (`src/bin/rs-putty.rs`)

| Function | What it does |
| --- | --- |
| `wide` | Converts text to null-terminated UTF-16 |
| `read` | Reads the text of a control |
| `ask`, `error` | Show a security question or an error message |
| `blank` | Creates a default profile without a user name |
| `Ui::new` | Loads the saved sessions and builds the font, buttons, category tree and first panel |
| `Ui::px` | Scales a measurement to the DPI of the window |
| `Ui::create` | Creates one Windows control with the right font and keyboard handling |
| `Ui::show_page` | Replaces the visible panel with another one described in `src/panels.json` |
| `Ui::redraw` | Paints the whole window at once |
| `Ui::ctl` | Finds a control in the current panel |
| `Ui::get`, `Ui::set` | Read or change the text of a control |
| `Ui::check`, `Ui::checked` | Change or read a check box or radio button |
| `Ui::choice`, `Ui::select` | Read or change the selected item of a drop-down list |
| `Ui::radio`, `Ui::selected` | Change or read the selected button in a radio group |
| `Ui::destination` | Updates the host, port and labels for the chosen connection type |
| `Ui::list` | Refills the list of saved sessions |
| `Ui::refresh` | Copies the profile values to the visible panel |
| `Ui::capture` | Copies the visible panel to the profile and checks numeric values |
| `Ui::load` | Loads a saved session |
| `Ui::selected_name` | Returns the name of the session selected in the list |
| `Ui::settings` | Builds the complete profile, with the host and port or the serial line and speed |
| `Ui::store` | Saves or deletes a session after confirmation. It writes a temporary file first so that an interrupted save does not damage the original |
| `Ui::open` | Checks the profile, warns about unencrypted protocols and starts the session |
| `Ui::browse` | Chooses a private key or a log file |
| `Ui::action` | Responds to buttons, the download link, session types and the session list |
| `Ui::event` | Handles window messages: panel changes, commands, changes of the Windows colour mode and the end of a launch |
| `child` | Adds Tab, Enter and Escape handling to the controls, and the hand pointer to the link |
| `proc` | Passes window messages to `theme::paint` and `Ui::event` |
| `main` | Creates the window and starts the program |

### Entry points

| Function | What it does |
| --- | --- |
| `main` in `rs-plink.rs` | Receives a session from `rs-putty.exe`, or runs as a command-line tool |
| `main` in `rs-pscp.rs`, `rs-psftp.rs`, `rs-puttygen.rs` and `rs-pageant.rs` | Calls `main_for` and returns its exit code |
| `main` in `build.rs` | Adds the icon and the application resources during the build |

### Tests

| Function | What it checks |
| --- | --- |
| `valid_profiles` | Valid and invalid hosts, and a serial profile |
| `previous_data_is_copied_once` | Data from the earlier folder is copied once and never replaces newer data |
| `trust_is_explicit_and_pinned` | A new host key needs approval and a changed key is blocked |
| `encrypted_key_pair` | A generated key is encrypted, opens with its passphrase and is not overwritten |
| `windows_paths` | Windows paths are not confused with remote paths |
| `fragmented_telnet` | Telnet commands split between reads |
| `raw_loopback` | A complete raw TCP session on the local computer |
| `split_codepoints` | Multilingual text split at every byte and every UTF-16 unit |
| `malformed_input_preserves_next_text` | Text after an invalid byte is kept |
| `line_feed_keeps_column` | A line feed without a carriage return keeps the column. The `cursor` closure inside it returns the cursor position |

## Build and test

You need stable Rust for Windows MSVC and the Visual Studio build tools. Run these commands in the project folder.

```powershell
cargo build --release --locked --bins
cargo test --release --locked --lib
cargo fmt --check
```

The executables are written to `target\release`. Version 0.4.0 passes its ten unit tests, listed under [Tests](#tests).

All 32 panels were opened in light and dark mode. In version 0.3.0, protocol selection, saving and loading were checked. That version was also checked against a local SSH server: password and OpenSSH key login, the host key prompt, a blocked changed key, multilingual text, copy and paste, the remote exit code, and a 4 MiB SFTP upload and download with identical content.
