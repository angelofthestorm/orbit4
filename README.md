# Orbit4

An experimental PS4 emulator for Windows, written in Rust with no external dependencies. It boots the PS4 home menu and runs a small number of games from it.

![The PS4 home menu running in Orbit4](docs/home-menu.png)

*The PS4 home menu running in Orbit4, with one installed game.*

Orbit4 is not affiliated with or endorsed by Sony Interactive Entertainment. It does not include firmware, games or any other Sony files. You need to supply your own, from hardware and games you own.

## What works

- The PS4 home menu: users, settings, notifications, quick menu, on-screen keyboard
- Installing system software from a console dump, or from decrypted update files whose programs are decrypted too
- Installing games, updates and add-ons from `.pkg` files, with progress and recovery from interrupted installs
- Starting, suspending, resuming and closing games from the menu
- Rest mode with a game open
- The internet browser
- Xbox and PlayStation controllers, or the keyboard
- Drawing through Direct3D 11

### Game compatibility

Four games have been tested so far, and all four reach gameplay: Dead Cells, Gimmick! 2, Minecraft and Mortal Kombat 11. The **[compatibility list](https://github.com/angelofthestorm/orbit4/blob/main/COMPATIBILITY.md)** has the title ID, status, speed and known faults of each. Expect other games to have problems.

Tried another game? [Report how it runs](https://github.com/angelofthestorm/orbit4/issues/new?template=compatibility.yml) and it can join the list.

## What does not work

- Signing in to PlayStation Network, and anything that needs it: the Store, friends, messages, Sony's avatar pictures. Do not enter your PSN password in Orbit4.
- Packages bought from the PlayStation Store. They are encrypted for one console. Only fake-signed packages can be installed.
- Official `.pup` update files, and most `.PUP.dec` files. The programs inside them are still encrypted. Orbit4 checks this and says so.

## Getting the home menu running

### What you need

- 64-bit Windows, a processor with AVX2 and a graphics card with Direct3D 11
- About 1.2 GB of free space for the firmware, plus room for your games
- A decrypted firmware dump from your own PS4

System software **12.02** and **14.02** have been tested. Other versions may not start.

### 1. Dump the firmware from your console

Copy these three folders from your PS4, keeping their structure:

| Folder | Approximate size |
|---|---|
| `system` | 670 MB |
| `system_ex` | 370 MB |
| `preinst` | 65 MB |

The program files must be **decrypted** while they are copied. The FTP server in GoldHEN can do this. An official `.pup` update file cannot be used, because its contents are encrypted.

These files must exist in the dump:

```text
system\common\lib\
system\vsh\SceShellCore.elf
system_ex\app\NPXS20001\eboot.bin
```

`NPXS20001` is the home menu itself.

### 2. Download Orbit4 and put the firmware in place

The [Releases page](https://github.com/angelofthestorm/orbit4/releases) has two downloads. Both contain the same programs, so you only need one:

| File | What it is |
|---|---|
| `Orbit4-0.2.14-windows-x64-installer.exe` | **Installer.** Open it and choose where Orbit4 should go: your Desktop, your Downloads, or any other folder you can write to. The last page shows where the files are |
| `Orbit4-0.2.14-windows-x64-portable.zip` | **Portable copy, with source code.** Nothing to install: unpack it and open `Orbit4.exe`. The `source` folder holds the code its programs were built from |

Either way, everything Orbit4 uses stays in its own folder. You can move the folder, or delete it to remove Orbit4 with its firmware, games and saved data.

### Updates

From 0.2.5 on, Orbit4 asks GitHub for a newer version each time it opens. When there is one:

- **In the app**, choose **Get** in the sidebar or **Settings > Version > Update**
- **In the PS4 menu**, press the **touchpad** or **T** while the message is on screen. The PS4 closes and the update starts

Orbit4 downloads the portable zip from this repository's Releases page, compares it with the SHA-256 checksum GitHub lists, replaces its own programs and restarts. If anything goes wrong, your version is put back. Firmware, games, users and saved data are not touched, and an older `source` folder is kept as `source-<version>`. To stop the check, turn off **Settings > Look for updates**.

From 0.2.4 and older, open the newest installer once and choose the same place.

Orbit4 is not code-signed, so Windows may show "Windows protected your PC". Check that the file came from the Releases page, then choose **More info > Run anyway**.

Close Orbit4 if it is open and copy the three dumped folders into `firmware`:

```text
Orbit4\
    Orbit4.exe
    bin\
    factory\
    firmware\
        preinst\
        system\
        system_ex\
    games\
```

You can also open `Orbit4.exe` and use **Settings > Firmware > Choose dump...**, which checks the dump and copies it for you.

#### Decrypted update files

**Settings > Firmware > Choose PUP...** installs system software from `PS4UPDATE1.PUP.dec` and `PS4UPDATE2.PUP.dec`. You can also drop them on the window. Keep both in one folder: choosing either is enough.

This only works when the programs inside are decrypted as well. In most `.PUP.dec` files only the outer container is, and Orbit4 refuses those without changing your current firmware. These files also have no `preinst` folder, which holds fonts, so Orbit4 keeps the one you already have.

From a terminal:

```powershell
bin\orbit4.exe --install-firmware "PS4UPDATE1.PUP.dec" "PS4UPDATE2.PUP.dec"
bin\orbit4.exe --unpack-firmware "new folder" "PS4UPDATE1.PUP.dec"
```

The second command only extracts the files, encrypted or not.

### 3. Start the menu

Open `Orbit4.exe` and choose **Start PS4**, or press Ctrl+B. The first screen takes around 25 seconds to appear.

The first start also creates the console's storage from your firmware: the databases a new console has. You do not need to do anything for this.

### 4. Go through first-time setup

The first start is the same as on a new console:

1. When asked to connect a controller, press the **PS button**: **P** on the keyboard, or the Guide button on an Xbox controller.
2. Choose a language, then **Next** on the welcome screen.
3. Choose **Skip** on the PlayStation Camera screen.
4. Set the time zone, date and power settings.
5. Read the user agreement and choose whether to accept it. Setup does not continue unless you accept.
6. Follow the remaining screens. If you are offered a PlayStation Network sign-in, skip it. It does not work in Orbit4.

To go straight to the home screen on later starts, turn on **Settings > Skip sign-in** in Orbit4.

### Controls

Xbox and PlayStation controllers work when plugged in. With the emulator's window in front, the keyboard works too:

| PS4 | Keyboard |
|---|---|
| D-pad | Arrow keys |
| Cross | Enter or Space |
| Circle | Esc or Backspace |
| Square / Triangle | S / D |
| L1 / R1 | Q / E |
| L2 / R2 | 1 / 3 |
| Left stick | I J K L |
| Options / Share | O / H |
| Touchpad | T |
| PS button (hold for the quick menu) | P or Home |

The full list is on Orbit4's **Controls** page.

When a game asks for text, the PS4's own on-screen keyboard opens, also in games started straight from Orbit4. There it is ready about 15 seconds after the game starts and needs about 1 GB of memory; until then, or with less than 5 GB of memory free, a plain text box opens instead.

### If the menu does not start

| Problem | What to do |
|---|---|
| `factory/fs cannot be copied` | This is a fault in 0.2.1 and older. Install the latest version over it |
| `the firmware is incomplete` | A file is missing from the dump, or `firmware` has an extra folder inside it. `firmware\system` must exist directly |
| `is still encrypted or from an unsupported firmware version` | Dump the firmware again with decryption turned on. 12.02 and 14.02 have been tested |
| "This firmware cannot be used: ... is still encrypted" | Dump the firmware again with decryption turned on |
| "... of the ... programs in this update are still encrypted" | Only the outside of the update files was decrypted. Use a decrypted dump from your console |
| The menu stays on the PlayStation logo at 0 fps, and the log says `redirected ... by homebrew` | The dump was changed by a plugin running on the console. Orbit4 repairs the one known case (0.2.12 and later). For any other, restart the console without plugins and dump the firmware again |
| Nothing responds to the keyboard | Click the emulator's window, then press **P** |
| A game shows "Compiling shaders" | Normal the first time you play it. The shaders are saved, so later starts are much faster. Press the touchpad or T to play without waiting; parts of the picture can be missing until you restart the game. The screen and the choice are also under **Settings > Emulation** |
| Pictures look wrong | Try **Settings > Renderer > Software**. It is much slower |
| A game is missing from the home screen | Use **Settings > Home screen > Update list** |

Orbit4's **Log** page shows what happened, and the full log is `runtime\orbit4.log`. To start over, use **Settings > Factory reset**. It moves the old state to a separate folder and keeps your games.

## Installing packages

Drop `.pkg` files or folders on the Orbit4 window, use **Add games**, or copy them into the `games` folder while Orbit4 is open. From a terminal:

```powershell
bin\orbit4.exe --install "game.pkg" "update.pkg"
```

Installed games appear in Orbit4 and on the PS4 home screen.

## Building

Install [Rust](https://rustup.rs) with the MSVC toolchain, then:

```powershell
cargo build --release
cargo test --release --bin orbit4
powershell -ExecutionPolicy Bypass -File tools\make_release.ps1
```

The last command creates the installer and the portable zip in `release`. Run it from a git clone with no uncommitted changes, because the zip includes the source of the current commit. When running from the source folder, put `firmware` in that folder.

### Checking a download

Each release lists the SHA-256 of both files. To compare yours:

```powershell
Get-FileHash Orbit4-0.2.14-windows-x64-portable.zip
```

You can also read the code in the portable copy's `source` folder and build it yourself with `cargo build --release`. Your programs will not be identical to the released ones, because each build records its time, an ID and folder paths.

## How it works

PS4 programs are x86-64, so their code runs directly on the PC's processor. The console's own system libraries are loaded from your dump, and Orbit4 stands in for the kernel, the system services and the hardware beneath them. Shader programs are translated to HLSL and run through Direct3D 11.

## License

Copyright (C) 2026 angelofthestorm

Orbit4 is free software: you can redistribute it and/or modify it under the terms of the [GNU General Public License](https://github.com/angelofthestorm/orbit4/blob/main/LICENSE) as published by the Free Software Foundation, either version 2 of the License, or (at your option) any later version. It is distributed without any warranty.

Version 0.2.0 was released under the MIT License. The GPL applies to the code from this change onward.

The license covers the code in this repository only, not PS4 firmware, games, or the Sony and game artwork shown in the screenshot.
