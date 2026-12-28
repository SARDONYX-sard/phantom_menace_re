# phantom_menace_re

Play the Japanese Windows PC version of *Star Wars: Episode I – The Phantom Menace* (1999) on Windows 11, straight from
its disc image. Nothing is installed.

**The game is not included.** You need a disc image (`.iso`) of your own copy. Only the Japanese PC version is
supported; other versions are untested.

## How to play

1. Download `phantom_menace_re-windows-x86.zip` from the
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
- **Cheats**: the known codes are listed in `cheats.txt` (in Japanese)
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
# Builds the program into a directory, with the files that ship beside it
cargo install-bin <DIR> --release

cargo test --workspace
```

`cargo xtask` lists the analysis tasks. They read the disc image named in `test_games.json`; copy
`test_games.example.json` to start.

## Credits

The 60 fps mode follows the analysis of the English version by
[OpenPhantom](https://github.com/OpenPhantom/OpenPhantom) (MIT). For the English version, use that project.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option. This covers
the code of this repository only, not the game.

This is an unofficial fan project. It is not affiliated with or endorsed by Lucasfilm or LucasArts. *Star Wars* and
related names are trademarks of their owners.
