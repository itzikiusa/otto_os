//! A command line as the shell would read it, for the fixed check in
//! [`crate::command_rules`]. It understands plain words, quotes, pipes, lists and
//! redirections only. Whatever would make the shell compute something (a
//! variable, a substitution, a loop, a here-document…) is an error, never a
//! guess.

/// How a command is joined to the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Join {
    /// The first command.
    Start,
    And,
    Or,
    /// `;` or a new line.
    Then,
    Pipe,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Word {
    pub text: String,
    /// It has an unquoted `*`, `?` or `[`: the shell replaces it by file names.
    pub glob: bool,
    /// It has a character some shells or options give a meaning (`^`, `~`,
    /// `#`), or mixes quoted and unquoted wildcards.
    pub odd: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flow {
    Read,
    Truncate,
    Append,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Piece {
    pub join: Join,
    pub words: Vec<Word>,
    pub files: Vec<(Flow, Word)>,
}

impl Piece {
    fn new(join: Join) -> Self {
        Self {
            join,
            words: Vec::new(),
            files: Vec::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.words.is_empty() && self.files.is_empty()
    }
}

#[derive(Default)]
struct Open {
    word: Word,
    /// A word is being read (it may still be empty: `""`).
    started: bool,
    quoted: bool,
    quoted_wildcard: bool,
}

/// Split `command`; the error says, for the agent that wrote it, what cannot be
/// read for certain.
pub(crate) fn split(command: &str) -> Result<Vec<Piece>, &'static str> {
    const VARIABLE: &str = "a variable or a command substitution";
    let chars: Vec<char> = command.trim().chars().collect();
    let mut pieces = Vec::new();
    let mut piece = Piece::new(Join::Start);
    let mut open = Open::default();
    // A redirection waits for its file.
    let mut target: Option<Flow> = None;
    let mut i = 0;
    let at = |i: usize| chars.get(i).copied();
    macro_rules! end_word {
        () => {
            if open.started {
                let mut o = std::mem::take(&mut open);
                o.word.odd |= o.word.glob && o.quoted_wildcard;
                match target.take() {
                    Some(flow) => piece.files.push((flow, o.word)),
                    None => piece.words.push(o.word),
                }
            }
        };
    }
    macro_rules! end_piece {
        ($join:expr) => {{
            end_word!();
            if target.is_some() || piece.is_empty() {
                return Err("an incomplete command");
            }
            pieces.push(std::mem::replace(&mut piece, Piece::new($join)));
        }};
    }
    while let Some(c) = at(i) {
        i += 1;
        match c {
            ' ' | '\t' => end_word!(),
            '\n' => {
                end_word!();
                // A line may end after an operator, and may be empty.
                if target.is_some() {
                    return Err("an incomplete command");
                }
                if !piece.is_empty() {
                    end_piece!(Join::Then);
                }
            }
            c if c.is_control() || (c.is_whitespace() && !c.is_ascii()) => {
                return Err("an unusual blank or control character");
            }
            '\'' => {
                open.started = true;
                open.quoted = true;
                loop {
                    match at(i) {
                        Some('\'') => break,
                        Some(c) => {
                            open.quoted_wildcard |= matches!(c, '*' | '?' | '[');
                            open.word.text.push(c);
                        }
                        None => return Err("a quote that is not closed"),
                    }
                    i += 1;
                }
                i += 1;
            }
            '"' => {
                open.started = true;
                open.quoted = true;
                loop {
                    match at(i) {
                        Some('"') => break,
                        Some('$' | '`') => return Err(VARIABLE),
                        Some('\\') => {
                            i += 1;
                            match at(i) {
                                Some(c @ ('"' | '\\' | '$' | '`')) => open.word.text.push(c),
                                Some(c) if c != '\n' => {
                                    open.word.text.push('\\');
                                    open.word.text.push(c);
                                }
                                _ => return Err("a line continued with a backslash"),
                            }
                        }
                        Some(c) => {
                            open.quoted_wildcard |= matches!(c, '*' | '?' | '[');
                            open.word.text.push(c);
                        }
                        None => return Err("a quote that is not closed"),
                    }
                    i += 1;
                }
                i += 1;
            }
            '\\' => {
                let Some(c) = at(i).filter(|c| *c != '\n') else {
                    return Err("a line continued with a backslash");
                };
                i += 1;
                open.started = true;
                open.quoted = true;
                open.quoted_wildcard |= matches!(c, '*' | '?' | '[');
                open.word.text.push(c);
            }
            '$' | '`' => return Err(VARIABLE),
            '(' | ')' | '{' | '}' => return Err("a group, a function or a brace expansion"),
            '~' if !open.started || open.word.text.ends_with(['=', ':']) => {
                return Err("the ~ shorthand");
            }
            '#' if !open.started => return Err("a comment"),
            '=' if !open.started => return Err("a word that starts with ="),
            '&' => match at(i) {
                Some('&') => {
                    i += 1;
                    end_piece!(Join::And);
                }
                Some('>') => {
                    i += 1;
                    end_word!();
                    let append = at(i) == Some('>');
                    i += usize::from(append);
                    if target.is_some() || matches!(at(i), Some('&' | '|' | '!' | '(')) {
                        return Err("an unusual redirection");
                    }
                    target = Some(if append { Flow::Append } else { Flow::Truncate });
                }
                _ => return Err("a command in the background"),
            },
            '|' => match at(i) {
                Some('|') => {
                    i += 1;
                    end_piece!(Join::Or);
                }
                Some('&') => return Err("an unusual pipe"),
                _ => end_piece!(Join::Pipe),
            },
            ';' => {
                if matches!(at(i), Some(';' | '&' | '|')) {
                    return Err("an unusual separator");
                }
                end_piece!(Join::Then);
            }
            '>' | '<' => {
                // `2>file`: the digits belong to the redirection.
                if open.started
                    && !open.quoted
                    && open.word.text.chars().all(|c| c.is_ascii_digit())
                {
                    open = Open::default();
                }
                end_word!();
                if target.is_some() {
                    return Err("an unusual redirection");
                }
                let flow = match (c, at(i)) {
                    ('>', Some('>')) => {
                        i += 1;
                        Flow::Append
                    }
                    ('>', Some('|')) => {
                        i += 1;
                        Flow::Truncate
                    }
                    ('>', Some('&')) => {
                        // Only `2>&1` and the like: no file is touched.
                        let digits = chars[i + 1..]
                            .iter()
                            .take_while(|c| c.is_ascii_digit())
                            .count();
                        let after = at(i + 1 + digits);
                        let ends = after.is_none_or(|c| {
                            c.is_ascii_whitespace() || matches!(c, ';' | '|' | '&' | '>' | '<')
                        });
                        if digits == 0 || !ends {
                            return Err("an unusual redirection");
                        }
                        i += 1 + digits;
                        continue;
                    }
                    ('<', Some('<')) => return Err("a here-document"),
                    (_, Some('(' | '!' | '&' | '>' | '<')) => {
                        return Err("an unusual redirection");
                    }
                    ('<', _) => Flow::Read,
                    _ => Flow::Truncate,
                };
                if matches!(at(i), Some('&' | '|' | '!' | '(' | '>')) {
                    return Err("an unusual redirection");
                }
                target = Some(flow);
            }
            c => {
                open.started = true;
                open.word.glob |= matches!(c, '*' | '?' | '[');
                open.word.odd |= matches!(c, '^' | '~' | '#');
                open.word.text.push(c);
            }
        }
    }
    end_word!();
    if target.is_some() || (piece.is_empty() && piece.join != Join::Then) {
        return Err("an incomplete command");
    }
    if !piece.is_empty() {
        pieces.push(piece);
    }
    Ok(pieces)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(command: &str) -> Vec<Vec<String>> {
        (split(command).unwrap().into_iter())
            .map(|p| p.words.into_iter().map(|w| w.text).collect())
            .collect()
    }

    #[test]
    fn plain_commands_are_split_like_a_shell_does() {
        assert_eq!(
            words("rm -rf '/a b/c' \"d e\""),
            [["rm", "-rf", "/a b/c", "d e"]]
        );
        assert_eq!(words(r"rm a\ b"), [["rm", "a b"]]);
        assert_eq!(words("rm ''"), [["rm", ""]]);
        assert_eq!(
            words("ls a; ls b\nls c\n"),
            [["ls", "a"], ["ls", "b"], ["ls", "c"]]
        );
        let joins: Vec<_> = (split("a && b || c | d; e").unwrap().iter())
            .map(|p| p.join)
            .collect();
        use Join::*;
        assert_eq!(joins, [Start, And, Or, Pipe, Then]);
    }

    #[test]
    fn redirections_name_their_files() {
        let p = split("grep x f 2>/dev/null >out 2>&1").unwrap().remove(0);
        assert_eq!(p.words.len(), 3);
        let files: Vec<_> = (p.files.iter())
            .map(|(f, w)| (*f, w.text.as_str()))
            .collect();
        assert_eq!(
            files,
            [(Flow::Truncate, "/dev/null"), (Flow::Truncate, "out")]
        );
        let p = split("echo a2>>log").unwrap().remove(0);
        assert_eq!(
            p.words[1].text, "a2",
            "only a word of digits is a descriptor"
        );
        assert_eq!(p.files[0].0, Flow::Append);
        assert_eq!(split("echo a &>all").unwrap()[0].files[0].0, Flow::Truncate);
    }

    #[test]
    fn wildcards_count_only_outside_quotes() {
        let p = split("rm a* 'b*' c\\* 'd*'*").unwrap().remove(0);
        let flags: Vec<_> = p.words[1..].iter().map(|w| (w.glob, w.odd)).collect();
        assert_eq!(
            flags,
            [(true, false), (false, false), (false, false), (true, true)]
        );
    }

    #[test]
    fn what_the_shell_would_compute_is_never_guessed() {
        for command in [
            "rm -rf $X/*",
            "rm -rf \"$X\"/*",
            "rm -rf ${X}",
            "rm $(cat list)",
            "rm `cat list`",
            "rm \"`cat list`\"",
            "rm -rf ~/x",
            "rm --path=~/x",
            "rm {a,b}",
            "(rm a)",
            "f() { rm a; }",
            "rm a &",
            "cat <<EOF\nrm\nEOF",
            "cat <<< x",
            "cat <(ls)",
            "ls >&file",
            "rm 'a",
            "rm a \\\n b",
            "rm a\u{a0}b",
            "rm a\rb",
            "ls &&",
            "| ls",
            "ls >",
            "=rm a",
            "ls # rm",
            "ls ;; ls",
        ] {
            assert!(split(command).is_err(), "{command}");
        }
    }
}
