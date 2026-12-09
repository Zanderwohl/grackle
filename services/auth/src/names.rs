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

#[cfg(test)]
mod tests {
    use super::*;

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
