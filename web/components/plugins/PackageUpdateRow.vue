<script setup lang="ts">
import { computed, ref } from 'vue';
import { useI18n } from 'vue-i18n';
import { AppButton, UiIcon } from '@/components/ui';
import type { PluginPackage, UpdateAction } from '@/composables/usePackageUpdates';

const props = defineProps<{
  pkg: PluginPackage;
  name: string;
  disabled: boolean;
  active?: string;
  included?: string;
}>();
const emit = defineEmits<{ run: [action: UpdateAction, id: string]; channel: [id: string, event: Event] }>();
const { t } = useI18n();
const bundle = computed(() => props.pkg.id === 'vibeshine-core');
const showId = computed(() => !bundle.value && props.name !== props.pkg.id);
const label = computed(() => showId.value ? props.name + ' (' + props.pkg.id + ')' : props.name);
const open = ref(false);
function reviewPermissions() {
  const heading = document.getElementById('permissions-title');
  heading?.focus({ preventScroll: true });
  heading?.scrollIntoView({ block: 'center' });
}
const errorMessage = computed(() => {
  const { error, downloaded } = props.pkg;
  if (!error) return '';
  if (downloaded && (error === 'repository' || error === 'metadata')) {
    return t('ui.packages.cached_errors.' + error);
  }
  return t('ui.packages.errors.' + error);
});
const retryCheck = computed(() => props.pkg.managed && props.pkg.error &&
  (!props.pkg.available || ['metadata', 'repository', 'cache', 'install'].includes(props.pkg.error)));
const installLabel = computed(() => props.pkg.downloaded ? 'install' : 'update');
</script>

<template>
  <li class="package-row" :class="{ 'package-row--active': active }">
    <UiIcon class="package-icon" :name="bundle ? 'package' : 'integrations'" :size="20" />
    <div class="package-info">
      <button v-if="bundle" class="package-name" type="button" :aria-expanded="open" @click="open = !open">
        {{ name }} <UiIcon :name="open ? 'chevron-down' : 'chevron-right'" :size="15" />
      </button>
      <strong v-else class="package-name"><bdi>{{ name }}</bdi></strong>
      <select v-if="pkg.managed && pkg.channel" class="vs-select package-channel"
        :value="pkg.channel" :aria-label="t('ui.packages.channel', { name: label })"
        :disabled="disabled" @change="emit('channel', pkg.id, $event)">
        <option value="stable">{{ t('ui.core_updates.channels.stable') }}</option>
        <option value="pre-release">{{ t('ui.core_updates.channels.pre-release') }}</option>
      </select>
      <div v-if="pkg.installed || pkg.downloaded || pkg.restartRequired || showId" class="package-meta">
        <span v-if="showId" dir="ltr">{{ pkg.id }}</span>
        <span v-if="pkg.installed" class="package-version" dir="ltr">
          {{ pkg.installed }}<template v-if="pkg.available"> → <b>{{ pkg.available }}</b></template>
        </span>
        <span v-if="pkg.downloaded && !active" class="package-complete"><UiIcon name="check-circle" />{{ t('ui.packages.ready') }}</span>
        <span v-if="pkg.restartRequired" class="package-complete"><UiIcon name="check-circle" />{{ t('ui.packages.installed') }}</span>
      </div>
    </div>
    <p v-if="pkg.error && !active" class="package-error">
      <UiIcon name="alert-triangle" />
      <span>{{ errorMessage }}
        <AppButton v-if="pkg.error === 'permissions'" size="compact" variant="tertiary"
          :label="t('ui.permissions.title')" @click="reviewPermissions" />
      </span>
    </p>
    <span v-if="active" class="package-state package-working">
      <span class="vs-button__spinner" aria-hidden="true" />{{ active }}
    </span>
    <div v-else-if="pkg.available || retryCheck" class="package-actions">
      <AppButton
        v-if="retryCheck" icon="refresh" :variant="pkg.available ? 'tertiary' : 'secondary'"
        size="compact" :disabled="disabled" :label="t('ui.packages.retry')"
        :aria-label="t('ui.packages.retry_one', { name: label })" @click="emit('run', 'check', pkg.id)"
      />
      <AppButton
        v-else-if="pkg.available && !pkg.downloaded" :icon="pkg.error ? 'refresh' : 'download'" variant="tertiary"
        size="compact" :disabled="disabled" :label="t(pkg.error ? 'ui.packages.retry_download' : 'ui.packages.download')"
        :aria-label="t(pkg.error ? 'ui.packages.retry_download_one' : 'ui.packages.download_one', { name: label })"
        @click="emit('run', 'download', pkg.id)"
      />
      <AppButton
        v-if="pkg.available" size="compact" :disabled="disabled" :label="t('ui.packages.' + installLabel)"
        :aria-label="t('ui.packages.' + installLabel + '_one', { name: label })" @click="emit('run', 'install', pkg.id)"
      />
    </div>
    <span v-else-if="!pkg.error && !pkg.restartRequired" class="package-state">
      <template v-if="!pkg.managed">{{ t('ui.packages.unmanaged') }}</template>
      <template v-else-if="pkg.checked"><UiIcon name="check" /> {{ t('ui.packages.current') }}</template>
      <template v-else>{{ t('ui.packages.unchecked') }}</template>
    </span>
    <div v-if="bundle && open" class="package-includes">
      <p>{{ t('ui.packages.bundle_hint') }}</p>
      <p v-if="included">{{ t('ui.packages.includes', { names: included }) }}</p>
    </div>
  </li>
</template>

<style scoped>
.package-channel { display: block; width: 10rem; max-width: 100%; margin-block: 0.4rem; }
.package-row {
  display: grid;
  grid-template-columns: 1.25rem minmax(0, 1fr) auto;
  align-items: center;
  gap: 0.5rem 0.875rem;
  padding: 0.875rem var(--package-inset);
  border-block-start: 1px solid var(--line);
}
.package-row--active { background: color-mix(in srgb, var(--gold) 10%, transparent); }
.package-icon { color: var(--muted); align-self: start; margin-top: 0.125rem; }
.package-name, .package-meta, .package-actions, .package-state, .package-complete {
  display: flex;
  align-items: center;
  gap: 0.375rem;
}
.package-name {
  width: fit-content;
  max-width: 100%;
  padding: 0;
  color: var(--fg);
  font-size: 0.9375rem;
  font-weight: 650;
  line-height: 1.4;
  text-align: start;
  background: none;
  border: 0;
}
button.package-name { cursor: pointer; }
button.package-name:hover { color: var(--accent-text); }
.package-meta, .package-includes, .package-state, .package-error {
  color: var(--muted);
  font-size: 0.875rem;
  line-height: 1.5;
}
.package-meta { flex-wrap: wrap; gap: 0.125rem 0.875rem; margin-top: 0.125rem; }
.package-version { font-variant-numeric: tabular-nums; }
.package-version b { color: var(--accent-text); font-weight: 600; }
.package-complete { color: var(--good); font-weight: 600; }
.package-actions, .package-state { grid-column: 3; grid-row: 1; justify-content: end; }
.package-actions { flex-wrap: wrap; }
.package-actions .vs-button { min-block-size: 2.25rem; }
.package-working { color: var(--secondary); font-weight: 600; }
.package-actions .vs-button--secondary { min-inline-size: 5.75rem; }
.package-error, .package-includes { grid-column: 2 / -1; margin: 0; }
.package-error { display: flex; align-items: baseline; gap: 0.375rem; color: var(--danger); }
.package-error .vs-icon { align-self: flex-start; margin-block-start: 0.125rem; }
.package-includes p { margin: 0; }
@container updates (max-width: 36rem) {
  .package-row { gap: 0.5rem 0.625rem; }
  .package-info:not(:has(+ .package-state)) { grid-column: 2 / -1; }
  .package-actions { grid-column: 1 / -1; grid-row: auto; }
  .package-actions .vs-button { min-inline-size: 0; flex-shrink: 1; min-block-size: 2.75rem; }
  .package-icon { align-self: center; margin: 0; }
  .package-error, .package-includes { grid-column: 1 / -1; }
  .package-state { max-width: 7rem; text-align: end; }
}
@container updates (max-width: 19rem) {
  .package-actions { flex-wrap: nowrap; }
  .package-actions .vs-button { padding-inline: 0.375rem; }
  .package-actions :deep(.vs-button__icon) { display: none; }
  .package-actions .vs-button--secondary { min-inline-size: 5rem; }
}
</style>
