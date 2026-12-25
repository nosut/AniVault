<script lang="ts">
  import { singleClick } from './a11y';
  import ErrorNotice from './ErrorNotice.svelte';
  import { explainError, errorCause, errorDetail, type ExplainedError } from './errors';
  import { onMount, onDestroy } from 'svelte';
  import { storeAniListToken, disconnectAniList, importAniListLibrary, connectAniListOauth, getAniListConnectionStatus, getAniListTokenInvalid } from './api';

  // OAuth state
  let clientId = '';
  let clientSecret = '';
  let oauthConnecting = false;
  let oauthError: ActionError | null = null;

  // Manual token state
  let manualToken = '';
  let connected = false;
  // AniList rejected the saved token (it expires after a year): show a reconnect prompt.
  let tokenExpired = false;
  let statusLoading = true;
  let loading = false;
  type ActionError = ExplainedError & { retry: () => void };
  let error: ActionError | null = null;

  // A login AniList turns down while connecting means the values typed in
  // were wrong, not that a saved login expired.
  function rejectedCredentials(e: unknown, message: string, retry: () => void): ActionError {
    const raw = errorDetail(e);
    if (errorCause(raw) === 'anilist-login' || /invalid_client|invalid_grant|invalid_request|didn't accept the sign-in/i.test(raw)) {
      return { message, details: raw, retry };
    }
    return { ...explainError("AniVault couldn't connect to AniList.", e), retry };
  }
  let importReport: { imported: number; merged: number; skipped: number } | null = null;

  async function loadStatus() {
    statusLoading = true;
    error = null;
    try {
      connected = await getAniListConnectionStatus();
      tokenExpired = !connected && (await getAniListTokenInvalid());
    } catch (e) {
      connected = false;
      tokenExpired = false;
      error = { ...explainError("AniVault couldn't check your AniList connection.", e), retry: loadStatus };
    } finally {
      statusLoading = false;
    }
  }

  onMount(loadStatus);
  onDestroy(() => {
    if (confirmDisconnectTimer) clearTimeout(confirmDisconnectTimer);
  });

  async function handleOAuthConnect() {
    if (!clientId.trim() || !clientSecret.trim()) return;
    oauthConnecting = true;
    oauthError = null;
    try {
      await connectAniListOauth(clientId.trim(), clientSecret.trim());
      // Clear fields on success
      clientId = '';
      clientSecret = '';
      connected = true;
      tokenExpired = false;
    } catch (e) {
      oauthError = rejectedCredentials(e,
        "AniList didn't accept that client ID and secret. Check both values against your AniList developer settings, then try again.",
        handleOAuthConnect);
    } finally {
      oauthConnecting = false;
    }
  }

  async function handleConnect() {
    if (!manualToken.trim()) return;
    loading = true;
    error = null;
    try {
      await storeAniListToken(manualToken.trim());
      connected = true;
      tokenExpired = false;
    } catch (e) {
      error = rejectedCredentials(e,
        "AniList didn't accept that token. Check that you copied all of it, then try again.",
        handleConnect);
      connected = false;
    } finally {
      loading = false;
    }
  }

  let confirmingDisconnect = false;
  let confirmDisconnectTimer: ReturnType<typeof setTimeout> | null = null;

  // Armed state auto-expires so a stray click minutes later can't land on a
  // still-armed disconnect button.
  function armDisconnect() {
    confirmingDisconnect = true;
    if (confirmDisconnectTimer) clearTimeout(confirmDisconnectTimer);
    confirmDisconnectTimer = setTimeout(() => { confirmingDisconnect = false; }, 4000);
  }

  function cancelDisconnect() {
    confirmingDisconnect = false;
    if (confirmDisconnectTimer) clearTimeout(confirmDisconnectTimer);
  }

  async function handleDisconnect() {
    confirmingDisconnect = false;
    if (confirmDisconnectTimer) clearTimeout(confirmDisconnectTimer);
    error = null;
    try {
      await disconnectAniList();
      connected = false;
      tokenExpired = false;
      manualToken = '';
      importReport = null;
    } catch (e) {
      error = { ...explainError("AniList couldn't be disconnected.", e), retry: handleDisconnect };
    }
  }

  async function handleImport() {
    loading = true;
    error = null;
    importReport = null;
    try {
      importReport = await importAniListLibrary();
    } catch (e) {
      error = { ...explainError("Your AniList library couldn't be imported.", e), retry: handleImport };
      // The import may have just found the token expired.
      await loadStatus();
    } finally {
      loading = false;
    }
  }
</script>

<section class="anilist-card" aria-label="AniList connection">
  <p class="eyebrow">AniList</p>

  {#if error}
    <ErrorNotice compact message={error.message} details={error.details} actionLabel="Try again" on:action={error.retry} on:dismiss={() => (error = null)} />
  {/if}

  {#if statusLoading}
    <p class="checking">Checking connection…</p>
  {:else if !connected}
    {#if tokenExpired}
      <p class="error" role="alert">AniList rejected the saved login (tokens expire after a year). Reconnect below; queued updates will sync afterwards.</p>
    {/if}
    {#if oauthError}
      <ErrorNotice compact message={oauthError.message} details={oauthError.details} actionLabel="Try again" on:action={oauthError.retry} on:dismiss={() => (oauthError = null)} />
    {/if}

    <div class="oauth-section">
      <h4 class="oauth-heading">Connect with AniList</h4>
      <p class="help-text">
        Enter your app's Client ID and Client Secret from <a href="https://anilist.co/settings/developer" target="_blank" rel="noopener">AniList Developer Settings</a>.
      </p>
      <p class="help-text redirect-note">
        <strong>Required:</strong> In your AniList app settings, set <strong>Redirect URI</strong> to exactly: <code>http://127.0.0.1:35789</code>
      </p>

      <div class="form-group">
        <label class="input-label" for="client-id">Client ID</label>
        <input id="client-id" class="form-input" type="text" bind:value={clientId} placeholder="e.g. 12345" />
      </div>
      <div class="form-group">
        <label class="input-label" for="client-secret">Client Secret</label>
        <input id="client-secret" class="form-input" type="password" bind:value={clientSecret} placeholder="Secret from AniList" />
      </div>

      <button class="action-btn" on:click={handleOAuthConnect} disabled={oauthConnecting || !clientId.trim() || !clientSecret.trim()}>
        {oauthConnecting ? 'Opening browser…' : 'Connect with AniList'}
      </button>
    </div>

    <details class="manual-section">
      <summary><span class="manual-summary">Manual token (alternative)</span></summary>
      <div class="connect-row">
        <label for="anilist-token" class="input-label">AniList Access Token</label>
        <input
          id="anilist-token"
          type="password"
          autocomplete="off"
          placeholder="Access Token"
          bind:value={manualToken}
          disabled={loading}
        />
        <button type="button" class="btn-primary" on:click={handleConnect} disabled={!manualToken.trim() || loading}>
          Connect
        </button>
      </div>
      <p class="help-text">
        Get your token at <a href="https://anilist.co/settings/developer" target="_blank" rel="noopener noreferrer">https://anilist.co/settings/developer</a> → create a client → copy the token.
        The token is NOT your Client ID. It's a long alphanumeric string generated when you create an application.
      </p>
    </details>
  {:else}
    <div class="connected-row">
      <span class="status">Connected</span>
      <button type="button" class="btn-import" on:click={handleImport} disabled={loading}>
        {loading ? 'Importing…' : 'Import Library'}
      </button>
      {#if confirmingDisconnect}
        <button type="button" class="btn-disconnect" on:click={singleClick(handleDisconnect)}>Confirm disconnect?</button>
        <button type="button" class="btn-cancel" on:click={cancelDisconnect}>Cancel</button>
      {:else}
        <button type="button" class="btn-disconnect" on:click={armDisconnect} disabled={loading}>
          Disconnect
        </button>
      {/if}
    </div>

    {#if importReport}
      <dl class="report">
        <div><dt>Imported</dt><dd>{importReport.imported}</dd></div>
        <div><dt>Merged</dt><dd>{importReport.merged}</dd></div>
        <div><dt>Skipped</dt><dd>{importReport.skipped}</dd></div>
      </dl>
    {/if}
  {/if}
</section>

<style>
  .anilist-card {
    border: 1px solid rgba(var(--color-accent-rgb), 0.18);
    border-radius: var(--radius-card);
    padding: 1.25rem;
    background: rgba(255, 255, 255, 0.04);
    display: grid;
    gap: 0.75rem;
  }

  .eyebrow {
    color: var(--color-accent);
    text-transform: uppercase;
    letter-spacing: 0.16em;
    font-size: 0.78rem;
    font-weight: 800;
  }

  .error {
    color: var(--color-error);
    font-size: 0.82rem;
  }

  .oauth-section {
    display: grid;
    gap: 0.6rem;
  }

  .oauth-heading {
    margin: 0;
    font-size: 0.85rem;
    font-weight: 700;
  }

  .form-group {
    display: grid;
    gap: 0.25rem;
  }

  .input-label {
    display: block;
    font-size: 0.82rem;
    font-weight: 600;
    color: var(--color-text);
    margin-bottom: 0.25rem;
  }

  .form-input {
    width: 100%;
    background: rgba(255, 255, 255, 0.06);
    border: 1px solid rgba(255, 255, 255, 0.12);
    border-radius: 999px;
    padding: 0.55rem 1rem;
    color: var(--color-text);
    font-size: 0.85rem;
    box-sizing: border-box;
  }

  .form-input::placeholder {
    color: var(--color-muted);
  }

  .form-input:focus {
    outline: 2px solid rgba(var(--color-accent-rgb), 0.5);
    outline-offset: 2px;
  }

  .action-btn {
    border-radius: 999px;
    padding: 0.55rem 1rem;
    font-size: 0.78rem;
    cursor: pointer;
    border: 1px solid rgba(var(--color-accent-rgb), 0.35);
    background: rgba(var(--color-accent-rgb), 0.18);
    color: #e9eefc;
    white-space: nowrap;
  }

  .action-btn:hover:not(:disabled) {
    background: rgba(var(--color-accent-rgb), 0.28);
  }

  .action-btn:disabled {
    opacity: 0.4;
    cursor: default;
  }

  .manual-section {
    border-top: 1px solid rgba(255, 255, 255, 0.08);
    padding-top: 0.75rem;
  }

  .manual-summary {
    font-size: 0.82rem;
    font-weight: 600;
    color: var(--color-muted);
    cursor: pointer;
  }

  .manual-section[open] .manual-summary {
    margin-bottom: 0.5rem;
    display: inline-block;
  }

  .connect-row {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    flex-wrap: wrap;
    margin-top: 0.5rem;
  }

  .help-text {
    font-size: 0.78rem;
    color: var(--color-muted);
    margin: 0;
    line-height: 1.5;
  }

  .help-text a {
    color: var(--color-accent);
  }

  input {
    flex: 1;
    background: rgba(255, 255, 255, 0.06);
    border: 1px solid rgba(255, 255, 255, 0.12);
    border-radius: 999px;
    padding: 0.55rem 1rem;
    color: var(--color-text);
    font-size: 0.85rem;
  }

  input::placeholder {
    color: var(--color-muted);
  }

  input:focus {
    outline: 2px solid rgba(var(--color-accent-rgb), 0.5);
    outline-offset: 2px;
  }

  button {
    border-radius: 999px;
    padding: 0.55rem 1rem;
    font-size: 0.78rem;
    cursor: pointer;
    border: 1px solid rgba(var(--color-accent-rgb), 0.35);
    white-space: nowrap;
  }

  button:disabled {
    opacity: 0.4;
    cursor: default;
  }

  .btn-primary {
    background: rgba(var(--color-accent-rgb), 0.18);
    color: #e9eefc;
  }

  .btn-primary:hover:not(:disabled) {
    background: rgba(var(--color-accent-rgb), 0.28);
  }

  .connected-row {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    flex-wrap: wrap;
  }

  .status {
    color: var(--color-accent);
    font-size: 0.85rem;
    font-weight: 700;
    margin-right: 0.5rem;
  }

  .btn-import {
    background: rgba(var(--color-accent-rgb), 0.18);
    color: #e9eefc;
  }

  .btn-import:hover:not(:disabled) {
    background: rgba(var(--color-accent-rgb), 0.28);
  }

  .btn-disconnect {
    background: rgba(var(--color-error-rgb), 0.15);
    border-color: rgba(var(--color-error-rgb), 0.35);
    color: var(--color-error);
  }

  .btn-disconnect:hover:not(:disabled) {
    background: rgba(var(--color-error-rgb), 0.25);
  }

  .btn-cancel {
    background: transparent;
    border-color: rgba(var(--color-accent-rgb), 0.3);
    color: var(--color-muted);
  }

  .btn-cancel:hover:not(:disabled) {
    background: rgba(var(--color-accent-rgb), 0.1);
    color: var(--color-text);
  }

  .checking {
    color: var(--color-muted);
    font-size: 0.85rem;
    font-style: italic;
  }

  .report {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 1rem;
    margin: 0;
  }

  .report div {
    display: grid;
    gap: 0.25rem;
  }

  .report dt {
    color: var(--color-muted);
    font-size: 0.78rem;
  }

  .report dd {
    margin: 0;
    font-weight: 700;
  }
</style>
