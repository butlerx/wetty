import { disconnected } from '../state/page';
import { verifyPrompt } from './disconnect/verify';
import { resetTitle } from './title';

export function disconnect(reason?: string): void {
  window.removeEventListener('beforeunload', verifyPrompt, false);
  resetTitle();
  disconnected.value = reason ?? 'Session ended';
}
