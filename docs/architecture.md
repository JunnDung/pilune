# How Pilune fits together

```mermaid
flowchart LR
  W[Windows: windows, tray, media, audio, network] --> P[platform]
  P -- Event --> S[shell queue]
  U[Clicks, keys, drags] -- Action --> S
  S -- Msg --> C["core: App::on"]
  C -- Effect --> S
  S -- Effect --> P
  C -- state --> V[app::view]
  V -- nodes --> UI[ui: layout, paint, composition]
```

| Crate | What it does | Start reading at |
|---|---|---|
| `core` | State, settings, search and widget logic. Never calls Windows. | `src/app.rs`, `src/msg.rs` |
| `platform` | Reads Windows, runs workers, talks to services, stores data. | `src/apps.rs`, `src/tray.rs` |
| `ui` | Node tree, layout, Direct2D painting, windows and animation. | `src/node.rs`, `src/win.rs` |
| `app` | Turns state into nodes and runs the event loop. | `src/view/`, `src/frames.rs`, `src/shell.rs` |
| `clean` | Small separate executable for work that needs administrator rights. | `src/main.rs` |
| `setup` | The installer. | `src/main.rs` |

## One click, end to end

1. `ui` finds the node under the pointer and returns the `Action` attached to it.
2. `shell` wraps it as `Msg::Do(monitor, action)` and calls `App::on(now, msg)`.
3. `App::on` changes state and returns a list of `Effect`s. It does no I/O.
4. `shell` draws the new state, then performs the effects. Slow work goes to a worker, which answers with an `Event`.

`core` is testable without a desktop because of step 3. Most behavior is covered by ordinary unit tests.

## Rules that keep it light

- Nothing polls while hidden. Sources run only while something on screen shows them.
- Unchanged data must not wake the UI. Compare before emitting an event.
- Give nodes stable keys, otherwise a refresh animates or flickers.
- Drop surfaces and caches when a panel closes.

## App attention, overlays and progress

Pilune tracks window attention through shell flash and activation events in
`platform/src/apps.rs`. The bar renders that flag. A redraw refreshes window
metadata. These events carry neither an overlay icon nor a progress value.

Windows gives the calling app [ITaskbarList3](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-itaskbarlist3)
to [set an overlay](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-itaskbarlist3-setoverlayicon)
or [update progress](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-itaskbarlist3-setprogressvalue).
The taskbar copies the overlay. `TaskbarButtonCreated` tells the owner when it
can set these values again. Neither this message nor `TaskbarCreated` provides
another app's values, and the documented interface exposes no getter or change
subscription for those calls.

One value is read all the same: the unread number of chat apps. Windows sends
these calls to the window in the `TaskbandHWND` property of the first
`Shell_TrayWnd`, which belongs to Pilune. `platform/src/tray/band.rs` puts a
hidden window there. It reads the text that apps pass with their overlay, such
as `3` or `99+`, and hands every message on to Explorer unchanged. The message
numbers are not documented. If Windows changes them, the number is missing and
the bar counts notifications instead.

An app keeps the window it found with its first call for as long as that window
exists. An app that made this call before Pilune was running therefore reports
to Explorer until it is started again.

Overlay pictures without a number and progress are left out. Inspecting hidden
Explorer controls would depend on their implementation and would not guarantee
the original per-window data.

## Names and comments

Files, code, configuration keys and commit messages use English. Many comments are still in Vietnamese; write new ones in English.
