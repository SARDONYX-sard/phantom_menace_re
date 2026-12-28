# phantom_menace_re

Play the Japanese Windows PC version of *Star Wars: Episode I – The Phantom Menace* (1999) on Windows 11, straight from
its disc image. Nothing is installed.

**The game is not included.** You need a disc image (`.iso`) of your own copy. Only the Japanese PC version is
supported; other versions are untested.

## How to play

1. Download the Windows zip from the
   [releases](https://github.com/SARDONYX-sard/phantom_menace_re/releases) and extract it to a writable directory.
2. Start `phantom_menace_re.exe` and choose the disc image with **Open ISO…**.
3. Press **Play**.

Settings, saves and logs go to `pmre_data` beside the executable. The executable is not signed, so Windows may show a
warning.

## Features

- **Graphics**: game resolution, internal 3D resolution, scaling and aspect ratio
- **60 fps**: the game still runs at its original speed; frames are drawn in between
- **Text**: size and font of the subtitles and menus
- **Input**: mouse and game controllers (Ctrl+Alt releases the mouse)
- **Translation**: export the game's text, edit `translation.json`, and it replaces the lines at the next start
- **Remote play**: play from another PC over an encrypted connection. The guest can control the game, so give the
  session key only to people you trust
- **Cheats**: open the built-in Japanese cheat list from Settings
- **Interface**: English and Japanese; add your own language in `locales`

## How it works

A 32-bit loader maps the original `WMAIN.EXE` and its DLLs from the disc image into its own process. Rust code takes the
place of the parts of Windows that no longer work for the game: DirectDraw, Direct3D 6, DirectSound, DirectInput, the
registry and the installed files. What the old installer did is done in memory.

| Crate | Purpose |
|---|---|
| `pmre_loader32` | The program: loader, replacements of the Windows APIs, window |
| `pmre_vfs` | Virtual file system and registry of an installed game, and the game's text |
| `pmre_image` | Reader of disc images (ISO 9660, Joliet) |
| `pmre_ishield` | Reader of InstallShield 3 `.Z` archives |
| `pmre_pe` | Parser of 32-bit PE files |
| `xtask` | Build and analysis tasks |

The design and the plan of a native x64 version are in [docs/ja/DESIGN.md](docs/ja/DESIGN.md) (in Japanese).

## Build

On Windows, with [Rust](https://rustup.rs/) and the Visual Studio C++ build tools:

```sh
# Portable x64 release
cargo install-bin <DIR> --release

cargo test --workspace
```

`cargo xtask` lists the analysis tasks. They read the disc image named in `test_games.json`; copy
`test_games.example.json` to start.

### Play with the experimental x64 game loop

On 64-bit Windows, build the portable executable into a dedicated folder.

```sh
cargo install-bin target/portable --release --locked
./target/portable/phantom_menace_re.exe
```

Only `phantom_menace_re.exe` needs to be copied. It includes the compatibility host, cheat list and
Japanese translation. At launch it writes the x86 host and cheat list to a temporary directory and
removes that directory on normal exit. Saves and settings stay in `pmre_data` beside the portable exe.
Custom translations still go in `locales` there.

The x64 process drives the campaign, per-frame updates, fixed 32 Hz simulation clock, timers and pose
interpolation. The x86 process owns the window, original
game memory, game callbacks, renderer, input, audio and bundled DLLs. The two programs communicate over
inherited pipes. This build checks the Japanese executable's SHA-256 before using its function addresses.
Both processes use mimalloc for Rust allocations. The default `cargo build --release` embeds the
compatibility host in `target/x86_64-pc-windows-msvc/release/phantom_menace_re.exe`.

To test with a local ISO, run the following commands in Git Bash. The first run populates
the font cache. Repeat the last command for consistent input timing. The log in `target/test64/logs/loader32.log`
should show `x64 engine: LoadLevel`, increasing frame numbers and a progressing game clock. The script
captures the GPU window in `target`. Adjust the timings on slower machines.

```sh
iso="path/to/game.iso"
printf '%s\n' '4 key ESC' '6 key ESC' '8 key ESC' '10 key RETURN' '13 key RETURN' '16 key RETURN' > target/start.script
cp target/start.script target/play.script
printf '%s\n' '92 gui target/live92.png' '94 key UP 2600' '97 gui target/live97.png' \
  '98 key LEFT 600' '99 key UP 1800' '101 gui target/live101.png' '105 key SPACE' \
  '107 gui target/live107.png' '110 quit' >> target/play.script
./target/portable/phantom_menace_re.exe --iso "$iso" --hidden --data target/test64 --script target/play.script
```

For diagnostics, add `--features heap-profile,remote-smoke` to the install command.
The heap log reports requested bytes and allocation calls (including reallocations) across Rust
threads in the compatibility host every five seconds. It excludes game CRT and driver allocations.
In a hidden scripted run, the remote test connects a separate guest over localhost at 80 seconds
of game time. It waits for a playable frame and sends rightward motion for about a second.
To capture the turn without keyboard movement, reuse the startup sequence above.

```sh
cp target/start.script target/mouse.script
printf '%s\n' '92 gui target/remote92.png' '94 gui target/remote94.png' \
  '96 gui target/remote96.png' '103 quit' >> target/mouse.script
./target/portable/phantom_menace_re.exe --iso "$iso" --hidden --data target/test64 --script target/mouse.script
```

### Standalone x64 startup experiment

The static recompilation experiment reads the startup blocks of `WMAIN.EXE` from the Japanese ISO.
It emits Rust, which the host compiler builds into a standalone x64 program. Run from the workspace root:

```sh
cargo xtask x64-entry --out target/entry.rs
rustc --edition 2024 --target x86_64-pc-windows-msvc -O target/entry.rs -o target/entry.exe
./target/entry.exe

# Check the stack, exception chain, registers and flags against the Japanese startup
rustc --edition 2024 --test --target x86_64-pc-windows-msvc target/entry.rs -o target/entry_test.exe
./target/entry_test.exe
```

The program uses a synthetic 32-bit stack and exception chain. It models `GetVersion` with a fixed
guest version (6.2, build 9200), records the runtime's writes to global variables, and follows the
direct call into heap initialization. It prints the writes and registers just before
`KERNEL32.dll!HeapCreate`. The playable build above uses the original x86 C runtime for startup.
Keep generated code and binaries local.

## Credits

The 60 fps mode follows the analysis of the English version by
[OpenPhantom](https://github.com/OpenPhantom/OpenPhantom) (MIT). For the English version, use that project.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option. This covers
the code of this repository only, not the game.

This is an unofficial fan project. It is not affiliated with or endorsed by Lucasfilm or LucasArts. *Star Wars* and
related names are trademarks of their owners.
