//! MyAnimeList API integration for anime metadata and posters.
//!
//! Uses the official MyAnimeList API with the bundled Client ID.
//! Results are cached in the DB per title.

use std::path::PathBuf;

use reqwest::blocking::Client;
use serde::Deserialize;
use tracing::debug;

use crate::db::Database;

const MAL_BASE: &str = "https://api.myanimelist.net/v2";

/// MyAnimeList Client ID - bundled for out-of-box functionality
const BUNDLED_MAL_CLIENT_ID: &str = "1330c51140c852a04b06e7461d0e2981";

/// Cached path to anime poster (WebP format)
#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct MalAnimeResponse {
    id: i32,
    title: String,
    main_picture: Option<MalPicture>,
    synonyms: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    synopsis: Option<String>,
    mean: Option<f32>,
    rank: Option<i32>,
    popularity: Option<i32>,
    num_list_users: Option<i32>,
    num_scoring_users: Option<i32>,
    rating: Option<String>,
    genres: Option<Vec<MalGenre>>,
    media_type: Option<String>,
    status: Option<String>,
    poster_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MalPicture {
    large: Option<String>,
    medium: Option<String>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct MalGenre {
    id: i32,
    name: String,
}

#[derive(Debug, Deserialize)]
struct MalSearchResponse {
    data: Vec<MalSearchItem>,
}

#[derive(Debug, Deserialize)]
struct MalSearchItem {
    node: MalAnimeResponse,
}

/// ASI-38: an empty or whitespace title must never reach the provider.
fn non_empty_query(title: &str) -> Option<&str> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// Fetch anime poster and metadata from MyAnimeList
/// Returns None if no match or API unavailable
pub fn fetch_anime_poster(
    db: &Database,
    lookup_key: &str,
    title: &str,
) -> Result<Option<PathBuf>, String> {
    // ASI-38: an empty or whitespace title must never reach the provider.
    let title = match non_empty_query(title) {
        Some(query) => query,
        None => return Ok(None),
    };

    let cache_key = format!("mal_poster:{}", lookup_key.to_lowercase());

    // Check cache first with anti-contamination guard
    if let Ok(Some(cached)) = db.get_setting(&cache_key) {
        let is_contaminated = (cached.contains("93758aeca10f8450")
            || cached.to_lowercase().contains("fuuka"))
            && !lookup_key.to_lowercase().contains("fuuka");
        let path = PathBuf::from(&cached);
        if path.exists() && !is_contaminated {
            debug!("[mal] Using cached poster for {}", lookup_key);
            return Ok(Some(path));
        }
    }

    let client = Client::new();
    let mal_id = BUNDLED_MAL_CLIENT_ID;

    // Search MyAnimeList for the title
    let search_url = format!(
        "{}/anime?q={}&limit=5&fields=id,title,main_picture,synopsis,start_date",
        MAL_BASE,
        urlencoding::encode(title)
    );

    debug!("[mal] Searching: {}", search_url);

    let resp = client
        .get(&search_url)
        .header("X-MAL-CLIENT-ID", mal_id)
        .send()
        .map_err(|e| format!("MAL search request: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        // ASI-38: MAL answers an empty or unusable query with 400 Bad
        // Request; that is a normal no-match outcome, not an error worth an
        // error-level log line per poll.
        if status.as_u16() == 400 {
            debug!("[mal] search returned {status}; treating as no match");
            return Ok(None);
        }
        return Err(format!("MAL search returned {status}"));
    }

    let search_result: MalSearchResponse = resp.json().map_err(|e| format!("MAL parse: {e}"))?;

    // Find the best match
    for item in search_result.data {
        let anime = item.node;

        // Check if title matches (case-insensitive)
        let title_lower = title.to_lowercase();
        let anime_title_lower = anime.title.to_lowercase();

        if anime_title_lower.contains(&title_lower) || title_lower.contains(&anime_title_lower) {
            // Found a match
            if let Some(picture) = anime.main_picture {
                if let Some(large) = picture.large.or(picture.medium) {
                    // Download and cache the poster
                    return download_and_cache_poster(db, &cache_key, &large, &anime.synopsis);
                }
            }
        }
    }

    // No match found
    Ok(None)
}

/// Download poster and cache it
fn download_and_cache_poster(
    db: &Database,
    cache_key: &str,
    poster_url: &str,
    synopsis: &Option<String>,
) -> Result<Option<PathBuf>, String> {
    let client = Client::new();

    let resp = client
        .get(poster_url)
        .send()
        .map_err(|e| format!("MAL poster download: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("MAL poster returned {}", resp.status()));
    }

    let bytes = resp.bytes().map_err(|e| format!("MAL poster body: {e}"))?;

    // Convert in-memory bytes directly to WebP without temporary files or directory scanning
    let thumbs_dir = crate::utils::paths::user_data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Nebulae")
        .join("thumbnails");
    std::fs::create_dir_all(&thumbs_dir).map_err(|e| format!("Cache dir: {e}"))?;

    let webp_path = match crate::thumbs::convert_image_bytes(&thumbs_dir, "mal", cache_key, &bytes)
    {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("[mal] convert_image_bytes failed: {e}");
            let hash = hash_of(cache_key);
            let raw_path = thumbs_dir.join(format!("mal-{}{}.jpg", hash, hash_of(poster_url)));
            let _ = std::fs::write(&raw_path, &bytes);
            raw_path
        }
    };

    // Cache the path and synopsis
    let _ = db.set_setting(cache_key, &webp_path.display().to_string());
    if let Some(syn) = synopsis {
        let _ = db.set_setting(&format!("{}_overview", cache_key), syn);
    }

    Ok(Some(webp_path))
}

/// Simple hash function for cache keys
fn hash_of(key: &str) -> u64 {
    let mut hash: u64 = 1469598103934665603;
    for b in key.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    hash
}

/// Check if MAL API is configured (always true - bundled Client ID)
pub fn mal_configured() -> bool {
    true
}

/// A single result row returned by [`search_mal_multi`].
#[derive(Debug, serde::Serialize)]
pub struct MalSearchEntry {
    pub mal_id: i32,
    pub title: String,
    pub year: Option<i32>,
    pub synopsis: Option<String>,
    /// MAL medium-quality poster URL; None when the result has no picture.
    pub poster_url: Option<String>,
    pub media_type: Option<String>,
}

/// Search MyAnimeList for the given query and return up to `limit` results.
///
/// Uses the public `/v2/anime` search endpoint with the bundled Client ID.
/// Does NOT cache or download posters — the frontend renders the raw URL.
pub fn search_mal_multi(query: &str, limit: usize) -> Result<Vec<MalSearchEntry>, String> {
    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| format!("MAL client: {e}"))?;

    let search_url = format!(
        "{}/anime?q={}&limit={}&fields=id,title,main_picture,start_date,synopsis,media_type",
        MAL_BASE,
        urlencoding::encode(query),
        limit.min(20)
    );

    debug!("[mal] search_mal_multi: {search_url}");

    let resp = client
        .get(&search_url)
        .header("X-MAL-CLIENT-ID", BUNDLED_MAL_CLIENT_ID)
        .send()
        .map_err(|e| format!("MAL search request: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("MAL search returned HTTP {}", resp.status()));
    }

    let body: MalSearchResponse = resp.json().map_err(|e| format!("MAL parse: {e}"))?;

    let entries = body
        .data
        .into_iter()
        .map(|item| {
            let node = item.node;
            let year = node
                .start_date
                .as_deref()
                .and_then(|d| d.get(0..4))
                .and_then(|y| y.parse::<i32>().ok());
            let poster_url = node
                .main_picture
                .as_ref()
                .and_then(|p| p.medium.clone().or_else(|| p.large.clone()));
            MalSearchEntry {
                mal_id: node.id,
                title: node.title,
                year,
                synopsis: node.synopsis,
                poster_url,
                media_type: node.media_type,
            }
        })
        .collect();

    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_title_never_reaches_the_provider() {
        // ASI-38: an empty or whitespace title must never be sent to MAL,
        // whose API answers an empty q with 400 Bad Request.
        assert!(non_empty_query("").is_none());
        assert!(non_empty_query("   \t\n ").is_none());
        assert_eq!(non_empty_query("  Fuuka  "), Some("Fuuka"));
        // End to end: the guard fires before any client is built.
        let db = crate::db::Database::new(std::path::Path::new(":memory:")).unwrap();
        assert!(fetch_anime_poster(&db, "k1", "").unwrap().is_none());
        assert!(fetch_anime_poster(&db, "k2", "   \t ").unwrap().is_none());
    }
}
