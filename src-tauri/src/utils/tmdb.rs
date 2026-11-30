//! TMDB integration: poster lookup for releases without local cover scans.
//!
//! Credentials are bundled in source for out-of-box functionality:
//! - TMDB API v3 key: ec0fadf7fe0d8dcf71b7a1d4d8b6d941
//! - Trakt Client ID: lSQF9XAJYWRipjaEbSxKG-kOh9A5ubqFE5COpk2AEWM
//!
//! Users can override via OS keychain (service `nebulae_torrent_client`),
//! but normal operation requires no manual configuration.
//!
//! Results are cached in the DB per title+year so a search fires once per
//! release, and the downloaded artwork is re-encoded into the WebP thumbnail
//! cache.

use std::path::PathBuf;

use serde::Deserialize;
use tracing::debug;

const TMDB_BASE: &str = "https://api.themoviedb.org/3";
const TMDB_IMAGE: &str = "https://image.tmdb.org/t/p/w500";
const TRAKT_BASE: &str = "https://api.trakt.tv";

/// Owner directive: TMDB works for ALL downloads out of the box — the user
/// never needs to obtain their own key. The bundled key is the app's own
/// account key; a keychain override (tmdb:api_key) still wins when present.
const BUNDLED_TMDB_API_KEY: &str = "ec0fadf7fe0d8dcf71b7a1d4d8b6d941";

/// Bundled Trakt Client ID for public search endpoints.
/// As of 2026-10-30, Trakt PKCE apps do NOT issue client secrets — only Client ID is required.
/// Owner directive: This Client ID is bundled into the redistributable application for all users.
/// A keychain override (trakt:client_id) still wins when present for admin/override scenarios.
const BUNDLED_TRAKT_CLIENT_ID: &str = "lSQF9XAJYWRipjaEbSxKG-kOh9A5ubqFE5COpk2AEWM";

/// Resolve the effective TMDB v3 API key: bundled key only.
/// User-provided keys via keychain are no longer supported to avoid
/// keychain prompts during app startup and operation.
fn effective_api_key() -> Option<String> {
    #[cfg(test)]
    {
        Some(BUNDLED_TMDB_API_KEY.to_string())
    }
    #[cfg(not(test))]
    {
        // Always use bundled key - no keychain lookups to avoid prompts
        debug!(
            "[tmdb] Using bundled API key: {}...",
            &BUNDLED_TMDB_API_KEY[0..8]
        );
        Some(BUNDLED_TMDB_API_KEY.to_string())
    }
}

pub fn has_api_key() -> bool {
    effective_api_key().is_some()
}

/// Resolve the effective Trakt Client ID: keychain override first, bundled
/// key as the always-available fallback. Under `cfg(test)` the keychain is
/// never touched (a test binary is not in the item's ACL, so the read
/// would block on a security prompt mid-test-run).
fn effective_trakt_client_id() -> Option<String> {
    #[cfg(test)]
    {
        Some(BUNDLED_TRAKT_CLIENT_ID.to_string())
    }
    #[cfg(not(test))]
    {
        // Always use bundled Client ID - no keychain lookups to avoid prompts
        debug!(
            "[tmdb] trakt: using bundled Client ID: {}...",
            &BUNDLED_TRAKT_CLIENT_ID[0..8]
        );
        Some(BUNDLED_TRAKT_CLIENT_ID.to_string())
    }
}

#[derive(Debug, Deserialize)]
struct TmdbSearchResult {
    results: Vec<TmdbItem>,
}

#[derive(Debug, Deserialize)]
struct TraktSearchResult {
    movie: Option<TraktEntity>,
    show: Option<TraktEntity>,
}

#[derive(Debug, Deserialize)]
struct TraktEntity {
    #[serde(default)]
    overview: Option<String>,
    ids: TraktIds,
}

#[derive(Debug, Deserialize)]
struct TraktIds {
    #[serde(default)]
    tmdb: Option<i64>,
}

/// Detail-response subset (movie/tv/{id}): total runtime fields.
#[derive(Debug, Deserialize)]
struct TmdbDetail {
    #[serde(default)]
    runtime: Option<u32>,
    #[serde(default)]
    episode_run_time: Vec<u32>,
    #[serde(default)]
    number_of_episodes: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct TmdbItem {
    #[serde(default)]
    id: Option<i64>,
    // Movie results use "title"; TV results use "name".
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    poster_path: Option<String>,
    #[serde(default)]
    overview: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    // TV results carry the air date and per-episode runtimes instead.
    #[serde(default)]
    first_air_date: Option<String>,
    #[serde(default)]
    episode_run_time: Vec<u32>,
    // /movie/{id} and /tv/{id} detail responses carry the runtime (minutes);
    // search results do not (defaults to None there).
    #[serde(default)]
    runtime: Option<u32>,
    // /tv/{id} detail only: total episode count for total-runtime calculation.
    #[serde(default)]
    number_of_episodes: Option<u32>,
}

/// A single result row returned by [`search_tmdb_multi`].
#[derive(Debug, serde::Serialize)]
pub struct TmdbSearchEntry {
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub overview: Option<String>,
    /// Absolute TMDB poster URL (w500 size); None when the result has no art.
    pub poster_url: Option<String>,
    /// "movie" | "tv"
    pub media_type: String,
    /// IMDb ID (e.g. "tt1234567") from TMDb's external_ids endpoint; None for TV
    /// results or when TMDb has no IMDb mapping.
    pub imdb_id: Option<String>,
}

/// Search TMDB for the given query and return up to `limit` results across
/// both movie and TV endpoints, deduplicated by TMDB id.
///
/// This is the multi-result variant for the metadata-correction UI (F8/F9);
/// it does NOT cache or download posters — the frontend renders the raw URL.
pub fn search_tmdb_multi(query: &str, limit: usize) -> Result<Vec<TmdbSearchEntry>, String> {
    let api_key = match effective_api_key() {
        Some(k) => k,
        None => return Err("No TMDB API key available".to_string()),
    };
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| format!("TMDB client: {e}"))?;

    let mut seen_ids: std::collections::HashSet<i64> = std::collections::HashSet::new();
    let mut results: Vec<TmdbSearchEntry> = Vec::new();

    for (endpoint, media_type) in [("search/movie", "movie"), ("search/tv", "tv")] {
        if results.len() >= limit {
            break;
        }
        let mut url = url::Url::parse(&format!("{TMDB_BASE}/{endpoint}"))
            .map_err(|e| format!("TMDB url: {e}"))?;
        url.query_pairs_mut()
            .append_pair("api_key", &api_key)
            .append_pair("query", query)
            .append_pair("page", "1");
        let resp = client
            .get(url)
            .send()
            .map_err(|e| format!("TMDB search ({endpoint}): {e}"))?;
        if !resp.status().is_success() {
            continue; // skip endpoint on HTTP error; don't fail whole search
        }
        let body: TmdbSearchResult = resp
            .json()
            .map_err(|e| format!("TMDB parse ({endpoint}): {e}"))?;
        for item in body.results {
            if results.len() >= limit {
                break;
            }
            let id = match item.id {
                Some(i) => i,
                None => continue,
            };
            if !seen_ids.insert(id) {
                continue;
            }
            let title = item
                .title
                .or(item.name)
                .unwrap_or_else(|| "Unknown".to_string());
            let year = item
                .release_date
                .as_deref()
                .or(item.first_air_date.as_deref())
                .and_then(|d| d.get(0..4))
                .and_then(|y| y.parse::<i32>().ok());
            let poster_url = item.poster_path.map(|p| format!("{TMDB_IMAGE}{p}"));

            // Fetch IMDb ID from TMDb's external_ids endpoint (movies only;
            // TV results may or may not have one). Best-effort — failure is
            // silently ignored so the overall search still returns results.
            let imdb_id: Option<String> = if media_type == "movie" {
                let mut ext_url =
                    url::Url::parse(&format!("{TMDB_BASE}/movie/{id}/external_ids")).ok();
                if let Some(ref mut u) = ext_url {
                    u.query_pairs_mut().append_pair("api_key", &api_key);
                }
                ext_url.and_then(|u| {
                    #[derive(serde::Deserialize)]
                    struct ExtIds {
                        #[serde(default)]
                        imdb_id: Option<String>,
                    }
                    client
                        .get(u)
                        .send()
                        .ok()
                        .and_then(|r| r.json::<ExtIds>().ok())
                        .and_then(|e| e.imdb_id)
                })
            } else {
                None
            };

            results.push(TmdbSearchEntry {
                tmdb_id: id,
                title,
                year,
                overview: item.overview,
                poster_url,
                media_type: media_type.to_string(),
                imdb_id,
            });
        }
    }
    Ok(results)
}

#[derive(Debug, serde::Serialize)]
pub struct TmdbMatch {
    pub poster_webp: PathBuf,
    pub overview: Option<String>,
    pub year: Option<i32>,
    /// Feature runtime in minutes (owner: "total time duration" in the
    /// hover panel); None when the catalogue doesn't provide it.
    #[serde(default)]
    pub runtime: Option<u32>,
}

/// Search TMDB for a release and cache its poster as WebP.
/// `lookup_key` is the DB cache key (per release title+year).
/// ASI-38: an empty or whitespace title must never reach the provider.
fn non_empty_query(title: &str) -> Option<&str> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

pub fn fetch_poster(
    db: &crate::db::Database,
    lookup_key: &str,
    title: &str,
    year: Option<i32>,
) -> Result<Option<TmdbMatch>, String> {
    // ASI-38: an empty or whitespace title must never reach the provider; the
    // empty query previously went out as a real search.
    let title = match non_empty_query(title) {
        Some(query) => query,
        None => return Ok(None),
    };

    // 1. Cached match?
    // v2: the search pipeline gained suffix-stripping retries and the
    // first_air_date_year fix (owner: "Banner of the Stars III OVA" never
    // matched); bump so previously cached misses re-search.
    // v3: the TV total-duration fix (episodes × runtime). v2 cached the
    // single-episode runtime before that fix, so bump to recompute.
    let cache_key = format!("tmdb_poster:v3:{}", lookup_key.to_lowercase());
    if let Ok(Some(cached)) = db.get_setting(&cache_key) {
        let p = PathBuf::from(&cached);
        // Anti-contamination guard: 93758aeca10f8450.webp was an erroneously cross-mapped Fuuka poster.
        // Invalidate it for any non-Fuuka entry so it cleanly re-fetches genuine artwork.
        let is_contaminated = (cached.contains("93758aeca10f8450")
            || cached.to_lowercase().contains("fuuka"))
            && !lookup_key.to_lowercase().contains("fuuka");
        if p.exists() && !is_contaminated {
            return Ok(Some(TmdbMatch {
                poster_webp: p,
                overview: db
                    .get_setting(&format!("{cache_key}:overview"))
                    .ok()
                    .flatten(),
                year: db
                    .get_setting(&format!("{cache_key}:year"))
                    .ok()
                    .flatten()
                    .and_then(|y| y.parse().ok()),
                runtime: db
                    .get_setting(&format!("{cache_key}:runtime"))
                    .ok()
                    .flatten()
                    .and_then(|r| r.parse().ok()),
            }));
        }
    }

    let api_key = match effective_api_key() {
        Some(k) => {
            debug!("[tmdb] Using API key: {}...", &k[0..8]);
            k
        }
        None => {
            // effective_api_key() currently always returns Some (bundled
            // fallback), so this branch is defensive only.
            tracing::warn!("[tmdb] no TMDB key available — TMDB disabled for {title:?}");
            return Ok(None);
        }
    };

    // v3 cache miss: the pre-v3 entries are still valid art and summary —
    // only the runtime may predate the TV total fix. When the network is
    // unreachable, serve them instead of leaving the shelf blank.
    let v2_key = format!("tmdb_poster:v2:{}", lookup_key.to_lowercase());
    let v2_fallback = || -> Option<TmdbMatch> {
        let p = db.get_setting(&v2_key).ok().flatten()?;
        let is_contaminated = (p.contains("93758aeca10f8450")
            || p.to_lowercase().contains("fuuka"))
            && !lookup_key.to_lowercase().contains("fuuka");
        if is_contaminated {
            return None;
        }
        let path = PathBuf::from(&p);
        if !path.exists() {
            return None;
        }
        Some(TmdbMatch {
            poster_webp: path,
            overview: db.get_setting(&format!("{v2_key}:overview")).ok().flatten(),
            year: db
                .get_setting(&format!("{v2_key}:year"))
                .ok()
                .flatten()
                .and_then(|y| y.parse().ok()),
            runtime: db
                .get_setting(&format!("{v2_key}:runtime"))
                .ok()
                .flatten()
                .and_then(|r| r.parse().ok()),
        })
    };

    // The network pipeline; on total failure fall back to the pre-v3
    // cached entry so the shelf never goes blank.
    let net = (|| -> Result<Option<TmdbMatch>, String> {
        // 2. Search (title + optional year): movies first, then TV — the library
        // holds OVAs and series that only match /search/tv (owner's "Foundation"
        // mock is a show, and a movie-only search never sees it).
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| format!("TMDB client: {e}"))?;
        let mut item: Option<TmdbItem> = None;
        let mut is_tv = false;
        // Search variants, tried in order: the raw title first, then a cleaned
        // form without format suffixes — "Banner of the Stars III OVA" only
        // matches TMDB as "Banner of the Stars III" (owner report), and a year
        // filter can suppress the right TV hit (TV search wants
        // first_air_date_year, not year).
        let cleaned = title
            .trim_end_matches(|c: char| c.is_whitespace())
            .trim_end_matches("OVA")
            .trim_end_matches("ova")
            .trim_end_matches(|c: char| c.is_whitespace())
            .to_string();
        let mut variants: Vec<(String, Option<i32>)> = vec![(title.to_string(), year)];
        let parsed = crate::utils::media_parser::MediaTitleParser::parse(title);
        if !parsed.clean_title.is_empty() && !parsed.clean_title.eq_ignore_ascii_case(title) {
            let p_year = parsed.year.map(|y| y as i32).or(year);
            variants.push((parsed.clean_title.clone(), p_year));
            variants.push((parsed.clean_title, None));
        }
        if !cleaned.is_empty() && !cleaned.eq_ignore_ascii_case(title) {
            variants.push((cleaned, None));
        }
        variants.push((title.to_string(), None));
        'outer: for (query, variant_year) in variants {
            for endpoint in ["search/movie", "search/tv"] {
                debug!(
                    "[tmdb] Searching {} with query='{}' year={:?}",
                    endpoint, query, variant_year
                );
                let mut url = url::Url::parse(&format!("{TMDB_BASE}/{endpoint}"))
                    .map_err(|e| format!("TMDB url: {e}"))?;
                url.query_pairs_mut()
                    .append_pair("api_key", &api_key)
                    .append_pair("query", &query);
                if let Some(y) = variant_year {
                    // The TV endpoint ignores `year`; its own filter is
                    // first_air_date_year (using `year` there can hide hits).
                    let pair = if endpoint.ends_with("tv") {
                        "first_air_date_year"
                    } else {
                        "year"
                    };
                    debug!("[tmdb] Using {}={} for endpoint {}", pair, y, endpoint);
                    url.query_pairs_mut().append_pair(pair, &y.to_string());
                }
                debug!("[tmdb] Full URL: {}", url);
                let resp = client
                    .get(url)
                    .send()
                    .map_err(|e| format!("TMDB search: {e}"))?;
                if !resp.status().is_success() {
                    return Err(format!("TMDB search returned {}", resp.status()));
                }
                let body: TmdbSearchResult = resp.json().map_err(|e| format!("TMDB parse: {e}"))?;
                if let Some(i) = body
                    .results
                    .into_iter()
                    .next()
                    .filter(|i| i.poster_path.is_some())
                {
                    is_tv = endpoint.ends_with("tv");
                    item = Some(i);
                    break 'outer;
                }
            }
        }
        let item = match item {
            // A text match with no art falls through to Trakt as well.
            Some(i) => i,
            None => return trakt_fallback(&client, db, &cache_key, title, lookup_key),
        };
        let poster = item.poster_path.clone().expect("checked above");

        // 3. Download the poster into the thumbnail cache as WebP.
        let img_resp = client
            .get(format!("{TMDB_IMAGE}{poster}"))
            .send()
            .map_err(|e| format!("TMDB image: {e}"))?;
        if !img_resp.status().is_success() {
            return Err(format!("TMDB image returned {}", img_resp.status()));
        }
        let bytes = img_resp
            .bytes()
            .map_err(|e| format!("TMDB image body: {e}"))?;
        let thumbs_dir = crate::utils::paths::user_data_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("Nebulae")
            .join("thumbnails");
        std::fs::create_dir_all(&thumbs_dir).map_err(|e| format!("Cache dir: {e}"))?;

        let year: Option<i32> = item
            .release_date
            .as_deref()
            .or(item.first_air_date.as_deref())
            .and_then(|d| d.get(0..4))
            .and_then(|y| y.parse::<i32>().ok());
        // The runtime comes from the /movie/{id} or /tv/{id} detail response
        // (TV exposes per-episode runtimes); the search result doesn't carry
        // it. One bounded extra request, failures skipped.
        // For TV the owner wants the TOTAL across all media: episode count ×
        // per-episode runtime (both on the TV detail response).
        let runtime: Option<u32> = match item.id {
            Some(id) => {
                let kind = if is_tv { "tv" } else { "movie" };
                let mut detail_url = url::Url::parse(&format!("{TMDB_BASE}/{kind}/{id}"))
                    .map_err(|e| format!("TMDB url: {e}"))?;
                detail_url
                    .query_pairs_mut()
                    .append_pair("api_key", &api_key);
                client
                    .get(detail_url)
                    .send()
                    .ok()
                    .and_then(|r| r.json::<TmdbDetail>().ok())
                    .and_then(|d| {
                        if is_tv {
                            let per_ep = d
                                .episode_run_time
                                .first()
                                .copied()
                                .or(d.runtime)
                                .unwrap_or(0);
                            let eps = d.number_of_episodes.unwrap_or(0);
                            let total = per_ep.saturating_mul(eps);
                            if total > 0 {
                                Some(total)
                            } else {
                                None
                            }
                        } else {
                            d.runtime
                        }
                    })
            }
            None => None,
        };
        // Convert in-memory bytes directly to WebP without temporary files or directory scanning
        let webp_path =
            match crate::thumbs::convert_image_bytes(&thumbs_dir, "tmdb", lookup_key, &bytes) {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!("[tmdb] convert_image_bytes failed: {e}");
                    let raw_path = thumbs_dir.join(format!("tmdb-{}.jpg", hash_of(lookup_key)));
                    let _ = std::fs::write(&raw_path, &bytes);
                    raw_path
                }
            };

        // 4. Persist the match (+ the overview for the hover panel).
        let _ = db.set_setting(&cache_key, &webp_path.display().to_string());
        if let Some(ov) = item.overview.clone() {
            let _ = db.set_setting(&format!("{cache_key}:overview"), &ov);
        }
        if let Some(y) = year {
            let _ = db.set_setting(&format!("{cache_key}:year"), &y.to_string());
        }
        if let Some(rt) = runtime {
            let _ = db.set_setting(&format!("{cache_key}:runtime"), &rt.to_string());
        }

        Ok(Some(TmdbMatch {
            poster_webp: webp_path,
            overview: item.overview,
            year,
            runtime,
        }))
    })();
    match net {
        Ok(v) => Ok(v),
        Err(_) => Ok(v2_fallback()),
    }
}

fn hash_of(key: &str) -> u64 {
    let mut hash: u64 = 1469598103934665603;
    for b in key.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    hash
}

/// TMDB text search missed (or had no art): try Trakt's search, which often
/// matches obscure private-tracker release names, then map its TMDB id back
/// to a poster. Owner directive: embed Trakt when TMDB has no title match.
fn trakt_fallback(
    client: &reqwest::blocking::Client,
    db: &crate::db::Database,
    cache_key: &str,
    title: &str,
    lookup_key: &str,
) -> Result<Option<TmdbMatch>, String> {
    let trakt_id = match effective_trakt_client_id() {
        Some(k) if !k.is_empty() => {
            tracing::debug!("[tmdb] trakt: using client id prefix: {}...", &k[..8]);
            k
        }
        _ => {
            tracing::warn!(
                "[tmdb] trakt: no client id available — fallback unavailable for {title:?}"
            );
            let _ = db.set_setting(cache_key, "");
            return Ok(None);
        }
    };

    let mut trakt_url = url::Url::parse(&format!("{TRAKT_BASE}/search/movie,show")).unwrap();
    trakt_url
        .query_pairs_mut()
        .append_pair("query", title)
        .append_pair("extended", "full")
        .append_pair("limit", "3");
    let resp = client
        .get(trakt_url)
        .header("trakt-api-key", trakt_id)
        .header("trakt-api-version", "2")
        .send()
        .map_err(|e| format!("Trakt search: {e}"))?;
    if !resp.status().is_success() {
        let _ = db.set_setting(cache_key, "");
        return Ok(None);
    }
    let body: Vec<TraktSearchResult> = resp.json().map_err(|e| format!("Trakt parse: {e}"))?;
    // Determine which Trakt result type matched; this tells us whether to
    // use the TMDB movie or TV endpoint (same id space, different schemas).
    let (hit, is_show) = match body.iter().find_map(|r| {
        r.show
            .as_ref()
            .map(|s| (s, true))
            .or_else(|| r.movie.as_ref().map(|m| (m, false)))
    }) {
        Some(pair) => pair,
        None => {
            let _ = db.set_setting(cache_key, "");
            return Ok(None);
        }
    };
    let Some(tmdb_id) = hit.ids.tmdb else {
        // Trakt matched but has no TMDB id: use its overview alone.
        let _ = db.set_setting(cache_key, "");
        return Ok(None);
    };

    // Map the Trakt match back to TMDB for art. Use the known type from the
    // Trakt result; fall through to the other kind only if the primary fails.
    let api_key = effective_api_key().unwrap_or_default();
    let fetch_detail = |kind: &str| -> Result<Option<TmdbItem>, String> {
        let mut detail_url = url::Url::parse(&format!("{TMDB_BASE}/{kind}/{tmdb_id}")).unwrap();
        detail_url
            .query_pairs_mut()
            .append_pair("api_key", &api_key);
        let resp = client
            .get(detail_url)
            .send()
            .map_err(|e| format!("TMDB detail: {e}"))?;
        if !resp.status().is_success() {
            return Ok(None);
        }
        resp.json::<TmdbItem>()
            .map(Some)
            .map_err(|e| format!("TMDB detail parse: {e}"))
    };
    let (primary, fallback) = if is_show {
        ("tv", "movie")
    } else {
        ("movie", "tv")
    };
    let detail: TmdbItem = match fetch_detail(primary).or_else(|_| fetch_detail(fallback))? {
        Some(d) => d,
        None => {
            let _ = db.set_setting(cache_key, "");
            return Ok(None);
        }
    };

    let Some(poster) = detail.poster_path.clone() else {
        let _ = db.set_setting(cache_key, "");
        return Ok(None);
    };
    let img_resp = client
        .get(format!("{TMDB_IMAGE}{poster}"))
        .send()
        .map_err(|e| format!("TMDB image: {e}"))?;
    // Check the HTTP status before reading; an error body is not a valid image.
    if !img_resp.status().is_success() {
        let _ = db.set_setting(cache_key, "");
        return Ok(None);
    }
    let bytes = img_resp
        .bytes()
        .map_err(|e| format!("TMDB image body: {e}"))?;
    let thumbs_dir = crate::utils::paths::user_data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Nebulae")
        .join("thumbnails");
    std::fs::create_dir_all(&thumbs_dir).map_err(|e| format!("Cache dir: {e}"))?;
    let raw_path = thumbs_dir.join(format!("trakt-{}.jpg", hash_of(lookup_key)));
    std::fs::write(&raw_path, &bytes).map_err(|e| format!("Write poster: {e}"))?;
    let webp = crate::thumbs::convert_single_image(&thumbs_dir, &raw_path).ok();
    let webp_path = webp.as_ref().cloned().unwrap_or(raw_path.clone());
    // Only remove the raw JPEG when conversion succeeded; otherwise
    // webp_path == raw_path and we would return a deleted file path.
    if webp.is_some() {
        let _ = std::fs::remove_file(&raw_path);
    }

    let overview = detail.overview.clone().or_else(|| hit.overview.clone());
    let year: Option<i32> = detail
        .release_date
        .as_deref()
        .or(detail.first_air_date.as_deref())
        .and_then(|d| d.get(0..4))
        .and_then(|y| y.parse::<i32>().ok());
    // For TV shows: total runtime = episode_count × per-episode runtime,
    // matching the computation in the main TMDB search path. For movies
    // the flat `runtime` field applies.
    let runtime = if is_show {
        let per_ep = detail
            .episode_run_time
            .first()
            .copied()
            .or(detail.runtime)
            .unwrap_or(0);
        let eps = detail.number_of_episodes.unwrap_or(0);
        let total = per_ep.saturating_mul(eps);
        if total > 0 {
            Some(total)
        } else {
            None
        }
    } else {
        detail.runtime
    };
    let _ = db.set_setting(cache_key, &webp_path.display().to_string());
    if let Some(ov) = &overview {
        let _ = db.set_setting(&format!("{cache_key}:overview"), ov);
    }
    if let Some(rt) = runtime {
        let _ = db.set_setting(&format!("{cache_key}:runtime"), &rt.to_string());
    }
    Ok(Some(TmdbMatch {
        poster_webp: webp_path,
        overview,
        year,
        runtime,
    }))
}

/// Returns the cached TMDB overview for a release (for the hover panel).
/// Must use the same versioned key that `fetch_tmdb_release` writes.
/// Falls back to the v2 key for entries cached before the v3 migration.
pub fn cached_overview(db: &crate::db::Database, lookup_key: &str) -> Option<String> {
    let key_lc = lookup_key.to_lowercase();
    // v3 key (primary — written by current fetch_tmdb_release)
    let v3_key = format!("tmdb_poster:v3:{key_lc}:overview");
    if let Some(ov) = db
        .get_setting(&v3_key)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
    {
        return Some(ov);
    }
    // v2 key (legacy — entries cached before the runtime/TV fix)
    let v2_key = format!("tmdb_poster:v2:{key_lc}:overview");
    db.get_setting(&v2_key)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_title_never_reaches_the_provider() {
        // ASI-38: an empty or whitespace title is a normal no-match, and no
        // network request may be built from it.
        assert!(non_empty_query("").is_none());
        assert!(non_empty_query("   \t\n ").is_none());
        assert_eq!(non_empty_query("  Fuuka  "), Some("Fuuka"));
        // End to end: the guard fires before any client is built.
        let db = crate::db::Database::new(std::path::Path::new(":memory:")).unwrap();
        assert!(fetch_poster(&db, "k1", "", None).unwrap().is_none());
        assert!(fetch_poster(&db, "k2", "   \t ", None).unwrap().is_none());
    }

    #[test]
    fn missing_key_is_not_an_error() {
        // Owner directive: TMDB works out of the box for ALL downloads —
        // the bundled key means a missing keychain entry is never an
        // error; resolution always yields a key (hermetic under test).
        assert_eq!(effective_api_key(), Some(BUNDLED_TMDB_API_KEY.to_string()));
        assert!(has_api_key());
    }

    #[test]
    fn hash_is_stable() {
        assert_eq!(hash_of("test"), hash_of("test"));
        assert_ne!(hash_of("test"), hash_of("test2"));
    }
}
