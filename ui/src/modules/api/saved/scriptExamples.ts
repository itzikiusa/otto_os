// Scripts to start from, offered by "Insert example" in the Scripts tab: the same
// five in every language.
import type { ScriptLang } from '../../../lib/api/types';

export interface ScriptExample { label: string; code: string }
type Examples = Record<'pre' | 'post', ScriptExample[]>;

const JS: Examples = {
  pre: [
    {
      label: 'Sign a token before sending',
      code: `// A key kept in the Keychain cannot be read by a script. For such a key, choose
// "Signed token (JWT)" in the Auth tab instead.
const token = pm.jwt.sign({ sub: 'me' }, pm.environment.get('jwt_key'), {
  algorithm: 'HS256',
  expiresInMinutes: 5,
  keyEncoding: 'text', // 'base64' signs with the base64 text of the key
});
// Some services read another header, such as jwt-auth, without "Bearer".
pm.request.headers.upsert({ key: 'Authorization', value: 'Bearer ' + token });`,
    },
    {
      label: 'Sign the body',
      code: `const signature = pm.crypto.hmacSha256(pm.request.body, pm.environment.get('signing_key'), 'hex');
pm.request.headers.upsert({ key: 'X-Signature', value: signature });`,
    },
    {
      label: 'Set a variable',
      code: `pm.environment.set('order_id', '42'); // then write {{order_id}} in the request`,
    },
  ],
  post: [
    {
      label: 'Check the status',
      code: `pm.test('is 200', () => pm.expect(pm.response.code).toBe(200));`,
    },
    {
      label: 'Keep a value for the next request',
      code: `pm.environment.set('token', pm.response.json().token); // then write {{token}} in another request`,
    },
  ],
};

/** The labels of the JavaScript ones, in their order. */
function of(codes: readonly string[]): Examples {
  const at = (list: ScriptExample[], from: number) => list.map(({ label }, i) => ({ label, code: codes[from + i] }));
  return { pre: at(JS.pre, 0), post: at(JS.post, JS.pre.length) };
}

export const EXAMPLES: Partial<Record<ScriptLang, Examples>> = {
  js: JS,
  python: of([
    `from otto import pm

# A key kept in the Keychain cannot be read by a script. For such a key, choose
# "Signed token (JWT)" in the Auth tab instead.
token = pm.jwt.sign(
    {"sub": "me"},
    pm.environment.get("jwt_key"),
    algorithm="HS256",
    expiresInMinutes=5,
    keyEncoding="text",  # "base64" signs with the base64 text of the key
)
# Some services read another header, such as jwt-auth, without "Bearer".
pm.request.headers.upsert("Authorization", "Bearer " + token)`,
    `from otto import pm

signature = pm.crypto.hmacSha256(pm.request.body, pm.environment.get("signing_key"), "hex")
pm.request.headers.upsert("X-Signature", signature)`,
    `from otto import pm

pm.environment.set("order_id", "42")  # then write {{order_id}} in the request`,
    `from otto import pm

with pm.test("is 200"):
    pm.expect(pm.response.code).toBe(200)`,
    `from otto import pm

pm.environment.set("token", pm.response.json()["token"])  # then write {{token}} in another request`,
  ]),
  shell: of([
    `# A key kept in the Keychain cannot be read by a script. For such a key, choose
# "Signed token (JWT)" in the Auth tab instead.
# keyEncoding=base64 signs with the base64 text of the key.
token=$(pm_jwt_sign '{"sub":"me"}' "$(pm_var_get jwt_key)" algorithm=HS256 expiresInMinutes=5 keyEncoding=text)
# Some services read another header, such as jwt-auth, without "Bearer".
pm_header_set Authorization "Bearer $token"`,
    `pm_header_set X-Signature "$(pm_hmac_sha256 "$(pm_body_get)" "$(pm_var_get signing_key)" hex)"`,
    `pm_var_set order_id 42 # then write {{order_id}} in the request`,
    `pm_test 'is 200' [ "$(pm_response_code)" = 200 ]`,
    `pm_var_set token "$(pm_response_json token)" # then write {{token}} in another request`,
  ]),
  go: of([
    `package main

import "otto/pm"

func main() {
	// A key kept in the Keychain cannot be read by a script. For such a key, choose
	// "Signed token (JWT)" in the Auth tab instead.
	token := pm.JWT.Sign(map[string]any{"sub": "me"}, pm.Environment.Get("jwt_key"), pm.JWTOptions{
		Algorithm:        "HS256",
		ExpiresInMinutes: 5,
		KeyEncoding:      "text", // "base64" signs with the base64 text of the key
	})
	// Some services read another header, such as jwt-auth, without "Bearer".
	pm.Request.Headers.Upsert("Authorization", "Bearer "+token)
}`,
    `package main

import "otto/pm"

func main() {
	signature := pm.Crypto.HmacSha256(pm.Request.Body(), pm.Environment.Get("signing_key"), "hex")
	pm.Request.Headers.Upsert("X-Signature", signature)
}`,
    `package main

import "otto/pm"

func main() {
	pm.Environment.Set("order_id", "42") // then write {{order_id}} in the request
}`,
    `package main

import "otto/pm"

func main() {
	pm.Test("is 200", func() {
		pm.Check(pm.Response.Code() == 200, "the status is %d", pm.Response.Code())
	})
}`,
    `package main

import "otto/pm"

func main() {
	pm.Environment.Set("token", pm.Response.JSON("token")) // then write {{token}} in another request
}`,
  ]),
  java: of([
    `import java.util.Map;

public class Script {
    public static void main(String[] args) {
        // A key kept in the Keychain cannot be read by a script. For such a key, choose
        // "Signed token (JWT)" in the Auth tab instead.
        String token = Pm.jwt.sign(Map.of("sub", "me"), Pm.environment.get("jwt_key"), Map.of(
            "algorithm", "HS256",
            "expiresInMinutes", 5,
            "keyEncoding", "text")); // "base64" signs with the base64 text of the key
        // Some services read another header, such as jwt-auth, without "Bearer".
        Pm.request.headers.upsert("Authorization", "Bearer " + token);
    }
}`,
    `public class Script {
    public static void main(String[] args) {
        String signature = Pm.crypto.hmacSha256(Pm.request.body(), Pm.environment.get("signing_key"), "hex");
        Pm.request.headers.upsert("X-Signature", signature);
    }
}`,
    `public class Script {
    public static void main(String[] args) {
        Pm.environment.set("order_id", "42"); // then write {{order_id}} in the request
    }
}`,
    `public class Script {
    public static void main(String[] args) {
        Pm.test("is 200", () -> Pm.check(Pm.response.code() == 200, "the status is " + Pm.response.code()));
    }
}`,
    `public class Script {
    public static void main(String[] args) {
        Pm.environment.set("token", Pm.response.json("token")); // then write {{token}} in another request
    }
}`,
  ]),
  rust: of([
    `mod pm;

fn main() {
    // A key kept in the Keychain cannot be read by a script. For such a key, choose
    // "Signed token (JWT)" in the Auth tab instead.
    let key = pm::environment::get("jwt_key").unwrap_or_default();
    // ("keyEncoding", "base64") signs with the base64 text of the key.
    let options = [("algorithm", "HS256"), ("expiresInMinutes", "5"), ("keyEncoding", "text")];
    let token = pm::jwt::sign(r#"{"sub":"me"}"#, &key, &options);
    // Some services read another header, such as jwt-auth, without "Bearer".
    pm::request::headers::upsert("Authorization", &format!("Bearer {token}"));
}`,
    `mod pm;

fn main() {
    let key = pm::environment::get("signing_key").unwrap_or_default();
    let signature = pm::crypto::hmac_sha256(&pm::request::body(), &key, "hex");
    pm::request::headers::upsert("X-Signature", &signature);
}`,
    `mod pm;

fn main() {
    pm::environment::set("order_id", "42"); // then write {{order_id}} in the request
}`,
    `mod pm;

fn main() {
    pm::test("is 200", || assert_eq!(pm::response::code(), 200));
}`,
    `mod pm;

fn main() {
    let token = pm::response::json("token").unwrap_or_default();
    pm::environment::set("token", &token); // then write {{token}} in another request
}`,
  ]),
};

/** What stands beside the title of an editor: one call of each language. */
export const HINTS: Partial<Record<ScriptLang, Record<'pre' | 'post', string>>> = {
  js: { pre: "pm.environment.set('id', '42') · pm.request.headers.upsert(…)", post: "pm.test('is 200', () => pm.expect(pm.response.code).toBe(200))" },
  python: { pre: 'from otto import pm · pm.request.headers.upsert("X-Id", "42")', post: 'with pm.test("is 200"): pm.expect(pm.response.code).toBe(200)' },
  shell: { pre: 'pm_var_set id 42 · pm_header_set X-Id 42', post: "pm_test 'is 200' [ \"$(pm_response_code)\" = 200 ]" },
  go: { pre: 'import "otto/pm" · pm.Request.Headers.Upsert("X-Id", "42")', post: 'pm.Test("is 200", func() { … }) · pm.Response.Code()' },
  java: { pre: 'Pm.environment.set("id", "42") · Pm.request.headers.upsert(…)', post: 'Pm.test("is 200", () -> …) · Pm.response.code()' },
  rust: { pre: 'mod pm; · pm::request::headers::upsert("X-Id", "42")', post: 'pm::test("is 200", || …) · pm::response::code()' },
};
