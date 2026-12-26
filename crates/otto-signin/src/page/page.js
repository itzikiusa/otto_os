// Runs in an isolated world of the TOP document of a sign-in page
// (`LiveSession::call_isolated`). Called as page(rules, op, arg):
//
//   "read"  says what the page is: facts only, never page text, except the
//           number to match and the names of the sign-in choices.
//   "type_username" | "type_password" | "type_code" | "press"
//           does one thing, after checking in the SAME synchronous call that
//           this document may get it. A navigation ends the document and this
//           world with it, so nothing can change between check and typing.
//
// The page is not trusted: it cannot reach this world, but its markup can name
// things after DOM methods (<input name="action">, <img name="querySelector">),
// so everything goes through the prototypes. Frames are never entered.
function page(rules, op, arg) {
  'use strict';
  const getter = (proto, name) => Object.getOwnPropertyDescriptor(proto, name).get;
  const all = (sel) => {
    try {
      return Array.from(Document.prototype.querySelectorAll.call(document, sel));
    } catch {
      return [];
    }
  };
  const attr = (el, name) => Element.prototype.getAttribute.call(el, name);
  const textOf = (el) => (getter(Node.prototype, 'textContent').call(el) || '').replace(/\s+/g, ' ').trim();
  const valueOf = getter(HTMLInputElement.prototype, 'value');
  const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;

  function visible(el) {
    if (!(el instanceof HTMLElement)) return false;
    const r = Element.prototype.getBoundingClientRect.call(el);
    // Zero-sized and off-screen fields are the ones a page hides for later
    // (Entra keeps its password field that way) or to catch autofill.
    if (r.width < 2 || r.height < 2 || r.right <= 0 || r.bottom + window.scrollY <= 0) return false;
    const s = getComputedStyle(el);
    if (s.visibility !== 'visible' || s.display === 'none' || Number(s.opacity) === 0) return false;
    for (let p = el; p instanceof Element; p = getter(Node.prototype, 'parentElement').call(p)) {
      if (attr(p, 'aria-hidden') === 'true' || Number(getComputedStyle(p).opacity) === 0) return false;
    }
    return true;
  }
  const shown = (list) => {
    for (const sel of list) for (const el of all(sel)) if (visible(el)) return el;
    return null;
  };
  const usable = (el) => el instanceof HTMLInputElement && !el.disabled && !el.readOnly;
  const input = (list) => {
    for (const sel of list) for (const el of all(sel)) if (usable(el) && visible(el)) return el;
    return null;
  };
  const passwords = () => rules.password.flatMap(all).filter((el) => usable(el) && visible(el));
  const has = (text, words) => words.some((w) => text.includes(w));

  const host = location.hostname.toLowerCase();
  const https = location.protocol === 'https:';
  const top = window.top === window.self;
  const onApp = host === arg.app_host;
  const cloudflare = host.endsWith('.cloudflareaccess.com') || host === 'cloudflareaccess.com';

  const labelOf = (el) => (el instanceof HTMLInputElement ? valueOf.call(el) : textOf(el) || attr(el, 'aria-label') || '').trim();
  /** The sign-in choices on a page: on Cloudflare's own page every choice, on
   *  the app's page only the one the person named. */
  function choices() {
    const named = (arg.provider || '').trim().toLowerCase();
    const seen = new Set();
    const list = rules.choice.flatMap(all).filter((el) => {
      if (seen.has(el) || !visible(el)) return false;
      seen.add(el);
      const label = labelOf(el);
      return label.length > 0 && label.length <= 80;
    });
    const wanted = named ? list.filter((el) => labelOf(el).toLowerCase().includes(named)) : [];
    if (onApp) return { list: wanted, pick: wanted[0] || null };
    const sso = list.filter((el) => {
      const href = attr(el, 'href') || '';
      return el instanceof HTMLAnchorElement ? rules.cloudflare_path.some((p) => href.includes(p)) : true;
    });
    if (named) {
      // The same provider can be an exact and a partial match ("Azure", "Azure test").
      const exact = wanted.filter((el) => labelOf(el).toLowerCase() === named);
      const pick = exact.length === 1 ? exact[0] : wanted.length === 1 ? wanted[0] : null;
      return { list: sso, pick };
    }
    const providers = sso.filter((el) => el instanceof HTMLAnchorElement);
    return { list: sso, pick: providers.length === 1 ? providers[0] : null };
  }

  function errorCode() {
    const el = shown(rules.error);
    if (!el || !textOf(el)) return null;
    return has(textOf(el).toLowerCase(), rules.locked_text) ? 'locked' : 'refused';
  }
  function tileFor(name) {
    const want = name.trim().toLowerCase();
    if (!want) return null;
    for (const sel of rules.account_tile) {
      for (const el of all(sel)) {
        if (visible(el) && (attr(el, 'data-test-id') || '').trim().toLowerCase() === want) return el;
      }
    }
    return null;
  }

  function read() {
    const facts = { kind: 'unknown', host, https, top };
    const say = (kind, more) => Object.assign(facts, { kind }, more);
    if (!/^https?:$/.test(location.protocol)) return say('loading');
    if (document.readyState === 'loading') return say('loading');
    const title = (document.title || '').toLowerCase();
    const frame = all('iframe[src]').some((f) => visible(f) && has(attr(f, 'src') || '', rules.bot_frame));
    if (shown(rules.bot) || frame || (has(title, rules.bot_title) && all('script[src*="/cdn-cgi/challenge-platform/"]').length > 0)) return say('bot_check');

    // 2FA first: nothing on such a page is ever pressed or typed by Otto.
    const number = shown(rules.number);
    if (number) {
      const n = textOf(number);
      return say('push', /^\d{1,3}$/.test(n) ? { number: n } : {});
    }
    if (shown(rules.denied)) return say('twofa_denied');
    if (shown(rules.expired)) return say('twofa_expired');
    if (shown(rules.push)) return say('push');
    if (input(rules.code)) {
      const e = shown(rules.code_error);
      return say('code', e && textOf(e) ? { error: 'refused' } : {});
    }
    if (shown(rules.choose_method)) return say('choose_method');
    if (shown(rules.passkey)) return say('passkey');
    if (shown(rules.more_info)) return say('more_info');
    if (shown(rules.consent)) return say('consent');
    const blocked = shown(rules.blocked);
    if (blocked) {
      const code = /AADSTS\d{4,9}/.exec(textOf(document.body));
      return say('blocked', code ? { code: code[0] } : {});
    }
    if (shown(rules.stay_signed_in)) return say('stay_signed_in');

    const pw = passwords();
    if (pw.length > 1) return say('new_password');
    if (pw.length === 1) return say('password', { error: errorCode(), needs_username: !!input(rules.username) });

    if (cloudflare) {
      const c = choices();
      if (c.pick) return say('provider');
      if (has(textOf(document.body).toLowerCase(), rules.no_access_text)) return say('no_access');
      if (c.list.length) return say('provider_choice', { options: c.list.map(labelOf).slice(0, 8) });
      return say('unknown');
    }
    if (onApp) {
      if (location.pathname.startsWith('/cdn-cgi/access/')) return say('loading');
      return document.readyState === 'complete' ? say('app', { provider: !!choices().pick }) : say('loading');
    }
    if (input(rules.username)) return say('username', { error: errorCode() });
    if (tileFor(arg.username || '')) return say('account');
    if (shown(rules.other_account)) return say('other_account');
    return say('unknown');
  }

  const no = (why) => ({ ok: false, why });
  /** May this document get what Otto is about to type? Checked in the call
   *  that types it. */
  function allowed() {
    if (!top) return 'frame';
    if (!https) return 'scheme';
    if (!Array.isArray(arg.hosts) || !arg.hosts.includes(host) || location.port !== '') return 'host';
    return null;
  }
  /** Where the field's form sends it: an allowed host over https, by POST. */
  function formRefusal(field, button, secret) {
    const form = getter(HTMLInputElement.prototype, 'form').call(field);
    const targets = [];
    if (form) targets.push([attr(form, 'action') || '', attr(form, 'method') || 'get']);
    if (button && attr(button, 'formaction') !== null) targets.push([attr(button, 'formaction'), 'post']);
    for (const [action, method] of targets) {
      let to;
      try {
        to = new URL(action, document.baseURI);
      } catch {
        return 'form';
      }
      // An empty or script-only form stays on this page: its script posts it.
      const posts = action.trim() !== '' && !/^(#|javascript:)/i.test(action.trim());
      if (!posts) continue;
      if (to.protocol !== 'https:' || to.port !== '' || !arg.hosts.includes(to.hostname.toLowerCase())) return 'form';
      if (secret && method.trim().toLowerCase() !== 'post') return 'form';
    }
    return null;
  }
  function buttonFor(field, list) {
    const form = field ? getter(HTMLInputElement.prototype, 'form').call(field) : null;
    for (const sel of list) {
      for (const el of all(sel)) {
        if (!visible(el)) continue;
        const own = el instanceof HTMLButtonElement ? getter(HTMLButtonElement.prototype, 'form').call(el)
          : el instanceof HTMLInputElement ? getter(HTMLInputElement.prototype, 'form').call(el) : null;
        if (form && own && own !== form) continue;
        return el;
      }
    }
    return null;
  }
  function fill(field, text) {
    HTMLElement.prototype.focus.call(field);
    setValue.call(field, text);
    for (const type of ['input', 'change']) {
      EventTarget.prototype.dispatchEvent.call(field, new Event(type, { bubbles: true }));
    }
  }
  const click = (el) => {
    HTMLElement.prototype.click.call(el);
    return { ok: true };
  };

  function type(field, text, buttons, secret, before) {
    const refused = allowed();
    if (refused) return no(refused);
    if (!field) return no('field');
    if (secret && attr(field, 'type') !== 'password') return no('field');
    const button = buttonFor(field, buttons);
    const form = formRefusal(field, button, secret);
    if (form) return no(form);
    if (before) fill(before, arg.username);
    fill(field, text);
    if (button) return click(button);
    const owner = getter(HTMLInputElement.prototype, 'form').call(field);
    if (!owner) return no('button');
    HTMLFormElement.prototype.requestSubmit.call(owner);
    return { ok: true };
  }

  switch (op) {
    case 'read':
      return read();
    case 'type_username':
      return read().kind === 'username' ? type(input(rules.username), arg.username, rules.submit, false) : no('changed');
    case 'type_password': {
      if (read().kind !== 'password') return no('changed');
      const pw = passwords();
      const user = input(rules.username);
      return pw.length === 1 ? type(pw[0], arg.password, rules.submit, true, user) : no('field');
    }
    case 'type_code':
      return read().kind === 'code' ? type(input(rules.code), arg.code, rules.code_submit, false) : no('changed');
    case 'press': {
      // Only the four presses a sign-in needs, never on a 2FA, consent or
      // unknown page: read() must still call the page by the same name.
      const now = read();
      if (!top || !https) return no('scheme');
      if (now.kind !== arg.target && !(arg.target === 'provider' && now.kind === 'app' && now.provider)) return no('changed');
      if (arg.target === 'provider') {
        const pick = cloudflare || onApp ? choices().pick : null;
        return pick ? click(pick) : no('field');
      }
      const refused = allowed();
      if (refused) return no(refused);
      const el = arg.target === 'account' ? tileFor(arg.username || '')
        : arg.target === 'other_account' ? shown(rules.other_account)
          : arg.target === 'stay_signed_in' ? shown(rules.submit) : null;
      return el ? click(el) : no('field');
    }
    default:
      return no('op');
  }
}
