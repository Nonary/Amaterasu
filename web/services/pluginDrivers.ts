import { apiGet } from '@/api/client';

const states = ['ready', 'inactive', 'missing', 'unavailable', 'unsupported', 'unregistered'] as const;
type DriverState = (typeof states)[number];
type DriverRequirement = 'required' | 'optional';

interface DriverInstall {
  documentation?: string | null;
  instructions: string;
  command?: string;
}

interface DriverRequester {
  module: string;
  publisher: string;
  requirement: DriverRequirement;
}

export interface PluginDriver {
  id: string;
  name: string;
  requirement: DriverRequirement;
  state: DriverState;
  detail: string;
  version?: string;
  install?: DriverInstall;
  requestedBy?: DriverRequester[];
}

function isObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function isInstall(value: unknown): value is DriverInstall {
  return isObject(value) && (value.documentation == null || typeof value.documentation === 'string') &&
    typeof value.instructions === 'string' &&
    (value.command === undefined || typeof value.command === 'string');
}

function isRequirement(value: unknown): value is DriverRequirement {
  return value === 'required' || value === 'optional';
}

function isRequester(value: unknown): value is DriverRequester {
  return isObject(value) && typeof value.module === 'string' && typeof value.publisher === 'string' &&
    isRequirement(value.requirement);
}

function isDriver(value: unknown): value is PluginDriver {
  return isObject(value) && typeof value.id === 'string' && typeof value.name === 'string' &&
    isRequirement(value.requirement) &&
    states.some((state) => value.state === state) && typeof value.detail === 'string' &&
    (value.version === undefined || typeof value.version === 'string') &&
    (value.install === undefined || isInstall(value.install)) &&
    (value.requestedBy === undefined || (Array.isArray(value.requestedBy) && value.requestedBy.every(isRequester)));
}

export async function loadPluginDrivers(signal: AbortSignal): Promise<PluginDriver[]> {
  const response = await apiGet<unknown>('/api/drivers', { signal });
  if (!isObject(response) || !Array.isArray(response.drivers) || !response.drivers.every(isDriver)) {
    throw new Error('invalid-driver-status');
  }
  return response.drivers;
}
