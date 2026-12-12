use regex::Regex;
use std::sync::LazyLock;

static SXX_EXX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^A-Z0-9])S(\d+)[.\s_-]*E(\d+)(?:(?:-?E|-)(\d+))?(?:V\d+)?(?:[^A-Z0-9]|$)")
        .unwrap()
});
static AX_B_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s_.\[\(\-])(\d+)X(\d+)(?:-(\d+))?(?:[\s_.\]\)\-]|$)").unwrap()
});
static EP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:^|[^A-Z0-9])(?:E|EP|EPISODE)[.\s_-]*(\d+)(?:(?:-?E|-)(\d+))?(?:V\d+)?(?:[^A-Z0-9]|$)",
    )
    .unwrap()
});
static SEASON_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:^|[^A-Z0-9])(?:S|SEASON)[.\s_-]*(\d+)(?:(?:[\s._-]*(?:TO[\s._-]*)?S|-)(\d+))?(?:[^A-Z0-9]|$)",
    )
    .unwrap()
});
static BARE_LEADING_EP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d{1,3})(?:-(\d{1,3}))?(?:V\d+)?(?:[.\s_-]+[^0-9]|[.\s_-]*$)").unwrap()
});
static BARE_DASH_EP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\s)-\s+(\d{1,3})(?:-(\d{1,3}))?(?:V\d+)?(?:\s|\[|\(|$|_|\.)").unwrap()
});
static BARE_BRACKET_EP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[(\d{1,3})(?:-(\d{1,3}))?(?:V\d+)?\]").unwrap());

const VIDEO_EXTENSIONS: [&str; 5] = ["mp4", "mkv", "avi", "webm", "mov"];

pub fn is_video_file(name: &str) -> bool {
    let Some(ext) = name.rsplit('.').next() else {
        return false;
    };
    if name == ext {
        return false;
    }
    let ext_lower = ext.to_lowercase();
    VIDEO_EXTENSIONS.iter().any(|&v| v == ext_lower)
}

fn strip_video_extension(name: &str) -> &str {
    if is_video_file(name)
        && let Some((stem, _)) = name.rsplit_once('.')
    {
        return stem;
    }
    name
}

fn is_likely_non_episode_number(num: u32) -> bool {
    matches!(num, 264 | 265 | 480 | 576 | 720)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeInfo {
    pub season_ranges: Option<Vec<(u32, u32)>>,
    pub ep_start: u32,
    pub ep_end: u32,
    pub from_basename: bool,
}

struct ParsedEpisode {
    season: Option<(u32, u32)>,
    ep_start: u32,
    ep_end: u32,
}

fn parse_range_caps(caps: &regex::Captures, start_idx: usize, end_idx: usize) -> (u32, u32) {
    let start: u32 = caps[start_idx].parse().unwrap();
    let end: u32 = caps
        .get(end_idx)
        .map_or(start, |m| m.as_str().parse().unwrap());
    (start, end)
}

fn extract_episode_from_segment(segment: &str) -> Option<ParsedEpisode> {
    let upper = strip_video_extension(segment).to_uppercase();

    // Pattern 1: S01E05 or S01.E05 or S01E05-E06 or S01E05-06
    if let Some(caps) = SXX_EXX_RE.captures(&upper) {
        let s: u32 = caps[1].parse().unwrap();
        let (ep_start, ep_end) = parse_range_caps(&caps, 2, 3);
        return Some(ParsedEpisode {
            season: Some((s, s)),
            ep_start,
            ep_end,
        });
    }

    // Pattern 2: 1x05 or 1x05-06 (ignore video resolutions like 1920x1080 or 1280x720)
    for caps in AX_B_RE.captures_iter(&upper) {
        let s: u32 = caps[1].parse().unwrap();
        if s < 30 {
            let (ep_start, ep_end) = parse_range_caps(&caps, 2, 3);
            return Some(ParsedEpisode {
                season: Some((s, s)),
                ep_start,
                ep_end,
            });
        }
    }

    // Pattern 3: Episode markers like E05, EP05, E05_Title, Episode 5
    if let Some(caps) = EP_RE.captures(&upper) {
        let (ep_start, ep_end) = parse_range_caps(&caps, 1, 2);
        return Some(ParsedEpisode {
            season: None,
            ep_start,
            ep_end,
        });
    }

    // Pattern 4: Bare episode numbers in series filenames (e.g. "02 - Warriors", "Show - 02 [1080p]", "[02]")
    for re in [
        &*BARE_LEADING_EP_RE,
        &*BARE_DASH_EP_RE,
        &*BARE_BRACKET_EP_RE,
    ] {
        for caps in re.captures_iter(&upper) {
            let (ep_start, ep_end) = parse_range_caps(&caps, 1, 2);
            if !is_likely_non_episode_number(ep_start) && !is_likely_non_episode_number(ep_end) {
                return Some(ParsedEpisode {
                    season: None,
                    ep_start,
                    ep_end,
                });
            }
        }
    }

    None
}

fn collect_sxx_exx_captures<'a>(upper: &'a str) -> Vec<regex::Captures<'a>> {
    let mut matches = Vec::new();
    let mut pos = 0;
    while let Some(caps) = SXX_EXX_RE.captures_at(upper, pos) {
        let m = caps.get(0).unwrap();
        let next_pos = match upper[m.start()..m.end()].chars().next_back() {
            Some(ch) if !ch.is_ascii_alphanumeric() => {
                let candidate = m.end() - ch.len_utf8();
                if candidate > m.start() {
                    candidate
                } else {
                    m.end()
                }
            }
            _ => m.end(),
        };
        matches.push(caps);
        if next_pos <= pos {
            break;
        }
        pos = next_pos;
    }
    matches
}

fn extract_seasons_from_segment(segment: &str) -> Vec<(u32, u32)> {
    let upper = segment.to_uppercase();
    let mut ranges: Vec<(u32, u32)> = SEASON_RE
        .captures_iter(&upper)
        .map(|caps| {
            let (s_start, s_end) = parse_range_caps(&caps, 1, 2);
            (s_start.min(s_end), s_start.max(s_end))
        })
        .collect();

    if !ranges.is_empty() {
        return ranges;
    }

    ranges = collect_sxx_exx_captures(&upper)
        .into_iter()
        .map(|caps| {
            let s: u32 = caps.get(1).unwrap().as_str().parse().unwrap();
            (s, s)
        })
        .collect();

    if !ranges.is_empty() {
        return ranges;
    }

    AX_B_RE
        .captures_iter(&upper)
        .filter_map(|caps| {
            let s: u32 = caps.get(1).unwrap().as_str().parse().unwrap();
            (s < 30).then_some((s, s))
        })
        .collect()
}

fn extract_season_from_parents(parents: &[&str]) -> Option<Vec<(u32, u32)>> {
    for segment in parents.iter().rev() {
        let ranges = extract_seasons_from_segment(segment);
        if !ranges.is_empty() {
            return Some(ranges);
        }
    }
    None
}

fn parent_segments_reject_season(parents: &[&str], expected_season: u32) -> bool {
    match extract_season_from_parents(parents) {
        Some(ranges) => !ranges
            .iter()
            .any(|&(s_start, s_end)| expected_season >= s_start && expected_season <= s_end),
        None => false,
    }
}

pub fn parse_file_episode(file_path: &str) -> Option<EpisodeInfo> {
    let segments: Vec<&str> = file_path
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    if segments.is_empty() {
        return None;
    }

    let (basename, parents) = (
        segments[segments.len() - 1],
        &segments[..segments.len() - 1],
    );
    if let Some(parsed) = extract_episode_from_segment(basename) {
        let season_ranges = parsed
            .season
            .map(|r| vec![r])
            .or_else(|| extract_season_from_parents(parents));
        return Some(EpisodeInfo {
            season_ranges,
            ep_start: parsed.ep_start,
            ep_end: parsed.ep_end,
            from_basename: true,
        });
    }

    if let Some(&immediate_parent) = parents.last()
        && let Some(parsed) = extract_episode_from_segment(immediate_parent)
        && parsed.ep_start == parsed.ep_end
    {
        let grandparent_slice = &parents[..parents.len() - 1];
        let season_ranges = parsed
            .season
            .map(|r| vec![r])
            .or_else(|| extract_season_from_parents(grandparent_slice));
        return Some(EpisodeInfo {
            season_ranges,
            ep_start: parsed.ep_start,
            ep_end: parsed.ep_end,
            from_basename: false,
        });
    }

    None
}

pub fn is_definitely_wrong_episode(
    title: &str,
    expected_season: u32,
    expected_episode: u32,
) -> bool {
    let segments: Vec<&str> = title.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return false;
    }

    // Inspect from the filename (basename) upward so parent folder ranges (e.g. "Show.S01E01-E08/")
    // never mask the episode's own tag in the filename.
    for idx in (0..segments.len()).rev() {
        if let Some(parsed) = extract_episode_from_segment(segments[idx]) {
            if let Some((s_start, s_end)) = parsed.season {
                if expected_season < s_start || expected_season > s_end {
                    return true;
                }
            } else if idx > 0 && parent_segments_reject_season(&segments[..idx], expected_season) {
                return true;
            }

            return !(expected_episode >= parsed.ep_start && expected_episode <= parsed.ep_end);
        }
    }

    false
}

pub fn is_definitely_not_full_season(title: &str, expected_season: u32) -> bool {
    let upper = title.to_uppercase();

    let sxx_matches = collect_sxx_exx_captures(&upper);
    if sxx_matches.len() == 1 {
        let caps = &sxx_matches[0];
        let s: u32 = caps[1].parse().unwrap();
        let (e_start, e_end) = parse_range_caps(caps, 2, 3);
        if s != expected_season || e_start == e_end {
            return true;
        }
    } else if sxx_matches.len() > 1 {
        let (mut min_s, mut max_s) = (u32::MAX, 0);
        for caps in &sxx_matches {
            let s: u32 = caps[1].parse().unwrap();
            min_s = min_s.min(s);
            max_s = max_s.max(s);
        }
        if expected_season < min_s || expected_season > max_s {
            return true;
        }
    }

    for caps in AX_B_RE.captures_iter(&upper) {
        let s: u32 = caps[1].parse().unwrap();
        if s < 30 {
            let (e_start, e_end) = parse_range_caps(&caps, 2, 3);
            if s != expected_season || e_start == e_end {
                return true;
            }
        }
    }

    if let Some(caps) = EP_RE.captures(&upper) {
        let (e_start, e_end) = parse_range_caps(&caps, 1, 2);
        if e_start == e_end {
            return true;
        }
    }

    if let Some(caps) = SEASON_RE.captures(&upper) {
        let (s_start, s_end) = parse_range_caps(&caps, 1, 2);
        if expected_season < s_start || expected_season > s_end {
            return true;
        }
    }

    false
}

/// Returns true if a torrent name contains explicit season or episode markers.
pub fn looks_like_series_name(title: &str) -> bool {
    let upper = title.to_uppercase();
    SXX_EXX_RE.is_match(&upper)
        || SEASON_RE.is_match(&upper)
        || EP_RE.is_match(&upper)
        || AX_B_RE.captures_iter(&upper).any(|caps| {
            caps.get(1)
                .and_then(|m| m.as_str().parse::<u32>().ok())
                .is_some_and(|s| s < 30)
        })
}

pub(crate) fn fold_latin_char(c: char) -> Option<&'static str> {
    match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ā' | 'ă' | 'ą' => Some("a"),
        'Á' | 'À' | 'Â' | 'Ä' | 'Ã' | 'Å' | 'Ā' | 'Ă' | 'Ą' => Some("A"),
        'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => Some("e"),
        'É' | 'È' | 'Ê' | 'Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => Some("E"),
        'í' | 'ì' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => Some("i"),
        'Í' | 'Ì' | 'Î' | 'Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => Some("I"),
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' | 'ō' | 'ŏ' | 'ő' => Some("o"),
        'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' | 'Ø' | 'Ō' | 'Ŏ' | 'Ő' => Some("O"),
        'ú' | 'ù' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => Some("u"),
        'Ú' | 'Ù' | 'Û' | 'Ü' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => Some("U"),
        'ñ' | 'ń' | 'ņ' | 'ň' => Some("n"),
        'Ñ' | 'Ń' | 'Ņ' | 'Ň' => Some("N"),
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => Some("c"),
        'Ç' | 'Ć' | 'Ĉ' | 'Ċ' | 'Č' => Some("C"),
        'ý' | 'ÿ' | 'ŷ' => Some("y"),
        'Ý' | 'Ÿ' | 'Ŷ' => Some("Y"),
        'ś' | 'ŝ' | 'ş' | 'š' => Some("s"),
        'Ś' | 'Ŝ' | 'Ş' | 'Š' => Some("S"),
        'ź' | 'ż' | 'ž' => Some("z"),
        'Ź' | 'Ż' | 'Ž' => Some("Z"),
        'ř' | 'ŕ' | 'ŗ' => Some("r"),
        'Ř' | 'Ŕ' | 'Ŗ' => Some("R"),
        'ť' | 'ţ' | 'ŧ' => Some("t"),
        'Ť' | 'Ţ' | 'Ŧ' => Some("T"),
        'ď' | 'đ' => Some("d"),
        'Ď' | 'Đ' => Some("D"),
        'ğ' | 'ĝ' | 'ġ' | 'ģ' => Some("g"),
        'Ğ' | 'Ĝ' | 'Ġ' | 'Ģ' => Some("G"),
        'ł' => Some("l"),
        'Ł' => Some("L"),
        'ð' => Some("d"),
        'Ð' => Some("D"),
        'þ' => Some("th"),
        'Þ' => Some("Th"),
        'ß' => Some("ss"),
        'æ' => Some("ae"),
        'Æ' => Some("AE"),
        'œ' => Some("oe"),
        'Œ' => Some("OE"),
        _ => None,
    }
}

fn is_combining_diacritic(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036F}')
}

/// Sanitizes a media title for tracker text search: folds common Latin accents, drops
/// apostrophes without introducing spaces, turns punctuation into spaces, and collapses whitespace.
pub fn sanitize_search_query(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut prev_space = true;

    for c in title.chars() {
        if is_combining_diacritic(c) || matches!(c, '\'' | '’' | '‘' | '`') {
            continue;
        }
        if let Some(folded) = fold_latin_char(c) {
            out.push_str(folded);
            prev_space = false;
        } else if c.is_alphanumeric() {
            out.push(c);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }

    out.trim_end().to_string()
}

/// Extracts the first 4-digit release year (`1888..=2100`) from Cinemeta `releaseInfo`.
pub fn parse_release_year(release_info: Option<&str>) -> Option<u32> {
    let raw = release_info?.trim();
    raw.split(|c: char| !c.is_ascii_digit())
        .filter(|tok| tok.len() == 4)
        .filter_map(|tok| tok.parse::<u32>().ok())
        .find(|&y| (1888..=2100).contains(&y))
}

/// Normalizes an IMDb ID (e.g. `"tt0133093"`, `"133093"`, `"TT3783958"`) to canonical `tt{:07}` form.
pub fn normalize_imdb_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let digits = if trimmed.len() >= 2 && trimmed[..2].eq_ignore_ascii_case("tt") {
        &trimmed[2..]
    } else {
        trimmed
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num: u64 = digits.parse().ok()?;
    (num > 0).then(|| format!("tt{:07}", num))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMovieRelease {
    pub title: String,
    pub year: Option<u32>,
}

/// Splits a title into lowercase alphanumeric words: folds Latin diacritics, drops apostrophes
/// without splitting (`Don't` -> `dont`), and turns `&` into a standalone `"and"` word.
pub fn title_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();

    for c in s.chars() {
        if is_combining_diacritic(c) || matches!(c, '\'' | '’' | '‘' | '`') {
            continue;
        }
        if c == '&' {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            words.push("and".to_string());
        } else if let Some(folded) = fold_latin_char(c) {
            for fc in folded.chars() {
                if fc.is_alphanumeric() {
                    cur.extend(fc.to_lowercase());
                } else if !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                }
            }
        } else if c.is_alphanumeric() {
            cur.extend(c.to_lowercase());
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// Concatenated [`title_words`] (matching Radarr's `CleanMovieTitle` approach).
pub fn clean_movie_title(title: &str) -> String {
    title_words(title).concat()
}

fn strip_leading_brackets(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim_start();
        if let Some(rest) = trimmed.strip_prefix('[')
            && let Some(close_idx) = rest.find(']')
        {
            let after = rest[close_idx + 1..].trim_start_matches(['.', '_', '-', ' ', '\t']);
            if !after.is_empty() {
                s = after;
                continue;
            }
        }
        return trimmed;
    }
}

pub(crate) fn split_tokens_with_offsets(s: &str, split_hyphen: bool) -> Vec<(usize, usize, &str)> {
    let mut tokens = Vec::new();
    let mut tok_start: Option<usize> = None;

    for (idx, ch) in s.char_indices() {
        let is_sep = matches!(ch, '.' | '_' | ' ' | '\t' | '(' | ')' | '[' | ']' | '/')
            || (split_hyphen && ch == '-');

        if is_sep {
            if let Some(start) = tok_start.take() {
                tokens.push((start, idx, &s[start..idx]));
            }
        } else if tok_start.is_none() {
            tok_start = Some(idx);
        }
    }
    if let Some(start) = tok_start {
        tokens.push((start, s.len(), &s[start..]));
    }
    tokens
}

fn is_movie_tech_tag(lower: &str) -> bool {
    matches!(
        lower,
        "2160p"
            | "1080p"
            | "720p"
            | "480p"
            | "576p"
            | "4k"
            | "uhd"
            | "bluray"
            | "blu-ray"
            | "bdrip"
            | "brrip"
            | "remux"
            | "web-dl"
            | "webdl"
            | "webrip"
            | "hdtv"
            | "dvdrip"
            | "hdrip"
            | "x264"
            | "x265"
            | "h264"
            | "h265"
            | "hevc"
            | "av1"
            | "xvid"
            | "divx"
            | "hdcam"
            | "telesync"
            | "hdts"
    )
}

fn find_tech_tag_pos(stripped: &str) -> usize {
    for (start, _end, tok) in split_tokens_with_offsets(stripped, false) {
        if start == 0 {
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        if lower == "blu-ray"
            || lower == "web-dl"
            || lower.starts_with("blu-ray-")
            || lower.starts_with("web-dl-")
        {
            return start;
        }
        for (sub_start, _sub_end, sub_tok) in split_tokens_with_offsets(tok, true) {
            let abs_start = start + sub_start;
            if abs_start > 0 && is_movie_tech_tag(&sub_tok.to_ascii_lowercase()) {
                return abs_start;
            }
        }
    }
    stripped.len()
}

/// Latest plausible release year in a torrent name (current year plus a small margin).
pub(crate) fn max_release_year() -> u32 {
    use chrono::Datelike;
    chrono::Utc::now().year().max(0) as u32 + 2
}

pub(crate) fn parse_year_token(tok: &str, max_year: u32) -> Option<u32> {
    (tok.len() == 4)
        .then(|| tok.parse::<u32>().ok())
        .flatten()
        .filter(|y| (1888..=max_year).contains(y))
}

/// Extracts the movie title and optional release year from a torrent release name.
pub fn parse_movie_release(raw: &str) -> ParsedMovieRelease {
    let stripped = strip_video_extension(strip_leading_brackets(raw.trim()));
    let tech_pos = find_tech_tag_pos(stripped);

    let max_year = max_release_year();
    let prefix = &stripped[..tech_pos];
    let last_year = split_tokens_with_offsets(prefix, true)
        .into_iter()
        .filter(|&(start, _, _)| start > 0)
        .filter_map(|(start, _, tok)| parse_year_token(tok, max_year).map(|y| (start, y)))
        .next_back();

    let trim_chars: [char; 6] = ['(', '[', '-', '.', '_', ' '];
    if let Some((year_start, year)) = last_year {
        let title = prefix[..year_start]
            .trim_end_matches(|c: char| trim_chars.contains(&c) || c == '\t')
            .to_string();
        return ParsedMovieRelease {
            title,
            year: Some(year),
        };
    }

    // Some releases put the year after a quality tag (e.g. `Movie.4K.2016.2160p`).
    let year_after_tag = split_tokens_with_offsets(&stripped[tech_pos..], true)
        .into_iter()
        .find_map(|(_, _, tok)| parse_year_token(tok, max_year));

    let mut title_slice = prefix;
    if let Some(bracket_idx) = prefix.find(['[', '(']) {
        let before =
            prefix[..bracket_idx].trim_end_matches(|c: char| trim_chars.contains(&c) || c == '\t');
        if !before.is_empty() {
            title_slice = before;
        }
    }
    let title = title_slice
        .trim_end_matches(|c: char| trim_chars.contains(&c) || c == '\t')
        .to_string();

    ParsedMovieRelease {
        title,
        year: year_after_tag,
    }
}

/// Maps Cinemeta `country` metadata (e.g. `"United Kingdom, United States"`) into
/// deduplicated 2-letter lowercase scene country codes in listed order.
#[allow(dead_code)]
pub fn parse_country_codes(country: Option<&str>) -> Vec<&'static str> {
    let Some(raw) = country else {
        return Vec::new();
    };
    let mut codes = Vec::new();
    for part in raw.split(',') {
        let code = match part.trim().to_ascii_lowercase().as_str() {
            "united states" | "united states of america" | "usa" | "us" => Some("us"),
            "united kingdom" | "uk" | "great britain" => Some("uk"),
            "australia" | "au" | "aus" => Some("au"),
            "canada" | "ca" => Some("ca"),
            "new zealand" | "nz" => Some("nz"),
            "ireland" | "ie" => Some("ie"),
            "south africa" | "za" => Some("za"),
            "france" | "fr" => Some("fr"),
            "germany" | "west germany" | "de" => Some("de"),
            "spain" | "es" => Some("es"),
            "italy" | "it" => Some("it"),
            "japan" | "jp" => Some("jp"),
            "south korea" | "korea" | "kr" => Some("kr"),
            "sweden" | "se" => Some("se"),
            "norway" | "no" => Some("no"),
            "denmark" | "dk" => Some("dk"),
            "netherlands" | "nl" => Some("nl"),
            "belgium" | "be" => Some("be"),
            "poland" | "pl" => Some("pl"),
            "brazil" | "br" => Some("br"),
            "mexico" | "mx" => Some("mx"),
            "israel" | "il" => Some("il"),
            "russia" | "soviet union" | "ru" => Some("ru"),
            "india" | "in" => Some("in"),
            "china" | "cn" => Some("cn"),
            "hong kong" | "hk" => Some("hk"),
            "switzerland" | "ch" => Some("ch"),
            "austria" | "at" => Some("at"),
            _ => None,
        };
        if let Some(c) = code
            && !codes.contains(&c)
        {
            codes.push(c);
        }
    }
    codes
}

/// Parses a trailing scene country tag from a series release title, avoiding collisions with
/// common English words (`in`, `no`, `be`, `it`, `at`, `can`, `gb`) and mixed-case `Us`.
#[allow(dead_code)]
pub(crate) fn parse_release_country_token(raw_tok: &str, bracketed: bool) -> Option<&'static str> {
    if raw_tok.eq_ignore_ascii_case("us") {
        return (bracketed || raw_tok == "US" || raw_tok == "us").then_some("us");
    }
    match raw_tok.to_ascii_lowercase().as_str() {
        "usa" => Some("us"),
        "uk" => Some("uk"),
        "au" | "aus" | "australia" => Some("au"),
        "ca" | "canada" => Some("ca"),
        "nz" => Some("nz"),
        "za" => Some("za"),
        "ie" => Some("ie"),
        "fr" => Some("fr"),
        "de" => Some("de"),
        "es" => Some("es"),
        "jp" => Some("jp"),
        "kr" => Some("kr"),
        "se" => Some("se"),
        "dk" => Some("dk"),
        "nl" => Some("nl"),
        "pl" => Some("pl"),
        "br" => Some("br"),
        "mx" => Some("mx"),
        "il" => Some("il"),
        "ru" => Some("ru"),
        "hk" => Some("hk"),
        "ch" => Some("ch"),
        _ => None,
    }
}

#[allow(dead_code)]
static SERIES_SXX_EXX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\(\[])S\d{1,2}[.\s_-]*E\d{1,3}(?:(?:-?E|-)\d{1,3})?(?:V\d+)?(?:$|[\s._\-\)\]])").unwrap()
});
#[allow(dead_code)]
static SERIES_SXX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\(\[])S(?:0[1-9]|[1-9]\d)(?:(?:-?S?)\d{2})?(?:$|[\s._\-\)\]])")
        .unwrap()
});
#[allow(dead_code)]
static SERIES_SEASON_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\(\[])SEASONS?[.\s_-]+\d{1,2}(?:$|[\s._\-\)\]])").unwrap()
});
#[allow(dead_code)]
static SERIES_AX_B_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\(\[])(\d{1,2})X\d{1,3}(?:-\d{1,3})?(?:$|[\s._\-\)\]])").unwrap()
});
#[allow(dead_code)]
static SERIES_EP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\(\[])(?:EP|EPISODE|E)[.\s_-]*\d{1,3}(?:(?:-?E|-)\d{1,3})?(?:V\d+)?(?:$|[\s._\-\)\]])").unwrap()
});
#[allow(dead_code)]
static SERIES_DASH_EP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|\s)-\s+\d{1,3}(?:-\d{1,3})?(?:V\d+)?(?:\s|\[|\(|$|_|\.)").unwrap()
});

/// Extracts the show title prefix before season/episode or video quality markers while
/// preserving trailing `(US)` / `(UK)` / `(2005)` qualifiers for downstream disambiguation.
#[allow(dead_code)]
pub fn extract_series_title_prefix(raw: &str) -> String {
    let stripped = strip_video_extension(strip_leading_brackets(raw.trim()));

    let mut marker_pos: Option<usize> = None;
    for re in [
        &*SERIES_SXX_EXX_RE,
        &*SERIES_SXX_RE,
        &*SERIES_SEASON_WORD_RE,
    ] {
        if let Some(m) = re.find(stripped) {
            marker_pos = Some(marker_pos.map_or(m.start(), |prev| prev.min(m.start())));
        }
    }
    if let Some(caps) = SERIES_AX_B_RE.captures_iter(stripped).find(|caps| {
        caps.get(1)
            .and_then(|m| m.as_str().parse::<u32>().ok())
            .is_some_and(|s| s < 30)
    }) && let Some(m) = caps.get(0)
    {
        marker_pos = Some(marker_pos.map_or(m.start(), |prev| prev.min(m.start())));
    }

    if marker_pos.is_none() {
        for re in [&*SERIES_EP_RE, &*SERIES_DASH_EP_RE] {
            if let Some(m) = re.find(stripped)
                && m.start() > 0
            {
                marker_pos = Some(marker_pos.map_or(m.start(), |prev| prev.min(m.start())));
            }
        }
    }

    let tech_pos = find_tech_tag_pos(stripped);
    let cut_pos = marker_pos.map_or(tech_pos, |m| m.min(tech_pos));

    stripped[..cut_pos]
        .trim_end_matches(['-', '.', '_', ' ', '\t', ':'])
        .to_string()
}

static EXPLICIT_SEASON_WORD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^A-Z0-9])SEASON[.\s_-]+\d{1,2}(?:[^A-Z0-9]|$)").unwrap());
static EXPLICIT_SXX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s._\-\(\[])S(0[1-9]|[1-9]\d)(?:(?:-?S?)\d{2})?(?:$|[\s._\-\)\]])").unwrap()
});

/// Returns true only when a release name contains unambiguous TV series/episode markers,
/// avoiding false positives on movie titles such as `Ocean's 11` or `WALL·E`.
pub fn is_unambiguous_series_release(title: &str) -> bool {
    let upper = title.to_uppercase();
    SXX_EXX_RE.is_match(&upper)
        || EXPLICIT_SEASON_WORD_RE.is_match(&upper)
        || EXPLICIT_SXX_RE.is_match(&upper)
        || AX_B_RE.captures_iter(&upper).any(|caps| {
            caps.get(1)
                .and_then(|m| m.as_str().parse::<u32>().ok())
                .is_some_and(|s| s < 30)
        })
}

/// Returns true for releases that are not the full movie: soundtracks/OST, audio-only FLAC/MP3,
/// ebooks, XXX, and trailers/samples/featurettes, unless the matched token is part of
/// `expected_title`.
pub fn is_non_video_release(release_title: &str, expected_title: &str) -> bool {
    let tokenize = |s: &str| -> std::collections::HashSet<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .collect()
    };

    let release_tokens = tokenize(release_title);
    let expected_tokens = tokenize(expected_title);

    const HARD_NON_VIDEO: [&str; 22] = [
        "mp3",
        "epub",
        "pdf",
        "mobi",
        "azw3",
        "cbz",
        "cbr",
        "audiobook",
        "m4b",
        "vinyl",
        "cdrip",
        "320kbps",
        "256kbps",
        "128kbps",
        "soundtrack",
        "ost",
        "xxx",
        "trailer",
        "teaser",
        "sample",
        "featurette",
        "featurettes",
    ];
    if HARD_NON_VIDEO
        .iter()
        .any(|&tok| release_tokens.contains(tok) && !expected_tokens.contains(tok))
    {
        return true;
    }

    if release_tokens.contains("flac") && !expected_tokens.contains("flac") {
        const VIDEO_INDICATORS: [&str; 27] = [
            "2160p", "1080p", "720p", "480p", "576p", "4k", "uhd", "bluray", "bdrip", "brrip",
            "remux", "webdl", "webrip", "hdtv", "dvdrip", "hdrip", "x264", "x265", "h264", "h265",
            "hevc", "av1", "mkv", "mp4", "avi", "xvid", "divx",
        ];
        let lower = release_title.to_ascii_lowercase();
        let has_video_tag = VIDEO_INDICATORS.iter().any(|&v| release_tokens.contains(v))
            || lower.contains("blu-ray")
            || lower.contains("web-dl");
        if !has_video_tag {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_episodes_in_flat_and_nested_season_packs() {
        let avatar_files = [
            "Avatar.The.Last.Airbender.S01.COMPLETE.1080p.NF.WEB-DL.DDP5.1.x264-LiTTLEBLUEMAN[TGx]/Avatar.The.Last.Airbender.S01E01.Aang.1080p.NF.WEB-DL.DDP5.1.x264-NTb.mkv",
            "Avatar.The.Last.Airbender.S01.COMPLETE.1080p.NF.WEB-DL.DDP5.1.x264-LiTTLEBLUEMAN[TGx]/Avatar.The.Last.Airbender.S01E02.Warriors.1080p.NF.WEB-DL.DDP5.1.x264-NTb.mkv",
            "Avatar.The.Last.Airbender.S01.COMPLETE.1080p.NF.WEB-DL.DDP5.1.x264-LiTTLEBLUEMAN[TGx]/Avatar.The.Last.Airbender.S01E03.Omashu.1080p.NF.WEB-DL.DDP5.1.x264-NTb.mkv",
        ];

        assert!(is_definitely_wrong_episode(avatar_files[0], 1, 2));
        assert!(!is_definitely_wrong_episode(avatar_files[1], 1, 2));
        assert!(is_definitely_wrong_episode(avatar_files[2], 1, 2));

        let bocchi_files = [
            "Bocchi.The.Rock.S01.1080p.BluRay.AV1.Opus.2.0-dAV1nci/Bocchi.The.Rock.S01E01.1080p.BluRay.AV1.Opus.2.0-dAV1nci.mkv",
            "Bocchi.The.Rock.S01.1080p.BluRay.AV1.Opus.2.0-dAV1nci/Bocchi.The.Rock.S01E02.1080p.BluRay.AV1.Opus.2.0-dAV1nci.mkv",
            "Bocchi.The.Rock.S01.1080p.BluRay.AV1.Opus.2.0-dAV1nci/Bocchi.The.Rock.S01E12.1080p.BluRay.AV1.Opus.2.0-dAV1nci.mkv",
        ];

        assert!(is_definitely_wrong_episode(bocchi_files[0], 1, 2));
        assert!(!is_definitely_wrong_episode(bocchi_files[1], 1, 2));
        assert!(is_definitely_wrong_episode(bocchi_files[2], 1, 2));
    }

    #[test]
    fn folder_range_does_not_shadow_filename_episode() {
        assert!(is_definitely_wrong_episode(
            "Show.S01E01-E08/Show.S01E01.1080p.mkv",
            1,
            2
        ));
        assert!(!is_definitely_wrong_episode(
            "Show.S01E01-E08/Show.S01E02.1080p.mkv",
            1,
            2
        ));
    }

    #[test]
    fn supports_separator_and_bare_episode_formats() {
        assert!(!is_definitely_wrong_episode("Show.S01.E02.1080p.mkv", 1, 2));
        assert!(is_definitely_wrong_episode("Show.S01.E01.1080p.mkv", 1, 2));

        assert!(!is_definitely_wrong_episode("Show.1x02.1080p.mkv", 1, 2));
        assert!(is_definitely_wrong_episode("Show.1x01.1080p.mkv", 1, 2));

        assert!(!is_definitely_wrong_episode("E02_Warriors.mkv", 1, 2));
        assert!(is_definitely_wrong_episode("E01_Aang.mkv", 1, 2));
        assert!(!is_definitely_wrong_episode("Show.E01-E03.mkv", 1, 2));
        assert!(is_definitely_wrong_episode("Show.E01-E03.mkv", 1, 4));

        assert!(!is_definitely_wrong_episode("02 - Warriors.mkv", 1, 2));
        assert!(is_definitely_wrong_episode("01 - Aang.mkv", 1, 2));

        assert!(!is_definitely_wrong_episode(
            "[SubsPlease] Bocchi the Rock! - 02 (1080p) [ABCD1234].mkv",
            1,
            2
        ));
        assert!(is_definitely_wrong_episode(
            "[SubsPlease] Bocchi the Rock! - 01 (1080p) [ABCD1234].mkv",
            1,
            2
        ));

        assert!(!is_definitely_wrong_episode("Show - 02 [1080p].mkv", 1, 2));
        assert!(is_definitely_wrong_episode("Show - 03 [1080p].mkv", 1, 2));

        // Parent season mismatch should still reject bare-numbered episode files
        assert!(is_definitely_wrong_episode(
            "Season 2/02 - Episode.mkv",
            1,
            2
        ));
    }

    #[test]
    fn keeps_season_packs_for_full_season_filter() {
        assert!(!is_definitely_not_full_season(
            "Avatar.The.Last.Airbender.S01.COMPLETE.1080p.NF.WEB-DL.DDP5.1.x264-LiTTLEBLUEMAN[TGx]",
            1
        ));
        assert!(!is_definitely_not_full_season(
            "Bocchi.The.Rock.S01.1080p.BluRay.AV1.Opus.2.0-dAV1nci",
            1
        ));
        assert!(!is_definitely_not_full_season(
            "Avatar: The Last Airbender - S01 to S03 - 1080p - BR 5.1 X264-RG",
            2
        ));
        assert!(is_definitely_not_full_season(
            "Avatar.The.Last.Airbender.S01E02.Warriors.1080p.mkv",
            1
        ));
        assert!(!is_definitely_not_full_season(
            "Show.S01E01-S01E12.1080p.WEB-DL",
            1
        ));
        assert!(is_definitely_not_full_season(
            "Show.S01E01-S01E12.1080p.WEB-DL",
            2
        ));
        assert!(!is_definitely_not_full_season(
            "Show.S01E01-S02E10.1080p.WEB-DL",
            2
        ));
        assert!(is_definitely_not_full_season(
            "Show.S01E01-S02E10.1080p.WEB-DL",
            3
        ));
    }

    #[test]
    fn inner_season_folder_overrides_outer_multi_season_folder() {
        assert!(is_definitely_wrong_episode(
            "Show.S01-S03/Season 2/02 - Warriors.mkv",
            1,
            2
        ));
        assert!(!is_definitely_wrong_episode(
            "Show.S01-S03/Season 2/02 - Warriors.mkv",
            2,
            2
        ));

        assert_eq!(
            parse_file_episode("Show.S01-S03/Season 2/02 - Warriors.mkv"),
            Some(EpisodeInfo {
                season_ranges: Some(vec![(2, 2)]),
                ep_start: 2,
                ep_end: 2,
                from_basename: true,
            })
        );
    }

    #[test]
    fn parses_file_episode_variants_and_rejects_unnumbered_extras() {
        assert_eq!(
            parse_file_episode("Show.S01/Show.S01E02.1080p.mkv"),
            Some(EpisodeInfo {
                season_ranges: Some(vec![(1, 1)]),
                ep_start: 2,
                ep_end: 2,
                from_basename: true,
            })
        );
        assert_eq!(
            parse_file_episode("Show.1x02.1080p.mkv"),
            Some(EpisodeInfo {
                season_ranges: Some(vec![(1, 1)]),
                ep_start: 2,
                ep_end: 2,
                from_basename: true,
            })
        );
        assert_eq!(
            parse_file_episode("E02_Warriors.mkv"),
            Some(EpisodeInfo {
                season_ranges: None,
                ep_start: 2,
                ep_end: 2,
                from_basename: true,
            })
        );
        assert_eq!(
            parse_file_episode("02 - Warriors.mkv"),
            Some(EpisodeInfo {
                season_ranges: None,
                ep_start: 2,
                ep_end: 2,
                from_basename: true,
            })
        );
        assert_eq!(
            parse_file_episode("[SubsPlease] Bocchi the Rock! - 02 (1080p) [ABCD1234].mkv"),
            Some(EpisodeInfo {
                season_ranges: None,
                ep_start: 2,
                ep_end: 2,
                from_basename: true,
            })
        );
        assert_eq!(
            parse_file_episode("Show.S01E01-E02.1080p.mkv"),
            Some(EpisodeInfo {
                season_ranges: Some(vec![(1, 1)]),
                ep_start: 1,
                ep_end: 2,
                from_basename: true,
            })
        );
        assert_eq!(
            parse_file_episode("Show.S01E02/movie.mkv"),
            Some(EpisodeInfo {
                season_ranges: Some(vec![(1, 1)]),
                ep_start: 2,
                ep_end: 2,
                from_basename: false,
            })
        );
        assert_eq!(parse_file_episode("Extras/Trailer.mkv"), None);
        assert_eq!(parse_file_episode("Show.S01E01-E08/Bonus.mkv"), None);
    }

    #[test]
    fn sanitizes_search_queries_and_parses_metadata_helpers() {
        assert_eq!(sanitize_search_query("La La Land"), "La La Land");
        assert_eq!(sanitize_search_query("Ocean's Eleven"), "Oceans Eleven");
        assert_eq!(sanitize_search_query("Don’t Look Up"), "Dont Look Up");
        assert_eq!(
            sanitize_search_query("Spider-Man: No Way Home"),
            "Spider Man No Way Home"
        );
        assert_eq!(sanitize_search_query("WALL·E"), "WALL E");
        assert_eq!(sanitize_search_query("Amélie"), "Amelie");
        assert_eq!(sanitize_search_query("Fast & Furious"), "Fast Furious");

        assert_eq!(parse_release_year(Some("2016")), Some(2016));
        assert_eq!(parse_release_year(Some("2016–2020")), Some(2016));
        assert_eq!(parse_release_year(Some("2016-12-09")), Some(2016));
        assert_eq!(parse_release_year(Some("N/A")), None);
        assert_eq!(parse_release_year(None), None);

        assert_eq!(normalize_imdb_id("tt0133093").as_deref(), Some("tt0133093"));
        assert_eq!(normalize_imdb_id("133093").as_deref(), Some("tt0133093"));
        assert_eq!(
            normalize_imdb_id(" TT3783958 ").as_deref(),
            Some("tt3783958")
        );
        assert_eq!(
            normalize_imdb_id("tt10872600").as_deref(),
            Some("tt10872600")
        );
        assert_eq!(normalize_imdb_id("0000000"), None);
        assert_eq!(normalize_imdb_id("tt0"), None);
        assert_eq!(normalize_imdb_id("ttabc"), None);
        assert_eq!(normalize_imdb_id(""), None);
    }

    #[test]
    fn parses_movie_releases_and_filters_series_or_audio_releases() {
        assert_eq!(
            parse_movie_release("La.La.Land.2016.1080p.BluRay.x264-SPARKS.mkv"),
            ParsedMovieRelease {
                title: "La.La.Land".to_string(),
                year: Some(2016),
            }
        );
        assert_eq!(
            parse_movie_release("[YTS.MX] La La Land (2016) [1080p] [WEBRip]"),
            ParsedMovieRelease {
                title: "La La Land".to_string(),
                year: Some(2016),
            }
        );
        assert_eq!(
            parse_movie_release("1917.2019.1080p.BluRay.x264"),
            ParsedMovieRelease {
                title: "1917".to_string(),
                year: Some(2019),
            }
        );
        assert_eq!(
            parse_movie_release("2001.A.Space.Odyssey.1968.2160p.UHD"),
            ParsedMovieRelease {
                title: "2001.A.Space.Odyssey".to_string(),
                year: Some(1968),
            }
        );
        assert_eq!(
            parse_movie_release("Blade.Runner.2049.2017.2160p.BluRay"),
            ParsedMovieRelease {
                title: "Blade.Runner.2049".to_string(),
                year: Some(2017),
            }
        );
        assert_eq!(
            parse_movie_release("Blade.Runner.2049.1080p.WEB-DL"),
            ParsedMovieRelease {
                title: "Blade.Runner.2049".to_string(),
                year: None,
            }
        );
        assert_eq!(
            parse_movie_release("Cam.2018.1080p.NF.WEB-DL"),
            ParsedMovieRelease {
                title: "Cam".to_string(),
                year: Some(2018),
            }
        );
        assert_eq!(
            parse_movie_release("La La Land [1080p]"),
            ParsedMovieRelease {
                title: "La La Land".to_string(),
                year: None,
            }
        );
        assert_eq!(
            parse_movie_release("La.La.Land.4K.2016.2160p.UHD.BluRay"),
            ParsedMovieRelease {
                title: "La.La.Land".to_string(),
                year: Some(2016),
            }
        );
        assert_eq!(
            parse_movie_release("Dune.UHD.1984.2160p.BluRay"),
            ParsedMovieRelease {
                title: "Dune".to_string(),
                year: Some(1984),
            }
        );
        assert_eq!(
            parse_movie_release("Kill.Cam.2024.1080p.WEB-DL"),
            ParsedMovieRelease {
                title: "Kill.Cam".to_string(),
                year: Some(2024),
            }
        );
        assert_eq!(
            parse_movie_release("Some.Movie.2024.CAM.x264"),
            ParsedMovieRelease {
                title: "Some.Movie".to_string(),
                year: Some(2024),
            }
        );

        assert_eq!(clean_movie_title("La La Land"), "lalaland");
        assert_eq!(clean_movie_title("Amélie"), "amelie");
        assert_eq!(clean_movie_title("WALL·E"), "walle");
        assert_eq!(clean_movie_title("Fast & Furious"), "fastandfurious");

        assert!(is_unambiguous_series_release("Landman.S01E01.1080p"));
        assert!(is_unambiguous_series_release("La.Casa.de.Papel.S01-S05"));
        assert!(is_unambiguous_series_release("Show.Season.1.Complete"));
        assert!(!is_unambiguous_series_release("Ocean's 11 (2001)"));
        assert!(!is_unambiguous_series_release("WALL.E.2008.1080p"));
        assert!(!is_unambiguous_series_release(
            "Season.of.the.Witch.2011.1080p"
        ));

        assert!(is_non_video_release(
            "La La Land (2016) Original Motion Picture Soundtrack FLAC",
            "La La Land"
        ));
        assert!(is_non_video_release(
            "La La Land (2016) [WEB FLAC]",
            "La La Land"
        ));
        assert!(is_non_video_release(
            "La La Land OST MP3 320kbps",
            "La La Land"
        ));
        assert!(is_non_video_release(
            "La La Land XXX Parody 2017",
            "La La Land"
        ));
        assert!(!is_non_video_release(
            "La.La.Land.2016.1080p.BluRay.FLAC.5.1.x264",
            "La La Land"
        ));
        assert!(!is_non_video_release("xXx.2002.1080p.BluRay", "xXx"));
    }

    #[test]
    fn parses_country_codes_and_series_title_prefixes() {
        assert_eq!(parse_country_codes(Some("United States")), vec!["us"]);
        assert_eq!(parse_country_codes(Some("United Kingdom")), vec!["uk"]);
        assert_eq!(
            parse_country_codes(Some("United Kingdom, United States, United Kingdom")),
            vec!["uk", "us"]
        );
        assert_eq!(parse_country_codes(Some("Australia")), vec!["au"]);
        assert_eq!(parse_country_codes(None), Vec::<&str>::new());

        assert_eq!(parse_release_country_token("US", false), Some("us"));
        assert_eq!(parse_release_country_token("us", false), Some("us"));
        assert_eq!(parse_release_country_token("Us", true), Some("us"));
        assert_eq!(parse_release_country_token("Us", false), None);
        assert_eq!(parse_release_country_token("UK", false), Some("uk"));
        assert_eq!(parse_release_country_token("Australia", false), Some("au"));
        assert_eq!(parse_release_country_token("in", false), None);
        assert_eq!(parse_release_country_token("it", false), None);
        assert_eq!(parse_release_country_token("gb", false), None);

        assert_eq!(
            extract_series_title_prefix("The.Office.US.S01E01.1080p.WEB-DL.mkv"),
            "The.Office.US"
        );
        assert_eq!(
            extract_series_title_prefix("The Office (UK) S01.COMPLETE.1080p"),
            "The Office (UK)"
        );
        assert_eq!(
            extract_series_title_prefix("The.Office.2005.S01E01.720p"),
            "The.Office.2005"
        );
        assert_eq!(
            extract_series_title_prefix("Doctor Who (2005) S01-S13 COMPLETE"),
            "Doctor Who (2005)"
        );
        assert_eq!(
            extract_series_title_prefix("Avatar: The Last Airbender - S01 to S03 - 1080p"),
            "Avatar: The Last Airbender"
        );
        assert_eq!(
            extract_series_title_prefix("Show.Seasons.1-4.1080p.BluRay"),
            "Show"
        );
        assert_eq!(
            extract_series_title_prefix("The.Office.Complete.Series.1080p.BluRay"),
            "The.Office.Complete.Series"
        );
        assert_eq!(extract_series_title_prefix("Show.1x02.720p.HDTV"), "Show");
        assert_eq!(
            extract_series_title_prefix("[SubsPlease] Bocchi the Rock! - 02 (1080p) [ABCD].mkv"),
            "Bocchi the Rock!"
        );
        assert_eq!(extract_series_title_prefix("Amélie.S01E01.1080p"), "Amélie");
        assert_eq!(extract_series_title_prefix("S01E01.1080p.WEB-DL"), "");
    }
}
