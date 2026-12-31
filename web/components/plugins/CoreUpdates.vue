<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import { AppButton, ConfirmDialog, InlineAlert, LoadingSkeleton, UiIcon } from '@/components/ui';
import { useSystemStore } from '@/stores/system';
import { coreChannels, coreModes, useCoreUpdates } from '@/composables/useCoreUpdates';

const { t } = useI18n();
const {
  status, report, channel, saving, busy, disabled, unavailable, warning, refresh, setMode, setChannel, send,
} = useCoreUpdates();
const modules = computed(() => report.value?.modules ?? []);
const system = useSystemStore();
const windowsSetup = computed(() => system.metadata?.platform === 'windows' &&
  modules.value.some((m) => m.id === 'amaterasu.host'));
const managed = computed(() => modules.value.filter((m) => m.configured || m.error));
const unconfigured = computed(() => modules.value.filter((m) => !m.configured && !m.error));
const hasSources = computed(() => modules.value.some((m) => m.configured));
const offers = computed(() => modules.value.filter((m) => m.available).length);
const rollback = ref<{ id: string; version: string }>();
const rollbackHost = computed(() => modules.value.find((m) => m.id === rollback.value?.id)?.deployment);
// Cancel a stale prompt if another administrator changes the selection.
watch([status, unavailable, channel], ([, , current], [, , previous]) => {
  const target = rollback.value;
  if (disabled.value || current !== previous || (target && !modules.value.some((m) => m.id === target.id && m.can_rollback && m.selected === target.version))) {
    rollback.value = undefined;
  }
});
const summary = computed(() => {
  if (unavailable.value) return t('ui.core_updates.unavailable');
  if (busy.value) return t('ui.core_updates.busy');
  if (status.value?.error || modules.value.some((m) => m.error)) return t('ui.packages.issue');
  if (offers.value) return t('ui.packages.available', offers.value);
  if (!hasSources.value) return t('ui.packages.no_source');
  if (channel.value && managed.value.every((m) => m.published === false && m.selected === m.bundled)) {
    return t('ui.core_updates.bundled_only');
  }
  return t('ui.core_updates.managed', managed.value.length);
});
</script>

<template>
  <section v-if="!status || status.report || status.error || busy || unavailable" class="panel core-updates" aria-labelledby="core-title">
    <header class="row">
      <div>
        <h2 id="core-title">{{ t('ui.core_updates.title') }}</h2>
        <strong v-if="status || unavailable" role="status">{{ summary }}</strong>
        <p v-if="unavailable && report">{{ t('ui.packages.stale') }}</p>
        <p v-else-if="report?.last_check">
          {{ t('ui.packages.last', { time: new Date(report.last_check * 1000).toLocaleString() }) }}
        </p>
      </div>
      <AppButton v-if="unavailable" icon="refresh" :label="t('ui.plugins.retry')" @click="refresh" />
      <div v-else-if="hasSources" class="actions">
        <AppButton icon="refresh" :disabled="disabled" :label="t('ui.core_updates.check_all')"
          @click="send({ action: 'check' })" />
        <AppButton v-if="offers" variant="primary" icon="download" :disabled="disabled"
          :label="t('ui.packages.update_all')" aria-describedby="core-bulk" @click="send({ action: 'update' })" />
      </div>
      <p v-if="offers && !unavailable" id="core-bulk">{{ t('ui.core_updates.bulk') }}</p>
    </header>
    <LoadingSkeleton v-if="!status && !unavailable" :lines="2" />
    <InlineAlert v-if="warning" tone="warning" announce="polite" :dismiss-label="t('ui.packages.dismiss')"
      @dismiss="warning = undefined">{{ t('ui.packages.' + warning) }}</InlineAlert>
    <InlineAlert v-if="status?.error" tone="warning" announce="polite">{{ status.error }}</InlineAlert>
    <template v-if="report">
      <InlineAlert v-if="report.unmatched_sources" tone="warning" announce="polite">
        {{ t('ui.core_updates.unmatched', report.unmatched_sources) }}
      </InlineAlert>
      <div v-if="channel" class="row policy">
        <div>
          <label for="core-channel"><UiIcon name="package" />{{ t(windowsSetup ? 'ui.core_updates.windows_channel' : 'ui.core_updates.channel') }}</label>
          <p id="core-channel-info">{{ t('ui.core_updates.cadence') }}</p>
          <p id="core-channel-scope">{{ t(windowsSetup ? 'ui.core_updates.windows_scope' : 'ui.core_updates.scope') }}</p>
        </div>
        <select id="core-channel" class="vs-select" :disabled="disabled" @change="setChannel"
          aria-describedby="core-channel-info core-channel-scope"
          :value="saving?.action === 'channel' ? saving.channel : channel">
          <option v-for="choice in coreChannels" :key="choice" :value="choice">
            {{ t('ui.core_updates.channels.' + choice) }}
          </option>
        </select>
      </div>
      <div v-if="hasSources || report.mode !== 'off'" class="row policy">
        <div>
          <label for="core-policy"><UiIcon name="clock" />{{ t('ui.core_updates.automatic') }}</label>
          <p v-if="!hasSources">{{ t('ui.packages.paused') }}</p>
          <p v-else-if="report.mode !== 'off'">{{ t('ui.core_updates.schedule.' + report.mode) }}</p>
          <p v-if="hasSources && report.next_check && !unavailable">
            {{ t('ui.packages.next', { time: new Date(report.next_check * 1000).toLocaleString() }) }}
          </p>
        </div>
        <select id="core-policy" class="vs-select" :disabled="disabled" @change="setMode"
          :value="saving?.action === 'policy' ? saving.mode : report.mode">
          <option v-for="mode in coreModes" :key="mode" :value="mode" :disabled="!hasSources && mode !== 'off'">
            {{ t('ui.packages.modes.' + mode) }}
          </option>
        </select>
      </div>
      <p v-if="hasSources" class="hint">{{ t('ui.core_updates.activation') }}</p>
      <ul v-if="managed.length">
        <li v-for="m in managed" :key="m.id" class="row">
          <div>
            <strong dir="ltr">{{ m.deployment ? t('ui.core_updates.host') : m.id }}</strong>
            <span v-if="m.changed && !disabled && !status?.error" class="changed">{{ t('ui.core_updates.changed') }}</span>
            <template v-if="m.deployment">
              <p>
                {{ t('ui.core_updates.running', { version: m.deployment.running, count: m.deployment.modules }) }}
                <b v-if="m.available" dir="ltr"> → {{ m.available }}</b>
              </p>
              <p v-if="m.deployment.restart" class="changed">
                {{ t('ui.core_updates.restart', { version: m.selected }) }}
              </p>
              <p v-else-if="m.deployment.failed" class="error">
                {{ t('ui.core_updates.recovered', { version: m.deployment.failed }) }}
              </p>
              <details v-if="m.deployment.changes?.length" class="selection">
                <summary>{{ t('ui.core_updates.changes', m.deployment.changes.length) }}</summary>
                <p dir="ltr">{{ m.deployment.changes.join(', ') }}</p>
              </details>
              <p>{{ t('ui.core_updates.host_source') }}</p>
            </template>
            <p v-else>
              {{ t('ui.core_updates.selected', { version: m.selected }) }}
              <b v-if="m.available" dir="ltr"> → {{ m.available }}</b>
              <span v-if="m.bundled !== m.selected"> · {{ t('ui.core_updates.bundled', { version: m.bundled }) }}</span>
            </p>
          </div>
          <div v-if="m.configured" class="actions">
            <AppButton v-if="m.can_rollback" size="compact" variant="tertiary" :disabled="disabled"
              :label="t('ui.core_updates.rollback')" :aria-label="t('ui.core_updates.rollback_one', { name: m.id })"
              @click="rollback = { id: m.id, version: m.selected }" />
            <AppButton size="compact" :disabled="disabled" :label="t('ui.core_updates.check')"
              :aria-label="t('ui.core_updates.check_one', { name: m.id })" @click="send({ action: 'check', id: m.id })" />
            <AppButton v-if="m.available" variant="primary" size="compact" :disabled="disabled"
              :label="t('ui.packages.update')" :aria-label="t('ui.packages.update_one', { name: m.id })"
              @click="send({ action: 'update', id: m.id })" />
          </div>
          <p v-if="m.error" class="error">{{ m.error }}</p>
        </li>
      </ul>
      <details v-if="unconfigured.length">
        <summary>{{ t('ui.core_updates.no_sources', unconfigured.length) }}</summary>
        <p class="hint">{{ t('ui.core_updates.setup') }}</p>
        <ul>
          <li v-for="m in unconfigured" :key="m.id" class="row">
            <strong dir="ltr">{{ m.id }}</strong>
            <p>{{ t('ui.core_updates.bundled', { version: m.bundled }) }}</p>
          </li>
        </ul>
      </details>
    </template>
    <ConfirmDialog :open="!!rollback" :title="t('ui.core_updates.confirm', { name: rollback?.id ?? '' })"
      :description="rollbackHost ? t('ui.core_updates.restore_host', { modules: rollbackHost.rollback?.join(', ') }) : t('ui.core_updates.restore')" :confirm-label="t('ui.core_updates.rollback')"
      :busy="disabled" @update:open="rollback = undefined"
      @confirm="rollback && send({ action: 'rollback', id: rollback.id })" />
  </section>
</template>

<style scoped>
.core-updates {
  --inset: clamp(1rem, 2vw, 1.5rem);
  container: modules / inline-size;
  padding: 0;
  overflow-wrap: anywhere;
}
ul, p { margin: 0; padding: 0; }
.row, .actions, label { display: flex; align-items: center; gap: 0.5rem; flex-wrap: wrap; }
.row { justify-content: space-between; gap: 0.75rem; padding: 0.875rem var(--inset); }
.selection { margin-block: 0.35rem; overflow-wrap: anywhere; }
.selection summary { cursor: pointer; font-size: 0.875rem; }
.row > div:first-child { min-width: 0; overflow-wrap: anywhere; }
header.row { padding-block: 1.25rem; }
h2 {
  margin: 0 0 0.25rem;
  font: 700 0.75rem/1.4 var(--font-display);
  color: var(--accent-text);
  text-transform: uppercase;
  letter-spacing: 0.08em;
}
header strong { font: 700 1.25rem/1.3 var(--font-display); }
p { color: var(--muted); font-size: 0.84375rem; line-height: 1.5; }
.policy, li, details { border-block-start: 1px solid var(--line); }
.policy { background: color-mix(in srgb, var(--subtle) 42%, transparent); }
label, li strong, summary { font-size: 0.9375rem; font-weight: 600; }
.policy > div { flex: 1 1 18rem; }
select { width: 14rem; max-width: 100%; }
summary { padding: 0.875rem var(--inset); cursor: pointer; }
.hint { padding: 0.75rem var(--inset); }
details .hint { padding-top: 0; }
.vs-inline-alert { margin: 0 var(--inset) 1rem; }
b { color: var(--accent-text); }
.changed { margin-inline-start: 0.5rem; color: var(--good); font-size: 0.84375rem; font-weight: 600; }
.error { color: var(--warning-strong); }
.error, #core-bulk { flex-basis: 100%; }
@container modules (max-width: 32rem) {
  select, .actions { width: 100%; }
  .actions .vs-button { flex: auto; min-block-size: 2.75rem; }
}
</style>
