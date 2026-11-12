// Only read the current account's quota through the normal website session.
// No authentication material is inspected, exported or supplied by native code.
(action, input) => {
  'use strict';
  if (location.protocol !== 'https:' || location.hostname !== 'claude.ai' || location.port || window.top !== window) throw Error('Claude Web usage requires its top-level https://claude.ai page.');
  if (/^\/(login|signup|verify)(\/|$)/.test(location.pathname)) throw Error('Sign in to Claude Web before refreshing usage.');
  input = input ?? {};
  const key = '__monocodeClaudeReportedUsageV1';
  if (action === 'start') {
    const nonce = input.nonce;
    if (typeof nonce !== 'string' || !/^[a-zA-Z0-9-]{1,100}$/.test(nonce)) throw Error('Invalid usage request identity.');
    if (window[key]?.nonce === nonce) return { pending: !window[key].done };
    const state = { nonce, done: false, result: null, error: null };
    window[key] = state;
    const abort = new AbortController();
    const timer = setTimeout(() => abort.abort(), 10000);
    const read = async path => {
      const response = await fetch(path, { method: 'GET', credentials: 'same-origin', cache: 'no-store', redirect: 'error', signal: abort.signal });
      if (!response.ok) throw Error(response.status === 401 || response.status === 403 ? 'Claude Web could not read usage for this signed-in account. Open the website to check sign-in or plan access.' : 'Claude Web usage request failed; try refreshing later.');
      if (!/application\/json/i.test(response.headers.get('content-type') || '')) throw Error('Claude Web returned a sign-in or browser-check page instead of usage data.');
      const declared = Number(response.headers.get('content-length'));
      if (Number.isFinite(declared) && declared > 1024 * 1024) throw Error('Claude Web usage response exceeded the size limit.');
      let body = '';
      if (response.body?.getReader) {
        const reader = response.body.getReader();
        const decoder = new TextDecoder();
        let total = 0;
        while (true) {
          const {value, done} = await reader.read();
          if (done) break;
          total += value.byteLength;
          if (total > 1024 * 1024) { await reader.cancel(); throw Error('Claude Web usage response exceeded the size limit.'); }
          body += decoder.decode(value, {stream:true});
        }
        body += decoder.decode();
      } else {
        body = await response.text();
        if (new TextEncoder().encode(body).length > 1024 * 1024) throw Error('Claude Web usage response exceeded the size limit.');
      }
      try { return JSON.parse(body); }
      catch (_) { throw Error('Claude Web usage response was not valid JSON.'); }
    };
    (async () => {
      try {
        const organizations = await read('/api/organizations');
        if (!Array.isArray(organizations)) throw Error('Claude Web did not report account organizations.');
        const ids = organizations.map(o => o?.uuid).filter(id => typeof id === 'string' && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(id));
        // Match the website's explicit organization preference, as the usage
        // extension does. Read only this non-authentication preference; never
        // export cookies or choose an arbitrary organization from the list.
        const preference = document.cookie.split(';').map(part => part.trim()).find(part => part.startsWith('lastActiveOrg='));
        let selected = null;
        if (preference) {
          try { selected = decodeURIComponent(preference.slice('lastActiveOrg='.length)); } catch (_) {}
        }
        const organization = ids.includes(selected) ? selected : ids.length === 1 ? ids[0] : null;
        if (!organization) throw Error(ids.length ? 'This Claude Web login has multiple organizations. Usage is unavailable until an exact organization can be identified.' : 'Claude Web did not report an available usage organization.');
        const usage = await read('/api/organizations/' + organization + '/usage');
        if (!usage || typeof usage !== 'object' || Array.isArray(usage)) throw Error('Claude Web usage response was unexpected.');
        // Transfer quota fields only, never bootstrap identity or billing data.
        const result = {};
        for (const name of ['five_hour','seven_day','seven_day_sonnet','seven_day_opus']) {
          const row = usage[name];
          if (row && typeof row === 'object') result[name] = { utilization: row.utilization, resets_at: row.resets_at };
        }
        if (Array.isArray(usage.limits)) result.limits = usage.limits.slice(0,30).map(row => ({ kind: row.kind, percent: row.percent, resets_at: row.resets_at, scope: { model: { display_name: typeof row.scope?.model?.display_name === 'string' ? row.scope.model.display_name.slice(0,80) : null } } }));
        state.result = result;
      } catch (_) {
        state.error = _.name === 'AbortError' ? 'Claude Web usage refresh timed out.' : String(_.message || 'Claude Web usage could not be read.').slice(0,400);
      } finally {
        clearTimeout(timer); state.done = true;
      }
    })();
    return { pending: true };
  }
  if (action === 'status') {
    const state = window[key];
    if (!state || state.nonce !== input.nonce) throw Error('Claude Web usage refresh was interrupted; retry from this account window.');
    if (!state.done) return { pending: true };
    if (state.error) throw Error(state.error);
    return { pending: false, reported: state.result };
  }
  throw Error('Unsupported Claude Web usage action.');
}
