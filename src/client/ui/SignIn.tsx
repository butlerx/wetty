import { render, type JSX } from 'preact';
import { useLayoutEffect, useRef } from 'preact/hooks';

import { signInCard } from '../state/page';
import { AuthenticationRequired, type LoginResult, type VisitAuth } from '../wetty/auth';
import { Notice } from './Notice';

export interface SignInProps {
  auth: VisitAuth;
  onAuthenticated: (login: LoginResult) => Promise<void>;
  /** Whether to sign in at once, without waiting for the button. */
  autoConnect: boolean;
}

function reasonFor(error: unknown): string {
  if (error instanceof AuthenticationRequired) {
    return 'No trusted identity was provided. Sign in through the configured authentication gateway.';
  }
  return error instanceof Error ? error.message : 'Cannot connect. Check your network connection and retry.';
}

/** Signs in through the authenticating proxy, which already knows who the visitor is. */
function SignIn({ auth, onAuthenticated, autoConnect }: SignInProps): JSX.Element {
  const mounted = useRef(true);
  const isMounted = (): boolean => mounted.current;

  const login = async (): Promise<void> => {
    if (signInCard.value.busy) return;
    signInCard.value = { title: 'Signing in', message: 'Connecting…', busy: true };
    try {
      const result = await auth.login();
      if (!isMounted()) return;
      signInCard.value = { title: 'Signing in', message: 'Opening terminal…', busy: true };
      await onAuthenticated(result);
      if (isMounted()) signInCard.value = { ...signInCard.value, busy: false };
    } catch (error) {
      if (isMounted()) signInCard.value = { title: "Can't sign in", message: reasonFor(error), busy: false };
    }
  };

  useLayoutEffect(() => {
    mounted.current = true;
    if (autoConnect) void login();
    return () => {
      mounted.current = false;
    };
  }, []);

  const { title, message, busy } = signInCard.value;
  return (
    <Notice
      title={title}
      message={message}
      action="Sign in"
      disabled={busy}
      onAction={() => {
        void login();
      }}
    />
  );
}

export function mountSignIn(
  root: HTMLElement,
  auth: VisitAuth,
  onAuthenticated: SignInProps['onAuthenticated'],
  autoConnect = true,
): () => void {
  signInCard.value = { title: 'Signed out', message: 'Sign in to open your terminal again.', busy: false };
  render(<SignIn auth={auth} onAuthenticated={onAuthenticated} autoConnect={autoConnect} />, root);
  return () => {
    render(null, root);
  };
}
