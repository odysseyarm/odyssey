//! The published list of games, `games.json`.

use semver::Version;

/// A game in the published list, narrowed to what this computer can use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub version: Version,
    /// The build for this computer, or `None` if the game has none.
    pub build: Option<Build>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct Build {
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[cfg(any(feature = "games-download", test))]
mod parse {
    use std::collections::HashMap;

    use semver::Version;
    use serde::Deserialize;
    use serde_json::Value;

    use super::super::archive::valid_id;
    use super::{Build, Listed};

    const URL_PREFIX: &str = "https://github.com/odysseyarm/";
    /// The largest archive, which bounds the disk space one download takes.
    const MAX_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024 * 1024;

    #[derive(Deserialize)]
    struct File {
        schema: u32,
        games: Vec<Value>,
    }

    #[derive(Deserialize)]
    struct Entry {
        id: String,
        name: String,
        summary: String,
        version: String,
        builds: HashMap<String, Value>,
    }

    /// Checks that the address stays under [`URL_PREFIX`] once a URL parser has normalized it.
    fn trusted(url: &str) -> bool {
        url.starts_with(URL_PREFIX)
            && !url.contains("..")
            && !url.contains('\\')
            && !url.to_ascii_lowercase().contains("%2e")
            && !url.chars().any(|c| c.is_whitespace() || c.is_control())
    }

    fn entry(value: Value, platform: &str) -> Option<Listed> {
        let mut entry: Entry = serde_json::from_value(value).ok()?;
        let version = Version::parse(&entry.version).ok()?;
        if !valid_id(&entry.id) || entry.name.trim().is_empty() {
            return None;
        }
        let build = match entry.builds.remove(platform) {
            None => None,
            Some(build) => {
                let build: Build = serde_json::from_value(build).ok()?;
                let usable = trusted(&build.url)
                    && (1..=MAX_ARCHIVE_BYTES).contains(&build.size)
                    && build.sha256.len() == 64
                    && build.sha256.bytes().all(|b| b.is_ascii_hexdigit());
                if !usable {
                    return None;
                }
                Some(Build {
                    sha256: build.sha256.to_ascii_lowercase(),
                    ..build
                })
            }
        };
        Some(Listed {
            id: entry.id,
            name: entry.name,
            summary: entry.summary,
            version,
            build,
        })
    }

    /// Reads the list for `platform`. A bad entry is left out without losing the others.
    pub(in crate::games) fn parse(body: &[u8], platform: &str) -> Result<Vec<Listed>, String> {
        let file: File = serde_json::from_slice(body).map_err(|error| error.to_string())?;
        if file.schema != 1 {
            return Err(format!("unknown list schema {}", file.schema));
        }
        let mut games: Vec<Listed> = Vec::new();
        for value in file.games {
            match entry(value, platform) {
                Some(game) if games.iter().all(|seen| seen.id != game.id) => games.push(game),
                Some(game) => tracing::warn!("Skipping a second games list entry for {}", game.id),
                None => tracing::warn!("Skipping a bad entry in the games list"),
            }
        }
        Ok(games)
    }
}

#[cfg(any(feature = "games-download", test))]
pub(super) use parse::parse;

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

    fn game(id: &str, version: &str, url: &str) -> String {
        format!(
            r#"{{"id":"{id}","name":"{id}","summary":"s","page":"p","version":"{version}",
                "builds":{{"linux-x86_64":{{"url":"{url}","size":3,"sha256":"{HASH}"}}}}}}"#
        )
    }

    #[test]
    fn bad_entries_are_skipped_without_losing_the_others() {
        let good = "https://github.com/odysseyarm/odyssey/releases/download/v1/a.zip";
        let games = [
            game("first", "1.0.0", good),
            game("Bad_Id", "1.0.0", good),
            game("bad-version", "1.0", good),
            game("elsewhere", "1.0.0", "https://example.com/a.zip"),
            game(
                "climbs",
                "1.0.0",
                "https://github.com/odysseyarm/../evil/a.zip",
            ),
            game(
                "encoded",
                "1.0.0",
                "https://github.com/odysseyarm/%2E%2e/evil/a.zip",
            ),
            game("first", "9.0.0", good),
            r#"{"id":"no-fields"}"#.to_owned(),
            "7".to_owned(),
            r#"{"id":"other-os","name":"Other","summary":"s","version":"1.0.0","builds":{}}"#
                .to_owned(),
            game("last", "2.0.0-rc.1", good),
        ]
        .join(",");
        let body = format!(r#"{{"schema":1,"games":[{games}]}}"#);

        let listed = parse(body.as_bytes(), "linux-x86_64").unwrap();

        let ids: Vec<&str> = listed.iter().map(|game| game.id.as_str()).collect();
        assert_eq!(ids, ["first", "other-os", "last"]);
        assert_eq!(listed[0].version, Version::new(1, 0, 0));
        assert_eq!(
            listed[0].build.as_ref().unwrap().sha256,
            HASH.to_ascii_lowercase()
        );
        assert_eq!(listed[1].build, None);
    }

    #[test]
    fn a_list_in_another_schema_is_refused() {
        parse(br#"{"schema":2,"games":[]}"#, "linux-x86_64").unwrap_err();
        parse(b"<html>", "linux-x86_64").unwrap_err();
    }
}
