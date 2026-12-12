use crate::config::Config;
use crate::domain::extract_btih_hex;
use crate::domain::parser::{normalize_imdb_id, sanitize_search_query};
use log::{debug, error};
use reqwest::Client;
use serde::Deserialize;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct JackettResult {
    pub title: String,
    pub tracker: String,
    pub link: Option<String>,
    pub magnet_uri: Option<String>,
    pub info_hash: Option<String>,
    pub imdb_id: Option<String>,
    pub categories: Vec<u32>,
    pub year: Option<u32>,
    pub seeders: u32,
    pub size: u64,
}

pub enum TorznabParams {
    Movie {
        query: String,
        year: Option<u32>,
    },
    SeriesEpisode {
        query: String,
        season: u32,
        episode: u32,
    },
    SeriesSeason {
        query: String,
        season: u32,
    },
}

/// Sanitized search title, falling back to the trimmed raw title if sanitizing removes everything.
fn search_title(query: &str) -> String {
    let clean = sanitize_search_query(query);
    if clean.is_empty() {
        query.trim().to_string()
    } else {
        clean
    }
}

fn build_query_string(config: &Config, params: &TorznabParams) -> String {
    let mut qs = format!("apikey={}", config.jackett_api_key);
    match params {
        TorznabParams::Movie { query, year } => {
            let mut q = search_title(query);
            if let Some(y) = year {
                let y_str = y.to_string();
                if !q.split_whitespace().any(|tok| tok == y_str) {
                    if !q.is_empty() {
                        q.push(' ');
                    }
                    q.push_str(&y_str);
                }
            }
            qs.push_str(&format!("&t=search&cat=2000&q={}", urlencoding::encode(&q)));
        }
        TorznabParams::SeriesEpisode {
            query,
            season,
            episode,
        } => {
            let q = format!("{} S{:02}E{:02}", search_title(query), season, episode);
            qs.push_str(&format!(
                "&t=search&cat=5000&q={}",
                urlencoding::encode(q.trim())
            ));
        }
        TorznabParams::SeriesSeason { query, season } => {
            let q = format!("{} S{:02}", search_title(query), season);
            qs.push_str(&format!(
                "&t=search&cat=5000&q={}",
                urlencoding::encode(q.trim())
            ));
        }
    }
    qs
}

// Quick-XML serde structs
#[derive(Debug, Deserialize)]
struct Rss {
    channel: Option<Channel>,
}

#[derive(Debug, Deserialize)]
struct Channel {
    #[serde(rename = "item", default)]
    items: Vec<Item>,
}

#[derive(Debug, Deserialize)]
struct Item {
    title: Option<String>,
    size: Option<u64>,
    link: Option<String>,
    enclosure: Option<Enclosure>,
    #[serde(rename = "category", default)]
    categories: Vec<String>,
    #[serde(rename = "attr", default)]
    attrs: Vec<Attr>,
    jackettindexer: Option<JackettIndexer>,
}

#[derive(Debug, Deserialize)]
struct Enclosure {
    #[serde(rename = "@url")]
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Attr {
    #[serde(rename = "@name")]
    name: Option<String>,
    #[serde(rename = "@value")]
    value: Option<String>,
}

#[derive(Debug, Deserialize)]
struct JackettIndexer {
    #[serde(rename = "$value")]
    name: Option<String>,
}

pub async fn check_jackett_health(client: &Client, config: &Config) -> bool {
    let base = config.jackett_url.trim_end_matches('/');
    let url = format!(
        "{}/api/v2.0/indexers/all/results/torznab/api?t=caps&apikey={}",
        base,
        urlencoding::encode(&config.jackett_api_key)
    );

    match client
        .get(&url)
        .timeout(Duration::from_secs(3))
        .send()
        .await
    {
        Ok(res) => res.status().is_success(),
        Err(_) => false,
    }
}

const JACKETT_TIMEOUT: Duration = Duration::from_secs(10);

fn push_unique_category(categories: &mut Vec<u32>, raw: &str) {
    if let Ok(cat) = raw.trim().parse::<u32>()
        && !categories.contains(&cat)
    {
        categories.push(cat);
    }
}

fn parse_torznab_xml(xml: &str) -> Result<Vec<JackettResult>, quick_xml::DeError> {
    let rss: Rss = quick_xml::de::from_str(xml)?;
    let mut results = Vec::new();

    if let Some(channel) = rss.channel {
        if channel.items.is_empty() {
            debug!("Jackett returned a channel, but no items. Raw XML: {}", xml);
        }
        for item in channel.items {
            let title = item.title.unwrap_or_else(|| "Unknown".to_string());
            let size = item.size.unwrap_or(0);
            let link = item.link.clone();

            let enclosure_url = item.enclosure.and_then(|e| e.url);
            let mut magnet_uri = if let Some(url) = enclosure_url.clone() {
                if url.starts_with("magnet:") {
                    Some(url)
                } else {
                    link.clone().or(Some(url))
                }
            } else {
                link.clone()
            };

            let mut categories = Vec::new();
            for cat in &item.categories {
                push_unique_category(&mut categories, cat);
            }

            let mut seeders = 0;
            let mut info_hash = None;
            let mut magnet_attr = None;
            let mut imdb_id = None;
            let mut fallback_imdb = None;
            let mut year = None;

            for attr in item.attrs {
                if let (Some(name), Some(value)) = (attr.name, attr.value) {
                    match name.as_str() {
                        "seeders" => {
                            seeders = value.parse().unwrap_or(0);
                        }
                        "infohash" => {
                            let trimmed = value.trim().to_lowercase();
                            if !trimmed.is_empty() {
                                info_hash = Some(trimmed);
                            }
                        }
                        "magneturl" => {
                            let trimmed = value.trim();
                            if trimmed.starts_with("magnet:") {
                                magnet_attr = Some(trimmed.to_string());
                            }
                        }
                        "category" => {
                            push_unique_category(&mut categories, &value);
                        }
                        "imdbid" if imdb_id.is_none() => {
                            imdb_id = normalize_imdb_id(&value);
                        }
                        "imdb" if fallback_imdb.is_none() => {
                            fallback_imdb = normalize_imdb_id(&value);
                        }
                        "year" if year.is_none() => {
                            year = value
                                .trim()
                                .parse::<u32>()
                                .ok()
                                .filter(|&y| (1888..=2100).contains(&y));
                        }
                        _ => {}
                    }
                }
            }
            let imdb_id = imdb_id.or(fallback_imdb);

            if let Some(m) = magnet_attr
                && !magnet_uri
                    .as_deref()
                    .is_some_and(|u| u.starts_with("magnet:"))
            {
                magnet_uri = Some(m);
            }

            // Fallback: Try to extract info_hash from magnet_uri if missing
            if info_hash.is_none()
                && let Some(ref magnet) = magnet_uri
                && magnet.starts_with("magnet:")
            {
                info_hash = extract_btih_hex(magnet);
            }

            let mut tracker_name = "Unknown".to_string();

            if let Some(indexer) = item.jackettindexer {
                tracker_name = indexer.name.unwrap_or_else(|| "Unknown".to_string());
            }

            if seeders > 0 {
                results.push(JackettResult {
                    title,
                    tracker: tracker_name,
                    link,
                    magnet_uri,
                    info_hash,
                    imdb_id,
                    categories,
                    year,
                    seeders,
                    size,
                });
            }
        }
        debug!(
            "Jackett XML parsed successfully. Found {} items.",
            results.len()
        );
    } else {
        debug!("Jackett XML did not contain a <channel>. Raw XML: {}", xml);
    }

    results.sort_by_key(|b| std::cmp::Reverse(b.seeders));
    Ok(results)
}

pub async fn fetch_jackett_results(
    client: &Client,
    config: &Config,
    params: &TorznabParams,
) -> Vec<JackettResult> {
    let qs = build_query_string(config, params);
    let url = format!(
        "{}/api/v2.0/indexers/all/results/torznab/api?{}",
        config.jackett_url, qs
    );

    debug!("Fetching from Jackett: {}", url);
    let response = match client.get(&url).timeout(JACKETT_TIMEOUT).send().await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            error!("Jackett API responded with status: {}", r.status());
            return vec![];
        }
        Err(e) => {
            error!("Failed to fetch from Jackett API: {}", e);
            return vec![];
        }
    };

    let xml = match response.text().await {
        Ok(t) => t,
        Err(_) => return vec![],
    };

    match parse_torznab_xml(&xml) {
        Ok(results) => results,
        Err(e) => {
            error!("Failed to parse Jackett XML: {}", e);
            error!("Raw XML was: {}", xml);
            vec![]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> Config {
        Config {
            port: 3000,
            public_url: "http://localhost:3000".to_string(),
            jackett_url: "http://localhost:9117".to_string(),
            jackett_api_key: "test-key".to_string(),
            qbittorrent_url: "http://localhost:8080".to_string(),
            qbittorrent_username: "admin".to_string(),
            qbittorrent_password: "admin".to_string(),
            download_path: "/tmp".to_string(),
            retention_days: 0,
        }
    }

    #[test]
    fn builds_category_scoped_and_sanitized_torznab_queries() {
        let cfg = test_config();

        assert_eq!(
            build_query_string(
                &cfg,
                &TorznabParams::Movie {
                    query: "La La Land".to_string(),
                    year: Some(2016),
                }
            ),
            "apikey=test-key&t=search&cat=2000&q=La%20La%20Land%202016"
        );

        assert_eq!(
            build_query_string(
                &cfg,
                &TorznabParams::Movie {
                    query: "Spider-Man: No Way Home".to_string(),
                    year: Some(2021),
                }
            ),
            "apikey=test-key&t=search&cat=2000&q=Spider%20Man%20No%20Way%20Home%202021"
        );

        // Title that already equals the release year shouldn't duplicate the year
        assert_eq!(
            build_query_string(
                &cfg,
                &TorznabParams::Movie {
                    query: "2000".to_string(),
                    year: Some(2000),
                }
            ),
            "apikey=test-key&t=search&cat=2000&q=2000"
        );

        // Title starting with a different year keeps both
        assert_eq!(
            build_query_string(
                &cfg,
                &TorznabParams::Movie {
                    query: "1917".to_string(),
                    year: Some(2019),
                }
            ),
            "apikey=test-key&t=search&cat=2000&q=1917%202019"
        );

        // Titles that sanitize to nothing keep the raw title instead of searching only the year
        assert_eq!(
            build_query_string(
                &cfg,
                &TorznabParams::Movie {
                    query: "?!".to_string(),
                    year: Some(2016),
                }
            ),
            "apikey=test-key&t=search&cat=2000&q=%3F%21%202016"
        );

        assert_eq!(
            build_query_string(
                &cfg,
                &TorznabParams::SeriesEpisode {
                    query: "Ocean's Eleven".to_string(),
                    season: 1,
                    episode: 2,
                }
            ),
            "apikey=test-key&t=search&cat=5000&q=Oceans%20Eleven%20S01E02"
        );

        assert_eq!(
            build_query_string(
                &cfg,
                &TorznabParams::SeriesSeason {
                    query: "Amélie".to_string(),
                    season: 1,
                }
            ),
            "apikey=test-key&t=search&cat=5000&q=Amelie%20S01"
        );
    }

    #[test]
    fn parses_torznab_categories_imdb_and_year_metadata() {
        let xml = r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed">
            <channel>
                <item>
                    <title>La.La.Land.2016.1080p.BluRay.x264</title>
                    <size>2000000000</size>
                    <category>2040</category>
                    <category>2000</category>
                    <jackettindexer>TrackerA</jackettindexer>
                    <torznab:attr name="category" value="2040"/>
                    <torznab:attr name="category" value="2045"/>
                    <torznab:attr name="imdb" value="3783958"/>
                    <torznab:attr name="imdbid" value="tt3783958"/>
                    <torznab:attr name="year" value="2016"/>
                    <torznab:attr name="seeders" value="42"/>
                    <torznab:attr name="infohash" value="AAAA1111BBBB2222CCCC3333DDDD4444EEEE5555"/>
                </item>
                <item>
                    <title>La La Land OST</title>
                    <size>400000000</size>
                    <category>3000</category>
                    <jackettindexer>TrackerB</jackettindexer>
                    <torznab:attr name="imdb" value="0000000"/>
                    <torznab:attr name="seeders" value="80"/>
                    <torznab:attr name="infohash" value="BBBB1111CCCC2222DDDD3333EEEE4444FFFF5555"/>
                </item>
            </channel>
        </rss>"#;

        let results = parse_torznab_xml(xml).unwrap();
        assert_eq!(results.len(), 2);

        // Sorted by seeders desc here
        assert_eq!(results[0].title, "La La Land OST");
        assert_eq!(results[0].categories, vec![3000]);
        assert_eq!(results[0].imdb_id, None);
        assert_eq!(results[0].year, None);

        assert_eq!(results[1].title, "La.La.Land.2016.1080p.BluRay.x264");
        assert_eq!(results[1].categories, vec![2040, 2000, 2045]);
        assert_eq!(results[1].imdb_id.as_deref(), Some("tt3783958"));
        assert_eq!(results[1].year, Some(2016));
    }
}
