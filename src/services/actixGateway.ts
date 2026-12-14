export type ActixGatewaySubsystem =
  | 'UFW'
  | 'NGINX'
  | 'SYSTEMD'
  | 'SYSCTL'
  | 'SYSCALL';

let inMemoryCsrfToken: string | null = null;

export function setCsrfToken(token: string | null): void {
  inMemoryCsrfToken = token && token.trim() ? token.trim() : null;
}

export function getCsrfToken(): string | null {
  return inMemoryCsrfToken;
}

/**
 * Shared authenticated API fetch helper using HttpOnly SameSite=Strict session
 * cookies plus an in-memory per-session X-CSRF-Token header on state mutations.
 */
export async function authenticatedFetch(
  input: RequestInfo | URL,
  init?: RequestInit
): Promise<Response> {
  const method = (init?.method || 'GET').toUpperCase();
  const isStateChanging =
    method === 'POST' ||
    method === 'PUT' ||
    method === 'PATCH' ||
    method === 'DELETE';

  const csrfHeaders: Record<string, string> =
    isStateChanging && inMemoryCsrfToken
      ? { 'X-CSRF-Token': inMemoryCsrfToken }
      : {};

  const mergedHeaders: Record<string, string> = {
    'X-Requested-With': 'FerrousPanel-UI',
    ...csrfHeaders,
    ...(init?.headers ? (init.headers as Record<string, string>) : {})
  };

  return fetch(input, {
    credentials: 'same-origin',
    ...init,
    headers: mergedHeaders
  });
}

/**
 * Gateway API client forwarding system subsystem requests with the active
 * administrator Bearer session token stored on the client.
 */
export async function actixGatewayFetch(
  subsystem: ActixGatewaySubsystem,
  endpointPath: string,
  init?: RequestInit
): Promise<Response> {
  const cleanSubPath = endpointPath.startsWith('/api/')
    ? endpointPath.slice(4)
    : endpointPath.startsWith('/')
      ? endpointPath
      : `/${endpointPath}`;
  const gatewayUrl = `/api/actix-gateway/${subsystem.toLowerCase()}${cleanSubPath}`;

  const mergedHeaders: Record<string, string> = {
    'X-Ferrous-Subsystem': subsystem,
    ...(init?.headers ? (init.headers as Record<string, string>) : {})
  };
  return authenticatedFetch(gatewayUrl, {
    ...init,
    headers: mergedHeaders
  });
}
