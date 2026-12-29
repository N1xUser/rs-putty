# RS-Putty 0.5.0 for Windows x64

Native Windows client for SSH, Telnet, Rlogin, SUPDUP, raw TCP and serial connections, written in Rust. It is an independent program and is not affiliated with the PuTTY project.

Download RS-Putty only from https://github.com/N1xUser/rs-putty. Copies from any other site may be infected or part of a scam.

Open `rs-putty.exe`. If you received the ZIP file, extract everything into its own folder first, and keep the programs together.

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

- **Opacity** from 10 to 100, with nothing, acrylic or mica behind the window.
- **Ligatures**, for fonts that have them, such as Cascadia Code.
- **Lines and blocks drawn by the program**, so that boxes, blocks, braille and powerline signs join without gaps in any font.
- **Emoji and compound letters** share their columns: families, skin tones, flags and keycaps are one symbol. Turn this off if a remote program counts columns the old way.
- **Long lines** are rearranged when the width changes.
- **Sets of colours**: Campbell, PuTTY, One Half, Solarized, Tango and Vintage. Each colour can also be changed in **Colours**.

The default look is Courier New 10, the Campbell colours and an opacity of 87. For the look of PuTTY, set the opacity to 100 and use the PuTTY colours. Text in scripts that the chosen font lacks uses the fonts of Windows. Windows has no pictures for the flags of countries, so they appear as two letters.

### Windows Terminal

To open sessions in Windows Terminal, as version 0.4.0 did, select it in **Window → Behaviour**. The font, colours and shortcuts are then those of Windows Terminal, and the options of the Window panels do not apply.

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

## Limitations

- SSH-1, the bare ssh-connection protocol, GSSAPI key exchange, Blowfish, Arcfour, single DES, RSA key exchange, Ed448, XDM-AUTHORIZATION-1 and HTTP Digest proxy login are not supported.
- The SSH log lists events, not the contents of the packets.
- `rs-puttygen` does not read or write ssh.com keys or the old PEM format, and only creates DSA keys of 1024 bits.
- The terminal has no tabs and no text search. Bitmap fonts cannot be used.
- Sessions saved in PuTTY are not imported.
- The executables are not digitally signed.
- Not tested against a real service: serial devices, GSSAPI, X11 forwarding, authentication plugins, and Telnet, HTTP and SOCKS servers of other makers.

## Credits

The layout of the configuration belongs to PuTTY, by Simon Tatham and contributors. See `LICENCE-PuTTY.txt`. The icon is original.
