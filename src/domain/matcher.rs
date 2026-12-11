use super::parser::{
    clean_movie_title, is_definitely_not_full_season, is_definitely_wrong_episode,
    is_non_video_release, is_unambiguous_series_release, is_video_file, normalize_imdb_id,
    parse_file_episode, parse_movie_release, title_words,
};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use strsim::levenshtein;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextEpisodeMatch {
    pub file_vec_idx: usize,
    pub season: u32,
    pub episode: u32,
}

fn split_segments(path: &str) -> Vec<&str> {
    path.split(['/', '\\']).filter(|s| !s.is_empty()).collect()
}

fn parent_dir_key(path: &str) -> String {
    let segs = split_segments(path);
    if segs.len() <= 1 {
        return String::new();
    }
    segs[..segs.len() - 1].join("/").to_lowercase()
}

fn normalize_alnum_lower(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn tokenize_stem(basename: &str) -> HashSet<String> {
    let stem = basename.rsplit_once('.').map_or(basename, |(s, _)| s);
    stem.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn is_extra_or_sample_relative_to(
    candidate_name: &str,
    candidate_size: u64,
    current_name: &str,
    current_size: u64,
) -> bool {
    let cand_segs = split_segments(candidate_name);
    let cur_segs = split_segments(current_name);

    if cand_segs.is_empty() {
        return true;
    }

    let cur_parents_norm: HashSet<String> = if cur_segs.len() > 1 {
        cur_segs[..cur_segs.len() - 1]
            .iter()
            .map(|s| normalize_alnum_lower(s))
            .collect()
    } else {
        HashSet::new()
    };

    if cand_segs.len() > 1 {
        for seg in &cand_segs[..cand_segs.len() - 1] {
            let norm = normalize_alnum_lower(seg);
            if !cur_parents_norm.contains(&norm)
                && matches!(
                    norm.as_str(),
                    "sample"
                        | "samples"
                        | "extra"
                        | "extras"
                        | "bonus"
                        | "bonuses"
                        | "featurette"
                        | "featurettes"
                        | "special"
                        | "specials"
                        | "sp"
                        | "sps"
                        | "ova"
                        | "ovas"
                        | "oad"
                        | "oads"
                        | "ncop"
                        | "nced"
                        | "pv"
                        | "pvs"
                        | "trailer"
                        | "trailers"
                        | "promo"
                        | "promos"
                        | "preview"
                        | "previews"
                        | "menu"
                        | "menus"
                        | "scans"
                        | "ost"
                        | "cd"
                        | "cds"
                        | "creditless"
                )
            {
                return true;
            }
        }
    }

    let cand_basename = cand_segs[cand_segs.len() - 1];
    let cur_basename = cur_segs.last().copied().unwrap_or("");
    let cand_tokens = tokenize_stem(cand_basename);
    let cur_tokens = tokenize_stem(cur_basename);

    for token in &cand_tokens {
        if cur_tokens.contains(token) {
            continue;
        }
        if matches!(token.as_str(), "ncop" | "nced" | "creditless") {
            return true;
        }
        if matches!(
            token.as_str(),
            "sample" | "trailer" | "teaser" | "preview" | "promo" | "featurette" | "menu"
        ) && current_size > 0
            && candidate_size.saturating_mul(4) < current_size
        {
            return true;
        }
    }

    false
}

pub fn find_next_episode_file(
    files: &[(&str, u64)],
    torrent_name: Option<&str>,
    current_file_vec_idx: usize,
    season: u32,
    episode: u32,
) -> Option<NextEpisodeMatch> {
    if current_file_vec_idx >= files.len() {
        return None;
    }

    let video_count = files
        .iter()
        .filter(|&&(name, _)| is_video_file(name))
        .count();
    if video_count < 2 {
        return None;
    }

    if let Some(tname) = torrent_name.map(str::trim).filter(|s| !s.is_empty())
        && is_definitely_not_full_season(tname, season)
    {
        return None;
    }

    let (current_name, current_size) = files[current_file_vec_idx];
    let current_parent_key = parent_dir_key(current_name);
    let current_info = parse_file_episode(current_name);

    let next_episode = if let Some(info) = current_info
        && info.from_basename
        && episode >= info.ep_start
        && episode <= info.ep_end
        && info.ep_end.saturating_sub(info.ep_start) <= 3
    {
        info.ep_end.checked_add(1)?
    } else {
        episode.checked_add(1)?
    };

    let candidates: Vec<(usize, u64, bool, super::parser::EpisodeInfo)> = files
        .iter()
        .enumerate()
        .filter_map(|(idx, &(name, size))| {
            if idx == current_file_vec_idx || !is_video_file(name) {
                return None;
            }
            if is_extra_or_sample_relative_to(name, size, current_name, current_size) {
                return None;
            }
            let info = parse_file_episode(name)?;
            let same_parent = parent_dir_key(name) == current_parent_key;
            if !info.from_basename && same_parent {
                return None;
            }
            Some((idx, size, same_parent, info))
        })
        .collect();

    let find_candidate = |target_season: u32,
                          target_episode: u32,
                          require_explicit_season: bool|
     -> Option<NextEpisodeMatch> {
        candidates
            .iter()
            .rev()
            .filter(|(_, _, _, info)| {
                let season_ok = match info.season_ranges {
                    Some(ref ranges) => ranges
                        .iter()
                        .any(|&(s, e)| target_season >= s && target_season <= e),
                    None => !require_explicit_season,
                };
                season_ok && target_episode >= info.ep_start && target_episode <= info.ep_end
            })
            .max_by_key(|&&(_, size, same_parent, ref info)| {
                (info.from_basename, same_parent, size)
            })
            .map(|&(file_vec_idx, _, _, _)| NextEpisodeMatch {
                file_vec_idx,
                season: target_season,
                episode: target_episode,
            })
    };

    if let Some(matched) = find_candidate(season, next_episode, false) {
        return Some(matched);
    }

    if season >= 1
        && let Some(next_season) = season.checked_add(1)
    {
        let has_later_in_current_season = candidates.iter().any(|(_, _, _, info)| {
            let in_current_season = match info.season_ranges {
                Some(ref ranges) => ranges.iter().any(|&(s, e)| season >= s && season <= e),
                None => true,
            };
            in_current_season && info.ep_end >= next_episode
        });

        if !has_later_in_current_season {
            return find_candidate(next_season, 1, true);
        }
    }

    None
}

pub fn find_best_file_match(
    files: &[(&str, u64)],
    expected_title: &str,
    is_series: bool,
    season: u32,
    episode: u32,
) -> Option<usize> {
    let mut valid_files: Vec<(usize, &str, u64)> = files
        .iter()
        .enumerate()
        .filter(|&(_, &(name, _))| {
            is_video_file(name)
                && !(is_series && is_definitely_wrong_episode(name, season, episode))
        })
        .map(|(idx, &(name, size))| (idx, name, size))
        .collect();

    if valid_files.is_empty() {
        valid_files = files
            .iter()
            .enumerate()
            .filter(|&(_, &(name, _))| is_video_file(name))
            .map(|(idx, &(name, size))| (idx, name, size))
            .collect();
    }

    let expected_lower = expected_title.to_lowercase();
    let expected_tokens: Vec<&str> = expected_lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();

    valid_files
        .into_iter()
        .min_by_key(|&(_, name, size)| {
            let basename = name.rsplit(['/', '\\']).next().unwrap_or(name);
            let filename_lower = basename.to_lowercase();
            let filename_tokens: Vec<&str> = filename_lower
                .split(|c: char| !c.is_alphanumeric())
                .filter(|s| !s.is_empty())
                .collect();

            let total_distance: usize = expected_tokens
                .iter()
                .map(|expected_token| {
                    filename_tokens
                        .iter()
                        .map(|ft| levenshtein(expected_token, ft))
                        .min()
                        .unwrap_or(expected_token.len())
                })
                .sum();

            (total_distance, std::cmp::Reverse(size))
        })
        .map(|(idx, _, _)| idx)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MovieMatchRank {
    Exact = 0,
    CloseYear = 1,
    TitleOnly = 2,
}

static AKA_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[\s._])(?i:a\.?k\.?a\.?)(?:$|[\s._])").unwrap());

fn is_edition_or_release_word(word: &str) -> bool {
    matches!(
        word,
        "extended"
            | "unrated"
            | "uncut"
            | "remastered"
            | "restored"
            | "imax"
            | "theatrical"
            | "directors"
            | "director"
            | "special"
            | "ultimate"
            | "collectors"
            | "collector"
            | "anniversary"
            | "final"
            | "open"
            | "matte"
            | "edition"
            | "cut"
            | "version"
            | "proper"
            | "repack"
            | "internal"
            | "limited"
            | "hybrid"
            | "criterion"
            | "multi"
            | "dual"
            | "audio"
            | "dubbed"
            | "subbed"
            | "french"
            | "truefrench"
            | "german"
            | "spanish"
            | "italian"
            | "complete"
            | "cam"
            | "ts"
            | "tc"
            | "3d"
            | "dc"
    ) || is_ordinal(word)
}

/// Matches ordinal tokens such as `10th`, `25th`, `1st` (used in anniversary editions).
fn is_ordinal(word: &str) -> bool {
    let digits_end = word
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(word.len());
    digits_end > 0 && matches!(&word[digits_end..], "st" | "nd" | "rd" | "th")
}

fn strip_leading_article(words: &[String]) -> &[String] {
    if words.len() > 1 && matches!(words[0].as_str(), "the" | "a" | "an") {
        &words[1..]
    } else {
        words
    }
}

fn split_title_segments(parsed_title: &str) -> Vec<&str> {
    let mut segments = vec![parsed_title];
    if parsed_title.contains('/') {
        for part in parsed_title.split('/') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                segments.push(trimmed);
            }
        }
    }
    for part in AKA_SPLIT_RE.split(parsed_title) {
        let trimmed = part.trim();
        if !trimmed.is_empty() && trimmed != parsed_title {
            segments.push(trimmed);
        }
    }
    segments
}

fn titles_match(parsed_title: &str, expected_title: &str) -> bool {
    let expected_clean = clean_movie_title(expected_title);
    if expected_clean.is_empty() {
        return false;
    }
    let expected_alt_clean = expected_title
        .contains('&')
        .then(|| clean_movie_title(&expected_title.replace('&', " ")))
        .filter(|s| !s.is_empty());

    let expected_words = title_words(expected_title);
    let expected_word_set: HashSet<&str> = expected_words.iter().map(String::as_str).collect();
    let expected_no_article = strip_leading_article(&expected_words).concat();

    for segment in split_title_segments(parsed_title) {
        let seg_clean = clean_movie_title(segment);
        if seg_clean == expected_clean
            || expected_alt_clean
                .as_deref()
                .is_some_and(|alt| seg_clean == alt)
        {
            return true;
        }

        let mut words = title_words(segment);
        while let Some(last) = words.last() {
            if is_edition_or_release_word(last) && !expected_word_set.contains(last.as_str()) {
                words.pop();
            } else {
                break;
            }
        }

        let peeled_clean = words.concat();
        if peeled_clean == expected_clean
            || expected_alt_clean
                .as_deref()
                .is_some_and(|alt| peeled_clean == alt)
        {
            return true;
        }

        let cand_no_article = strip_leading_article(&words).concat();
        if cand_no_article.len() >= 4
            && expected_no_article.len() >= 4
            && cand_no_article == expected_no_article
        {
            return true;
        }
    }

    false
}

/// Validates and ranks a candidate movie release against expected Cinemeta metadata.
/// Returns `None` if the release should be filtered out as a mismatch or non-movie release.
pub fn match_movie_release(
    release_title: &str,
    release_imdb_id: Option<&str>,
    release_categories: &[u32],
    release_year_attr: Option<u32>,
    expected_title: &str,
    expected_year: Option<u32>,
    expected_imdb_id: &str,
) -> Option<MovieMatchRank> {
    if !release_categories.is_empty() {
        let has_movie_or_other_cat = release_categories.iter().any(|&cat| {
            (2000..=2999).contains(&cat) || cat == 5070 || (8000..=8999).contains(&cat)
        });
        if !has_movie_or_other_cat {
            return None;
        }
    }

    if is_unambiguous_series_release(release_title)
        || is_non_video_release(release_title, expected_title)
    {
        return None;
    }

    if let (Some(got_imdb), Some(want_imdb)) = (
        release_imdb_id.and_then(normalize_imdb_id),
        normalize_imdb_id(expected_imdb_id),
    ) {
        return (got_imdb == want_imdb).then_some(MovieMatchRank::Exact);
    }

    let parsed = parse_movie_release(release_title);
    if !titles_match(&parsed.title, expected_title) {
        return None;
    }

    let parsed_year = parsed.year.or(release_year_attr);
    match (expected_year, parsed_year) {
        (Some(exp), Some(got)) => match exp.abs_diff(got) {
            0 => Some(MovieMatchRank::Exact),
            1 => Some(MovieMatchRank::CloseYear),
            _ => None,
        },
        (Some(_), None) | (None, _) => Some(MovieMatchRank::TitleOnly),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_requested_episode_from_avatar_season_pack_despite_smaller_size() {
        let files = vec![
            ("[TGx]Downloaded from torrentgalaxy.to .txt", 479),
            (
                "Avatar.The.Last.Airbender.S01.COMPLETE.1080p.NF.WEB-DL.DDP5.1.x264-LiTTLEBLUEMAN[TGx]/Avatar.The.Last.Airbender.S01E01.Aang.1080p.NF.WEB-DL.DDP5.1.x264-NTb.mkv",
                2_555_000_000,
            ),
            (
                "Avatar.The.Last.Airbender.S01.COMPLETE.1080p.NF.WEB-DL.DDP5.1.x264-LiTTLEBLUEMAN[TGx]/Avatar.The.Last.Airbender.S01E02.Warriors.1080p.NF.WEB-DL.DDP5.1.x264-NTb.mkv",
                1_900_000_000,
            ),
            (
                "Avatar.The.Last.Airbender.S01.COMPLETE.1080p.NF.WEB-DL.DDP5.1.x264-LiTTLEBLUEMAN[TGx]/Avatar.The.Last.Airbender.S01E08.Legends.1080p.NF.WEB-DL.DDP5.1.x264-NTb.mkv",
                3_414_000_000,
            ),
            ("NEW upcoming releases by Xclusive.txt", 71),
        ];

        let matched = find_best_file_match(&files, "Avatar: The Last Airbender S01E02", true, 1, 2);
        assert_eq!(matched, Some(2));
    }

    #[test]
    fn picks_requested_episode_from_bocchi_season_pack() {
        let files = vec![
            (
                "Bocchi.The.Rock.S01.1080p.BluRay.AV1.Opus.2.0-dAV1nci/Bocchi.The.Rock.S01E01.1080p.BluRay.AV1.Opus.2.0-dAV1nci.mkv",
                263_313_996,
            ),
            (
                "Bocchi.The.Rock.S01.1080p.BluRay.AV1.Opus.2.0-dAV1nci/Bocchi.The.Rock.S01E02.1080p.BluRay.AV1.Opus.2.0-dAV1nci.mkv",
                270_033_864,
            ),
            (
                "Bocchi.The.Rock.S01.1080p.BluRay.AV1.Opus.2.0-dAV1nci/Bocchi.The.Rock.S01E03.1080p.BluRay.AV1.Opus.2.0-dAV1nci.mkv",
                314_039_932,
            ),
        ];

        let matched = find_best_file_match(&files, "Bocchi the Rock! S01E02", true, 1, 2);
        assert_eq!(matched, Some(1));
    }

    #[test]
    fn picks_requested_episode_with_bare_numbering_and_folder_ranges() {
        let bare_files = vec![
            ("Show.S01/01 - Pilot.mkv", 500_000_000),
            ("Show.S01/02 - Warriors.mkv", 350_000_000),
            ("Show.S01/03 - Omashu.mkv", 450_000_000),
        ];
        assert_eq!(
            find_best_file_match(&bare_files, "Show S01E02", true, 1, 2),
            Some(1)
        );

        let folder_range_files = vec![
            ("Show.S01E01-E08/Show.S01E01.mkv", 500_000_000),
            ("Show.S01E01-E08/Show.S01E02.mkv", 350_000_000),
        ];
        assert_eq!(
            find_best_file_match(&folder_range_files, "Show S01E02", true, 1, 2),
            Some(1)
        );
    }

    #[test]
    fn finds_next_episode_across_season_pack_conventions() {
        let standard_files = vec![
            ("Show.S01.1080p/Show.S01E01.mkv", 1_000_000_000),
            ("Show.S01.1080p/Show.S01E02.mkv", 1_100_000_000),
            ("Show.S01.1080p/Show.S01E03.mkv", 950_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&standard_files, Some("Show.S01.1080p"), 0, 1, 1),
            Some(NextEpisodeMatch {
                file_vec_idx: 1,
                season: 1,
                episode: 2,
            })
        );

        let subsplease_files = vec![
            (
                "[SubsPlease] Show (01-12)/[SubsPlease] Show - 01 (1080p).mkv",
                400_000_000,
            ),
            (
                "[SubsPlease] Show (01-12)/[SubsPlease] Show - 02 (1080p).mkv",
                420_000_000,
            ),
        ];
        assert_eq!(
            find_next_episode_file(
                &subsplease_files,
                Some("[SubsPlease] Show (01-12)"),
                0,
                1,
                1
            ),
            Some(NextEpisodeMatch {
                file_vec_idx: 1,
                season: 1,
                episode: 2,
            })
        );

        let bare_files = vec![
            ("Show.S01/01 - Pilot.mkv", 500_000_000),
            ("Show.S01/02 - Warriors.mkv", 450_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&bare_files, Some("Show.S01"), 0, 1, 1),
            Some(NextEpisodeMatch {
                file_vec_idx: 1,
                season: 1,
                episode: 2,
            })
        );

        let ax_b_files = vec![
            ("Show.1x01.mkv", 500_000_000),
            ("Show.1x02.mkv", 500_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&ax_b_files, None, 0, 1, 1),
            Some(NextEpisodeMatch {
                file_vec_idx: 1,
                season: 1,
                episode: 2,
            })
        );

        let ep_files = vec![
            ("E01_Pilot.mkv", 500_000_000),
            ("E02_Next.mkv", 500_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&ep_files, None, 0, 1, 1),
            Some(NextEpisodeMatch {
                file_vec_idx: 1,
                season: 1,
                episode: 2,
            })
        );
    }

    #[test]
    fn finale_returns_none_and_never_falls_back_to_extras_or_wrong_episode() {
        let files = vec![
            ("Show.S01/Show.S01E01.mkv", 1_000_000_000),
            ("Show.S01/Show.S01E02.mkv", 1_000_000_000),
            ("Show.S01/Extras/Trailer.mkv", 50_000_000),
            ("Show.S01/Bonus.mkv", 60_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&files, Some("Show.S01"), 1, 1, 2),
            None
        );
    }

    #[test]
    fn multi_season_pack_handles_finale_transition_and_gaps() {
        let explicit_files = vec![
            ("Show.S01-S02/Show.S01E08.mkv", 1_000_000_000),
            ("Show.S01-S02/Show.S02E01.mkv", 1_000_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&explicit_files, Some("Show.S01-S02"), 0, 1, 8),
            Some(NextEpisodeMatch {
                file_vec_idx: 1,
                season: 2,
                episode: 1,
            })
        );

        let nested_files = vec![
            ("Show.S01-S03/Season 1/08.mkv", 900_000_000),
            ("Show.S01-S03/Season 2/01.mkv", 950_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&nested_files, Some("Show.S01-S03"), 0, 1, 8),
            Some(NextEpisodeMatch {
                file_vec_idx: 1,
                season: 2,
                episode: 1,
            })
        );

        let gap_files = vec![
            ("Show.S01-S02/Show.S01E04.mkv", 1_000_000_000),
            ("Show.S01-S02/Show.S01E06.mkv", 1_000_000_000),
            ("Show.S01-S02/Show.S02E01.mkv", 1_000_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&gap_files, Some("Show.S01-S02"), 0, 1, 4),
            None
        );

        // Flat bare-numbered season pack finale must not wrap back to episode 1 as S02E01
        let flat_bare = vec![
            ("01 - Pilot.mkv", 500_000_000),
            ("08 - Finale.mkv", 500_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&flat_bare, Some("Show.S01"), 1, 1, 8),
            None
        );

        // Season 0 specials finale must not jump to S01E01
        let specials_and_s1 = vec![
            ("Show.S00E02.OVA.mkv", 500_000_000),
            ("Show.S01E01.mkv", 500_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&specials_and_s1, Some("Show.S00-S01"), 0, 0, 2),
            None
        );
    }

    #[test]
    fn double_episode_file_triggers_following_episode() {
        let files = vec![
            ("Show.S01/Show.S01E01-E02.mkv", 2_000_000_000),
            ("Show.S01/Show.S01E03.mkv", 1_000_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&files, Some("Show.S01"), 0, 1, 1),
            Some(NextEpisodeMatch {
                file_vec_idx: 1,
                season: 1,
                episode: 3,
            })
        );
    }

    #[test]
    fn single_episode_torrent_returns_none() {
        let single = vec![("Show.S01E01.1080p.mkv", 1_500_000_000)];
        assert_eq!(
            find_next_episode_file(&single, Some("Show.S01E01.1080p"), 0, 1, 1),
            None
        );

        let with_sample = vec![
            ("Show.S01E01.1080p/Show.S01E01.1080p.mkv", 1_500_000_000),
            ("Show.S01E01.1080p/Sample/sample.mkv", 25_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&with_sample, Some("Show.S01E01.1080p"), 0, 1, 1),
            None
        );
    }

    #[test]
    fn filters_extras_and_samples_while_keeping_legit_titles() {
        let extra_files = vec![
            ("Show.S01/Show.S01E01.mkv", 1_000_000_000),
            ("Show.S01/Extras/NCED - 02.mkv", 120_000_000),
            ("Show.S01/Show.S01E02.Sample.mkv", 30_000_000),
            ("Show.S01/Show.S01E02.mkv", 1_000_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&extra_files, Some("Show.S01"), 0, 1, 1),
            Some(NextEpisodeMatch {
                file_vec_idx: 3,
                season: 1,
                episode: 2,
            })
        );

        let no_real_ep2 = vec![
            ("Show.S01/Show.S01E01.mkv", 1_000_000_000),
            ("Show.S01/Extras/NCED - 02.mkv", 120_000_000),
            ("Show.S01/Show.S01E02.Sample.mkv", 30_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&no_real_ep2, Some("Show.S01"), 0, 1, 1),
            None
        );

        // Show legitimately named "Extras"
        let show_named_extras = vec![
            ("Extras.S01/Extras.S01E01.mkv", 500_000_000),
            ("Extras.S01/Extras.S01E02.mkv", 520_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&show_named_extras, Some("Extras.S01"), 0, 1, 1),
            Some(NextEpisodeMatch {
                file_vec_idx: 1,
                season: 1,
                episode: 2,
            })
        );

        // Full-sized episode titled "The Sample"
        let sample_title_ep = vec![
            ("Show.S01/Show.S01E01.Pilot.mkv", 500_000_000),
            ("Show.S01/Show.S01E02.The.Sample.mkv", 450_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&sample_title_ep, Some("Show.S01"), 0, 1, 1),
            Some(NextEpisodeMatch {
                file_vec_idx: 1,
                season: 1,
                episode: 2,
            })
        );
    }

    #[test]
    fn handles_per_episode_subfolders_and_ignores_range_folder_extras() {
        let per_ep_subfolders = vec![
            ("Show.S01/Show.S01E01/movie.mkv", 1_000_000_000),
            ("Show.S01/Show.S01E02/movie.mkv", 1_050_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&per_ep_subfolders, Some("Show.S01"), 0, 1, 1),
            Some(NextEpisodeMatch {
                file_vec_idx: 1,
                season: 1,
                episode: 2,
            })
        );

        let range_folder_extra = vec![
            ("Show.S01E01-E08/Show.S01E01.mkv", 1_000_000_000),
            ("Show.S01E01-E08/Bonus.mkv", 100_000_000),
        ];
        assert_eq!(
            find_next_episode_file(&range_folder_extra, Some("Show.S01E01-E08"), 0, 1, 1),
            None
        );
    }

    #[test]
    fn matches_and_ranks_la_la_land_while_rejecting_false_positives() {
        let match_lalaland = |title: &str, imdb: Option<&str>, cats: &[u32], year: Option<u32>| {
            match_movie_release(
                title,
                imdb,
                cats,
                year,
                "La La Land",
                Some(2016),
                "tt3783958",
            )
        };

        // Valid movie releases
        assert_eq!(
            match_lalaland(
                "La.La.Land.2016.1080p.BluRay.x264-SPARKS",
                None,
                &[2040],
                None
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_lalaland(
                "[YTS.MX] La La Land (2016) [2160p] [4K] [BluRay] [5.1] [YTS]",
                Some("3783958"),
                &[2045],
                Some(2016)
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_lalaland(
                "La.La.Land.2016.1080p.BluRay.REMUX.AVC.FLAC.5.1",
                None,
                &[2040],
                None
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_lalaland(
                "La La Land / Ла-Ла Ленд (2016) BDRip 1080p",
                None,
                &[2040],
                None
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_lalaland("La La Land Extended Edition (2016) 1080p", None, &[], None),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_lalaland("La.La.Land.2017.1080p.BluRay.x264", None, &[2040], None),
            Some(MovieMatchRank::CloseYear)
        );
        assert_eq!(
            match_lalaland("La.La.Land.1080p.BluRay.x264", None, &[2040], None),
            Some(MovieMatchRank::TitleOnly)
        );

        // False positives that must be rejected
        assert_eq!(
            match_lalaland("Landman.S01E01.1080p.WEB-DL", None, &[2040], None),
            None
        );
        assert_eq!(
            match_lalaland("Borderlands.2024.1080p.WEB-DL", None, &[2040], None),
            None
        );
        assert_eq!(
            match_lalaland("Land.of.Bad.2024.1080p.BluRay", None, &[2040], None),
            None
        );
        assert_eq!(
            match_lalaland("Land.2021.1080p.BluRay", None, &[2040], None),
            None
        );
        assert_eq!(
            match_lalaland("Zombieland.2009.1080p.BluRay", None, &[2040], None),
            None
        );
        assert_eq!(
            match_lalaland("La.Casa.de.Papel.S01.1080p", None, &[2040], None),
            None
        );
        assert_eq!(
            match_lalaland("La.La.Land.2010.S01E01.1080p", None, &[2040], None),
            None
        );
        assert_eq!(
            match_lalaland(
                "La.La.Land.2016.Original.Motion.Picture.Soundtrack.FLAC",
                None,
                &[2000],
                None
            ),
            None
        );
        assert_eq!(
            match_lalaland("La.La.Land.2016.OST.MP3", None, &[2000], None),
            None
        );
        assert_eq!(
            match_lalaland("La.La.Land.XXX.Parody.2017.1080p", None, &[2040], None),
            None
        );
        assert_eq!(
            match_lalaland("Welcome.to.La.La.Land.2016.1080p", None, &[2040], None),
            None
        );
        assert_eq!(
            match_lalaland(
                "La.La.Land.2016.1080p.BluRay",
                Some("tt9999999"),
                &[2040],
                None
            ),
            None
        );
        assert_eq!(
            match_lalaland("La.La.Land.2016.FLAC", None, &[3000], None),
            None
        );
    }

    #[test]
    fn handles_short_year_punctuated_accented_and_remake_movie_titles() {
        // Short titles
        assert_eq!(
            match_movie_release(
                "Up.2009.1080p.BluRay.x264",
                None,
                &[2040],
                None,
                "Up",
                Some(2009),
                "tt1049413"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Up.in.the.Air.2009.1080p.BluRay",
                None,
                &[2040],
                None,
                "Up",
                Some(2009),
                "tt1049413"
            ),
            None
        );
        assert_eq!(
            match_movie_release(
                "It.2017.1080p.BluRay",
                None,
                &[2040],
                None,
                "It",
                Some(2017),
                "tt1396484"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Her.2013.1080p.BluRay",
                None,
                &[2040],
                None,
                "Her",
                Some(2013),
                "tt1798709"
            ),
            Some(MovieMatchRank::Exact)
        );

        // Year-in-title movies
        assert_eq!(
            match_movie_release(
                "1917.2019.1080p.BluRay.x264",
                None,
                &[2040],
                None,
                "1917",
                Some(2019),
                "tt8579674"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Blade.Runner.2049.2017.2160p.UHD",
                None,
                &[2045],
                None,
                "Blade Runner 2049",
                Some(2017),
                "tt1856101"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Blade.Runner.2049.1080p.WEB-DL",
                None,
                &[2040],
                None,
                "Blade Runner 2049",
                Some(2017),
                "tt1856101"
            ),
            Some(MovieMatchRank::TitleOnly)
        );
        assert_eq!(
            match_movie_release(
                "2001.A.Space.Odyssey.1968.1080p.BluRay",
                None,
                &[2040],
                None,
                "2001: A Space Odyssey",
                Some(1968),
                "tt0062622"
            ),
            Some(MovieMatchRank::Exact)
        );

        // Punctuation, accents, articles, & and remakes
        assert_eq!(
            match_movie_release(
                "WALL.E.2008.1080p.BluRay",
                None,
                &[2040],
                None,
                "WALL·E",
                Some(2008),
                "tt0910970"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Oceans.Eleven.2001.1080p.BluRay",
                None,
                &[2040],
                None,
                "Ocean's Eleven",
                Some(2001),
                "tt0240772"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Dont.Look.Up.2021.1080p.NF.WEB-DL",
                None,
                &[2040],
                None,
                "Don't Look Up",
                Some(2021),
                "tt11286314"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Spider-Man.No.Way.Home.2021.1080p.BluRay",
                None,
                &[2040],
                None,
                "Spider-Man: No Way Home",
                Some(2021),
                "tt10872600"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Amelie.2001.1080p.BluRay",
                None,
                &[2040],
                None,
                "Amélie",
                Some(2001),
                "tt0211915"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Fast.and.Furious.2009.1080p.BluRay",
                None,
                &[2040],
                None,
                "Fast & Furious",
                Some(2009),
                "tt1013752"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Fast.Furious.2009.1080p.BluRay",
                None,
                &[2040],
                None,
                "Fast & Furious",
                Some(2009),
                "tt1013752"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Face.Off.1997.1080p.BluRay",
                None,
                &[2040],
                None,
                "Face/Off",
                Some(1997),
                "tt0119094"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Matrix.1999.1080p.BluRay",
                None,
                &[2040],
                None,
                "The Matrix",
                Some(1999),
                "tt0133093"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "xXx.2002.1080p.BluRay",
                None,
                &[2040],
                None,
                "xXx",
                Some(2002),
                "tt0295701"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Dune.1984.1080p.BluRay",
                None,
                &[2040],
                None,
                "Dune",
                Some(2021),
                "tt1160419"
            ),
            None
        );
        assert_eq!(
            match_movie_release(
                "Dune.2021.1080p.BluRay",
                None,
                &[2040],
                None,
                "Dune",
                Some(2021),
                "tt1160419"
            ),
            Some(MovieMatchRank::Exact)
        );
    }

    #[test]
    fn applies_year_after_quality_tag_and_peels_low_quality_source_tags() {
        let dune = |title: &str| {
            match_movie_release(title, None, &[2045], None, "Dune", Some(2021), "tt1160419")
        };
        assert_eq!(dune("Dune.UHD.1984.2160p.BluRay"), None);
        assert_eq!(
            dune("Dune.4K.2021.2160p.UHD.BluRay"),
            Some(MovieMatchRank::Exact)
        );

        let kill_cam = |title: &str| {
            match_movie_release(
                title,
                None,
                &[2040],
                None,
                "Kill Cam",
                Some(2024),
                "tt0000001",
            )
        };
        assert_eq!(
            kill_cam("Kill.Cam.2024.1080p.WEB-DL"),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(kill_cam("Kill.2024.1080p.WEB-DL"), None);

        assert_eq!(
            match_movie_release(
                "Some.Movie.CAM.x264",
                None,
                &[2040],
                None,
                "Some Movie",
                Some(2024),
                "tt0000002"
            ),
            Some(MovieMatchRank::TitleOnly)
        );
    }

    #[test]
    fn peels_anniversary_ordinal_3d_and_dc_edition_tags() {
        let lalaland = |title: &str| {
            match_movie_release(
                title,
                None,
                &[2045],
                None,
                "La La Land",
                Some(2016),
                "tt3783958",
            )
        };
        assert_eq!(
            lalaland("La.La.Land.10th.Anniversary.Edition.2016.2160p.UHD"),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            lalaland("La.La.Land.3D.2016.1080p.BluRay.Half-SBS"),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            lalaland("La.La.Land.DC.2016.1080p.BluRay"),
            Some(MovieMatchRank::Exact)
        );

        // Ordinals that are part of the real title must still be required
        assert_eq!(
            match_movie_release(
                "Friday.the.13th.1980.1080p.BluRay",
                None,
                &[2040],
                None,
                "Friday the 13th",
                Some(1980),
                "tt0080761"
            ),
            Some(MovieMatchRank::Exact)
        );
        assert_eq!(
            match_movie_release(
                "Friday.1995.1080p.BluRay",
                None,
                &[2040],
                None,
                "Friday the 13th",
                Some(1980),
                "tt0080761"
            ),
            None
        );
    }

    #[test]
    fn rejects_trailers_and_samples_even_with_matching_imdb_id() {
        let lalaland = |title: &str| {
            match_movie_release(
                title,
                Some("tt3783958"),
                &[2040],
                Some(2016),
                "La La Land",
                Some(2016),
                "tt3783958",
            )
        };
        assert_eq!(lalaland("La.La.Land.2016.Official.Trailer.1080p"), None);
        assert_eq!(lalaland("La.La.Land.2016.1080p.BluRay.Sample"), None);
        assert_eq!(lalaland("La.La.Land.2016.Featurettes.1080p"), None);
        assert_eq!(
            lalaland("La.La.Land.2016.1080p.BluRay"),
            Some(MovieMatchRank::Exact)
        );

        // Token belonging to the real title is allowed
        assert_eq!(
            match_movie_release(
                "The.Sample.2023.1080p.WEB-DL",
                None,
                &[2040],
                None,
                "The Sample",
                Some(2023),
                "tt0000003"
            ),
            Some(MovieMatchRank::Exact)
        );
    }

    #[test]
    fn distinguishes_sequels_and_franchise_entries() {
        let releases = [
            "Paddington.2014.1080p.BluRay.x264",
            "Paddington.2.2017.1080p.BluRay.x264",
            "Paddington.in.Peru.2024.1080p.WEB-DL",
            "Paddington.1-3.Collection.1080p.BluRay",
        ];
        let matches = |title: &str, year: u32, imdb: &str| -> Vec<Option<MovieMatchRank>> {
            releases
                .iter()
                .map(|r| match_movie_release(r, None, &[2040], None, title, Some(year), imdb))
                .collect()
        };

        assert_eq!(
            matches("Paddington", 2014, "tt1109624"),
            vec![Some(MovieMatchRank::Exact), None, None, None]
        );
        assert_eq!(
            matches("Paddington 2", 2017, "tt4468740"),
            vec![None, Some(MovieMatchRank::Exact), None, None]
        );
        assert_eq!(
            matches("Paddington in Peru", 2024, "tt5822536"),
            vec![None, None, Some(MovieMatchRank::Exact), None]
        );
    }
}
