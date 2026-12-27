//! Who unlocked this Mac: only a Mac that was unlocked from afar is locked again
//! when the session ends. macOS does not say who did it, and Touch ID or an Apple
//! Watch leave no trace. What is known is when the viewer last sent the password
//! (Return, Enter or a click) and when the person here last did something.
//!
//! The trade-off: locking the Mac under a person who sits at it is worse than
//! leaving it as that person would. So an unlock counts as from afar
//! - for 5 s after the password was sent: a usual login takes about one;
//! - up to 15 s, for slow ones (a company directory), but only in doubt:
//!   screen_host.m drops it when the person here does something within 10 s, as
//!   whoever just used Touch ID does.
//!
//! What stays wrong: Touch ID within 5 s of a password from afar that was refused
//! is taken for the viewer's, and a login slower than 15 s is not locked again.

const SECOND: u64 = 1_000_000_000;
const SURE: u64 = 5 * SECOND;
const SLOW: u64 = 15 * SECOND;

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(i32)]
enum Unlocked {
    Here = 0,
    Afar = 1,
    Doubt = 2,
}

/// `sent`: when the password was last sent from afar, 0 for never. `person`:
/// the last act of the person here. `now`: when the Mac was seen unlocked.
fn who(sent: u64, person: u64, now: u64) -> Unlocked {
    if sent == 0 || person >= sent || now < sent {
        return Unlocked::Here;
    }
    let took = now - sent;
    if took <= SURE {
        Unlocked::Afar
    } else if took <= SLOW {
        Unlocked::Doubt
    } else {
        Unlocked::Here
    }
}

/// Until when a Mac that is still locked may open for the viewer, 0 for not at
/// all. For a session that closes right after the password was sent. Nobody
/// watches the person here any more then, so only the sure time counts.
fn until(sent: u64, person: u64, now: u64) -> u64 {
    if who(sent, person, now) == Unlocked::Afar {
        sent + SURE
    } else {
        0
    }
}

// ---- called by native/screen_host.m, from any thread -----------------------

#[no_mangle]
extern "C" fn otto_unlock_who(sent: u64, person: u64, now: u64) -> i32 {
    who(sent, person, now) as i32
}

#[no_mangle]
extern "C" fn otto_unlock_until(sent: u64, person: u64, now: u64) -> u64 {
    until(sent, person, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1_000 * SECOND;

    #[test]
    fn a_password_from_afar_counts_for_a_short_time() {
        assert_eq!(who(T, 0, T), Unlocked::Afar);
        assert_eq!(who(T, 0, T + SECOND), Unlocked::Afar);
        assert_eq!(who(T, 0, T + 5 * SECOND), Unlocked::Afar);
        assert_eq!(who(T, 0, T + 5 * SECOND + 1), Unlocked::Doubt);
    }

    #[test]
    fn a_slow_login_still_counts_but_not_for_ever() {
        assert_eq!(who(T, 0, T + 9 * SECOND), Unlocked::Doubt);
        assert_eq!(who(T, 0, T + 15 * SECOND), Unlocked::Doubt);
        assert_eq!(who(T, 0, T + 15 * SECOND + 1), Unlocked::Here);
        assert_eq!(who(T, 0, T + 3_600 * SECOND), Unlocked::Here);
    }

    #[test]
    fn without_a_password_from_afar_it_was_the_person_here() {
        // Someone only woke the screen with Space, then a colleague used Touch ID.
        assert_eq!(who(0, 0, T), Unlocked::Here);
        assert_eq!(who(0, 0, 0), Unlocked::Here);
        assert_eq!(who(0, 0, SECOND), Unlocked::Here);
    }

    #[test]
    fn an_act_of_the_person_after_the_password_wins() {
        assert_eq!(who(T, T + 1, T + SECOND), Unlocked::Here);
        assert_eq!(who(T, T, T + SECOND), Unlocked::Here);
        assert_eq!(who(T, T + SECOND, T + 9 * SECOND), Unlocked::Here);
        // An act before it says nothing about this unlock.
        assert_eq!(who(T, T - 1, T + SECOND), Unlocked::Afar);
        assert_eq!(who(T, T - 1, T + 9 * SECOND), Unlocked::Doubt);
    }

    #[test]
    fn a_time_before_the_password_is_not_a_long_one_after_it() {
        assert_eq!(who(T, 0, T - 1), Unlocked::Here);
    }

    #[test]
    fn a_closed_session_waits_only_for_the_sure_time() {
        assert_eq!(until(T, 0, T + SECOND), T + 5 * SECOND);
        assert_eq!(until(T, 0, T + 6 * SECOND), 0);
        assert_eq!(until(T, T + 1, T + SECOND), 0);
        assert_eq!(until(0, 0, T), 0);
    }

    #[test]
    fn the_numbers_are_those_screen_h_names() {
        assert_eq!(otto_unlock_who(T, T + 1, T + SECOND), 0);
        assert_eq!(otto_unlock_who(T, 0, T + SECOND), 1);
        assert_eq!(otto_unlock_who(T, 0, T + 9 * SECOND), 2);
        assert_eq!(otto_unlock_until(T, 0, T), T + 5 * SECOND);
    }
}
