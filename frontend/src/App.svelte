<script>
  import { onMount, onDestroy } from 'svelte';
  import { fade } from 'svelte/transition';
  import { connectWebSocket, disconnect, resyncFromBackground } from './lib/websocket.js';
  import { getConfig, getDialogByCardId, getDialogByNoteId, getState } from './lib/api.js';
  import {
    ankiStatus,
    ankiNotice,
    applyMiningConfig,
    connected,
    currentView,
    dialogCard,
    durationMs,
    enhancementFlash,
    enhancementQueue,
    nowPlayingTitle,
    pendingCards,
    positionMs,
    route,
    sessionState,
    showErrorToast,
    syncPositionFromSessionState,
    syncRouteFromLocation,
  } from './lib/stores.js';
  import { formatTimeFull } from './lib/utils.js';
  import { startYomitanObserver, stopYomitanObserver } from './lib/yomitan.js';
  import SessionSelector from './lib/SessionSelector.svelte';
  import SubtitleTimeline from './lib/SubtitleTimeline.svelte';
  import EnrichDialog from './lib/EnrichDialog.svelte';
  import AutoEnhance from './lib/AutoEnhance.svelte';
  import ToastContainer from './lib/ToastContainer.svelte';
  import MediaRemote from './lib/MediaRemote.svelte';
  import AudioTrackModal from './lib/AudioTrackModal.svelte';
  import NagareIcon from './lib/NagareIcon.svelte';

  let lastRouteKey = null;
  let routeRequestId = 0;
  let foregroundRecoveryId = 0;
  let lastForegroundRecoveryAt = 0;
  let foregroundRecoveryTimers = [];
  const loadView = {
    history: () => import('./lib/HistoryPage.svelte'),
    config: () => import('./lib/ConfigPage.svelte'),
    review: () => import('./lib/SessionReview.svelte'),
    word_mining: () => import('./lib/WordMining.svelte'),
  };

  function showView(view) {
    if (location.pathname !== '/') {
      history.pushState({}, '', '/');
      syncRouteFromLocation();
    }
    currentView.set(view);
    mobileChrome = false;
  }

  const FOREGROUND_RECOVERY_DEBOUNCE_MS = 500;
  const FOREGROUND_RECOVERY_DELAYS_MS = [0, 700, 2000];

  let mobileChrome = false;

  function clearForegroundRecoveryTimers() {
    for (const timer of foregroundRecoveryTimers) {
      clearTimeout(timer);
    }
    foregroundRecoveryTimers = [];
  }

  async function refreshForegroundPosition(recoveryId) {
    try {
      const state = await getState();
      if (recoveryId !== foregroundRecoveryId) return;

      sessionState.set(state);
      syncPositionFromSessionState(state);
    } catch (e) {
      console.warn('Failed to refresh playback position after foregrounding:', e);
    }
  }

  function handlePageVisible() {
    if (document.visibilityState !== 'visible') return;

    const now = Date.now();
    if (now - lastForegroundRecoveryAt < FOREGROUND_RECOVERY_DEBOUNCE_MS) return;

    lastForegroundRecoveryAt = now;
    const recoveryId = ++foregroundRecoveryId;
    resyncFromBackground();

    clearForegroundRecoveryTimers();
    foregroundRecoveryTimers = FOREGROUND_RECOVERY_DELAYS_MS.map(delay =>
      setTimeout(() => refreshForegroundPosition(recoveryId), delay)
    );
  }

  onMount(async () => {
    startYomitanObserver();
    connectWebSocket();
    syncRouteFromLocation();

    // Re-sync with the server session when the tab is foregrounded again — mobile
    // browsers suspend timers/sockets in the background, leaving subs out of sync.
    document.addEventListener('visibilitychange', handlePageVisible);
    window.addEventListener('pageshow', handlePageVisible);
    window.addEventListener('focus', handlePageVisible);

    try {
      const config = await getConfig();
      applyMiningConfig(config.mining || {});
    } catch (e) {
      console.error('Failed to load initial app state:', e);
    }
  });

  onDestroy(() => {
    document.removeEventListener('visibilitychange', handlePageVisible);
    window.removeEventListener('pageshow', handlePageVisible);
    window.removeEventListener('focus', handlePageVisible);
    clearForegroundRecoveryTimers();
    disconnect();
    stopYomitanObserver();
  });

  $: progressPct = $durationMs > 0 ? ($positionMs / $durationMs) * 100 : 0;
  $: showAnkiWarning = $ankiStatus.state === 'disconnected';
  $: showEnhancementBanner = $enhancementQueue.length > 0;
  $: enhancementBannerTitle = $enhancementQueue.length === 1 ? 'Enhancing card' : 'Enhancing cards';

  async function hydrateDialogRoute(routeState) {
    const requestId = ++routeRequestId;
    try {
      const result = routeState.name === 'mine_note'
        ? await getDialogByNoteId(routeState.noteId)
        : await getDialogByCardId(routeState.cardId);

      if (requestId !== routeRequestId) return;

      if (!result?.ok || !result.dialog) {
        dialogCard.set(null);
        showErrorToast(result?.error || 'Could not load that note');
        history.replaceState({}, '', '/');
        syncRouteFromLocation();
        return;
      }

      dialogCard.set(result.dialog);
      currentView.set('timeline');
    } catch (e) {
      if (requestId !== routeRequestId) return;
      dialogCard.set(null);
      showErrorToast(e.message || 'Could not load that note');
      history.replaceState({}, '', '/');
      syncRouteFromLocation();
    }
  }

  $: routeKey = $route.name === 'mine_note'
    ? `note:${$route.noteId}`
    : $route.name === 'mine_card'
      ? `card:${$route.cardId}`
      : $route.name === 'review' ? `review:${$route.sessionId}`
      : $route.name === 'word_mining' ? `words:${$route.historyId}` : 'home';

  $: if (routeKey !== lastRouteKey) {
    lastRouteKey = routeKey;
    routeRequestId++;
    if ($route.name === 'word_mining') {
      dialogCard.set(null);
      currentView.set('word_mining');
    } else if ($route.name === 'review') {
      dialogCard.set(null);
      currentView.set('review');
    } else if (routeKey === 'home') {
      dialogCard.set(null);
      if (['review', 'word_mining'].includes($currentView)) currentView.set('history');
    } else {
      hydrateDialogRoute($route);
    }
  }
</script>

<svelte:window on:popstate={syncRouteFromLocation} />

<div class="app" class:review-open={['review', 'word_mining'].includes($currentView)}>
  <!-- Top bar -->
  <header class="topbar">
    <!-- Desktop: full topbar always. Mobile-playing: compact. Mobile-paused: compact. -->
    <div class="topbar-left">
      <h1 class="logo"><span class="logo-mark" aria-hidden="true"><NagareIcon /></span> Nagare</h1>
      <div class="connection" class:online={$connected} role="img" aria-label={$connected ? 'Connected' : 'Disconnected'} title={$connected ? 'Connected' : 'Disconnected'}>
        {$connected ? '●' : '○'}
      </div>
      {#if $ankiNotice}
        <span class="card-received" role="status">✓ Card received</span>
      {/if}
      {#if $enhancementFlash}
        <span class="enhance-check" role="status" aria-label="Card enhanced" transition:fade={{ duration: 200 }}>✓</span>
      {/if}
      <SessionSelector />
    </div>
    <div class="topbar-right">
      {#if $pendingCards.length > 0}
        <span class="badge">{$pendingCards.length}</span>
      {/if}
      <nav class="desktop-nav" aria-label="Main navigation">
        <button
          class:active={$currentView === 'timeline'}
          on:click={() => showView('timeline')}
        >
          Subtitles
        </button>
        <button
          class:active={$currentView === 'history'}
          on:click={() => showView('history')}
        >
          History
        </button>
        <button
          class:active={$currentView === 'config'}
          on:click={() => showView('config')}
        >
          Settings
        </button>
      </nav>
    </div>
    <button
      type="button"
      class="mobile-menu-toggle"
      aria-expanded={mobileChrome}
      aria-controls="mobile-navigation"
      aria-label={mobileChrome ? 'Hide navigation' : 'Show navigation'}
      on:click={() => mobileChrome = !mobileChrome}
    >
      {mobileChrome ? 'Close' : '☰ Menu'}
    </button>
    <!-- Mobile compact: show title + time inline when playing -->
    <div class="topbar-np">
      <span class="topbar-np-title">{$nowPlayingTitle}</span>
      <span class="topbar-np-time">{formatTimeFull($positionMs)} / {formatTimeFull($durationMs)}</span>
    </div>
  </header>

  {#if showAnkiWarning}
    <div class="warning-banner">
      <strong>AnkiConnect unavailable.</strong>
      <span>{$ankiStatus.message || 'Open Anki to enable card enrichment.'}</span>
    </div>
  {/if}

  {#if showEnhancementBanner}
    <div class="status-banner processing-banner" role="status" aria-live="polite">
      <span class="spinner" aria-hidden="true"></span>
      <div class="processing-copy">
        <strong>{enhancementBannerTitle}</strong>
        <ul class="processing-list">
          {#each $enhancementQueue as item (item.note_id)}
            <li class:item-running={item.state === 'running'}>{item.message}</li>
          {/each}
        </ul>
      </div>
    </div>
  {/if}

  <!-- Now playing bar (desktop only) -->
  <div class="now-playing">
    <div class="np-info">
      <MediaRemote />
      <span class="np-title">{$nowPlayingTitle}</span>
      <span class="np-time">
        {formatTimeFull($positionMs)} / {formatTimeFull($durationMs)}
      </span>
    </div>
    <div class="np-progress">
      <div class="np-progress-fill" style="width: {progressPct}%"></div>
    </div>
  </div>

  <!-- Mobile navigation opens on demand to keep the reading area steady. -->
  <div id="mobile-navigation" class="mobile-chrome-overlay" class:visible={mobileChrome} inert={!mobileChrome}>
    <nav class="mobile-chrome-nav" aria-label="Main navigation">
      <button
        class:active={$currentView === 'timeline'}
        on:click={() => showView('timeline')}
      >
        Subtitles
        {#if $pendingCards.length > 0}
          <span class="badge">{$pendingCards.length}</span>
        {/if}
      </button>
      <button
        class:active={$currentView === 'history'}
        on:click={() => showView('history')}
      >
        History
      </button>
      <button
        class:active={$currentView === 'config'}
        on:click={() => showView('config')}
      >
        Settings
      </button>
    </nav>
    <div class="mobile-chrome-settings">
      <MediaRemote settingsOnly />
    </div>
  </div>

  <!-- Main content -->
  <main class="content">
    {#if $currentView === 'timeline'}
      <SubtitleTimeline />
    {:else if loadView[$currentView]}
      {#await loadView[$currentView]()}
        <p class="page-status" role="status">Loading…</p>
      {:then page}
        {#if $currentView === 'review' && $route.name === 'review'}
          {#key $route.sessionId}<svelte:component this={page.default} sessionId={$route.sessionId} />{/key}
        {:else if $currentView === 'word_mining' && $route.name === 'word_mining'}
          {#key $route.historyId}<svelte:component this={page.default} historyId={$route.historyId} />{/key}
        {:else if $currentView === 'history' || $currentView === 'config'}
          <svelte:component this={page.default} />
        {/if}
      {:catch}
        <p class="page-status" role="alert">Couldn’t load this view. <button on:click={() => location.reload()}>Reload</button></p>
      {/await}
    {/if}
  </main>

  <!-- Mobile bottom bar: media controls stay available during navigation. -->
  <div class="mobile-bottom-bar">
    <div class="mobile-bottom-remote">
      <MediaRemote compact />
    </div>
    <div class="np-progress mobile-progress">
      <div class="np-progress-fill" style="width: {progressPct}%"></div>
    </div>
  </div>

  <!-- Enrichment dialog (modal overlay) -->
  <EnrichDialog />
  <AutoEnhance />

  <!-- Audio track selection modal -->
  <AudioTrackModal />

  <!-- Toast notifications -->
  <ToastContainer />
</div>

<style>
  :global(#app:has(.review-open)) { width:100%; }
  .review-open .logo { margin:0; }
  .review-open .topbar { padding:10px 20px; }
  .review-open .now-playing, .review-open .mobile-chrome-overlay,
  .review-open .mobile-bottom-bar, .review-open .topbar-np,
  .review-open .mobile-menu-toggle { display:none; }
  .review-open .content { padding:0; overflow:auto; }
  .card-received { font-size:11px; color:#80d9c0; white-space:nowrap; }
  .app {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }

  .topbar {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 0.85rem 1.15rem;
    background: var(--bg-secondary);
    border-bottom: 1px solid var(--border);
    flex-shrink: 0;
  }

  .topbar-left {
    display: flex;
    align-items: center;
    gap: 0.75rem;
  }

  .topbar-right {
    display: flex;
    align-items: center;
    gap: 0.75rem;
  }

  /* Hidden on desktop — only shows on mobile during playback */
  .topbar-np {
    display: none;
  }

  .logo {
    display: inline-flex;
    align-items: center;
    gap: 0.45rem;
    font-size: 1.2rem;
    font-weight: 650;
    letter-spacing: -0.035em;
    white-space: nowrap;
  }

  .logo-mark {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 1.85rem;
    height: 1.85rem;
    flex-shrink: 0;
  }

  .connection {
    font-size: 0.7rem;
    color: var(--accent);
  }

  .connection.online {
    color: var(--success);
  }

  .enhance-check {
    color: var(--success);
    font-weight: 700;
    font-size: 0.95rem;
    line-height: 1;
  }

  .desktop-nav {
    display: flex;
    gap: 0.25rem;
  }

  .desktop-nav button {
    font-size: 0.85rem;
    padding: 0.3rem 0.75rem;
    background: transparent;
    border: none;
    color: var(--text-secondary);
  }

  .desktop-nav button:hover {
    color: var(--text-primary);
    background: var(--bg-hover);
  }

  .desktop-nav button.active {
    color: var(--accent);
    background: color-mix(in srgb, var(--accent) 12%, var(--bg-secondary));
  }

  .badge {
    background: var(--accent);
    color: var(--on-accent);
    font-size: 0.7rem;
    font-weight: 700;
    padding: 0.15rem 0.4rem;
    border-radius: 10px;
    min-width: 1.2rem;
    text-align: center;
  }

  .now-playing {
    background: var(--bg-card);
    border-bottom: 1px solid var(--border);
    flex-shrink: 0;
  }

  .warning-banner {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    padding: 0.6rem 1rem;
    background: color-mix(in srgb, var(--warning) 16%, var(--bg-secondary));
    border-bottom: 1px solid color-mix(in srgb, var(--warning) 45%, var(--border));
    color: var(--text-primary);
    font-size: 0.85rem;
  }

  .warning-banner strong {
    color: var(--warning);
    white-space: nowrap;
  }

  .warning-banner span {
    min-width: 0;
  }

  .status-banner {
    display: flex;
    gap: 0.55rem;
    align-items: center;
    padding: 0.55rem 1rem;
    border-bottom: 1px solid var(--border);
    color: var(--text-primary);
    font-size: 0.84rem;
  }

  .processing-banner {
    background:
      linear-gradient(90deg, rgba(74, 158, 214, 0.12), rgba(74, 158, 214, 0.03)),
      var(--bg-secondary);
    border-bottom-color: color-mix(in srgb, #4a9ed6 45%, var(--border));
  }

  .processing-banner strong {
    color: #7dc7f3;
    white-space: nowrap;
  }

  .processing-copy {
    min-width: 0;
  }

  .processing-list {
    margin: 0.15rem 0 0;
    padding-left: 1rem;
  }

  .processing-list li {
    color: var(--text-secondary);
  }

  .processing-list li.item-running {
    color: var(--text-primary);
  }

  .spinner {
    width: 0.85rem;
    height: 0.85rem;
    border-radius: 999px;
    border: 2px solid rgba(125, 199, 243, 0.25);
    border-top-color: #7dc7f3;
    flex-shrink: 0;
    animation: spin 0.8s linear infinite;
  }

  @keyframes spin {
    to { transform: rotate(360deg); }
  }

  .np-info {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    padding: 0.55rem 1rem;
    font-size: 0.85rem;
  }

  .np-title {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 500;
  }

  .np-time {
    font-variant-numeric: tabular-nums;
    color: var(--text-secondary);
    font-size: 0.8rem;
    flex-shrink: 0;
  }

  .np-progress {
    height: 2px;
    background: var(--bg-primary);
  }

  .np-progress-fill {
    height: 100%;
    background: var(--accent);
    transition: width 0.5s linear;
  }

  .content {
    flex: 1;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .page-status { padding: 1rem; color: var(--text-secondary); }

  /* Hidden on desktop */
  .mobile-menu-toggle,
  .mobile-chrome-overlay {
    display: none;
  }
  .mobile-bottom-bar {
    display: none;
  }

  /* ══════════════════════════════════════
     Mobile layout
     ══════════════════════════════════════ */
  @media (max-width: 768px) {
    .app {
      padding-bottom: 0;
    }

    /* ── Topbar: always visible, compact ── */
    .topbar {
      padding: 0.35rem 0.5rem;
      gap: 0.4rem;
      flex-wrap: wrap;
    }

    .topbar-left {
      gap: 0.4rem;
      min-width: 0;
      flex: 1;
    }

    .logo {
      font-size: 0.9rem;
      flex-shrink: 0;
    }

    .logo-mark {
      width: 1.45rem;
      height: 1.45rem;
    }

    /* Hide desktop nav + now-playing bar on mobile */
    .topbar-right {
      display: none;
    }
    .now-playing {
      display: none;
    }

    .mobile-menu-toggle {
      display: inline-flex;
      align-items: center;
      justify-content: center;
      flex-shrink: 0;
      min-width: 72px;
      min-height: 44px;
      padding: 0.35rem 0.6rem;
      font-size: 0.8rem;
    }

    .mobile-menu-toggle[aria-expanded="true"] {
      color: var(--accent);
      border-color: var(--accent);
    }

    /* Compact now-playing info in topbar */
    .topbar-np {
      display: flex;
      align-items: center;
      gap: 0.4rem;
      flex-basis: 100%;
      min-width: 0;
      padding-top: 0.2rem;
      border-top: 1px solid var(--border);
    }

    .topbar-np-title {
      flex: 1;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
      font-size: 0.78rem;
      font-weight: 500;
      color: var(--text-primary);
    }

    .topbar-np-time {
      font-variant-numeric: tabular-nums;
      font-size: 0.7rem;
      color: var(--text-secondary);
      flex-shrink: 0;
    }

    /* Mobile navigation occupies space only while open. */
    .mobile-chrome-overlay {
      background: var(--bg-secondary);
      border-bottom: 1px solid var(--border);
    }

    .mobile-chrome-overlay.visible {
      display: block;
    }

    .mobile-chrome-nav {
      display: flex;
      border-bottom: 1px solid var(--border);
    }

    .mobile-chrome-nav button {
      flex: 1;
      padding: 0.55rem 0.25rem;
      background: transparent;
      border: none;
      border-radius: 0;
      border-bottom: 2px solid transparent;
      color: var(--text-secondary);
      font-size: 0.82rem;
      min-height: 38px;
      text-align: center;
      -webkit-tap-highlight-color: transparent;
    }

    .mobile-chrome-nav button:hover {
      background: var(--bg-hover);
    }

    .mobile-chrome-nav button.active {
      color: var(--accent);
      border-bottom-color: var(--accent);
    }

    .mobile-chrome-settings {
      padding: 0.3rem 0.5rem;
      border-top: 1px solid var(--border);
    }

    .mobile-bottom-bar {
      display: flex;
      flex-direction: column;
      flex-shrink: 0;
      background: var(--bg-secondary);
      border-top: 1px solid var(--border);
      padding-bottom: env(safe-area-inset-bottom, 0);
    }

    .mobile-bottom-remote {
      padding: 0.25rem 0;
    }

    .mobile-progress {
      height: 3px;
    }

    .warning-banner {
      flex-direction: column;
      align-items: flex-start;
      padding: 0.55rem 0.5rem;
    }

    .status-banner {
      padding: 0.55rem 0.5rem;
      align-items: flex-start;
      flex-wrap: wrap;
    }

    .processing-banner strong {
      flex-basis: calc(100% - 1.4rem);
    }

    .processing-list {
      margin-top: 0.2rem;
    }
  }
</style>
