import { useCallback, useEffect, useState } from 'react';
import keycloak from './keycloak.js';
import { api } from './api.js';

const emptyForm = { name: '', description: '', quantity: 1 };

export default function App() {
  const [items, setItems] = useState([]);
  const [me, setMe] = useState(null);
  const [form, setForm] = useState(emptyForm);
  const [editingId, setEditingId] = useState(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [downstream, setDownstream] = useState({ jwt: null, mtls: null });

  const roles = me?.roles ?? [];
  const isAdmin = roles.includes('acme-admin');

  const load = useCallback(async () => {
    setError('');
    try {
      const [itemsResponse, meResponse] = await Promise.all([api.listItems(), api.me()]);
      setItems(itemsResponse);
      setMe(meResponse);
    } catch (err) {
      setError(err.message);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const submit = async (event) => {
    event.preventDefault();
    setBusy(true);
    setError('');
    try {
      if (editingId) {
        await api.updateItem(editingId, form);
      } else {
        await api.createItem(form);
      }
      setForm(emptyForm);
      setEditingId(null);
      await load();
    } catch (err) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };

  const edit = (item) => {
    setEditingId(item.id);
    setForm({ name: item.name, description: item.description ?? '', quantity: item.quantity });
  };

  const remove = async (id) => {
    setBusy(true);
    setError('');
    try {
      await api.deleteItem(id);
      await load();
    } catch (err) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };

  const call = async (kind) => {
    setError('');
    setDownstream((current) => ({ ...current, [kind]: { pending: true } }));
    try {
      const result = kind === 'jwt' ? await api.jwtDownstream() : await api.mtlsDownstream();
      setDownstream((current) => ({ ...current, [kind]: result }));
    } catch (err) {
      setDownstream((current) => ({ ...current, [kind]: { error: err.message } }));
    }
  };

  const logout = () => keycloak.logout({ redirectUri: window.location.origin });

  return (
    <div className="app">
      <header className="topbar">
        <div className="brand">
          <span className="logo">ACME</span>
          <div>
            <h1>Sample Application</h1>
            <p>Rust Boot · React · Keycloak OIDC · SQLite · JWT relay · mTLS downstream</p>
          </div>
        </div>

        <div className="identity">
          {me ? (
            <>
              <div className="avatar">{(me.username || '?').slice(0, 1).toUpperCase()}</div>
              <div>
                <strong>{me.username}</strong>
                <div className="roles">
                  {roles.map((role) => (
                    <span key={role} className={`badge ${role === 'acme-admin' ? 'badge-admin' : ''}`}>
                      {role}
                    </span>
                  ))}
                </div>
              </div>
            </>
          ) : (
            <span className="muted">Loading identity…</span>
          )}
          <button type="button" className="ghost" onClick={logout}>
            Sign out
          </button>
        </div>
      </header>

      {error && <div className="alert">{error}</div>}

      <main className="grid">
        <section className="card">
          <div className="card-header">
            <h2>Items — SQLite CRUD</h2>
            <span className="muted">SeaORM · SQLite · #[pre_authorize]</span>
          </div>

          <form className="form" onSubmit={submit}>
            <input
              placeholder="Name"
              value={form.name}
              maxLength={120}
              required
              onChange={(event) => setForm({ ...form, name: event.target.value })}
            />
            <input
              placeholder="Description"
              value={form.description}
              maxLength={512}
              onChange={(event) => setForm({ ...form, description: event.target.value })}
            />
            <input
              type="number"
              min="0"
              value={form.quantity}
              onChange={(event) => setForm({ ...form, quantity: Number(event.target.value) })}
            />
            <button type="submit" disabled={busy}>
              {editingId ? 'Save' : 'Add item'}
            </button>
            {editingId && (
              <button
                type="button"
                className="ghost"
                onClick={() => {
                  setEditingId(null);
                  setForm(emptyForm);
                }}
              >
                Cancel
              </button>
            )}
          </form>

          <table>
            <thead>
              <tr>
                <th>Name</th>
                <th>Description</th>
                <th>Qty</th>
                <th>Created</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {items.map((item) => (
                <tr key={item.id}>
                  <td>{item.name}</td>
                  <td className="muted">{item.description}</td>
                  <td>{item.quantity}</td>
                  <td className="muted">{new Date(item.createdAt).toLocaleString()}</td>
                  <td className="actions">
                    <button type="button" className="ghost" onClick={() => edit(item)}>
                      Edit
                    </button>
                    <button
                      type="button"
                      className="danger"
                      disabled={busy || !isAdmin}
                      title={isAdmin ? 'Delete item' : 'Requires the acme-admin realm role'}
                      onClick={() => remove(item.id)}
                    >
                      Delete
                    </button>
                  </td>
                </tr>
              ))}
              {items.length === 0 && (
                <tr>
                  <td colSpan={5} className="muted">
                    No items yet — add one above.
                  </td>
                </tr>
              )}
            </tbody>
          </table>

          <p className="hint">
            The <code>demo</code> user only has <code>acme-user</code>, so delete returns a JSON 403.
            Sign in as <code>admin</code> to exercise the <code>hasRole('acme-admin')</code> checks.
          </p>
        </section>

        <div className="stack">
          <section className="card">
            <div className="card-header">
              <h2>Downstream A — JWT header</h2>
              <span className="muted">plain HTTP · Bearer relay</span>
            </div>
            <p className="muted">
              The backend forwards your access token; the mock re-validates its signature against the
              Keycloak JWKS endpoint.
            </p>
            <button type="button" onClick={() => call('jwt')}>
              Call downstream-jwt
            </button>
            <pre>{JSON.stringify(downstream.jwt ?? 'No response yet.', null, 2)}</pre>
          </section>

          <section className="card">
            <div className="card-header">
              <h2>Downstream B — mTLS</h2>
              <span className="muted">client certificate required</span>
            </div>
            <p className="muted">
              The backend authenticates with the client certificate issued by the demo CA, and relays
              your JWT as well.
            </p>
            <button type="button" onClick={() => call('mtls')}>
              Call downstream-mtls
            </button>
            <pre>{JSON.stringify(downstream.mtls ?? 'No response yet.', null, 2)}</pre>
          </section>

          <section className="card">
            <div className="card-header">
              <h2>Identity from JWT</h2>
              <span className="muted">validated via JWKS</span>
            </div>
            <pre>{me ? JSON.stringify(me, null, 2) : 'Loading…'}</pre>
          </section>
        </div>
      </main>
    </div>
  );
}
