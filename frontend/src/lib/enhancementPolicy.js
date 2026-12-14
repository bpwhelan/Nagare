export function needsGroupChoice(card) {
  return Boolean(card?.grouping?.candidates?.length && !card.grouping.auto_merge);
}

export function defaultGroupChoice(prompt) {
  if (!prompt?.auto_merge || !prompt.candidates.length) return null;
  return { target_note_id: prompt.candidates[0].note_id, order: prompt.order,
    overwrite: prompt.overwrite, delete_duplicate: prompt.delete_duplicate };
}

export function shouldAutoEnhance(card, autoApprove) {
  return card?.source === 'pending' && !needsGroupChoice(card) && (autoApprove || card.skip_confirmation === true);
}

export function needsConfirmation(card, autoApprove) {
  return card?.source === 'retry' || (card?.source === 'defaults_applied' && !autoApprove)
    || (card?.source === 'pending' && !shouldAutoEnhance(card, autoApprove));
}
