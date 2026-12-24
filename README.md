# Orbit4

An experimental PS4 emulator for Windows, written in Rust with no external dependencies. It boots the PS4 home menu and runs a small number of games from it.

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

## Setup

You need 64-bit Windows, a Direct3D 11 graphics card, [Python 3](https://www.python.org/downloads/) for one setup step, and a decrypted dump of your own console's `system`, `system_ex` and `preinst` folders. Development was done with system software 12.02; other versions are untested.

1. Unpack the release and copy the three dumped folders into a folder named `firmware` beside `Orbit4.exe`.
2. Open a terminal in the Orbit4 folder and create the storage of a new console from your firmware:

   ```powershell
   python tools\make_appdb.py firmware factory\fs\system\priv\mms\app.db factory
   ```

3. Start `Orbit4.exe` and choose **Start PS4**. The first boot runs the console's first-time setup.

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

The last command creates a release zip in `release`. When running from the source folder, put `firmware` in that folder.

## How it works

PS4 programs are x86-64, so their code runs directly on the PC's processor. The console's own system libraries are loaded from your dump, and Orbit4 stands in for the kernel, the system services and the hardware beneath them. Shader programs are translated to HLSL and run through Direct3D 11.
