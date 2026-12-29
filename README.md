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
- **Text** controls the size and font of game text. High-resolution subtitles and dialogue choices use the selected Windows font at display resolution, with the selected answer in gold. A preview shows the font in Settings. The Japanese UI font supplies missing glyphs. Remote play uses the original text renderer so the video stream includes dialogue.
- **Input**: mouse and game controllers (Ctrl+Alt releases the mouse)
- **Presets** in Settings → Controls save both layouts, camera sensitivity and vertical inversion. Enter a name and click **Save**. Choose a name under **Saved** and click **Load** to apply it. Editing a loaded layout leaves the preset unchanged until you choose **Overwrite**.
- **Controller recording** lets you click the binding beside an action, hold one or more buttons together and release to save. Use **+** for another binding, right-click to clear one or press Esc to cancel. Each action supports multiple individual buttons and one chord. The D-pad is bindable during play. Menus keep their navigation controls.
- **Settings → Controls** overrides gameplay bindings by default. Switch it off to use the game's own keyboard and controller settings. On the Keyboard tab, click a binding and press the replacement key. Assigning a key already in use swaps the two bindings. On the Controller tab, press a button to highlight its row, remap any of the 12 buttons including R3, adjust camera sensitivity or invert vertical look. The left stick moves relative to the camera, the right stick orbits, and R3 or Q toggles target lock.
- **Translation**: export the game's text, edit `translation.json`, and it replaces the lines at the next start
- **Remote play**: play from another PC over an encrypted connection. The guest can control the game, so give the
  session key only to people you trust
- **Cheats**: toggle God mode or Infinite jump in Settings, or press Backspace in play,
  enter `god` or `infjump`, and press Enter. God mode restores HP to 100 and protects
  against damage and fatal falls. Scripted mission failures still apply.
  With Infinite jump, press jump again in midair to gain height. Use left or right
  alone to strafe, or hold forward or backward to steer normally. Both cheats
  prevent hard landings.
  Use ↑ and ↓ in the input box to recall the last 16 entries or return to your draft.
  Use `noclip` or select **Air noclip** to enable Infinite jump and pass through walls
  while airborne. Clear the wall before landing. Turn off Air noclip to keep jumping
  with normal collisions, or disable Infinite jump to turn both off.
  The switches are restored at startup. Command history lasts for the current session.
  Use `giveall` to refill the current character's weapons, ammunition and all 34 inventory items.
  `allweapons` and `allitems` refill them separately. All three commands are repeatable
  and leave the original cheat allowance intact. Lightsabers are restricted to Jedi.
  Ammunition refills to 9,999. Press Esc and use Page Up / Page Down (LB / RB with modern controls)
  to browse the item and weapon pages. Quest items can change
  story progression, so consider using a separate save slot.
- **Status bar**: press Ctrl+Alt to release the mouse. Click a control at the bottom to
  adjust volume, mute, switch between 30 and 60 fps, or change texture scaling.
  The cheat menu also submits built-in game codes during play. Their original limits apply.
- **Internal resolution**: choose 1×–12×. At 640 × 480, 12× renders at 7680 × 5760.
  If GPU limits require a lower scale, the bar shows the actual scale first and the requested scale second.
- **Texture scaling**: under Settings → Display, choose Scale2x for pixel art or
  Lanczos3 (2×–12×) via [pic-scale](https://github.com/awxkee/pic-scale) for smoother
  textures. These filters enlarge textures
  up to 512 × 512 on upload. Internal resolution and window scaling are separate.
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

The archived x64 design experiment is in [docs/ja/DESIGN.md](docs/ja/DESIGN.md) (in Japanese).

## Build

On Windows, with [Rust](https://rustup.rs/) and the Visual Studio C++ build tools:

```sh
# Portable x86 release
cargo release

cargo test --workspace
```

Start with Lanczos3 at 2×. A 512 × 512 RGBA texture uses 144 MiB at 12× because
texture memory grows with the square of the factor. Filtering runs when a texture changes,
and subsequent draws reuse the uploaded result.

`cargo xtask` lists the analysis tasks. They read the disc image named in `test_games.json`; copy
`test_games.example.json` to start.

### Play the x86 build

Build on Windows with the i686 MSVC target.

```sh
cargo release
./target/release/phantom_menace_re.exe
```

The executable runs on its own with English as the default interface language. For Japanese, keep `locales/ja.json` next to the executable. Open **How to use cheats** in Settings or the status bar cheat menu for instructions.
Settings and saves stay in `pmre_data` beside the executable. Put custom interface translations in `locales`. Keep the nested keys and translate only the values. The build generates a Rust enum from `crates/pmre_loader32/locales/en.json`. Tests check that the external Japanese file has matching keys and placeholders. The game dialogue files use their own IDs.

The original WMAIN.EXE and its DLLs use 32-bit pointers and callbacks. The Rust driver runs
in that same x86 process, so the campaign, timers, renderer and input can share game state
without a second executable or interprocess communication. The driver verifies the Japanese
executable before using its function addresses. Rust allocations use mimalloc.

`cargo release` copies the executable to `target/release`. To also install it locally,
set the top-level `release_dir` in `test_games.json` to an absolute directory.
Omit the field or leave it `null` to skip the extra copy. Use
`cargo install-bin <DIR> --release --locked` to choose another destination.

To test with a local ISO, run the following commands in Git Bash. The first run populates
the font cache. Repeat the last command for consistent input timing. The log in `out/verify/test64/logs/loader32.log`
should show `engine: LoadLevel`, increasing frame numbers and a progressing game clock. The script
captures the GPU window in `out/verify`. Adjust the timings on slower machines.

```sh
mkdir -p out/verify
iso="path/to/game.iso"
printf '%s\n' '4 key ESC' '6 key ESC' '8 key ESC' '10 key RETURN' '13 key RETURN' '16 key RETURN' > out/verify/start.script
cp out/verify/start.script out/verify/play.script
printf '%s\n' '92 gui out/verify/live92.png' '94 key UP 2600' '97 gui out/verify/live97.png' \
  '98 key LEFT 600' '99 key UP 1800' '101 gui out/verify/live101.png' '105 key SPACE' \
  '107 gui out/verify/live107.png' '110 quit' >> out/verify/play.script
./target/release/phantom_menace_re.exe --iso "$iso" --hidden --data out/verify/test64 --script out/verify/play.script
```

For diagnostics, add `--features heap-profile,remote-smoke` to the install command.
The heap log reports requested bytes and allocation calls (including reallocations) across Rust
threads in the game process every five seconds. It excludes game CRT and driver allocations.
In a hidden scripted run, the remote test connects a separate guest over localhost at 80 seconds
of game time. It waits for a playable frame and sends rightward motion for about a second.
To capture the turn without keyboard movement, reuse the startup sequence above.

```sh
cp out/verify/start.script out/verify/mouse.script
printf '%s\n' '92 gui out/verify/remote92.png' '94 gui out/verify/remote94.png' \
  '96 gui out/verify/remote96.png' '103 quit' >> out/verify/mouse.script
./target/release/phantom_menace_re.exe --iso "$iso" --hidden --data out/verify/test64 --script out/verify/mouse.script
```

### Archived standalone x64 startup experiment

This separate experiment is outside the game build. The static recompilation experiment reads the startup blocks of `WMAIN.EXE` from the Japanese ISO.
It emits Rust, which the host compiler builds into a standalone x64 program. Run from the workspace root:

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

## Credits

The 60 fps mode follows the analysis of the English version by
[OpenPhantom](https://github.com/OpenPhantom/OpenPhantom) (MIT). For the English version, use that project.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option. This covers
the code of this repository only, not the game.

This is an unofficial fan project. It is not affiliated with or endorsed by Lucasfilm or LucasArts. *Star Wars* and
related names are trademarks of their owners.
