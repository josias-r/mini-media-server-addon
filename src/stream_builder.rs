use crate::cinemeta::resolve_media_metadata;
use crate::config::AppState;
use crate::domain::matcher::{
    SeriesEditionConflict, SeriesMatchOutcome, is_extra_or_sample_relative_to, match_movie_release,
    match_series_release,
};
use crate::domain::parser::{
    is_definitely_not_full_season, is_definitely_wrong_episode, is_video_file, parse_country_codes,
    parse_release_year, sanitize_search_query,
};
use crate::domain::{base_imdb_id, match_best_qbit_file};
use crate::jackett::{JackettResult, TorznabParams, fetch_jackett_results};
use crate::models::{Stream, StreamResponse};

use futures_util::future::join_all;
use std::collections::HashSet;
use std::sync::Arc;

pub type FilterFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Debug, Clone)]
pub enum MediaMatchContext {
    Movie {
        title: String,
        year: Option<u32>,
        imdb_id: String,
    },
    Series {
        title: String,
        year: Option<u32>,
        countries: Vec<&'static str>,
        imdb_id: String,
        season: u32,
        episode: u32,
    },
}

pub struct StreamItem {
    pub stream: Stream,
    pub category: u8,
    pub match_rank: u8,
    pub seeders: u32,
}

struct FetchMatchBatch {
    results: Vec<(JackettResult, u8)>,
    saw_country_conflict: bool,
    saw_year_conflict: bool,
}

async fn fetch_and_match_batch(
    state: &AppState,
    fetch_plans: &[TorznabParams],
    filter_fn: &Option<FilterFn>,
    match_ctx: Option<&MediaMatchContext>,
    seen: &mut HashSet<String>,
) -> FetchMatchBatch {
    let plan_results = join_all(
        fetch_plans
            .iter()
            .map(|plan| fetch_jackett_results(&state.http_client, &state.config, plan)),
    )
    .await;

    let mut results = Vec::new();
    let mut saw_country_conflict = false;
    let mut saw_year_conflict = false;

    for (plan, items) in fetch_plans.iter().zip(plan_results) {
        for r in items {
            let key = r
                .info_hash
                .clone()
                .unwrap_or_else(|| r.magnet_uri.clone().unwrap_or_else(|| r.title.clone()))
                .to_lowercase();
            if seen.contains(&key) {
                continue;
            }
            let rank_opt = match match_ctx {
                Some(MediaMatchContext::Movie {
                    title,
                    year,
                    imdb_id,
                }) => match_movie_release(
                    &r.title,
                    r.imdb_id.as_deref(),
                    &r.categories,
                    r.year,
                    title,
                    *year,
                    imdb_id,
                )
                .map(|rank| rank as u8),
                Some(MediaMatchContext::Series {
                    title,
                    year,
                    countries,
                    imdb_id,
                    season,
                    episode,
                }) => {
                    let is_season_pack_query = matches!(plan, TorznabParams::SeriesSeason { .. });
                    match match_series_release(
                        &r.title,
                        r.imdb_id.as_deref(),
                        &r.categories,
                        title,
                        *year,
                        countries,
                        imdb_id,
                        is_season_pack_query,
                        *season,
                        *episode,
                    ) {
                        SeriesMatchOutcome::Matched(rank) => Some(rank as u8),
                        SeriesMatchOutcome::WrongEdition(SeriesEditionConflict::Country) => {
                            saw_country_conflict = true;
                            None
                        }
                        SeriesMatchOutcome::WrongEdition(SeriesEditionConflict::Year) => {
                            saw_year_conflict = true;
                            None
                        }
                        SeriesMatchOutcome::Rejected => None,
                    }
                }
                None => {
                    let include = match (plan, filter_fn) {
                        (TorznabParams::SeriesSeason { season, .. }, _) => {
                            !is_definitely_not_full_season(&r.title, *season)
                        }
                        (_, Some(f)) => !f(&r.title),
                        _ => true,
                    };
                    include.then_some(0)
                }
            };

            if let Some(rank) = rank_opt {
                seen.insert(key);
                results.push((r, rank));
            }
        }
    }

    FetchMatchBatch {
        results,
        saw_country_conflict,
        saw_year_conflict,
    }
}

async fn fetch_matched_jackett_results(
    state: &AppState,
    fetch_plans: &[TorznabParams],
    filter_fn: &Option<FilterFn>,
    match_ctx: Option<&MediaMatchContext>,
) -> Vec<(JackettResult, u8)> {
    let mut seen = HashSet::new();
    let mut batch =
        fetch_and_match_batch(state, fetch_plans, filter_fn, match_ctx, &mut seen).await;

    match match_ctx {
        Some(MediaMatchContext::Movie { title, .. })
            if batch.results.is_empty()
                && fetch_plans
                    .iter()
                    .any(|p| matches!(p, TorznabParams::Movie { year: Some(_), .. })) =>
        {
            let fallback_plans = vec![TorznabParams::Movie {
                query: title.clone(),
                year: None,
            }];
            return fetch_and_match_batch(state, &fallback_plans, filter_fn, match_ctx, &mut seen)
                .await
                .results;
        }
        Some(MediaMatchContext::Series {
            title,
            year,
            countries,
            season,
            episode,
            ..
        }) if batch.saw_country_conflict || batch.saw_year_conflict => {
            let qualifier = if batch.saw_country_conflict && countries.len() == 1 {
                Some(countries[0].to_ascii_uppercase())
            } else if let Some(y) = year {
                Some(y.to_string())
            } else if countries.len() == 1 {
                Some(countries[0].to_ascii_uppercase())
            } else {
                None
            };

            if let Some(qual) = qualifier {
                let sanitized = sanitize_search_query(title);
                let already_has_qual = sanitized
                    .split_whitespace()
                    .any(|tok| tok.eq_ignore_ascii_case(&qual));
                if !already_has_qual {
                    let qual_query = format!("{} {}", title, qual);
                    let fallback_plans = vec![
                        TorznabParams::SeriesEpisode {
                            query: qual_query.clone(),
                            season: *season,
                            episode: *episode,
                        },
                        TorznabParams::SeriesSeason {
                            query: qual_query,
                            season: *season,
                        },
                    ];
                    let extra = fetch_and_match_batch(
                        state,
                        &fallback_plans,
                        filter_fn,
                        match_ctx,
                        &mut seen,
                    )
                    .await;
                    batch.results.extend(extra.results);
                }
            }
        }
        _ => {}
    }

    batch.results
}

struct ResolvedMediaQuery {
    season: u32,
    episode: u32,
    title: Option<String>,
    release_year: Option<u32>,
    country: Option<String>,
    expected_title: String,
}

async fn resolve_media_query(
    state: &AppState,
    stremio_id: &str,
    is_series: bool,
) -> ResolvedMediaQuery {
    if is_series {
        let mut parts = stremio_id.split(':');
        let series_id = parts.next().unwrap_or(stremio_id);
        let season: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
        let episode: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
        let meta = resolve_media_metadata(&state.http_client, &state.db, "series", series_id).await;
        let title = meta.as_ref().map(|m| m.name.clone());
        let release_year = meta
            .as_ref()
            .and_then(|m| parse_release_year(m.release_info.as_deref()));
        let country = meta.as_ref().and_then(|m| m.country.clone());
        let expected_title = title
            .as_ref()
            .map(|t| format!("{} S{:02}E{:02}", t, season, episode))
            .unwrap_or_else(|| stremio_id.to_string());
        ResolvedMediaQuery {
            season,
            episode,
            title,
            release_year,
            country,
            expected_title,
        }
    } else {
        let meta = resolve_media_metadata(&state.http_client, &state.db, "movie", stremio_id).await;
        let title = meta.as_ref().map(|m| m.name.clone());
        let release_year = meta
            .as_ref()
            .and_then(|m| parse_release_year(m.release_info.as_deref()));
        let country = meta.as_ref().and_then(|m| m.country.clone());
        let expected_title = title.clone().unwrap_or_else(|| stremio_id.to_string());
        ResolvedMediaQuery {
            season: 1,
            episode: 1,
            title,
            release_year,
            country,
            expected_title,
        }
    }
}

/// Builds the Stremio `StreamResponse` for either a movie or a series episode.
pub async fn build_media_streams(
    state: &AppState,
    api_key: &str,
    stremio_id: &str,
    is_series: bool,
) -> StreamResponse {
    let resolved = resolve_media_query(state, stremio_id, is_series).await;
    let base_id = base_imdb_id(stremio_id).to_string();

    let match_ctx = resolved.title.as_ref().map(|title| {
        if is_series {
            MediaMatchContext::Series {
                title: title.clone(),
                year: resolved.release_year,
                countries: parse_country_codes(resolved.country.as_deref()),
                imdb_id: base_id,
                season: resolved.season,
                episode: resolved.episode,
            }
        } else {
            MediaMatchContext::Movie {
                title: title.clone(),
                year: resolved.release_year,
                imdb_id: base_id,
            }
        }
    });

    let fetch_plans = match (is_series, resolved.title) {
        (true, Some(query)) => vec![
            TorznabParams::SeriesEpisode {
                query: query.clone(),
                season: resolved.season,
                episode: resolved.episode,
            },
            TorznabParams::SeriesSeason {
                query,
                season: resolved.season,
            },
        ],
        (false, Some(query)) => vec![TorznabParams::Movie {
            query,
            year: resolved.release_year,
        }],
        (_, None) => vec![],
    };

    let filter_fn: Option<FilterFn> = is_series.then(|| {
        let (season, episode) = (resolved.season, resolved.episode);
        Arc::new(move |t: &str| is_definitely_wrong_episode(t, season, episode)) as _
    });

    build_stream_response(
        state,
        api_key,
        stremio_id,
        is_series,
        resolved.season,
        resolved.episode,
        fetch_plans,
        filter_fn,
        match_ctx,
        &resolved.expected_title,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn build_stream_response(
    state: &AppState,
    api_key: &str,
    stremio_id: &str,
    is_series: bool,
    season: u32,
    episode: u32,
    fetch_plans: Vec<TorznabParams>,
    filter_fn: Option<FilterFn>,
    match_ctx: Option<MediaMatchContext>,
    expected_title: &str,
) -> StreamResponse {
    let mut stream_items = Vec::new();
    let base_id = base_imdb_id(stremio_id);
    let (results, tagged_torrents) = tokio::join!(
        fetch_matched_jackett_results(state, &fetch_plans, &filter_fn, match_ctx.as_ref()),
        state.qbit.get_torrents_by_tag(base_id),
    );
    let downloaded_hashes: HashSet<String> = tagged_torrents
        .iter()
        .map(|t| t.hash.to_lowercase())
        .collect();
    let mut torrents_with_metadata = HashSet::new();

    let torrent_files = join_all(
        tagged_torrents
            .iter()
            .map(|t| state.qbit.get_torrent_files(&t.hash)),
    )
    .await;

    for (torrent, files) in tagged_torrents.iter().zip(torrent_files) {
        if !files.is_empty() {
            torrents_with_metadata.insert(torrent.hash.to_lowercase());
        }

        let best_idx = match_best_qbit_file(&files, expected_title, is_series, season, episode);

        for (idx, file) in files.iter().enumerate() {
            if !is_video_file(&file.name) || filter_fn.as_ref().is_some_and(|f| f(&file.name)) {
                continue;
            }
            if let Some(b_idx) = best_idx
                && idx != b_idx
                && is_extra_or_sample_relative_to(
                    &file.name,
                    file.size,
                    &files[b_idx].name,
                    files[b_idx].size,
                )
            {
                continue;
            }

            let is_best = Some(idx) == best_idx;
            let size_gb = file.size as f64 / 1024.0 / 1024.0 / 1024.0;
            let name_str = match (is_best, file.priority == 0) {
                (_, true) => "Available\n⏸️ Not yet requested",
                (true, false) => "Available (Best Match)",
                (false, false) => "Available",
            };
            let title_str = if file.priority == 0 {
                format!("{}\n💾 {:.2} GB", file.name, size_gb)
            } else {
                format!(
                    "{}\n📥 {}% | 💾 {:.2} GB",
                    file.name,
                    (file.progress * 100.0).round(),
                    size_gb
                )
            };
            let unrequested_param = if file.priority == 0 {
                "&unrequested=1"
            } else {
                ""
            };
            let url = format!(
                "{}/{}/play-file/{}/{}?fileIdx={}&filePath={}{}",
                state.config.public_url,
                api_key,
                urlencoding::encode(stremio_id),
                torrent.hash,
                file.index.unwrap_or(idx),
                urlencoding::encode(&file.name),
                unrequested_param
            );

            stream_items.push(StreamItem {
                stream: Stream::from_url(name_str.to_string(), title_str, url),
                category: if is_best { 1 } else { 2 },
                match_rank: 0,
                seeders: 0,
            });
        }
    }

    for (r, match_rank) in results {
        let Some(magnet_or_url) = r.magnet_uri.clone().or_else(|| r.link.clone()) else {
            continue;
        };
        let info_hash = r.info_hash.clone().unwrap_or_else(|| "unknown".to_string());
        if torrents_with_metadata.contains(&info_hash.to_lowercase()) {
            continue;
        }

        let is_downloading = downloaded_hashes.contains(&info_hash.to_lowercase());
        let prefix = if is_downloading {
            "[Downloading/Downloaded]\n"
        } else {
            ""
        };
        let existing_param = if is_downloading { "&existing=1" } else { "" };
        let size_gb = r.size as f64 / 1024.0 / 1024.0 / 1024.0;
        let url = format!(
            "{}/{}/trigger-download/{}/{}?magnet={}{}",
            state.config.public_url,
            api_key,
            urlencoding::encode(stremio_id),
            info_hash,
            urlencoding::encode(&magnet_or_url),
            existing_param
        );

        stream_items.push(StreamItem {
            stream: Stream::from_url(
                format!("Qbit - {}", r.tracker),
                format!(
                    "{}{}\n👤 {} | 💾 {:.2} GB",
                    prefix, r.title, r.seeders, size_gb
                ),
                url,
            ),
            category: 3,
            match_rank,
            seeders: r.seeders,
        });
    }

    stream_items.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then_with(|| a.match_rank.cmp(&b.match_rank))
            .then_with(|| b.seeders.cmp(&a.seeders))
    });

    StreamResponse {
        streams: stream_items.into_iter().map(|item| item.stream).collect(),
    }
}

pub async fn get_series_params(state: &AppState, stremio_id: &str) -> (bool, u32, u32, String) {
    let is_series = stremio_id.contains(':');
    let resolved = resolve_media_query(state, stremio_id, is_series).await;
    (
        is_series,
        resolved.season,
        resolved.episode,
        resolved.expected_title,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::db::DbClient;
    use crate::placeholder::LiveSessionStore;
    use crate::qbittorrent::QbitClient;
    use axum::{
        Router,
        extract::Query,
        http::{StatusCode, header},
        routing::{get, post},
    };
    use std::collections::HashMap;
    use tokio::sync::RwLock;

    #[tokio::test]
    async fn concurrent_jackett_and_qbit_queries_deduplicate_and_order_streams() {
        let qbit_hash = "aaaa1111bbbb2222cccc3333dddd4444eeee5555";
        let dup_hash = "bbbb1111cccc2222dddd3333eeee4444ffff5555";
        let pack_hash = "cccc1111dddd2222eeee3333ffff4444aaaa5555";

        let app = Router::new()
            .route(
                "/api/v2.0/indexers/all/results/torznab/api",
                get(move |Query(params): Query<HashMap<String, String>>| async move {
                    let t = params.get("t").map(String::as_str).unwrap_or("");
                    if params.contains_key("ep") || t == "search" && params.get("q").is_some_and(|q| q.contains("E02")) {
                        format!(
                            r#"<rss><channel>
                                <item>
                                    <title>Show.S01E02.1080p.WEB-DL</title>
                                    <size>1000000000</size>
                                    <jackettindexer>TrackerA</jackettindexer>
                                    <torznab:attr name="seeders" value="25"/>
                                    <torznab:attr name="infohash" value="{dup_hash}"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{dup_hash}"/>
                                </item>
                                <item>
                                    <title>Show.S01E02.720p.AlreadyInQbit</title>
                                    <size>500000000</size>
                                    <jackettindexer>TrackerA</jackettindexer>
                                    <torznab:attr name="seeders" value="99"/>
                                    <torznab:attr name="infohash" value="{qbit_hash}"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{qbit_hash}"/>
                                </item>
                            </channel></rss>"#
                        )
                    } else {
                        format!(
                            r#"<rss><channel>
                                <item>
                                    <title>Show.S01.COMPLETE.1080p</title>
                                    <size>9000000000</size>
                                    <jackettindexer>TrackerB</jackettindexer>
                                    <torznab:attr name="seeders" value="50"/>
                                    <torznab:attr name="infohash" value="{pack_hash}"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{pack_hash}"/>
                                </item>
                                <item>
                                    <title>Show.S01E02.Duplicate.From.SeasonSearch</title>
                                    <size>1000000000</size>
                                    <jackettindexer>TrackerB</jackettindexer>
                                    <torznab:attr name="seeders" value="10"/>
                                    <torznab:attr name="infohash" value="{dup_hash}"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{dup_hash}"/>
                                </item>
                            </channel></rss>"#
                        )
                    }
                }),
            )
            .route(
                "/api/v2/auth/login",
                post(|| async {
                    (
                        StatusCode::OK,
                        [(header::SET_COOKIE, "SID=mock-sid; Path=/")],
                        "Ok.",
                    )
                }),
            )
            .route(
                "/api/v2/torrents/info",
                get(move || async move {
                    axum::Json(vec![serde_json::json!({
                        "hash": qbit_hash,
                        "tags": "tt0903747,series",
                        "name": "Show.S01",
                        "size": 2_000_000_000u64,
                        "progress": 0.5,
                        "state": "downloading",
                        "added_on": 1_700_000_000u64,
                        "dlspeed": 0u64,
                        "upspeed": 0u64,
                        "eta": 0i64,
                    })])
                }),
            )
            .route(
                "/api/v2/torrents/files",
                get(|| async {
                    axum::Json(vec![serde_json::json!({
                        "index": 0,
                        "name": "Show.S01E02.720p.mkv",
                        "size": 500_000_000u64,
                        "progress": 1.0,
                        "priority": 1u8,
                    })])
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base_url = format!("http://{}", addr);

        let config = Config {
            port: 3000,
            public_url: "http://localhost:3000".to_string(),
            jackett_url: base_url.clone(),
            jackett_api_key: "key".to_string(),
            qbittorrent_url: base_url,
            qbittorrent_username: "admin".to_string(),
            qbittorrent_password: "admin".to_string(),
            download_path: "/tmp".to_string(),
            retention_days: 0,
        };
        let state = AppState {
            config: Arc::new(config.clone()),
            qbit: Arc::new(QbitClient::new(config)),
            http_client: reqwest::Client::new(),
            db: Arc::new(DbClient::new(":memory:")),
            admin_session_token: "tok".to_string(),
            triggered_torrents: Arc::new(RwLock::new(HashSet::new())),
            resolved_trigger_hashes: Arc::new(RwLock::new(HashMap::new())),
            placeholder_bank: None,
            live_sessions: Arc::new(LiveSessionStore::default()),
        };

        let plans = vec![
            TorznabParams::SeriesEpisode {
                query: "Show".to_string(),
                season: 1,
                episode: 2,
            },
            TorznabParams::SeriesSeason {
                query: "Show".to_string(),
                season: 1,
            },
        ];
        let resp = build_stream_response(
            &state,
            "userkey",
            "tt0903747:1:2",
            true,
            1,
            2,
            plans,
            None,
            None,
            "Show S01E02",
        )
        .await;

        assert_eq!(resp.streams.len(), 3);
        assert_eq!(
            resp.streams[0].name.as_deref(),
            Some("Available (Best Match)")
        );
        assert_eq!(resp.streams[1].name.as_deref(), Some("Qbit - TrackerB"));
        assert_eq!(resp.streams[2].name.as_deref(), Some("Qbit - TrackerA"));
    }

    #[tokio::test]
    async fn filters_sample_and_extra_video_files_while_keeping_legitimate_alternates() {
        let hash = "dddd1111eeee2222ffff3333aaaa4444bbbb5555";
        let app = Router::new()
            .route(
                "/api/v2.0/indexers/all/results/torznab/api",
                get(|| async { "<rss><channel></channel></rss>" }),
            )
            .route(
                "/api/v2/auth/login",
                post(|| async {
                    (
                        StatusCode::OK,
                        [(header::SET_COOKIE, "SID=mock-sid; Path=/")],
                        "Ok.",
                    )
                }),
            )
            .route(
                "/api/v2/torrents/info",
                get(move || async move {
                    axum::Json(vec![serde_json::json!({
                        "hash": hash,
                        "tags": "tt0903747,series",
                        "name": "Show.S01",
                        "size": 3_000_000_000u64,
                        "progress": 1.0,
                        "state": "uploading",
                        "added_on": 1_700_000_000u64,
                        "dlspeed": 0u64,
                        "upspeed": 0u64,
                        "eta": 0i64,
                    })])
                }),
            )
            .route(
                "/api/v2/torrents/files",
                get(|| async {
                    axum::Json(vec![
                        serde_json::json!({
                            "index": 0,
                            "name": "Show.S01/Show.S01E02.1080p.mkv",
                            "size": 1_200_000_000u64,
                            "progress": 1.0,
                            "priority": 1u8,
                        }),
                        serde_json::json!({
                            "index": 1,
                            "name": "Show.S01/Sample/sample.mkv",
                            "size": 25_000_000u64,
                            "progress": 0.0,
                            "priority": 0u8,
                        }),
                        serde_json::json!({
                            "index": 2,
                            "name": "Show.S01/Extras/NCOP.mkv",
                            "size": 90_000_000u64,
                            "progress": 0.0,
                            "priority": 0u8,
                        }),
                        serde_json::json!({
                            "index": 3,
                            "name": "Show.S01/Show.S01E02.Trailer.mkv",
                            "size": 40_000_000u64,
                            "progress": 0.0,
                            "priority": 0u8,
                        }),
                        serde_json::json!({
                            "index": 4,
                            "name": "Show.S01/Show.S01E02.720p.mkv",
                            "size": 600_000_000u64,
                            "progress": 0.0,
                            "priority": 0u8,
                        }),
                    ])
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base_url = format!("http://{}", addr);

        let config = Config {
            port: 3000,
            public_url: "http://localhost:3000".to_string(),
            jackett_url: base_url.clone(),
            jackett_api_key: "key".to_string(),
            qbittorrent_url: base_url,
            qbittorrent_username: "admin".to_string(),
            qbittorrent_password: "admin".to_string(),
            download_path: "/tmp".to_string(),
            retention_days: 0,
        };
        let state = AppState {
            config: Arc::new(config.clone()),
            qbit: Arc::new(QbitClient::new(config)),
            http_client: reqwest::Client::new(),
            db: Arc::new(DbClient::new(":memory:")),
            admin_session_token: "tok".to_string(),
            triggered_torrents: Arc::new(RwLock::new(HashSet::new())),
            resolved_trigger_hashes: Arc::new(RwLock::new(HashMap::new())),
            placeholder_bank: None,
            live_sessions: Arc::new(LiveSessionStore::default()),
        };

        let filter_fn: FilterFn = Arc::new(|t: &str| is_definitely_wrong_episode(t, 1, 2));
        let resp = build_stream_response(
            &state,
            "userkey",
            "tt0903747:1:2",
            true,
            1,
            2,
            vec![],
            Some(filter_fn),
            None,
            "Show S01E02",
        )
        .await;

        assert_eq!(resp.streams.len(), 2);
        assert!(
            resp.streams[0]
                .title
                .as_deref()
                .unwrap()
                .contains("Show.S01E02.1080p.mkv")
        );
        assert!(
            resp.streams[1]
                .title
                .as_deref()
                .unwrap()
                .contains("Show.S01E02.720p.mkv")
        );
    }

    #[tokio::test]
    async fn movie_search_scopes_query_filters_junk_and_ranks_by_match_tier() {
        use crate::db::MediaMetadata;
        use std::sync::Mutex;

        let seen_queries: Arc<Mutex<Vec<HashMap<String, String>>>> =
            Arc::new(Mutex::new(Vec::new()));
        let seen_clone = seen_queries.clone();

        let app = Router::new()
            .route(
                "/api/v2.0/indexers/all/results/torznab/api",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let seen_clone = seen_clone.clone();
                    async move {
                        seen_clone.lock().unwrap().push(params);
                        r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
                            <item>
                                <title>Landman.S01E01.1080p.WEB-DL</title>
                                <size>2000000000</size>
                                <category>2040</category>
                                <jackettindexer>TrackerJunk</jackettindexer>
                                <torznab:attr name="seeders" value="9000"/>
                                <torznab:attr name="infohash" value="1111111111111111111111111111111111111111"/>
                                <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:1111111111111111111111111111111111111111"/>
                            </item>
                            <item>
                                <title>Borderlands.2024.1080p.WEB-DL</title>
                                <size>2000000000</size>
                                <category>2040</category>
                                <jackettindexer>TrackerJunk</jackettindexer>
                                <torznab:attr name="seeders" value="5000"/>
                                <torznab:attr name="infohash" value="2222222222222222222222222222222222222222"/>
                                <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:2222222222222222222222222222222222222222"/>
                            </item>
                            <item>
                                <title>La.La.Land.2016.Original.Motion.Picture.Soundtrack.FLAC</title>
                                <size>400000000</size>
                                <category>2000</category>
                                <jackettindexer>TrackerAudio</jackettindexer>
                                <torznab:attr name="seeders" value="3000"/>
                                <torznab:attr name="infohash" value="3333333333333333333333333333333333333333"/>
                                <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:3333333333333333333333333333333333333333"/>
                            </item>
                            <item>
                                <title>La.La.Land.2010.S01E01.1080p</title>
                                <size>1000000000</size>
                                <category>2040</category>
                                <jackettindexer>TrackerTV</jackettindexer>
                                <torznab:attr name="seeders" value="2500"/>
                                <torznab:attr name="infohash" value="4444444444444444444444444444444444444444"/>
                                <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:4444444444444444444444444444444444444444"/>
                            </item>
                            <item>
                                <title>La.La.Land.2016.1080p.BluRay</title>
                                <size>2000000000</size>
                                <category>2040</category>
                                <jackettindexer>TrackerWrongImdb</jackettindexer>
                                <torznab:attr name="imdbid" value="tt9999999"/>
                                <torznab:attr name="seeders" value="2000"/>
                                <torznab:attr name="infohash" value="5555555555555555555555555555555555555555"/>
                                <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:5555555555555555555555555555555555555555"/>
                            </item>
                            <item>
                                <title>La.La.Land.1080p.BluRay.x264</title>
                                <size>1800000000</size>
                                <category>2040</category>
                                <jackettindexer>TrackerTitleOnly</jackettindexer>
                                <torznab:attr name="seeders" value="800"/>
                                <torznab:attr name="infohash" value="6666666666666666666666666666666666666666"/>
                                <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:6666666666666666666666666666666666666666"/>
                            </item>
                            <item>
                                <title>La.La.Land.2017.1080p.BluRay.x264</title>
                                <size>1900000000</size>
                                <category>2040</category>
                                <jackettindexer>TrackerCloseYear</jackettindexer>
                                <torznab:attr name="seeders" value="600"/>
                                <torznab:attr name="infohash" value="7777777777777777777777777777777777777777"/>
                                <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:7777777777777777777777777777777777777777"/>
                            </item>
                            <item>
                                <title>La.La.Land.2016.1080p.BluRay.x264-SPARKS</title>
                                <size>8500000000</size>
                                <category>2040</category>
                                <jackettindexer>TrackerExact</jackettindexer>
                                <torznab:attr name="seeders" value="50"/>
                                <torznab:attr name="infohash" value="8888888888888888888888888888888888888888"/>
                                <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:8888888888888888888888888888888888888888"/>
                            </item>
                        </channel></rss>"#
                    }
                }),
            )
            .route(
                "/api/v2/auth/login",
                post(|| async {
                    (
                        StatusCode::OK,
                        [(header::SET_COOKIE, "SID=mock-sid; Path=/")],
                        "Ok.",
                    )
                }),
            )
            .route(
                "/api/v2/torrents/info",
                get(|| async { axum::Json(Vec::<serde_json::Value>::new()) }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base_url = format!("http://{}", addr);

        let config = Config {
            port: 3000,
            public_url: "http://localhost:3000".to_string(),
            jackett_url: base_url.clone(),
            jackett_api_key: "key".to_string(),
            qbittorrent_url: base_url,
            qbittorrent_username: "admin".to_string(),
            qbittorrent_password: "admin".to_string(),
            download_path: "/tmp".to_string(),
            retention_days: 0,
        };
        let db = Arc::new(DbClient::new(":memory:"));
        db.upsert_media_metadata(&MediaMetadata {
            imdb_id: "tt3783958".to_string(),
            media_type: "movie".to_string(),
            name: "La La Land".to_string(),
            poster: None,
            background: None,
            logo: None,
            description: None,
            release_info: Some("2016".to_string()),
            imdb_rating: Some("8.0".to_string()),
            country: None,
        })
        .unwrap();

        let state = AppState {
            config: Arc::new(config.clone()),
            qbit: Arc::new(QbitClient::new(config)),
            http_client: reqwest::Client::new(),
            db,
            admin_session_token: "tok".to_string(),
            triggered_torrents: Arc::new(RwLock::new(HashSet::new())),
            resolved_trigger_hashes: Arc::new(RwLock::new(HashMap::new())),
            placeholder_bank: None,
            live_sessions: Arc::new(LiveSessionStore::default()),
        };

        let resp = build_media_streams(&state, "userkey", "tt3783958", false).await;

        let queries = seen_queries.lock().unwrap();
        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].get("t").map(String::as_str), Some("search"));
        assert_eq!(queries[0].get("cat").map(String::as_str), Some("2000"));
        assert_eq!(
            queries[0].get("q").map(String::as_str),
            Some("La La Land 2016")
        );

        assert_eq!(resp.streams.len(), 3);
        // Ranked by Exact (50 seeders) -> CloseYear (600 seeders) -> TitleOnly (800 seeders)
        assert_eq!(resp.streams[0].name.as_deref(), Some("Qbit - TrackerExact"));
        assert_eq!(
            resp.streams[1].name.as_deref(),
            Some("Qbit - TrackerCloseYear")
        );
        assert_eq!(
            resp.streams[2].name.as_deref(),
            Some("Qbit - TrackerTitleOnly")
        );
    }

    #[tokio::test]
    async fn movie_search_falls_back_to_title_only_when_year_query_returns_no_matches() {
        use crate::db::MediaMetadata;
        use std::sync::Mutex;

        let seen_queries: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = seen_queries.clone();

        let app = Router::new()
            .route(
                "/api/v2.0/indexers/all/results/torznab/api",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let seen_clone = seen_clone.clone();
                    async move {
                        let q = params.get("q").cloned().unwrap_or_default();
                        seen_clone.lock().unwrap().push(q.clone());
                        if q.contains("2016") {
                            "<rss><channel></channel></rss>".to_string()
                        } else {
                            r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
                                <item>
                                    <title>Borderlands.2024.1080p.WEB-DL</title>
                                    <size>2000000000</size>
                                    <category>2040</category>
                                    <jackettindexer>TrackerJunk</jackettindexer>
                                    <torznab:attr name="seeders" value="999"/>
                                    <torznab:attr name="infohash" value="1111111111111111111111111111111111111111"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:1111111111111111111111111111111111111111"/>
                                </item>
                                <item>
                                    <title>La.La.Land.1080p.BluRay.x264</title>
                                    <size>2000000000</size>
                                    <category>2040</category>
                                    <jackettindexer>TrackerFallback</jackettindexer>
                                    <torznab:attr name="seeders" value="40"/>
                                    <torznab:attr name="infohash" value="2222222222222222222222222222222222222222"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:2222222222222222222222222222222222222222"/>
                                </item>
                            </channel></rss>"#.to_string()
                        }
                    }
                }),
            )
            .route(
                "/api/v2/auth/login",
                post(|| async {
                    (
                        StatusCode::OK,
                        [(header::SET_COOKIE, "SID=mock-sid; Path=/")],
                        "Ok.",
                    )
                }),
            )
            .route(
                "/api/v2/torrents/info",
                get(|| async { axum::Json(Vec::<serde_json::Value>::new()) }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base_url = format!("http://{}", addr);

        let config = Config {
            port: 3000,
            public_url: "http://localhost:3000".to_string(),
            jackett_url: base_url.clone(),
            jackett_api_key: "key".to_string(),
            qbittorrent_url: base_url,
            qbittorrent_username: "admin".to_string(),
            qbittorrent_password: "admin".to_string(),
            download_path: "/tmp".to_string(),
            retention_days: 0,
        };
        let db = Arc::new(DbClient::new(":memory:"));
        db.upsert_media_metadata(&MediaMetadata {
            imdb_id: "tt3783958".to_string(),
            media_type: "movie".to_string(),
            name: "La La Land".to_string(),
            poster: None,
            background: None,
            logo: None,
            description: None,
            release_info: Some("2016".to_string()),
            imdb_rating: None,
            country: None,
        })
        .unwrap();

        let state = AppState {
            config: Arc::new(config.clone()),
            qbit: Arc::new(QbitClient::new(config)),
            http_client: reqwest::Client::new(),
            db,
            admin_session_token: "tok".to_string(),
            triggered_torrents: Arc::new(RwLock::new(HashSet::new())),
            resolved_trigger_hashes: Arc::new(RwLock::new(HashMap::new())),
            placeholder_bank: None,
            live_sessions: Arc::new(LiveSessionStore::default()),
        };

        let resp = build_media_streams(&state, "userkey", "tt3783958", false).await;

        let queries = seen_queries.lock().unwrap();
        assert_eq!(
            *queries,
            vec!["La La Land 2016".to_string(), "La La Land".to_string()]
        );

        assert_eq!(resp.streams.len(), 1);
        assert_eq!(
            resp.streams[0].name.as_deref(),
            Some("Qbit - TrackerFallback")
        );
    }

    #[tokio::test]
    async fn series_search_disambiguates_the_office_uk_from_us_with_fallback() {
        use crate::db::MediaMetadata;
        use std::sync::Mutex;

        let seen_queries: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = seen_queries.clone();

        let app = Router::new()
            .route(
                "/api/v2.0/indexers/all/results/torznab/api",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let seen_clone = seen_clone.clone();
                    async move {
                        let q = params.get("q").cloned().unwrap_or_default();
                        seen_clone.lock().unwrap().push(q.clone());
                        if q.contains("UK") {
                            if q.contains("S01E01") {
                                r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
                                    <item>
                                        <title>The.Office.UK.S01E01.1080p.WEB-DL</title>
                                        <size>1200000000</size>
                                        <category>5040</category>
                                        <jackettindexer>TrackerUK</jackettindexer>
                                        <torznab:attr name="seeders" value="40"/>
                                        <torznab:attr name="infohash" value="aaaaaaaa11111111111111111111111111111111"/>
                                        <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:aaaaaaaa11111111111111111111111111111111"/>
                                    </item>
                                </channel></rss>"#
                            } else {
                                r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
                                    <item>
                                        <title>The.Office.UK.S01.COMPLETE.1080p.BluRay</title>
                                        <size>8000000000</size>
                                        <category>5040</category>
                                        <jackettindexer>TrackerUKPack</jackettindexer>
                                        <torznab:attr name="seeders" value="25"/>
                                        <torznab:attr name="infohash" value="bbbbbbbb22222222222222222222222222222222"/>
                                        <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:bbbbbbbb22222222222222222222222222222222"/>
                                    </item>
                                </channel></rss>"#
                            }
                        } else if q.contains("S01E01") {
                            r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
                                <item>
                                    <title>The.Office.US.S01E01.1080p.WEB-DL</title>
                                    <size>1500000000</size>
                                    <category>5040</category>
                                    <jackettindexer>TrackerUS</jackettindexer>
                                    <torznab:attr name="seeders" value="9000"/>
                                    <torznab:attr name="infohash" value="1111111111111111111111111111111111111111"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:1111111111111111111111111111111111111111"/>
                                </item>
                                <item>
                                    <title>Office.Space.S01E01.1080p</title>
                                    <size>1500000000</size>
                                    <category>5040</category>
                                    <jackettindexer>TrackerJunk</jackettindexer>
                                    <torznab:attr name="seeders" value="4000"/>
                                    <torznab:attr name="infohash" value="2222222222222222222222222222222222222222"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:2222222222222222222222222222222222222222"/>
                                </item>
                                <item>
                                    <title>The.Office.S01E01.1080p.BluRay</title>
                                    <size>1500000000</size>
                                    <category>5040</category>
                                    <jackettindexer>TrackerBare</jackettindexer>
                                    <torznab:attr name="seeders" value="500"/>
                                    <torznab:attr name="infohash" value="3333333333333333333333333333333333333333"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:3333333333333333333333333333333333333333"/>
                                </item>
                            </channel></rss>"#
                        } else {
                            r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
                                <item>
                                    <title>The.Office.US.S01.COMPLETE.1080p</title>
                                    <size>9000000000</size>
                                    <category>5040</category>
                                    <jackettindexer>TrackerUSPack</jackettindexer>
                                    <torznab:attr name="seeders" value="7000"/>
                                    <torznab:attr name="infohash" value="4444444444444444444444444444444444444444"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:4444444444444444444444444444444444444444"/>
                                </item>
                            </channel></rss>"#
                        }
                    }
                }),
            )
            .route(
                "/api/v2/auth/login",
                post(|| async {
                    (
                        StatusCode::OK,
                        [(header::SET_COOKIE, "SID=mock-sid; Path=/")],
                        "Ok.",
                    )
                }),
            )
            .route(
                "/api/v2/torrents/info",
                get(|| async { axum::Json(Vec::<serde_json::Value>::new()) }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base_url = format!("http://{}", addr);

        let config = Config {
            port: 3000,
            public_url: "http://localhost:3000".to_string(),
            jackett_url: base_url.clone(),
            jackett_api_key: "key".to_string(),
            qbittorrent_url: base_url,
            qbittorrent_username: "admin".to_string(),
            qbittorrent_password: "admin".to_string(),
            download_path: "/tmp".to_string(),
            retention_days: 0,
        };
        let db = Arc::new(DbClient::new(":memory:"));
        db.upsert_media_metadata(&MediaMetadata {
            imdb_id: "tt0290978".to_string(),
            media_type: "series".to_string(),
            name: "The Office".to_string(),
            poster: None,
            background: None,
            logo: None,
            description: None,
            release_info: Some("2001–2003".to_string()),
            imdb_rating: None,
            country: Some("United Kingdom".to_string()),
        })
        .unwrap();

        let state = AppState {
            config: Arc::new(config.clone()),
            qbit: Arc::new(QbitClient::new(config)),
            http_client: reqwest::Client::new(),
            db,
            admin_session_token: "tok".to_string(),
            triggered_torrents: Arc::new(RwLock::new(HashSet::new())),
            resolved_trigger_hashes: Arc::new(RwLock::new(HashMap::new())),
            placeholder_bank: None,
            live_sessions: Arc::new(LiveSessionStore::default()),
        };

        let resp = build_media_streams(&state, "userkey", "tt0290978:1:1", true).await;

        let queries = seen_queries.lock().unwrap();
        assert_eq!(queries.len(), 4);
        let mut pass1 = queries[..2].to_vec();
        pass1.sort();
        assert_eq!(
            pass1,
            vec![
                "The Office S01".to_string(),
                "The Office S01E01".to_string()
            ]
        );
        let mut pass2 = queries[2..].to_vec();
        pass2.sort();
        assert_eq!(
            pass2,
            vec![
                "The Office UK S01".to_string(),
                "The Office UK S01E01".to_string()
            ]
        );

        assert_eq!(resp.streams.len(), 3);
        // Exact UK matches sort ahead of the higher-seeder bare release
        assert_eq!(resp.streams[0].name.as_deref(), Some("Qbit - TrackerUK"));
        assert_eq!(
            resp.streams[1].name.as_deref(),
            Some("Qbit - TrackerUKPack")
        );
        assert_eq!(resp.streams[2].name.as_deref(), Some("Qbit - TrackerBare"));
    }

    #[tokio::test]
    async fn series_search_disambiguates_same_country_reboot_by_year() {
        use crate::db::MediaMetadata;
        use std::sync::Mutex;

        let seen_queries: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = seen_queries.clone();

        let app = Router::new()
            .route(
                "/api/v2.0/indexers/all/results/torznab/api",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let seen_clone = seen_clone.clone();
                    async move {
                        let q = params.get("q").cloned().unwrap_or_default();
                        seen_clone.lock().unwrap().push(q.clone());
                        if q.contains("2005") && q.contains("S01E01") {
                            r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
                                <item>
                                    <title>Doctor.Who.2005.S01E01.1080p.BluRay</title>
                                    <size>2000000000</size>
                                    <category>5040</category>
                                    <jackettindexer>Tracker2005</jackettindexer>
                                    <torznab:attr name="seeders" value="80"/>
                                    <torznab:attr name="infohash" value="aaaa2005aaaa2005aaaa2005aaaa2005aaaa2005"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:aaaa2005aaaa2005aaaa2005aaaa2005aaaa2005"/>
                                </item>
                            </channel></rss>"#
                        } else if !q.contains("2005") && q.contains("S01E01") {
                            r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
                                <item>
                                    <title>Doctor.Who.1963.S01E01.720p.WEB-DL</title>
                                    <size>1000000000</size>
                                    <category>5030</category>
                                    <jackettindexer>Tracker1963</jackettindexer>
                                    <torznab:attr name="seeders" value="300"/>
                                    <torznab:attr name="infohash" value="bbbb1963bbbb1963bbbb1963bbbb1963bbbb1963"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:bbbb1963bbbb1963bbbb1963bbbb1963bbbb1963"/>
                                </item>
                            </channel></rss>"#
                        } else {
                            "<rss><channel></channel></rss>"
                        }
                    }
                }),
            )
            .route(
                "/api/v2/auth/login",
                post(|| async {
                    (
                        StatusCode::OK,
                        [(header::SET_COOKIE, "SID=mock-sid; Path=/")],
                        "Ok.",
                    )
                }),
            )
            .route(
                "/api/v2/torrents/info",
                get(|| async { axum::Json(Vec::<serde_json::Value>::new()) }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base_url = format!("http://{}", addr);

        let config = Config {
            port: 3000,
            public_url: "http://localhost:3000".to_string(),
            jackett_url: base_url.clone(),
            jackett_api_key: "key".to_string(),
            qbittorrent_url: base_url,
            qbittorrent_username: "admin".to_string(),
            qbittorrent_password: "admin".to_string(),
            download_path: "/tmp".to_string(),
            retention_days: 0,
        };
        let db = Arc::new(DbClient::new(":memory:"));
        db.upsert_media_metadata(&MediaMetadata {
            imdb_id: "tt0436992".to_string(),
            media_type: "series".to_string(),
            name: "Doctor Who".to_string(),
            poster: None,
            background: None,
            logo: None,
            description: None,
            release_info: Some("2005–2022".to_string()),
            imdb_rating: None,
            country: Some("United Kingdom".to_string()),
        })
        .unwrap();

        let state = AppState {
            config: Arc::new(config.clone()),
            qbit: Arc::new(QbitClient::new(config)),
            http_client: reqwest::Client::new(),
            db,
            admin_session_token: "tok".to_string(),
            triggered_torrents: Arc::new(RwLock::new(HashSet::new())),
            resolved_trigger_hashes: Arc::new(RwLock::new(HashMap::new())),
            placeholder_bank: None,
            live_sessions: Arc::new(LiveSessionStore::default()),
        };

        let resp = build_media_streams(&state, "userkey", "tt0436992:1:1", true).await;

        let queries = seen_queries.lock().unwrap();
        assert_eq!(queries.len(), 4);
        let mut pass1 = queries[..2].to_vec();
        pass1.sort();
        assert_eq!(
            pass1,
            vec![
                "Doctor Who S01".to_string(),
                "Doctor Who S01E01".to_string()
            ]
        );
        let mut pass2 = queries[2..].to_vec();
        pass2.sort();
        assert_eq!(
            pass2,
            vec![
                "Doctor Who 2005 S01".to_string(),
                "Doctor Who 2005 S01E01".to_string()
            ]
        );

        assert_eq!(resp.streams.len(), 1);
        assert_eq!(resp.streams[0].name.as_deref(), Some("Qbit - Tracker2005"));
    }

    #[tokio::test]
    async fn series_search_does_not_fire_fallback_for_unambiguous_show() {
        use crate::db::MediaMetadata;
        use std::sync::Mutex;

        let seen_queries: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = seen_queries.clone();

        let app = Router::new()
            .route(
                "/api/v2.0/indexers/all/results/torznab/api",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let seen_clone = seen_clone.clone();
                    async move {
                        let q = params.get("q").cloned().unwrap_or_default();
                        seen_clone.lock().unwrap().push(q.clone());
                        if q.contains("S01E02") {
                            r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
                                <item>
                                    <title>Bad.Breaking.S01E02.1080p.WEB-DL</title>
                                    <size>1500000000</size>
                                    <category>5040</category>
                                    <jackettindexer>TrackerWrongShow</jackettindexer>
                                    <torznab:attr name="seeders" value="999"/>
                                    <torznab:attr name="infohash" value="1111000011110000111100001111000011110000"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:1111000011110000111100001111000011110000"/>
                                </item>
                                <item>
                                    <title>Breaking.Bad.S01E02.1080p.BluRay</title>
                                    <size>2000000000</size>
                                    <category>5040</category>
                                    <jackettindexer>TrackerValid</jackettindexer>
                                    <torznab:attr name="seeders" value="120"/>
                                    <torznab:attr name="infohash" value="2222000022220000222200002222000022220000"/>
                                    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:2222000022220000222200002222000022220000"/>
                                </item>
                            </channel></rss>"#
                        } else {
                            "<rss><channel></channel></rss>"
                        }
                    }
                }),
            )
            .route(
                "/api/v2/auth/login",
                post(|| async {
                    (
                        StatusCode::OK,
                        [(header::SET_COOKIE, "SID=mock-sid; Path=/")],
                        "Ok.",
                    )
                }),
            )
            .route(
                "/api/v2/torrents/info",
                get(|| async { axum::Json(Vec::<serde_json::Value>::new()) }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base_url = format!("http://{}", addr);

        let config = Config {
            port: 3000,
            public_url: "http://localhost:3000".to_string(),
            jackett_url: base_url.clone(),
            jackett_api_key: "key".to_string(),
            qbittorrent_url: base_url,
            qbittorrent_username: "admin".to_string(),
            qbittorrent_password: "admin".to_string(),
            download_path: "/tmp".to_string(),
            retention_days: 0,
        };
        let db = Arc::new(DbClient::new(":memory:"));
        db.upsert_media_metadata(&MediaMetadata {
            imdb_id: "tt0903747".to_string(),
            media_type: "series".to_string(),
            name: "Breaking Bad".to_string(),
            poster: None,
            background: None,
            logo: None,
            description: None,
            release_info: Some("2008–2013".to_string()),
            imdb_rating: None,
            country: Some("United States".to_string()),
        })
        .unwrap();

        let state = AppState {
            config: Arc::new(config.clone()),
            qbit: Arc::new(QbitClient::new(config)),
            http_client: reqwest::Client::new(),
            db,
            admin_session_token: "tok".to_string(),
            triggered_torrents: Arc::new(RwLock::new(HashSet::new())),
            resolved_trigger_hashes: Arc::new(RwLock::new(HashMap::new())),
            placeholder_bank: None,
            live_sessions: Arc::new(LiveSessionStore::default()),
        };

        let resp = build_media_streams(&state, "userkey", "tt0903747:1:2", true).await;

        let mut queries = seen_queries.lock().unwrap().clone();
        queries.sort();
        assert_eq!(
            queries,
            vec![
                "Breaking Bad S01".to_string(),
                "Breaking Bad S01E02".to_string(),
            ]
        );

        assert_eq!(resp.streams.len(), 1);
        assert_eq!(resp.streams[0].name.as_deref(), Some("Qbit - TrackerValid"));
    }
}
