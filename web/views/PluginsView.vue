<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref, shallowRef } from 'vue';
import { useI18n } from 'vue-i18n';
import CommandList from '@/components/plugins/CommandList.vue';
import { validCommands } from '@/components/plugins/commands';
import CoreUpdates from '@/components/plugins/CoreUpdates.vue';
import PackageUpdates from '@/components/plugins/PackageUpdates.vue';
import PluginPermissions from '@/components/plugins/PluginPermissions.vue';
import PluginDriverList from '@/components/plugins/PluginDriverList.vue';
import PluginSettingsEditor from '@/components/plugins/PluginSettingsEditor.vue';
import VirtualScreenCheck from '@/components/plugins/VirtualScreenCheck.vue';
import { AppButton, EmptyState, InlineAlert, LoadingSkeleton, PageHeader } from '@/components/ui';
import { useUnsavedChanges } from '@/composables/useUnsavedChanges';
import { loadPluginSettings, type PluginSettings, type PluginSettingsCatalog } from '@/services/pluginSettings';

const { t } = useI18n();
const permissions = ref<InstanceType<typeof PluginPermissions>>();
const catalog = shallowRef<PluginSettingsCatalog>();
const loading = ref(true);
const failed = ref(false);
const lifetime = new AbortController();
const dirtyPlugins = reactive(new Set<string>());
const absentPlugins = shallowRef<ReadonlySet<string>>(new Set());
const virtualScreenId = 'vibeshine.virtual-screen';

function jumpToSettings(event: Event) {
  const select = event.target as HTMLSelectElement;
  const editor = document.getElementById('plugin-settings-' + select.value);
  select.value = '';
  editor?.focus({ preventScroll: true });
  editor?.scrollIntoView({ block: 'start' });
}

function editors(id: string) {
  const bindings = catalog.value?.client?.bindings?.[id];
  if (!bindings) return;
  const result = new Map<string, import('@/components/plugins/fieldEditors').FieldEditor>();
  for (const kind of ['shortcuts', 'transitions'] as const) {
    const key = bindings[kind];
    if (!key) continue;
    const shortcut = kind === 'shortcuts';
    result.set(key, { component: CommandList, props: { shortcut }, valid: (_, value) => validCommands(shortcut, value) });
  }
  return result;
}
let requesting = false;

useUnsavedChanges(computed(() => dirtyPlugins.size > 0));

function setDirty(id: string, dirty: boolean) {
  if (dirty) dirtyPlugins.add(id);
  else {
    dirtyPlugins.delete(id);
    if (catalog.value && absentPlugins.value.has(id)) {
      catalog.value = { ...catalog.value, plugins: catalog.value.plugins.filter((plugin) => plugin.id !== id) };
    }
  }
}

function recordReload(plugin: PluginSettings) {
  if (!catalog.value) return;
  absentPlugins.value = new Set([...absentPlugins.value].filter((id) => id !== plugin.id));
  catalog.value = {
    ...catalog.value,
    plugins: catalog.value.plugins.map((entry) => entry.id === plugin.id && entry.revision <= plugin.revision ? plugin : entry),
  };
}

async function load(background = false) {
  if (requesting) return;
  requesting = true;
  if (!background) {
    loading.value = true;
    failed.value = false;
  }
  try {
    const latest = await loadPluginSettings(lifetime.signal);
    const ids = new Set(latest.plugins.map((plugin) => plugin.id));
    const retained = catalog.value?.plugins.filter((plugin) => dirtyPlugins.has(plugin.id) && !ids.has(plugin.id)) ?? [];
    absentPlugins.value = new Set(retained.map((plugin) => plugin.id));
    catalog.value = { ...latest, plugins: [...latest.plugins, ...retained] };
  } catch {
    if (!background && !lifetime.signal.aborted) failed.value = true;
  } finally {
    requesting = false;
    loading.value = false;
  }
}

function refreshOnFocus() {
  if (document.visibilityState === 'visible' && catalog.value) void load(true);
}

onMounted(() => {
  window.addEventListener('focus', refreshOnFocus, { signal: lifetime.signal });
  document.addEventListener('visibilitychange', refreshOnFocus, { signal: lifetime.signal });
  void load();
});
onBeforeUnmount(() => lifetime.abort());
</script>

<template>
  <div class="page page--narrow section-stack plugins-page">
    <PageHeader class="plugins-heading" :title="t('ui.nav.plugins')">
      <template v-if="catalog?.plugins.length" #actions>
        <select class="vs-select plugin-jump" :aria-label="t('ui.plugins.jump')" @change="jumpToSettings">
          <option value="" disabled selected>{{ t('ui.plugins.jump') }}</option>
          <option v-for="plugin in catalog.plugins" :key="plugin.id" :value="plugin.id">{{ plugin.title }}</option>
        </select>
      </template>
    </PageHeader>
    <PackageUpdates :plugins="catalog?.plugins" @permissions-changed="permissions?.refresh()" />
    <CoreUpdates />
    <PluginPermissions ref="permissions" />
    <PluginDriverList />
    <LoadingSkeleton v-if="loading" :lines="4" :label="t('ui.plugins.loading')" />
    <InlineAlert v-else-if="failed" tone="danger" announce="assertive">
      {{ t('ui.plugins.load_failed') }}
      <template #actions>
        <AppButton :label="t('ui.plugins.retry')" size="compact" @click="load()" />
      </template>
    </InlineAlert>
    <template v-else-if="catalog">
      <InlineAlert v-if="catalog.invalidEntries" tone="warning" announce="polite">
        {{ t('ui.plugins.invalid_schemas') }}
        <template v-if="!catalog.plugins.length" #actions>
          <AppButton :label="t('ui.plugins.retry')" size="compact" @click="load()" />
        </template>
      </InlineAlert>
      <PluginSettingsEditor
        v-for="plugin in catalog.plugins"
        :key="plugin.id"
        :id="'plugin-settings-' + plugin.id"
        tabindex="-1"
        :initial="plugin"
        :editors="editors(plugin.id)"
        :available="!absentPlugins.has(plugin.id)"
        @dirty="setDirty"
        @reloaded="recordReload"
      >
        <template v-if="plugin.id === virtualScreenId" #tools="{ disabled, revision }">
          <VirtualScreenCheck :disabled="disabled" :revision="revision" />
        </template>
      </PluginSettingsEditor>
      <EmptyState v-if="!catalog.plugins.length && !catalog.invalidEntries" :title="t('ui.plugins.empty')" icon="integrations">
        <AppButton :label="t('ui.plugins.refresh')" size="compact" @click="load()" />
      </EmptyState>
    </template>
  </div>
</template>

<style scoped>
.plugins-page { gap: 1.5rem; }
.plugins-heading {
  align-items: center;
  flex-direction: row;
  gap: 0.5rem;
  padding-bottom: 0;
  border-bottom: 0;
}
.plugins-heading :deep(.vs-page-header__actions) { width: auto; min-width: 0; }
.plugin-jump { inline-size: min(12rem, 51vw); padding-inline-end: 0.5rem; }
.plugin-editor { scroll-margin-block: 0.75rem; }
@media (max-width: 47.999rem) {
  .plugins-page { gap: 1rem; }
  .plugin-jump { min-block-size: 2.75rem; }
}
</style>
