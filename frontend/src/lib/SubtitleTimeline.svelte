<script>
  import { onMount, onDestroy, tick } from 'svelte';
  import { subtitles, nativeSubtitles, subtitleCandidates, selectedSubtitleCandidateId, subtitleSelectionMode, subtitleOffsetMs, subtitleLoading, activeHistoryItemId, activeLineIndex, positionMs, pauseOnHover, pauseOnSeek, disableSubtitleSeeking, isPlaying, sessionState, showErrorToast, setOptimisticPosition, setOptimisticPlayState, applySubtitlePayload, yomitanPopupVisible, nowPlayingTitle, showNativeSubtitles, showDownloadButton, audioTracks } from './stores.js';
  import { fireSeek, firePlayPause, playPause, selectSubtitleTrack, setSubtitleOffset } from './api.js';
  import { alignNativeSubtitles } from './utils.js';
  import AudioTrackSelector from './AudioTrackSelector.svelte';
  import { subtitleRows } from './subtitleRows.js';

  export let visible = true;

  const FOLLOW_IDLE_MS = 6000;
  const heldInputs = new Set();
  let idleTimer;
  let idleDeadline = 0;
  let interacting = false;
  let hasSelection = false;
  let pageVisible = !document.hidden;
  let windowFocused = document.hasFocus();
  let browserFind = false;
  let container;
  let linesNode;
  let followEnabled = true;
  let expectedScrollTop = 0;
  let readingTop = 0;
  let followFrame;
  let controlsExpanded = false;
  let searchOpen = false;
  let searchButton;
  let searchInput;
  let query = '';
  let matchNumber = 0;
  let dismissingPopupPointerId = null;
  let consumeNextLineClick = false;

  // Track whether we paused due to hover so we can resume on leave
  let pausedByHover = false;

  $: remoteControlAvailable = $sessionState.now_playing?.supports_remote_control ?? false;
  $: selectedSubtitleCandidate = $subtitleCandidates.find(track => track.id === $selectedSubtitleCandidateId) || null;
  $: subtitlePickerValue = $subtitleSelectionMode === 'manual' && $selectedSubtitleCandidateId != null
    ? $selectedSubtitleCandidateId
    : 'auto';
  $: autoOptionLabel = $subtitleSelectionMode === 'auto' && selectedSubtitleCandidate
    ? `Auto-select (${selectedSubtitleCandidate.label})`
    : 'Auto-select';
  $: showSubtitleSelector = !$activeHistoryItemId && $subtitleCandidates.length > 0;
  $: isSubtitleLoading = $subtitleLoading;
  $: following = followEnabled && visible && pageVisible && !interacting &&
    !searchOpen && !(browserFind && !windowFocused) && !hasSelection && !$yomitanPopupVisible;

  function scrollToLine(index, center = false) {
    const row = linesNode?.children[index];
    if (!row || !container.clientHeight) return;
    const viewport = container.getBoundingClientRect();
    const cue = row.getBoundingClientRect();
    const inset = Math.min(40, viewport.height * 0.1);
    if (!center && cue.top >= viewport.top + inset && cue.bottom <= viewport.bottom - inset) return;
    // Keep the beginning of a very tall cue readable.
    const offset = cue.top - viewport.top - Math.max(0, (viewport.height - cue.height) / 2);
    container.scrollTop += offset;
    expectedScrollTop = container.scrollTop;
  }

  export function refreshFollow() {
    cancelAnimationFrame(followFrame);
    followFrame = requestAnimationFrame(() => {
      if (following && $activeLineIndex != null) scrollToLine($activeLineIndex);
    });
  }

  $: if (linesNode && following && $activeLineIndex != null) refreshFollow();

  function finishInteraction() {
    idleTimer = undefined;
    if (heldInputs.size) return; // The release event starts a fresh grace period.
    const remaining = idleDeadline - performance.now();
    if (remaining > 0) idleTimer = setTimeout(finishInteraction, remaining);
    else interacting = false;
  }

  function noteActivity() {
    if (!followEnabled || !visible || !pageVisible) return;
    interacting = true;
    idleDeadline = performance.now() + FOLLOW_IDLE_MS;
    // One timeout even during continuous pointer movement or momentum scrolling.
    if (idleTimer === undefined) idleTimer = setTimeout(finishInteraction, FOLLOW_IDLE_MS);
  }

  function handleInput(event) {
    if (!visible || !pageVisible || !followEnabled) return;
    if (event.type === 'pointerdown') {
      browserFind = false;
      heldInputs.add(event.pointerId);
    }
    if (event.type === 'pointerup' || event.type === 'pointercancel') heldInputs.delete(event.pointerId);
    // A native pan cancels pointer events while the finger is still on the screen.
    if (event.touches) {
      if (event.touches.length) heldInputs.add('touch');
      else heldInputs.delete('touch');
    }
    if (event.type === 'keydown') {
      browserFind = event.key === 'F3' || ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'f');
      if (browserFind) heldInputs.clear(); // Browser chrome can consume the keyup.
      else if (event.code) heldInputs.add(event.code);
    }
    if (event.type === 'keyup') heldInputs.delete(event.code);
    noteActivity();
  }

  function syncFocus() {
    pageVisible = !document.hidden;
    windowFocused = document.hasFocus();
    if (windowFocused) browserFind = false;
    else {
      // A visible second-monitor timeline can still follow. Release inputs
      // whose matching keyup or pointerup may land in another window.
      heldInputs.clear();
      if (interacting) noteActivity();
    }
  }

  function clearInteraction() {
    clearTimeout(idleTimer);
    idleTimer = undefined;
    heldInputs.clear();
    interacting = false;
  }

  // Releases may go to another window or occur while the sidebar is hidden.
  $: if (!pageVisible || !visible || !followEnabled) clearInteraction();

  onMount(() => {
    const controller = new AbortController();
    const options = { capture: true, passive: true, signal: controller.signal };
    // Capture also sees input on the host player outside the Companion's shadow root.
    for (const type of ['pointerdown', 'pointermove', 'pointerup', 'pointercancel', 'touchstart', 'touchend', 'touchcancel', 'keydown', 'keyup', 'wheel']) {
      window.addEventListener(type, handleInput, options);
    }
    return () => controller.abort();
  });

  function syncSelection() {
    hasSelection = Boolean(selectionInTranscript());
  }

  function handleScroll() {
    if (!linesNode) return;
    readingTop = container.scrollTop;
    const expected = Math.min(expectedScrollTop, container.scrollHeight - container.clientHeight);
    if (Math.abs(readingTop - expected) > 1) noteActivity();
    expectedScrollTop = readingTop;
  }

  function restoreReadingPosition(node) {
    if (!following) {
      node.parentElement.scrollTop = readingTop;
      expectedScrollTop = node.parentElement.scrollTop;
    }
  }

  function selectionInTranscript() {
    const selection = linesNode?.getRootNode().getSelection?.() ?? window.getSelection();
    return selection && !selection.isCollapsed &&
      (linesNode?.contains(selection.anchorNode) || linesNode?.contains(selection.focusNode));
  }

  export function followPlayback() {
    searchOpen = false;
    query = '';
    clearInteraction();
    followEnabled = true;
    scrollToLine($activeLineIndex, true);
  }

  async function toggleSearch() {
    searchOpen = !searchOpen;
    query = '';
    matchNumber = 0;
    if (searchOpen) {
      await tick();
      searchInput?.focus({ preventScroll: true });
    } else {
      searchButton?.focus({ preventScroll: true });
    }
  }

  // Index only while Find is open. The inert template decodes subtitle markup
  // and ruby base text without changing the selectable, dictionary-annotated rows.
  function searchIndex(lines) {
    const template = document.createElement('template');
    return lines.map(({ text }) => {
      if (/[<&]/.test(text)) {
        template.innerHTML = text;
        template.content.querySelectorAll('rt, rp').forEach(reading => reading.remove());
        text = template.content.textContent;
      }
      return text.normalize('NFKC').toLowerCase();
    });
  }

  $: indexedText = searchOpen ? searchIndex($subtitles) : [];
  $: needle = query.trim().normalize('NFKC').toLowerCase();
  $: matches = needle ? indexedText.reduce((indices, text, index) => {
    if (text.includes(needle)) indices.push(index);
    return indices;
  }, []) : [];
  $: matchIndex = matches[Math.min(matchNumber, matches.length - 1)] ?? null;

  async function findText(event) {
    query = event.currentTarget.value;
    matchNumber = 0;
    await tick();
    if (matchIndex != null) scrollToLine(matchIndex, true);
  }

  function stepMatch(direction) {
    if (!matches.length) return;
    matchNumber = (Math.min(matchNumber, matches.length - 1) + direction + matches.length) % matches.length;
    scrollToLine(matches[matchNumber], true);
  }

  function searchKey(event) {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === 'Escape') toggleSearch();
    if (event.key === 'Enter') stepMatch(event.shiftKey ? -1 : 1);
  }

  async function handleSubtitleTrackChange(event) {
    const select = event.currentTarget;
    const previousValue = subtitlePickerValue;
    const rawValue = select.value;
    const candidateId = rawValue === 'auto' ? null : rawValue;
    subtitleLoading.set(true);

    try {
      const result = await selectSubtitleTrack(candidateId);
      if (result?.ok === false) {
        throw new Error(result.error || 'Could not switch subtitle track');
      }
      applySubtitlePayload(result?.subtitles);
    } catch (error) {
      select.value = previousValue;
      subtitleLoading.set(false);
      showErrorToast(error?.message || 'Could not switch subtitle track');
    }
  }

  let offsetBusy = false;

  $: offsetSupported = !$activeHistoryItemId && !isSubtitleLoading && $subtitles.length > 0;
  $: canDownload = !isSubtitleLoading && $subtitles.length > 0 && $showDownloadButton;
  $: showOptions = showSubtitleSelector || offsetSupported || canDownload || (!$activeHistoryItemId && $audioTracks.length > 1);
  $: offsetLabel = formatOffset($subtitleOffsetMs);

  function formatOffset(ms) {
    if (!ms) return '0 ms';
    const sign = ms > 0 ? '+' : '−';
    const absMs = Math.abs(ms);
    if (absMs >= 1000) {
      const secs = absMs / 1000;
      const text = secs >= 10 ? secs.toFixed(1) : secs.toFixed(2);
      return `${sign}${text} s`;
    }
    return `${sign}${absMs} ms`;
  }

  function handleNudgeClick(event) {
    const base = 100;
    const amount = event.shiftKey ? base * 5 : base;
    const direction = event.currentTarget.dataset.dir === 'back' ? -1 : 1;
    nudgeOffset(direction * amount);
  }

  async function nudgeOffset(deltaMs) {
    if (offsetBusy || !offsetSupported) return;
    offsetBusy = true;
    try {
      const result = await setSubtitleOffset({ deltaMs });
      if (result?.ok === false) {
        throw new Error(result.error || 'Failed to update offset');
      }
      applySubtitlePayload(result?.subtitles);
    } catch (error) {
      showErrorToast(error?.message || 'Failed to update subtitle offset');
    } finally {
      offsetBusy = false;
    }
  }

  async function resetOffset() {
    if (offsetBusy || !offsetSupported || !$subtitleOffsetMs) return;
    offsetBusy = true;
    try {
      const result = await setSubtitleOffset({ offsetMs: 0 });
      if (result?.ok === false) {
        throw new Error(result.error || 'Failed to reset offset');
      }
      applySubtitlePayload(result?.subtitles);
    } catch (error) {
      showErrorToast(error?.message || 'Failed to reset subtitle offset');
    } finally {
      offsetBusy = false;
    }
  }

  /**
   * Snap a subtitle line's start to the current playback position.
   * 'current' = the active line should start NOW (most common).
   * 'next'    = the next line should start NOW (when subs are one line behind).
   * @param {'current'|'next'} which
   */
  function snapLineToPosition(which) {
    const idx = $activeLineIndex;
    if (idx == null || !$subtitles.length) return;
    const targetIdx = which === 'current' ? idx : idx + 1;
    if (targetIdx < 0 || targetIdx >= $subtitles.length) return;
    const delta = $positionMs - $subtitles[targetIdx].start_ms;
    nudgeOffset(delta);
  }

  function handleLinePointerDown(event) {
    if ($yomitanPopupVisible) {
      dismissingPopupPointerId = event.pointerId;
    } else {
      dismissingPopupPointerId = null;
    }
  }

  function handleLinePointerUp(event) {
    if (dismissingPopupPointerId === event.pointerId) {
      consumeNextLineClick = true;
      dismissingPopupPointerId = null;
    }
  }

  function clearLinePointer(event) {
    if (dismissingPopupPointerId === event.pointerId) {
      dismissingPopupPointerId = null;
    }
  }

  function shouldIgnoreLineInteraction() {
    if (consumeNextLineClick) {
      consumeNextLineClick = false;
      return true;
    }

    return $yomitanPopupVisible;
  }

  function handleLineClick(line) {
    if (shouldIgnoreLineInteraction()) return;
    if (selectionInTranscript()) return;

    const shouldSeek = !$disableSubtitleSeeking;
    const shouldPause = $pauseOnSeek && $isPlaying;

    if (!shouldSeek && !shouldPause) {
      return;
    }

    if (!remoteControlAvailable) {
      return;
    }

    if (shouldSeek) {
      setOptimisticPosition(line.start_ms);
      fireSeek(line.start_ms);
    }

    if (shouldPause) {
      setOptimisticPlayState(true);
      firePlayPause(true);
    }
  }

  function handleLineMouseEnter(index) {
    if ($yomitanPopupVisible || consumeNextLineClick) return;

    if ($pauseOnHover && remoteControlAvailable && index === $activeLineIndex && $isPlaying) {
      setOptimisticPlayState(true);
      firePlayPause(true);
      pausedByHover = true;
    }
  }

  function handleLineMouseLeave(index) {
    if (pausedByHover) {
      setOptimisticPlayState(false);
      firePlayPause(false);
      pausedByHover = false;
    }
  }

  // If the option is toggled off while we're holding a pause, release it
  $: if (!$pauseOnHover && pausedByHover && remoteControlAvailable) {
    setOptimisticPlayState(false);
    playPause(false).then(result => {
      if (result?.ok === false) {
        showErrorToast(result.error || 'Resume failed');
      }
    });
    pausedByHover = false;
  }

  onDestroy(() => {
    clearTimeout(idleTimer);
    cancelAnimationFrame(followFrame);
    if (pausedByHover && remoteControlAvailable) {
      playPause(false);
      pausedByHover = false;
    }
  });

  // Format milliseconds as an SRT timestamp: HH:MM:SS,mmm
  function srtTimestamp(ms) {
    const clamped = Math.max(0, Math.round(ms || 0));
    const millis = clamped % 1000;
    const totalSeconds = Math.floor(clamped / 1000);
    const seconds = totalSeconds % 60;
    const minutes = Math.floor(totalSeconds / 60) % 60;
    const hours = Math.floor(totalSeconds / 3600);
    const pad = (n, len = 2) => n.toString().padStart(len, '0');
    return `${pad(hours)}:${pad(minutes)}:${pad(seconds)},${pad(millis, 3)}`;
  }

  function buildSrt(lines) {
    return lines
      .map((line, i) => `${i + 1}\n${srtTimestamp(line.start_ms)} --> ${srtTimestamp(line.end_ms)}\n${line.text}\n`)
      .join('\n');
  }

  function downloadSubtitles() {
    const lines = $subtitles;
    if (!lines.length) return;
    const safeTitle = ($nowPlayingTitle || 'subtitles')
      .replace(/[\\/:*?"<>|]+/g, '_')
      .trim() || 'subtitles';
    const blob = new Blob([buildSrt(lines)], { type: 'text/srt;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `${safeTitle}.srt`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
  }

  // Native-language text aligned to each target line (by time overlap).
  // Empty array when no native track is loaded (e.g. history view) or when the
  // user has hidden the secondary subtitle. Clearing the array also removes the
  // per-line toggle and the `has-native` styling, since both key off it.
  $: nativeTextByLine = $showNativeSubtitles ? alignNativeSubtitles($subtitles, $nativeSubtitles) : [];
</script>

<svelte:window on:blur={syncFocus} on:focus={syncFocus} />
<svelte:document on:visibilitychange={syncFocus} on:selectionchange={syncSelection} />

  {#if showOptions || $subtitles.length > 0 || isSubtitleLoading}
    <div class="controls" class:controls-collapsed={!controlsExpanded}>
      <div class="controls-summary">
        <span class="line-count">
          {#if isSubtitleLoading}
            Loading…
          {:else}
            {$subtitles.length.toLocaleString()} {$subtitles.length === 1 ? 'line' : 'lines'}
          {/if}
        </span>
        {#if $subtitles.length}
          <label class="follow-toggle" class:following title={followEnabled ? (following ? 'Following the current subtitle' : 'Following resumes automatically after interaction') : 'Return to the current line and follow playback'}>
            <input type="checkbox" checked={followEnabled} on:change={e => e.currentTarget.checked ? followPlayback() : followEnabled = false} />
            Follow playback
          </label>
          <button class="tool-btn" bind:this={searchButton} aria-expanded={searchOpen} on:click={toggleSearch}>
            <svg viewBox="0 0 20 20" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><circle cx="8" cy="8" r="5.5"/><path d="m12 12 5 5"/></svg>
            Find
          </button>
        {/if}
        {#if showOptions}
          <button class="tool-btn controls-toggle" aria-expanded={controlsExpanded} on:click={() => controlsExpanded = !controlsExpanded}>
            Options <span aria-hidden="true">{controlsExpanded ? '▴' : '▾'}</span>
          </button>
        {/if}
      </div>
      {#if searchOpen}
        <div class="find-bar" role="search" aria-label="Subtitle search">
          <input type="search" bind:this={searchInput} value={query} on:input={findText} on:keydown={searchKey} aria-label="Find in subtitles" placeholder="Find in subtitles…" />
          <span class="find-count" role="status">{needle ? (matches.length ? `${Math.min(matchNumber + 1, matches.length)} / ${matches.length}` : 'No matches') : ''}</span>
          <button class="tool-btn" aria-label="Previous match" title="Previous match (Shift+Enter)" disabled={!matches.length} on:click={() => stepMatch(-1)}>↑</button>
          <button class="tool-btn" aria-label="Next match" title="Next match (Enter)" disabled={!matches.length} on:click={() => stepMatch(1)}>↓</button>
        </div>
      {/if}
      <div class="controls-detail">
        {#if showSubtitleSelector}
          <label class="track-picker">
            <span class="track-picker-label">Track</span>
            <select value={subtitlePickerValue} on:change={handleSubtitleTrackChange} disabled={isSubtitleLoading}>
              <option value="auto">{autoOptionLabel}</option>
              {#each $subtitleCandidates as track}
                <option value={track.id}>{track.label}</option>
              {/each}
            </select>
          </label>
        {/if}
        {#if offsetSupported}
          <div class="offset-adjuster" role="group" aria-label="Subtitle timing offset">
            <span class="offset-label">Offset</span>
            <div class="offset-buttons">
              <button type="button" class="offset-btn jump" on:click={() => snapLineToPosition('current')} disabled={offsetBusy || $activeLineIndex == null} title="Snap current subtitle to playback position">⏮</button>
              <button type="button" class="offset-btn" data-dir="back" on:click={handleNudgeClick} disabled={offsetBusy} title="−100 ms (Shift: −500 ms)">◂</button>
              <button type="button" class="offset-value" on:click={resetOffset} disabled={offsetBusy || !$subtitleOffsetMs} title={$subtitleOffsetMs ? 'Reset to 0' : 'No offset applied'}>
                {offsetLabel}
              </button>
              <button type="button" class="offset-btn" data-dir="fwd" on:click={handleNudgeClick} disabled={offsetBusy} title="+100 ms (Shift: +500 ms)">▸</button>
              <button type="button" class="offset-btn jump" on:click={() => snapLineToPosition('next')} disabled={offsetBusy || $activeLineIndex == null || $activeLineIndex >= $subtitles.length - 1} title="Snap next subtitle to playback position">⏭</button>
            </div>
          </div>
        {/if}
        {#if !$activeHistoryItemId}
          <AudioTrackSelector />
        {/if}
        {#if canDownload}
          <button class="tool-btn" on:click={downloadSubtitles} title="Download current subtitle as .srt">Download .srt</button>
        {/if}
      </div>
    </div>
  {/if}

<section class="timeline-container" aria-label="Subtitle timeline" class:navigation-disabled={$yomitanPopupVisible} bind:this={container}
  on:scroll={handleScroll} aria-busy={isSubtitleLoading}>
  {#if isSubtitleLoading}
    <div class="subtitle-loading" role="status" aria-live="polite">
      <span class="subtitle-spinner" aria-hidden="true"></span>
      <p>Loading subtitle…</p>
      <p class="hint">Large subtitle files may take a moment.</p>
    </div>
  {:else if $subtitles.length === 0}
    <div class="empty">
      <p>No subtitles loaded</p>
      {#if showSubtitleSelector}
        <p class="hint">Try another subtitle track from the selector above.</p>
      {:else}
        <p class="hint">Start playing something and Nagare will try the target-language subtitle track first.</p>
      {/if}
    </div>
  {:else}
    <div class="lines" bind:this={linesNode} use:subtitleRows={{
      lines: $subtitles,
      nativeTextByLine,
      nativeTrack: $nativeSubtitles,
      activeIndex: $activeLineIndex,
      matchIndex,
      positionMs: $positionMs,
      navigationDisabled: $yomitanPopupVisible,
      onLineClick: handleLineClick,
      onLineEnter: handleLineMouseEnter,
      onLineLeave: handleLineMouseLeave,
      onPointerDown: handleLinePointerDown,
      onPointerUp: handleLinePointerUp,
      onPointerCancel: clearLinePointer,
    }} use:restoreReadingPosition></div>
  {/if}
</section>

<style>
  .timeline-container {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    scrollbar-gutter: stable;
    padding: 0;
  }

  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    height: 100%;
    color: var(--text-dim);
    gap: 0.5rem;
    padding: 1rem;
  }

  .subtitle-loading {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    min-height: 14rem;
    height: 100%;
    color: var(--text-secondary);
    gap: 0.55rem;
    padding: 1rem;
  }

  .subtitle-loading p {
    margin: 0;
  }

  .subtitle-loading .hint {
    color: var(--text-dim);
    font-size: 0.85rem;
  }

  .subtitle-spinner {
    width: 1.35rem;
    height: 1.35rem;
    border-radius: 999px;
    border: 2px solid color-mix(in srgb, var(--accent) 25%, transparent);
    border-top-color: var(--accent);
    animation: subtitle-spin 0.75s linear infinite;
  }

  @keyframes subtitle-spin {
    to { transform: rotate(360deg); }
  }

  .empty .hint {
    font-size: 0.85rem;
  }

  .controls {
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
    flex: 0 1 auto;
    max-height: 55%;
    overflow: auto;
    padding: 0.55rem 1rem;
    border-bottom: 1px solid var(--border);
    background: var(--bg-secondary);
  }

  .controls-summary {
    display: flex;
    align-items: center;
    gap: 0.4rem;
    flex-wrap: wrap;
  }

  .controls-collapsed .controls-detail {
    display: none;
  }

  .controls-detail {
    display: flex;
    align-items: center;
    gap: 0.75rem;
    min-width: 0;
    flex-wrap: wrap;
  }

  .track-picker {
    display: flex;
    align-items: center;
    gap: 0.45rem;
    min-width: 0;
  }

  .track-picker-label {
    font-size: 0.8rem;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: 0.08em;
  }

  .track-picker select {
    min-width: min(28rem, 58vw);
    max-width: 100%;
    padding: 0.35rem 0.5rem;
    border-radius: 6px;
    border: 1px solid var(--border);
    background: var(--bg-card);
    color: var(--text-primary);
  }

  .line-count {
    margin-right: auto;
    font-size: 0.8rem;
    color: var(--text-dim);
    white-space: nowrap;
  }

  .tool-btn, .follow-toggle {
    display: inline-flex;
    align-items: center;
    gap: 0.3rem;
    min-height: 32px;
    padding: 0.3rem 0.6rem;
    font: inherit;
    font-size: 0.8rem;
    border-radius: 6px;
    border: 1px solid var(--border);
    background: transparent;
    color: var(--text-secondary);
    cursor: pointer;
    white-space: nowrap;
  }

  .tool-btn:hover:enabled, .follow-toggle:hover {
    background: var(--bg-hover);
    color: var(--text-primary);
  }

  .follow-toggle { gap: 0.45rem; }
  .follow-toggle.following, .tool-btn[aria-expanded="true"] {
    color: var(--accent);
    border-color: color-mix(in srgb, var(--accent) 42%, var(--border));
    background: color-mix(in srgb, var(--accent) 8%, var(--bg-secondary));
  }
  .follow-toggle input { accent-color: var(--accent); }
  .find-bar { display: flex; gap: 0.4rem; align-items: center; }
  .find-bar input { flex: 1; min-width: 0; font-size: 1rem; }
  .find-bar .tool-btn { min-width: 36px; justify-content: center; font-size: 1rem; }
  .tool-btn:disabled { opacity: 0.45; }
  .find-count { font-size: 0.8rem; color: var(--text-secondary); font-variant-numeric: tabular-nums; }
  .find-count:empty { display: none; }

  .offset-adjuster {
    display: flex;
    align-items: center;
    gap: 0.45rem;
    min-width: 0;
  }

  .offset-label {
    font-size: 0.8rem;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: 0.08em;
  }

  .offset-buttons {
    display: inline-flex;
    align-items: stretch;
    border-radius: 6px;
    overflow: hidden;
    border: 1px solid var(--border);
    background: var(--bg-card);
  }

  .offset-buttons button {
    background: transparent;
    border: none;
    border-right: 1px solid var(--border);
    color: var(--text-secondary);
    font: inherit;
    font-size: 0.8rem;
    padding: 0.3rem 0.55rem;
    cursor: pointer;
    font-variant-numeric: tabular-nums;
    line-height: 1;
  }

  .offset-buttons button:last-child {
    border-right: none;
  }

  .offset-buttons button:hover:not(:disabled) {
    background: var(--bg-hover);
    color: var(--text-primary);
  }

  .offset-buttons button:disabled {
    opacity: 0.5;
    cursor: default;
  }

  .offset-value {
    min-width: 4.2rem;
    text-align: center;
    color: var(--text-primary) !important;
    font-weight: 500;
  }

  .offset-btn.jump {
    font-size: 0.7rem;
    color: var(--text-dim);
  }

  .offset-btn.jump:hover:not(:disabled) {
    color: var(--accent);
  }
  .lines {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 0.5rem clamp(0.5rem, 2vw, 1.3rem);
  }

  :where(.lines) :global(.line) {
    position: relative;
    display: flex;
    align-items: flex-start;
    gap: 1rem;
    padding: 0.8rem 0.85rem;
    border-inline-start: 3px solid transparent;
    border-radius: 5px;
    width: 100%;
    background: transparent;
    cursor: pointer;
  }

  :where(.lines) :global(.line::before) {
    content: attr(data-ts);
    flex-shrink: 0;
    font-size: 0.75rem;
    font-variant-numeric: tabular-nums;
    color: var(--text-dim);
    min-width: 3.5rem;
    line-height: 1.8rem;
    text-align: right;
    user-select: none;
    -webkit-user-select: none;
  }

  :where(.lines) :global(.line:hover) {
    background: var(--bg-hover);
  }

  .timeline-container.navigation-disabled :global(.line) {
    cursor: default;
  }

  :where(.lines) :global(.line-body) {
    flex: 1;
    min-width: 0;
  }

  /* Reserve room on the right for the absolute toggle glyph. */
  :where(.lines) :global(.line.has-native .line-body) {
    padding-right: 1.9rem;
  }

  :where(.lines) :global(.line .text) {
    font-size: 1.2rem;
    line-height: 1.6;
    word-break: break-word;
    margin: 0;
  }

  :where(.lines) :global(.native-toggle) {
    position: absolute;
    top: 0.5rem;
    right: 0.5rem;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 0.15rem 0.25rem;
    border: 1px solid var(--border);
    border-radius: 4px;
    background: var(--bg-secondary);
    color: var(--text-dim);
    line-height: 0;
    cursor: pointer;
    opacity: 0.5;
    transition: opacity 0.15s, color 0.15s, border-color 0.15s;
  }

  :where(.lines) :global(.line:hover .native-toggle) {
    opacity: 1;
  }

  :where(.lines) :global(.native-toggle:hover),
  :where(.lines) :global(.native-toggle.active) {
    color: var(--accent);
    border-color: var(--accent);
    opacity: 1;
  }

  :where(.lines) :global(.native-text) {
    margin: 0.15rem 0 0;
    font-size: 0.95rem;
    line-height: 1.45;
    color: var(--text-secondary);
    word-break: break-word;
    /* Hidden by default; revealed on glyph hover (desktop) or explicit toggle. */
    display: none;
  }

  :where(.lines) :global(.native-text.native-shown) {
    display: block;
  }

  :where(.lines) :global(.line.active) {
    border-inline-start-color: var(--accent);
    background: color-mix(in srgb, var(--accent) 9%, var(--bg-primary));
  }

  :where(.lines) :global(.line.active .text) {
    color: var(--text-primary);
  }

  :where(.lines) :global(.line.find-match) {
    box-shadow: inset 0 0 0 1px var(--warning);
    background: color-mix(in srgb, var(--warning) 9%, var(--bg-primary));
  }

  :where(.lines) :global(.line.active::before) {
    color: var(--accent);
  }

  @media (max-width: 768px) {
    .controls-summary { gap: 0.3rem; }
    .tool-btn, .follow-toggle { min-height: 36px; padding-inline: 0.5rem; }

    .controls-detail {
      width: 100%;
      padding-top: 0.4rem;
      flex-direction: column;
      align-items: flex-start;
    }

    .track-picker {
      width: 100%;
      align-items: flex-start;
      flex-direction: column;
    }

    .track-picker select {
      min-width: 0;
      width: 100%;
    }

    .offset-adjuster {
      width: 100%;
      align-items: stretch;
      flex-direction: column;
      gap: 0.3rem;
    }

    .offset-buttons {
      width: 100%;
    }

    .offset-buttons button {
      flex: 1 1 0;
      padding: 0.55rem 0.4rem;
      font-size: 0.9rem;
      min-height: 40px;
    }

    .offset-value {
      flex: 1.4 1 0;
      min-width: 0;
    }
  }

  :where(.lines) :global(.line.past .text) {
    color: var(--text-secondary);
  }

  :where(.lines) :global(.line.future .text) {
    color: var(--text-primary);
  }

  /* ── Mobile ── */
  @media (max-width: 768px) {
    .timeline-container {
      padding: 0;
    }

    .controls {
      padding: 0.45rem 0.55rem;
    }

    .lines {
      padding: 0.2rem;
    }

    :where(.lines) :global(.line) {
      padding: 0.95rem 0.55rem;
      gap: 0.45rem;
      min-height: 56px;
    }

    :where(.lines) :global(.line::before) {
      font-size: 0.65rem;
      min-width: 2.6rem;
    }

    :where(.lines) :global(.line .text) {
      font-size: 1.18rem;
      line-height: 1.6;
    }

    :where(.lines) :global(.native-text) {
      font-size: 1.05rem;
      line-height: 1.5;
    }

    /* Bigger tap target on touch devices. */
    :where(.lines) :global(.native-toggle) {
      padding: 0.35rem 0.45rem;
      opacity: 0.8;
    }

  }
</style>
