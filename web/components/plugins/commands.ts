import type { PluginSettingValue } from '@/services/pluginSettings';

export type Command = Record<string, string | boolean>;

export function commandList(value: PluginSettingValue | undefined): Command[] | undefined {
  if (typeof value !== 'string') return;
  try {
    const rows: unknown = JSON.parse(value);
    if (Array.isArray(rows) && rows.every((entry) =>
      entry && typeof entry === 'object' && !Array.isArray(entry))) return rows as Command[];
  } catch {
    // Preserve partial or unknown records in the raw editor.
  }
}

export function validCommands(server: boolean, value: PluginSettingValue | undefined): boolean {
  const rows = commandList(value);
  if (!rows || rows.length > (server ? 256 : 16)) return false;
  return rows.every((row) => {
    if (row.elevated !== undefined && row.elevated !== false) return false;
    const allowed = server ? ['name', 'cmd', 'cmd_name', 'cmd_val'] : ['do', 'undo'];
    if (Object.keys(row).some((key) => key !== 'elevated' && !allowed.includes(key))) return false;
    const command = (v: unknown) => typeof v === 'string' && !!v.trim() && !v.includes('\0');
    if (!server) return [row.do, row.undo].every((v) => v === undefined || v === '' || command(v));
    if (('name' in row && 'cmd_name' in row) || ('cmd' in row && 'cmd_val' in row)) return false;
    const name = row.name ?? row.cmd_name;
    return typeof name === 'string' && !!name.trim() && new TextEncoder().encode(name).length <= 128 &&
      !/[\u0000-\u001f\u007f-\u009f]/.test(name) && command(row.cmd ?? row.cmd_val);
  });
}
