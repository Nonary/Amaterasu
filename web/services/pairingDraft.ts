// A desktop notification can suggest a label, never a PIN or approval. Keep
// it out of router history and persistent storage, including across sign-in.
let draft: { ticket: number; name: string } | undefined;

export function capturePairingDraft(): void {
  if (location.pathname !== '/pair' || !location.hash.startsWith('#ticket=')) return;
  const params = new URLSearchParams(location.hash.slice(1));
  history.replaceState(history.state, '', '/pair');
  const ticket = Number(params.get('ticket'));
  const name = params.get('name')?.trim() ?? '';
  if (!Number.isSafeInteger(ticket) || ticket < 1) return;
  if (new TextEncoder().encode(name).length > 96 || /[\p{Cc}]/u.test(name) || /^\d+$/.test(name)) return;
  draft = { ticket, name };
}

export function takePairingDraft(): typeof draft {
  const value = draft;
  draft = undefined;
  return value;
}
