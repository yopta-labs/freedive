# Linux Wayland and X11 Guide

> Справка адаптирована из [DeskDive](https://github.com/lymvista/DeskDive/tree/0baa3fe55e14b1707b11973ef3cca96ea41c6b5a/docs). Актуальная установка и проверенные возможности FreeDive описаны в [README](../README.md).

On Linux, FreeDive detects your display server automatically and verifies that it answers, so a Wayland desktop that also exposes XWayland is recognized accurately. Run `freedive doctor --json` to inspect the active backend and fix commands.

## Сборка с поддержкой Wayland

Соберите программу из исходного кода с параметром `--features wayland`.

```sh
cargo install --locked --features wayland --git https://github.com/yopta-labs/freedive
```

If you build with `--no-default-features` (without `tray` or `wayland`), zero `zbus` / D-Bus crates are linked in.

## Session selection

In ambiguous cases (such as nested compositors), an interactive terminal asks once and remembers your choice. In non-interactive contexts (pipes or `freedive mcp`), FreeDive follows the declared session automatically.

```sh
freedive run --session wayland                  # choose explicitly (also: --session x11)
FREEDIVE_SESSION=x11 freedive run               # override from environment
freedive run --forget-session                   # clear a remembered choice
freedive mcp --print-config --session wayland   # keep --session in the printed MCP command
```

## Compositor matrix from DeskDive

Ниже приведены результаты авторов DeskDive для сеансов с `--session wayland`. Проверку FreeDive в этих окружениях ещё предстоит провести.

| Compositor | Screen capture & HUD | `daemon status --json` highlights | Honest boundary |
| --- | --- | --- | --- |
| **KDE Plasma (KWin 5.27.11)** | `org.kde.KWin.ScreenShot2` (`spectacle` fallback); `wlr-layer-shell` Pill/Popover and `StatusNotifierWatcher` tray | `protocol_version: 2`, `hud_visible: true`, `confirmation_available: false`, `hold: "free"` | Input injection `ok: false` (capture-only); Stage 3 actuation and Stage 4 trusted confirmation stay gated |
| **Sway 1.10.1 (wlroots)** | `grim` capture (`HEADLESS-1`); `wlr-layer-shell` Pill rendered cleanly below the top bar | `hud_visible: true`, `confirmation_available: false`, clean foreground `daemon run` stop | Capture-only; Alpine container required host `/usr/share/fonts` for `cosmic-text` |
| **GNOME Shell 46.0** | `xdg-desktop-portal` ScreenCast (opened lazily when capture is requested) | `protocol_version: 2`, `hud_visible: false`, `confirmation_available: false` | No `wlr-layer-shell` overlay on GNOME; input injection `ok: false`; Frame Tap sharing is not available when `hud_visible` is `false` |
| **Hyprland (wlroots)** | `grim` with `hyprctl` output geometry and focused-window metadata (observation only) | `wlr-layer-shell` | Nested llvmpipe container lacks a usable output; physical-GPU reports welcome |

On Linux without `ffmpeg` on `PATH`, `freedive record start --json` returns `error: "no_ffmpeg"` with an explicit install hint.

## App-exclusion coverage, AT-SPI2, and Hold disclosure

- On X11 and Wayland, optional semantic snapshots (`snapshot` and `focused_entry`) use an in-process bounded async `zbus` AT-SPI2 client (compiled out under `--no-default-features`).
- `[privacy] excluded_apps` checks native window/application identity before reading semantic trees or publishing observations. Windows whose identity cannot be verified fail closed when exclusion coverage is required.
- Wayland reports Hold and clean-exclusion capabilities honestly per compositor, refusing gestures or frame sharing whenever exclusion or hold-release safety cannot be proven.

## Opt-in ScreenCast restore token and evdev monitoring

- `[control] wayland_restore_token = true` (default `false`) stores only the ScreenCast selection token in private user storage so repeated captures can skip re-selecting the screen. Turning it off performs zero token file I/O. Restoring a selection grants zero input or approval authority.
- `[control] wayland_monitor = true` (default `false`) enables opt-in read-only evdev monitoring for physical interruption detection and deduplication. Without verified hardware `/dev/input/event*` monitoring on a live native compositor, Wayland stays strictly capture-only.

## KDE Plasma registration

Run `freedive register` once (or `freedive register --overwrite` to update an existing entry while keeping unrelated keys) so KWin authorizes `ScreenShot2` in `~/.local/share/applications/freedive.desktop`. `freedive doctor` checks whether the entry is present without modifying it.

## Stage 3 and Stage 4 gating on native Wayland

Stage 3 native input actuation and Stage 4 trusted confirmation cards remain strictly gated behind independent per-compositor hardware proof (including physical `evdev` `t2 - t0 <= 100 ms` takeover latency). Container tests carry no `/dev/input/event*` devices, so native Wayland stays capture-only by default. On Wayland desktops exposing XWayland, `--session x11` provides full interactive confirmation and AT-SPI2 semantic reads (with live sampled window identity checks). Always pass `--session wayland` explicitly when testing native Wayland behavior, because automatic detection can select X11 when both are reachable.

Note: on Hide-only X11 environments without a compositor, `frame_tap` availability may differ between capability status and the native non-Hide exclusion check performed by the live sharing path.
