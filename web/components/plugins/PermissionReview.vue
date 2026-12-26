<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import { AppButton, ConfirmDialog, InlineAlert, StatusBadge, UiIcon, type StatusTone } from '@/components/ui';
import type { Action, Operation, Review } from '@/services/pluginPermissions';

const props = defineProps<{ review: Review; disabled: boolean; isolation?: Review['isolation'] }>();
const emit = defineEmits<{ decide: [review: Review, action: Action, optional: Operation[]] }>();
const { t } = useI18n();
const initiallyOpen = props.review.status === 'pending';
const selected = ref<Operation[]>([]);
const action = ref<Action>();
// A concurrent decision invalidates choices and the open confirmation.
watch(() => props.review.revision, () => {
  selected.value = [];
  action.value = undefined;
});
const tones: Record<Review['status'], StatusTone> = {
  pending: 'warning', approved: 'success', denied: 'neutral', revoked: 'danger', unsupported: 'neutral',
};
const identity = computed(() => props.review.owner.split(':'));
const root = computed(() => props.review.request.level === 'root');
const editable = computed(() => props.review.request.level === 'user' &&
  ['pending', 'denied', 'revoked'].includes(props.review.status));
const missing = computed(() => props.review.request.required.some((op) => !has(props.review.available, op)));
const requested = computed(() => [
  ...props.review.request.required.map((op) => ({ op, required: true })),
  ...props.review.request.optional.map((op) => ({ op, required: false })),
]);

function has(list: Operation[], op: Operation) {
  return list.some((entry) => entry.interface === op.interface && entry.major === op.major && entry.operation === op.operation);
}
function describe(op: Operation) {
  return op.interface + ' v' + op.major + ' · ' + op.operation;
}
function submit() {
  if (!action.value || props.disabled) return;
  emit('decide', props.review, action.value, action.value === 'approve' ? selected.value : []);
}
</script>

<template>
  <details class="review" :open="initiallyOpen">
    <summary>
      <UiIcon name="chevron-right" />
      <strong><bdi>{{ identity[2] }}</bdi></strong>
      <code class="digest">{{ review.artifact.slice(0, 12) }}</code>
      <span class="level">{{ t('ui.permissions.level.' + review.request.level) }}</span>
      <StatusBadge compact :tone="tones[review.status]" :label="t('ui.permissions.status.' + review.status)" announce="polite" />
    </summary>
    <InlineAlert v-if="root && review.status !== 'unsupported'" class="trust" tone="warning"
      :title="t('ui.permissions.root')">{{ t('ui.permissions.root_scope') }}</InlineAlert>
    <dl>
      <dt>{{ t('ui.permissions.publisher') }}</dt><dd><code>{{ identity[1] }}</code></dd>
      <dt>{{ t('ui.permissions.artifact') }}</dt><dd><code>{{ review.artifact }}</code></dd>
      <dt>{{ t('ui.permissions.scope') }}</dt><dd><bdi>{{ review.scope }}</bdi></dd>
      <dt>{{ t('ui.permissions.platform') }}</dt><dd>{{ review.platform }}</dd>
      <template v-if="isolation">
        <dt>{{ t(root ? 'ui.permissions.execution' : 'ui.permissions.isolation') }}</dt>
        <dd>{{ t('ui.permissions.backend.' + isolation.backend) }}</dd>
        <dt>{{ t('ui.permissions.last_check') }}</dt>
        <dd>{{ t('ui.permissions.active', isolation.active) }}</dd>
      </template>
    </dl>
    <ul v-if="requested.length" class="operations">
      <li v-for="{ op, required } in requested" :key="describe(op)">
        <label v-if="!required && editable && has(review.available, op)">
          <input v-model="selected" type="checkbox" :disabled="disabled || missing" :value="op" />
          <code>{{ describe(op) }}</code>
        </label>
        <code v-else>{{ describe(op) }}</code>
        <span>
          {{ t(required ? 'ui.permissions.required' : 'ui.permissions.optional') }}
          · {{ t('ui.permissions.' + (has(review.approved, op) ? 'granted' : !has(review.available, op) ? 'unavailable' : 'ungranted')) }}
        </span>
      </li>
    </ul>
    <p v-else-if="!root">{{ t('ui.permissions.empty') }}</p>
    <template v-if="root">
      <p v-if="review.status === 'unsupported'">{{ t('ui.permissions.root_unsupported') }}</p>
      <p v-else-if="review.status === 'approved'">{{ t('ui.permissions.root_activation') }}</p>
      <p v-else-if="review.status === 'revoked'">{{ t('ui.permissions.root_retirement') }}</p>
      <p v-else-if="missing">{{ t('ui.permissions.missing') }}</p>
      <p v-else>{{ t('ui.permissions.root_local') }}</p>
    </template>
    <p v-else-if="review.status === 'unsupported'">{{ t('ui.permissions.unsupported') }}</p>
    <p v-else-if="review.status === 'approved'">
      {{ t(isolation?.active ? 'ui.permissions.change' : 'ui.permissions.activation') }}
    </p>
    <p v-else-if="review.request.level === 'admin'">{{ t('ui.permissions.local') }}</p>
    <p v-else-if="missing">{{ t('ui.permissions.missing') }}</p>
    <p v-if="!root && review.status === 'revoked'">{{ t('ui.permissions.retirement') }}</p>
    <div class="toolbar">
      <AppButton v-if="editable" :label="t('ui.permissions.action.approve')" variant="primary"
        :disabled="disabled || missing" @click="action = 'approve'" />
      <AppButton v-if="review.status === 'pending'" :label="t('ui.permissions.action.deny')"
        :disabled="disabled" @click="action = 'deny'" />
      <AppButton v-if="review.status === 'approved'" :label="t('ui.permissions.action.revoke')" variant="danger"
        :disabled="disabled" @click="action = 'revoke'" />
    </div>
    <ConfirmDialog v-if="action" :open="true" :title="t('ui.permissions.confirm.' + action, { name: identity[2] })"
      :confirm-label="t('ui.permissions.action.' + action)" :tone="action === 'revoke' ? 'danger' : 'default'"
      :description="t(root && action === 'revoke' ? 'ui.permissions.detail.revoke_root' : 'ui.permissions.detail.' + action)"
      @confirm="submit" @update:open="action = undefined">
      <div class="confirm-content">
        <span>{{ t('ui.permissions.publisher') }}</span>
        <code>{{ identity[1] }}</code>
        <span>{{ t('ui.permissions.artifact') }}</span>
        <code>{{ review.artifact }}</code>
        <span>{{ t('ui.permissions.scope') }}</span>
        <bdi>{{ review.scope }}</bdi>
        <code v-for="op in (action === 'approve' ? [...review.request.required, ...selected] : review.approved)"
          :key="describe(op)">{{ describe(op) }}</code>
      </div>
    </ConfirmDialog>
  </details>
</template>

<style scoped>
.review, .confirm-content { overflow-wrap: anywhere; }
.review { border-top: 1px solid var(--line); }
.trust { margin-block: 0.25rem 1rem; }
summary, .operations li, label { display: flex; align-items: center; gap: 0.5rem; }
summary { cursor: pointer; flex-wrap: wrap; min-height: 3rem; padding-block: 0.5rem; list-style: none; }
summary::-webkit-details-marker { display: none; }
.review[open] summary > .vs-icon { transform: rotate(90deg); }
.level { margin-inline-start: auto; font-weight: 600; }
dl, .confirm-content { display: grid; gap: 0.375rem 1rem; }
dl { grid-template-columns: auto minmax(0, 1fr); margin: 0; }
dd { margin: 0; }
dt, .digest, .confirm-content span, .operations span, p { color: var(--muted); font-size: 0.875rem; }
.operations { margin: 1rem 0; padding: 0; }
.operations li { flex-wrap: wrap; justify-content: space-between; padding-block: 0.5rem; border-top: 1px solid var(--line); }
label { cursor: pointer; }
input { width: 1.125rem; height: 1.125rem; flex: none; accent-color: var(--accent-text); }
code { white-space: normal; }
.toolbar:not(:empty) { margin-block: 0.75rem; }
@media (max-width: 40rem) {
  dl { grid-template-columns: minmax(0, 1fr); }
  summary strong { flex: 1 1 78%; }
  .level { margin-inline-start: 0; }
  .operations li { align-items: flex-start; flex-direction: column; }
  .toolbar .vs-button { min-block-size: 2.75rem; }
}
</style>
