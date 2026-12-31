/** Lets a touch keyboard type into the terminal inside `container`. */
export function mobileKeyboard(container: ParentNode = document): void {
  const screen = container.querySelector('.xterm-screen');
  if (screen == null) return;
  screen.setAttribute('contenteditable', 'true');
  screen.setAttribute('spellcheck', 'false');
  screen.setAttribute('autocorrect', 'false');
  screen.setAttribute('autocomplete', 'false');
  screen.setAttribute('autocapitalize', 'false');
  /*
    term.scrollPort_.screen_.setAttribute('contenteditable', 'false');
  */
}
