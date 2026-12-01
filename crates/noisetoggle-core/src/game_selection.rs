//! Pure port of `TrayAppContext.FindActiveGameRule` (NoiseToggle v0.1.19).
//!
//! No process enumeration or other IO happens here: callers supply the process
//! names in the order `Process.GetProcesses()` yielded them.

use noisetoggle_config::{GameRule, ordinal_ignore_case_eq};

/// An invalid rule list produced duplicate extension-stripped lookup keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGameRule {
    pub process_name: String,
}

impl std::fmt::Display for DuplicateGameRule {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "An item with the same key has already been added. Key: {}",
            self.process_name
        )
    }
}

impl std::error::Error for DuplicateGameRule {}

/// `Path.GetFileNameWithoutExtension` restricted to what process names need.
fn file_stem(name: &str) -> &str {
    let base = match name.rfind(['/', '\\']) {
        Some(i) => &name[i + 1..],
        None => name,
    };
    match base.rfind('.') {
        Some(i) => &base[..i],
        None => base,
    }
}

/// Returns the first configured rule whose extension-stripped process name
/// matches a process name, comparing ordinal-ignore-case, while visiting the
/// supplied process names in their original enumeration order.
///
/// Duplicate keys fail before process enumeration, as in the original dictionary construction.
pub fn find_active_game_rule<'a, I, S>(
    rules: &'a [GameRule],
    processes: I,
) -> Result<Option<&'a GameRule>, DuplicateGameRule>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut keys: Vec<(&str, &'a GameRule)> = Vec::with_capacity(rules.len());
    for rule in rules {
        let key = file_stem(rule.process_name.as_str());
        if keys
            .iter()
            .any(|(existing, _)| ordinal_ignore_case_eq(existing, key))
        {
            return Err(DuplicateGameRule {
                process_name: key.to_owned(),
            });
        }
        keys.push((key, rule));
    }

    for process in processes {
        let name = process.as_ref();
        for (key, rule) in &keys {
            if ordinal_ignore_case_eq(key, name) {
                return Ok(Some(rule));
            }
        }
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(process_name: &str) -> GameRule {
        GameRule {
            process_name: process_name.to_string(),
            ..Default::default()
        }
    }

    fn name(r: &GameRule) -> &str {
        r.process_name.as_str()
    }

    #[test]
    fn file_stem_matches_windows_semantics() {
        assert_eq!(file_stem("game.exe"), "game");
        assert_eq!(file_stem("game"), "game");
        assert_eq!(file_stem("dir/game.exe"), "game");
        assert_eq!(file_stem("dir\\game.exe"), "game");
        assert_eq!(file_stem("game.tar.gz"), "game.tar");
        assert_eq!(file_stem(""), "");
    }

    #[test]
    fn matches_regardless_of_case_and_extension() {
        let rules = [rule("Game.EXE")];
        assert_eq!(
            name(find_active_game_rule(&rules, ["GAME"]).unwrap().unwrap()),
            "Game.EXE"
        );
        assert_eq!(
            name(
                find_active_game_rule(&rules, ["other", "game"])
                    .unwrap()
                    .unwrap()
            ),
            "Game.EXE"
        );
        assert!(
            find_active_game_rule(&rules, ["game2", "gam"])
                .unwrap()
                .is_none()
        );
        assert!(
            find_active_game_rule(&rules, std::iter::empty::<&str>())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn first_process_in_enumeration_order_wins() {
        let rules = [rule("alpha.exe"), rule("beta.exe")];
        let first = find_active_game_rule(&rules, ["beta", "alpha"])
            .unwrap()
            .unwrap();
        assert_eq!(name(first), "beta.exe");
        let second = find_active_game_rule(&rules, ["alpha", "beta"])
            .unwrap()
            .unwrap();
        assert_eq!(name(second), "alpha.exe");
    }

    #[test]
    fn rejects_duplicate_keys_before_matching_processes() {
        let rules = [rule("dup.exe"), rule("DUP.exe"), rule("dup")];
        let error = find_active_game_rule(&rules, ["Dup"]).unwrap_err();
        assert_eq!(error.process_name, "DUP");
    }

    #[test]
    fn rule_order_does_not_leak_across_processes() {
        let rules = [rule("one.exe"), rule("two.exe")];
        let hit = find_active_game_rule(&rules, ["none", "two", "one"])
            .unwrap()
            .unwrap();
        assert_eq!(name(hit), "two.exe");
    }
}
