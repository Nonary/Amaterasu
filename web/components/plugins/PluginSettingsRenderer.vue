<script setup lang="ts">
import type { FieldEditors } from './fieldEditors';
import PluginSettingsField from './PluginSettingsField.vue';
import type { PluginSettingsComponent, PluginSettingValue } from '@/services/pluginSettings';

defineOptions({ inheritAttrs: false });

defineProps<{
  components: readonly PluginSettingsComponent[];
  editors?: FieldEditors;
  values: ReadonlyMap<string, PluginSettingValue | undefined>;
  replacementFields: ReadonlySet<string>;
  disabled: boolean;
}>();
const emit = defineEmits<{ change: [key: string, value: PluginSettingValue | undefined] }>();
</script>

<template>
  <div class="plugin-components">
    <template v-for="(component, index) in components" :key="index">
      <fieldset v-if="component.kind === 'group'" class="plugin-components__group">
        <legend v-if="component.title" class="plugin-components__legend">{{ component.title }}</legend>
        <PluginSettingsRenderer
          :components="component.children"
          :editors="editors"
          :values="values"
          :replacement-fields="replacementFields"
          :disabled="disabled"
          @change="(key, value) => emit('change', key, value)"
        />
      </fieldset>
      <p v-else-if="component.kind === 'text'" class="plugin-components__text">{{ component.text }}</p>
      <component
        :is="editors?.get(component.field.key)?.component ?? PluginSettingsField"
        v-else-if="component.kind === 'field'"
        :key="component.field.key"
        v-bind="editors?.get(component.field.key)?.props"
        :field="component.field"
        :value="values.get(component.field.key)"
        :replacement="replacementFields.has(component.field.key)"
        :disabled="disabled"
        @change="(key: string, value: PluginSettingValue | undefined) => emit('change', key, value)"
      />
    </template>
  </div>
</template>

<style scoped>
.plugin-components__group {
  min-width: 0;
  margin: var(--vs-space-16) 0 0;
  padding: 0;
  border: 0;
}

.plugin-components__group .plugin-components__group {
  padding-inline-start: var(--vs-space-12);
}

.plugin-components__legend {
  padding: 0;
  font-weight: 600;
}

.plugin-components__text {
  color: var(--vs-color-text-secondary);
  overflow-wrap: anywhere;
  white-space: pre-wrap;
}
</style>
