import type { Options } from '../wetty/term/options';

export interface Field {
  type: 'boolean' | 'color' | 'enum' | 'number' | 'text';
  name: string;
  description: string;
  /** Where it goes in the options. */
  path: readonly string[];
  enum?: readonly string[];
  float?: boolean;
  /** Written in the form as JSON. */
  json?: boolean;
  max?: number;
  min?: number;
  /** Left out of the options when blank, or below zero. */
  nullable?: boolean;
}

/** The colour of a selection, and its opacity: one option, but two fields. */
export const SELECTION = 'xterm.theme.selection';
export const OPACITY = 'wettyVoid';

export const general: readonly Field[] = [
  {
    type: 'text',
    name: 'Font Family',
    description: 'The font family for terminal text.',
    path: ['xterm', 'fontFamily'],
  },
  {
    type: 'number',
    name: 'Font Size',
    description: 'The font size in CSS pixels for terminal text.',
    path: ['xterm', 'fontSize'],
    min: 4,
  },
  {
    type: 'enum',
    name: 'Regular Font Weight',
    description: 'The font weight for non-bold text.',
    path: ['xterm', 'fontWeight'],
    enum: ['normal', 'bold', '100', '200', '300', '400', '500', '600', '700', '800', '900'],
  },
  {
    type: 'enum',
    name: 'Bold Font Weight',
    description: 'The font weight for bold text.',
    path: ['xterm', 'fontWeightBold'],
    enum: ['normal', 'bold', '100', '200', '300', '400', '500', '600', '700', '800', '900'],
  },
  {
    type: 'boolean',
    name: 'Fit Terminal',
    description: 'Automatically fits the terminal to the page, overriding terminal columns and rows.',
    path: ['wettyFitTerminal'],
  },
  {
    type: 'number',
    name: 'Terminal Columns',
    description: 'The number of columns in the terminal. Overridden by the Fit Terminal option.',
    path: ['xterm', 'cols'],
    nullable: true,
  },
  {
    type: 'number',
    name: 'Terminal Rows',
    description: 'The number of rows in the terminal. Overridden by the Fit Terminal option.',
    path: ['xterm', 'rows'],
    nullable: true,
  },
  {
    type: 'enum',
    name: 'Cursor Style',
    description: 'The style of the cursor',
    path: ['xterm', 'cursorStyle'],
    enum: ['block', 'underline', 'bar'],
  },
  {
    type: 'boolean',
    name: 'Blinking Cursor',
    description: 'Whether the cursor blinks',
    path: ['xterm', 'cursorBlink'],
  },
  {
    type: 'number',
    name: 'Bar Cursor Width',
    description: "The width of the cursor in CSS pixels. Only applies when Cursor Style is set to 'bar'.",
    path: ['xterm', 'cursorWidth'],
  },
  {
    type: 'boolean',
    name: 'Draw Bold Text In Bright Colors',
    description: 'Whether to draw bold text in bright colors',
    path: ['xterm', 'drawBoldTextInBrightColors'],
  },
  {
    type: 'number',
    name: 'Scroll Sensitivity',
    description: 'The scroll speed multiplier for regular scrolling.',
    path: ['xterm', 'scrollSensitivity'],
    float: true,
  },
  {
    type: 'enum',
    name: 'Fast Scroll Key',
    description: 'The modifier key to hold to multiply scroll speed.',
    path: ['xterm', 'fastScrollModifier'],
    enum: ['none', 'alt', 'shift', 'ctrl'],
  },
  {
    type: 'number',
    name: 'Fast Scroll Multiplier',
    description: 'The scroll speed multiplier used for fast scrolling.',
    path: ['xterm', 'fastScrollSensitivity'],
    float: true,
  },
  {
    type: 'number',
    name: 'Scrollback Rows',
    description: 'The amount of scrollback rows, rows you can scroll up to after they leave the viewport, to keep.',
    path: ['xterm', 'scrollback'],
  },
  {
    type: 'number',
    name: 'Tab Stop Width',
    description: 'The size of tab stops in the terminal.',
    path: ['xterm', 'tabStopWidth'],
  },
];

export const colors: readonly Field[] = [
  {
    type: 'color',
    name: 'Foreground Color',
    description: 'The default foreground (text) color.',
    path: ['xterm', 'theme', 'foreground'],
  },
  {
    type: 'color',
    name: 'Background Color',
    description: 'The default background color.',
    path: ['xterm', 'theme', 'background'],
  },
  {
    type: 'color',
    name: 'Cursor Color',
    description: 'Color of the cursor.',
    path: ['xterm', 'theme', 'cursor'],
  },
  {
    type: 'color',
    name: 'Block Cursor Accent Color',
    description: 'The accent color of the cursor, used as the foreground color for block cursors.',
    path: ['xterm', 'theme', 'cursorAccent'],
  },
  {
    type: 'color',
    name: 'Selection Color',
    description: 'Background color for selected text. Can be transparent.',
    path: ['xterm', 'theme', 'selection'],
  },
  {
    type: 'number',
    name: 'Selection Color Opacity',
    description: 'Opacity of the selection highlight. A value between 1 (fully opaque) and 0 (fully transparent).',
    path: ['wettyVoid'],
    float: true,
    min: 0,
    max: 1,
  },
  {
    type: 'color',
    name: 'Black',
    description: 'Color for ANSI Black text.',
    path: ['xterm', 'theme', 'black'],
  },
  {
    type: 'color',
    name: 'Red',
    description: 'Color for ANSI Red text.',
    path: ['xterm', 'theme', 'red'],
  },
  {
    type: 'color',
    name: 'Green',
    description: 'Color for ANSI Green text.',
    path: ['xterm', 'theme', 'green'],
  },
  {
    type: 'color',
    name: 'Yellow',
    description: 'Color for ANSI Yellow text.',
    path: ['xterm', 'theme', 'yellow'],
  },
  {
    type: 'color',
    name: 'Blue',
    description: 'Color for ANSI Blue text.',
    path: ['xterm', 'theme', 'blue'],
  },
  {
    type: 'color',
    name: 'Magenta',
    description: 'Color for ANSI Magenta text.',
    path: ['xterm', 'theme', 'magenta'],
  },
  {
    type: 'color',
    name: 'Cyan',
    description: 'Color for ANSI Cyan text.',
    path: ['xterm', 'theme', 'cyan'],
  },
  {
    type: 'color',
    name: 'White',
    description: 'Color for ANSI White text.',
    path: ['xterm', 'theme', 'white'],
  },
  {
    type: 'color',
    name: 'Bright Black',
    description: 'Color for ANSI Bright Black text.',
    path: ['xterm', 'theme', 'brightBlack'],
  },
  {
    type: 'color',
    name: 'Bright Red',
    description: 'Color for ANSI Bright Red text.',
    path: ['xterm', 'theme', 'brightRed'],
  },
  {
    type: 'color',
    name: 'Bright Green',
    description: 'Color for ANSI Bright Green text.',
    path: ['xterm', 'theme', 'brightGreen'],
  },
  {
    type: 'color',
    name: 'Bright Yellow',
    description: 'Color for ANSI Bright Yellow text.',
    path: ['xterm', 'theme', 'brightYellow'],
  },
  {
    type: 'color',
    name: 'Bright Blue',
    description: 'Color for ANSI Bright Blue text.',
    path: ['xterm', 'theme', 'brightBlue'],
  },
  {
    type: 'color',
    name: 'Bright Magenta',
    description: 'Color for ANSI Bright Magenta text.',
    path: ['xterm', 'theme', 'brightMagenta'],
  },
  {
    type: 'color',
    name: 'Bright White',
    description: 'Color for ANSI Bright White text.',
    path: ['xterm', 'theme', 'brightWhite'],
  },
];

export const advanced: readonly Field[] = [
  {
    type: 'boolean',
    name: 'Allow Proposed XTerm APIs',
    description: 'When set to false, any experimental/proposed APIs will throw errors.',
    path: ['xterm', 'allowProposedApi'],
  },
  {
    type: 'boolean',
    name: 'Allow Transparent Background',
    description: 'Whether the background is allowed to be a non-opaque color.',
    path: ['xterm', 'allowTransparency'],
  },
  {
    type: 'text',
    name: 'Bell Sound URI',
    description: 'URI for a custom bell character sound.',
    path: ['xterm', 'bellSound'],
    nullable: true,
  },
  {
    type: 'enum',
    name: 'Bell Style',
    description: 'How the terminal will react to the bell character',
    path: ['xterm', 'bellStyle'],
    enum: ['none', 'sound'],
  },
  {
    type: 'boolean',
    name: 'Force End-Of-Line',
    description:
      'When enabled, any new-line characters (\\n) will be interpreted as carriage-return new-line. (\\r\\n) Typically this is done by the shell program.',
    path: ['xterm', 'convertEol'],
  },
  {
    type: 'boolean',
    name: 'Disable Stdin',
    description: 'Whether input should be disabled',
    path: ['xterm', 'disableStdin'],
  },
  {
    type: 'number',
    name: 'Letter Spacing',
    description: 'The spacing in whole pixels between characters.',
    path: ['xterm', 'letterSpacing'],
  },
  {
    type: 'number',
    name: 'Line Height',
    description: 'Line height, multiplied by the font size to get the height of terminal rows.',
    path: ['xterm', 'lineHeight'],
    float: true,
  },
  {
    type: 'enum',
    name: 'XTerm Log Level',
    description: 'Log level for the XTerm library.',
    path: ['xterm', 'logLevel'],
    enum: ['debug', 'info', 'warn', 'error', 'off'],
  },
  {
    type: 'boolean',
    name: 'Macintosh Option Key as Meta Key',
    description: 'When enabled, the Option key on Macs will be interpreted as the Meta key.',
    path: ['xterm', 'macOptionIsMeta'],
  },
  {
    type: 'boolean',
    name: 'Macintosh Option Click Forces Selection',
    description:
      "Whether holding a modifier key will force normal selection behavior, regardless of whether the terminal is in mouse events mode. This will also prevent mouse events from being emitted by the terminal. For example, this allows you to use xterm.js' regular selection inside tmux with mouse mode enabled.",
    path: ['xterm', 'macOptionClickForcesSelection'],
  },
  {
    type: 'number',
    name: 'Forced Contrast Ratio',
    description:
      'Miminum contrast ratio for terminal text. This will alter the foreground color dynamically to ensure the ratio is met. Goes from 1 (do nothing) to 21 (strict black and white).',
    path: ['xterm', 'minimumContrastRatio'],
    float: true,
  },
  {
    type: 'boolean',
    name: 'Right Click Selects Words',
    description: 'Whether to select the word under the cursor on right click.',
    path: ['xterm', 'rightClickSelectsWord'],
  },
  {
    type: 'boolean',
    name: 'Screen Reader Support',
    description:
      'Whether screen reader support is enabled. When on this will expose supporting elements in the DOM to support NVDA on Windows and VoiceOver on macOS.',
    path: ['xterm', 'screenReaderMode'],
  },
  {
    type: 'text',
    name: 'Word Separator',
    description:
      'All characters considered word separators. Used for double-click to select word logic. Encoded as JSON in this editor for editing convienience.',
    path: ['xterm', 'wordSeparator'],
    json: true,
  },
];

const defaultBellSound =
  'data:audio/mp3;base64,SUQzBAAAAAAAI1RTU0UAAAAPAAADTGF2ZjU4LjMyLjEwNAAAAAAAAAAAAAAA//tQxAADB8AhSmxhIIEVCSiJrDCQBTcu3UrAIwUdkRgQbFAZC1CQEwTJ9mjRvBA4UOLD8nKVOWfh+UlK3z/177OXrfOdKl7pyn3Xf//WreyTRUoAWgBgkOAGbZHBgG1OF6zM82DWbZaUmMBptgQhGjsyYqc9ae9XFz280948NMBWInljyzsNRFLPWdnZGWrddDsjK1unuSrVN9jJsK8KuQtQCtMBjCEtImISdNKJOopIpBFpNSMbIHCSRpRR5iakjTiyzLhchUUBwCgyKiweBv/7UsQbg8isVNoMPMjAAAA0gAAABEVFGmgqK////9bP/6XCykxBTUUzLjEwMKqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq';

export const defaults: Options = {
  wettyFitTerminal: true,
  wettyVoid: 0,
  xterm: {
    cols: 80,
    rows: 24,
    cursorBlink: false,
    cursorStyle: 'block',
    cursorWidth: 1,
    bellSound: defaultBellSound,
    bellStyle: 'none',
    drawBoldTextInBrightColors: true,
    fastScrollSensitivity: 5,
    fontFamily: 'courier-new, courier, monospace',
    fontSize: 15,
    fontWeight: 'normal',
    fontWeightBold: 'bold',
    lineHeight: 1.0,
    letterSpacing: 0,
    logLevel: 'info',
    scrollback: 1000,
    scrollSensitivity: 1,
    screenReaderMode: false,
    macOptionIsMeta: false,
    macOptionClickForcesSelection: false,
    minimumContrastRatio: 1,
    disableStdin: false,
    allowProposedApi: true,
    allowTransparency: false,
    tabStopWidth: 8,
    rightClickSelectsWord: false,
    windowOptions: {},
    wordSeparator: ' ()[]{}\',"`',
    convertEol: false,
    termName: 'xterm',
    cancelEvents: false,
    theme: {
      foreground: '#ffffff',
      background: '#0a0d14',
      cursor: '#ffffff',
      cursorAccent: '#000000',
      selection: '#FFFFFF4D',
      black: '#2e3436',
      red: '#cc0000',
      green: '#4e9a06',
      yellow: '#c4a000',
      blue: '#3465a4',
      magenta: '#75507b',
      cyan: '#06989a',
      white: '#d3d7cf',
      brightBlack: '#555753',
      brightRed: '#ef2929',
      brightGreen: '#8ae234',
      brightYellow: '#fce94f',
      brightBlue: '#729fcf',
      brightMagenta: '#ad7fa8',
      brightCyan: '#34e2e2',
      brightWhite: '#eeeeec',
    },
  },
};
