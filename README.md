# Orbit4

An experimental PS4 emulator for Windows, written in Rust with no external dependencies. It boots the PS4 home menu and runs a small number of games from it.

![The PS4 home menu running in Orbit4](docs/home-menu.png)

*The PS4 home menu running in Orbit4, with one installed game.*

Orbit4 is not affiliated with or endorsed by Sony Interactive Entertainment. It does not include firmware, games or any other Sony files. You need to supply your own, from hardware and games you own.

## What works

- The PS4 home menu: users, settings, notifications, quick menu, on-screen keyboard
- Installing games, updates and add-ons from `.pkg` files, with progress and recovery from interrupted installs
- Starting, suspending, resuming and closing games from the menu
- Rest mode with a game open
- The internet browser
- Xbox and PlayStation controllers, or the keyboard
- Drawing through Direct3D 11

| Game | Status |
|---|---|
| Gimmick! 2 | In game, about 60 fps |
| Minecraft | In game, 40 to 60 fps. Saved worlds are missing from the list after a restart |
| Dead Cells | Reaches its title menu at about 60 fps. Not tested further |

Only these three have been tested. Expect other games to have problems. Speeds were measured on one PC.

## What does not work

- Signing in to PlayStation Network, and anything that needs it: the Store, friends, messages, Sony's avatar pictures. Do not enter your PSN password in Orbit4.
- Packages bought from the PlayStation Store. They are encrypted for one console. Only fake-signed packages can be installed.
- `.pup` update files. The firmware has to be a decrypted dump.

## Getting the home menu running

### What you need

- 64-bit Windows, a processor with AVX2 and a graphics card with Direct3D 11
- [Python 3](https://www.python.org/downloads/), used once in step 3. Tick **Add python.exe to PATH** in its installer
- About 1.2 GB of free space for the firmware, plus room for your games
- A decrypted firmware dump from your own PS4

Development was done with system software **12.02**. Other versions are untested, and the menu may not start with them.

### 1. Dump the firmware from your console

Copy these three folders from your PS4, keeping their structure:

| Folder | Approximate size |
|---|---|
| `system` | 670 MB |
| `system_ex` | 370 MB |
| `preinst` | 65 MB |

The program files must be **decrypted** while they are copied. The FTP server in GoldHEN can do this. A `.pup` update file cannot be used, because its contents are encrypted.

These files must exist in the dump:

```text
system\common\lib\
system\vsh\SceShellCore.elf
system_ex\app\NPXS20001\eboot.bin
```

`NPXS20001` is the home menu itself.

### 2. Download Orbit4 and put the firmware in place

Get `Orbit4-0.2.1-windows-x64.exe` from the [Releases page](https://github.com/angelofthestorm/orbit4/releases) and open it. Choose where Orbit4 should go: your Desktop, your Downloads, or any other folder you can write to. The last page shows where the files are and has buttons to open the folder or start Orbit4.

Orbit4 is portable. Everything it uses stays in its own `Orbit4` folder, so you can move the folder, or delete it to remove Orbit4 with its firmware, games and saved data. To update, open a newer installer and choose the same place. Your firmware, games, users and saved data are kept. The zip on the same page holds the same files, if you prefer to unpack them yourself.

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
    tools\
```

You can also open `Orbit4.exe` and use **Settings > Firmware > Choose dump...**, which checks the dump and copies it for you.

### 3. Create the console's storage

The menu needs the databases a new console has. This step makes them from your firmware. Open a terminal in the Orbit4 folder (right-click an empty area in the folder and choose **Open in Terminal**) and run:

```powershell
python tools\make_appdb.py firmware factory\fs\system\priv\mms\app.db factory
```

It should print a line that includes `36 system apps` and `7 tiles`. The numbers can differ on other firmware versions. You only need to do this once.

### 4. Start the menu

Open `Orbit4.exe` and choose **Start PS4**, or press Ctrl+B. The first screen takes around 25 seconds to appear.

### 5. Go through first-time setup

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

### If the menu does not start

| Problem | What to do |
|---|---|
| `factory/fs cannot be copied` | Step 3 has not been done, or was run in another folder |
| `python` is not recognized | Install Python with **Add python.exe to PATH** ticked, then open a new terminal |
| `No such file or directory` in step 3 | The dump is incomplete, or `firmware` has an extra folder inside it. `firmware\system` must exist directly |
| `subsection not found` in step 3 | `SceShellCore.elf` is encrypted or from a different firmware version |
| "The home menu's program in that folder is still encrypted" | Dump the firmware again with decryption turned on |
| Nothing responds to the keyboard | Click the emulator's window, then press **P** |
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

The last command creates the release files in `release`. When running from the source folder, put `firmware` in that folder.

## How it works

PS4 programs are x86-64, so their code runs directly on the PC's processor. The console's own system libraries are loaded from your dump, and Orbit4 stands in for the kernel, the system services and the hardware beneath them. Shader programs are translated to HLSL and run through Direct3D 11.

## License

Copyright (C) 2026 angelofthestorm

Orbit4 is free software: you can redistribute it and/or modify it under the terms of the [GNU General Public License](https://github.com/angelofthestorm/orbit4/blob/main/LICENSE) as published by the Free Software Foundation, either version 2 of the License, or (at your option) any later version. It is distributed without any warranty.

Version 0.2.0 was released under the MIT License. The GPL applies to the code from this change onward.

The license covers the code in this repository only, not PS4 firmware, games, or the Sony and game artwork shown in the screenshot.
