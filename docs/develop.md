# Development

[Back to README](../README.md)

## Build and test

Install [Rust via rustup](https://rustup.rs/) and the Visual Studio C++ build tools
with x86 support on Windows. The [toolchain file](../rust-toolchain.toml) requests
the i686 MSVC target. Run these commands from the workspace root.

```sh
cargo release
cargo test --workspace
./target/release/phantom_menace_re.exe
```

`cargo release` copies the executable and `locales/ja.json` into `target/release`.
For an additional local copy, set `release_dir` to an absolute directory in
`test_games.json`. Omit the field or leave it `null` to skip that copy.
Use `cargo install-bin <DIR> --release --locked` to choose a different destination.

## How it works

The Japanese `WMAIN.EXE` and its DLLs use 32-bit pointers and callbacks.
The loader verifies the executable and maps the game into the same x86 process
as the Rust driver. The campaign, timers, renderer and input share game state.

The loader recreates the installed files and registry in memory and implements
the DirectDraw, Direct3D 6, DirectSound and DirectInput calls the game uses.

| Crate | Purpose |
|---|---|
| `pmre_loader32` | Loader, Windows API replacements and application window |
| `pmre_vfs` | Virtual file system and registry of an installed game, and the game's text |
| `pmre_image` | Reader of disc images (ISO 9660, Joliet) |
| `pmre_ishield` | Reader of InstallShield 3 `.Z` archives |
| `pmre_pe` | Parser of 32-bit PE files |
| `xtask` | Build and analysis tasks |

## Interface translations

The build generates a Rust enum from [en.json](../crates/pmre_loader32/locales/en.json).
Keep the nested keys and translate only the values. Tests check that
[ja.json](../crates/pmre_loader32/locales/ja.json) has matching keys and placeholders.
Game dialogue uses its own IDs.

## Local ISO and analysis tools

Run `cargo xtask` to list the analysis tasks. Pass `--iso PATH` or copy
[test_games.example.json](../test_games.example.json) to `test_games.json`
and set your ISO path. Use `--game ID` to select a configured entry.

## Gameplay smoke test

To test with a local ISO, run the following commands in Git Bash. The first run populates
the font cache. Repeat the last command for consistent input timing. The log in `out/verify/game/logs/loader32.log`
should show `engine: LoadLevel`, increasing frame numbers and a progressing game clock. The script
captures the GPU window in `out/verify`. Adjust the timings on slower machines.

```sh
mkdir -p out/verify
iso="path/to/game.iso"
printf '%s\n' '10 key RETURN' '13 key RETURN' '16 key RETURN' > out/verify/start.script
cp out/verify/start.script out/verify/play.script
printf '%s\n' '92 gui out/verify/live92.png' '94 key UP 2600' '97 gui out/verify/live97.png' \
  '98 key LEFT 600' '99 key UP 1800' '101 gui out/verify/live101.png' '105 key SPACE' \
  '107 gui out/verify/live107.png' '110 quit' >> out/verify/play.script
./target/release/phantom_menace_re.exe --iso "$iso" --hidden --data out/verify/game --script out/verify/play.script
```

## Diagnostics

The Windows build enables the `mimalloc` feature by default. The optional
`heap-profile` feature counts allocations with either allocator.

| Rust allocator | Normal build | With allocation counters |
|---|---|---|
| mimalloc | `cargo release` | `cargo release --features heap-profile` |
| System | `cargo release --no-default-features` | `cargo release --no-default-features --features heap-profile` |

Build the diagnostic version with the following command.

```sh
cargo install-bin target/release --release --locked --features heap-profile,remote-smoke
```

The heap log reports requested bytes and allocation calls (including reallocations) across Rust
threads in the game process every five seconds. It excludes game CRT and driver allocations.
In a hidden scripted run, the remote test connects a separate guest over localhost at 80 seconds
of game time. It waits for a playable frame and sends rightward motion for about a second.
To capture the turn without keyboard movement, reuse the startup sequence above.

```sh
cp out/verify/start.script out/verify/mouse.script
printf '%s\n' '92 gui out/verify/remote92.png' '94 gui out/verify/remote94.png' \
  '96 gui out/verify/remote96.png' '103 quit' >> out/verify/mouse.script
./target/release/phantom_menace_re.exe --iso "$iso" --hidden --data out/verify/game --script out/verify/mouse.script
```

## Archived standalone x64 startup experiment

This separate experiment is outside the game build. The static recompilation experiment reads the startup blocks of `WMAIN.EXE` from the Japanese ISO.
It emits Rust, which the host compiler builds into a standalone x64 program. Run the experiment from the workspace root.

```sh
mkdir -p out/verify
cargo xtask x64-entry --out out/verify/entry.rs
rustc --edition 2024 --target x86_64-pc-windows-msvc -O out/verify/entry.rs -o out/verify/entry.exe
./out/verify/entry.exe

# Check the stack, exception chain, registers and flags against the Japanese startup
rustc --edition 2024 --test --target x86_64-pc-windows-msvc out/verify/entry.rs -o out/verify/entry_test.exe
./out/verify/entry_test.exe
```

The program uses a synthetic 32-bit stack and exception chain. It models `GetVersion` with a fixed
guest version (6.2, build 9200), records the runtime's writes to global variables, and follows the
direct call into heap initialization. It prints the writes and registers just before
`KERNEL32.dll!HeapCreate`. The playable build above uses the original x86 C runtime for startup.
Keep generated code and binaries local.

See the [archived design notes](ja/DESIGN.md) in Japanese.
