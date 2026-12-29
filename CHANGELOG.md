# Changelog

## Unreleased

- Connect Ask AI to MCP servers: make profiles, add servers by hand or import them from Claude Code, Cursor and Command Code. Keys stay in Windows Credential Manager.
- Choose what Ask AI may do: read files, use the web, edit files, run commands. Everything is off by default.
- Settings can install Cursor CLI or Command Code and start the sign-in, after you confirm.
- Ask AI lets you pick the model of Claude Code, Codex, Cursor and Command Code.
- Ask AI can use Cursor and Command Code. Pick one in Settings > AI and GitHub.

## 0.1.4 (2026-12-29)

- Pilune now hides the Windows taskbar on every display even when another app holds the screen edge, and retries after a slow login or update.
- Overview now offers to hide the Windows taskbar when it is visible.
- Alt+Tab has three styles, previews, icons or a list, with size, dimming, titles and key hints in Settings > Shortcuts.
- Alt+Tab previews adapt to the screen, unselected windows stay clear, and each window has one title line.
- Adjust the bar background opacity for every material, down to a fully transparent bar.
- Set app icon spacing from 6 to 18 px in Settings > Bar.
- Drag apps between More apps and the bar, and reorder icons with a quick drop.
- Shortcuts in elevated apps respond to quick second presses and no longer repeat or type into a panel when held. If you use the administrator helper, turn it off and on once to update it.
- Turning off or uninstalling the administrator helper keeps its shared file for other users.
- The digits of the PC cluster no longer overlap when a value crosses 10%.
- The PC cluster can show how busy the disk is, next to CPU, GPU and RAM.
- Colors and the wallpaper button follow Wallpaper Engine when it draws your desktop.
- Downloads and moving files to another drive work again in builds made with Rust 1.96.
- Press and hold a notification, or choose Select, to pick several and mark them read or delete them. It works on the Notifications page and in the Messages card, which also got Read all.
- The Messages widget counts unread messages only.
- Startup apps whose shortcut or Store package cannot be read are no longer called missing.
- Turning a volume knob handled by keyboard software no longer shows the Windows volume bar next to the one from Pilune.
- Pilune is available in Turkish.
- App icons are sharp at 125% scaling, on high-DPI displays and in Alt+Tab.
- The Wi-Fi tile opens its page when Windows is connected but the state of the Wi-Fi switch cannot be read.
- AI usage can include Cursor and Command Code. Both are off until you turn them on in Settings > AI and GitHub, because Pilune then reads the sign-in file of that app.

## 0.1.3 (2026-12-28)

- The scrollbar of a long card, such as Messages, no longer runs over the text.
- Clicks in empty space around the bar and pill now reach the app underneath, including after the bar hides.
- New notifications expand the pill to two lines and leave an unread dot until you view them.
- Browser music now retries late artwork and uses a music note instead of a browser logo or the previous song’s cover.
- Arrange tiles keeps the last rows visible when a scrolled list gets shorter.
- Dragging a tile during rearrangement now picks up the tile under the pointer at mouse-down.
- The Outside pill scrollbar no longer covers the right edge of draggable tiles.
- Overview and About now show the current version, automatic update status, last check and update action.
- Update checks remember GitHub responses and rate-limit waits across restarts.
- A failed download no longer discards an earlier verified installer.
- Pilune now hides the Windows taskbar on secondary displays too when Windows places it at the top.
- Bar widgets appear only once, even when the right-hand list repeats the default apps widget.
- Widgets that switch sides no longer slide through the center pill.

## 0.1.2 (2026-12-28)

- The bar starts simple: Start, your apps and the status icons. Projects, PC usage, AI usage, GitHub and the wallpaper button are still in Settings > Bar > Widgets. If you never changed the old layout, you get the simple one too.
- The main panel starts with everyday tiles only. The coding ones are in Settings > Pill and notch.
- Clicking the input language on the bar switches it in every app, including Japanese and other input methods, and the label no longer lags one language behind.
- Moving the bar to the bottom gives the space at the top back even when something else still sits at the bottom, and space left behind by a bar that is gone is cleaned up.
- Settings opens on an Overview page: click a part of the miniature screen, or pick what you want to change, to go straight to its settings.
- Everything about the bar is on one page, split into Style and Widgets. Theme and text keeps only colors, text size, language and motion.
- Every settings page says in one line what it covers.

## 0.1.1 (2026-12-28)

- Settings has a Pill and notch page with the shape, position and hiding options first. Open it from the side list, by right-clicking the pill, by clicking the pill in the bar layout, or by searching for "notch".
- Bar position and language are no longer hidden under Advanced.
- Start shows the login name for accounts without a display name, and right-clicking the Windows button opens Pilune settings.
- The bar survives a moment without any display, such as locking a remote session.
- Startup apps on blocked or unreachable paths are no longer called missing, and missing air quality is no longer shown as good.
- Wi-Fi now explains blocked location access and links to Windows settings.
- Settings > About can copy system details and recent error codes for a bug report without sending anything.
- Game controllers show their battery: Xbox (four levels, or a percentage over Bluetooth), DualSense, DualShock 4, Switch Pro and Joy-Con.
- Device batteries can read standard HID reports and more Logitech peripherals, distinguish full from charging, and copy HID details for troubleshooting.
- The space of a bar or pill moved to the other edge is released again.
- The Sleep button works on PCs with Modern Standby, and the power buttons stay in place while asking to confirm.
- A bolt marks mice, keyboards and headphones that are charging.
- Vietnamese typing apps keep their own tray icon, and a newly installed one appears on the bar by itself.

## 0.1.0 (2026-12-28)

First version.

- Bar with app icons, window previews, its own system tray and 48 widgets, on every monitor. Drag items to reorder them, and right-click empty space for the quick menu.
- Pill with clock, music, timers, downloads, agents and the main panel. Scroll or drag between pages, and build your own.
- Windows notifications on the pill, with replies and app actions.
- Lyrics that light up word by word, and optional animated covers.
- Start with search, calculator and commands, Alt+Tab, window layouts and Control Center with Wi-Fi, Bluetooth, sound, displays and batteries.
- Clipboard history, screenshots with text recognition, a file shelf, file sorting and downloads.
- Focus sessions, calendar with meeting links, mail, subscriptions and a teleprompter.
- Task manager and cleanup tools.
- Coding agents, AI usage limits, dev ports, Docker, Git, GitHub, a drop-down terminal and AI chat.
- 29 plugins, 1,276 gallery themes and wallpapers for each display.
- English and Vietnamese.
- An installer that needs no administrator rights, updates from GitHub Releases checked by SHA-256, and an optional administrator helper.
