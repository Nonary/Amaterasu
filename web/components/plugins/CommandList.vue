<script setup lang="ts">
import { computed, ref, useId } from 'vue';
import { useI18n } from 'vue-i18n';
import { AppButton, StatusBadge } from '@/components/ui';
import { acceptsPluginSetting, type PluginSettingField, type PluginSettingValue } from '@/services/pluginSettings';
import { commandList, validCommands, type Command } from './commands';

const props = defineProps<{
  field: PluginSettingField;
  value?: PluginSettingValue;
  disabled: boolean;
  replacement: boolean;
  shortcut: boolean;
}>();
const emit = defineEmits<{ change: [key: string, value: PluginSettingValue] }>();
const { t } = useI18n();
const server = computed(() => props.shortcut);
const rows = computed(() => commandList(props.value));
const raw = ref(false);
const errorId = useId();
const columns = computed(() => server.value
  ? [{ key: 'name', label: t('ui.clientExtensions.commandName') }, { key: 'cmd', label: t('ui.clientExtensions.command') }]
  : [{ key: 'do', label: t('ui.clientExtensions.resume') }, { key: 'undo', label: t('ui.clientExtensions.pause') }]);
const error = computed(() => {
  if (!acceptsPluginSetting(props.field, props.value) && props.field.kind === 'text') {
    return t('ui.plugins.validation.text', { count: props.field.maxLength });
  }
  if (!validCommands(server.value, props.value)) {
    return t(server.value ? 'ui.clientExtensions.invalidServer' : 'ui.clientExtensions.invalidTransition');
  }
  return '';
});

function apply(edit: (draft: Command[]) => void) {
  const entries = commandList(props.value);
  if (!entries) return;
  edit(entries);
  emit('change', props.field.key, JSON.stringify(entries));
}

function keyFor(row: Command, key: string) {
  if (key === 'name' && 'cmd_name' in row) return 'cmd_name';
  if (key === 'cmd' && 'cmd_val' in row) return 'cmd_val';
  return key;
}

function change(index: number, key: string, event: Event) {
  const value = (event.target as HTMLInputElement).value;
  apply((draft) => {
    const row = draft[index];
    row[keyFor(row, key)] = value;
  });
}

function move(index: number, distance: number) {
  apply((draft) => draft.splice(index + distance, 0, ...draft.splice(index, 1)));
}

function add() {
  apply((draft) => draft.push(server.value ? { name: '', cmd: '' } : { do: '', undo: '' }));
}
</script>

<template>
  <fieldset class="client-commands" :disabled="disabled" :aria-describedby="error ? errorId : undefined">
    <legend>{{ field.label }}</legend>
    <StatusBadge v-if="replacement" :label="t('ui.plugins.replacement')" tone="warning" compact />
    <p class="vs-field__helper">{{ t(server ? 'ui.clientExtensions.serverHelp' : 'ui.clientExtensions.globalHelp') }}</p>
    <template v-if="rows && !raw">
      <div v-for="(row, index) in rows" :key="index" class="client-commands__row">
        <label v-for="column in columns" :key="column.key" class="vs-field">
          <span class="vs-field__label">{{ column.label }} {{ index + 1 }}</span>
          <input
            class="vs-input"
            :value="row[keyFor(row, column.key)] ?? ''"
            autocomplete="off"
            spellcheck="false"
            @input="change(index, column.key, $event)"
          />
        </label>
        <div class="toolbar">
          <AppButton v-if="rows.length > 1" size="compact" :disabled="!index" :label="t('ui.clientExtensions.moveUp')" @click="move(index, -1)" />
          <AppButton v-if="rows.length > 1" size="compact" :disabled="index === rows.length - 1" :label="t('ui.clientExtensions.moveDown')" @click="move(index, 1)" />
          <AppButton size="compact" :label="t('ui.clientExtensions.remove')" @click="apply((draft) => draft.splice(index, 1))" />
        </div>
      </div>
    </template>
    <textarea
      v-else
      class="vs-input"
      :aria-label="field.label + ' (JSON)'"
      :value="typeof value === 'string' ? value : ''"
      rows="3"
      spellcheck="false"
      @input="emit('change', field.key, ($event.target as HTMLTextAreaElement).value)"
    />
    <p v-if="error" :id="errorId" class="client-commands__error" role="status">{{ error }}</p>
    <div class="toolbar">
      <AppButton
        v-if="rows && !raw"
        size="compact"
        :disabled="rows.length >= (server ? 256 : 16)"
        :label="t(server ? 'ui.clientExtensions.addServer' : 'ui.clientExtensions.addTransition')"
        @click="add"
      />
      <AppButton v-if="rows" size="compact" :label="t(raw ? 'ui.clientExtensions.editRows' : 'ui.clientExtensions.editJson')" @click="raw = !raw" />
    </div>
  </fieldset>
</template>

<style scoped>
.client-commands {
  min-width: 0;
  margin: var(--vs-space-16) 0 0;
  padding: 0;
  border: 0;
}
.client-commands legend { font-weight: 600; padding: 0; }
.client-commands__row {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 16rem), 1fr));
  gap: var(--vs-space-12);
  align-items: end;
  margin-block: var(--vs-space-12);
}
.client-commands__row .vs-field { min-width: 0; }
.client-commands__error { color: var(--vs-color-status-danger); }
.client-commands textarea { resize: vertical; width: 100%; font-family: monospace; }
.client-commands .toolbar { flex-wrap: wrap; margin-top: var(--vs-space-8); }
</style>
