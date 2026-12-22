<script setup lang="ts">
import { computed, useId } from 'vue';
import { useI18n } from 'vue-i18n';
import { SettingRow, StatusBadge } from '@/components/ui';
import { acceptsPluginSetting, type PluginSettingField, type PluginSettingValue } from '@/services/pluginSettings';

defineOptions({ inheritAttrs: false });

const props = defineProps<{
  field: PluginSettingField;
  value?: PluginSettingValue;
  disabled: boolean;
  replacement: boolean;
}>();
const emit = defineEmits<{ change: [key: string, value: PluginSettingValue | undefined] }>();
const { t } = useI18n();

const controlId = `plugin-setting-${useId()}`;
const errorId = `${controlId}-error`;
const invalid = computed(() => !acceptsPluginSetting(props.field, props.value));

function describedBy(descriptionId?: string): string | undefined {
  return [descriptionId, invalid.value ? errorId : undefined].filter(Boolean).join(' ') || undefined;
}

function readNumber(event: Event) {
  const value = (event.target as HTMLInputElement).valueAsNumber;
  emit('change', props.field.key, Number.isFinite(value) ? value : undefined);
}
</script>

<template>
  <SettingRow :label="field.label" :description="field.description" :control-id="controlId" :disabled="disabled">
    <template v-if="replacement" #meta>
      <StatusBadge :label="t('ui.plugins.replacement')" tone="warning" compact />
    </template>
    <template #default="{ descriptionId }">
      <label v-if="field.kind === 'boolean'" class="vs-switch">
        <input
          :id="controlId"
          type="checkbox"
          role="switch"
          :checked="value === true"
          :disabled="disabled"
          :aria-describedby="describedBy(descriptionId)"
          @change="emit('change', field.key, ($event.target as HTMLInputElement).checked)"
        />
        <span class="vs-switch__track" aria-hidden="true" />
      </label>
      <select
        v-else-if="field.kind === 'choice'"
        :id="controlId"
        class="vs-select"
        :value="value"
        :disabled="disabled"
        :aria-describedby="describedBy(descriptionId)"
        @change="emit('change', field.key, ($event.target as HTMLSelectElement).value)"
      >
        <option v-for="option in field.options" :key="option.value" :value="option.value">
          {{ option.label }}
        </option>
      </select>
      <div v-else class="plugin-input">
        <input
          v-if="field.kind === 'text'"
          :id="controlId"
          type="text"
          class="vs-input"
          :value="value ?? ''"
          :disabled="disabled"
          :aria-invalid="invalid || undefined"
          :aria-describedby="describedBy(descriptionId)"
          @input="emit('change', field.key, ($event.target as HTMLInputElement).value)"
        />
        <input
          v-else
          :id="controlId"
          type="number"
          class="vs-input"
          :value="value ?? ''"
          :min="field.min"
          :max="field.max"
          :step="field.step ?? (field.kind === 'integer' ? 1 : 'any')"
          :disabled="disabled"
          :aria-invalid="invalid || undefined"
          :aria-describedby="describedBy(descriptionId)"
          @input="readNumber"
        />
        <p v-if="invalid" :id="errorId" class="plugin-input__error">
          {{
            field.kind === 'text'
              ? t('ui.plugins.validation.text', { count: field.maxLength })
              : t(`ui.plugins.validation.${field.kind}`)
          }}
          <span v-if="field.kind !== 'text' && field.min !== undefined">
            {{ t('ui.plugins.validation.minimum', { value: field.min }) }}
          </span>
          <span v-if="field.kind !== 'text' && field.max !== undefined">
            {{ t('ui.plugins.validation.maximum', { value: field.max }) }}
          </span>
        </p>
      </div>
    </template>
  </SettingRow>
</template>

<style scoped>
.plugin-input,
.plugin-input > .vs-input {
  width: 100%;
}

.plugin-input__error {
  margin: var(--vs-space-4) 0 0;
  color: var(--vs-color-status-danger);
  font-size: var(--vs-type-size-helper);
}
</style>
