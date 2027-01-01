<script setup lang="ts">
import { onMounted, ref } from 'vue';
import { apiGet, apiPost, apiRequest, ApiError } from '@/api/client';
import { ownerPrompt, showOwnerCodes } from '@/api/owner';

type Security = { role: string; rp: string | null; enrolled: boolean; domain: string | null; internetReady: boolean };
type Event = { time: number; event: string; role: string; outcome: string; actor: string };
const state = ref<Security>();
const events = ref<Event[]>([]);
type Network = { web_ui_access: 'pc' | 'network' | 'internet'; revision: number };
const network = ref<Network>();
const notice = ref('');
const busy = ref(false);
async function load() {
  state.value = await apiGet<Security>('/api/security');
  if (state.value.role === 'local') {
    events.value = (await apiGet<Event[]>('/api/security/events')).reverse();
    const { web_ui_access, revision } = await apiGet<Network>('/api/config');
    network.value = { web_ui_access, revision };
  }
}
onMounted(() => load().catch(() => { notice.value = 'Owner verification is unavailable on this host version.'; }));
async function changeScope(scope: Network['web_ui_access']) {
  if (busy.value || !network.value) return;
  busy.value = true;
  try {
    const result = await apiRequest<{ restartRequired: boolean }>('/api/config', {
      method: 'PATCH',
      headers: { 'If-Match': '"' + network.value.revision + '"' },
      json: { web_ui_access: scope },
    });
    await load();
    notice.value = result.restartRequired
      ? 'Scope saved. Restart the host when streaming is idle to refresh listeners.'
      : 'Scope saved.';
  } catch (error) {
    notice.value = (error instanceof ApiError && (error.payload as {error?:string})?.error) ||
      'Could not change console access. Refresh and verify the request again.';
  } finally {
    busy.value = false;
  }
}
async function run(action: 'enroll' | 'codes' | 'reset' | 'revoke-all') {
  if (busy.value) return;
  notice.value = '';
  busy.value = true;
  try {
    if (action === 'enroll') {
      const code = await ownerPrompt('passkey enrollment with a saved code', false, true);
      await apiRequest('/api/security/enroll', { method: 'POST', json: {}, headers: { 'X-Owner-Code': code } });
      notice.value = 'Passkey enrolled for this hostname.';
    } else if (action === 'codes') {
      const result = await apiPost<{ownerCodes:string[]}>('/api/security/codes');
      await showOwnerCodes(result.ownerCodes);
    } else {
      const warning = action === 'reset' ? 'Remove all passkeys and revoke every session and API token? Internet administration will close. Keep your unused owner codes.' : 'Sign out every browser and revoke all API tokens?';
      if (!window.confirm(warning)) return;
      await apiPost('/api/security/' + action);
      window.location.reload();
      return;
    }
    await load();
  } catch (e) {
    notice.value = (e instanceof ApiError && (e.payload as {error?:string})?.error) ||
      'Verification did not finish. Use a fresh code or passkey on a trusted HTTPS origin. A code submitted for enrollment is consumed even if you cancel.';
  } finally { busy.value = false; }
}
</script>

<template>
  <section class="vs-surface owner-security" aria-labelledby="owner-security-title">
    <h2 id="owner-security-title">Owner security</h2>
    <template v-if="state">
      <p>Session · {{ state.role }}. Internet administration requires a trusted HTTPS domain and a passkey registered for that exact domain.</p>
      <template v-if="state.role === 'local'">
        <p v-if="state.rp">Passkey for {{ state.rp }} · {{ state.enrolled ? 'enrolled' : 'not enrolled' }}</p>
        <p v-else>Open the host console using HTTPS on localhost or the configured domain to enroll a passkey. Verify the host certificate first.</p>
        <p v-if="state.domain">Internet domain · {{ state.domain }} · {{ state.internetReady ? 'credential ready' : 'enroll on this host first' }}</p>
        <p>Use a saved one-time code while streaming is idle. For an upgrade or lost codes, provision local recovery in the host service before continuing.</p>
        <div class="owner-actions">
          <button class="vs-button vs-button--primary" :disabled="busy || !state.rp" @click="run('enroll')">Add passkey</button>
          <button class="vs-button" :disabled="busy" @click="run('codes')">Replace owner codes</button>
          <button class="vs-button" :disabled="busy" @click="run('revoke-all')">Revoke sessions and tokens</button>
          <button class="vs-button" :disabled="busy" @click="run('reset')">Remove all passkeys</button>
        </div>
        <details v-if="network">
          <summary>Console access · {{ network.web_ui_access === 'pc' ? 'This host' : network.web_ui_access === 'internet' ? 'Internet requested' : 'Private network' }}</summary>
          <p>Internet access makes this console public. With UPnP enabled it can also create a router mapping. Streaming does not require public console access.</p>
          <div class="owner-actions">
            <button class="vs-button" :disabled="busy || network.web_ui_access === 'pc'" @click="changeScope('pc')">This host only</button>
            <button class="vs-button" :disabled="busy || network.web_ui_access === 'network'" @click="changeScope('network')">Private network</button>
            <button class="vs-button" :disabled="busy || !state.internetReady" @click="changeScope('internet')">Authorize Internet access</button>
          </div>
        </details>
        <details>
          <summary>Security events · last {{ events.length }}</summary>
          <button class="vs-button" @click="load">Refresh</button>
          <ol><li v-for="(event,i) in events" :key="i">{{ new Date(event.time*1000).toLocaleString() }} · {{ event.role }} · {{ event.event }} · {{ event.outcome }} · {{ event.actor }}</li></ol>
        </details>
      </template>
    </template>
    <p v-if="notice" role="status">{{ notice }}</p>
  </section>
</template>
<style scoped>
.owner-security { display:grid; gap:1rem; padding:1.25rem; }
.owner-actions { display:flex; flex-wrap:wrap; gap:.75rem; }
</style>
