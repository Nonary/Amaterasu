import { acceptsPluginSetting, type PluginSettingValue } from '@/services/pluginSettings';
import type { DeviceSection } from '@/services/clientConsole';

export interface ClientPolicy {
  [key: string]: unknown;
  allow_client_commands?: boolean;
  do?: Array<{ cmd: string }>;
  undo?: Array<{ cmd: string }>;
}

export interface PolicyDraft {
  values: Record<string, PluginSettingValue | undefined>;
  allowCommands: boolean;
  connect: string[];
  disconnect: string[];
}

function commands(value: unknown): string[] {
  return Array.isArray(value)
    ? value.filter((item) => typeof item?.cmd === 'string').map((item) => item.cmd)
    : [];
}

export function policyDraft(device: ClientPolicy, sections: DeviceSection[]): PolicyDraft {
  const values: PolicyDraft['values'] = {};
  for (const { fields } of sections) {
    for (const { field, initial, flags } of fields) {
      const stored = device[field.key];
      const value = stored === undefined ? initial :
        field.kind === 'integer' && typeof stored === 'string' && /^\d+$/.test(stored) ? Number(stored) : stored;
      values[field.key] = acceptsPluginSetting(field, value) ? value : flags ? 0 : undefined;
    }
  }
  return {
    values,
    allowCommands: device.allow_client_commands ?? false,
    connect: commands(device.do),
    disconnect: commands(device.undo),
  };
}

export function policyEdits(device: ClientPolicy, draft: PolicyDraft, sections: DeviceSection[]): ClientPolicy {
  const original = policyDraft(device, sections);
  const fields: ClientPolicy = {};
  for (const section of sections) {
    for (const { field } of section.fields) {
      const value = draft.values[field.key];
      if (value !== original.values[field.key] && acceptsPluginSetting(field, value)) fields[field.key] = value;
    }
  }
  if (draft.allowCommands !== original.allowCommands) fields.allow_client_commands = draft.allowCommands;
  if (JSON.stringify(draft.connect) !== JSON.stringify(original.connect)) {
    fields.do = draft.connect.map((cmd) => ({ cmd }));
  }
  if (JSON.stringify(draft.disconnect) !== JSON.stringify(original.disconnect)) {
    fields.undo = draft.disconnect.map((cmd) => ({ cmd }));
  }
  return fields;
}
