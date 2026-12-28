# rs-putty 0.4.0 for Windows x64

Native Windows client for SSH, Telnet, raw TCP and serial connections, written in Rust. It is an independent program and is not affiliated with the PuTTY project.

Download rs-putty only from https://github.com/N1xUser/rs-putty. Copies from any other site may be infected or part of a scam.

Open `bin\rs-putty.exe`. If you received the ZIP file, extract everything into its own folder and open `rs-putty.exe`. Keep `rs-putty.exe` and `rs-plink.exe` together.

## Open a session

1. In **Session**, enter the host name or IP address. You can use `user@server`. The default SSH port is 22.
2. To set the user separately, go to **Connection → Data → Auto-login username**. If it is empty, the console asks for the user when the session opens.
3. To use an OpenSSH key, go to **Connection → SSH → Auth → Credentials** and press **Browse**. To use the Windows agent, select the OpenSSH check box in **Auth**. If you choose neither, the console asks for the password.
4. To save the configuration, return to **Session**, enter a name in **Saved Sessions** and press **Save**. Use **Load** to recover a profile, or double-click it to open it.
5. Press **Open**. On the first SSH connection, compare the SHA-256 fingerprint with the one your administrator gave you. A key that differs from the saved one blocks the connection. The console asks for the password or passphrase without showing the characters.

Profiles and server public keys are stored in `%LOCALAPPDATA%\rs-putty\sessions.json` and `%LOCALAPPDATA%\rs-putty\known_hosts`. A profile can include the path of a key and the remote command. Passwords and passphrases are never saved. The first run copies the data from the earlier folder, `%LOCALAPPDATA%\PuttyRust`, and leaves that folder untouched. If a server key has changed, verify the fingerprint through another channel before updating its entry.

The configuration window follows the light or dark mode of Windows. Start `rs-putty.exe` with `--dark` or `--light` to force one.

## Terminal

The session opens in a Windows Terminal window of 120 columns and 30 rows, with the **Command Prompt** profile. The font, opacity, colours, history and shortcuts of that profile apply. The Rust client exchanges data directly with the server. Remote commands do not run through the local CMD.

With the settings used on the development computer, drag to select, press **Ctrl+C** to copy and **Ctrl+V** to paste. Without a selection, Ctrl+C can interrupt the remote program. **Ctrl+Shift+A** selects everything. Windows Terminal controls paste warnings and mouse behaviour.

The client handles UTF-8 and UTF-16 even when a character arrives split between reads. How text looks depends on the installed fonts and text engine, and the remote system must also use UTF-8. If Windows Terminal or `rs-plink.exe` is unavailable, the program uses the standard console, whose graphics support may vary.

**Close window on exit** can always close the console, keep it open, or close it only when the session ends without errors. The configuration window closes once Windows Terminal receives the session. Open another instance to start a second connection.

**Serial** sets the COM port, speed, data and stop bits, parity and flow control. **Other** offers basic Telnet and raw TCP. Both send data without encryption.

## Scope

The configuration window follows the layout of PuTTY 0.81, with 32 panels. Options that are not implemented are disabled. The window uses Tauri 2 and Win32 controls, without WebView, Electron, JavaScript or HTML. The SSH client uses russh. Windows Terminal is installed separately. The executables are not digitally signed.

Sessions saved in PuTTY are not imported. PPK keys, the Pageant protocol, Rlogin, SUPDUP, SSH tunnels, X11, multi-step interactive login, classic SCP, recursive copies and several advanced options are not supported yet. The font and clipboard are configured in Windows Terminal. The icon is original. The reference layout belongs to PuTTY, by Simon Tatham and contributors. See `LICENCE-PuTTY.txt`.

## Tools

PowerShell examples, run from the folder that contains the executables.

```powershell
.\rs-puttygen.exe --gui
.\rs-pageant.exe --gui
.\rs-plink.exe -P 22 -i "$HOME\.ssh\id_ed25519" user@server hostname
.\rs-pscp.exe .\report.txt user@server:/tmp/report.txt
.\rs-psftp.exe user@server
```

| Program | Available functions |
| --- | --- |
| rs-putty | One session per window. Open another instance for a second connection. |
| rs-puttygen | Creates OpenSSH Ed25519 key pairs with a required passphrase. Also accepts `-t ed25519 -o file`. |
| rs-pageant | Lists fingerprints and adds keys to the Windows OpenSSH Authentication Agent service, which must be running. |
| rs-plink | Hosts the session in Windows Terminal. From a console, it runs a command or opens a shell without a PTY, and returns the exit code of the remote command. |
| rs-pscp | Copies one file over SFTP. Give the full name of the destination. Existing destinations are rejected. |
| rs-psftp | Supports `pwd`, `cd`, `ls`, `mkdir`, `get remote local`, `put local remote` and `quit`. Arguments are separated by spaces. |

The three console connection tools accept `-P`, `-l`, `-i`, `-agent` and `-batch`. To use batch mode, first register the server through an interactive connection, then set up the agent or a key without a passphrase.

## Build and test

Run these commands in the Rust folder with stable Rust for Windows MSVC and the Visual Studio build tools.

```powershell
cargo build --release --locked --bins
cargo test --release --locked --lib
cargo fmt --check
```

Cargo writes the executables to `target\release`. The ten unit tests cover profiles, copying of earlier data, server keys, encrypted private keys, Windows paths, Telnet negotiation, local TCP, split or invalid Unicode sequences, and line feeds without a carriage return in the console.

All 32 panels were opened, and protocol selection, saving and loading were checked. Local SSH tests covered password and OpenSSH key login, the server fingerprint, multilingual text, copy and paste, the remote exit code, and a 4 MiB SFTP transfer in both directions. A serial device, a real Telnet server and the Windows agent service have not been tested.

On the development computer, the configuration window used 19.9 MiB of resident memory. After it closed, the SSH session used 16.4 MiB in rs-plink.exe. Version 0.2.1 was measured with 80.1 MiB in the Windows Terminal process, which may include other windows and so does not represent the cost of a single session. The Rust client showed 0.0% CPU in a three-second idle sample.
