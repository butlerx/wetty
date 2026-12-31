import { editor } from '../../disconnect/elements';
import { setOptions } from './settings';
import type { Term } from '../index';
import type { Options } from '../options';

export const onInput = (term: Term, updated: Options) => {
  try {
    const updatedConf = JSON.stringify(updated, null, 2);
    if (localStorage.options === updatedConf) return;
    setOptions(term, updated);
    term.resizeTerm();
    editor?.classList.remove('error');
    localStorage.options = updatedConf;
    window.dispatchEvent(new window.Event('wetty:options'));
  } catch (e) {
    console.error('Configuration Error', e); // eslint-disable-line no-console
    editor?.classList.add('error');
  }
};
