import type { ClientConsole } from "./clientConsole";
import { apiGet, apiPut } from '@/api/client';

export type PluginSettingValue = boolean | number | string;
export type PluginSettingsValues = Readonly<Record<string, PluginSettingValue>>;

interface FieldMetadata {
  key: string;
  label: string;
  description?: string;
}

interface SettingOption {
  value: string;
  label: string;
}

export type PluginSettingField = FieldMetadata & (
  | { kind: 'boolean' }
  | { kind: 'integer' | 'number'; min?: number; max?: number; step?: number }
  | { kind: 'text'; maxLength: number }
  | { kind: 'choice'; options: SettingOption[] }
);

export type PluginSettingsComponent =
  | { kind: 'group'; title?: string; children: PluginSettingsComponent[] }
  | { kind: 'text'; text: string }
  | { kind: 'field'; field: PluginSettingField };

export interface PluginSettings {
  id: string;
  title: string;
  revision: number;
  values: PluginSettingsValues;
  invalidFields: ReadonlySet<string>;
  fields: readonly PluginSettingField[];
  components: PluginSettingsComponent[];
}

export interface PluginSettingsCatalog {
  client?: ClientConsole;
  plugins: PluginSettings[];
  invalidEntries: number;
}

export class InvalidPluginSettings extends Error {}

const catalogPath = '/api/plugins/settings';
const fieldKey = /^(?!constructor$|prototype$)[a-z][a-z0-9_]{0,63}$/;
const moduleId = /^[a-z][a-z0-9._-]{0,202}$/;
const controlCharacter = /\p{Cc}/u;
const commonFieldKeys = ['key', 'label', 'description', 'kind', 'default'];

function requireSchema(condition: unknown): asserts condition {
  if (!condition) throw new InvalidPluginSettings();
}

function record(value: unknown, keys?: string[]): Record<string, unknown> {
  requireSchema(value !== null && typeof value === 'object' && !Array.isArray(value));
  if (keys) requireSchema(Object.keys(value).every((key) => keys.includes(key)));
  return value as Record<string, unknown>;
}

function text(value: unknown, max = 128, multiline = false): string {
  requireSchema(typeof value === 'string' && /[^\p{White_Space}]/u.test(value) && Array.from(value).length <= max);
  requireSchema(!controlCharacter.test(multiline ? value.replace(/[\n\t]/g, '') : value));
  return value;
}

function optionalText(value: unknown, max?: number, multiline?: boolean): string | undefined {
  return value == null ? undefined : text(value, max, multiline);
}

function hasNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value);
}

function optionalNumber(value: unknown): number | undefined {
  if (value == null) return undefined;
  requireSchema(hasNumber(value));
  return value;
}

export function acceptsPluginSetting(
  field: PluginSettingField,
  value: unknown,
): value is PluginSettingValue {
  switch (field.kind) {
    case 'boolean':
      return typeof value === 'boolean';
    case 'integer':
    case 'number':
      return hasNumber(value) && (field.kind !== 'integer' || Number.isSafeInteger(value)) &&
        (field.min === undefined || value >= field.min) &&
        (field.max === undefined || value <= field.max);
    case 'text':
      return typeof value === 'string' && !controlCharacter.test(value) && Array.from(value).length <= field.maxLength;
    case 'choice':
      return field.options.some((option) => option.value === value);
  }
}

export function readField(value: unknown): PluginSettingField {
  const data = record(value);
  const key = text(data.key);
  requireSchema(fieldKey.test(key));
  const metadata = { key, label: text(data.label), description: optionalText(data.description, 512, true) };

  let field: PluginSettingField;
  switch (data.kind) {
    case 'boolean':
      record(data, commonFieldKeys);
      field = { ...metadata, kind: data.kind };
      break;
    case 'integer':
    case 'number': {
      record(data, [...commonFieldKeys, 'min', 'max', 'step']);
      const min = optionalNumber(data.min);
      const max = optionalNumber(data.max);
      const step = optionalNumber(data.step);
      if (data.kind === 'integer') {
        requireSchema(min === undefined || Number.isSafeInteger(min));
        requireSchema(max === undefined || Number.isSafeInteger(max));
        requireSchema(step === undefined || Number.isSafeInteger(step));
      }
      requireSchema(min === undefined || max === undefined || min <= max);
      requireSchema(step === undefined || step > 0);
      field = { ...metadata, kind: data.kind, min, max, step };
      break;
    }
    case 'text':
      record(data, [...commonFieldKeys, 'maxLength']);
      requireSchema(hasNumber(data.maxLength) && Number.isInteger(data.maxLength) && data.maxLength > 0 && data.maxLength <= 2048);
      field = { ...metadata, kind: 'text', maxLength: data.maxLength };
      break;
    case 'choice': {
      record(data, [...commonFieldKeys, 'options']);
      requireSchema(Array.isArray(data.options) && data.options.length > 0 && data.options.length <= 64);
      const options = data.options.map((option: unknown) => {
        const { value, label } = record(option, ['value', 'label']);
        return { value: text(value), label: text(label) };
      });
      requireSchema(new Set(options.map((option) => option.value)).size === options.length);
      field = { ...metadata, kind: 'choice', options };
      break;
    }
    default:
      throw new InvalidPluginSettings();
  }
  requireSchema(acceptsPluginSetting(field, data.default));
  return field;
}

function readComponents(
  value: unknown,
  remainingFields: Map<string, PluginSettingField>,
  counter: { count: number },
  depth = 1,
): PluginSettingsComponent[] {
  requireSchema(Array.isArray(value) && value.length > 0 && depth <= 8);
  counter.count += value.length;
  requireSchema(counter.count <= 128);
  return value.map((component: unknown) => {
    const data = record(component);
    switch (data.kind) {
      case 'group':
        record(data, ['kind', 'title', 'children']);
        return {
          kind: 'group',
          title: optionalText(data.title),
          children: readComponents(data.children, remainingFields, counter, depth + 1),
        };
      case 'text':
        record(data, ['kind', 'text']);
        return { kind: 'text', text: text(data.text, 1024, true) };
      case 'field': {
        record(data, ['kind', 'key']);
        const field = remainingFields.get(text(data.key));
        requireSchema(field);
        remainingFields.delete(field.key);
        return { kind: 'field', field };
      }
      default:
        throw new InvalidPluginSettings();
    }
  });
}

function readPlugin(value: unknown): PluginSettings {
  const data = record(value);
  const id = text(data.id, 203);
  const title = text(data.title);
  const revision = data.revision;
  requireSchema(moduleId.test(id) && hasNumber(revision) && Number.isSafeInteger(revision) && revision >= 0);
  requireSchema(Array.isArray(data.fields) && data.fields.length > 0 && data.fields.length <= 64);
  const values = record(data.values);
  const fields = new Map<string, PluginSettingField>();
  const entries: Array<[string, PluginSettingValue]> = [];
  for (const value of data.fields) {
    const field = readField(value);
    const setting = values[field.key];
    requireSchema(!fields.has(field.key) && Object.hasOwn(values, field.key) && acceptsPluginSetting(field, setting));
    fields.set(field.key, field);
    entries.push([field.key, setting]);
  }
  requireSchema(Object.keys(values).length === fields.size);
  const invalidFields = new Set<string>();
  if (data.invalidFields !== undefined) {
    requireSchema(Array.isArray(data.invalidFields) && data.invalidFields.length <= fields.size);
    for (const key of data.invalidFields) {
      requireSchema(typeof key === 'string' && fields.has(key) && !invalidFields.has(key));
      invalidFields.add(key);
    }
  }
  const unreadFields = new Map(fields);
  const components = readComponents(data.components, unreadFields, { count: 0 });
  requireSchema(unreadFields.size === 0);
  return { id, title, revision, values: Object.fromEntries(entries), invalidFields, fields: [...fields.values()], components };
}

export async function loadPluginSettings(signal?: AbortSignal): Promise<PluginSettingsCatalog> {
  const { plugins: rows, client } = record(await apiGet<unknown>(catalogPath, { signal }));
  requireSchema(Array.isArray(rows));

  const ids = new Set<string>();
  const duplicates = new Set<string>();
  const plugins: PluginSettings[] = [];
  let invalidEntries = 0;
  for (const row of rows) {
    try {
      const plugin = readPlugin(row);
      if (ids.has(plugin.id)) duplicates.add(plugin.id);
      ids.add(plugin.id);
      plugins.push(plugin);
    } catch (error) {
      if (!(error instanceof InvalidPluginSettings)) throw error;
      invalidEntries += 1;
    }
  }
  const validPlugins = plugins.filter((plugin) => !duplicates.has(plugin.id));
  return { client: client as ClientConsole | undefined, plugins: validPlugins, invalidEntries: invalidEntries + plugins.length - validPlugins.length };
}

export async function savePluginSettings(
  plugin: PluginSettings,
  changes: PluginSettingsValues,
): Promise<PluginSettings> {
  const saved = readPlugin(await apiPut<unknown>(`${catalogPath}/${encodeURIComponent(plugin.id)}`, {
    revision: plugin.revision,
    values: changes,
  }));
  requireSchema(saved.id === plugin.id && saved.revision >= plugin.revision && saved.invalidFields.size === 0);
  return saved;
}
