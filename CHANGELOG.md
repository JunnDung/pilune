# Changelog

## Unreleased

- Pilune has its own workspaces. The bar shows them, with the apps in each one, instead of the app icons. Alt+1…9 switches, Alt+Shift+1…9 takes the window along and Alt+D goes back. While GlazeWM runs, the bar shows its workspaces instead. Turn it on in Settings > Workspaces.
- The windows of a workspace can share the screen instead of covering each other. Each window can also float or fill the screen, and the mouse or the keys move, resize and swap tiles. The window in use can have a colored border, with its color and width in Settings > Workspaces > Window borders, and Alt+Shift+O numbers the workspaces in use from 1 again. The rules and keys follow GlazeWM. Turn it on in Settings > Workspaces > Tiling.
- Windows in the workspaces can be a little see-through, have square or round corners, or go without a title bar. The mouse pointer can go along when a key takes you to another display or window, and the keyboard can follow the mouse. All of it is off at first, in Settings > Workspaces > Tiling.
- With workspaces on the primary display only, a window that you move to another display or open there fills it once, like a single tile. After that it is yours to move.
- The border of the window in use also goes around dialogs and around Pilune's own Settings window.
- A window that you drag between displays no longer flickers. It takes its new place when you let go of it.
- Windows that do not get as small as their tiles are stacked on top of each other instead of covering each other or leaving the screen.
- Settings > Workspaces can leave the workspaces off the bars of the other displays, which then show the app icons.
- A link that opens in a browser on another workspace takes you to that workspace.
- The bar and the pill come back on top by themselves when an app window gets above them.
- A window that opens from a link or another app comes to the front at once instead of flashing behind the others.
- An icon after the workspaces shows whether new and dragged windows go side by side or below each other. A click changes it, like Alt+V, and each workspace keeps its direction until you change it.
- Workspaces can have names, stay on the bar while they are empty and open on a display of your choice. Set this in Settings > Workspaces > Single workspaces.
- Pick a widget in Settings > Bar widgets to see its own settings right there.
- You can set your own keys for windows and workspaces, also ones that start a program, with the commands GlazeWM uses. Settings > Workspaces > GlazeWM takes over its settings file and lists what Pilune does not have.
- An app can always float, be left alone or open in a chosen workspace. Set this in Settings > Workspaces > Rules for new windows.
- Workspaces return to a display when it is plugged in again. Alt+Shift+A, F, D and S take a workspace to the display on the left, right, above or below, and each bar can list only the workspaces of its display.
- Alt+Tab can stay within the workspace in use. Turn it on in Settings > Window switcher.
- The date stays beside the time on the bar. It no longer comes and goes with what the pill shows.
- Notifications can wait behind an icon on the bar. New ones still show on the pill for a few seconds first, or not at all if you prefer. Turn it on in Settings > Notifications.
- Settings > Position and hiding has sliders for how round the floating clusters and the pill are, and for the gap to the left and right screen edges.
- The main panel has the buttons of the pill's right-click menu, and a right-click on the panel opens that menu.
- The workspaces are a widget of their own in Settings > Bar widgets, so they can go before or after any other and stand beside the app icons.
- The bar has four places for widgets: both screen edges and both sides of the pill. Drag a widget there on the bar or in Settings > Bar widgets, where the preview now matches the bar.
- Plugins you installed show up in the widget gallery.
- An old reminder no longer pops up again each time Pilune starts.

## 0.1.8 (2026-12-31)

- App icons are no longer cut in half after moving the bar from the top or bottom to a side.
- Pill pages slide over one background without a dark seam between pages.
- Lyrics hold their place when the player keeps reporting a stalled position during buffering.
- Hover highlights follow the rounded ends of the tray and other button groups.
- Alt+Tab glides between windows and keeps up with rapid key presses.
- The volume indicator shows all three digits at 100%.
- A transparent bar keeps one text color on wallpapers of medium brightness instead of mixing black and white.
- Changing the interface size or display scale no longer leaves buttons out of place and unclickable.
- Pinned apps in Start can be grouped into folders: drop one icon on another, or use the right-click menu or Ctrl+P.
- Keep an app window in a page of the pill: add an app page in Settings > Pill > Arrange tiles.
- The Settings window can be resized and maximized, and remembers its size and place.
- The Win+X menu has Sleep, Hibernate, Sign out, Restart and Shut down. The last three ask first.
- Control Center has a mobile hotspot tile with the network name and password, and a mobile data tile on PCs with a 4G or 5G modem.
- Copying the same image, files or text again moves the existing clipboard item to the top, even when apps store it differently.
- Tracks longer than an hour no longer show a false LRCLIB connection error, and their lyrics can still be found.
- Lyrics load on metered connections such as a phone hotspot, and are searched again when the internet comes back.
- Pilune wakes up far less often while the app in front plays a video or animates.
- Battery percentage follows every change Windows reports instead of lagging behind.

## 0.1.7 (2026-12-30)

- AI usage finds newly installed command-line tools and skips desktop app shortcuts.
- AI usage now checks each missing tool directly when T3 Code returns partial or unusable limits.
- Mail accounts can now set the IMAP server, port, sign-in name and security (SSL/TLS, STARTTLS or no encryption) manually.
- Invalid settings no longer expose rejected values in the log.
- Status icons on compact bars no longer share overlapping hover areas.
- Orbit joins the built-in themes: a midnight blue background with mint accents.
- Lyrics keep their place across delayed seek updates and avoid counting playback twice on stale timestamps.
- Before returning to 0.1.6, restore your previous settings or remove `music.lyrics_script`, `calendar.jalali` and `screenshot.include_settings` from the TOML file.
- Lyrics stay in sync when you seek or change playback speed.
- Launch Pilune again to open Settings on the current page. If the interface is stuck, Windows can show its taskbar again.
- Pressing Alt+Tab rapidly keeps the Pilune switcher open even if Windows blocks a simulated keypress.
- Wheel scrolling on the home panel and calendar now settles with a spring.
- Keyboard layouts sharing a language now have distinct badges such as EN and EN2.
- Status icons light up separately and tooltips stay on screen as the Dock moves.
- Long device names wrap in Control Center and appear on hover.
- The hover light on bar items follows their round shape instead of showing a rectangle.
- Screenshots now let you select words or lines of recognized text and scan QR codes.
- Older Claude Code versions now launch the hook relay even when they ignore command arguments.
- Codex hooks now work in both PowerShell and cmd.exe, including installation paths with spaces or Unicode.
- Idle bars stop polling hidden machine and GPU stats, ignore minor RAM fluctuations, and update minute ticks and pinned tray icons without rebuilding the whole bar.
- Reloading settings with invalid UTF-8 now reports the encoding error and keeps the last working settings.
- Undoing a clipboard deletion after copying the same item again no longer duplicates it or evicts older history.
- Win+B keeps the selected tray icon when neighboring icons change.
- Win+number and Win+Shift+number follow the visible app order on the screen under the pointer.
- Restoring minimized or maximized windows into a grid keeps the intended size and position.
- Win+T and arrow keys continue from the app focused by assistive technology.
- Dock icons track fast sweeps and the Alt+Tab highlight follows keyboard selection immediately.
- Screenshot shortcuts can be recorded, cancelled or cleared in Settings.
- Right-click the pill to hide it temporarily and move to the edge to reveal it.
- Pilune caches lyrics locally to avoid looking up the same song again.
- Synced lyrics use Better Lyrics with LRCLIB fallback and offer original, romanized or both scripts.
- Windows Graphics Capture tone maps HDR screenshots using the display-specific SDR white level.
- Screenshots can include the visible Pilune Settings window when enabled.
- Alt+Tab keeps the close button above live window previews.
- Start action buttons show tooltips, including pending power confirmations.
- Showing seconds on an idle horizontal bar now refreshes the status area without rebuilding the whole bar.
- Light and liquid glass themes improve the contrast of calendar dates, widget labels and Alt+Tab previews.
- Light sliders and switches use accent fills, white thumbs with a thin rim and pale empty tracks.
- The media waveform stands out against dark album art in light mode.
- Pressing Win over a fullscreen game shows the bar together with Start, and hides it again when Start closes.
- Clicking empty space ends Win+T navigation, and a keyboard-focused bar stays active over fullscreen apps.
- Win+Ctrl+1 through 9 switches to the last active window of the corresponding visible app or group.
- Drop files on an app icon to open them when its Windows Shell drop target accepts them.
- Dragging files across displays releases the files if the destination bar closes.
- Win+T focuses app icons. Cycle with Win+T or the arrow keys, press Enter to open, Shift+F10 or Menu for options, and Esc to return.
- The keyboard badge follows layout shortcuts within the same window and distinguishes Persian (FA) from Persian Standard (FAS).
- Screen readers can inspect Pilune controls, follow keyboard focus and activate buttons through Windows UI Automation.
- Win+Alt+1 through 9 opens the menu for the corresponding visible app or group on the current screen.
- Ctrl+Shift-click a supported app icon to run as administrator through Windows. Cancelling UAC ends the request.
- Ctrl-click an app icon to cycle through its windows without minimizing the active one. With per-screen filtering, this stays on the current display.
- Shift-click an app icon to open another window, even when middle-click closes windows.
- Turn on Jalali dates in Calendar settings to see Solar Hijri dates on the clock and alongside Gregorian calendar days.
- Opening Quota falls back to the Antigravity CLI when T3 Code is missing or offline.
- Store apps such as Scrble Ink stay on the bar and in Alt+Tab when Windows suspends them.
- Start keeps its height while you move between search results.
- Horizontal bars use less CPU to lay out app icons when labels are off.
- Dragging widgets to an empty side bar list works when apps are aligned to the opposite end.
- Dock icons on floating side bars magnify under the pointer even with thin borders enabled.
- Side bars now show seconds and AM or PM when enabled in clock settings.
- Dragging something on the bar while its card is open no longer stops as soon as it starts.

## 0.1.6 (2026-12-30)

- Choose light or dark colors, or follow Windows. Liquid glass adds a softly lit rim and a lighter blur. Transparent bars adjust text and status marks to the wallpaper.
- Ask AI can connect Claude Code to an optional profile of HTTPS MCP servers. Header values stay in Windows Credential Manager.
- Icons on a see-through bar are drawn as they are, without the hard black edge. Text and glyphs get a soft shadow so they stay readable.
- The light under the pointer fades from one button to the next, and every button of Control Center lights up and gives way when pressed.
- Buttons on the bar, pill, tiles, Start, calendar, notifications, mail, shelf, menus, Alt+Tab and Settings now respond more consistently to hovering and pressing.
- The popup that Zalo draws for a new message no longer counts as a second window, so one click on the icon opens Zalo. The pill now says that a message arrived.
- A widget dragged from the right of the pill to the left can be dropped back right next to the pill, no longer only near the corner of the screen.
- Widgets on the bar can be locked in place, so a stray drag does not move or remove them. Right-click a widget to lock or unlock.
- The icon of an app that you open and close right away stops bouncing sooner.
- After the pill or Start closes, the area where it was reacts to the mouse again.
- Chromium browser windows and pins can show their profile picture and name. Turn this off in Settings → Apps on the bar.
- Place the bar on any screen edge, choose a different edge per display, and align apps at the start, center or end. Side bars remember their width and keep the pill horizontal.
- Claude Code can read files, use the web, edit files or run commands in Ask AI. Each tool group starts off. Closing the chat stops an answer that may edit files, run commands or use MCP servers.
- Ask AI remembers a separate model for Claude Code and Codex. Leave it blank to use the tool default.

## 0.1.5 (2026-12-29)

- Connecting a game controller while the device battery widget is on no longer makes Pilune fill the memory.
- Settings are arranged by where things are on the screen: Overview, then groups such as the bar, the pill, Start and the system. Every group has short sub-pages, a small picture shows which part of the screen a page changes, and related pages link to each other.
- Press Space or F3 on a file in Start or the shelf to preview it: pictures, text, the first page of a PDF, and video without sound.
- Select several files on the shelf with Ctrl or Shift and drag them out together.
- The shelf follows a file that is renamed or moved to another folder. Files on USB drives are not followed, so the drive can still be ejected.
- Win+Space and Ctrl+Space always reach Windows, so switching the input language works while a panel is open.
- Language is a drop-down list on Overview and in Settings > System > Language.
- Store apps that Windows has suspended stay on the bar and in Alt+Tab.
- The right-click menu of an app shows the tasks from its Windows Jump List, such as New window.
- The pill and the notch take the color of the cover while music plays. Ordinary videos keep the normal color.
- Music played in a browser can show a sharp square cover, and lyrics follow playback more closely.
- The Windows taskbar of a second display no longer stays visible now and then after Windows shows it again.
- The icon spacing slider shows the gap you really get with small icons.
- Experimental support for Windows 10 22H2, with solid backgrounds instead of glass. It has not been tested on a real Windows 10 PC yet.
- Pilune keeps following window changes after the mouse stops moving.
- The Messages widget shows one icon per chat app with a red mark and its own count, and the icon of an app on the bar gets the same mark. Switching windows leaves unread messages intact.
- Battery levels of connected devices show right after Pilune starts, no longer ten seconds later.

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
