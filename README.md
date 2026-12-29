<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/saycut-logo-dark.svg">
    <img src="assets/saycut-logo-light.svg" alt="Saycut" width="260">
  </picture>
</p>

<p align="center">Edit a video by typing what you want.</p>

<p align="center"><img src="docs/saycut.gif" alt="Typing “make it vertical”, then “cut the first 5 seconds and make it black and white”, and watching the video change at once" width="820"></p>

Drop in a video. Type `cut the first 5 seconds`, `make it vertical` or `under 10 MB` and press Enter. The preview
changes at once. Ctrl+S saves a new file next to the original, which is never touched.

Everything happens on your computer. There is no account and no upload, and Saycut never goes online.

## Install

Windows 10 or 11, 64-bit. Get `Saycut-<version>-setup.exe` from the releases. It needs no administrator, puts
`saycut` on your PATH, and asks which language model to download:

| | Size | Understands |
|---|---|---|
| **Small** (recommended) | 85 MB | 95 of 101 test requests |
| Medium, 8-bit | 123 MB | the same |
| Large, 16-bit | 231 MB | the same, but takes about twice as long |

That download is the only one. To change models later, run the installer again.

There is also a zip, without a model. Unpack it, then put a `.gguf` file from
[the model's page](https://huggingface.co/ahmedashraaff/saycut-270m/tree/main) next to `saycut.exe`.

## What it understands

Trim, cut out or keep a part, vertical, square and other shapes, resize, turn, reverse, fade, speed, volume, mute,
black and white, a size limit, GIF and MP3. Each edit shows as a chip: click it to change it, or remove it. You can
also drag the ends of the filmstrip and the crop.

| Key | |
|---|---|
| Ctrl+O, Ctrl+S | open, save |
| Ctrl+Z, Ctrl+Shift+Z | undo, redo |
| Space, J K L | play and pause, backwards, stop, forwards |
| ← → | one frame |

## From the command line

```
saycut holiday.mp4 "cut the first 5 seconds and mute it"
saycut holiday.mp4 "make it vertical" -o reel.mp4 --json
```

A name that is taken gets a number. Nothing is ever overwritten.

## From an AI agent

`saycut mcp` is an MCP server with four tools: `inspect`, `look`, `edit` and `open_in_app`. It can only open files in
the folders you name.

```
claude mcp add saycut -- saycut mcp --allow C:\Videos
```

## Speed

Ryzen 5 7600, RX 9070, Windows 11, 1080p at 30 fps unless it says otherwise. Each is the middle of three runs on
29 December 2026, or of two for 4K60. The first run, right after building, was slower to start: 2.9 s to the window and
227 ms to the first frame. Memory was cut just before, from 601 to 363 MB with a video and the model open, and from 632
to 423 MB after playing. With 4K60 the same two are now 577 and 665 MB. Exports read a shorter video than in
earlier tables, so compare those with care: the version before the memory work was no faster on it.

| | Measured | Goal |
|---|---|---|
| Launch to window | 262 ms | under 300 ms |
| Open to first frame | 130 ms | under 150 ms |
| Enter to edit visible | 96 ms | under 200 ms |
| Seek to a frame | 34 ms | under 50 ms |
| First seek after 10 s of rest | **105 ms** | under 50 ms |
| Dropped frames in 60 s of 4K60 | 0 of 3594 | 0 |
| Export with the graphics card | 16.1x real time | at least 8x |
| Export by copying, for cuts on keyframes | 341 MB/s | as fast as the disk |
| Memory with a video and the model open | **363 MB** | under 350 MB |
| Memory after playing | **423 MB** | under 350 MB |
| Memory after 10 s of rest | 300 MB | under 350 MB |
| Reading a video's details | 67 ms | under 100 ms |
| Agent server start | 16 ms | under 100 ms |
| Download, with the small model | 95 MB | under 130 MB |

Bold misses its goal. The download wasn't measured again. With AMD's driver on this computer, any open window drawn by
the graphics card, even an empty one, also keeps one processor core busy.

Run it on your own computer with `saycut bench <video>`.

## Build

Windows, with Rust, the Visual Studio C++ build tools, CMake and LLVM.

1. Build FFmpeg into `vendor/ffmpeg` with `scripts/ffmpeg.sh`, then run `scripts/import-libs.ps1`.
2. Put [`saycut-270m-Q4_K_M.gguf`](https://huggingface.co/ahmedashraaff/saycut-270m) in `models`.
3. `cargo build --release`, and `scripts/package.ps1` for the zip and the installer.

`.github/workflows/windows.yml` does exactly this on every push to `main`.

## Licence

Saycut is MIT. It comes with FFmpeg under the LGPL, and the Inter typeface under the OFL. The language model is
provided under and subject to the [Gemma Terms of Use](https://ai.google.dev/gemma/terms). The `licenses` folder of
the download has all of them.
