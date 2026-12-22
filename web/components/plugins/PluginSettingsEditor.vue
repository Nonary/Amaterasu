<script setup lang="ts">
import { computed, reactive, ref, shallowRef, useId, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import { ApiError } from '@/api/client';
import { AppButton, ConfirmDialog, InlineAlert } from '@/components/ui';
import {
  acceptsPluginSetting,
  loadPluginSettings,
  savePluginSettings,
  type PluginSettings,
  type PluginSettingValue,
} from '@/services/pluginSettings';
import type { FieldEditors } from './fieldEditors';
import PluginSettingsRenderer from './PluginSettingsRenderer.vue';

const props = defineProps<{ initial: PluginSettings; available: boolean; editors?: FieldEditors }>();
const emit = defineEmits<{ dirty: [id: string, dirty: boolean]; reloaded: [plugin: PluginSettings] }>();
const { t } = useI18n();

const titleId = `plugin-title-${useId()}`;
const committed = shallowRef(props.initial);
const draft = reactive(new Map<string, PluginSettingValue | undefined>(Object.entries(committed.value.values)));
const saving = ref(false);
const reloading = ref(false);
const busy = computed(() => saving.value || reloading.value);
const conflict = ref(false);
const confirmReload = ref(false);
const error = ref<'save_failed' | 'storage_limit' | 'reload_failed' | 'unavailable' | ''>('');
const saved = ref(false);

const dirty = computed(() => committed.value.fields.some((field) => draft.get(field.key) !== committed.value.values[field.key]));
const valid = computed(() => committed.value.fields.every((field) => {
  const value = draft.get(field.key);
  return acceptsPluginSetting(field, value) && (props.editors?.get(field.key)?.valid(field, value) ?? true);
}));
const canSave = computed(() => props.available && (dirty.value || committed.value.invalidFields.size > 0) &&
  valid.value && !conflict.value);

watch(dirty, (changed) => emit('dirty', committed.value.id, changed));
watch([() => props.initial, busy, dirty], ([latest, pending, hasChanges]) => {
  if (pending || latest.revision <= committed.value.revision) return;
  if (hasChanges) {
    conflict.value = true;
    saved.value = false;
  } else {
    accept(latest);
  }
});

function edit(key: string, value: PluginSettingValue | undefined) {
  draft.set(key, value);
  saved.value = false;
}

function accept(plugin: PluginSettings) {
  committed.value = plugin;
  draft.clear();
  for (const [key, value] of Object.entries(plugin.values)) draft.set(key, value);
  conflict.value = false;
  saved.value = false;
  error.value = '';
}

async function save() {
  if (!canSave.value || busy.value) return;
  const baseline = committed.value;
  const changes = Object.fromEntries(
    [...draft].filter(
      (entry): entry is [string, PluginSettingValue] => entry[1] !== undefined &&
        (entry[1] !== baseline.values[entry[0]] || baseline.invalidFields.has(entry[0])),
    ),
  );

  saving.value = true;
  saved.value = false;
  error.value = '';
  try {
    accept(await savePluginSettings(baseline, changes));
    saved.value = true;
  } catch (failure) {
    if (failure instanceof ApiError && failure.status === 409) conflict.value = true;
    else if (failure instanceof ApiError && failure.status === 422) error.value = 'storage_limit';
    else error.value = 'save_failed';
  } finally {
    saving.value = false;
  }
}

async function reload() {
  reloading.value = true;
  saved.value = false;
  error.value = '';
  try {
    const { plugins } = await loadPluginSettings();
    const latest = plugins.find((plugin) => plugin.id === committed.value.id);
    if (!latest) {
      error.value = 'unavailable';
      return;
    }
    emit('reloaded', latest);
    accept(latest);
  } catch {
    error.value = 'reload_failed';
  } finally {
    reloading.value = false;
  }
}
</script>

<template>
  <form
    class="panel plugin-editor"
    :aria-labelledby="titleId"
    :aria-busy="busy || undefined"
    novalidate
    @submit.prevent="save"
  >
    <header class="panel__heading">
      <h2 :id="titleId">{{ committed.title }}</h2>
    </header>

    <InlineAlert v-if="!available" tone="warning" announce="polite">
      {{ t('ui.plugins.unavailable') }}
    </InlineAlert>
    <InlineAlert v-else-if="conflict" tone="warning" announce="assertive">
      {{ t('ui.plugins.conflict') }}
    </InlineAlert>
    <InlineAlert v-if="committed.invalidFields.size" tone="warning">
      {{ t('ui.plugins.repair') }}
    </InlineAlert>
    <InlineAlert v-if="error && (available || error !== 'unavailable')" tone="danger" announce="assertive">
      {{ t(`ui.plugins.${error}`) }}
    </InlineAlert>
    <InlineAlert v-if="saved" tone="success" announce="polite">
      {{ t('ui.plugins.saved') }}
    </InlineAlert>

    <PluginSettingsRenderer
      :components="committed.components"
      :editors="editors"
      :values="draft"
      :replacement-fields="committed.invalidFields"
      :disabled="busy"
      @change="edit"
    />

    <div v-if="committed.fields.length" class="toolbar plugin-editor__actions">
      <p v-if="dirty" class="plugin-editor__dirty" role="status">{{ t('ui.plugins.unsaved') }}</p>
      <div class="toolbar__spacer" />
      <AppButton
        :label="t('ui.plugins.reload')"
        :disabled="saving"
        :busy="reloading"
        @click="dirty ? (confirmReload = true) : reload()"
      />
      <AppButton
        type="submit"
        variant="primary"
        :label="t('ui.settings.save')"
        :disabled="reloading || !canSave"
        :busy="saving"
      />
    </div>

    <slot
      name="tools"
      :revision="committed.revision"
      :disabled="!available || busy || dirty || conflict || committed.invalidFields.size > 0"
    />

    <ConfirmDialog
      v-model:open="confirmReload"
      :title="t('ui.plugins.discard_title')"
      :description="t('ui.plugins.discard_detail')"
      :confirm-label="t('ui.plugins.discard_action')"
      @confirm="reload"
    />
  </form>
</template>

<style scoped>
.plugin-editor > .panel__heading {
  overflow-wrap: anywhere;
}

.plugin-editor > .vs-inline-alert + .vs-inline-alert {
  margin-top: var(--vs-space-8);
}

.plugin-editor__actions {
  margin-top: var(--vs-space-16);
}

.plugin-editor__dirty {
  margin: 0;
  color: var(--vs-color-text-secondary);
}
</style>
