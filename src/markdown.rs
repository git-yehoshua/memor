//! Heading-aware Markdown parsing and chunking.
//!
//! Policy (v1): keep headings attached to content, never split code blocks
//! or tables in the middle, bounded chunk sizes for BGE-small.

use crate::model::Chunk;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct Section {
    pub heading_path: Vec<String>,
    pub level: u32,
    pub start_line: u32,
    pub end_line: u32,
    pub start_byte: usize,
    pub end_byte: usize,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct ParsedNote {
    pub title: String,
    pub sections: Vec<Section>,
}

/// Parse Markdown into heading-delimited sections, preserving line numbers.
///
/// Line numbers are 1-based and computed from byte offsets so citations
/// (`file + heading path + line range`) are exact.
pub fn parse_note(text: &str) -> ParsedNote {
    // A leading UTF-8 BOM (emitted by Windows editors) would otherwise hide a
    // `#` heading at byte 0 from the parser. Parse a stripped view, then add
    // `bom_len` back to every emitted byte offset in exactly one place below
    // (the final section assembly), so citations address the ORIGINAL file
    // bytes. Line numbers need no adjustment (a BOM contains no newline), and
    // content hashing is untouched — callers hash the raw file bytes.
    let bom_len = if text.starts_with('\u{FEFF}') { 3 } else { 0 };
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);

    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    // Precompute line-start offsets for offset -> line mapping.
    let mut line_starts: Vec<usize> = vec![0];
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            line_starts.push(i + 1);
        }
    }
    let offset_to_line = |off: usize| -> u32 {
        match line_starts.binary_search(&off) {
            Ok(idx) => (idx as u32) + 1,
            Err(idx) => idx as u32,
        }
    };

    let parser = Parser::new_ext(text, options);
    // (level, title, content_start_byte)
    let mut stack: Vec<(u32, String, usize)> = Vec::new();
    let mut finished: Vec<Section> = Vec::new();
    let mut in_heading = false;
    let mut heading_level = 0u32;
    let mut heading_text = String::new();

    // Byte ranges are not directly exposed by pulldown-cmark 0.12 without the
    // offset iterator; we track section boundaries via event offsets using
    // `into_offset_iter` for precision.
    let parser = parser.into_offset_iter();

    for (event, range) in parser {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                in_heading = true;
                heading_level = level as u32;
                heading_text.clear();
                // Close any open section at same-or-deeper level: its content
                // ends where this heading begins.
                let _ = range.start;
            }
            Event::End(TagEnd::Heading(_)) => {
                in_heading = false;
                // Pop to parent level, flushing completed sections.
                while let Some((lvl, _, _)) = stack.last() {
                    if *lvl >= heading_level {
                        let (lvl, title, start) = stack.pop().unwrap();
                        let path: Vec<String> = stack
                            .iter()
                            .map(|(_, t, _)| t.clone())
                            .chain(std::iter::once(title.clone()))
                            .collect();
                        finished.push(Section {
                            heading_path: path,
                            level: lvl,
                            start_line: offset_to_line(start),
                            end_line: offset_to_line(range.end).saturating_sub(1).max(1),
                            start_byte: start,
                            end_byte: range.end,
                            text: title.clone(),
                        });
                    } else {
                        break;
                    }
                }
                stack.push((heading_level, heading_text.trim().to_string(), range.start));
            }
            Event::Text(t) | Event::Code(t) if in_heading => {
                heading_text.push_str(&t);
            }
            _ => {}
        }
    }

    // Flush remaining open headings; content without headings becomes one root section.
    while let Some((lvl, title, start)) = stack.pop() {
        let path: Vec<String> = stack
            .iter()
            .map(|(_, t, _)| t.clone())
            .chain(std::iter::once(title.clone()))
            .collect();
        finished.push(Section {
            heading_path: path,
            level: lvl,
            start_line: offset_to_line(start),
            end_line: offset_to_line(text.len()),
            start_byte: start,
            end_byte: text.len(),
            text: title.clone(),
        });
    }

    if finished.is_empty() {
        finished.push(Section {
            heading_path: vec![],
            level: 0,
            start_line: 1,
            end_line: offset_to_line(text.len()),
            start_byte: 0,
            end_byte: text.len(),
            text: text.to_string(),
        });
    }

    // Attach real section bodies: slice text between heading starts.
    // Sort by start_byte, then assign bodies as [start, next_start).
    finished.sort_by_key(|s| s.start_byte);
    let title = finished
        .iter()
        .find(|s| s.level == 1)
        .map(|s| s.text.clone())
        .or_else(|| finished.first().map(|s| s.text.clone()))
        .unwrap_or_default();

    // Re-slice bodies from source so citations cover content, not just titles.
    // Single offset-emission point: rebase stripped-view offsets back onto the
    // original file bytes here and nowhere else.
    let mut sections = Vec::with_capacity(finished.len());
    for (i, sec) in finished.iter().enumerate() {
        let end = if i + 1 < finished.len() {
            finished[i + 1].start_byte
        } else {
            text.len()
        };
        let body = text.get(sec.start_byte..end).unwrap_or("").to_string();
        let end_line = offset_to_line(end.saturating_sub(1).max(sec.start_byte));
        sections.push(Section {
            heading_path: sec.heading_path.clone(),
            level: sec.level,
            start_line: sec.start_line,
            end_line: end_line.max(sec.start_line),
            start_byte: sec.start_byte + bom_len,
            end_byte: end + bom_len,
            text: body,
        });
    }

    ParsedNote { title, sections }
}

/// Scratch-normalize CRLF to LF for paragraph-boundary detection, with an
/// index map back to the original bytes: `map[i]` is the original byte
/// offset of normalized byte `i`, and `map[norm.len()] == body.len()`
/// (end sentinel). Lone `\r` (not followed by `\n`) is left untouched —
/// it is not a line break. Only ASCII `\r` bytes are ever removed, so the
/// output is valid UTF-8 whenever the input is, and every split point the
/// caller finds in `norm` sits on an ASCII byte (a valid slice boundary in
/// both strings).
fn normalize_line_breaks(body: &str) -> (String, Vec<usize>) {
    if !body.contains('\r') {
        // Fast path: LF-only input normalizes to itself with an identity
        // map, so historical LF chunking is structurally unchanged.
        let map: Vec<usize> = (0..=body.len()).collect();
        return (body.to_string(), map);
    }
    let bytes = body.as_bytes();
    let mut norm: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut map: Vec<usize> = Vec::with_capacity(bytes.len() + 1);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            norm.push(b'\n');
            map.push(i);
            i += 2;
        } else {
            norm.push(bytes[i]);
            map.push(i);
            i += 1;
        }
    }
    map.push(bytes.len());
    // Safe: only ASCII 0x0D bytes before 0x0A were removed.
    let norm = String::from_utf8(norm).expect("CRLF fold preserves UTF-8");
    (norm, map)
}

/// Split sections into bounded chunks (default ~1200 chars, hard cap 2000).
///
/// Never splits inside fenced code blocks: if a section exceeds the cap and
/// contains fences, the whole section becomes one chunk (retrieval can use
/// neighbor expansion instead of mid-block splits).
///
/// Paragraph separators treat `\r\n\r\n` (and mixed runs) like `\n\n`;
/// chunk text is sliced from the original body so line endings are
/// preserved verbatim. Chunk offsets stay section-level, as before.
pub fn chunk_note(note_id: Uuid, revision_id: Uuid, text: &str, max_chars: usize) -> Vec<Chunk> {
    let parsed = parse_note(text);
    let mut chunks = Vec::new();

    for sec in parsed.sections {
        let body = sec.text.trim();
        if body.is_empty() {
            continue;
        }
        if body.len() <= max_chars || body.contains("```") {
            chunks.push(Chunk {
                id: Uuid::new_v4(),
                note_id,
                revision_id,
                heading_path: sec.heading_path.clone(),
                start_line: sec.start_line,
                end_line: sec.end_line,
                start_byte: sec.start_byte,
                end_byte: sec.end_byte,
                text: body.to_string(),
                token_count: body.len() / 4,
                embedding_model: None,
            });
            continue;
        }
        // Split long prose sections on blank lines, keeping heading path.
        //
        // CRLF equivalence: boundaries are found on a scratch copy with
        // `\r\n` folded to `\n`, using the exact same `split("\n\n")`
        // semantics as before (LF input normalizes to itself, so LF
        // chunking is unchanged). Chunk text is sliced from the ORIGINAL
        // body via the index map, so stored text keeps the file's own
        // line endings and snippets stay verbatim.
        let (norm, map) = normalize_line_breaks(body);
        let mut bounds = vec![0usize];
        for (idx, _) in norm.match_indices("\n\n") {
            bounds.push(idx);
            bounds.push(idx + 2);
        }
        bounds.push(norm.len());
        // Bucket on normalized lengths; text ranges address the original.
        let mut cur: Vec<(usize, usize)> = Vec::new();
        let mut cur_len = 0usize;
        for w in bounds.chunks(2) {
            let (ns, ne) = (w[0], w[1]);
            let plen = ne - ns;
            if cur_len + plen + 2 > max_chars && !cur.is_empty() {
                let (os, oe) = (cur[0].0, cur[cur.len() - 1].1);
                let text = body[os..oe].to_string();
                let token_count = text.len() / 4;
                chunks.push(Chunk {
                    id: Uuid::new_v4(),
                    note_id,
                    revision_id,
                    heading_path: sec.heading_path.clone(),
                    start_line: sec.start_line,
                    end_line: sec.end_line,
                    start_byte: sec.start_byte,
                    end_byte: sec.end_byte,
                    text,
                    token_count,
                    embedding_model: None,
                });
                cur.clear();
                cur_len = 0;
            }
            if !cur.is_empty() {
                cur_len += 2;
            }
            cur.push((map[ns], map[ne]));
            cur_len += plen;
        }
        if !cur.is_empty() {
            let (os, oe) = (cur[0].0, cur[cur.len() - 1].1);
            if !body[os..oe].trim().is_empty() {
                let text = body[os..oe].to_string();
                let token_count = text.len() / 4;
                chunks.push(Chunk {
                    id: Uuid::new_v4(),
                    note_id,
                    revision_id,
                    heading_path: sec.heading_path.clone(),
                    start_line: sec.start_line,
                    end_line: sec.end_line,
                    start_byte: sec.start_byte,
                    end_byte: sec.end_byte,
                    text,
                    token_count,
                    embedding_model: None,
                });
            }
        }
    }

    chunks
}

/// Extract vault-internal Markdown link targets for the backlinks index.
///
/// Handles standard `[text](target.md)` links (via pulldown-cmark) and
/// `[[target]]` wiki-style links. Returns paths normalized to vault-relative
/// posix form, resolved against `note_dir` (the containing directory, "" for root).
pub fn extract_links(note_dir: &str, text: &str) -> Vec<String> {
    extract_links_with(note_dir, text, &|_| None)
}

/// Like [`extract_links`], but unresolved wiki targets (e.g. `[[Note Title]]`)
/// are passed to `resolve`, which returns a vault-relative path or `None`.
/// Markdown links must still point at a `.md` file: non-note assets are never
/// resolved as notes.
pub fn extract_links_with<F>(note_dir: &str, text: &str, resolve: &F) -> Vec<String>
where
    F: Fn(&str) -> Option<String>,
{
    let mut out: Vec<String> = Vec::new();

    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    let parser = Parser::new_ext(text, options);
    for event in parser {
        if let Event::Start(Tag::Link { dest_url, .. }) = event {
            if let Some(p) = normalize_link_target(note_dir, &dest_url) {
                out.push(p);
            }
        }
    }

    // [[target]] wiki links (may carry #fragment or |alias).
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'[' && bytes[i + 1] == b'[' {
            if let Some(end) = text[i + 2..].find("]]") {
                let inner = text[i + 2..i + 2 + end].trim();
                let target = inner.split('|').next().unwrap_or("").trim();
                if let Some(p) = normalize_link_target(note_dir, target) {
                    out.push(p);
                } else if let Some(p) = resolve(target) {
                    out.push(p);
                }
                i += 2 + end + 2;
                continue;
            }
            break;
        }
        i += 1;
    }

    out.sort();
    out.dedup();
    out
}

/// Add `- [[target]] — reason` to a managed `## Related` section. Returns
/// `None` when the note already links `target`. The section is appended at the
/// end when absent, otherwise the bullet is added at the end of that section.
pub fn append_related(text: &str, target: &str, reason: &str) -> Option<String> {
    let link = format!("[[{target}]]");
    if text.contains(&link) {
        return None;
    }
    let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    let bullet = format!("- {link} \u{2014} {reason}");
    let lines: Vec<&str> = text.lines().collect();
    if let Some(h) = lines
        .iter()
        .position(|l| l.trim().eq_ignore_ascii_case("## related"))
    {
        let mut end = lines.len();
        for (i, line) in lines.iter().enumerate().skip(h + 1) {
            let t = line.trim_start();
            if t.starts_with("## ") || t.starts_with("# ") {
                end = i;
                break;
            }
        }
        let mut insert = end;
        while insert > h + 1 && lines[insert - 1].trim().is_empty() {
            insert -= 1;
        }
        let mut out: Vec<String> = lines[..insert].iter().map(|s| s.to_string()).collect();
        out.push(bullet);
        out.extend(lines[insert..].iter().map(|s| s.to_string()));
        let mut text = out.join("\n");
        text.push('\n');
        return Some(text);
    }
    let mut out = text.trim_end().to_string();
    out.push_str("\n\n## Related\n\n");
    out.push_str(&bullet);
    out.push('\n');
    Some(out)
}

/// 1-based line numbers where `term` appears as a case-insensitive,
/// word-boundary match. Caller enforces any minimum length.
pub fn find_mentions(text: &str, term: &str) -> Vec<u32> {
    let needle = term
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        if contains_mention(&line.to_lowercase(), &needle) {
            lines.push((i + 1) as u32);
        }
    }
    lines
}

/// True when `needle` occurs in `hay` with non-alphanumeric boundaries.
/// Both must already be lowercase; `needle` should be whitespace-collapsed.
pub(crate) fn contains_mention(hay: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(pos) = hay[from..].find(needle) {
        let abs = from + pos;
        let before_ok = hay[..abs]
            .chars()
            .next_back()
            .map(|c| !c.is_alphanumeric())
            .unwrap_or(true);
        let end = abs + needle.len();
        let after_ok = hay[end..]
            .chars()
            .next()
            .map(|c| !c.is_alphanumeric())
            .unwrap_or(true);
        if before_ok && after_ok {
            return true;
        }
        from = abs + hay[abs..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        if from >= hay.len() {
            break;
        }
    }
    false
}

/// Decision-id tokens like `D-127` (case-insensitive D, 2-4 digits, alphanumeric
/// boundaries). Returned normalized uppercase and deduplicated in first-seen order.
pub fn extract_decision_ids(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i + 3 < bytes.len() {
        let is_d = bytes[i] == b'D' || bytes[i] == b'd';
        let prev_ok = i == 0
            || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'-');
        if is_d && bytes[i + 1] == b'-' && prev_ok {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let digits = j - (i + 2);
            let next_ok = j >= bytes.len()
                || (!bytes[j].is_ascii_alphanumeric() && bytes[j] != b'-');
            if (2..=4).contains(&digits) && next_ok {
                let id = format!("D-{}", &text[i + 2..j]);
                if !out.iter().any(|x| x == &id) {
                    out.push(id);
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn normalize_link_target(note_dir: &str, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with('#') {
        return None;
    }
    // Skip external URLs.
    if raw.contains("://") || raw.starts_with("mailto:") {
        return None;
    }
    let no_frag = raw
        .split('#')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    let no_frag = no_frag.trim();
    if !no_frag.to_ascii_lowercase().ends_with(".md") {
        return None;
    }
    // Vault-root-absolute ("/notes/x.md") vs note-relative. A target that
    // already begins with the note's own directory (`notes/` note linking
    // `[[notes/x.md]]`) is treated as vault-relative instead of being
    // prefixed twice.
    let starts_with_own_dir = !note_dir.is_empty()
        && no_frag
            .strip_prefix(note_dir)
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some();
    let joined = if let Some(stripped) = no_frag.strip_prefix('/') {
        stripped.to_string()
    } else if note_dir.is_empty() || starts_with_own_dir {
        no_frag.to_string()
    } else {
        format!("{note_dir}/{no_frag}")
    };
    let joined = joined.replace('\\', "/");
    // Lexical normalization (no fs access): drop "." and resolve ".." without escaping root.
    let mut parts: Vec<&str> = Vec::new();
    for comp in joined.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(comp),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Resolve a raw `superseded_by` front-matter value to vault-relative posix,
/// using the same rules as links (note-relative or `/`-rooted, `.md` only).
/// Returns `None` for empty/invalid values — caller treats as absent.
pub(crate) fn normalize_superseded_target(note_dir: &str, raw: &str) -> Option<String> {
    normalize_link_target(note_dir, raw)
}

/// Upsert `superseded_by` in front matter, preserving body and other keys.
/// `target=None` removes the key. Creates a front-matter block when missing.
/// Used by the `supersede` command so edits go through CAS + audit.
pub fn set_superseded_by(text: &str, target: Option<&str>) -> String {
    let bom = text.starts_with('\u{FEFF}');
    let body_text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let lines: Vec<&str> = body_text.lines().collect();
    // Split front matter (if any) from rest, tracking original newline style.
    let has_fm = lines.first().map(|l| l.trim()) == Some("---");
    let mut fm_end: Option<usize> = None;
    if has_fm {
        for (idx, l) in lines.iter().enumerate().skip(1) {
            if l.trim() == "---" {
                fm_end = Some(idx);
                break;
            }
        }
    }
    // Helper to render: only `superseded_by` line is touched.
    let render = |fm_lines: Vec<String>, rest: &[&str], bom: bool| -> String {
        let mut out = String::new();
        if bom {
            out.push('\u{FEFF}');
        }
        // Preserve trailing newline behavior of input.
        let trailing_nl = text.ends_with('\n');
        let mut first = true;
        for l in fm_lines
            .iter()
            .map(|s| s.as_str())
            .chain(rest.iter().copied())
        {
            if !first {
                out.push('\n');
            }
            first = false;
            out.push_str(l);
        }
        if trailing_nl {
            out.push('\n');
        }
        // Detect original CRLF: if input had \r\n, convert back.
        if text.contains("\r\n") {
            out = out.replace('\n', "\r\n").replace("\r\r\n", "\r\n");
        }
        out
    };
    if let Some(end) = fm_end {
        // Edit existing block lines[1..end].
        let mut fm: Vec<String> = lines[1..end].iter().map(|s| s.to_string()).collect();
        // Remove existing superseded keys (any spelling).
        fm.retain(|l| {
            if let Some((k, _)) = l.split_once(':') {
                let k = k.trim().to_ascii_lowercase();
                !(k == "superseded_by" || k == "superseded-by" || k == "superseded")
            } else {
                true
            }
        });
        if let Some(t) = target {
            fm.push(format!("superseded_by: {t}"));
        }
        let mut new_lines = vec!["---".to_string()];
        new_lines.extend(fm);
        new_lines.push("---".to_string());
        let rest: Vec<&str> = if end + 1 < lines.len() {
            lines[end + 1..].to_vec()
        } else {
            vec![]
        };
        return render(new_lines, &rest, bom);
    }
    // No front matter: only create when setting.
    let Some(t) = target else {
        return text.to_string();
    };
    let rest = lines.clone();
    render(
        vec![
            "---".to_string(),
            format!("superseded_by: {t}"),
            "---".to_string(),
        ],
        &rest,
        bom,
    )
}

/// Obsidian-compatible YAML front-matter subset: `tags:` / `aliases:` +
/// `superseded_by:` (janitor: file-canonical supersede link, single path).
///
/// Only these keys are read; everything else is ignored. Accepted shapes:
///
/// ```text
/// ---
/// tags: [rust, second-brain]
/// aliases: ["Memory", "Notes"]
/// superseded_by: notes/new-decision.md
/// ---
/// ```
///
/// and block lists (`tags:` followed by `- item` lines), plus singular
/// `tag:` / `alias:` forms. `superseded_by` also accepts `superseded-by`
/// / `superseded` spellings; flow or block lists take the first entry.
/// Values are trimmed, `#`-prefixes stripped, deduplicated. Returns empty
/// when no (well-formed) front matter exists.
/// Chunking intentionally ignores front matter: it stays ordinary text.
/// `superseded_by` is stored raw here and resolved to vault-relative posix
/// at index time (needs the containing dir, like links).
#[derive(Debug, Clone, Default)]
pub struct FrontMatter {
    pub tags: Vec<String>,
    pub aliases: Vec<String>,
    pub superseded_by: Option<String>,
}

pub fn parse_front_matter(text: &str) -> FrontMatter {
    // Tolerate a leading UTF-8 BOM so BOM + front matter still yields tags.
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut out = FrontMatter::default();
    let mut lines = text.lines();
    if lines.next().map(|l| l.trim()) != Some("---") {
        return out;
    }
    let mut body: Vec<&str> = Vec::new();
    let mut closed = false;
    for line in lines.by_ref() {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        body.push(line);
    }
    if !closed {
        return FrontMatter::default();
    }

    let mut i = 0;
    while i < body.len() {
        let line = body[i];
        if let Some((key, value)) = line.split_once(':') {
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            if key == "tags" || key == "tag" {
                out.tags = parse_string_list(value, &mut i, &body);
            } else if key == "aliases" || key == "alias" {
                out.aliases = parse_string_list(value, &mut i, &body);
            } else if key == "superseded_by" || key == "superseded-by" || key == "superseded" {
                let v = parse_string_list(value, &mut i, &body);
                out.superseded_by = v.into_iter().next().filter(|s| !s.is_empty());
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    for list in [&mut out.tags, &mut out.aliases] {
        list.sort();
        list.dedup();
    }
    out
}

/// Parse `value` as a flow list (`[a, b]`), a single scalar, or — when empty —
/// consume following `- item` block lines, advancing `i` past them.
fn parse_string_list(value: &str, i: &mut usize, body: &[&str]) -> Vec<String> {
    let mut items = Vec::new();
    if let Some(inner) = value.strip_prefix('[') {
        let inner = inner.strip_suffix(']').unwrap_or(inner);
        for part in inner.split(',') {
            let item = clean_scalar(part);
            if !item.is_empty() {
                items.push(item);
            }
        }
        *i += 1;
        return items;
    }
    if !value.is_empty() {
        let item = clean_scalar(value);
        if !item.is_empty() {
            items.push(item);
        }
        *i += 1;
        return items;
    }
    // Block list on following lines.
    *i += 1;
    while *i < body.len() {
        let line = body[*i].trim();
        if let Some(rest) = line.strip_prefix("- ") {
            let item = clean_scalar(rest);
            if !item.is_empty() {
                items.push(item);
            }
            *i += 1;
        } else if line.starts_with('-') && line.len() > 1 {
            let item = clean_scalar(&line[1..]);
            if !item.is_empty() {
                items.push(item);
            }
            *i += 1;
        } else {
            break;
        }
    }
    items
}

fn clean_scalar(s: &str) -> String {
    let s = s.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    let s = s.strip_prefix('#').unwrap_or(s).trim();
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_with_lines() {
        let text = "# Title\n\nBody one.\n\n## Sub\n\nBody two.\n";
        let parsed = parse_note(text);
        assert!(!parsed.sections.is_empty());
        assert_eq!(parsed.title, "Title");
    }

    #[test]
    fn does_not_split_code_blocks() {
        let code = format!("# T\n\n```rust\n{}\n```\n", "x\n".repeat(500));
        let chunks = chunk_note(Uuid::new_v4(), Uuid::new_v4(), &code, 1200);
        assert_eq!(chunks.len(), 1);
    }

    /// Hand-traced golden for the paragraph bucketing rule
    /// (`split("\n\n")`, join with `+2` separator accounting): any change to
    /// LF chunking breaks this test by design.
    #[test]
    fn lf_chunk_boundaries_are_golden() {
        let text = "# T\n\naaa\n\nbbbb\n\ncc\n";
        let chunks = chunk_note(Uuid::new_v4(), Uuid::new_v4(), text, 10);
        let texts: Vec<&str> = chunks.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["# T\n\naaa", "bbbb\n\ncc"]);
    }

    fn meadow_paras() -> Vec<String> {
        let sent = [
            "Irrigation runs at dawn for the tomato beds and the pepper rows beside them.",
            "Mulch before the dry spell to hold moisture in the soil all summer.",
            "The north gate latch sticks after rain and needs oil monthly.",
            "Compost tea brews for twenty-four hours before application.",
        ];
        (0..8)
            .map(|i| {
                format!(
                    "{} {} {}",
                    sent[i % 4],
                    sent[(i + 1) % 4],
                    sent[(i + 2) % 4]
                )
            })
            .collect()
    }

    /// No bare `\n` (one without a preceding `\r`) may appear inside a
    /// chunk of a CRLF note: chunk text is sliced from the original body.
    fn assert_no_bare_lf(text: &str) {
        let bytes = text.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' {
                assert!(
                    i > 0 && bytes[i - 1] == b'\r',
                    "bare LF at byte {i} in {text:?}"
                );
            }
        }
    }

    #[test]
    fn crlf_chunks_match_lf_boundaries() {
        let mut paras = vec![String::from("# Meadow")];
        paras.extend(meadow_paras());
        let lf = paras.join("\n\n") + "\n";
        let crlf = paras.join("\r\n\r\n") + "\r\n";
        let lchunks = chunk_note(Uuid::new_v4(), Uuid::new_v4(), &lf, 1200);
        let cchunks = chunk_note(Uuid::new_v4(), Uuid::new_v4(), &crlf, 1200);
        assert!(lchunks.len() > 1, "fixture must force a split");
        assert_eq!(
            cchunks.len(),
            lchunks.len(),
            "CRLF must split exactly like LF"
        );
        for (c, l) in cchunks.iter().zip(lchunks.iter()) {
            assert_eq!(c.text.replace("\r\n", "\n"), l.text);
            assert_no_bare_lf(&c.text);
            assert_eq!(c.heading_path, l.heading_path);
            assert_eq!((c.start_line, c.end_line), (l.start_line, l.end_line));
        }
    }

    #[test]
    fn mixed_endings_split_at_every_blank_line() {
        let mut paras = vec![String::from("# Meadow")];
        paras.extend(meadow_paras());
        let lf = paras.join("\n\n") + "\n";
        let mut mixed = String::from("# Meadow");
        for (i, p) in meadow_paras().iter().enumerate() {
            mixed.push_str(if i % 2 == 0 { "\r\n\r\n" } else { "\n\n" });
            mixed.push_str(p);
        }
        mixed.push('\n');
        let lchunks = chunk_note(Uuid::new_v4(), Uuid::new_v4(), &lf, 1200);
        let mchunks = chunk_note(Uuid::new_v4(), Uuid::new_v4(), &mixed, 1200);
        assert_eq!(mchunks.len(), lchunks.len());
        for (m, l) in mchunks.iter().zip(lchunks.iter()) {
            assert_eq!(m.text.replace("\r\n", "\n").replace('\r', ""), l.text);
        }
    }

    #[test]
    fn crlf_offsets_slice_original_bytes() {
        let raw = "# Meadow\r\n\r\nThe north gate latch sticks after rain.\r\n";
        let chunks = chunk_note(Uuid::new_v4(), Uuid::new_v4(), raw, 1200);
        assert_eq!(chunks.len(), 1);
        let c = &chunks[0];
        assert_eq!(c.start_byte, 0);
        assert_eq!(c.end_byte, raw.len());
        assert_eq!(&raw.as_bytes()[c.start_byte..c.end_byte], raw.as_bytes());
        assert_eq!((c.start_line, c.end_line), (1, 3));
    }

    #[test]
    fn crlf_with_bom_rebases_offsets() {
        let raw = "\u{FEFF}# T\r\n\r\nBody here.\r\n";
        let chunks = chunk_note(Uuid::new_v4(), Uuid::new_v4(), raw, 1200);
        assert_eq!(chunks.len(), 1);
        let c = &chunks[0];
        // BOM rebase: first content byte is offset 3, as with LF.
        assert_eq!(c.start_byte, 3);
        assert_eq!(
            &raw.as_bytes()[c.start_byte..c.end_byte],
            &raw.as_bytes()[3..]
        );
        assert_no_bare_lf(&c.text);
    }

    #[test]
    fn lone_cr_is_left_untouched() {
        // Out of scope (classic-Mac endings are not line breaks), pinned:
        // a lone \r must survive chunking byte-identically, with no panic.
        let text = "# T\n\na\rb\n\n".to_string() + &"x\n\n".repeat(300);
        let chunks = chunk_note(Uuid::new_v4(), Uuid::new_v4(), &text, 1200);
        assert!(chunks.iter().any(|c| c.text.contains("a\rb")));
    }

    #[test]
    fn extracts_internal_links() {
        let text = "# A\n\nSee [B](b.md) and [[sub/c.md]] and [ext](https://x.example/y) and [img](i.png).\n";
        let links = extract_links("", text);
        assert_eq!(links, vec!["b.md".to_string(), "sub/c.md".to_string()]);
    }

    #[test]
    fn resolves_relative_links() {
        let text = "[up](../top.md) [frag](sib.md#sec) [root](/abs/path.md)";
        let links = extract_links("notes/sub", text);
        assert_eq!(
            links,
            vec![
                "abs/path.md".to_string(),
                "notes/sub/sib.md".to_string(),
                "notes/top.md".to_string(),
            ]
        );
    }

    #[test]
    fn does_not_double_prefix_own_folder() {
        let links = extract_links("notes", "[[notes/a.md]] and [[b.md]]");
        assert_eq!(
            links,
            vec!["notes/a.md".to_string(), "notes/b.md".to_string()]
        );
    }

    #[test]
    fn append_related_creates_and_extends_section() {
        let out = append_related("# A\n\nbody\n", "notes/b.md", "same project").unwrap();
        assert!(out.ends_with("- [[notes/b.md]] \u{2014} same project\n"));
        assert!(out.contains("## Related"));
        // Already linked: no change.
        assert!(append_related(&out, "notes/b.md", "again").is_none());
        // Extend the existing section rather than creating a second one.
        let two = append_related(&out, "notes/c.md", "also").unwrap();
        assert_eq!(two.matches("## Related").count(), 1);
        assert!(two.contains("[[notes/c.md]]"));
    }

    #[test]
    fn append_related_inserts_before_a_later_heading() {
        let text = "# A\n\n## Related\n\n- [[notes/b.md]] \u{2014} x\n\n## Next\n\nbody\n";
        let out = append_related(text, "notes/c.md", "y").unwrap();
        let related = out.find("## Related").unwrap();
        let next = out.find("## Next").unwrap();
        let c = out.find("notes/c.md").unwrap();
        assert!(
            related < c && c < next,
            "bullet must stay in Related: {out}"
        );
    }

    #[test]
    fn finds_word_boundary_mentions_case_insensitive() {
        let text = "Alpha\nBeta Note Long here\nxBeta Note Longy\nbeta note long\n";
        assert_eq!(find_mentions(text, "Beta Note Long"), vec![2, 4]);
    }

    #[test]
    fn extracts_decision_ids_with_boundaries() {
        let text = "See D-127, d-045 and AD-D-999 plus D-12x and D-127 again.";
        assert_eq!(
            extract_decision_ids(text),
            vec!["D-127".to_string(), "D-045".to_string()]
        );
        assert!(extract_decision_ids("### D-062 Decision Lock").contains(&"D-062".to_string()));
        assert!(extract_decision_ids("D-1 too short D-12345 too long").is_empty());
    }

    #[test]
    fn resolves_wiki_titles_via_resolver() {
        let links = extract_links_with("notes", "[[Beta Note]] and [x](asset.png)", &|raw| {
            if raw.eq_ignore_ascii_case("Beta Note") {
                Some("notes/beta.md".to_string())
            } else {
                None
            }
        });
        assert_eq!(links, vec!["notes/beta.md".to_string()]);
    }

    #[test]
    fn wiki_titles_are_ignored_without_resolver() {
        assert!(extract_links("notes", "[[Beta Note]]").is_empty());
    }

    #[test]
    fn parses_flow_front_matter() {
        let text = "---\ntags: [rust, second-brain]\naliases: [\"Memory\", Notes]\n---\n\n# T\n";
        let fm = parse_front_matter(text);
        assert_eq!(
            fm.tags,
            vec!["rust".to_string(), "second-brain".to_string()]
        );
        assert_eq!(fm.aliases, vec!["Memory".to_string(), "Notes".to_string()]);
    }

    #[test]
    fn parses_block_front_matter() {
        let text = "---\ntags:\n  - rust\n  - '#quoted'\nalias: Solo\n---\n\n# T\n";
        let fm = parse_front_matter(text);
        assert_eq!(fm.tags, vec!["quoted".to_string(), "rust".to_string()]);
        assert_eq!(fm.aliases, vec!["Solo".to_string()]);
    }

    #[test]
    fn rejects_missing_fences() {
        assert!(parse_front_matter("# T\n\nno fence\n").tags.is_empty());
        assert!(
            parse_front_matter("---\ntags: [a]\n# unclosed\n")
                .tags
                .is_empty()
        );
        assert!(
            parse_front_matter("---\ntitle: only\n---\n")
                .aliases
                .is_empty()
        );
    }

    #[test]
    fn bom_heading_detected_with_rebased_offsets() {
        let raw = "\u{FEFF}# Title\n\nBody here.\n";
        let parsed = parse_note(raw);
        assert_eq!(parsed.title, "Title");
        let sec = &parsed.sections[0];
        // Exactly one place rebases offsets: first section starts at byte 3.
        assert_eq!(sec.start_byte, 3);
        // The cited range slices the ORIGINAL bytes (BOM + body).
        assert_eq!(
            &raw.as_bytes()[sec.start_byte..sec.end_byte],
            &raw.as_bytes()[3..]
        );
        assert_eq!(sec.start_line, 1);
    }

    #[test]
    fn bom_front_matter_still_parsed() {
        let raw = "\u{FEFF}---\ntags: [rust]\n---\n\n# T\n\nbody\n";
        let fm = parse_front_matter(raw);
        assert_eq!(fm.tags, vec!["rust".to_string()]);
        assert_eq!(parse_note(raw).title, "T");
    }

    #[test]
    fn bom_only_file_does_not_panic() {
        let parsed = parse_note("\u{FEFF}");
        let chunks = chunk_note(Uuid::new_v4(), Uuid::new_v4(), "\u{FEFF}", 1200);
        assert!(chunks.is_empty(), "BOM-only body is empty, no chunks");
        assert!(parsed.sections.len() <= 1);
    }

    #[test]
    fn no_bom_offsets_unchanged() {
        let parsed = parse_note("# T\n\nBody.\n");
        assert_eq!(parsed.title, "T");
        assert_eq!(parsed.sections[0].start_byte, 0);
    }

    #[test]
    fn parses_superseded_by() {
        let text = "---\ntags: [a]\nsuperseded_by: notes/new.md\n---\n\n# T\n";
        let fm = parse_front_matter(text);
        assert_eq!(fm.superseded_by.as_deref(), Some("notes/new.md"));
        // Hyphen + flow-list spellings take first entry.
        let text2 = "---\nsuperseded-by: [b.md, c.md]\n---\n\n# T\n";
        assert_eq!(
            parse_front_matter(text2).superseded_by.as_deref(),
            Some("b.md")
        );
        // Missing key stays None; unrelated keys ignored.
        assert!(
            parse_front_matter("---\ntitle: only\n---\n")
                .superseded_by
                .is_none()
        );
    }

    #[test]
    fn superseded_target_resolution() {
        assert_eq!(
            normalize_superseded_target("notes/sub", "../new.md"),
            Some("notes/new.md".to_string())
        );
        assert_eq!(
            normalize_superseded_target("", "/abs/path.md"),
            Some("abs/path.md".to_string())
        );
        assert!(normalize_superseded_target("", "image.png").is_none());
        assert!(normalize_superseded_target("", "../escape.md").is_none());
    }

    #[test]
    fn set_superseded_by_roundtrip() {
        let base = "---\ntags: [a]\n---\n\n# T\n\nbody\n";
        let set = set_superseded_by(base, Some("notes/new.md"));
        assert!(set.contains("superseded_by: notes/new.md"));
        assert!(set.contains("tags: [a]"));
        assert_eq!(
            parse_front_matter(&set).superseded_by.as_deref(),
            Some("notes/new.md")
        );
        // Replace, then clear.
        let set2 = set_superseded_by(&set, Some("other.md"));
        assert!(set2.contains("other.md") && !set2.contains("notes/new.md"));
        let cleared = set_superseded_by(&set2, None);
        assert!(parse_front_matter(&cleared).superseded_by.is_none());
        assert!(cleared.contains("tags: [a]"));
        // No front matter → create block.
        let bare = "# T\n\nbody\n";
        let created = set_superseded_by(bare, Some("n.md"));
        assert!(created.starts_with("---\nsuperseded_by: n.md\n---\n"));
    }

    #[test]
    fn set_superseded_by_preserves_crlf() {
        let crlf = "# T\r\n\r\nbody here.\r\n";
        let set = set_superseded_by(crlf, Some("new.md"));
        assert!(set.contains("superseded_by: new.md"));
        assert!(!set.contains("\n\nbody") || set.contains("\r\n"), "{set:?}");
        // No bare LF outside CRLF pairs: chunk-style check reused here.
        for (i, b) in set.as_bytes().iter().enumerate() {
            if *b == b'\n' {
                assert!(
                    i > 0 && set.as_bytes()[i - 1] == b'\r',
                    "bare LF at {i} in {set:?}"
                );
            }
        }
        assert_eq!(
            parse_front_matter(&set).superseded_by.as_deref(),
            Some("new.md")
        );
    }
}
