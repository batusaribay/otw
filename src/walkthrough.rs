use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use crate::cache::Cache;
use crate::games::Game;

pub const BASE: &str = "https://mayadevbe.me";
pub const GAMES: &str = "bandit, krypton, leviathan, natas";
const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;
const TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
static WARNED: AtomicBool = AtomicBool::new(false);

pub fn supported(game: &Game) -> bool {
    matches!(
        game.key.as_str(),
        "bandit" | "krypton" | "leviathan" | "natas"
    )
}

pub fn url(game: &Game, page: u32) -> Option<String> {
    supported(game).then(|| url_for_page(&game.key, page))
}

/// Build the walkthrough URL for the level someone is logged in as, without
/// needing the remote manifest.
pub fn url_for_key(key: &str, login_level: u32) -> Option<String> {
    let page = match key {
        "bandit" | "leviathan" => login_level.checked_add(1)?,
        "krypton" | "natas" => login_level,
        _ => return None,
    };
    Some(url_for_page(key, page))
}

fn url_for_page(key: &str, page: u32) -> String {
    let path = if key == "natas" {
        format!("/posts/overthewire/natas/natas{page}/")
    } else {
        format!("/posts/overthewire/{key}/level{page}/")
    };
    format!("{BASE}{path}")
}

fn tag_url(game: &Game) -> String {
    format!("{BASE}/tags/{}/", game.key)
}

/// The pages the blog actually lists for a game. Reading the tag page costs one
/// request and avoids probing every level, most of which have no walkthrough.
pub fn available(game: &Game, offline: bool, refresh: bool) -> Result<Vec<u32>> {
    if !supported(game) {
        return Ok(Vec::new());
    }
    let url = tag_url(game);
    let rel = format!("walkthroughs/{}/tags.html", game.key);
    let body = match cached(&rel, &url, offline, refresh, false)? {
        Cached::Body(body) => body,
        Cached::Missing => bail!("no walkthrough index at {url}"),
        Cached::Absent => bail!(
            "no cached walkthrough index for {}\nrun it once online, or open {url}",
            game.name
        ),
    };
    Ok(pages_from_index(&body, game))
}

pub fn load(game: &Game, page: u32, offline: bool, refresh: bool) -> Result<String> {
    load_with(game, page, offline, refresh, false)
}

/// Like [`load`], but a failed cache write is an error. Used by `cache fetch`,
/// which must not report a walkthrough as cached when it is not.
pub fn load_cached(game: &Game, page: u32, offline: bool, refresh: bool) -> Result<String> {
    load_with(game, page, offline, refresh, true)
}

fn load_with(
    game: &Game,
    page: u32,
    offline: bool,
    refresh: bool,
    strict_cache: bool,
) -> Result<String> {
    let Some(url) = url(game, page) else {
        bail!(
            "no walkthrough source for {} (available for {GAMES})",
            game.name
        );
    };
    let rel = format!("walkthroughs/{}/{page}.html", game.key);
    match cached(&rel, &url, offline, refresh, strict_cache)? {
        Cached::Body(body) => Ok(body),
        Cached::Missing => bail!("no walkthrough at {url} yet"),
        Cached::Absent => bail!(
            "no cached walkthrough for {} page {page}\nrun it once online, or open {url}",
            game.name
        ),
    }
}

enum Cached {
    Body(String),
    Missing,
    Absent,
}

/// Read a cached copy when it is fresh, or fetch and cache it. A 404 is
/// `Missing`; a failed fetch with a stale copy falls back to that copy, the same
/// way OverTheWire pages do.
fn cached(
    rel: &str,
    url: &str,
    offline: bool,
    refresh: bool,
    strict_cache: bool,
) -> Result<Cached> {
    let cache = Cache::new()?;
    if !refresh && let Some(body) = cache.read_fresh(rel, TTL) {
        return Ok(Cached::Body(body));
    }
    if offline {
        return Ok(match cache.read_any(rel) {
            Some(body) => Cached::Body(body),
            None => Cached::Absent,
        });
    }
    match fetch(url) {
        Ok(Some(body)) => {
            if let Err(error) = cache.write(rel, &body) {
                if strict_cache {
                    bail!("could not write walkthrough /{rel} to the cache: {error}");
                }
                eprintln!("warning: could not write to the cache: {error}");
            }
            Ok(Cached::Body(body))
        }
        Ok(None) => Ok(Cached::Missing),
        Err(error) => match cache.read_any(rel) {
            Some(body) => {
                warn_once(format!(
                    "network unavailable ({error}); using cached walkthroughs"
                ));
                Ok(Cached::Body(body))
            }
            None => Err(error),
        },
    }
}

fn warn_once(message: String) {
    if !WARNED.swap(true, Ordering::Relaxed) {
        eprintln!("warning: {message}");
    }
}

fn pages_from_index(html: &str, game: &Game) -> Vec<u32> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse("a[href]").expect("valid link selector");
    let mut pages: Vec<u32> = document
        .select(&selector)
        .filter_map(|element| element.value().attr("href"))
        .filter_map(|href| page_from_href(href, &game.key))
        .collect();
    pages.sort_unstable();
    pages.dedup();
    pages
}

fn page_from_href(href: &str, key: &str) -> Option<u32> {
    let href = href.strip_prefix(BASE).unwrap_or(href);
    let path = href.split(['?', '#']).next()?.trim_end_matches('/');
    if key == "natas" {
        return path
            .strip_prefix("/posts/overthewire/natas/natas")?
            .parse()
            .ok();
    }
    let prefix = format!("/posts/overthewire/{key}/level");
    path.strip_prefix(&prefix)?.parse().ok()
}

fn http() -> Result<&'static reqwest::blocking::Client> {
    static CLIENT: std::sync::OnceLock<std::result::Result<reqwest::blocking::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| build_client().map_err(|error| format!("{error:#}")))
        .as_ref()
        .map_err(|error| anyhow!("{error}"))
}

fn build_client() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .user_agent(concat!(
            "otw/",
            env!("CARGO_PKG_VERSION"),
            " (+https://overthewire.org/wargames/)"
        ))
        .timeout(Duration::from_secs(25))
        .connect_timeout(Duration::from_secs(10))
        .https_only(true)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if attempt.url().scheme() != "https"
                || attempt.url().host_str() != Some("mayadevbe.me")
            {
                attempt.error("redirect left mayadevbe.me")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .context("could not create an HTTP client")
}

fn fetch(url: &str) -> Result<Option<String>> {
    let response = http()?
        .get(url)
        .send()
        .with_context(|| format!("could not reach {url}"))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let response = response
        .error_for_status()
        .with_context(|| format!("could not fetch {url}"))?;

    let mut bytes = Vec::new();
    response
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RESPONSE_BYTES {
        bail!("the response from {url} exceeds the size limit");
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::Category;

    fn game(key: &str) -> Game {
        Game {
            key: key.to_string(),
            name: key.to_string(),
            category: Category::Online,
            blurb: "",
            host: None,
            port: None,
            last: Some(10),
            special: false,
        }
    }

    #[test]
    fn builds_urls_only_for_covered_games() {
        assert_eq!(
            url(&game("bandit"), 3).as_deref(),
            Some("https://mayadevbe.me/posts/overthewire/bandit/level3/")
        );
        assert_eq!(
            url(&game("krypton"), 0).as_deref(),
            Some("https://mayadevbe.me/posts/overthewire/krypton/level0/")
        );
        assert_eq!(
            url(&game("leviathan"), 7).as_deref(),
            Some("https://mayadevbe.me/posts/overthewire/leviathan/level7/")
        );
        assert_eq!(
            url(&game("natas"), 6).as_deref(),
            Some("https://mayadevbe.me/posts/overthewire/natas/natas6/")
        );
        assert!(url(&game("narnia"), 0).is_none());
        assert!(!supported(&game("narnia")));
    }

    #[test]
    fn reads_only_matching_walkthrough_links() {
        let html = r#"
            <html><body>
              <a href="/posts/overthewire/bandit/overview/">Overview</a>
              <a href="/posts/overthewire/bandit/level0/">Level 0</a>
              <a href="https://mayadevbe.me/posts/overthewire/bandit/level3/">Level 3</a>
              <a href="/posts/overthewire/bandit/level3/">Level 3 again</a>
              <a href="/posts/overthewire/natas/natas2/">Natas 2</a>
              <a href="/posts/overthewire/bandit/level3/?x=1#top">Query</a>
              <a href="/tags/bandit/">Tag</a>
            </body></html>
        "#;
        assert_eq!(
            pages_from_index(html, &game("bandit")),
            vec![0, 3],
            "only bandit level links, deduped"
        );
        assert_eq!(
            pages_from_index(html, &game("natas")),
            vec![2],
            "natas uses natasN links"
        );
        assert!(pages_from_index(html, &game("krypton")).is_empty());
    }
}
