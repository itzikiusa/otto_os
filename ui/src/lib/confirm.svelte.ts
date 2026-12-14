// In-app confirmation + prompt dialog. Native window.confirm()/prompt() do not
// work inside the Tauri WKWebView (they silently return false/null), which made
// every "delete" no-op and every "new/rename" (which used prompt) do nothing.
// Use `confirmer.ask(...)` for a yes/no and `confirmer.promptText(...)` for a
// line of text instead; both resolve a promise from a real in-app modal (see
// ConfirmDialog.svelte, mounted once in App).

/** One button in a `choose(...)` dialog. */
export interface ChoiceOption {
  label: string;
  value: string;
  kind?: 'primary' | 'danger' | 'normal';
}

/** Keep user-supplied text distinct from the action and audience. */
export interface ConfirmationDetail {
  label: string;
  text: string;
  audience: string;
}

/** A confirm whose verb destroys, detaches or overrides something paints its
 *  button red; any other verb ("Start", "Fill", "Import", "Stash & pull") is a
 *  normal primary. Callers that pass `danger` explicitly always win — this
 *  only replaces the old blanket default (red for everything), which made
 *  harmless confirms look destructive. */
const DESTRUCTIVE =
  /^(delete|remove|discard|revoke|purge|drop|terminate|force|reset|roll back|revert|stop|cancel|reject|deny|forget|replace|overwrite|clear|kill|unregister|uninstall|disconnect|end\b)/i;
export function isDestructiveVerb(label: string): boolean {
  return DESTRUCTIVE.test(label.trim());
}

class ConfirmStore {
  open = $state(false);
  title = $state('');
  message = $state('');
  detail = $state.raw<ConfirmationDetail>();
  confirmLabel = $state('Delete');
  /** The dismiss button's label — override when "Cancel" would sit next to a
   *  confirm that itself cancels something ("Cancel" beside "Cancel run"). */
  cancelLabel = $state('Cancel');
  danger = $state(true);
  // Prompt (text-input) mode.
  isPrompt = $state(false);
  inputValue = $state('');
  placeholder = $state('');
  browseFolder = $state(false);
  /** Prompt-mode field check (components.md "Validation is inline"): the
   *  message shown under the input, or null when the value is acceptable. */
  validate: ((v: string) => string | null) | null = null;
  /** The current inline field error — set on a rejected OK, cleared on edit. */
  inputError = $state('');
  /** Prompt-mode: OK stays disabled until the input equals this (type-to-confirm). */
  mustMatch = $state('');
  /** Prompt-mode: when true, submitting an empty string resolves `""` (Cancel still resolves `null`). */
  private allowEmpty = false;
  // Choice mode: N labeled buttons + an optional "remember" checkbox.
  choices: ChoiceOption[] | null = $state(null);
  checkboxLabel = $state('');
  /** The prompt's input is masked (`promptText({ secret: true })`). */
  secret = $state(false);
  checkboxChecked = $state(false);
  private promptBox: { label: string; checked: boolean } | null = null;
  private resolver: ((v: boolean | string | null) => void) | null = null;
  private choiceResolver: ((v: { value: string | null; remember: boolean }) => void) | null = null;

  ask(
    message: string,
    opts?: { title?: string; confirmLabel?: string; cancelLabel?: string; danger?: boolean; detail?: ConfirmationDetail },
  ): Promise<boolean> {
    this.supersede();
    this.isPrompt = false;
    this.choices = null;
    this.message = message;
    this.detail = opts?.detail;
    this.title = opts?.title ?? opts?.confirmLabel ?? 'Delete';
    this.confirmLabel = opts?.confirmLabel ?? 'Delete';
    this.cancelLabel = opts?.cancelLabel ?? 'Cancel';
    this.danger = opts?.danger ?? isDestructiveVerb(this.confirmLabel);
    this.open = true;
    return new Promise<boolean>((resolve) => {
      this.resolver = resolve as (v: boolean | string | null) => void;
    });
  }

  /**
   * Prompt for a single line of text. Resolves the trimmed value, or `null` if
   * the user cancels or leaves it empty (unless `allowEmpty: true`, in which
   * case submitting an empty value resolves `""` while Cancel / Escape still
   * resolves `null`). `danger` paints the confirm button red — for typed-name
   * confirms of destructive actions (delete a topic, purge a queue, a prod
   * write), which are the most dangerous dialogs of all. `validate` checks the
   * trimmed value on OK: a returned message is shown INLINE under the field
   * and the dialog stays open (never a toast).
   */
  promptText(
    message: string,
    opts?: {
      title?: string;
      confirmLabel?: string;
      initial?: string;
      placeholder?: string;
      browseFolder?: boolean;
      danger?: boolean;
      validate?: (v: string) => string | null;
      mustMatch?: string;
      allowEmpty?: boolean;
      /** Mask the typed value (a secret). */
      secret?: boolean;
      /** A checkbox under the field; its `checked` is written back on OK. */
      checkbox?: { label: string; checked: boolean };
    },
  ): Promise<string | null> {
    this.supersede();
    this.isPrompt = true;
    this.choices = null;
    this.message = message;
    this.title = opts?.title ?? 'Enter a value';
    this.confirmLabel = opts?.confirmLabel ?? 'Continue';
    this.cancelLabel = 'Cancel';
    this.danger = opts?.danger ?? false;
    this.inputValue = opts?.initial ?? '';
    this.placeholder = opts?.placeholder ?? '';
    this.browseFolder = opts?.browseFolder ?? false;
    this.validate = opts?.validate ?? null;
    this.mustMatch = opts?.mustMatch ?? '';
    this.allowEmpty = opts?.allowEmpty ?? false;
    this.secret = opts?.secret ?? false;
    this.promptBox = opts?.checkbox ?? null;
    this.checkboxLabel = this.promptBox?.label ?? '';
    this.checkboxChecked = this.promptBox?.checked ?? false;
    this.inputError = '';
    this.open = true;
    return new Promise<string | null>((resolve) => {
      this.resolver = resolve as (v: boolean | string | null) => void;
    });
  }

  /**
   * Offer several labeled actions (plus Cancel) and an optional "remember"
   * checkbox. Resolves the picked option's `value` (`null` on cancel/dismiss)
   * and whether the checkbox was ticked.
   */
  choose(
    message: string,
    opts: { title?: string; options: ChoiceOption[]; checkboxLabel?: string },
  ): Promise<{ value: string | null; remember: boolean }> {
    this.supersede();
    this.isPrompt = false;
    this.message = message;
    this.title = opts.title ?? 'Choose an option';
    this.cancelLabel = 'Cancel';
    this.choices = opts.options;
    this.checkboxLabel = opts.checkboxLabel ?? '';
    this.checkboxChecked = false;
    this.open = true;
    return new Promise((resolve) => {
      this.choiceResolver = resolve;
    });
  }

  /** Choice-mode resolution — one of the offered option values. */
  pick(value: string): void {
    this.open = false;
    const r = this.choiceResolver;
    this.choiceResolver = null;
    const remember = this.checkboxChecked;
    this.choices = null;
    r?.({ value, remember });
  }

  /** Confirm-mode resolution (true on confirm). */
  resolve(value: boolean): void {
    this.open = false;
    this.detail = undefined;
    const r = this.resolver;
    this.resolver = null;
    r?.(value);
  }

  /** Prompt-mode OK — resolve the trimmed input (null when empty, or `""` when `allowEmpty` is set). */
  submit(): void {
    const v = this.inputValue.trim();
    if (this.mustMatch && v !== this.mustMatch) return;
    if ((v || this.allowEmpty) && this.validate) {
      const err = this.validate(v);
      if (err) {
        this.inputError = err;
        return;
      }
    }
    const allowEmpty = this.allowEmpty;
    this.allowEmpty = false;
    if (this.promptBox) this.promptBox.checked = this.checkboxChecked;
    this.promptBox = null;
    this.inputError = '';
    this.validate = null;
    this.open = false;
    const r = this.resolver;
    this.resolver = null;
    r?.(v ? v : allowEmpty ? '' : null);
  }

  /** Backdrop / X / Cancel — false for a confirm, null for a prompt/choice. */
  /** A new dialog while one is still open replaces it — settle the old one
   *  as cancelled first. Overwriting its resolver left the first caller's
   *  promise pending forever (that flow just hung). */
  private supersede(): void {
    if (this.resolver || this.choiceResolver) this.dismiss();
  }

  dismiss(): void {
    this.detail = undefined;
    if (this.choiceResolver) {
      this.open = false;
      const cr = this.choiceResolver;
      this.choiceResolver = null;
      this.choices = null;
      cr?.({ value: null, remember: false });
      return;
    }
    const wasPrompt = this.isPrompt;
    this.allowEmpty = false;
    this.inputError = '';
    this.validate = null;
    this.open = false;
    const r = this.resolver;
    this.resolver = null;
    r?.(wasPrompt ? null : false);
  }
}

export const confirmer = new ConfirmStore();
