import { formatTime } from './utils.js';

// Keep the complete transcript in the DOM for browser Find, selection, keyboard
// navigation and dictionary extensions. A Svelte block per row otherwise retains
// tens of thousands of effects/closures/listeners for a long audiobook.
export function subtitleRows(node, initial) {
  let options;
  let rows = [];
  let ends = [];
  let pastCount = 0;
  let activeIndex = null;
  let nativeShown = new Set();
  let hoveredNative = null;
  const template = document.createElement('template');
  template.innerHTML = '<div class="line" role="button" tabindex="0"><div class="line-body"><p class="text"></p></div></div>';
  const nativeTemplate = document.createElement('template');
  nativeTemplate.innerHTML = '<button type="button" class="native-toggle" aria-label="Toggle native-language line" title="Show native-language subtitle" aria-pressed="false"><svg viewBox="0 0 20 20" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" aria-hidden="true"><line x1="4" y1="7" x2="16" y2="7" /><line x1="4" y1="12" x2="12" y2="12" /></svg></button>';

  function setNativeVisibility(index) {
    const row = rows[index];
    if (!row) return;
    const shown = nativeShown.has(index);
    row.querySelector('.native-text')?.classList.toggle('native-shown', shown || hoveredNative === index);
    const toggle = row.querySelector('.native-toggle');
    toggle?.classList.toggle('active', shown);
    toggle?.setAttribute('aria-pressed', String(shown));
  }

  function setClass(index) {
    const row = rows[index];
    if (!row) return;
    const active = index === options.activeIndex;
    const past = !active && options.lines[index].end_ms < options.positionMs;
    row.classList.toggle('active', active);
    row.classList.toggle('past', past);
    row.classList.toggle('future', !active && !past);
  }

  function countPast(position) {
    let low = 0, high = ends.length;
    while (low < high) {
      const mid = (low + high) >>> 1;
      if (ends[mid].time < position) low = mid + 1;
      else high = mid;
    }
    return low;
  }

  function update(next) {
    const previous = options;
    options = next;
    const linesChanged = previous?.lines !== next.lines;
    const nativeChanged = previous?.nativeTextByLine !== next.nativeTextByLine;
    if (previous?.nativeTrack !== next.nativeTrack) {
      nativeShown.clear();
      hoveredNative = null;
    }

    if (linesChanged || nativeChanged) {
      // Update in place: a timing adjustment or identical server snapshot must
      // not discard selection or markup inserted by a dictionary extension.
      while (rows.length > next.lines.length) {
        const row = rows.pop();
        row.nextSibling?.remove(); // Plain newline keeps copied lines separated.
        row.remove();
      }
      const fragment = document.createDocumentFragment();
      for (let index = 0; index < next.lines.length; index++) {
        const line = next.lines[index];
        let row = rows[index];
        if (!row) {
          row = template.content.firstElementChild.cloneNode(true);
          row.dataset.index = index;
          rows.push(row);
          fragment.append(row, document.createTextNode('\n'));
        }
        row.dataset.ts = formatTime(line.start_ms);
        if (!previous || previous.lines[index]?.text !== line.text) {
          // Preserve the subtitle markup supported by the existing {@html} view.
          row.querySelector('.text').innerHTML = line.text.replace(/\n/g, '<br>');
        }
        const nativeText = next.nativeTextByLine[index] || '';
        if (!previous || previous.nativeTextByLine[index] !== next.nativeTextByLine[index]) {
          row.querySelector('.native-text')?.remove();
          row.querySelector('.native-toggle')?.remove();
          row.classList.toggle('has-native', !!nativeText);
          if (nativeText) {
            const text = document.createElement('p');
            text.className = 'native-text';
            text.innerHTML = nativeText.replace(/\n/g, '<br>');
            row.firstElementChild.append(text);
            row.append(nativeTemplate.content.firstElementChild.cloneNode(true));
          }
        }
        setNativeVisibility(index);
        setClass(index);
      }
      node.append(fragment);
      // End times need not be sorted even when start times are (overlapping cues).
      if (linesChanged) ends = next.lines.map((line, index) => ({ time: line.end_ms, index })).sort((a, b) => a.time - b.time);
      pastCount = countPast(next.positionMs);
    } else {
      // A normal playback tick touches only cues crossed since the last tick.
      const nextPastCount = countPast(next.positionMs);
      for (let i = Math.min(pastCount, nextPastCount); i < Math.max(pastCount, nextPastCount); i++) setClass(ends[i].index);
      pastCount = nextPastCount;
      if (activeIndex !== next.activeIndex) {
        setClass(activeIndex);
        setClass(next.activeIndex);
      }
    }
    activeIndex = next.activeIndex;
    if (linesChanged || previous?.matchIndex !== next.matchIndex) {
      rows[previous?.matchIndex]?.classList.remove('find-match');
      rows[next.matchIndex]?.classList.add('find-match');
    }
    if (linesChanged || previous?.navigationDisabled !== next.navigationDisabled) {
      for (const row of rows) row.setAttribute('aria-disabled', String(next.navigationDisabled));
    }
  }

  function target(event) {
    const element = event.target instanceof Element ? event.target : event.target?.parentElement;
    const row = element?.closest('.line[data-index]');
    if (row?.parentElement !== node) return null;
    return { row, index: Number(row.dataset.index), toggle: element.closest('.native-toggle') };
  }

  const listeners = {
    click(event) {
      const hit = target(event);
      if (!hit) return;
      if (hit.toggle) {
        event.stopPropagation();
        if (nativeShown.has(hit.index)) nativeShown.delete(hit.index);
        else nativeShown.add(hit.index);
        setNativeVisibility(hit.index);
      } else options.onLineClick(options.lines[hit.index]);
    },
    keyup(event) {
      const hit = target(event);
      // Native buttons already generate a click for Enter/Space.
      if (hit && !hit.toggle && event.key === 'Enter') options.onLineClick(options.lines[hit.index]);
    },
    pointerdown(event) {
      const hit = target(event);
      if (hit && !hit.toggle) options.onPointerDown(event);
    },
    pointerup(event) { if (target(event)) options.onPointerUp(event); },
    pointercancel(event) { if (target(event)) options.onPointerCancel(event); },
    mouseover(event) {
      const hit = target(event);
      if (!hit) return;
      if (!hit.row.contains(event.relatedTarget)) options.onLineEnter(hit.index);
      if (hit.toggle && !hit.toggle.contains(event.relatedTarget)) {
        hoveredNative = hit.index;
        setNativeVisibility(hit.index);
      }
    },
    mouseout(event) {
      const hit = target(event);
      if (!hit) return;
      if (!hit.row.contains(event.relatedTarget)) options.onLineLeave(hit.index);
      if (hit.toggle && !hit.toggle.contains(event.relatedTarget)) {
        hoveredNative = null;
        setNativeVisibility(hit.index);
      }
    },
  };
  for (const [type, listener] of Object.entries(listeners)) node.addEventListener(type, listener);
  update(initial);
  return {
    update,
    destroy() {
      for (const [type, listener] of Object.entries(listeners)) node.removeEventListener(type, listener);
      rows = [];
      ends = [];
      nativeShown.clear();
      options = null;
    },
  };
}
