// What an address and a page's own words look like to a person. A page picks
// both, so neither may pass for something else: no name in front of the host,
// no second line, and the end of the host always in sight.

/** The address without `user:password@`. That part names no site, and a real
 *  password belongs on no screen, in no history and on no disk. */
export function withoutLogin(url: string): string {
  if (!url.includes('@')) return url;
  try {
    const u = new URL(url);
    if (!u.username && !u.password) return url;
    u.username = u.password = '';
    return u.href;
  } catch {
    return url;
  }
}

/** Addresses typed as `user:password@host`, until the tab's web view asks for
 *  them once. In memory only: the daemon, the tab strip and the disk get the
 *  address without that part. */
export class TypedLogins {
  private full = new Map<string, string>();

  /** The address of tab `id` for everyone else. */
  keep(id: string, url: string): string {
    const plain = withoutLogin(url);
    if (plain === url) this.full.delete(id);
    else this.full.set(id, url);
    return plain;
  }
  /** `url` as it was typed for tab `id`: with the login, and only once. */
  take(id: string, url: string): string {
    const full = this.full.get(id);
    this.full.delete(id);
    return full && withoutLogin(full) === url ? full : url;
  }
  forget(id: string): void { this.full.delete(id); }
}

/** Text a page or a file name chose, on one line and in one direction. */
export function oneLine(text: string): string {
  return text.replace(/[\p{Cc}\u2028\u2029]+/gu, ' ').replace(/[\u202a-\u202e\u2066-\u2069]/g, '');
}

/** `text` cut at its start: a host says at its end whose it is. */
export function endOf(text: string, max: number): string {
  return text.length <= max ? text : `…${text.slice(1 - max)}`;
}

// Endings under which anybody can get a name. The one name in front of such an
// ending says whose the page is.
const SHARED = new RegExp('\\.(?:' + [
  // Countries that sell names one level down, and firms that do the same.
  '(?:com?|net|org|edu|gov|ac|gob|gouv|ne|or|go|mil|sch|ltd|plc|nom|muni|k12|me|gv|ind|gen|firm|info|biz|web|id)\\.[a-z]{2}',
  '(?:br|cn|de|eu|gb|gr|jpn|mex|ru|sa|uk|us|za)\\.com|(?:gb|hu|jp|se|uk)\\.net|(?:ae|eu|us)\\.org',
  // Sites, apps and tunnels.
  '(?:github|gitlab|gitea|netlify|vercel|pages|workers|web|firebaseapp|herokuapp|onrender|fly|(?:up\\.)?railway|surge|glitch|replit|repl|trycloudflare|webflow|ts|deno|lovable|streamlit|framer|now|ondigitalocean)\\.(?:io|app|dev|com|net|sh|co|me|page)',
  '(?:[a-z]{2}\\.)?ngrok(?:-free)?\\.(?:io|app|dev)',
  '(?:cloudfront|cloudfunctions|azure-api|ddns)\\.net',
  '(?:sharepoint|amplifyapp|myshopify|wixsite|weebly|wordpress|tumblr|squarespace|googleusercontent|(?:[a-z]+\\.r\\.)?appspot|r2\\.cloudflarestorage)\\.com',
  'blogspot\\.(?:com?\\.)?[a-z]{2,3}',
  'r2\\.dev|notion\\.site|carrd\\.co|hf\\.space|gradio\\.live|loca\\.lt|csb\\.app|translate\\.goog|duckdns\\.org',
].join('|') + ')$');
// Clouds that put a service and a region between the ending and the customer's
// name, in more forms than a list can hold: all of the host is named.
const CLOUD = new RegExp('(?:^|\\.)(?:' + [
  'amazonaws\\.com(?:\\.cn)?|on\\.aws|elasticbeanstalk\\.com|awsapprunner\\.com',
  '(?:windows|azurewebsites|azureedge|azurefd|azurestaticapps|trafficmanager|cloudapp|usgovcloudapi)\\.net|cloudapp\\.azure\\.com|azurecontainerapps\\.io|chinacloudapi\\.cn',
  'run\\.app|googleapis\\.com|digitaloceanspaces\\.com|backblazeb2\\.com',
].join('|') + ')$');

export interface AddressParts { lead: string; host: string; site: string; rest: string }

/** The parts of a web address: `site` is the end of the host that says whose
 *  it is, with its port. A rule of thumb and not the public suffix list. Where
 *  an ending above fits more than it should, `site` names more of the host than
 *  it has to. A shared ending that is missing above is named without its
 *  customer: add it. `site` is always the end of the host, as it was written. */
export function addressParts(address: string): AddressParts | null {
  const at = /^(https?:\/\/)([^/?#\\@\s]+)([^\s]*)$/i.exec(address);
  if (!at) return null;
  const [, lead, full, rest] = at;
  // One dot may close a host: `evil.example.` is `evil.example`.
  const [name, end] = /^(.*?)(\.?(?::\d+)?)$/.exec(full)!.slice(1);
  const labels = name.toLowerCase().split('.');
  // An IP address, a name without dots and one that makes no sense are one piece.
  const whole = /^[\d.]+$|[[\]]/.test(name) || labels.includes('') || CLOUD.test(labels.join('.'));
  const shared = SHARED.exec(name.toLowerCase());
  const keep = whole ? labels.length : shared ? shared[0].split('.').length : 2;
  const site = name.split('.').slice(-keep).join('.') + end;
  return { lead, host: full.slice(0, full.length - site.length), site, rest };
}
