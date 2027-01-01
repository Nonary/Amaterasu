<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import { ApiError, apiGet, apiPost, clearCsrfToken } from '@/api/client';

const { request } = defineProps<{ request: string }>();
type Step = 'loading' | 'login' | 'review' | 'done' | 'closed';
type Pending = { ticket: number; host: string; peer: string };
const step = ref<Step>('loading');
const pending = ref<Pending>();
const username = ref('');
const password = ref('');
const remember = ref(false);
const name = ref('');
const busy = ref(false);
const error = ref('');
const message = ref('');
const validName = computed(() => name.value.trim().length > 0 &&
  new TextEncoder().encode(name.value).length <= 128 &&
  !/[\u0000-\u001f\u007f-\u009f]/.test(name.value));

function closed(reason = 'This request has closed. Start pairing again in Tsuki.') {
  pending.value = undefined;
  step.value = 'closed';
  message.value = reason;
}

async function review() {
  const result = await apiPost<Pending>('/api/pairing/qr', { action: 'review', request });
  if (!Number.isSafeInteger(result.ticket) || !result.host || !result.peer) return closed();
  pending.value = result;
  step.value = 'review';
}

async function run(action: () => Promise<void>) {
  if (busy.value) return;
  busy.value = true;
  error.value = '';
  try {
    await action();
  } catch (cause) {
    if (cause instanceof ApiError && cause.status === 401) {
      error.value = step.value === 'login' ? 'Check your username and password.' : 'Sign in to continue.';
      step.value = 'login';
    } else if (cause instanceof ApiError && cause.status === 403) {
      error.value = 'In Pair a device on the host, allow phone confirmation for this request. Then try again within 90 seconds.';
    } else if (cause instanceof ApiError && cause.status === 429) {
      error.value = 'Too many attempts. Wait a minute and try again.';
    } else if (cause instanceof ApiError && cause.status === 409) {
      closed();
    } else {
      closed('Could not confirm this request. Check Tsuki before trying again.');
    }
  } finally {
    password.value = '';
    busy.value = false;
  }
}

onMounted(() => run(async () => {
  if (location.protocol !== 'https:' || !/^[a-f0-9]{64}$/.test(request)) return closed();
  const status = await apiGet<{ authenticated: boolean; credentials_configured: boolean }>('/api/auth/status');
  if (!status.credentials_configured) return closed('Set up your administrator account on the host first.');
  if (status.authenticated) await review();
  else step.value = 'login';
}));

function login() {
  void run(async () => {
    await apiPost('/api/auth/login', {
      username: username.value.trim(), password: password.value, remember_me: remember.value, request,
    });
    clearCsrfToken();
    await review();
  });
}

function decide(approve: boolean) {
  const ticket = pending.value?.ticket;
  if (step.value !== 'review' || !ticket || (approve && !validName.value)) return;
  void run(async () => {
    const reply = await apiPost<{status: boolean}>('/api/pairing/qr', {
      request, ticket, ...(approve ? { action: 'approve', name: name.value.trim() } : { action: 'deny' }),
    });
    if (reply.status !== true) return closed();
    step.value = 'done';
    pending.value = undefined;
    message.value = approve ? 'Approved. Return to Tsuki to finish pairing.' : 'Pairing denied.';
  });
}
</script>

<template>
  <main class="phone-pair">
    <section class="login-card">
      <div class="brand"><span class="brand-symbol" aria-hidden="true"></span>Amaterasu</div>
      <p v-if="step === 'loading'" role="status">Checking pairing request…</p>
      <form v-else-if="step === 'login'" class="auth-form" @submit.prevent="login">
        <h1>Sign in to review pairing</h1>
        <p>Check the host address first. For a self-signed certificate, verify its fingerprint
          in Devices → Pair a device on the host, or use the PIN there.</p>
        <label class="vs-field">Username
          <input class="vs-input" v-model="username" autocomplete="username" required />
        </label>
        <label class="vs-field">Password
          <input class="vs-input" v-model="password" type="password" autocomplete="current-password" required />
        </label>
        <label class="vs-checkbox"><input type="checkbox" v-model="remember" />Remember me</label>
        <button class="button button--primary" type="submit" :disabled="busy">Sign in</button>
      </form>
      <form v-else-if="step === 'review' && pending" class="auth-form" @submit.prevent>
        <h1>Pair with {{ pending.host }}?</h1>
        <p>Allow Tsuki at <strong>{{ pending.peer }}</strong> to stream from this PC.
          Only approve a code you scanned directly from your device.</p>
        <label class="vs-field">Client name
          <input class="vs-input" v-model="name" required maxlength="128" autocomplete="off"
            placeholder="Living room Steam Deck" :disabled="busy" />
        </label>
        <p v-if="name && !validName" role="alert">Enter a name of up to 128 bytes without control characters.</p>
        <button class="button button--primary" type="button" :disabled="busy || !validName" @click="decide(true)">Approve pairing</button>
        <button class="button" type="button" :disabled="busy" @click="decide(false)">Deny</button>
      </form>
      <p v-else role="status">{{ message }}</p>
      <div v-if="error" class="form-error" role="alert">{{ error }}</div>
    </section>
  </main>
</template>

<style scoped>
.phone-pair {
  display: grid;
  min-height: 100dvh;
  padding: 1rem;
  place-items: center;
  overflow-wrap: anywhere;
}
.phone-pair .login-card { width: min(100%, 26rem); min-width: 0; display: grid; gap: 1.25rem; }
.phone-pair h1 { font-size: 1.5rem; line-height: 1.2; margin: 0; }
.phone-pair input.vs-input { font-size: 1rem; }
.phone-pair button { min-height: 46px; }
</style>
