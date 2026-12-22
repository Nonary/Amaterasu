import type { Component } from 'vue';
import type { PluginSettingField, PluginSettingValue } from '@/services/pluginSettings';

// Local overrides keep the plugin editor's revision checks and change tracking.
// Only the host view can supply a renderer. A settings schema cannot name one.
export interface FieldEditor {
  component: Component;
  props?: { shortcut: boolean };
  valid: (field: PluginSettingField, value: PluginSettingValue | undefined) => boolean;
}
export type FieldEditors = ReadonlyMap<string, FieldEditor>;
