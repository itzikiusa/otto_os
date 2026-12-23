//! JavaScript answers that show the client the text of an error the server did not expect.

use super::eval::SinkObservation;
use super::go_safety::words_of;
use super::polyglot::{is_function_node, PolyEvaluator};
use tree_sitter::Node;

/// Statements before an answer that are searched for its status.
const MAX_STATEMENTS_BEFORE: usize = 4;

/// `500`, `503`, `HttpStatus.INTERNAL_SERVER_ERROR`: the server failed.
fn is_server_failure(status: &str) -> bool {
    let status = status.trim();
    let name = status.rsplit('.').next().unwrap_or(status);
    (status.len() == 3 && status.starts_with('5') && status.bytes().all(|b| b.is_ascii_digit()))
        || matches!(
            name,
            "INTERNAL_SERVER_ERROR"
                | "InternalServerError"
                | "BAD_GATEWAY"
                | "BadGateway"
                | "SERVICE_UNAVAILABLE"
                | "ServiceUnavailable"
        )
}

/// The value after one of `names` in `code` is a status of a failed server.
fn failure_after(code: &str, names: &[&str]) -> bool {
    names.iter().any(|name| {
        code.match_indices(name).any(|(at, _)| {
            code[at + name.len()..]
                .split([')', ',', '}', ';', '\n'])
                .next()
                .is_some_and(is_server_failure)
        })
    })
}

/// `res.status(500)`, `reply.code(503)`, `res.writeHead(500)`
fn sets_failure(code: &str) -> bool {
    failure_after(code, &["status(", "code(", "writeHead("])
}

/// `{ status: 500, message }`
fn says_failure(answer: &str) -> bool {
    failure_after(answer, &["status:", "statusCode:", "code:"])
}

/// A helper that sends what it is given, such as `sendJson`, and not one that handles an error.
fn names_answer(callee: &str) -> bool {
    let name = callee.rsplit('.').next().unwrap_or(callee);
    words_of(name).iter().any(|word| {
        matches!(
            word.as_str(),
            "send" | "json" | "respond" | "response" | "reply"
        )
    })
}

fn is_response(name: &str) -> bool {
    matches!(name, "res" | "response" | "resp" | "reply")
}

/// `text` holds the message or the stack of `error`, or the error as text.
fn shows_text_of(text: &str, error: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.');
    text.match_indices(error).any(|(at, _)| {
        let before = &text[..at];
        let after = &text[at + error.len()..];
        let part = after.trim_start_matches(['?', '!']);
        let field = [".message", ".stack", ".toString()"].iter().any(|field| {
            part.strip_prefix(field)
                .is_some_and(|rest| !rest.starts_with(|c: char| word(c) && c != '.'))
        });
        let printed = (before.ends_with("String(") && after.starts_with(')'))
            || (before.ends_with("${") && after.starts_with('}'));
        !before.ends_with(word) && (field || printed)
    })
}

/// `text` holds all of what another service answered: `error.response?.data`, not a field of it.
fn shows_answer_of(text: &str, error: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    text.match_indices(error).any(|(at, _)| {
        let marks = ['?', '!'];
        let rest = text[at + error.len()..]
            .trim_start_matches(marks)
            .strip_prefix(".response")
            .and_then(|rest| rest.trim_start_matches(marks).strip_prefix(".data"));
        !text[..at].ends_with(|c: char| word(c) || c == '.')
            && rest.is_some_and(|rest| {
                !rest.starts_with(|c: char| word(c) || matches!(c, '.' | '[' | '!'))
                    && !rest.starts_with("?.")
            })
    })
}

/// `name` of the line `const name = error as AxiosError`.
fn other_name<'t>(line: &'t str, errors: &[&str]) -> Option<&'t str> {
    let (name, value) = line.trim().strip_prefix("const ")?.split_once('=')?;
    let value = value.trim().trim_end_matches(';');
    let value = value.split_once(" as ").map_or(value, |(value, _)| value);
    let name = name.split(':').next().unwrap_or(name).trim();
    (!name.is_empty() && errors.contains(&value.trim())).then_some(name)
}

/// Details for developers only.
fn is_for_developers(condition: &str) -> bool {
    let lower = condition.to_ascii_lowercase();
    ["node_env", "production", "isdev", "develop", "debug"]
        .iter()
        .any(|sign| lower.contains(sign))
}

/// The condition tells expected errors apart, or shows details to developers only.
fn is_deliberate(condition: &str) -> bool {
    let lower = condition.to_ascii_lowercase();
    is_for_developers(condition)
        || ["instanceof", ".code", ".name", ".status", ".expose"]
            .iter()
            .any(|sign| lower.contains(sign))
}

impl<'a> PolyEvaluator<'a> {
    /// `catch (err) { res.status(500).json({ error: err.message }) }`. The text of such an error
    /// can name files, hosts and queries.
    pub(super) fn check_js_error_answer(&mut self, call: Node<'a>, callee: &str, method: &str) {
        let args = self.raw_arg_texts(call.child_by_field_name("arguments"));
        let callee: String = callee.chars().filter(|c| !c.is_whitespace()).collect();
        let root = callee.split(['.', '(']).next().unwrap_or("");
        let second = args.get(1).copied().unwrap_or("");
        let direct = is_response(root)
            && (callee.ends_with(".internalServerError")
                || matches!(method, "json" | "jsonp" | "send" | "end")
                    && (sets_failure(&callee)
                        || args.iter().any(|arg| says_failure(arg))
                        || self.failed_before(call, root)));
        // `Response.json({ … }, { status: 500 })`, `new Response(text, { status: 500 })`
        let web = (method == "json" && matches!(root, "Response" | "NextResponse" | "json")
            || matches!(callee.as_str(), "Response" | "NextResponse"))
            && says_failure(second);
        // Hono: `c.json({ … }, 500)`
        let context = matches!(root, "c" | "ctx" | "context")
            && matches!(method, "json" | "text")
            && is_server_failure(second);
        // Nest: `throw new InternalServerErrorException(err)`
        let thrown = call.kind() == "new_expression"
            && (callee.ends_with("InternalServerErrorException")
                || callee.ends_with("HttpException") && is_server_failure(second));
        // `sendError(res, err.message, 500)`
        let helper = args.iter().any(|arg| is_response(arg))
            && args.iter().any(|arg| is_server_failure(arg))
            && !callee.to_ascii_lowercase().contains("log");
        if (is_response(root) || matches!(root, "Response" | "NextResponse"))
            && matches!(method, "json" | "jsonp" | "send" | "end")
        {
            self.check_js_passed_answer(call, &args);
        }
        let sends = direct || web || context || thrown;
        if !(sends || helper) || args.iter().any(|arg| is_deliberate(arg)) {
            return;
        }
        let errors = self.caught_js_errors(call);
        let told = errors
            .iter()
            .any(|error| args.iter().any(|arg| shows_text_of(arg, error)));
        let shown = told
            || (sends || names_answer(&callee))
                && call.child_by_field_name("arguments").is_some_and(|list| {
                    list.named_children(&mut list.walk())
                        .any(|value| errors.iter().any(|error| self.is_whole_error(value, error)))
                });
        if shown {
            let line = self.line_of(call);
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-209",
                rule_id: "otto.verifier.js.error-details-in-response",
                message: "The response shows the details of an internal error to the client.",
            });
        }
    }

    /// `value` is the error itself or an object that holds it, as in `{ error: err }`. Database and
    /// file errors then show their query, host or path.
    fn is_whole_error(&self, value: Node<'a>, error: &str) -> bool {
        match value.kind() {
            "identifier" | "shorthand_property_identifier" => self.text(value) == error,
            "parenthesized_expression" | "as_expression" | "non_null_expression" => value
                .named_child(0)
                .is_some_and(|inner| self.is_whole_error(inner, error)),
            "object" => value
                .named_children(&mut value.walk())
                .any(|field| self.is_whole_error(field, error)),
            // Nest keeps the cause for its log.
            "pair" => {
                let field = |name: &str| value.child_by_field_name(name);
                field("key").is_some_and(|key| self.text(key) != "cause")
                    && field("value").is_some_and(|inner| self.is_whole_error(inner, error))
            }
            _ => false,
        }
    }

    /// `res.status(500); return res.json(…)`: a statement just before `call` sets the status.
    fn failed_before(&self, call: Node<'a>, response: &str) -> bool {
        let mut statement = call;
        while let Some(outer) = statement.parent() {
            if matches!(outer.kind(), "statement_block" | "program" | "switch_case") {
                break;
            }
            if is_function_node(outer.kind()) {
                return false;
            }
            statement = outer;
        }
        let mut before = statement.prev_named_sibling();
        for _ in 0..MAX_STATEMENTS_BEFORE {
            let Some(node) = before else {
                return false;
            };
            if let Some(rest) = self.text(node).strip_prefix(response) {
                let rest: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
                if rest.starts_with(".status(")
                    || rest.starts_with(".code(")
                    || rest.starts_with(".writeHead(")
                {
                    return sets_failure(&rest);
                }
                if rest.starts_with(".statusCode=") {
                    return failure_after(&rest, &[".statusCode="]);
                }
            }
            before = node.prev_named_sibling();
        }
        false
    }

    /// `catch (err) { res.status(400).json({ details: err.response?.data }) }`: what the other
    /// service says about its own error was meant for this server.
    fn check_js_passed_answer(&mut self, call: Node<'a>, args: &[&str]) {
        let passes = args
            .iter()
            .any(|arg| arg.contains(".response") && !is_for_developers(arg));
        if !passes {
            return;
        }
        let mut errors = self.caught_js_errors(call);
        let renamed: Vec<&'a str> = self
            .fn_text
            .lines()
            .filter_map(|line| other_name(line, &errors))
            .collect();
        errors.extend(renamed);
        let shown = errors
            .iter()
            .any(|error| args.iter().any(|arg| shows_answer_of(arg, error)));
        if shown {
            let line = self.line_of(call);
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-209",
                rule_id: "otto.verifier.js.upstream-error-in-response",
                message: "The response passes on everything another service answered with its error, which can name internal hosts, accounts and settings.",
            });
        }
    }

    /// The errors that `node` handles: of `catch (err)`, and of callbacks such as `(err, data) => …`.
    /// Empty when a condition around `node` tells which error it is.
    fn caught_js_errors(&self, node: Node<'a>) -> Vec<&'a str> {
        let mut errors = Vec::new();
        let mut inner = node;
        while let Some(outer) = inner.parent() {
            let tested = match outer.kind() {
                "if_statement" | "ternary_expression" => outer
                    .child_by_field_name("condition")
                    .filter(|condition| *condition != inner),
                _ => None,
            };
            // Express always passes `next`: `next ? next(err) : res.status(500).json(err)`
            let has_next = tested.is_some_and(|condition| {
                self.text(condition).trim_matches(['(', ')', ' ']) == "next"
            });
            if has_next || tested.is_some_and(|condition| is_deliberate(self.text(condition))) {
                return Vec::new();
            }
            if outer.kind() == "catch_clause" {
                errors.extend(
                    outer
                        .child_by_field_name("parameter")
                        .map(|name| self.text(name)),
                );
            } else if is_function_node(outer.kind()) {
                let first = outer.child_by_field_name("parameter").or_else(|| {
                    let first = outer.child_by_field_name("parameters")?.named_child(0)?;
                    Some(first.child_by_field_name("pattern").unwrap_or(first))
                });
                let name = first.map_or("", |name| self.text(name));
                if matches!(name, "err" | "error" | "e" | "ex") {
                    errors.push(name);
                }
            }
            inner = outer;
        }
        errors
    }
}

#[cfg(test)]
mod tests {
    use super::super::polyglot::{analyze_poly_source, PolyLang};

    /// Lines that show an error, for a file with these lines.
    fn hits(lines: &[&str]) -> Vec<u64> {
        let source = lines.join("\n");
        let mut found: Vec<u64> = analyze_poly_source(PolyLang::TypeScript, &source, None, false)
            .expect("parse")
            .iter()
            .flat_map(|(_, analysis)| &analysis.detected_sinks)
            .filter(|sink| sink.cwe == "CWE-209")
            .map(|sink| sink.line)
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    #[test]
    fn answers_with_the_text_of_an_unexpected_error() {
        let app = [
            "app.get('/a', async (req, res) => {",
            "  try {",
            "    res.json(await load());",
            "  } catch (err) {",
            "    if (a) return res.status(500).json({ error: err.message });",
            "    if (b) return res.writeHead(500).end(err.stack);",
            "    if (c) return sendError(req, res, err.message, 500);",
            "    if (d) return res.status(500).send(`failed: ${err}`);",
            "    if (f) return res.status(500).json({ error: 'failed' });",
            "    if (g) return res.status(400).json({ error: err.message });",
            "    if (h) return res.status(500).json({ id: err.messageId });",
            "    if (i) return logError(res, err.message, 500);",
            "    res.status(500).json({ error: text(err) });",
            "  }",
            "});",
            "app.use((err, req, res, next) => {",
            "  res.status(500).send(err.message);",
            "});",
            "export async function GET() {",
            "  try {",
            "    return NextResponse.json(await load());",
            "  } catch (e) {",
            "    if (a) return NextResponse.json({ error: e.message });",
            "    return NextResponse.json({ error: e.message }, { status: 500 });",
            "  }",
            "}",
        ];
        assert_eq!(hits(&app), [5, 6, 7, 8, 17, 24]);
    }

    #[test]
    fn a_status_by_name_or_set_before_the_answer() {
        let app = [
            "app.get('/a', async (request, response, next) => {",
            "  try {",
            "    response.json(await load());",
            "  } catch (e) {",
            "    if (a) return response.status(INTERNAL_SERVER_ERROR).json({ message: e.message });",
            "    if (b) return response.json({ error: { status: HttpStatus.INTERNAL_SERVER_ERROR, message: e.message } });",
            "    if (c) return response.status(NOT_FOUND).json({ message: e.message });",
            "    if (d) return response.json({ status: 404, message: e.message });",
            "    response.status(INTERNAL_SERVER_ERROR);",
            "    return response.json({ success: false, message: e.message });",
            "  }",
            "});",
            "app.get('/b', async (request, response, next) => {",
            "  try {",
            "    response.json(await load());",
            "  } catch (e) {",
            "    if (a) {",
            "      response.statusCode = 500;",
            "      response.end(e.message);",
            "      return;",
            "    }",
            "    response.status(500);",
            "    response.status(400);",
            "    response.json({ message: e.message });",
            "  }",
            "});",
        ];
        assert_eq!(hits(&app), [5, 6, 10, 19]);
    }

    #[test]
    fn the_whole_error_object() {
        let app = [
            "app.get('/a', async (req, res, next) => {",
            "  try {",
            "    res.json(await load());",
            "  } catch (err) {",
            "    if (a) return res.status(500).json(err);",
            "    if (b) return res.status(500).send({ ok: false, error: err });",
            "    if (c) return helpers.formatApiResponse(500, res, err);",
            "    if (d) return res.status(500).json({ error: publicText(err) });",
            "    if (f) return handleError(500, res, err);",
            "    if (g) return next ? next(err) : res.status(500).json(err);",
            "    if (h) return res.status(400).json(err);",
            "    return res.status(500).json({ err: 'failed' });",
            "  }",
            "});",
        ];
        assert_eq!(hits(&app), [5, 6, 7]);
    }

    #[test]
    fn answers_of_other_frameworks() {
        let app = [
            "class Plugins {",
            "  async list() {",
            "    try {",
            "      return await this.load();",
            "    } catch (error) {",
            "      if (a) throw new InternalServerErrorException(error);",
            "      if (b) throw new HttpException(error.message, HttpStatus.INTERNAL_SERVER_ERROR);",
            "      if (c) throw new HttpException('No answer', HttpStatus.BAD_GATEWAY, { cause: error });",
            "      if (d) throw new HttpException(error.message, 400);",
            "      throw new InternalServerErrorException('Failed');",
            "    }",
            "  }",
            "}",
            "routes.get('/a', async (c) => {",
            "  try {",
            "    return c.json(await load());",
            "  } catch (e) {",
            "    if (a) return c.json({ error: e.message }, 500);",
            "    if (b) return new Response(e.message, { status: 500 });",
            "    if (d) return c.json({ error: e.message }, 404);",
            "    return c.json({ error: 'failed' }, 500);",
            "  }",
            "});",
            "fastify.get('/b', async (req, reply) => {",
            "  try {",
            "    return await load();",
            "  } catch (err) {",
            "    if (a) return reply.internalServerError(err.message);",
            "    return reply.internalServerError('failed');",
            "  }",
            "});",
        ];
        assert_eq!(hits(&app), [6, 7, 18, 19, 28]);
    }

    #[test]
    fn the_answer_of_another_service_is_not_for_the_client() {
        let app = [
            "app.post('/token', async (req, res) => {",
            "  try {",
            "    res.json(await load());",
            "  } catch (error) {",
            "    if (axios.isAxiosError(error)) {",
            "      const failed = error as AxiosError;",
            "      return res.status(400).json({ details: failed.response?.data });",
            "    }",
            "    if (a) return res.status(error.response.status).send(error.response.data);",
            "    if (b) return res.status(400).json({ error: error.response?.data?.message });",
            "    if (c) return res.status(400).json({ error: other.response?.data });",
            "    if (isDev) return res.status(400).json({ error: error.response?.data });",
            "    if (d) return res.status(400).json({ error: error.response.dataset });",
            "    log.warn({ details: error.response?.data });",
            "    res.status(400).json({ error: 'failed' });",
            "  }",
            "});",
            "app.get('/list', async (req, res) => {",
            "  const answer = await client.get(LIST);",
            "  res.json({ list: answer.response.data });",
            "});",
        ];
        assert_eq!(hits(&app), [7, 9]);
    }

    #[test]
    fn expected_errors_and_development_details_are_fine() {
        let app = [
            "app.use((err, req, res, next) => {",
            "  if (err instanceof UserError) {",
            "    return res.status(503).json({ error: err.message });",
            "  }",
            "  if (process.env.NODE_ENV !== 'production') {",
            "    return res.status(500).send(err.stack);",
            "  }",
            "  res.status(500).json({ error: isDev ? err.message : 'failed' });",
            "  res.status(500).json({ error: other.message });",
            "  if (err) {",
            "    res.status(500).json({ error: err.message });",
            "  }",
            "});",
        ];
        assert_eq!(hits(&app), [11]);
    }
}
