<script setup lang="ts">
import { useI18n } from 'vue-i18n';
import { AppButton } from '@/components/ui';
import type { PolicyDraft } from './clientPolicy';
import type { DeviceSection } from '@/services/clientConsole';
import PluginSettingsField from '@/components/plugins/PluginSettingsField.vue';

defineProps<{ busy: boolean; sections: DeviceSection[] }>();
const draft = defineModel<PolicyDraft>({ required: true });
const { t } = useI18n();
const phases = ['connect', 'disconnect'] as const;

function toggle(key: string, bit: number, event: Event) {
  const enabled = (event.target as HTMLInputElement).checked;
  const mask = Number(draft.value.values[key]);
  draft.value.values[key] = (enabled ? mask | bit : mask & ~bit) >>> 0;
}
</script>

<template>
  <details v-for="section in sections" :key="section.id" class="extension">
    <summary>{{ section.title }}</summary>
    <fieldset :disabled="busy">
      <legend class="vs-sr-only">{{ section.title }}</legend>
      <template v-for="{ field, flags, viewMask } in section.fields" :key="field.key">
        <template v-if="flags">
          <p v-if="field.description">{{ field.description }}</p>
          <div class="client-grants">
            <label v-for="[bit, label] in flags" :key="bit">
              <input
                type="checkbox"
                :checked="Boolean(Number(draft.values[field.key]) & bit)"
                @change="toggle(field.key, bit, $event)"
              />
              {{ label }}
            </label>
          </div>
          <p v-if="viewMask && !(Number(draft.values[field.key]) & viewMask)">{{ t('ui.clientExtensions.noView') }}</p>
        </template>
        <PluginSettingsField
          v-else
          :field="field"
          :value="draft.values[field.key]"
          :disabled="busy"
          :replacement="false"
          @change="(key, value) => draft.values[key] = value"
        />
      </template>
      <template v-if="section.commands">
        <label>
          <input v-model="draft.allowCommands" type="checkbox" />
          {{ t('ui.clientExtensions.events') }}
        </label>
        <template v-if="draft.allowCommands">
          <p>{{ t('ui.clientExtensions.eventsHint') }}</p>
          <div v-for="phase in phases" :key="phase" class="client-phase">
            <strong>{{ t('ui.clientExtensions.' + phase) }}</strong>
            <div v-for="(_, index) in draft[phase]" :key="index" class="client-command">
              <textarea
                v-model="draft[phase][index]"
                :aria-label="t('ui.clientExtensions.' + phase) + ' ' + (index + 1)"
                class="vs-input"
                spellcheck="false"
                maxlength="2048"
                rows="2"
                required
              />
              <AppButton
                :label="t('ui.clientExtensions.remove')"
                variant="tertiary"
                size="compact"
                @click="draft[phase].splice(index, 1)"
              />
            </div>
            <AppButton
              :label="t('ui.clientExtensions.add')"
              :disabled="draft[phase].length >= 16"
              size="compact"
              @click="draft[phase].push('')"
            />
          </div>
        </template>
      </template>
    </fieldset>
  </details>
</template>

<style scoped>
.extension { min-width: 0; }
.extension summary {
  cursor: pointer;
  color: var(--vs-color-text-primary);
  font-weight: var(--vs-type-weight-semibold);
  padding-block: var(--vs-space-12);
}
.extension fieldset, .client-phase {
  display: grid;
  gap: var(--vs-space-12);
  min-width: 0;
  margin: 0;
  border: none;
  padding: 0;
}
.extension p {
  color: var(--vs-color-text-secondary);
  font-size: var(--vs-type-size-metadata);
  margin: 0;
}
.client-grants {
  display: grid;
  gap: var(--vs-space-12);
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 12rem), 1fr));
}
.extension label, .client-command {
  display: flex;
  align-items: center;
  gap: var(--vs-space-8);
}
.extension input { accent-color: var(--vs-color-accent-default); }
.client-phase { justify-items: start; }
.client-command { width: 100%; }
.client-command textarea { flex: 1; min-width: 0; resize: vertical; }
</style>
