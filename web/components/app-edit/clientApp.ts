import { toRaw } from 'vue';

// Preserve absent defaults and unknown action fields on unrelated app edits.
export const clientAppKeys = [
  'scale-factor',
  'gamepad',
  'virtual-display',
  'use-app-identity',
  'per-client-app-identity',
  'allow-client-commands',
  'terminate-on-pause',
  'exclude-global-state-cmd',
  'state-cmd',
] as const;

type Action = { do: string; undo: string; elevated?: boolean };
type RecordFields = Record<string, unknown>;

export function clientAppDraft(app: RecordFields = {}) {
  const actions = app['state-cmd'];
  return {
    scale: typeof app['scale-factor'] === 'number' ? String(app['scale-factor']) : '',
    gamepad: typeof app.gamepad === 'string' ? app.gamepad : '',
    virtual: app['virtual-display'] === true,
    appIdentity: app['use-app-identity'] === true,
    clientIdentity: app['per-client-app-identity'] === true,
    clientCommands: app['allow-client-commands'] !== false,
    terminate: app['terminate-on-pause'] === true,
    excludeGlobal: app['exclude-global-state-cmd'] === true,
    actions: Array.isArray(actions)
      ? actions.map((entry): Action => ({ do: '', undo: '', ...entry }))
      : [] as Action[],
  };
}

export type ClientApp = ReturnType<typeof clientAppDraft>;

export function clientAppPayload(draft: ClientApp, saved: RecordFields | null): RecordFields {
  const original = toRaw(saved ?? {});
  const before = clientAppDraft(original);
  const result = Object.fromEntries(
    clientAppKeys.filter((key) => Object.hasOwn(original, key)).map((key) => [key, original[key]]),
  );
  for (const [field, key] of [
    ['virtual', 'virtual-display'],
    ['appIdentity', 'use-app-identity'],
    ['clientIdentity', 'per-client-app-identity'],
    ['clientCommands', 'allow-client-commands'],
    ['terminate', 'terminate-on-pause'],
    ['excludeGlobal', 'exclude-global-state-cmd'],
  ] as const) {
    if (draft[field] !== before[field]) result[key] = draft[field];
  }
  if (draft.gamepad !== before.gamepad) {
    if (draft.gamepad === '') delete result.gamepad;
    else result.gamepad = draft.gamepad;
  }
  if (draft.scale !== before.scale) {
    if (draft.scale === '') delete result['scale-factor'];
    else result['scale-factor'] = Number(draft.scale);
  }
  if (JSON.stringify(draft.actions) !== JSON.stringify(before.actions)) {
    result['state-cmd'] = draft.actions.filter((entry) => entry.do || entry.undo).map(toRaw);
  }
  return result;
}

