//! Username rules ([documentation/auth.md](../../../documentation/auth.md), "Usernames"). One
//! function decides, for the live check and the insert alike; the unique index on `name_key` is
//! what settles a race.

pub const SHORTEST: usize = 3;
/// The game's `NAME_LIMIT`.
pub const LONGEST: usize = 24;

/// Name keys nobody may take, whatever the deployment adds.
pub const RESERVED: &[&str] = &["admin", "administrator", "grackle", "host", "mod", "moderator", "operator", "server", "system"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    TooShort,
    TooLong,
    Character,
    Spaces,
    At,
    Reserved,
    /// A Playtest name breaks [`playtest`]'s narrower rule.
    Playtest,
}

impl Problem {
    pub fn text(self) -> &'static str {
        match self {
            Problem::TooShort => "At least 3 characters",
            Problem::TooLong => "At most 24 characters",
            Problem::Character => "Letters, digits, spaces and ASCII symbols only",
            Problem::Spaces => "No space at either end, and no two in a row",
            Problem::At => "Cannot start with @",
            Problem::Reserved => "Not available",
            Problem::Playtest => "Lowercase letters, digits and underscores, starting with a letter",
        }
    }
}

/// What two names that are one name share: ASCII letters lowercased, as the game's
/// `live_config::same_name` compares them (it also trims, which [`check`] makes unneeded).
pub fn key(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// `extra` is the deployment's reserved keys, already passed through [`key`].
pub fn check(name: &str, extra: &[String]) -> Result<(), Problem> {
    if !name.chars().all(|c| (' '..='~').contains(&c)) {
        return Err(Problem::Character);
    }
    // Printable ASCII, so bytes are characters.
    if name.len() < SHORTEST {
        return Err(Problem::TooShort);
    }
    if name.len() > LONGEST {
        return Err(Problem::TooLong);
    }
    if name.starts_with(' ') || name.ends_with(' ') || name.contains("  ") {
        return Err(Problem::Spaces);
    }
    if name.starts_with('@') {
        return Err(Problem::At);
    }
    let key = key(name);
    if RESERVED.contains(&key.as_str()) || extra.contains(&key) {
        return Err(Problem::Reserved);
    }
    Ok(())
}

/// A Playtest name: lowercase ASCII letters, digits and underscores, starting with a letter, and
/// within [`check`]'s length and reserved names. It is also the Playtest identity's subject.
pub fn playtest(name: &str, extra: &[String]) -> Result<(), Problem> {
    let mut chars = name.chars();
    let starts_with_a_letter = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    if !starts_with_a_letter || !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
        return Err(if name.is_empty() { Problem::TooShort } else { Problem::Playtest });
    }
    check(name, extra)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playtest_names_are_lowercase_words() {
        for name in ["ada", "qa_tester_2", "b__"] {
            assert_eq!(playtest(name, &[]), Ok(()), "{name}");
        }
        for name in ["Ada", "2fast", "_ada", "ada lovelace", "ada-l", "adé"] {
            assert_eq!(playtest(name, &[]), Err(Problem::Playtest), "{name}");
        }
        assert_eq!(playtest("ab", &[]), Err(Problem::TooShort));
        assert_eq!(playtest("admin", &[]), Err(Problem::Reserved));
        assert_eq!(playtest(&"a".repeat(25), &[]), Err(Problem::TooLong));
    }

    #[test]
    fn printable_ascii_names_pass() {
        for name in ["Ada", "x_X-x", "Mr. Grackle", "[RED] Pyro!", "a~b", "abc", "123456789012345678901234"] {
            assert_eq!(check(name, &[]), Ok(()), "{name}");
        }
    }

    #[test]
    fn each_rule_has_its_problem() {
        assert_eq!(check("ab", &[]), Err(Problem::TooShort));
        assert_eq!(check(&"a".repeat(25), &[]), Err(Problem::TooLong));
        assert_eq!(check("Adä", &[]), Err(Problem::Character));
        assert_eq!(check("Ada\t", &[]), Err(Problem::Character));
        assert_eq!(check(" Ada", &[]), Err(Problem::Spaces));
        assert_eq!(check("Ada ", &[]), Err(Problem::Spaces));
        assert_eq!(check("A  da", &[]), Err(Problem::Spaces));
        assert_eq!(check("@all", &[]), Err(Problem::At));
        assert_eq!(check("Admin", &[]), Err(Problem::Reserved));
        assert_eq!(check("Pikaia", &["pikaia".to_string()]), Err(Problem::Reserved));
    }

    #[test]
    fn names_that_differ_by_case_share_a_key() {
        assert_eq!(key("Ada Lovelace"), key("ADA lovelace"));
        assert_ne!(key("Ada"), key("Ada."));
    }
}
