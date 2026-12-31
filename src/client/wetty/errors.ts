/** Displays only bounded, plain-text details from the server's problem responses. */
export async function responseError(response: Response, fallback: string): Promise<Error> {
  const type = response.headers.get('content-type')?.split(';')[0].trim();
  if (type !== 'application/problem+json' && type !== 'application/json') return new Error(fallback);
  try {
    const problem: unknown = await response.json();
    if (
      typeof problem === 'object' &&
      problem !== null &&
      'detail' in problem &&
      'status' in problem &&
      'code' in problem &&
      problem.status === response.status &&
      typeof problem.code === 'string'
    ) {
      const { detail } = problem;
      if (typeof detail === 'string' && detail.trim() !== '' && detail.length <= 512) {
        return new Error(detail.trim());
      }
    }
  } catch {
    // Proxy HTML, malformed JSON, and absent details must not obscure the fallback.
  }
  return new Error(fallback);
}
