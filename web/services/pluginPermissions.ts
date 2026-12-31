import { apiGet, apiRequest } from '@/api/client';

export type Action = 'approve' | 'extend' | 'deny' | 'revoke';
export interface Operation {
  interface: string;
  major: number;
  operation: string;
}

interface Combination {
  id: string;
  action: 'confirm' | 'deny' | 'warn';
  left: Operation[];
  right: Operation[];
}

export interface Review {
  owner: string;
  artifact: string;
  scope: string;
  platform: string;
  revision: number;
  status: 'pending' | 'approved' | 'denied' | 'revoked' | 'unsupported';
  automatic?: boolean;
  request: { level: 'user' | 'admin' | 'root'; required: Operation[]; optional: Operation[] };
  available: Operation[];
  approved: Operation[];
  private_defaults?: boolean;
  files?: Record<string, string>;
  previous_grants?: Operation[];
  combinations?: Combination[];
  confirmed_combinations?: string[];
  isolation?: { backend: 'bubblewrap' | 'appcontainer' | 'native'; active: number };
}

const path = '/api/plugins/permissions';
const name = /^[a-z][a-z0-9._-]{0,127}$/;

function operations(value: unknown): value is Operation[] {
  return Array.isArray(value) && value.every((op) =>
    op && typeof op.interface === 'string' && name.test(op.interface) &&
    typeof op.operation === 'string' && name.test(op.operation) &&
    Number.isInteger(op.major) && op.major > 0 && op.major <= 65535);
}

export function has(list: Operation[], op: Operation) {
  return list.some((entry) => entry.interface === op.interface && entry.major === op.major && entry.operation === op.operation);
}

// A malformed rule blocks approval for this review only. Keep deny and revoke available.
// Show only the operations the worker would hold at the same time.
export function matchingCombinations(review: Review, granted: Operation[]): Combination[] | undefined {
  const { combinations = [], confirmed_combinations = [] } = review;
  if (!Array.isArray(combinations) || !Array.isArray(confirmed_combinations)) return;
  const matching: Combination[] = [];
  const ids = new Set<string>();
  for (const rule of combinations) {
    if (!rule || typeof rule.id !== 'string' || !name.test(rule.id) || ids.has(rule.id) ||
        (rule.action !== 'confirm' && rule.action !== 'deny' && rule.action !== 'warn') ||
        !operations(rule.left) || !operations(rule.right) || !rule.left.length || !rule.right.length) return;
    const members = [...rule.left, ...rule.right];
    if (!members.every((op) => has(review.available, op)) ||
        new Set(members.map((op) => JSON.stringify([op.interface, op.major, op.operation]))).size !== members.length) return;
    ids.add(rule.id);
    const left = rule.left.filter((op) => has(granted, op));
    const right = rule.right.filter((op) => has(granted, op));
    if (left.length && right.length) matching.push({ ...rule, left, right });
  }
  const expected = review.status === 'approved' ? combinations.filter((rule) =>
    rule.left.some((op) => has(review.approved, op)) && rule.right.some((op) => has(review.approved, op))) : [];
  if (!permitsCombinations(expected, confirmed_combinations)) return;
  return matching;
}

export function permitsCombinations(rules: Combination[] | undefined, confirmed: string[]): boolean {
  const required = rules?.filter((rule) => rule.action !== 'warn');
  return required !== undefined && required.length === confirmed.length &&
    required.every((rule) => rule.action === 'confirm' && confirmed.includes(rule.id));
}

function validReview(r: Review): boolean {
  return r && typeof r.owner === 'string' && /^publisher:[a-f0-9]{64}:[a-z][a-z0-9._-]{0,127}$/.test(r.owner) &&
    typeof r.artifact === 'string' && /^[a-f0-9]{64}$/.test(r.artifact) &&
    typeof r.scope === 'string' && typeof r.platform === 'string' &&
    Number.isSafeInteger(r.revision) && r.revision > 0 &&
    ['pending', 'approved', 'denied', 'revoked', 'unsupported'].includes(r.status) &&
    ['user', 'admin', 'root'].includes(r.request?.level) &&
    operations(r.request.required) && operations(r.request.optional) &&
    operations(r.approved) && operations(r.available) &&
    (r.automatic === undefined || typeof r.automatic === 'boolean') &&
    (r.private_defaults === undefined || typeof r.private_defaults === 'boolean') &&
    (r.files === undefined || (!!r.files && typeof r.files === 'object' && !Array.isArray(r.files) &&
      Object.entries(r.files).every(([key, path]) => name.test(key) && typeof path === 'string'))) &&
    (r.previous_grants === undefined || operations(r.previous_grants));
}

export function reviewKey({ owner, artifact, scope, platform }: Review) {
  return JSON.stringify([owner, artifact, scope, platform]);
}

export async function loadReviews(signal: AbortSignal): Promise<Review[]> {
  const { reviews } = await apiGet<{ reviews: Review[] }>(path, { signal });
  if (!Array.isArray(reviews) || !reviews.every(validReview)) throw new Error('invalid-permission-list');
  // The process snapshot is optional and independent of the durable decision.
  // An older or unrecognized launcher must not prevent an operator revoking access.
  for (const review of reviews) {
    const isolation = review.isolation;
    if (!isolation) continue;
    const compatible = review.request.level === 'root'
      ? isolation.backend === 'native' && review.status !== 'unsupported'
      : isolation.backend === 'bubblewrap' || isolation.backend === 'appcontainer';
    if (!compatible || !Number.isSafeInteger(isolation.active) || isolation.active < 0) {
      delete review.isolation;
    }
  }
  return reviews;
}

export async function decide(review: Review, action: Action, optional: Operation[], confirmed: string[], signal: AbortSignal) {
  // Elevated approval belongs to the host's local operator interface.
  const grant = action === 'approve' || action === 'extend';
  if (grant && review.request.level !== 'user') throw new Error('local-approval-required');
  const base = action === 'extend' ? review.approved : review.request.required;
  if (grant && !permitsCombinations(matchingCombinations(review, [...base, ...optional]), confirmed)) {
    throw new Error('invalid-permission-combinations');
  }
  // Bind the decision to exactly the artifact, scope and revision that were displayed.
  const { owner, artifact, scope, revision } = review;
  const saved = await apiRequest<Review>(path, {
    method: 'PUT', signal, json: {
      owner, artifact, scope, revision, action, optional,
      ...(grant && confirmed.length ? { confirm_combinations: confirmed } : {}),
    },
  });
  if (!validReview(saved) || reviewKey(saved) !== reviewKey(review) || saved.revision <= revision) {
    throw new Error('unconfirmed-permission-change');
  }
  // The PUT confirms the decision. Only the following list refresh can
  // confirm the execution backend and active workers in this host process.
  delete saved.isolation;
  return saved;
}
