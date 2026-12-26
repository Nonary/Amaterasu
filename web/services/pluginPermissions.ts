import { apiGet, apiRequest } from '@/api/client';

export type Action = 'approve' | 'deny' | 'revoke';
export interface Operation {
  interface: string;
  major: number;
  operation: string;
}

export interface Review {
  owner: string;
  artifact: string;
  scope: string;
  platform: string;
  revision: number;
  status: 'pending' | 'approved' | 'denied' | 'revoked' | 'unsupported';
  request: { level: 'user' | 'admin' | 'root'; required: Operation[]; optional: Operation[] };
  available: Operation[];
  approved: Operation[];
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

function validReview(r: Review): boolean {
  return r && typeof r.owner === 'string' && /^publisher:[a-f0-9]{64}:[a-z][a-z0-9._-]{0,127}$/.test(r.owner) &&
    typeof r.artifact === 'string' && /^[a-f0-9]{64}$/.test(r.artifact) &&
    typeof r.scope === 'string' && typeof r.platform === 'string' &&
    Number.isSafeInteger(r.revision) && r.revision > 0 &&
    ['pending', 'approved', 'denied', 'revoked', 'unsupported'].includes(r.status) &&
    ['user', 'admin', 'root'].includes(r.request?.level) &&
    operations(r.request.required) && operations(r.request.optional) &&
    operations(r.approved) && operations(r.available);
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

export async function decide(review: Review, action: Action, optional: Operation[], signal: AbortSignal) {
  // Elevated approval belongs to the host's local operator interface.
  if (action === 'approve' && review.request.level !== 'user') throw new Error('local-approval-required');
  // Bind the decision to exactly the artifact, scope and revision that were displayed.
  const { owner, artifact, scope, revision } = review;
  const saved = await apiRequest<Review>(path, {
    method: 'PUT', signal, json: { owner, artifact, scope, revision, action, optional },
  });
  if (!validReview(saved) || reviewKey(saved) !== reviewKey(review) || saved.revision <= revision) {
    throw new Error('unconfirmed-permission-change');
  }
  // The PUT confirms the decision. Only the following list refresh can
  // confirm the execution backend and active workers in this host process.
  delete saved.isolation;
  return saved;
}
