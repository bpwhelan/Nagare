<p align="center">
    <img src=".github/assets/icon.png" width="100" height="100" alt="Nagare" />
</p>

<h1 align="center">Nagare (流れ)</h1>

<p align="center">
    <em>Pronounced "Nah-gah-reh" — subtitle mining companion for Emby, Jellyfin, Plex, and AudioBookShelf.</em>
</p>

<div align="center">

[![Github All Releases](https://img.shields.io/github/downloads/bpwhelan/Nagare/total.svg)](https://github.com/bpwhelan/Nagare/releases)
<a href="https://github.com/sponsors/bpwhelan">
    <img src="https://img.shields.io/static/v1?label=Sponsor&message=%E2%9D%A4&logo=GitHub&color=%23fe8e86" alt="Sponsor on GitHub">
</a>
[![Ko-Fi](https://img.shields.io/badge/donate-ko--fi-ed6760?label=donate)](https://ko-fi.com/beangate)
[![Docker Image](https://img.shields.io/badge/ghcr.io-nagare-0db7ed?logo=docker)](https://github.com/bpwhelan/Nagare/pkgs/container/nagare)
[![GitHub License](https://img.shields.io/github/license/bpwhelan/Nagare)](https://github.com/bpwhelan/Nagare?tab=MIT-1-ov-file)

</div>

### 🎬 See it in Action

![Nagare UI](.github/assets/nagare.png)

<p align="center"><em>The subtitle timeline — mine any line from the current or past session directly in the browser. Highlighting via https://jiten.moe/reader</em></p>

---

![Anki Enhancement Dialogue](.github/assets/card_enhancement.png)

<p align="center"><em>Anki Enhancement Dialogue allowing for tight control over what we mine</em></p>

---


https://github.com/user-attachments/assets/3b0fb77d-189e-4558-8479-7bccaa67e86f


<p align="center"><em>Finished Card (Kiku Notetype)</em></p>

---

## What does it do?

Nagare watches your active media server playback sessions, displays a live subtitle timeline in the browser, and enriches Anki cards with sentence audio, screenshots, and source metadata — without interrupting your immersion.

> **Note:** This project is my most vibe-coded yet, so YMMV. It's really a problem that I sought out to solve for myself, but I believe/hope it can be useful for others.

---

## Features

- Live subtitle timeline synced to playback
- Configurable userscript sidebar for Jellyfin and other enabled sites, sharing the subtitle and enhancement workflow
- Sentence audio extraction and animated AVIF screenshot clips
- AnkiConnect integration with automatic card matching
- Playback controls (seek, pause, resume) from the browser.
- Yomitan-aware pause behavior. (Must turn off Secure Popup in Yomitan) 
- Watch history for mining after playback ends
- **WIP / untested in real-world use:** Sudachi vocabulary mining from each History file, including word discovery, scene previews, and individual or bulk Anki cards. See [Word mining](docs/word-mining.md).
- Session card review with saved SRT snapshots, review progress, context expansion, and audio previews
- Multi-server support (Emby + Jellyfin + Plex + AudioBookShelf simultaneously)
- Per-server user, library, and folder filters to keep native-language media out of playback tracking
- Manual-review, daily, or automatic Tadoku listening-log sync, grouped by show with duplicate protection
- Automatic Kechimochi sync for all saved media history and playback progress, with interval or daily scheduling, retries, and ongoing reconciliation. See [Kechimochi sync](docs/kechimochi.md).


## Roadmap

- [x] Initial prototype with Emby support
- [x] Add Jellyfin support
- [x] Add Plex support
- [x] Add AudioBookShelf support for local MP3/M4B sidecar subtitles
- [x] AnkiConnect integration
- [x] Support for subtitles even when player has none (listening practice while maintaining mineability).
- [x] Mining History, allowing you to touch up cards after the fact, or add more context.
- [x] Session History, allowing you to load past sessions and mine from them.
- [x] Manual Subtitle Offset
- [ ] Automatic Subtitle Sync? IDK if this is even feasible, the ability to press a button, Nagare syncs with alass or subplz, and then sends the updated sub to the media server would be the idea.
- [ ] More Active Subtitle Sync? If you change subtitle timing in media player, Nagare will not adjust. I doubt this is possible...
- [ ] More options for audio/ss formats


## Installation

### Docker (recommended)

1. Run with Docker Compose:

```yaml
# docker-compose.yml
services:
  nagare:
    image: ghcr.io/bpwhelan/nagare:latest
    container_name: nagare
    ports:
      - "9470:9470"
    volumes:
      - ./data:/app/data
      # Optional: mount media library for disk-mode access
      # - /path/to/anime:/media/Anime:ro
    extra_hosts:
      - "host.docker.internal:host-gateway"
    restart: unless-stopped
```

```sh
docker compose up -d
```

2. Open `http://localhost:9470` and configure Nagare from the web UI Config page.

In **Config → Server**, each enabled connection has **Libraries & folders** settings. Choose one mode for the server: **Only include selected (whitelist)** tracks only checked libraries, while **Exclude selected (blacklist)** skips checked libraries. Load libraries to see the checkbox list. The same mode applies to folder paths, entered one server path per line, including subfolders. Use the paths reported by the media server before Nagare's path mappings. In whitelist mode, folder paths further limit the included libraries; in blacklist mode, either a checked library or a listed folder excludes an item. Switching modes keeps the selections and clears the opposite rules. Empty library/folder lists allow everything. Settings save automatically and apply to future playback tracking; existing history is kept. Items whose library or folder cannot be checked are skipped while the corresponding filter is active.

### Binary release

Download the latest binary for your platform from [GitHub Releases](https://github.com/bpwhelan/Nagare/releases).

Requirements:
- `ffmpeg` on `PATH`
- Anki with [AnkiConnect](https://ankiweb.net/shared/info/2055492159)

```sh
./nagare
```

The web UI is served at `http://localhost:9470`.

### Build from source

```sh
cd frontend && npm ci && npm run build && cd ..
cargo build --release
```

## Configuration

All configuration is managed through the web UI Config page and stored in `data/nagare.sqlite`. On first run, configure:

1. **Media server** — URL and API key (Emby/Jellyfin), token (Plex), or admin token (AudioBookShelf)
2. **AnkiConnect** — In **Anki & Media**, enter the URL and map the `Sentence`, `SentenceAudio`, and `Picture` fields. If AnkiConnect has an `apiKey` configured, enter the same value in **API key**. Changing the URL clears the saved key for the previous endpoint.
3. **Media access** — `auto`, `disk`, or `api` mode; add path mappings if server and Nagare see different file paths
4. **Tadoku (optional)** — save your Tadoku email and password, then choose manual review, daily sync, or automatic sync. Nagare reuses the saved session and signs in again automatically when it expires. Existing saved emails and passwords are retained when upgrading from the old sign-in system; if you previously saved a username, replace it with your Tadoku email. Sync history and duplicate protection are preserved. Manual review lets you approve or permanently decline individual ready episodes; daily sync defaults to 8 PM Eastern. Automatic sync checks every five minutes and immediately after a playing item unloads. Completed episodes, including short anime episodes, wait until the show has had 5 minutes without playback, then sync together when they have audio in the configured target language. Incomplete next episodes also keep the show waiting. Recency is checked against the show's latest activity (within the past hour), so earlier completed episodes in a long viewing session stay in the same log. AudioBookShelf items longer than two hours use the separate high-density long-form path, which requires at least 30 minutes of new playback followed by 5–60 minutes of inactivity for automatic sync. Manual review also offers the current uncredited playback of these long audiobooks as a checkpoint when automatic sync misses them; other media use standard logs. This keeps uninterrupted listening together and prevents stale or wrong-language history from being exported. Items excluded by these automatic rules remain available for manual review. When the review workflow is first enabled, episodes completed after the previous successful sync are queued. Tadoku tags can also be assigned from case-insensitive file-path matches; by default, paths containing `anime` receive the `anime` tag.

### AudioBookShelf downloaded playback

AudioBookShelf does not expose an open playback session while its Android app plays a downloaded book. Instead, the app writes a `Local` listening-session row when playback is paused. Nagare polls that listening history every three seconds, resolves the row's library item to the exact server-side MP3/M4B track, and loads a same-basename sidecar subtitle such as `Book 01.srt` through the configured path mappings. When no same-basename subtitle exists, Nagare adds the other SRT files in that directory to the track selector in fuzzy filename-match order. The detected paused session remains available in Nagare for 15 minutes after its last AudioBookShelf update.

This discovery uses the administrator-only `/api/sessions` endpoint, so the configured AudioBookShelf token must belong to an administrator. Nagare monitors the newest listening row for each selected user; a newer streamed row replaces an older downloaded one.

## How it works

1. Nagare polls your media server(s) for active playback sessions
2. Select a session or let Nagare choose automatically and stay with that playback
3. Create a card in Anki — Nagare matches it to the exact subtitle context
4. Confirm the match, preview audio/screenshot, and enrich the card

When browser tabs share a media-server session ID, Nagare keeps their different items as separate entries in the session picker. Each item remains available for up to 30 seconds between check-ins, so paused tabs do not repeatedly replace one another. Choose an entry by its title to keep mining that item. Newly started playback can take over in automatic mode, and disconnected or unloaded sessions are removed. Plex playback-instance IDs also keep separate tabs playing the same item from mixing their progress updates.

Remote playback controls are unavailable while several items share the same server control ID, because that ID cannot reliably address an individual tab. Controls return when only one entry remains.

### Control animated screenshot size

Under **Settings → Anki & Media → Mining Options**, set **Animated Screenshot Sizing** to **Target image size** and enter a size in KB (1 KB = 1,024 bytes). Nagare estimates AVIF size from short encoded samples and keeps the configured maximum width and FPS whenever the estimate fits. **Prefer FPS** reduces image quality and width first; **Prefer quality** lowers FPS first to preserve detail. Both settings may decrease for very small targets. Sampling adds encoding time, and the final file size can differ from the estimate.

**Duration based** retains the existing reductions for clips over 5 and 10 seconds and remains the default for existing configurations. The size target applies to animated AVIF screenshots.

### Use Nagare inside Jellyfin

Install **Nagare Companion** under **Settings → Frontend → Interface → Optional
browser companion** (or `/userscript/nagare.user.js` on your server). It starts on `https://jellyfin.*`
by default. Set the Nagare address in the Companion's settings, then use the
sidebar or **Alt+N** to view subtitles, expand card context, confirm enhancements,
or enable auto-confirm. Card review appears centered over the video and keeps
the sidebar's current visibility. The position, width, hotkey, enabled sites, and mining
preferences are configurable in the script's UI.

See [userscript installation and smoke testing](docs/userscript.md).

### Group contexts on a Kiku note

Under **Settings → Anki & Media → Kiku field grouping**, enable **Merge duplicate notes** and set the match field used by your note type (the default is `Expression`). During confirmation or session review, select an older exact match or keep the new note separate. You can also enable automatic merging into the oldest match. Choose front or back ordering, overwrite populated context fields, and whether to delete the new note after the merge. The original keeps its Anki scheduling.

**Repeat encounters** works independently. Enable **Collect more context during playback** and mark a note during confirmation or review, or give it the `gsm_watch` tag in Anki. You can also include specific tags, unvoiced notes, leeches, or new and learning cards. Nagare checks later subtitle cues for the word and skips sentences already on the note. Audio and screenshot limits default to three each. A voiced clip can bring its matching screenshot past the screenshot limit. Set either limit to zero to disable that media type.

### Review a mining session later

Open **History → Card sessions**, or choose **Review cards** on a watch-history item. Each session keeps the subtitle snapshot and audio track used when its cards were detected. You can search or filter cards, inspect their saved Anki fields, add surrounding subtitle lines, edit the sentence/translation, preview audio and frames, and save a revised clip to Anki. **Reviewed & next** saves progress across reloads and restarts. Unsaved edits stay available when switching between cards in the workspace.

To mine with the browser closed, enable **Settings → Anki & Media → Send default media and fields to Anki on detection**. Nagare applies the default clip and mapped fields to each matched note. To defer the popup on a device, turn off **Show card confirmation while mining** in **Settings → Frontend** or in Companion settings. **History → Review all unconfirmed cards** opens the cross-episode list. **Watch History → Review cards** opens every card for one episode. An automatic enhancement stays unconfirmed until you confirm the card or choose **Reviewed & next**.

**Automatically enhance new cards** uses the existing browser preference and keeps working while that browser is open, including on the review page. Cards are recorded before enhancement completes, so skipped cards, failed attempts, and cards that already had media remain available for review. Failures require a deliberate retry. Changing the media, subtitle/audio track, playback session, or returning after 30 minutes without mining starts another card session. Earlier enhanced notes are imported by title with the subtitle history available at upgrade time; their original session boundaries cannot be reconstructed.

AnkiBeacon full payloads take the fastest notification path: they do not wait for fallback polling or optional card-ID lookups. ID-only payloads still need AnkiConnect metadata, but those lookups run separately. The UI distinguishes **Card received** from the confirmation that enhancement finished.

Cards are published from their in-memory subtitle/note snapshot as soon as matching finishes. Saving the review snapshot happens separately; confirming or skipping preserves the save order and the original audio track. Both the main page and Companion use WebSocket delivery. If the player's browser security rules block the Companion's WebSocket, its privileged HTTP connection waits for events and wakes immediately when a card arrives.

While an episode is active, Nagare prepares decoded mono audio in one-minute segments: the current minute, the previous minute, and two minutes ahead. Seeking or changing the episode/audio track reprioritizes preparation. Clips can cross segment boundaries, and matching previews and enhancements share a single encoded clip. The caches are process-local and bounded (16 decoded segments, plus up to 32 encoded clips / 64 MiB); unused entries expire after ten minutes. Ranges that are not ready use normal extraction without delaying the confirmation dialog.

Enhancement diagnostics appear in the normal server logs, correlated by `note_id` and `stage`: Beacon receipt, metadata source, filtering, matching, publication, browser receipt/display, review persistence, queue wait, media preparation/cache hits, uploads, note updates, and results. Stage durations use milliseconds, and browser events distinguish the website from the Companion. Browser events also appear under `[Nagare enhancement]` in the browser console. Set `RUST_LOG=info,nagare::anki=debug` for individual AnkiConnect request timings; slow requests and retries are reported at normal log levels. Routine lifecycle logs use IDs and timings rather than full note payloads.

Filter the browser console for `[Nagare connection]` to check the website or Companion's WebSocket URL, handshake, first server message, disconnects, and reconnects. Card/result events include their delivery transport and note ID, and Companion fallback transitions explain why HTTP was needed. See [connection diagnostics](docs/userscript.md#checking-the-connection) for checking a reverse proxy and comparing card receipt with dialog display.


## Project structure

```
src/            Rust backend (Axum + Tokio)
frontend/       Svelte frontend (Vite)
Dockerfile      Multi-stage container build
```

Data is stored in `data/nagare.sqlite`. Generated Anki media files are prefixed with `nagare_`.
