# phantom_menace_re

Play the Japanese PC edition of *Star Wars: Episode I – The Phantom Menace* (1999)
on Windows 11 directly from your own ISO. The game is not included.

## How to play

1. Download the [latest Windows release](https://github.com/SARDONYX-sard/phantom_menace_re/releases/latest)
   and extract the ZIP to a writable folder.
2. Run `phantom_menace_re.exe` and select your disc image with **Open ISO…**.
3. Press **Play** if the game doesn't start automatically.

The executable is unsigned, so Windows may show a warning. Saves, settings and logs
live in `pmre_data` beside the executable. English is built in. Keep `locales/ja.json`
for the Japanese interface.

## Features

- 60 fps, up to 12× internal resolution and high-resolution subtitles
- Modern twin-stick controls, configurable keyboard bindings and controller presets
- Remote play, game text translation and a built-in cheat menu

Press **Ctrl+Alt** to release the mouse. Use the status bar to adjust volume,
frame rate, scaling and cheats.

[Player guide](docs/play.md) · [Development guide](docs/develop.md)

## Credits

The 60 fps mode follows the analysis of the English version by
[OpenPhantom](https://github.com/OpenPhantom/OpenPhantom) (MIT). For the English version, use that project.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option. This covers
the code of this repository only, not the game.

This is an unofficial fan project. It is not affiliated with or endorsed by Lucasfilm or LucasArts. *Star Wars* and
related names are trademarks of their owners.
