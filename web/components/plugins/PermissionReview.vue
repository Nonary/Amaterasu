<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import { AppButton, ConfirmDialog, InlineAlert, StatusBadge, UiIcon, type StatusTone } from '@/components/ui';
import {
  has, matchingCombinations, permitsCombinations, type Action, type Operation, type Review,
} from '@/services/pluginPermissions';

const props = defineProps<{ review: Review; disabled: boolean; isolation?: Review['isolation'] }>();
const emit = defineEmits<{ decide: [review: Review, action: Action, optional: Operation[], confirmed: string[]] }>();
const { t } = useI18n();
const initiallyOpen = props.review.status === 'pending';
function previousOptions() {
  const { status, previous_grants, request, available } = props.review;
  return status === 'pending' && request.level === 'user' && previous_grants
    ? request.optional.filter((op) => has(previous_grants, op) && has(available, op)) : [];
}
const selected = ref<Operation[]>(previousOptions());
const confirmed = ref<string[]>([]);
const action = ref<Action>();
// Bind consent to the exact review and chosen operations. Refreshing the
// independent worker activity snapshot should leave that choice alone.
watch(() => {
  const { revision, status, request, available, combinations, confirmed_combinations, previous_grants, files } = props.review;
  return JSON.stringify([revision, status, request, available, combinations, confirmed_combinations, previous_grants, files]);
}, () => {
  selected.value = previousOptions();
});
watch(selected, () => {
  confirmed.value = [];
  action.value = undefined;
});
const tones: Record<Review['status'], StatusTone> = {
  pending: 'warning', approved: 'success', denied: 'neutral', revoked: 'danger', unsupported: 'neutral',
};
const identity = computed(() => props.review.owner.split(':'));
const root = computed(() => props.review.request.level === 'root');
const approved = computed(() => props.review.status === 'approved');
const automaticPlayback = computed(() => approved.value && props.review.request.level === 'user' && props.review.automatic === true);
const editable = computed(() => props.review.request.level === 'user' && props.review.status !== 'unsupported');
const extending = computed(() => approved.value && selected.value.length > 0);
const missing = computed(() => props.review.request.required.some((op) => !has(props.review.available, op)));
const requested = computed(() => [
  ...props.review.request.required.filter((op) => !included(op)).map((op) => ({ op, required: true })),
  ...props.review.request.optional.map((op) => ({ op, required: false })),
]);
const grants = computed(() => [...(approved.value ? props.review.approved : props.review.request.required), ...selected.value]);
const confirming = computed(() => action.value === 'approve' || action.value === 'extend' ? grants.value : props.review.approved);
const combinations = computed(() => matchingCombinations(props.review, grants.value));
const canApprove = computed(() => editable.value && !missing.value && permitsCombinations(combinations.value, confirmed.value));
const readNotice = computed(() => {
  const reads = requested.value.filter(({ op }) => fileOperation(op)?.[1] === 'read');
  if (!reads.length) return;
  if (props.review.status === 'pending') return 'read_request';
  const granted = reads.filter(({ op }) => has(props.review.approved, op));
  if (!granted.length) return 'read_off';
  return granted.length < reads.length ? 'read_more' : 'read_allowed';
});

function included(op: Operation) {
  return props.review.private_defaults && op.interface === 'streaming.worker' && op.major === 1 &&
    ['state', 'settings'].includes(op.operation) &&
    (!props.review.previous_grants || has(props.review.previous_grants, op));
}
function fileOperation(op: Operation) {
  return op.interface === 'streaming.worker' && op.major === 1
    ? /^file\.(read|write)\.(.+)$/.exec(op.operation) : null;
}

function combinationText(id: string) {
  return [
    'network-file-read', 'network-encoder', 'network-process', 'network-protected',
    'network-video', 'network-audio', 'network-peer-edit', 'write-protected', 'write-read',
    'write-video', 'write-encoder', 'write-process', 'write-audio', 'publish-protected',
    'publish-video', 'publish-encoder', 'publish-process', 'publish-audio',
  ].includes(id)
    ? t('ui.permissions.combination.' + id) : t('ui.permissions.combination.custom');
}
function describe(op: Operation) {
  const file = fileOperation(op);
  if (file) {
    const [, action, alias] = file;
    const paths = props.review.files;
    const path = paths && Object.prototype.hasOwnProperty.call(paths, alias) ? paths[alias] : undefined;
    return t('ui.permissions.file_' + action, { file: path ? path + ' (' + alias + ')' : alias });
  }
  return op.interface + ' v' + op.major + ' · ' + op.operation;
}
function accessLabel(op: Operation) {
  const { available, approved, previous_grants, status } = props.review;
  if (!has(available, op)) return t('ui.permissions.unavailable');
  if (status === 'pending' && previous_grants) {
    return t(has(previous_grants, op) ? 'ui.permissions.previously_granted' : 'ui.permissions.additional');
  }
  return t(has(approved, op) ? 'ui.permissions.granted' : 'ui.permissions.ungranted');
}
function submit() {
  if (!action.value || props.disabled) return;
  const approve = action.value === 'approve' || action.value === 'extend';
  if (approve && !canApprove.value) return;
  emit('decide', props.review, action.value, approve ? selected.value : [], approve ? confirmed.value : []);
  confirmed.value = [];
}
</script>

<template>
  <details class="review" :open="initiallyOpen">
    <summary>
      <UiIcon name="chevron-right" />
      <strong><bdi>{{ identity[2] }}</bdi></strong>
      <code class="digest">{{ review.artifact.slice(0, 12) }}</code>
      <StatusBadge v-if="readNotice" compact :tone="readNotice === 'read_off' ? 'neutral' : 'warning'"
        :label="t('ui.permissions.' + readNotice)" />
      <StatusBadge v-if="automaticPlayback" compact tone="info" :label="t('ui.permissions.automatic')" />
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
    <p v-if="review.private_defaults">{{ t('ui.permissions.included') }}</p>
    <p v-if="review.status === 'pending' && review.previous_grants">{{ t('ui.permissions.compare') }}</p>
    <ul v-if="requested.length" class="operations">
      <li v-for="{ op, required } in requested" :key="describe(op)">
        <label v-if="!required && editable && !has(review.approved, op) && has(review.available, op)">
          <input v-model="selected" type="checkbox" :disabled="disabled || missing" :value="op" />
          <code>{{ describe(op) }}</code>
        </label>
        <code v-else>{{ describe(op) }}</code>
        <span>
          {{ t(required ? 'ui.permissions.required' : 'ui.permissions.optional') }}
          · {{ accessLabel(op) }}
        </span>
      </li>
    </ul>
    <p v-else-if="!root && !review.private_defaults">{{ t('ui.permissions.empty') }}</p>
    <InlineAlert v-if="!combinations" tone="warning">{{ t('ui.permissions.combination.invalid') }}</InlineAlert>
    <InlineAlert v-for="rule in combinations" :key="rule.id" class="combination" announce="polite"
      :tone="rule.action === 'deny' ? 'danger' : approved && !extending ? 'info' : 'warning'"
      :title="t('ui.permissions.combination.' + (rule.action === 'confirm' && approved && !extending ? 'confirmed' : rule.action))">
      {{ combinationText(rule.id) }}
      <code>{{ rule.left.map(describe).join(', ') }} + {{ rule.right.map(describe).join(', ') }}</code>
      <label v-if="editable && (!approved || extending) && rule.action === 'confirm'">
        <input v-model="confirmed" type="checkbox" :disabled="disabled || missing" :value="rule.id" />
        {{ t('ui.permissions.combination.allow', { id: rule.id }) }}
      </label>
      <code v-else-if="rule.action !== 'warn'">{{ rule.id }}</code>
    </InlineAlert>
    <template v-if="root">
      <p v-if="review.status === 'unsupported'">{{ t('ui.permissions.root_unsupported') }}</p>
      <p v-else-if="review.status === 'approved'">{{ t('ui.permissions.root_activation') }}</p>
      <p v-else-if="review.status === 'revoked'">{{ t('ui.permissions.root_retirement') }}</p>
      <p v-else-if="missing">{{ t('ui.permissions.missing') }}</p>
      <p v-else>{{ t('ui.permissions.root_local') }}</p>
    </template>
    <template v-else-if="review.status === 'unsupported'">
      <p v-if="!combinations?.some(rule => rule.action === 'deny')">{{ t('ui.permissions.unsupported') }}</p>
    </template>
    <p v-else-if="review.status === 'approved' && automaticPlayback">{{ t('ui.permissions.local_playback') }}</p>
    <p v-else-if="review.status === 'approved'">
      {{ t(isolation?.active ? 'ui.permissions.change' : 'ui.permissions.activation') }}
    </p>
    <p v-else-if="review.request.level === 'admin'">{{ t('ui.permissions.local') }}</p>
    <p v-else-if="missing">{{ t('ui.permissions.missing') }}</p>
    <p v-if="!root && review.status === 'revoked'">{{ t('ui.permissions.retirement') }}</p>
    <div class="toolbar">
      <AppButton v-if="editable && !approved" :label="t('ui.permissions.action.approve')" variant="primary"
        :disabled="disabled || !canApprove" @click="action = 'approve'" />
      <AppButton v-if="editable && extending" :label="t('ui.permissions.action.extend')" variant="primary"
        :disabled="disabled || !canApprove" @click="action = 'extend'" />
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
        <p v-if="confirming.some(included)">{{ t('ui.permissions.included') }}</p>
        <code v-for="op in confirming.filter(op => !included(op))" :key="describe(op)">{{ describe(op) }}</code>
        <template v-if="(action === 'approve' || action === 'extend') && confirmed.length">
          <span>{{ t('ui.permissions.combination.confirmed') }}</span>
          <code v-for="id in confirmed" :key="id">{{ id }}</code>
        </template>
      </div>
    </ConfirmDialog>
  </details>
</template>

<style scoped>
.review, .confirm-content { overflow-wrap: anywhere; }
.review { border-top: 1px solid var(--line); }
.trust { margin-block: 0.25rem 1rem; }
.combination { margin-block: 0.75rem; }
.combination code { display: block; margin-top: 0.25rem; }
.combination label { margin-top: 0.5rem; font-weight: 600; }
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
