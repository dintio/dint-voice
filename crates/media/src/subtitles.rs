//! SRT and WebVTT writers and parsers.
//!
//! Rules (07-video-reliability, E7): at most [`MAX_LINE_CHARS`] characters per
//! line and [`MAX_LINES`] lines per cue. Longer segments are split into
//! several cues with time distributed by character count. WebVTT carries
//! speakers as voice spans (`<v Bart>`); SRT prefixes `Bart: `.

use std::fmt::Write as _;

use crate::error::{MediaError, Result};

pub const MAX_LINE_CHARS: usize = 42;
pub const MAX_LINES: usize = 2;

/// One transcript segment (final segments only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: Option<String>,
    pub text: String,
}

impl SubtitleSegment {
    pub fn new(start_ms: u64, end_ms: u64, text: impl Into<String>) -> Self {
        Self { start_ms, end_ms, speaker: None, text: text.into() }
    }

    pub fn with_speaker(mut self, speaker: impl Into<String>) -> Self {
        self.speaker = Some(speaker.into());
        self
    }
}

/// One rendered cue: wrapped lines and timing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cue {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: Option<String>,
    pub lines: Vec<String>,
}

/// Greedy word wrap at `width` chars (Unicode scalar count). Words longer than
/// `width` are hard-split.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0;
    for word in text.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        while word.len() > width {
            if cur_len > 0 {
                lines.push(std::mem::take(&mut cur));
                cur_len = 0;
            }
            lines.push(word.drain(..width).collect());
        }
        let wl = word.len();
        if wl == 0 {
            continue;
        }
        if cur_len > 0 && cur_len + 1 + wl > width {
            lines.push(std::mem::take(&mut cur));
            cur_len = 0;
        }
        if cur_len > 0 {
            cur.push(' ');
            cur_len += 1;
        }
        cur.extend(word);
        cur_len += wl;
    }
    if cur_len > 0 {
        lines.push(cur);
    }
    lines
}

/// Split segments into cues of at most `MAX_LINES` × `MAX_LINE_CHARS`.
/// Splits prefer sentence ends (`.?!`) within a cue-sized chunk; time is
/// distributed proportionally to characters.
pub fn to_cues(segments: &[SubtitleSegment]) -> Vec<Cue> {
    let mut cues = Vec::new();
    for seg in segments {
        let text = seg.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() || seg.end_ms < seg.start_ms {
            continue;
        }
        let prefix_len = 0;
        let lines = wrap(&text, MAX_LINE_CHARS - prefix_len);
        // Group lines into cues, preferring to end a cue after a sentence end.
        let mut groups: Vec<Vec<String>> = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            let take = if i + 1 < lines.len()
                && lines[i].ends_with(['.', '?', '!'])
                && lines.len() - i > MAX_LINES
            {
                1
            } else {
                MAX_LINES.min(lines.len() - i)
            };
            groups.push(lines[i..i + take].to_vec());
            i += take;
        }
        let total_chars: usize = groups.iter().flatten().map(|l| l.chars().count()).sum::<usize>().max(1);
        let dur = seg.end_ms - seg.start_ms;
        let mut acc = 0usize;
        for (gi, g) in groups.iter().enumerate() {
            let start = seg.start_ms + dur * acc as u64 / total_chars as u64;
            acc += g.iter().map(|l| l.chars().count()).sum::<usize>();
            let end = if gi + 1 == groups.len() {
                seg.end_ms
            } else {
                seg.start_ms + dur * acc as u64 / total_chars as u64
            };
            cues.push(Cue { start_ms: start, end_ms: end, speaker: seg.speaker.clone(), lines: g.clone() });
        }
    }
    cues
}

fn fmt_time(ms: u64, sep: char) -> String {
    format!("{:02}:{:02}:{:02}{sep}{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// Render SRT. Speakers become a `Name: ` prefix on the first line.
pub fn to_srt(segments: &[SubtitleSegment]) -> String {
    let mut out = String::new();
    for (i, cue) in to_cues(segments).iter().enumerate() {
        let _ = writeln!(out, "{}", i + 1);
        let _ = writeln!(out, "{} --> {}", fmt_time(cue.start_ms, ','), fmt_time(cue.end_ms, ','));
        for (li, line) in cue.lines.iter().enumerate() {
            match (&cue.speaker, li) {
                (Some(s), 0) => {
                    let _ = writeln!(out, "{s}: {line}");
                }
                _ => {
                    let _ = writeln!(out, "{line}");
                }
            }
        }
        out.push('\n');
    }
    out
}

fn vtt_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn vtt_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", "\u{a0}").replace("&amp;", "&")
}

/// Render WebVTT. Speakers use voice spans: `<v Bart>text</v>`.
pub fn to_vtt(segments: &[SubtitleSegment]) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for cue in to_cues(segments) {
        let _ = writeln!(out, "{} --> {}", fmt_time(cue.start_ms, '.'), fmt_time(cue.end_ms, '.'));
        let body: Vec<String> = cue.lines.iter().map(|l| vtt_escape(l)).collect();
        match &cue.speaker {
            Some(s) => {
                let name = vtt_escape(s).replace('\n', " ");
                let _ = writeln!(out, "<v {name}>{}</v>", body.join("\n"));
            }
            None => {
                let _ = writeln!(out, "{}", body.join("\n"));
            }
        }
        out.push('\n');
    }
    out
}

fn parse_time(s: &str, line: usize) -> Result<u64> {
    let bad = || MediaError::Parse { line, message: format!("bad timestamp {s:?}") };
    let s = s.trim();
    let (hms, frac) = s.rsplit_once([',', '.']).ok_or_else(bad)?;
    let parts: Vec<&str> = hms.split(':').collect();
    let nums: Vec<u64> = parts.iter().map(|p| p.parse::<u64>().map_err(|_| bad())).collect::<Result<_>>()?;
    let (h, m, sec) = match nums[..] {
        [h, m, s] => (h, m, s),
        [m, s] => (0, m, s),
        _ => return Err(bad()),
    };
    if m >= 60 || sec >= 60 || frac.len() != 3 {
        return Err(bad());
    }
    let ms: u64 = frac.parse().map_err(|_| bad())?;
    Ok(((h * 60 + m) * 60 + sec) * 1000 + ms)
}

fn parse_timing(line: &str, n: usize) -> Result<(u64, u64)> {
    let (a, b) =
        line.split_once("-->").ok_or(MediaError::Parse { line: n, message: "missing -->".into() })?;
    // WebVTT may have cue settings after the end time.
    let b = b.split_whitespace().next().unwrap_or("");
    Ok((parse_time(a, n)?, parse_time(b, n)?))
}

/// Blocks of non-empty lines with the 1-based line number of their first line.
fn blocks(input: &str) -> Vec<(usize, Vec<&str>)> {
    let mut out = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    let mut start = 0;
    for (i, line) in input.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            if !cur.is_empty() {
                out.push((start, std::mem::take(&mut cur)));
            }
        } else {
            if cur.is_empty() {
                start = i + 1;
            }
            cur.push(line);
        }
    }
    if !cur.is_empty() {
        out.push((start, cur));
    }
    out
}

/// Parse SRT. A `Name: ` prefix (no spaces in the name, ≤ 32 chars) is read
/// back as the speaker; text lines are joined with a space.
pub fn parse_srt(input: &str) -> Result<Vec<SubtitleSegment>> {
    let input = input.trim_start_matches('\u{feff}');
    let mut out = Vec::new();
    for (n, block) in blocks(input) {
        let mut lines = block.iter().copied();
        let mut first = lines.next().unwrap_or("");
        let mut ln = n;
        if !first.contains("-->") {
            // Index line.
            first = lines.next().ok_or(MediaError::Parse { line: n, message: "missing timing".into() })?;
            ln += 1;
        }
        let (start_ms, end_ms) = parse_timing(first, ln)?;
        let text_lines: Vec<&str> = lines.collect();
        let mut text = text_lines.join(" ");
        let mut speaker = None;
        if let Some((name, rest)) = text.split_once(": ")
            && !name.is_empty()
            && name.chars().count() <= 32
            && !name.contains(char::is_whitespace)
        {
            speaker = Some(name.to_owned());
            text = rest.to_owned();
        }
        out.push(SubtitleSegment { start_ms, end_ms, speaker, text });
    }
    Ok(out)
}

/// Parse WebVTT. Reads `<v Name>` voice spans as speakers; strips other
/// tags; skips NOTE/STYLE/REGION blocks and cue identifiers.
pub fn parse_vtt(input: &str) -> Result<Vec<SubtitleSegment>> {
    let input = input.trim_start_matches('\u{feff}');
    let mut it = blocks(input).into_iter();
    match it.next() {
        Some((_, b)) if b[0].starts_with("WEBVTT") => {}
        _ => return Err(MediaError::Parse { line: 1, message: "missing WEBVTT header".into() }),
    }
    let mut out = Vec::new();
    for (n, block) in it {
        let head = block[0];
        if head.starts_with("NOTE") || head == "STYLE" || head == "REGION" {
            continue;
        }
        let (timing_idx, timing) = match block.iter().position(|l| l.contains("-->")) {
            Some(i) => (i, block[i]),
            None => return Err(MediaError::Parse { line: n, message: "missing timing".into() }),
        };
        let (start_ms, end_ms) = parse_timing(timing, n + timing_idx)?;
        let raw = block[timing_idx + 1..].join("\n");
        let mut speaker = None;
        if let Some(rest) = raw.strip_prefix("<v")
            && let Some(close) = rest.find('>')
        {
            let tag = rest[..close].trim();
            // `<v.class Name>`: name follows the first space.
            let name = tag.split_once(' ').map_or(tag, |(_, n)| n).trim();
            if !name.is_empty() {
                speaker = Some(vtt_unescape(name));
            }
        }
        let text =
            strip_tags(&raw).lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        out.push(SubtitleSegment { start_ms, end_ms, speaker, text: vtt_unescape(&text) });
    }
    Ok(out)
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segs() -> Vec<SubtitleSegment> {
        vec![
            SubtitleSegment::new(0, 2500, "Hallo allemaal.").with_speaker("Bart"),
            SubtitleSegment::new(
                3000,
                9000,
                "Vandaag bespreken we de planning voor het volgende kwartaal en de nieuwe functies die eraan komen voor iedereen.",
            ),
            SubtitleSegment::new(3_725_042, 3_726_000, "A < B & C").with_speaker("Ann"),
        ]
    }

    #[test]
    fn wrapping_limits() {
        let lines = wrap("the quick brown fox jumps over the lazy dog again and again and again", 42);
        assert!(lines.iter().all(|l| l.chars().count() <= 42));
        assert_eq!(lines.join(" "), "the quick brown fox jumps over the lazy dog again and again and again");
        let long = wrap(&"x".repeat(100), 42);
        assert_eq!(long.iter().map(String::len).collect::<Vec<_>>(), vec![42, 42, 16]);
        assert_eq!(wrap("ééé ééé", 3), vec!["ééé", "ééé"]);
        assert!(wrap("   ", 42).is_empty());
    }

    #[test]
    fn cues_respect_two_lines_and_timing() {
        let cues = to_cues(&segs());
        assert!(
            cues.iter()
                .all(|c| c.lines.len() <= MAX_LINES && c.lines.iter().all(|l| l.chars().count() <= 42))
        );
        let long: Vec<_> = cues.iter().filter(|c| c.start_ms >= 3000 && c.end_ms <= 9000).collect();
        assert!(long.len() >= 2);
        assert_eq!(long.first().unwrap().start_ms, 3000);
        assert_eq!(long.last().unwrap().end_ms, 9000);
        for w in long.windows(2) {
            assert_eq!(w[0].end_ms, w[1].start_ms);
        }
    }

    #[test]
    fn srt_snapshot() {
        let srt = to_srt(&segs()[..1]);
        assert_eq!(srt, "1\n00:00:00,000 --> 00:00:02,500\nBart: Hallo allemaal.\n\n");
        let all = to_srt(&segs());
        assert!(all.contains("01:02:05,042 --> 01:02:06,000\nAnn: A < B & C\n"));
    }

    #[test]
    fn vtt_snapshot() {
        let vtt = to_vtt(&[segs()[0].clone(), segs()[2].clone()]);
        assert_eq!(
            vtt,
            "WEBVTT\n\n00:00:00.000 --> 00:00:02.500\n<v Bart>Hallo allemaal.</v>\n\n\
             01:02:05.042 --> 01:02:06.000\n<v Ann>A &lt; B &amp; C</v>\n\n"
        );
    }

    #[test]
    fn srt_roundtrip() {
        let parsed = parse_srt(&to_srt(&segs())).unwrap();
        assert_eq!(parsed[0], segs()[0]);
        assert_eq!(parsed.last().unwrap(), &segs()[2]);
        let text: Vec<_> = parsed.iter().filter(|s| s.speaker.is_none()).map(|s| s.text.as_str()).collect();
        assert_eq!(text.join(" "), segs()[1].text);
    }

    #[test]
    fn vtt_roundtrip() {
        let parsed = parse_vtt(&to_vtt(&segs())).unwrap();
        assert_eq!(parsed[0], segs()[0]);
        assert_eq!(parsed.last().unwrap(), &segs()[2]);
    }

    #[test]
    fn parse_foreign_vtt() {
        let src = "\u{feff}WEBVTT - title\r\n\r\nNOTE a comment\r\n\r\ncue-1\r\n00:01.000 --> 00:02.500 align:start\r\n<v.loud Mary Jane><i>Hi</i> there</v>\r\n\r\n00:00:03.000 --> 00:00:04.000\nplain\ntwo lines\n";
        let p = parse_vtt(src).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0], SubtitleSegment::new(1000, 2500, "Hi there").with_speaker("Mary Jane"));
        assert_eq!(p[1], SubtitleSegment::new(3000, 4000, "plain two lines"));
    }

    #[test]
    fn parse_errors() {
        assert!(matches!(
            parse_vtt("1\n00:00:01,000 --> 00:00:02,000\nx"),
            Err(MediaError::Parse { line: 1, .. })
        ));
        let e = parse_srt("1\n00:00:01,000 -> 00:00:02,000\nx\n").unwrap_err();
        assert!(matches!(e, MediaError::Parse { line: 2, .. }), "{e}");
        assert!(parse_srt("1\n00:00:61,000 --> 00:01:02,000\nx\n").is_err());
        assert!(parse_srt("").unwrap().is_empty());
    }

    #[test]
    fn skips_empty_segments() {
        assert!(to_srt(&[SubtitleSegment::new(0, 1000, "   ")]).is_empty());
        assert_eq!(to_vtt(&[]), "WEBVTT\n\n");
    }
}
