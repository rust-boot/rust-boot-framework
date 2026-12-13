import React from 'react';
import ReactDOM from 'react-dom/client';
import App from './App.jsx';
import keycloak from './keycloak.js';
import './styles.css';

keycloak
  .init({
    onLoad: 'login-required',
    checkLoginIframe: false,
    pkceMethod: 'S256',
  })
  .then((authenticated) => {
    if (!authenticated) {
      keycloak.login();
      return;
    }

    // Keep the access token fresh for long-running UI sessions.
    setInterval(() => {
      keycloak.updateToken(60).catch(() => keycloak.login());
    }, 30000);

    ReactDOM.createRoot(document.getElementById('root')).render(
      <React.StrictMode>
        <App />
      </React.StrictMode>,
    );
  })
  .catch((error) => {
    document.getElementById('root').innerHTML =
      `<pre style="padding:2rem;color:#b91c1c">Keycloak initialisation failed:\n${error}</pre>`;
  });
