//! What the engines assume where they can't follow the code any further.

use super::*;

/// True when a `break` or `continue` in this `if` leaves the current round of a loop, so nothing
/// after the `if` sees that branch. The loop itself joins what the branch left behind.
pub(crate) fn skips_the_round(branch: Node<'_>) -> bool {
    let mut cur = branch;
    while let Some(parent) = cur.parent() {
        match parent.kind() {
            "for_statement"
            | "enhanced_for_statement"
            | "foreach_statement"
            | "for_in_statement"
            | "for_range_loop"
            | "while_statement"
            | "do_statement" => {
                return true;
            }
            "block" | "statement_block" | "compound_statement" | "statement_list"
            | "if_statement" | "else_clause" | "elif_clause" => cur = parent,
            _ => return false,
        }
    }
    false
}

/// What the result of a function nobody read is not reported for.
pub(crate) const GUESSED: u32 = CWE_MASK_XSS | CWE_MASK_TRUST | CWE_MASK_REDIRECT;

/// Input that went through a function nobody read.
pub(crate) fn is_guess(value: &AbstractValue) -> bool {
    let kinds = CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF;
    matches!(value, AbstractValue::Sanitized(m) if m & kinds == GUESSED)
}

/// Input nobody checked, also after a call nobody read.
pub(crate) fn carries_input(value: &AbstractValue) -> bool {
    value.is_unprotected() || is_guess(value)
}
