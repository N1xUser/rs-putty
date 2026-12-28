# Analysis of the original executables

REA 7.2.0 was used from the command line, with the reverse-engineer-anything 64 skill. Static inspection was limited to the PE resources of the six programs and the imports of putty.exe. The Windows version properties report 0.81 for all six originals.

| File | PE dialogs | Resource evidence |
| --- | ---: | --- |
| putty.exe | 7 | ev_a32829e285f01ffc132c073253e764d74f84336f7d7f22ea10962704ff44ad45 |
| pageant.exe | 5 | ev_709e340628d6b99075328d009a4ccedb1e1be7b2cb0ac61006a1c76a12cbc4a6 |
| plink.exe | 0 | ev_724c38492e428185cecdc70e115147933469fd64b723adddd05e5bd19b03735e |
| pscp.exe | 0 | ev_caf58c7419835c151a67d7ef76ea0ea24ad3ad8cb4d6d00f484a865af24d4916 |
| psftp.exe | 0 | ev_a7dd80f730d25fe1efb2c28afa3df2d990dbdbdb7fbc9ce587968d82ecc87387 |
| puttygen.exe | 6 | ev_b4fe67e18761470b9cdac4836cdf12beed426f47724fab87f3e3aede25c17689 |

The SHA-256 of the reference putty.exe is `66dfbf1afd469feb67e47edd984c5010fdf68fbf4fdce20f04edd4ffcd4cae33`. The import evidence `ev_eb7213ca4f0aab02fd5dd06cf7f48d4b3331783652b030d2f94aceb6d47bdc2b` lists USER32, GDI32 and COMDLG32 among the imported libraries.

## Visual comparison for version 0.2.0

The signature of the original putty.exe was verified, and its configuration window was opened without connecting to any server. The Win32 controls were measured and every category was visited. The layout and labels of the 32 panels are in `src/panels.json`. In that version the icon came from resource group 200 of the original executable. Version 0.3.0 replaced it with an original icon. The licence is included in `LICENCE-PuTTY.txt`.

The client area of Session was compared at 96 DPI, with the Host Name field focused, over 450 by 410 pixels. The differences were limited to the rows with the names of sessions that were not imported. The comparison does not include the Windows title bar. The advanced pages show unsupported controls as disabled. No decompilation was performed, and functional equivalence was not checked for every option.

The terminal uses the Command Prompt profile of Windows Terminal. SSH transport and the clipboard were tested in a temporary local session. These results describe the Rust implementation.
