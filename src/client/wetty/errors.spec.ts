import { expect } from 'chai';
import 'mocha';

import { responseError } from './errors';

const fallback = 'Refresh the workspace and retry.';

function problem(detail: unknown, type = 'application/json', status = 409): Response {
  return new Response(JSON.stringify({ status, code: 'workspace-conflict', detail }), {
    status,
    headers: { 'Content-Type': type },
  });
}

describe('server error messages', () => {
  it('preserves actionable details from WeTTY JSON and standard problem responses', async () => {
    const detail = 'A native client controls the pane. Release it and refresh.';
    expect((await responseError(problem(detail), fallback)).message).to.equal(detail);
    expect((await responseError(problem(detail, 'application/problem+json'), fallback)).message).to.equal(detail);
  });

  it('does not expose proxy HTML or unrelated JSON as a server problem', async () => {
    const html = new Response('<html>Proxy diagnostics</html>', { status: 502 });
    const unrelated = new Response(JSON.stringify({ detail: 'not a problem response' }), {
      status: 503,
      headers: { 'Content-Type': 'application/json' },
    });
    expect((await responseError(html, fallback)).message).to.equal(fallback);
    expect((await responseError(unrelated, fallback)).message).to.equal(fallback);
  });

  it('uses the fallback for malformed, absent, or overlong details', async () => {
    const malformed = new Response('{', { status: 503, headers: { 'Content-Type': 'application/json' } });
    expect((await responseError(malformed, fallback)).message).to.equal(fallback);
    expect((await responseError(problem(null), fallback)).message).to.equal(fallback);
    expect((await responseError(problem(' '), fallback)).message).to.equal(fallback);
    expect((await responseError(problem('x'.repeat(513)), fallback)).message).to.equal(fallback);
  });

  it('rejects a response claiming a different HTTP status', async () => {
    const mismatch = new Response(JSON.stringify({ status: 200, code: 'ok', detail: 'ignore' }), {
      status: 503,
      headers: { 'Content-Type': 'application/json' },
    });
    expect((await responseError(mismatch, fallback)).message).to.equal(fallback);
  });
});
