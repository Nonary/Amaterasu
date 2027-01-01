<script setup lang="ts">
import { computed, onMounted, onBeforeUnmount, ref, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import { useSystemStore } from '@/stores/system';
import { QrcodeSvg } from 'qrcode.vue';
import { takePairingDraft } from '@/services/pairingDraft';
import { pairingLink, qrPassphrase } from '@/utils/clientLinks';

import { ApiError, apiGet, apiPost } from '@/api/client';
import { AppButton, InlineAlert, PageHeader, StatusBadge, UiIcon } from '@/components/ui';

const { t } = useI18n();
const system = useSystemStore();
const client = computed(() => system.metadata?.client);
const links = computed(() => client.value?.features?.links);

interface PairResponse {
  status?: boolean;
}

const requests = ref<{ ticket: number; peer: string }[]>([]);
const ticket = ref<number>();
const phoneTicket = ref<number>();
async function authorizePhone() {
  const current = ticket.value;
  if (!current) return;
  error.value = '';
  try {
    await apiPost('/api/security/phone', { ticket: current });
    phoneTicket.value = current;
    window.setTimeout(() => { if (phoneTicket.value === current) phoneTicket.value = undefined; }, 90000);
  } catch {
    error.value = 'Use the host console to verify the selected phone request.';
  }
}
const certificate = ref('');
let draft = takePairingDraft();
let suggestedName: string | undefined;
let interval: number;
async function refreshTickets() {
  try {
    const data = await apiGet<{ requests: typeof requests.value; certificate_sha256?: string }>('/api/pairing/pending');
    certificate.value = data.certificate_sha256 ?? '';
    requests.value = data.requests;
    if (draft) {
      const suggestion = draft;
      draft = undefined;
      if (ticket.value === undefined && !name.value && !pin.value &&
          requests.value.some(r => r.ticket === suggestion.ticket)) {
        ticket.value = suggestion.ticket;
        name.value = suggestedName = suggestion.name;
      }
    }
    if (!requests.value.some(r => r.ticket === ticket.value))
      ticket.value = requests.value.length === 1 ? requests.value[0].ticket : undefined;
  } catch { error.value = 'Could not load pairing requests.'; }
}
onMounted(() => { void system.refreshHost(); void refreshTickets(); interval = window.setInterval(refreshTickets, 2000); });
onBeforeUnmount(() => window.clearInterval(interval));
const invitationName = ref('');
const invitationPanel = ref<HTMLDetailsElement>();
const passphrase = ref('');
const invitation = ref('');
const qr = ref<{ secret: string; name: string }>();
const address = ref('');
const port = ref(0);
const link = computed(() => qr.value && links.value
  ? pairingLink(links.value, address.value, port.value, invitation.value, qr.value.secret, qr.value.name)
  : '');

function clearInvitation() {
  invitation.value = '';
  qr.value = undefined;
  window.clearTimeout(expiry);
}
function handleInvitationToggle() {
  if (!invitationPanel.value?.open) {
    clearInvitation();
    passphrase.value = '';
    invitationError.value = '';
  }
}
const invitationError = ref('');
const creating = ref(false);
let expiry: number | undefined;
onBeforeUnmount(clearInvitation);

async function invite(scan = false): Promise<void> {
  if (creating.value) return;
  creating.value = true;
  invitationError.value = '';
  clearInvitation();
  const expiresAt = Date.now() + 180_000;
  try {
    const secret = scan ? qrPassphrase() : passphrase.value;
    const result = await apiPost<{ status: boolean; otp: string; ip: string; port: number; name: string }>('/api/otp', {
      deviceName: invitationName.value.trim(),
      passphrase: secret,
    });
    if (!invitationPanel.value?.open) return;
    if (!result.status || !/^\d{4}$/.test(result.otp)) throw new Error();
    invitation.value = result.otp;
    passphrase.value = '';
    if (scan) {
      address.value = result.ip;
      port.value = result.port;
      qr.value = { secret, name: result.name };
    }
    expiry = window.setTimeout(clearInvitation, Math.max(0, expiresAt - Date.now()));
  } catch {
    invitationError.value = t('ui.clientExtensions.inviteError');
  } finally {
    creating.value = false;
  }
}

const name = ref('');
const pin = ref('');
// A replacement request must not inherit another ticket's draft or PIN.
watch(ticket, (_, previous) => {
  if (previous === undefined) return;
  if (name.value === suggestedName) name.value = '';
  suggestedName = undefined;
  pin.value = '';
});
const submitting = ref(false);
const error = ref('');
const pairedName = ref('');

const normalizedPin = computed(() => pin.value.padStart(4, '0'));
const pinIsValid = computed(() => /^\d{1,4}$/.test(pin.value));

function onPinInput(event: Event): void {
  const input = event.target as HTMLInputElement;
  pin.value = input.value.replace(/\D/g, '').slice(0, 4);
  input.value = pin.value;
}

async function submit(): Promise<void> {
  error.value = '';
  pairedName.value = '';

  const friendlyName = name.value.trim();
  if (!friendlyName) {
    error.value = t('ui.pair.error.name_required');
    return;
  }
  if (!pinIsValid.value) {
    error.value = t('ui.pair.error.pin_invalid');
    return;
  }

  submitting.value = true;
  try {
    const response = await apiPost<PairResponse>('/api/pin', {
      pin: normalizedPin.value,
      name: friendlyName, ticket: ticket.value,
    });
    if (response.status !== true) {
      throw new Error(t('ui.pair.error.pin_rejected'));
    }
    pairedName.value = friendlyName;
    pin.value = '';
  } catch (cause) {
    error.value =
      cause instanceof ApiError
        ? t('ui.pair.error.submit')
        : cause instanceof Error
          ? cause.message
          : t('ui.pair.error.submit');
  } finally {
    submitting.value = false;
  }
}

function resetForm(): void {
  name.value = '';
  pin.value = '';
  pairedName.value = '';
  error.value = '';
}
</script>

<template>
  <div class="vs-page vs-page--settings pair-page">
    <PageHeader
      :title="t('ui.pair.page.title')"
      :description="t('ui.pair.page.description')"
    >
      <template #meta>
        <StatusBadge :label="t('ui.pair.page.local_approval')" tone="info" compact />
      </template>
      <template #actions>
        <RouterLink class="vs-button vs-button--secondary" to="/devices">
          <UiIcon name="chevron-left" aria-hidden="true" />
          <span>{{ t('ui.pair.action.back_to_devices') }}</span>
        </RouterLink>
      </template>
    </PageHeader>

    <div class="pair-layout">
      <section class="pair-instructions" aria-labelledby="pair-steps-title">
        <h2 id="pair-steps-title">{{ t('ui.pair.steps.title') }}</h2>
        <ol>
          <li>
            <span>{{ t('ui.pair.steps.number', { number: 1 }) }}</span>
            <div>
              <strong>{{ t('ui.pair.steps.open_moonlight_title') }}</strong>
              <p>{{ t('ui.pair.steps.open_moonlight_description') }}</p>
            </div>
          </li>
          <li>
            <span>{{ t('ui.pair.steps.number', { number: 2 }) }}</span>
            <div>
              <strong>{{ t('ui.pair.steps.start_pairing_title') }}</strong>
              <p>{{ t('ui.pair.steps.start_pairing_description') }}</p>
            </div>
          </li>
          <li>
            <span>{{ t('ui.pair.steps.number', { number: 3 }) }}</span>
            <div>
              <strong>{{ t('ui.pair.steps.approve_title') }}</strong>
              <p>{{ t('ui.pair.steps.approve_description') }}</p>
            </div>
          </li>
        </ol>
        <details v-if="certificate">
          <summary>Verify phone pairing</summary>
          <p>Before signing in on your phone, check that the host certificate has this SHA-256
            fingerprint. If you cannot verify it, enter the PIN here instead.</p>
          <code style="overflow-wrap: anywhere">{{ certificate }}</code>
        </details>
      </section>

      <section class="pair-panel vs-surface" aria-labelledby="pair-form-title">
        <div class="pair-panel__heading">
          <div class="pair-panel__icon" aria-hidden="true"><UiIcon name="devices" :size="20" /></div>
          <div>
            <h2 id="pair-form-title">{{ t('ui.pair.form.title') }}</h2>
            <p>{{ t('ui.pair.form.description') }}</p>
          </div>
        </div>

        <InlineAlert
          v-if="error"
          tone="danger"
          :title="t('ui.pair.alert.failed')"
          announce="assertive"
        >
          {{ error }}
        </InlineAlert>

        <InlineAlert
          v-if="pairedName"
          tone="success"
          :title="t('ui.pair.alert.paired')"
          announce="polite"
        >
          {{ t('ui.pair.notice.connected', { name: pairedName }) }}
          <template #actions>
            <RouterLink class="vs-button vs-button--secondary vs-button--compact" to="/devices">
              {{ t('ui.pair.action.view_devices') }}
            </RouterLink>
            <AppButton
              :label="t('ui.pair.action.pair_another')"
              variant="tertiary"
              size="compact"
              @click="resetForm"
            />
          </template>
        </InlineAlert>

        <form v-if="!pairedName" class="pair-form" novalidate @submit.prevent="submit">
          <label class="vs-field">
            <span class="vs-field__label">Pairing request</span>
            <select v-model="ticket" class="vs-input" required>
              <option :value="undefined" disabled>{{ requests.length ? 'Select a request' : 'Waiting for Moonlight' }}</option>
              <option v-for="r in requests" :key="r.ticket" :value="r.ticket">{{ r.peer }} · {{ r.ticket }}</option>
            </select>
          </label>
          <button v-if="ticket" type="button" class="vs-button" @click="authorizePhone">Allow phone confirmation for this request</button>
          <p v-if="ticket && phoneTicket === ticket" role="status">Confirm on the phone within 90 seconds.</p>
          <label class="vs-field" for="pair-name">
            <span class="vs-field__label">{{ t('pin.device_name') }}</span>
            <input
              id="pair-name"
              v-model="name"
              class="vs-input"
              name="device-name"
              autocomplete="off"
              maxlength="96"
              :placeholder="t('ui.pair.form.name_placeholder')"
              :aria-invalid="error && !name.trim() ? 'true' : undefined"
              required
            />
            <span class="vs-field__helper">{{ t('ui.pair.form.name_helper') }}</span>
          </label>

          <label class="vs-field" for="pair-pin">
            <span class="vs-field__label">{{ t('ui.pair.form.pin_label') }}</span>
            <input
              id="pair-pin"
              class="vs-input pair-pin"
              name="pin"
              type="text"
              inputmode="numeric"
              autocomplete="one-time-code"
              pattern="[0-9]{1,4}"
              maxlength="4"
              :placeholder="t('ui.pair.form.pin_placeholder')"
              :value="pin"
              :aria-invalid="error && !pinIsValid ? 'true' : undefined"
              aria-describedby="pair-pin-help"
              required
              @input="onPinInput"
            />
            <span id="pair-pin-help" class="vs-field__helper">
              {{
                pin
                  ? t('ui.pair.form.pin_submit_as', { pin: normalizedPin })
                  : t('ui.pair.form.pin_helper')
              }}
            </span>
          </label>

          <AppButton
            type="submit"
            variant="primary"
            :label="t('ui.pair.action.approve')"
            icon="check"
            :busy="submitting"
            :busy-label="t('ui.pair.action.approving')"
            block
          />
        </form>

        <details v-if="client?.invitations" ref="invitationPanel" class="pair-invitation" @toggle="handleInvitationToggle">
          <summary>{{ client.features?.invitation_title || t('ui.clientExtensions.invite') }}</summary>
          <div class="pair-form">
            <p class="vs-field__helper">{{ t('ui.clientExtensions.inviteHint') }}</p>
            <label class="vs-field">
              <span class="vs-field__label">{{ t('pin.device_name') }}</span>
              <input v-model="invitationName" class="vs-input" maxlength="96" autocomplete="off" />
            </label>
            <AppButton
              v-if="links"
              :label="t('ui.clientExtensions.createQr', { name: links.name })"
              :disabled="creating"
              @click="invite(true)"
            />
            <div v-if="qr && links" class="pair-qr">
              <label class="vs-field">
                <span class="vs-field__label">{{ t('ui.clientExtensions.address') }}</span>
                <input v-model="address" class="vs-input" maxlength="253" autocomplete="off" />
              </label>
              <label class="vs-field">
                <span class="vs-field__label">{{ t('ui.clientExtensions.port') }}</span>
                <input v-model.number="port" type="number" class="vs-input" min="1" max="65535" />
              </label>
              <p class="vs-field__helper">{{ t('ui.clientExtensions.qrHint', { name: links.name }) }}</p>
              <template v-if="link">
                <QrcodeSvg :value="link" :margin="4" :size="280" role="img" :aria-label="t('ui.clientExtensions.qrAlt', { name: links.name })" />
                <a :href="link" rel="noreferrer" class="vs-button vs-button--secondary">{{ t('ui.clientExtensions.openClient', { name: links.name }) }}</a>
              </template>
              <p v-else role="status">{{ t('ui.clientExtensions.addressHint') }}</p>
              <AppButton :label="t('ui.clientExtensions.hideQr')" @click="clearInvitation" />
            </div>
            <form class="pair-form" @submit.prevent="invite()">
              <label class="vs-field">
                <span class="vs-field__label">{{ t('ui.clientExtensions.passphrase') }}</span>
                <input
                  v-model="passphrase"
                  type="password"
                  class="vs-input"
                  minlength="4"
                  maxlength="256"
                  autocomplete="new-password"
                  required
                />
              </label>
              <AppButton
                type="submit"
                :label="t('ui.clientExtensions.create')"
                :busy="creating"
                :disabled="passphrase.length < 4"
              />
            </form>
            <InlineAlert
              v-if="invitation && !qr"
              tone="success"
              :title="invitation"
              announce="polite"
            >
              {{ t('ui.clientExtensions.expires') }}
            </InlineAlert>
            <InlineAlert
              v-if="invitationError"
              tone="danger"
              :title="invitationError"
              announce="assertive"
            />
          </div>
        </details>

        <p class="pair-privacy">
          <UiIcon name="info" :size="16" aria-hidden="true" />
          {{ t('ui.pair.privacy') }}
        </p>
      </section>
    </div>
  </div>
</template>

<style scoped>
.pair-page {
  display: grid;
  gap: var(--vs-space-24);
}

.pair-qr {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: var(--vs-space-12);
}

.pair-qr svg {
  justify-self: center;
  max-width: 100%;
  height: auto;
}

.pair-invitation summary {
  cursor: pointer;
  color: var(--vs-color-text-primary);
  font-weight: var(--vs-type-weight-semibold);
  padding-block: var(--vs-space-8);
}

.pair-layout {
  display: grid;
  grid-template-columns: minmax(16rem, 0.8fr) minmax(20rem, 1.2fr);
  gap: var(--vs-space-24);
  align-items: start;
}

.pair-instructions,
.pair-panel {
  padding: var(--vs-space-24);
}

.pair-instructions h2,
.pair-panel h2 {
  font-size: var(--vs-type-size-section);
  line-height: var(--vs-type-line-height-section);
}

.pair-instructions ol {
  display: grid;
  gap: var(--vs-space-20);
  padding: 0;
  margin-top: var(--vs-space-20);
  list-style: none;
}

.pair-instructions li {
  display: grid;
  grid-template-columns: 32px minmax(0, 1fr);
  gap: var(--vs-space-12);
}

.pair-instructions li > span {
  display: grid;
  width: 32px;
  height: 32px;
  place-items: center;
  border: 1px solid var(--vs-color-border-strong);
  border-radius: var(--vs-radius-control);
  color: var(--vs-color-accent-default);
  font-weight: var(--vs-type-weight-semibold);
  font-variant-numeric: tabular-nums;
}

.pair-instructions strong {
  display: block;
  color: var(--vs-color-text-primary);
  font-size: var(--vs-type-size-control);
}

.pair-instructions p,
.pair-panel__heading p,
.pair-privacy {
  margin-top: var(--vs-space-4);
  color: var(--vs-color-text-secondary);
  font-size: var(--vs-type-size-metadata);
  line-height: var(--vs-type-line-height-metadata);
}

.pair-panel,
.pair-form {
  display: grid;
  gap: var(--vs-space-20);
}

.pair-panel__heading {
  display: flex;
  align-items: flex-start;
  gap: var(--vs-space-12);
}

.pair-panel__icon {
  display: grid;
  width: 40px;
  height: 40px;
  flex: none;
  place-items: center;
  border-radius: var(--vs-radius-control);
  background: var(--vs-color-bg-subtle);
  color: var(--vs-color-accent-default);
}

.pair-pin {
  max-width: 13rem;
  font-family: var(--vs-type-family-mono);
  font-size: 1.25rem;
  font-variant-numeric: tabular-nums;
  letter-spacing: 0.28em;
}

.pair-privacy {
  display: flex;
  align-items: flex-start;
  gap: var(--vs-space-8);
  padding-top: var(--vs-space-16);
  border-top: 1px solid var(--vs-color-border-subtle);
}

.pair-privacy > svg {
  flex: none;
  margin-top: 1px;
}

@media (max-width: 767px) {
  .pair-layout {
    grid-template-columns: minmax(0, 1fr);
  }

  .pair-instructions,
  .pair-panel {
    padding: var(--vs-space-16);
  }

  .pair-pin {
    max-width: none;
  }
}

@media (forced-colors: active) {
  .pair-instructions li > span,
  .pair-panel__icon {
    border: 1px solid CanvasText;
  }
}
</style>
