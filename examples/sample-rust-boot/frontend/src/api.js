import keycloak from './keycloak.js';

async function request(path, options = {}, retry = true) {
  const response = await fetch(path, {
    ...options,
    headers: {
      ...(options.body ? { 'Content-Type': 'application/json' } : {}),
      Authorization: `Bearer ${keycloak.token}`,
      ...(options.headers ?? {}),
    },
  });

  // Access tokens are short-lived: refresh once and retry on 401.
  if (response.status === 401 && retry) {
    await keycloak.updateToken(30);
    return request(path, options, false);
  }

  if (response.status === 204) {
    return null;
  }

  const body = await response.json().catch(() => ({}));
  if (!response.ok) {
    // The backend answers with RFC 7807 problem documents (detail/title);
    // older message/error fields are kept as fallbacks.
    throw new Error(
      body.message || body.detail || body.title || body.error ||
        `${response.status} ${response.statusText}`,
    );
  }
  return body;
}

export const api = {
  me: () => request('/api/me'),
  listItems: () => request('/api/items'),
  createItem: (item) => request('/api/items', { method: 'POST', body: JSON.stringify(item) }),
  updateItem: (id, item) => request(`/api/items/${id}`, { method: 'PUT', body: JSON.stringify(item) }),
  deleteItem: (id) => request(`/api/items/${id}`, { method: 'DELETE' }),
  jwtDownstream: () => request('/api/downstream/jwt/messages'),
  mtlsDownstream: () => request('/api/downstream/mtls/messages'),
};
