//! Finds the newest published Odyssey app, so Setup can point at it.

use semver::Version;

/// A published app newer than the running one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Newer {
    pub version: Version,
    pub url: String,
}

/// Shares the first lookup across Setup views, including a failed lookup.
#[cfg(feature = "update-check")]
pub(crate) async fn check() -> Option<Newer> {
    static ANSWER: tokio::sync::OnceCell<Option<Newer>> = tokio::sync::OnceCell::const_new();
    ANSWER.get_or_init(lookup::lookup).await.clone()
}

#[cfg(not(feature = "update-check"))]
#[expect(
    clippy::unused_async,
    reason = "builds without update-check keep the same call site"
)]
pub(crate) async fn check() -> Option<Newer> {
    None
}

#[cfg(any(feature = "update-check", test))]
mod lookup {
    use semver::Version;
    use serde::Deserialize;

    use super::Newer;

    const RELEASE: &str = "https://github.com/odysseyarm/odyssey/releases/tag/odyssey-desktop";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Channel {
        Stable,
        Nightly,
    }

    #[derive(Deserialize)]
    struct Manifest<'a> {
        version: &'a str,
        url: &'a str,
    }

    fn channel(current: &Version) -> Option<Channel> {
        if current.pre.is_empty() {
            Some(Channel::Stable)
        } else if current.pre.as_str().starts_with("nightly.") {
            Some(Channel::Nightly)
        } else {
            None
        }
    }

    fn parse(source: Channel, body: &[u8]) -> Option<Newer> {
        let manifest: Manifest<'_> = serde_json::from_slice(body).ok()?;
        let version = Version::parse(manifest.version).ok()?;
        if channel(&version)? != source || !version.build.is_empty() {
            return None;
        }
        let url = match source {
            Channel::Stable => format!("{RELEASE}-v{version}"),
            Channel::Nightly => format!("{RELEASE}-nightly"),
        };
        (manifest.url == url).then_some(Newer { version, url })
    }

    fn newer_than(
        current: &Version,
        stable: Option<Newer>,
        nightly: Option<Newer>,
    ) -> Option<Newer> {
        let candidates = match channel(current)? {
            Channel::Stable => [stable, None],
            Channel::Nightly => [stable, nightly],
        };
        candidates
            .into_iter()
            .flatten()
            .filter(|release| release.version > *current)
            .max_by(|a, b| a.version.cmp(&b.version))
    }

    #[cfg(feature = "update-check")]
    pub(super) async fn lookup() -> Option<Newer> {
        let current = Version::parse(env!("ODYSSEY_BUILD_VERSION")).ok()?;
        let running = channel(&current)?;
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok()?;
        let stable = fetch(&client, Channel::Stable);
        let (stable, nightly) = match running {
            Channel::Stable => (stable.await, None),
            Channel::Nightly => tokio::join!(stable, fetch(&client, Channel::Nightly)),
        };
        newer_than(&current, stable, nightly)
    }

    #[cfg(feature = "update-check")]
    async fn fetch(client: &reqwest::Client, source: Channel) -> Option<Newer> {
        let url = match source {
            Channel::Stable => "https://updates.odysseyarm.com/desktop/stable.json",
            Channel::Nightly => "https://updates.odysseyarm.com/desktop/nightly.json",
        };
        let response = client.get(url).send().await.ok()?.error_for_status().ok()?;
        parse(source, &response.bytes().await.ok()?)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn version(text: &str) -> Version {
            Version::parse(text).expect("test version")
        }

        fn stable() -> Option<Newer> {
            parse(
                Channel::Stable,
                br#"{"version":"0.7.10","url":"https://github.com/odysseyarm/odyssey/releases/tag/odyssey-desktop-v0.7.10"}"#,
            )
        }

        fn nightly() -> Option<Newer> {
            parse(
                Channel::Nightly,
                br#"{"version":"0.7.10-nightly.20261214.t041500.gbbbbbbbbbbbb","url":"https://github.com/odysseyarm/odyssey/releases/tag/odyssey-desktop-nightly"}"#,
            )
        }

        #[test]
        fn stable_skips_nightly_and_compares_numeric_versions() {
            let current = version("0.7.9");
            assert_eq!(newer_than(&current, None, nightly()), None);
            let update = newer_than(&current, stable(), None).expect("0.7.10 follows 0.7.9");
            assert_eq!(update.version, version("0.7.10"));
            assert_eq!(newer_than(&update.version, stable(), None), None);
        }

        #[test]
        fn nightly_compares_stamps_even_without_a_stable_manifest() {
            let current = version("0.7.10-nightly.20261214.t031500.gaaaaaaaaaaaa");
            let update = newer_than(&current, None, nightly()).expect("later commit");
            assert_eq!(newer_than(&update.version, None, nightly()), None);
            let release = newer_than(&current, stable(), nightly()).expect("stable release");
            assert_eq!(release.version, version("0.7.10"));
        }

        #[test]
        fn development_builds_skip_both_channels() {
            assert_eq!(channel(&version("0.7.7-dev+gabcdefabcdef")), None);
        }

        #[test]
        fn rejects_wrong_channel_and_untrusted_links() {
            let body = br#"{"version":"0.8.0","url":"https://github.com/odysseyarm/odyssey/releases/tag/odyssey-desktop-nightly"}"#;
            assert_eq!(parse(Channel::Nightly, body), None);
            assert_eq!(parse(Channel::Stable, body), None);
            assert_eq!(
                parse(
                    Channel::Stable,
                    br#"{"version":"0.8.0","url":"file:///tmp/app"}"#
                ),
                None
            );
        }
    }
}
