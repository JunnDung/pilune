# Discord voice on the bar

Experimental and off by default. Only the application owner and invited testers can attempt sign-in. Registering an app does not guarantee Discord will grant restricted RPC access. Pilune needs the signed Discord desktop client in the same Windows session. The same steps, with buttons and copy fields, are in Settings → Pill and panel → Shape and opening → Discord.

1. [Create an app in the Discord developer portal](https://discord.com/developers/applications?new_application=true) and name it Pilune. Use the account that is open in the Discord app.
2. On **General Information**, copy the **Application ID** and return to Pilune. It fills in the empty field by itself.
3. On **OAuth2**, turn on **Public Client**.
4. On the same page, add `http://127.0.0.1` under **Redirects**, then save.
5. With Discord open, choose **Connect** in Pilune, then **Authorize** in the Discord window. **Show Discord** brings that window up.

## When it does not connect

| Pilune says | What to do |
| --- | --- |
| Discord does not let this account use the app | Pilune names the account the Discord app is open with. It has to be the one that created the app. Otherwise add it under **App Testers** on the page of the app and accept the invite. An app that belongs to a team needs this for every member. |
| Discord has not answered | Choose **Authorize** within five minutes. If Discord shows nothing, restart it and connect again. |
| Public Client or redirect is missing | Repeat steps 3 and 4, and save the page. |
| The Discord desktop app is not running | Open the Discord app from discord.com. The browser version and modified clients do not offer this connection. |
| Discord reports error … | Try again. If it stays, open an issue with that number. |

## What it does

Display requests `identify`, `rpc` and `rpc.voice.read`. Select **Allow voice controls** before connecting to request `rpc.voice.write` as well. Without write access the card only displays participants. Disconnect removes the local login and reports whether Discord confirmed revocation. Pilune does not need the client secret. Do not paste it anywhere.

When Discord is on, Pilune adds a **Discord** item at the end of the left side of the bar (unless you already placed it somewhere). It appears only while you are in a voice channel. Point at the avatars for controls, or click to keep the card open. You can drag the item to another slot or pull it off the bar. It then floats as a bubble that goes to the nearer side edge of the screen and grows with the people in the channel. Drag it back onto the bar or use **Put on the bar** in the card. Exclusive fullscreen games cover the floater. Dragging away from the bar still removes other widgets, but Discord floats instead.

Discord lets only the owner of the app and the testers you invite sign in this way, so each person needs their own app. The web version of Discord does not offer this connection.

What Pilune reads and where it goes is in [PRIVACY.md](../PRIVACY.md).
