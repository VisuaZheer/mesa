# Mesa Light

Mesa Light is an unofficial fork of [Mesa by biantsh](https://github.com/biantsh/mesa).
Thanks to biantsh for building Mesa and sharing it under the MIT License.
The fork uses less memory while it waits in the background by loading models and windows as needed.

## Let AI agents use your index
`seek` lets AI agents such as Claude Code, Codex and Cursor find your files through Mesa's index, with few tokens.
People keep using Mesa's window. The [seek guide](docs/seek.md) shows how to give it to your agent.

## What we measured

We measured on one Windows 11 PC with a 12 GB NVIDIA graphics card while the PC was busy with other work.

| State | Original Mesa | Mesa Light |
| --- | --- | --- |
| Idle in the background | 2.0 GB RAM (2.9 GB peak), 1.2 GB video memory, 11 processes, 176 s of CPU time over 56 s | 10 MB RAM, no video memory, 1 process, 1 s of CPU time over 44 s |
| Window open | Not measured separately | 170 to 270 MB RAM, 35 to 60 MB video memory |
| Just after a search | Not measured separately | About 600 MB RAM, back to the window-open range in 2 minutes |
| Indexing | 2.0 GB RAM (3.0 GB peak, 4.8 GB on the first run), 1.1 to 1.6 GB video memory | 2.0 to 2.2 GB RAM, 1.2 GB video memory while indexing |

Indexing itself still uses about as much memory as in original Mesa.
After indexing pictures, about 230 MB stayed in use until Mesa restarted.
The first search after a rest took about 5 seconds while the model loaded. Later searches took 1 to 3 seconds.

## How indexing works

At startup, automatic indexing waits. It starts after at least five minutes without keyboard or mouse input, when there is enough memory, processor and graphics load are low, video decoding is low, and the PC is plugged in.
It pauses when you return or when other work keeps the PC busy.
Automatic indexing runs without a notification.

Right-click the tray icon to see the status, choose **Index Now** or **Pause Indexing**, or toggle **Index Automatically When the PC Is Free**.
A pause is remembered across restarts.
Adding a folder from the window normally starts indexing that folder right away.

Set `MESA_FREE_AFTER_SECONDS` before starting Mesa to change the idle wait in seconds.
A value of `0` skips the idle and load checks for automatic indexing. This is useful for testing.

## Install or go back

Download the Windows installer from the [Mesa Light releases page](https://github.com/VisuaZheer/mesa/releases).
The installer replaces official Mesa and uses the same index. If the index matters to you, back up `%APPDATA%/com.mesa.desktop` first.
The Windows installer is unsigned, so SmartScreen may warn you.
To go back, run the [official Mesa installer](https://github.com/biantsh/mesa/releases).

Windows is the tested platform. The fork has no macOS or Linux builds or tests.

## Updates

The fork checks for official Mesa releases daily. Each new one is merged, tested and built before the app offers it.
If a merge conflicts, an issue is opened and the update waits until the conflict is fixed.
If an update stops with "Failed to kill Mesa", close that window and start the update again. Installers from `0.1.3-light.3` on avoid this.

## Build from source

On Windows, install Node.js 24, Rust 1.96 or later, CMake, Visual Studio Build Tools with C++ support, and the Vulkan SDK.
Clone the fork, then build the Windows installer from the `light` branch.

```sh
git clone --branch light https://github.com/VisuaZheer/mesa.git
cd mesa/app
npm ci
npm run tauri build
```

The build command prepares the runtime and builds the app. To build only the runtime, run `npm run build:runtime` from `app`.

## Licence and issues

Mesa Light is released under the [MIT License](LICENSE).
Please report problems with the Light changes in the [issue tracker for this fork](https://github.com/VisuaZheer/mesa/issues), not to the original author.
