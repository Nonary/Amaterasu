<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import { AppButton, InlineAlert, LoadingSkeleton, UiIcon } from '@/components/ui';
import { updateModes, usePackageUpdates, type PluginPackage, type UpdateAction } from '@/composables/usePackageUpdates';
import { useSystemStore } from '@/stores/system';
import { formatBytes } from '@/utils/format';
import type { PluginSettings } from '@/services/pluginSettings';
import PackageSourceGuide from './PackageSourceGuide.vue';
import PackageUpdateRow from './PackageUpdateRow.vue';

const emit = defineEmits<{ permissionsChanged: [] }>();
const props = defineProps<{ plugins?: readonly PluginSettings[] }>();
const { t } = useI18n();
const system = useSystemStore();
const { status, pending, disabled, unavailable, warning, saved, selectedMode, saveMode, saveChannel, refresh, run } = usePackageUpdates();
const headline = ref<HTMLElement>();
const setup = ref(false);
const packages = computed(() => status.value?.packages ?? []);
// Successful updates can add unchecked options. A held installation can
// also add a review without changing the installed version.
watch(() => packages.value.map((p) => [p.id, p.installed, p.error === 'permissions' ? p.available : null]),
  (next, previous) => {
    if ((previous.length || packages.value.some((p) => p.error === 'permissions')) &&
        JSON.stringify(next) !== JSON.stringify(previous)) emit('permissionsChanged');
  });
const managed = computed(() => packages.value.filter((p) => p.managed));
const offers = computed(() => packages.value.filter((p) => p.available).length);
const downloaded = computed(() => packages.value.filter((p) => p.downloaded).length);
const installed = computed(() => packages.value.filter((p) => p.restartRequired).length);
const errors = computed(() => packages.value.filter((p) => p.error).length);
const pluginTitles = computed(() => new Map(props.plugins?.map((p) => [p.id, p.title])));
const included = computed(() => props.plugins?.filter((p) => !p.id.startsWith('publisher-')).map((p) => p.title).join(', '));
const hasSources = computed(() => managed.value.length > 0);
const unconfigured = computed(() => packages.value.filter((p) => !p.managed));
const sourceGuide = computed(() => ({
  bundleVersion: unconfigured.value.find((p) => p.id === 'vibeshine-core')?.installed,
  workers: system.metadata?.platform === 'linux' || unconfigured.value.some((p) => p.id !== 'vibeshine-core'),
}));
const important = (p: PluginPackage) => p.error || p.available || p.restartRequired;
const priority = (p: PluginPackage) => p.error ? 0 : p.available ? 1 : 2;
const actions = computed(() => packages.value.filter(important).sort((a, b) => priority(a) - priority(b)));
const other = computed(() => packages.value.filter((p) => !important(p)));
const missing = computed(() => other.value.filter((p) => !p.managed).length);
const phase = computed(() => status.value?.progress?.phase ?? status.value?.busy);
const activeStep = computed(() => phase.value && !unavailable.value ? t('ui.packages.steps.' + phase.value) : undefined);
const transfer = computed(() => {
  const progress = status.value?.progress;
  if (!progress?.size || progress.received == null) return;
  return t('ui.packages.transfer', {
    received: formatBytes(progress.received), size: formatBytes(progress.size),
    percent: Math.floor(100 * progress.received / progress.size),
  });
});
const allReady = computed(() => offers.value > 0 && offers.value === downloaded.value);
const canDownloadAll = computed(() => offers.value > 1 && !allReady.value);
const checkLabel = computed(() => t(offers.value ? 'ui.packages.recheck' : 'ui.packages.check'));
const bulkLabel = computed(() => {
  if (offers.value === 1) return t(allReady.value ? 'ui.packages.install_now' : 'ui.packages.update_now');
  return t(allReady.value ? 'ui.packages.install_all' : 'ui.packages.update_all');
});
function packageTitle(pkg: PluginPackage) {
  if (pkg.id === 'vibeshine-core') return t('ui.packages.bundle');
  return (pkg.settingsId && pluginTitles.value.get(pkg.settingsId)) || pkg.id;
}

const summary = computed(() => {
  const current = status.value;
  if (unavailable.value) return t('ui.packages.unavailable');
  if (!current) return '';
  if (pending.value === 'POST') return t('ui.packages.starting');
  if (phase.value) {
    const active = packages.value.find((p) => p.id === current.processing);
    return t('ui.packages.progress.' + phase.value, { name: active ? packageTitle(active) : '' });
  }
  if (errors.value) return t('ui.packages.attention', errors.value);
  if (allReady.value) return t('ui.packages.ready_to_install', offers.value);
  if (offers.value) return t('ui.packages.available', offers.value);
  if (installed.value) return t('ui.packages.updated', installed.value);
  if (current.discoveryFailed) return t('ui.packages.issue');
  if (!packages.value.length) return t('ui.packages.empty');
  if (!hasSources.value) return t('ui.packages.no_source');
  if (managed.value.every((p) => p.checked)) return t('ui.packages.all_current');
  return t('ui.packages.initial', managed.value.length);
});

function time(seconds: number) {
  const date = new Date(seconds * 1000);
  return date.toLocaleString(undefined, {
    ...(date.toDateString() === new Date().toDateString() ? {} : { month: 'short', day: 'numeric' }),
    hour: 'numeric', minute: '2-digit',
  });
}
function start(action: UpdateAction, id?: string) {
  // Keep keyboard focus inside the panel when the triggering button goes away.
  if (document.activeElement?.matches(':focus-visible')) headline.value?.focus();
  run(action, id);
}
</script>

<template>
  <section class="panel package-updates" aria-labelledby="package-title">
    <header class="package-summary">
      <div class="summary-copy">
        <h2 id="package-title">{{ t('ui.packages.title') }}</h2>
        <div ref="headline" class="summary-status" role="status" aria-atomic="true" tabindex="-1">
          <strong v-if="summary" class="headline">
            <UiIcon v-if="unavailable || (!phase && (errors || status?.discoveryFailed))" name="alert-triangle" :size="21" class="warning" />
            <UiIcon v-else-if="!phase && !offers && (installed || (hasSources && managed.every(p => p.checked)))" name="check-circle" :size="21" class="success" />
            {{ summary }}
          </strong>
          <span v-if="status && unavailable" class="summary-detail">{{ t('ui.packages.stale') }}</span>
          <span v-else-if="status?.progress" class="summary-detail">
            {{ t('ui.packages.position', status.progress) }}
          </span>
          <span v-else-if="status && !unavailable" class="summary-detail">
            <span v-if="errors && offers">{{ t('ui.packages.available', offers) }}</span>
            <span v-else-if="downloaded && !allReady">{{ t('ui.packages.downloaded', downloaded) }}</span>
            <time v-if="status.lastCheck" :datetime="new Date(status.lastCheck * 1000).toISOString()"
              :title="new Date(status.lastCheck * 1000).toLocaleString()">
              {{ t('ui.packages.last', { time: time(status.lastCheck) }) }}
            </time>
            <span v-else-if="hasSources && !actions.length">{{ t('ui.packages.first_check') }}</span>
            <span v-else-if="!hasSources && !errors && unconfigured.length">{{ t('ui.packages.source_hint') }}</span>
          </span>
        </div>
      </div>
      <div v-if="unavailable" class="summary-actions">
        <AppButton icon="refresh" :label="t('ui.plugins.retry')" @click="refresh" />
      </div>
      <div v-else-if="status?.progress" class="package-progress">
        <span v-if="transfer">{{ transfer }}</span>
        <span v-else-if="status.progress.total > 1">{{ t('ui.packages.overall') }}</span>
        <span v-else>{{ t('ui.packages.background') }}</span>
        <progress
          :aria-label="transfer || status.progress.total === 1 ? summary : t('ui.packages.overall')" :aria-valuetext="transfer"
          :value="transfer ? status.progress.received : status.progress.total > 1 ? status.progress.position - 1 : undefined"
          :max="status.progress.size || status.progress.total"
        />
      </div>
      <div v-else-if="hasSources" class="summary-actions">
        <AppButton
          :variant="offers ? 'tertiary' : 'primary'" icon="refresh" :disabled="disabled"
          :class="{ 'quick-check': canDownloadAll }" :label="checkLabel" :aria-label="checkLabel"
          :title="canDownloadAll ? checkLabel : undefined" @click="start('check')"
        />
        <AppButton
          v-if="canDownloadAll" variant="tertiary" icon="download" :disabled="disabled"
          :label="t('ui.packages.download_all')" :title="t('ui.packages.download_hint')" @click="start('download')"
        />
        <AppButton
          v-if="offers" variant="primary" :icon="allReady ? 'check' : 'package'" :disabled="disabled"
          :label="bulkLabel" :aria-label="offers > 1 ? t('ui.packages.all', { action: bulkLabel, count: offers }) : undefined"
          @click="start('install')"
        />
      </div>
      <AppButton
        v-else-if="unconfigured.length" :label="t('ui.packages.setup')" :icon="setup ? 'chevron-down' : 'chevron-right'"
        icon-position="end" :aria-expanded="setup" @click="setup = !setup"
      />
    </header>

    <LoadingSkeleton v-if="!status && !unavailable" class="package-loading" :lines="2" />
    <InlineAlert v-if="warning" tone="warning" announce="polite" :dismiss-label="t('ui.packages.dismiss')" @dismiss="warning = undefined">
      {{ t('ui.packages.' + warning) }}
    </InlineAlert>
    <template v-if="status">
      <InlineAlert v-if="status.discoveryFailed" tone="warning">{{ t('ui.packages.discovery') }}</InlineAlert>
      <InlineAlert v-if="installed && !status.busy && !unavailable" tone="success" announce="polite">
        {{ t(system.isStreaming ? 'ui.packages.restart_streaming' : 'ui.packages.restart') }}
      </InlineAlert>
      <InlineAlert v-else-if="offers && system.isStreaming && !status.busy && !unavailable" tone="info">
        {{ t('ui.packages.stream_active') }}
      </InlineAlert>
      <PackageSourceGuide v-if="setup && !hasSources" v-bind="sourceGuide" />

      <div v-if="hasSources || status.mode !== 'off'" class="package-policy">
        <div class="policy-heading">
          <UiIcon name="clock" :size="18" />
          <label for="automatic-updates">{{ t('ui.packages.automatic') }}</label>
          <span role="status" class="policy-saved">
            <template v-if="pending === 'PUT'">{{ t('ui.packages.saving') }}</template>
            <template v-else-if="saved"><UiIcon name="check" />{{ t('ui.packages.saved') }}</template>
          </span>
        </div>
        <select id="automatic-updates" class="vs-select" aria-describedby="policy-description"
          :disabled="disabled" :value="selectedMode" @change="saveMode">
          <option v-for="mode in updateModes" :key="mode" :value="mode" :disabled="!hasSources && mode !== 'off'">
            {{ t('ui.packages.modes.' + mode) }}
          </option>
        </select>
        <div id="policy-description" class="policy-description">
          <span v-if="!hasSources">{{ t('ui.packages.paused') }}</span>
          <template v-else>
            <span>{{ t('ui.packages.schedule.' + selectedMode) }}</span>
            <time v-if="status.nextCheck && !unavailable && pending !== 'PUT'" :datetime="new Date(status.nextCheck * 1000).toISOString()"
              :title="new Date(status.nextCheck * 1000).toLocaleString()">
              {{ t('ui.packages.next', { time: time(status.nextCheck) }) }}
            </time>
          </template>
        </div>
      </div>

      <ul v-if="actions.length" class="package-list">
        <PackageUpdateRow v-for="pkg in actions" :key="pkg.id" :pkg="pkg" :name="packageTitle(pkg)" :included="included"
          :active="status.processing === pkg.id ? activeStep : undefined" :disabled="disabled" @run="start" @channel="saveChannel" />
      </ul>
      <details v-if="other.length" class="package-inventory">
        <summary>
          <UiIcon name="chevron-right" />
          {{ t(actions.length ? 'ui.packages.other' : 'ui.packages.inventory', { count: other.length }) }}
          <span v-if="hasSources && missing" class="source-count">
            {{ t('ui.packages.without_source', missing) }}
          </span>
        </summary>
        <ul class="package-list">
          <PackageUpdateRow v-for="pkg in other" :key="pkg.id" :pkg="pkg" :name="packageTitle(pkg)" :included="included"
            :active="status.processing === pkg.id ? activeStep : undefined" :disabled="disabled" @run="start" @channel="saveChannel" />
        </ul>
        <button v-if="hasSources && missing" type="button" class="setup-toggle" :aria-expanded="setup" @click="setup = !setup">
          {{ t('ui.packages.setup') }} <UiIcon :name="setup ? 'chevron-down' : 'chevron-right'" />
        </button>
        <PackageSourceGuide v-if="hasSources && missing && setup" v-bind="sourceGuide" />
      </details>
    </template>
  </section>
</template>

<style scoped>
.package-updates {
  --package-inset: clamp(1rem, 2vw, 1.5rem);
  container: updates / inline-size;
  padding: 0;
  overflow-wrap: anywhere;
}
.package-summary, .summary-actions, .summary-detail, .headline, .policy-heading, .policy-saved, .policy-description,
.package-inventory summary, .setup-toggle {
  display: flex;
  align-items: center;
  gap: 0.5rem;
}
.package-summary {
  justify-content: space-between;
  gap: 1rem;
  padding: 1.25rem var(--package-inset);
  background: linear-gradient(100deg, color-mix(in srgb, var(--gold) 10%, transparent), transparent 80%);
  border-radius: inherit;
}
.summary-copy { min-inline-size: 0; }
.package-summary h2 {
  margin: 0 0 0.25rem;
  font: 700 0.75rem/1.4 var(--font-display);
  color: var(--accent-text);
  text-transform: uppercase;
  letter-spacing: 0.08em;
}
.headline {
  font: 700 1.5rem/1.25 var(--font-display);
  letter-spacing: -0.02em;
}
.warning { color: var(--warning-strong); }
.success, .policy-saved { color: var(--good); }
.summary-detail, .policy-description, .source-count {
  color: var(--muted);
  font-size: 0.84375rem;
  line-height: 1.5;
  font-weight: 400;
}
.summary-detail, .policy-description {
  flex-wrap: wrap;
  gap: 0.125rem 0.75rem;
}
.summary-detail:not(:empty) { margin-top: 0.25rem; }
.summary-actions { flex: none; }
.package-progress {
  display: grid;
  gap: 0.375rem;
  flex: none;
  width: 15rem;
  font-variant-numeric: tabular-nums;
  font-size: 0.875rem;
  text-align: end;
}
.package-progress progress {
  appearance: none;
  width: 100%;
  height: 0.5rem;
  border: 0;
  border-radius: 1rem;
  overflow: hidden;
  background-color: var(--raised);
  accent-color: var(--accent-text);
}
.package-progress progress::-webkit-progress-bar { background: var(--raised); }
.package-progress progress::-webkit-progress-value { background: var(--accent-text); }
.package-progress progress::-moz-progress-bar { background: var(--accent-text); }
.package-progress progress:indeterminate {
  appearance: auto;
}
.package-loading { margin: var(--package-inset); }
.package-updates :deep(.vs-button:disabled) { opacity: 0.55; }
.package-updates > .vs-inline-alert { margin: 0 var(--package-inset) 1rem; }
.package-policy {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(12rem, auto);
  align-items: center;
  gap: 0.125rem 1rem;
  padding: 0.875rem var(--package-inset);
  border-block-start: 1px solid var(--line);
  background-color: color-mix(in srgb, var(--subtle) 42%, transparent);
}
.policy-heading { flex-wrap: wrap; font-size: 0.9375rem; font-weight: 600; }
.policy-heading > .vs-icon { margin-inline: 0.0625rem 0.375rem; color: var(--muted); }
.policy-saved { gap: 0.125rem; font-size: 0.8125rem; }
.policy-description { padding-inline-start: 2.125rem; }
.policy-description time { color: var(--secondary); }
.package-policy select { grid-column: 2; grid-row: 1 / 3; }
.package-list { padding: 0; margin: 0; list-style: none; }
.package-inventory { border-block-start: 1px solid var(--line); }
.package-inventory summary, .setup-toggle {
  min-block-size: 3rem;
  padding: 0.625rem var(--package-inset);
  color: var(--secondary);
  font-size: 0.875rem;
  font-weight: 600;
  list-style: none;
  cursor: pointer;
}
.package-inventory summary::-webkit-details-marker { display: none; }
.package-inventory[open] summary .vs-icon { transform: rotate(90deg); }
.package-inventory summary:hover, .setup-toggle:hover { color: var(--accent-text); background: var(--subtle); }
.source-count { margin-inline-start: auto; text-align: end; }
.setup-toggle { border: none; background: none; color: var(--accent-text); }
@container updates (max-width: 45rem) {
  .summary-actions .quick-check { flex: 0 0 2.75rem; padding: 0; }
  .quick-check :deep(span) { display: none; }
}
@container updates (max-width: 40rem) {
  .package-summary { flex-direction: column; align-items: stretch; padding-block: 1rem; gap: 0.875rem; }
  .summary-actions { gap: 0.25rem; }
  .package-progress { width: 100%; text-align: start; }
  .summary-actions .vs-button { min-inline-size: 0; min-block-size: 2.75rem; }
  .summary-actions .vs-button:not(.quick-check) { flex: 1 1 auto; padding-inline: 0.5rem; }
  .headline { font-size: 1.375rem; }
  .package-policy { grid-template-columns: minmax(0, 1fr); gap: 0.5rem; }
  .policy-heading > .vs-icon { margin-inline: 0; }
  .package-policy select { grid-column: auto; grid-row: auto; min-block-size: 2.75rem; }
  .policy-description { padding: 0; }
}
@container updates (max-width: 21rem) {
  .summary-actions:has(.vs-button + .vs-button) .vs-button:not(.quick-check) :deep(.vs-button__icon) { display: none; }
  .summary-actions .vs-button:not(.quick-check) { padding-inline: 0.375rem; }
}
@container updates (max-width: 19rem) {
  /* Use the inset for the refresh target without shrinking its hit area. */
  .summary-actions:has(.quick-check) { margin-inline-start: -0.625rem; gap: 0.125rem; }
  .summary-actions .quick-check + .vs-button { padding-inline: 0.25rem; }
}
</style>
