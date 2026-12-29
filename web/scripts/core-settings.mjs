// Regenerate the host validation catalog after editing the upstream UI schema.
import { writeFileSync } from 'node:fs';
import { settingsDefaults, settingsFields } from '../configs/settingsSchema.ts';

const integrationDefaults = {
  playnite_sync_categories: [], playnite_exclude_categories: [], playnite_exclude_games: [],
  playnite_sync_plugins: [], playnite_exclude_plugins: [], steam_exclude_games: [], lutris_exclude_games: [],
  playnite_enabled: false, playnite_auto_sync: false, playnite_autosync_remove_uninstalled: false,
  steam_enabled: true, steam_auto_sync: false, steam_autosync_remove_uninstalled: true,
  lutris_enabled: true, lutris_auto_sync: true, lutris_autosync_remove_uninstalled: true,
  steam_include_tools: false, lutris_include_steam: false, adapter_pnp_id: '',
};
for (const provider of ['playnite','steam','lutris']) {
  integrationDefaults[provider + '_sync_all_installed'] = false;
  integrationDefaults[provider + '_recent_games'] = 10;
  integrationDefaults[provider + '_recent_max_age_days'] = 30;
}
// Keep host settings whose defaults or bounds aren't part of the console schema.
const hostDefaults = {
  amd_av1_tiles: 0,
  force_video_header_replace: false,
  macos_xbox_gamecontroller: false,
};
const hostFields = { amd_av1_tiles: { min: 0, max: 4 } };
const defaults = { ...hostDefaults, ...integrationDefaults, ...settingsDefaults };
const keys = [...new Set([...Object.keys(defaults), ...settingsFields.keys()])].sort();
const catalog = Object.fromEntries(keys.map(key => {
  const field = settingsFields.get(key) ?? hostFields[key] ?? {};
  const value = defaults[key];
  const kind = field.kind ?? (Array.isArray(value) ? 'list' : typeof value);
  const initial = kind === 'boolean' && typeof value === 'string' ? value === 'enabled' : value;
  return [key, {kind, default:initial ?? '',  min:field.min, max:field.max}];
}));
writeFileSync(new URL('../../sdk/host-runtime/crates/core/src/settings-catalog.json', import.meta.url), JSON.stringify(catalog, null, 2) + '\n');
