import './owner.css';

// Keep pending approvals in memory. A proof belongs to exactly one retry
// of the original request and must never enter the store or navigation URL.
export type OwnerChallenge = {
  action: string;
  challenge: string;
  registration: boolean;
  offline: boolean;
  operatorRecovery?: boolean;
  options?: { publicKey: unknown };
};

export function showOwnerCodes(codes: string[]): Promise<void> {
  return new Promise((resolve) => {
    const dialog = document.createElement('dialog');
    dialog.className = 'owner-dialog';
    dialog.innerHTML = '<h2>Save your one-time owner codes</h2><p>Keep these codes in a password manager on another device. Each code works once on this host while streaming is idle. You need one to enroll a passkey or recover owner access.</p><textarea readonly rows="8" aria-label="One-time owner codes"></textarea><button class="vs-button vs-button--primary">I saved my codes</button>';
    dialog.querySelector('textarea')!.value = codes.join('\n');
    dialog.querySelector('button')!.onclick = () => dialog.close();
    dialog.oncancel = (e) => e.preventDefault();
    dialog.onclose = () => { dialog.remove(); resolve(); };
    document.body.append(dialog);
    dialog.showModal();
  });
}

export function ownerPrompt(action: string, canUseKey: boolean, canUseCode: boolean, recoveryId?: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const dialog = document.createElement('dialog');
    dialog.className = 'owner-dialog';
    dialog.innerHTML = '<form method="dialog"><h2>Verify owner access</h2><p></p><button class="vs-button vs-button--primary" value="passkey" type="button">Use passkey</button><label>One-time owner code<input class="vs-input" type="password" autocomplete="off" maxlength="32" required pattern="[A-Fa-f0-9]{32}"></label><button class="vs-button vs-button--primary" value="code">Use code</button><button class="vs-button" type="button" value="cancel">Cancel</button></form>';
    dialog.querySelector('p')!.textContent = 'Confirm ' + action + ' on ' + location.host + '. Only approve a change you just requested.';
    if (canUseCode && recoveryId && /^[0-9a-f]{64}$/.test(recoveryId)) {
      const details = document.createElement('details');
      const summary = document.createElement('summary');
      summary.textContent = 'Lost all codes and passkeys?';
      const help = document.createElement('p');
      help.textContent = 'On this host, use the administrator recovery tool with the new account name and this request ID. Enter its one-time code here within 90 seconds. Start again if the request expires.';
      const request = document.createElement('textarea');
      request.readOnly = true;
      request.setAttribute('aria-label', 'Local recovery request ID');
      request.value = recoveryId;
      details.append(summary, help, request);
      dialog.querySelector('p')!.after(details);
    }
    const key = dialog.querySelector<HTMLButtonElement>('[value=passkey]')!;
    key.hidden = !canUseKey;
    key.onclick = () => dialog.close('passkey');
    dialog.querySelector('label')!.hidden = !canUseCode;
    dialog.querySelector<HTMLButtonElement>('[value=code]')!.hidden = !canUseCode;
    dialog.querySelector<HTMLButtonElement>('[value=cancel]')!.onclick = () => dialog.close('cancel');
    dialog.onclose = () => {
      dialog.remove();
      if (dialog.returnValue === 'passkey' && canUseKey) resolve('');
      else if (dialog.returnValue === 'code' && canUseCode) resolve(dialog.querySelector('input')!.value.toLowerCase());
      else reject(new Error('Owner verification cancelled.'));
    };
    document.body.append(dialog);
    dialog.showModal();
  });
}

export async function approve(change: OwnerChallenge, headers: Headers): Promise<void> {
  if (!window.isSecureContext || location.protocol !== 'https:' || window.top !== window)
    throw new Error('Use the trusted HTTPS host console to verify this request.');
  headers.delete('X-Owner-Code');
  headers.set('X-Owner-Challenge', change.challenge);
  if (!change.registration) {
    const code = await ownerPrompt(change.action, !!change.options, change.offline, change.operatorRecovery ? change.challenge : undefined);
    if (code) {
      headers.set('X-Owner-Code', code);
      return;
    }
  }
  if (!change.options || typeof PublicKeyCredential === 'undefined' || !PublicKeyCredential.parseRequestOptionsFromJSON)
    throw new Error('Use a current passkey-compatible browser on the enrolled HTTPS domain.');
  const key = change.registration
    ? await navigator.credentials.create({ publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(change.options.publicKey as PublicKeyCredentialCreationOptionsJSON) })
    : await navigator.credentials.get({ publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(change.options.publicKey as PublicKeyCredentialRequestOptionsJSON) });
  if (!(key instanceof PublicKeyCredential)) throw new Error('Owner verification cancelled.');
  const bytes = new TextEncoder().encode(JSON.stringify(key.toJSON()));
  const proof = btoa(Array.from(bytes, b => String.fromCharCode(b)).join('')).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  headers.set('X-Owner-Proof', proof);
}
