# rs-putty

<img src="previews/icon.png" alt="rs-putty icon" width="96">

rs-putty is a native Windows client for SSH, Telnet, raw TCP and serial connections, written in Rust. It keeps the compact configuration window that PuTTY users already know, opens each session in Windows Terminal, and works directly with OpenSSH keys. Five companion tools cover remote commands, file transfer, key generation and the Windows SSH agent.

Version 0.3.0, Windows x64. rs-putty is an independent program and is not affiliated with the PuTTY project. Its configuration layout is based on PuTTY 0.81, by Simon Tatham and contributors, whose licence is included in [LICENCE-PuTTY.txt](LICENCE-PuTTY.txt).

![rs-putty session panel](previews/session.png)

## Contents

- [Benefits](#benefits)
- [Screenshot comparison](#screenshot-comparison)
- [Measurements](#measurements)
- [Features](#features)
- [Configuration panels](#configuration-panels)
- [Limitations](#limitations)
- [Function reference](#function-reference)
- [Build and test](#build-and-test)

## Benefits

| Area | PuTTY 0.81 | rs-putty 0.3.0 | What you gain |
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

PuTTY 0.81 is on the left and rs-putty 0.3.0 on the right. Both were captured on the same computer at 96 DPI, without the title bar. The names of saved PuTTY sessions were cleared from the list before the capture.

### Session

| PuTTY 0.81 | rs-putty 0.3.0 |
| --- | --- |
| ![PuTTY session panel](previews/session-original.png) | ![rs-putty session panel](previews/session.png) |

The layout is the same, so there is nothing new to learn. The name, icon and window titles are rs-putty's own, and the About window states where the layout comes from.

![About rs-putty](previews/about.png)

### Terminal

Both programs are connected to the same local test server and receive the same bytes.

PuTTY 0.81, 80 columns by 24 rows:

![PuTTY terminal](previews/terminal-original.png)

rs-putty 0.3.0 in Windows Terminal, 120 columns by 30 rows:

![rs-putty terminal](previews/terminal.png)

Both show the 16 ANSI colours, the 256-colour palette and 24-bit colour. rs-putty also shows italic text, which PuTTY displays as regular text. PuTTY is better with Arabic: it joins the letters and orders them from right to left, while Windows Terminal does not.

### First connection to a server

| PuTTY 0.81 | rs-putty 0.3.0 |
| --- | --- |
| ![PuTTY host key prompt](previews/hostkey-original.png) | ![rs-putty host key prompt](previews/hostkey.png) |

Both show the same SHA-256 fingerprint. rs-putty asks one question, and **No** is the default answer. The Yes and No buttons follow the language of Windows.

### SSH authentication

| PuTTY 0.81 | rs-putty 0.3.0 |
| --- | --- |
| ![PuTTY authentication panel](previews/auth-original.png) | ![rs-putty authentication panel](previews/auth.png) |

rs-putty offers the Windows OpenSSH agent in place of Pageant. Options that are not implemented are greyed out.

### Credentials

| PuTTY 0.81 | rs-putty 0.3.0 |
| --- | --- |
| ![PuTTY credentials panel](previews/credentials-original.png) | ![rs-putty credentials panel](previews/credentials.png) |

### Logging

| PuTTY 0.81 | rs-putty 0.3.0 |
| --- | --- |
| ![PuTTY logging panel](previews/logging-original.png) | ![rs-putty logging panel](previews/logging.png) |

### Serial

| PuTTY 0.81 | rs-putty 0.3.0 |
| --- | --- |
| ![PuTTY serial panel](previews/serial-original.png) | ![rs-putty serial panel](previews/serial.png) |

The default flow control differs: XON/XOFF in PuTTY and None in rs-putty.

### Tunnels

| PuTTY 0.81 | rs-putty 0.3.0 |
| --- | --- |
| ![PuTTY tunnels panel](previews/tunnels-original.png) | ![rs-putty tunnels panel](previews/tunnels.png) |

Port forwarding is not implemented in rs-putty, so the whole panel is greyed out. Use PuTTY or `ssh` when you need a tunnel.

## Measurements

Taken on one computer on 28 December 2026. They describe that computer and are not a general benchmark.

| Measurement | PuTTY 0.81 | rs-putty 0.3.0 |
| --- | ---: | ---: |
| Time until the configuration window is visible, median of five launches | 101 ms | 68 ms |
| Resident memory, configuration window | 16.6 MiB | 19.9 MiB |
| Resident memory, open SSH session | 20.0 MiB | 16.4 MiB in `rs-plink.exe`, plus Windows Terminal |
| Main executable size | 1.24 MiB | 5.21 MiB |

The first launch of each program was left out of the median. It took 113 ms in PuTTY and 174 ms in rs-putty. PuTTY remains the smaller program and, because Windows Terminal needs its own memory, it also uses less in total for a session. An earlier version was measured with 80.1 MiB in the Windows Terminal process, which may have included other windows.

## Features

| Program | Purpose | Example |
| --- | --- | --- |
| `rs-putty.exe` | Configuration window, saved sessions and session launch | Open it from Explorer |
| `rs-plink.exe` | Remote command or shell from a script. It also hosts the sessions opened by `rs-putty.exe` | `rs-plink.exe -P 22 -i key user@host hostname` |
| `rs-pscp.exe` | Copies one file over SFTP, in either direction | `rs-pscp.exe report.txt user@host:/tmp/report.txt` |
| `rs-psftp.exe` | Interactive SFTP with `pwd`, `cd`, `ls`, `mkdir`, `get`, `put` and `quit` | `rs-psftp.exe user@host` |
| `rs-puttygen.exe` | Creates an Ed25519 key pair in OpenSSH format | `rs-puttygen.exe -t ed25519 -o key` |
| `rs-pageant.exe` | Lists and adds keys in the Windows OpenSSH agent | `rs-pageant.exe key` |

Keep `rs-putty.exe` and `rs-plink.exe` in the same folder. `rs-putty.exe` needs the second one to open a session in Windows Terminal. If either Windows Terminal or `rs-plink.exe` is missing, the session opens in the standard Windows console.

The three connection tools share these options:

| Option | Meaning |
| --- | --- |
| `-P port` | Server port. The default is 22 |
| `-l user` | User name, when it is not part of `user@host` |
| `-i file` | OpenSSH private key |
| `-agent` | Use the Windows OpenSSH agent. It cannot be combined with `-i` |
| `-batch` | Never ask questions. The server must already be known, and login needs the agent or a key without a passphrase |

`rs-plink.exe` returns the exit code of the remote command.

Saved sessions are stored in `%LOCALAPPDATA%\rs-putty\sessions.json` and accepted host keys in `%LOCALAPPDATA%\rs-putty\known_hosts`. Passwords and passphrases are never saved. On its first run, rs-putty copies both files from `%LOCALAPPDATA%\PuttyRust`, the folder used by earlier versions, and leaves the originals in place.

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

## Limitations

- PPK keys, the Pageant protocol, SSH tunnels, X11 forwarding, proxies, Rlogin, SUPDUP, multi-step interactive login, classic SCP and recursive copies are not supported.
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
| `Ui::action` | Responds to buttons, session types and the session list |
| `Ui::event` | Handles window messages: painting, panel changes, commands and the end of a launch |
| `child` | Adds Tab, Enter and Escape handling to the controls |
| `proc` | Passes window messages to `Ui::event` |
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

You need stable Rust for Windows MSVC and the Visual Studio build tools.

```powershell
cargo build --release --locked --bins
cargo test --release --locked --lib
```

The executables are written to `target\release`. Version 0.3.0 passes its ten unit tests. It was also checked against a local SSH server: password and key login, the host key prompt, a blocked changed key, the remote exit code, and a 4 MiB SFTP upload and download with identical content.
