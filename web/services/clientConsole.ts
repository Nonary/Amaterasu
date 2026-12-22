import { readField, type PluginSettingField, type PluginSettingValue } from './pluginSettings';

export interface ClientLinks {
  name: string;
  scheme: string;
  file_extension: string;
  pairing: { pin: string; passphrase: string; name: string };
  shortcut: {
    action: string;
    fields: Array<[string, 'host_id' | 'host_uuid' | 'host_name' | 'app_uuid' | 'app_name']>;
    format: 'json' | 'properties' | { bracketed: { heading: string } };
  };
}

export interface ClientConsole {
  provider?: string;
  monitor_profiles?: boolean;
  enabled: boolean;
  invitations: boolean;
  features?: {
    name: string;
    invitation_title?: string;
    applications: boolean;
    devices: boolean;
    launch: boolean;
    reorder: boolean;
    links?: ClientLinks;
  };
  bindings: Record<string, { shortcuts?: string; transitions?: string }>;
  applications?: {
    id: string;
    keys: Record<string, string>;
    schema: { title: string; fields: Array<{ key: string; default: PluginSettingValue }> };
  }[];
  devices: {
    id: string;
    keys: Record<string, string>;
    schema: { title: string; fields: Array<{ key: string; default: PluginSettingValue }> };
    flags: Array<{ field: string; items: Array<[number, string]> }>;
    rules: Array<{ field: string; operation: string; require: { any_bits?: number } }>;
  }[];
}

export interface DeviceSection {
  id: string;
  title: string;
  commands: boolean;
  fields: Array<{
    field: PluginSettingField;
    initial: PluginSettingValue;
    flags?: Array<[number, string]>;
    viewMask?: number;
  }>;
}

// Use the same field decoder as the settings catalog. No schema can name a
// component, execute an expression or supply markup.
export function deviceSections(client?: ClientConsole): DeviceSection[] {
  return (client?.devices ?? []).map(({ id, keys, schema, flags, rules }) => ({
    id,
    title: schema.title,
    commands: id === client?.provider && Boolean(client.features?.devices),
    fields: schema.fields.map((raw) => ({
      field: { ...readField(raw), key: keys[raw.key] },
      initial: raw.default,
      flags: flags.find(({ field }) => field === raw.key)?.items,
      viewMask: rules.find((rule) => rule.field === raw.key && rule.operation === 'stream.view')?.require.any_bits,
    })),
  }));
}
