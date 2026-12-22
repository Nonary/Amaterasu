<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue';
import { useI18n } from 'vue-i18n';
import { AppButton, InlineAlert, LoadingSkeleton, StatusBadge, type StatusTone } from '@/components/ui';
import { loadPluginDrivers, type PluginDriver } from '@/services/pluginDrivers';

const { t } = useI18n();
const drivers = ref<PluginDriver[]>([]);
const loading = ref(true);
const failed = ref(false);
const lifetime = new AbortController();

const stateTone: Record<PluginDriver['state'], StatusTone> = {
  ready: 'success',
  inactive: 'warning',
  missing: 'warning',
  unavailable: 'warning',
  unsupported: 'neutral',
  unregistered: 'neutral',
};

async function load() {
  loading.value = true;
  failed.value = false;
  try {
    drivers.value = await loadPluginDrivers(lifetime.signal);
  } catch {
    if (!lifetime.signal.aborted) failed.value = true;
  } finally {
    loading.value = false;
  }
}

onMounted(load);
onBeforeUnmount(() => lifetime.abort());
</script>

<template>
  <section v-if="loading || failed || drivers.length" class="panel driver-list" aria-labelledby="driver-list-title">
    <header class="panel__heading">
      <h2 id="driver-list-title">{{ t('ui.plugins.drivers.title') }}</h2>
      <AppButton
        v-if="!failed && drivers.length"
        :label="t('ui.plugins.drivers.refresh')"
        icon="refresh"
        variant="tertiary"
        size="compact"
        :busy="loading"
        @click="load"
      />
    </header>
    <LoadingSkeleton v-if="loading && !drivers.length" :lines="2" />
    <InlineAlert v-if="failed" tone="warning" announce="polite">
      {{ t('ui.plugins.drivers.load_failed') }}
      <template #actions>
        <AppButton :label="t('ui.plugins.retry')" size="compact" @click="load" />
      </template>
    </InlineAlert>
    <ul v-else-if="drivers.length" class="driver-list__entries">
      <li v-for="driver in drivers" :key="driver.id" class="driver-list__entry">
        <div class="driver-list__heading">
          <h3>{{ driver.name }}</h3>
          <StatusBadge :tone="stateTone[driver.state]" :label="t(`ui.plugins.drivers.state.${driver.state}`)" compact />
          <StatusBadge :label="t(`ui.plugins.drivers.${driver.requirement}`)" compact />
        </div>
        <p class="driver-list__detail">{{ driver.detail }}</p>
        <p v-if="driver.version" class="driver-list__detail">
          {{ t('ui.plugins.drivers.version', { version: driver.version }) }}
        </p>
        <ul v-if="driver.requestedBy?.length" class="driver-list__requesters">
          <li v-for="plugin in driver.requestedBy" :key="`${plugin.publisher}.${plugin.module}`">
            {{ t(`ui.plugins.drivers.requested_by.${plugin.requirement}`, { module: plugin.module }) }}
          </li>
        </ul>
        <details v-if="driver.install" class="driver-list__setup">
          <summary>{{ t('ui.plugins.drivers.setup') }}</summary>
          <p>{{ driver.install.instructions }}</p>
          <pre v-if="driver.install.command"><code>{{ driver.install.command }}</code></pre>
          <p v-if="driver.install.documentation">
            {{ t('ui.plugins.drivers.documentation') }} <code>{{ driver.install.documentation }}</code>
          </p>
        </details>
      </li>
    </ul>
  </section>
</template>

<style scoped>
.driver-list__entries {
  margin: 0;
  padding: 0;
  list-style: none;
}

.driver-list__entry {
  overflow-wrap: anywhere;
}

.driver-list__entry + .driver-list__entry {
  margin-top: var(--vs-space-12);
  padding-top: var(--vs-space-12);
  border-top: 1px solid var(--vs-color-border-subtle);
}

.driver-list__heading {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--vs-space-8);
}

.driver-list__heading > h3,
.driver-list__detail {
  margin: 0;
}

.driver-list__requesters {
  margin: var(--vs-space-4) 0 0;
  padding-inline-start: var(--vs-space-16);
  color: var(--vs-color-text-secondary);
}

.driver-list__detail {
  margin-top: var(--vs-space-4);
  color: var(--vs-color-text-secondary);
}

.driver-list__setup {
  margin-top: var(--vs-space-12);
}

.driver-list__setup > summary {
  cursor: pointer;
}

.driver-list__setup > pre {
  padding: var(--vs-space-8);
  background: var(--vs-color-bg-subtle);
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
</style>
