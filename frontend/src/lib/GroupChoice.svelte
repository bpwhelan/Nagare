<script>
  export let prompt;
  export let choice = null;
  export let watch = false;
  export let disabled = false;

  function select(value) {
    choice = value === '' ? null : {
      target_note_id: value === 'separate' ? null : Number(value),
      order: prompt.order,
      overwrite: prompt.overwrite,
      delete_duplicate: prompt.delete_duplicate,
    };
  }
</script>

{#if prompt}
  <div class="group-choices">
    {#if prompt.error}<p role="status">{prompt.error}</p>{/if}
    {#if prompt.candidates.length}
      <label>Duplicate note
        <select {disabled} value={choice ? choice.target_note_id ?? 'separate' : ''} on:change={e => select(e.currentTarget.value)}>
          <option value="" disabled>Choose an original note</option>
          <option value="separate">{prompt.resuming ? 'Keep duplicate and finish separately' : 'Keep as a separate note'}</option>
          {#each prompt.candidates as candidate}
            <option value={candidate.note_id}>#{candidate.note_id} · {candidate.sentence || 'Empty sentence'}{candidate.tags.length ? ' · ' + candidate.tags.join(', ') : ''}</option>
          {/each}
        </select>
      </label>
      {#if choice?.target_note_id}
        <label><input type="checkbox" disabled={disabled || prompt.resuming} bind:checked={choice.overwrite} /> Overwrite populated context fields</label>
        {#if !choice.overwrite}
          <label>New context position
            <select disabled={disabled || prompt.resuming} bind:value={choice.order}><option value="front">Front</option><option value="back">Back</option></select>
          </label>
        {/if}
        <label><input type="checkbox" {disabled} bind:checked={choice.delete_duplicate} /> Delete the new note after merging</label>
      {/if}
    {/if}
    {#if prompt.watch_enabled}
      <label><input type="checkbox" {disabled} bind:checked={watch} /> Watch for later encounters</label>
    {/if}
  </div>
{/if}

<style>
  .group-choices { display: grid; gap: .55rem; }
  .group-choices:empty { display: none; }
  label { display: flex; align-items: center; flex-wrap: wrap; gap: .45rem; font-size: .875rem; }
  select { max-width: 100%; min-width: 0; }
  p { margin: 0; }
</style>
