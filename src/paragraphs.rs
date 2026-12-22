use crate::{Page, Result, hash};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

// Labels identify extracted text; uncertain boundaries must remain review items.
pub(crate) fn valid_label(label: &str) -> bool {
    let value = label.strip_prefix("Aus").unwrap_or(label);
    let prefix = value.bytes().take_while(u8::is_ascii_uppercase).count();
    if prefix > 3 {
        return false;
    }
    let number = &value[prefix..];
    !number.is_empty()
        && number.split('.').all(|part| {
            let digits = part.bytes().take_while(u8::is_ascii_digit).count();
            digits > 0
                && (digits == part.len()
                    || (digits + 1 == part.len() && part.as_bytes()[digits].is_ascii_uppercase()))
        })
}

fn plain_start(line: &str) -> &str {
    line.trim_start_matches([' ', '\t', '#', '*', '_'])
}

fn label_at(line: &str) -> Option<&str> {
    let line = plain_start(line);
    let end = line.find(char::is_whitespace)?;
    let label = line[..end].trim_end_matches(['*', '_']);
    let body = plain_start(&line[end..]);
    if valid_label(label)
        && body.chars().any(char::is_alphabetic)
        && !body.starts_with(['-', '–', '—', '|'])
    {
        Some(label)
    } else {
        None
    }
}

fn footer(line: &str) -> bool {
    let plain = plain_start(line);
    plain
        .get(.."authorised version ".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("authorised version "))
        || (plain.starts_with("AASB ")
            && (line.trim_start().starts_with('#')
                || ["STANDARD", "APPENDIX", "COMPILATION", "CONTENTS"]
                    .iter()
                    .any(|word| plain.contains(word))))
}

/// The section and standard number can be separate footer fields, in either order.
/// A section name alone can be a real heading.
fn running_section(lines: &[&str], index: usize) -> bool {
    let plain = plain_start(lines[index]).trim_end_matches('*');
    let (section, number) = plain.split_once("** **AASB ").unwrap_or((plain, ""));
    let appendix = section
        .strip_prefix("APPENDIX ")
        .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_uppercase());
    if !appendix && !matches!(section, "STANDARD" | "BASIS FOR CONCLUSIONS") {
        return false;
    }
    let mut tail = lines[index + 1..]
        .iter()
        .filter(|line| !line.trim().is_empty())
        .peekable();
    // A note after the imprint belongs to this page. Never run through it into
    // the next page, or past a completed paragraph into a column of labels.
    let mut previous = lines[..index]
        .iter()
        .rev()
        .filter(|s| !s.trim().is_empty())
        .peekable();
    let paired =
        !number.is_empty() || tail.peek().is_some() || previous.peek().is_some_and(|s| footer(s));
    paired
        && tail.all(|line| footer(line))
        && previous
            .find(|line| !footer(line) && !valid_label(line.trim()))
            .is_some_and(|line| {
                !line
                    .trim_end_matches('*')
                    .ends_with(['.', '?', '!', ']', '…'])
            })
}

fn reference_footnote(line: &str) -> bool {
    let Some((number, body)) = line.trim().split_once(char::is_whitespace) else {
        return false;
    };
    number.bytes().all(|b| b.is_ascii_digit())
        && !number.is_empty()
        && (body.starts_with("Corresponding AASB Standard:")
            || body.starts_with("Corresponding AASB Standards:"))
}

fn heading(line: &str) -> bool {
    let line = line.trim();
    // PDF typography can promote lettered clauses and nested Roman clauses
    // to headings. They still belong to the numbered parent paragraph.
    if plain_start(line)
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(')'))
        .is_some_and(|(label, _)| {
            (label.len() == 1 && label.as_bytes()[0].is_ascii_lowercase())
                || matches!(label, "ii" | "iii" | "iv" | "vi" | "vii" | "viii" | "ix")
        })
    {
        return false;
    }
    let plain = line.trim_matches('*');
    line.starts_with('#')
        || plain.starts_with("Appendix ")
        || (line.starts_with("**")
            && line.ends_with("**")
            && plain.split_whitespace().count() < 18
            && !plain.ends_with(['.', ':', ';', ')', ']']))
}

/// A label's letter prefix (without `Aus`) and its dotted numbers with any letter suffix.
type Parts = (String, Vec<(u32, Option<u8>)>);

fn parts(value: &str) -> Option<Parts> {
    let value = value.strip_prefix("Aus").unwrap_or(value);
    let prefix = value.bytes().take_while(u8::is_ascii_uppercase).count();
    let numbers: Option<Vec<_>> = value[prefix..]
        .split('.')
        .map(|part| {
            let digits = part.trim_end_matches(|c: char| c.is_ascii_uppercase());
            Some((
                digits.parse::<u32>().ok()?,
                part.bytes().last().filter(u8::is_ascii_uppercase),
            ))
        })
        .collect();
    Some((value[..prefix].to_owned(), numbers?))
}

/// True when `later` can continue the series `earlier` belongs to: the same letter prefix
/// and a leading number that does not go back. A change or restart marks another part of
/// the PDF, such as an appendix or reproduced text.
pub(crate) fn same_series(earlier: &str, later: &str) -> bool {
    match (parts(earlier), parts(later)) {
        (Some((prefix, first)), Some((next_prefix, next))) => {
            prefix == next_prefix && next[0].0 >= first[0].0
        }
        _ => false,
    }
}

fn follows(label: &str, next: &str) -> bool {
    let Some((prefix, current)) = parts(label) else {
        return false;
    };
    let Some((next_prefix, following)) = parts(next) else {
        return false;
    };
    if prefix != next_prefix {
        return false;
    }
    if following.len() > current.len() {
        return following.len() == current.len() + 1
            && following[..current.len()] == current
            && following.last() == Some(&(1, None));
    }
    let last = following.len() - 1;
    let (number, suffix) = current[last];
    let (next_number, next_suffix) = following[last];
    current[..last] == following[..last]
        && ((number.checked_add(1) == Some(next_number) && next_suffix.is_none())
            || (number == next_number
                && match (suffix, next_suffix) {
                    (None, Some(b'A')) => true,
                    (Some(a), Some(b)) => a.checked_add(1) == Some(b),
                    _ => false,
                }))
}

/// One extracted line, or the part of it from `start` (a byte offset) when a deleted
/// paragraph's marker and the next label share the line.
struct Line<'a> {
    page: &'a Page,
    number: usize,
    full: &'a str,
    start: usize,
    text: &'a str,
    skip: bool,
    /// The paragraph label this line starts, if it anchors one.
    anchor: Option<&'a str>,
    /// True when the second reader, not the extracted text, supplies `anchor`.
    recovered: bool,
    /// A repeated inline number cannot confirm the preceding boundary on its own.
    repeated: bool,
}

fn after_omission(text: &str) -> Option<&str> {
    text.strip_prefix("[Deleted]")
        .or_else(|| text.strip_prefix("[Deleted by the AASB]"))
        .or_else(|| text.strip_prefix("[Not included]"))
}

/// A deleted range ends the previous paragraph without creating an entry for
/// either endpoint. Only a numbered successor may share the line.
fn deleted_range(line: &str) -> Option<(&str, &str)> {
    let (first, rest) = line.split_once('–')?;
    if !valid_label(first) {
        return None;
    }
    let (last, marker) = rest.trim_start().split_once(char::is_whitespace)?;
    if !valid_label(last) || !same_series(first, last) || parts(first)? >= parts(last)? {
        return None;
    }
    let tail = after_omission(marker)?.trim_start();
    (tail.is_empty() || label_at(tail).is_some_and(|label| follows(last, label)))
        .then_some((first, tail))
}

/// Splits `C1 [Deleted by the AASB] AusC1.1 ...` after the marker when a label follows.
fn after_deleted_marker(line: &str) -> Option<usize> {
    if let Some((_, tail)) = deleted_range(line) {
        return (!tail.is_empty()).then_some(line.len() - tail.len());
    }
    let label = label_at(line)?;
    let after_label = line.find(label)? + label.len();
    let body = plain_start(&line[after_label..]);
    if !body.starts_with("[Deleted") && !body.starts_with("[Not included]") {
        return None;
    }
    let next = body.split_once(']')?.1.trim_start();
    (label_at(next).is_some()
        || deleted_range(next).is_some_and(|(first, _)| follows(label, first)))
    .then_some(line.len() - next.len())
}

/// Copyright notice pages number their clauses like paragraphs; contents pages list labels.
fn front_matter(page: &Page) -> bool {
    page.text.lines().any(|line| {
        let plain = plain_start(line).trim_end_matches(['*', '_']).trim();
        plain == "CONTENTS"
            || (footer(line) && plain.contains("CONTENTS"))
            || plain == "COPYRIGHT"
            || (plain.starts_with("AASB ") && plain.ends_with("COPYRIGHT"))
    })
}

/// The leading number of a label without a letter prefix, such as 13 for `13A` or `Aus13.1`.
fn plain_number(label: &str) -> Option<u32> {
    parts(label)
        .filter(|(prefix, _)| prefix.is_empty())
        .map(|(_, numbers)| numbers[0].0)
}

/// A numbered footnote at the foot of a page: a bare number that follows neither of the last
/// two anchored labels and is below any plain number among them, after body text on the page
/// rather than a heading. After it the page holds only wrapped text, higher footnotes, footers
/// and running headers. Its line and any wrapped lines after it are not paragraph text.
fn footnote_at(recent: [Option<&str>; 2], lines: &[&str], index: usize) -> bool {
    let (Some(label), [Some(_), _]) = (label_at(lines[index]), recent) else {
        return false;
    };
    let footnote = |label: &str| {
        label.bytes().all(|b| b.is_ascii_digit())
            && recent.iter().flatten().all(|anchored| {
                !follows(anchored, label)
                    && plain_number(anchored)
                        .is_none_or(|number| plain_number(label) < Some(number))
            })
    };
    let running =
        |line: &str| footer(line) || (heading(line) && plain_start(line).starts_with("AASB "));
    footnote(label)
        && lines[..index]
            .iter()
            .rev()
            .find(|line| !line.trim().is_empty() && !running(line))
            .is_some_and(|line| !heading(line))
        && lines[index + 1..].iter().all(|line| {
            // An underlined label is a paragraph an amending standard inserts.
            running(line)
                || (!heading(line)
                    && label_at(line.trim_start().trim_start_matches("<u>")).is_none_or(|later| {
                        footnote(later) && plain_number(later) > plain_number(label)
                    }))
        })
}

/// Byte offsets after each sentence end in `text`, and whether it is a plain `. `. Otherwise a
/// footnote marker or closing bold sits between the full stop and the space, as extraction
/// gives `entity.¹** 2 This` and `risks.** 6 To`.
fn sentence_ends(text: &str) -> impl Iterator<Item = (usize, bool)> {
    text.match_indices('.').filter_map(move |(at, _)| {
        let rest =
            text[at + 1..].trim_start_matches(['¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹', '⁰']);
        let rest = rest.strip_prefix("**").unwrap_or(rest);
        let plain = text.len() - rest.len() == at + 1;
        rest.strip_prefix(' ')
            .map(|after| (text.len() - after.len(), plain))
    })
}

/// Labels that start a sentence inside `text`, outside tables, with their byte offsets and
/// whether a plain `. ` ends the sentence before them. A label followed by lower case is a
/// cross-reference.
fn sentence_labels(text: &str) -> impl Iterator<Item = (usize, &str, bool)> {
    let table = text.trim_start().starts_with('|') || text.contains("<table");
    sentence_ends(text)
        .filter(move |_| !table)
        .filter_map(move |(at, plain)| {
            let label = label_at(&text[at..])?;
            let body = plain_start(&text[at..]);
            let after = plain_start(&body[body.find(char::is_whitespace)?..]);
            (!after.starts_with("Compilation date:")
                && (after.starts_with(char::is_uppercase)
                    || after.starts_with("[Deleted")
                    || after.starts_with("[Not included]")))
            .then_some((at, label, plain))
        })
}

/// A label alone in the first cell of a table row with text in the next cell, as extraction
/// gives `|4|Climate-related ...|||` for a paragraph laid out beside a table. Also returns
/// whether every later cell is empty, so the row holds nothing but the paragraph.
fn table_label(line: &str) -> Option<(&str, bool)> {
    let mut cells = line.trim().strip_prefix('|')?.split('|');
    let label = plain_start(cells.next()?)
        .trim_end()
        .trim_end_matches(['*', '_']);
    let body = plain_start(cells.next()?);
    (valid_label(label) && (body.starts_with(char::is_uppercase) || body.starts_with("[Deleted")))
        .then(|| (label, cells.all(|cell| cell.trim().is_empty())))
}

/// A table row's label, which anchors only when it follows the current label and starts no
/// line, sentence or other row in the PDF.
fn row_anchor<'a>(
    line: &'a str,
    current: Option<&str>,
    occurrences: &HashMap<&str, Starts>,
) -> Option<&'a str> {
    table_label(line).map(|(label, _)| label).filter(|label| {
        current.is_some_and(|current| follows(current, label))
            && occurrences.get(label) == Some(&(0, 1, 0))
    })
}

/// How often a label starts a line or a sentence after a plain `. `, how often a table row,
/// and how often a sentence after a footnote marker or closing bold.
type Starts = (usize, usize, usize);

/// How often each label starts a line, a sentence or a table row in the PDF, outside front
/// matter and the `skipped` lines (page and line numbers).
fn label_starts<'a>(
    pages: &'a [Page],
    skipped: &HashSet<(u32, usize)>,
) -> HashMap<&'a str, Starts> {
    let mut occurrences = HashMap::new();
    for page in pages.iter().filter(|page| !front_matter(page)) {
        for (index, line) in page.text.lines().enumerate() {
            if skipped.contains(&(page.page, index + 1)) {
                continue;
            }
            // A row does not count against a label inside a line: a Basis for Conclusions
            // table can list paragraphs that the main text holds mid-line.
            for (label, plain) in label_at(line)
                .map(|label| (label, true))
                .into_iter()
                .chain(sentence_labels(line).map(|(_, label, plain)| (label, plain)))
            {
                let starts = occurrences.entry(label).or_insert((0, 0, 0));
                if plain {
                    starts.0 += 1;
                } else {
                    starts.2 += 1;
                }
            }
            if let Some((label, _)) = table_label(line) {
                occurrences.entry(label).or_insert((0, 0, 0)).1 += 1;
            }
        }
    }
    occurrences
}

/// The joined text of a candidate's fragments, which a paragraph search matches.
fn joined(fragments: &[Value]) -> String {
    fragments
        .iter()
        .filter_map(|fragment| fragment["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// An explicit deletion may also occur in a later reproduction. Other inline labels
/// must be unique at a line start or a sentence start in the PDF. Lines that a
/// first reading skips, such as page-foot footnotes, do not count. A label after a footnote
/// marker or closing bold also needs no other start or row, and does not count against a
/// label after a plain `. `: reproduced text can repeat a main-text label after bold.
fn page_lines<'a>(pages: &'a [Page], readings: Option<&'a [String]>) -> Vec<Line<'a>> {
    // The two passes differ only in the occurrence counts.
    let recovered: Vec<_> = pages
        .iter()
        .map(|page| recovered_labels(page, readings))
        .collect();
    let first = lines_with(
        pages,
        &label_starts(pages, &HashSet::new()),
        &recovered,
        readings,
    );
    let skipped = first
        .iter()
        .filter(|line| line.skip)
        .map(|line| (line.page.page, line.number))
        .collect();
    let mut lines = lines_with(pages, &label_starts(pages, &skipped), &recovered, readings);
    let mut before_anchor = false;
    let mut next_anchor = None;
    for index in (0..lines.len()).rev() {
        let (previous, rest) = lines.split_at_mut(index);
        let line = &mut rest[0];
        if line.skip || line.text.trim().is_empty() {
            continue;
        }
        if before_anchor && let Some(reading) = page_reading(line.page, readings) {
            let next_label =
                next_anchor.and_then(|(page, label)| (page == line.page.page).then_some(label));
            if let Some((body, title)) = split_inline_heading(line.text)
                && separate_title(reading, title, next_label)
            {
                line.text = body;
            } else if line.anchor.is_none()
                && !heading(line.text)
                && (marked_title(line.text) || nested_title(line.text))
                && !introduced_caption(previous, line.text)
                && separate_title(reading, line.text, next_label)
            {
                line.skip = true;
                continue;
            }
        }
        next_anchor = line.anchor.map(|label| (line.page.page, label));
        before_anchor = next_anchor.is_some() || heading(line.text);
    }
    lines
}

/// A colon can introduce a required caption on a separate, emphasised line.
fn introduced_caption(previous: &[Line<'_>], text: &str) -> bool {
    // Page numbers and all-capital running headings also occur after a colon.
    text.starts_with('*')
        && text
            .split("<u>")
            .flat_map(|s| s.split("</u>"))
            .any(|s| s.chars().any(char::is_lowercase))
        && previous
            .iter()
            .rev()
            .find(|line| !line.skip && !line.text.trim().is_empty())
            .is_some_and(|line| line.text.trim_end_matches('*').ends_with(':'))
}

/// A title can share a line with the preceding sentence and the next paragraph.
/// Shorten only the preceding span so the next start retains its original column.
fn split_inline_heading(text: &str) -> Option<(&str, &str)> {
    for (at, _) in text.rmatch_indices(" *") {
        if text[..at].trim_end_matches('*').ends_with(['.', ']']) && marked_title(&text[at + 1..]) {
            return Some(text.split_at(at));
        }
    }
    None
}

/// An emphasised phrase can be prescribed wording. Only treat it as a title if
/// the independent reading sets the whole phrase on its own line or lines.
fn separate_title(reading: &str, marked: &str, next: Option<&str>) -> bool {
    let title = marked
        .replace(['*', '_'], "")
        .replace("<u>", "")
        .replace("</u>", "");
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut rest = title.as_str();
    let mut lines = reading
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .peekable();
    while let Some(line) = lines.next() {
        let normalised;
        let line = if line.contains("  ") {
            normalised = line.split_whitespace().collect::<Vec<_>>().join(" ");
            &normalised
        } else {
            line
        };
        let Some(after) = rest.strip_prefix(line) else {
            rest = &title;
            continue;
        };
        if after.is_empty() {
            // A title can recur in body text. A quoted caption elsewhere on
            // this page cannot establish a break before a different paragraph.
            let page = reading.split_whitespace().collect::<String>();
            let compact = title.split_whitespace().collect::<String>();
            if (!nested_title(marked.trim()) && page.matches(&compact).take(2).count() == 1)
                || next.is_some_and(|label| {
                    lines.peek().and_then(|line| label_at(line)) == Some(label)
                        && reading
                            .lines()
                            .filter(|s| label_at(s) == Some(label))
                            .take(2)
                            .count()
                            == 1
                })
            {
                return true;
            }
            rest = &title;
            continue;
        }
        rest = after
            .strip_prefix(' ')
            .unwrap_or(if line.ends_with('-') { after } else { &title });
    }
    false
}

/// A standalone bold heading can italicise the title of a publication.
/// Require a separately confirmed successor for this mixed typography.
fn nested_title(text: &str) -> bool {
    let Some((title, tail)) = text.strip_prefix("**").and_then(|s| s.rsplit_once("**")) else {
        return false;
    };
    let mut parts = title.split('*');
    parts
        .next()
        .is_some_and(|part| part.starts_with(char::is_uppercase))
        && parts.next().is_some_and(|part| !part.is_empty())
        && parts.next().is_some()
        && parts.next().is_none()
        && !title.ends_with(['.', ',', ':', ';', '!', '?'])
        && (tail.is_empty() || (tail.starts_with(" <u>") && tail.ends_with("</u>")))
}

/// Long marked headings may end with a paragraph reference in parentheses.
/// Keep a complete sentence or ordinary emphasis embedded in prose.
fn marked_title(text: &str) -> bool {
    let Some(title) = text
        .strip_prefix('*')
        .and_then(|s| s.strip_suffix('*').or_else(|| s.strip_suffix("</u>")))
    else {
        return false;
    };
    let title = title.trim_matches('*');
    (title.starts_with(char::is_uppercase) || title.starts_with("(paragraph "))
        && !title.ends_with(['.', ',', ':', ';', '!', '?'])
        && !title.ends_with("; and")
        && !title.ends_with("; or")
        && title
            .split("** <u>")
            .flat_map(|part| part.split("** **"))
            .flat_map(|part| part.split("* *"))
            .all(|part| !part.contains('*'))
}

/// How many of a paragraph's first words must match to place a recovered label.
const RECOVERY_WORDS: usize = 6;

/// Read a bounded number of words from a byte offset, continuing across line breaks.
fn first_words(lines: &[&str], index: usize, at: usize, count: usize) -> Vec<String> {
    let mut words = Vec::with_capacity(count);
    let rest = std::iter::once(&lines[index][at..]).chain(lines[index + 1..].iter().copied());
    for line in rest {
        let normalised = crate::literal(line);
        let tokens = normalised
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty());
        words.extend(tokens.take(count - words.len()).map(str::to_owned));
        if words.len() == count {
            break;
        }
    }
    words
}

/// Every label that starts a line, a sentence or a table row in `lines`.
fn page_labels<'a>(lines: &[&'a str]) -> HashSet<&'a str> {
    lines
        .iter()
        .flat_map(|line| {
            label_at(line)
                .into_iter()
                .chain(sentence_labels(line).map(|(_, label, _)| label))
                .chain(table_label(line).map(|(label, _)| label))
        })
        .collect()
}

/// True when `later` can continue a series during second-reader recovery: within two
/// leading numbers in `current`'s series, or the first paragraph of a new prefixed series
/// (such as `B1` after `105`, or `C1` after `B31`).
fn recovery_series(current: Option<&str>, later: &str) -> bool {
    let Some(current) = current else {
        return true;
    };
    let (Some((p1, n1)), Some((p2, n2))) = (parts(current), parts(later)) else {
        return false;
    };
    if p1 == p2 {
        n2 > n1 && n2[0].0.saturating_sub(n1[0].0) <= 2
    } else {
        !p2.is_empty() && n2 == [(1, None)]
    }
}

/// Where unlabelled paragraph text can start on a page: a line start after a block or sentence
/// end, after a sentence end inside a line, or after closing bold, with no label there.
fn can_precede_paragraph(prev: &str) -> bool {
    let end =
        prev.trim_end_matches(|c: char| c.is_whitespace() || "*_\"”'’)]¹²³⁴⁵⁶⁷⁸⁹⁰".contains(c));
    prev.trim().is_empty()
        || footer(prev)
        || reference_footnote(prev)
        || heading(prev)
        || marked_title(prev)
        || valid_label(plain_start(prev).trim_end_matches(['*', '_']).trim())
        || end.ends_with(['.', '!', '?', ':'])
}

fn paragraph_starts(lines: &[&str]) -> Vec<(usize, usize, Vec<String>)> {
    let mut starts = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if footer(line) || reference_footnote(line) {
            continue;
        }
        let emphasis = line.match_indices("* ").map(|(at, _)| at + 2);
        let line_start = (index == 0 || can_precede_paragraph(lines[index - 1])).then_some(0);
        let offsets: std::collections::BTreeSet<usize> = line_start
            .into_iter()
            .chain(sentence_ends(line).map(|(at, _)| at))
            .chain(emphasis)
            .collect();
        for at in offsets {
            if !line[at..].trim().is_empty() && label_at(&line[at..]).is_none() {
                starts.push((index, at, first_words(lines, index, at, RECOVERY_WORDS)));
            }
        }
    }
    starts
}

/// A repeated citation may occupy the entire short prefix. Require a unique
/// longer opening in that case, never a first-match tie break.
fn unique_opening(
    texts: &[&str],
    starts: &[(usize, usize, Vec<String>)],
    reading: &[&str],
    index: usize,
    after: usize,
) -> Option<(usize, usize)> {
    let words = first_words(reading, index, after, RECOVERY_WORDS);
    if words.len() < RECOVERY_WORDS {
        return None;
    }
    let mut matches = starts.iter().filter(|(_, _, start)| *start == words);
    let (line, at, _) = matches.next()?;
    if matches.next().is_none() {
        return Some((*line, *at));
    }
    let rest = &reading[index..];
    let limit = rest[1..]
        .iter()
        .position(|s| label_at(s).is_some())
        .map_or(rest.len(), |next| next + 1);
    for count in [2 * RECOVERY_WORDS, 4 * RECOVERY_WORDS] {
        let long = first_words(&rest[..limit], 0, after, count);
        if long.len() != count {
            return None;
        }
        let mut exact = starts.iter().filter(|(line, at, start)| {
            *start == words && first_words(texts, *line, *at, count) == long
        });
        let (line, at, _) = exact.next()?;
        if exact.next().is_none() {
            return Some((*line, *at));
        }
    }
    None
}

fn page_reading<'a>(page: &Page, readings: Option<&'a [String]>) -> Option<&'a str> {
    readings?
        .get((page.page as usize).checked_sub(1)?)
        .map(String::as_str)
}

/// Labels that extraction lost but the second reader prints at a paragraph start: the PDF
/// sets the number in a margin the extractor drops, or in a column it gives before the
/// text, as `B25`, `B26` and so on, each alone on a line, above the bodies. Each is the
/// line index on the page, the byte offset there where its paragraph's text starts and the
/// label, placed only
/// where the reader's first words after the label start a line, follow a sentence end or
/// follow closing bold exactly once on the page, and only for a label that starts no line,
/// sentence or table row on the page already and one line in the reading.
fn recovered_labels<'a>(
    page: &'a Page,
    readings: Option<&'a [String]>,
) -> Vec<(usize, usize, &'a str)> {
    let Some(reading) = page_reading(page, readings) else {
        return Vec::new();
    };
    if front_matter(page) {
        return Vec::new();
    }
    let texts: Vec<&str> = page.text.lines().collect();
    let present = page_labels(&texts);
    let mut starts = None;
    let reading_lines: Vec<&str> = reading.lines().collect();
    let labels: Vec<_> = reading_lines.iter().filter_map(|l| label_at(l)).collect();
    let mut found = Vec::new();
    for (index, line) in reading_lines.iter().enumerate() {
        let Some(label) = label_at(line) else {
            continue;
        };
        let after = line.find(label).unwrap_or(0) + label.len();
        if present.contains(label)
            || labels.iter().filter(|other| **other == label).count() != 1
            || !plain_start(&line[after..])
                .trim_start_matches(['‘', '“'])
                .starts_with(char::is_uppercase)
        {
            continue;
        }
        let starts = starts.get_or_insert_with(|| paragraph_starts(&texts));
        if let Some((line, at)) = unique_opening(&texts, starts, &reading_lines, index, after) {
            found.push((line, at, label));
        }
    }
    found.sort_unstable();
    found
        .chunk_by(|a, b| (a.0, a.1) == (b.0, b.1))
        .filter(|group| group.len() == 1)
        .map(|group| group[0])
        .collect()
}

/// A footer, a reference footnote or a label alone on a line, as in the column of labels
/// that a recovered label replaces.
fn not_text(lines: &[&str], index: usize, recovered: &[(usize, usize, &str)]) -> bool {
    let line = lines[index];
    let bare = plain_start(line).trim_end_matches(['*', '_']).trim();
    if footer(line) || reference_footnote(line) || recovered.iter().any(|(_, _, l)| *l == bare) {
        return true;
    }
    // When one number in a detached column cannot be placed, do not append
    // that number to the previous page's paragraph.
    let neighbour = |other: &&str| recovered.iter().any(|(_, _, l)| l == other);
    !recovered.is_empty()
        && valid_label(bare)
        && (lines[..index]
            .iter()
            .rev()
            .find(|s| !s.trim().is_empty())
            .is_some_and(|s| neighbour(s) && follows(s, bare))
            || lines[index + 1..]
                .iter()
                .find(|s| !s.trim().is_empty())
                .is_some_and(|s| neighbour(s) && follows(bare, s)))
}

/// The recovered label of line `index` at byte `start`, when it continues or opens a series.
fn restored_at<'a>(
    recovered: &[(usize, usize, &'a str)],
    index: usize,
    start: usize,
    current: Option<&str>,
) -> Option<&'a str> {
    recovered
        .iter()
        .find(|(line, at, label)| *line == index && *at == start && recovery_series(current, label))
        .map(|(_, _, label)| *label)
}

/// The offset after `start` in line `index` of the next recovered label that continues or
/// opens a series. A page-foot footnote whose number extraction lost does not.
fn next_restored(
    recovered: &[(usize, usize, &str)],
    index: usize,
    start: usize,
    current: Option<&str>,
) -> Option<usize> {
    recovered
        .iter()
        .filter(|(line, at, label)| {
            *line == index && *at > start && recovery_series(current, label)
        })
        .map(|(_, at, _)| at - start)
        .min()
}

/// The byte offset in `text` of the first sentence label that follows `current` and anchors.
fn following(
    text: &str,
    current: &str,
    occurrences: &HashMap<&str, Starts>,
    reading: Option<&str>,
) -> Option<usize> {
    let single = sentence_labels(text)
        .find(|(at, inner, plain)| {
            // An Australian framework paragraph can repeat the preceding
            // number. Require an independent start, even for a unique label.
            if inner.strip_prefix("AusCF") == Some(current) {
                return reading.is_some_and(|page| confirms_start(page, inner, &text[*at..]));
            }
            if !follows(current, inner) {
                return false;
            }
            let deleted = plain_start(&text[*at..])
                .split_once(char::is_whitespace)
                .is_some_and(|(_, tail)| after_omission(tail).is_some());
            deleted
                || occurrences.get(inner).is_some_and(|starts| {
                    if *plain {
                        starts.0 == 1
                    } else {
                        *starts == (0, 0, 1)
                    }
                })
                || reading.is_some_and(|page| confirms_start(page, inner, &text[*at..]))
        })
        .map(|(at, _, _)| at);
    if !text.contains('–') || text.trim_start().starts_with('|') || text.contains("<table") {
        return single;
    }
    let range = sentence_ends(text).find_map(|(at, _)| {
        let (first, _) = deleted_range(&text[at..])?;
        follows(current, first).then_some(at)
    });
    single.into_iter().chain(range).min()
}

/// True when `index` at byte `at` is a plain-number line at the foot of a page that already
/// anchored a paragraph, preceded by body text and followed only by wrapped lines or running text.
fn at_page_foot(anchored_here: bool, texts: &[&str], index: usize, at: usize, label: &str) -> bool {
    let running =
        |line: &str| footer(line) || (heading(line) && plain_start(line).starts_with("AASB "));
    at == 0
        && anchored_here
        && label.bytes().all(|b| b.is_ascii_digit())
        && texts[..index]
            .iter()
            .rev()
            .find(|line| !line.trim().is_empty() && !running(line))
            .is_some_and(|line| !heading(line))
        && texts[index + 1..]
            .iter()
            .all(|line| running(line) || (!heading(line) && label_at(line).is_none()))
}

fn section_reset_line(prev: Option<&str>, line: &str) -> bool {
    let trimmed = line.trim();
    let plain = plain_start(trimmed).trim_end_matches(['*', '_']).trim();
    let lower = plain.to_ascii_lowercase();
    let marked = trimmed.starts_with('#')
        || (trimmed.starts_with("**") && trimmed.ends_with("**"))
        || (trimmed.starts_with('*') && trimmed.ends_with('*'));
    let is_heading = (marked || prev.is_none_or(can_precede_paragraph))
        && !plain.ends_with(['.', ',', ';', ':', ')', ']'])
        && plain.split_whitespace().count() < 12;
    let deleted = (lower.starts_with("deleted ") && lower.ends_with(" text"))
        || (lower.starts_with("aasb ") && lower.contains("deleted ") && lower.ends_with(" text"));
    let appendix = plain
        .get(..9)
        .is_some_and(|p| p.eq_ignore_ascii_case("appendix "))
        && (marked
            || plain[9..]
                .split_whitespace()
                .nth(1)
                .is_none_or(|w| !w.starts_with(char::is_lowercase)));
    is_heading && (deleted || appendix)
}

fn date_start(line: &str) -> bool {
    plain_start(line)
        .split_whitespace()
        .nth(1)
        .is_some_and(|month| crate::derived::MONTHS.contains(&month.trim_end_matches([',', '.'])))
}

fn series_moved_past(current: Option<&str>, label: &str, later: &str) -> bool {
    parts(label)
        .zip(parts(later))
        .is_some_and(|((_, n_label), (p_later, n_later))| {
            !p_later.is_empty()
                || current.is_some_and(|c| !same_series(c, later))
                || (!later.starts_with("Aus") && n_later > n_label)
        })
}

fn later_line_labels<'a>(
    prev: Option<&str>,
    line: &'a str,
    idx: usize,
    recovered: &[(usize, usize, &'a str)],
) -> Vec<&'a str> {
    let line_label = label_at(line).filter(|l| {
        prev.is_none_or(can_precede_paragraph)
            && !(l.bytes().all(|b| b.is_ascii_digit()) && date_start(line))
    });
    let mut on_line: Vec<(usize, &str)> = line_label
        .map(|l| (0, l))
        .into_iter()
        .chain(
            sentence_labels(line)
                .filter(|(_, _, p)| *p)
                .map(|(at, l, _)| (at, l)),
        )
        .chain(
            recovered
                .iter()
                .filter(|(r, _, _)| *r == idx)
                .map(|(_, at, l)| (*at, *l)),
        )
        .collect();
    on_line.sort_unstable_by_key(|(at, _)| *at);
    on_line.into_iter().map(|(_, l)| l).collect()
}

fn scan_later_page<'a>(
    page: &'a Page,
    recovered: &[(usize, usize, &'a str)],
    current: Option<&str>,
    label: &str,
) -> Option<bool> {
    if front_matter(page) {
        return Some(false);
    }
    let texts: Vec<&str> = page.text.lines().collect();
    let (mut recent, mut anchored, mut in_footnote) = ([None, None], false, false);
    for (idx, line) in texts.iter().copied().enumerate() {
        let prev = idx.checked_sub(1).map(|i| texts[i]);
        if section_reset_line(prev, line) {
            return Some(false);
        }
        in_footnote = in_footnote || (anchored && footnote_at(recent, &texts, idx));
        if in_footnote || footer(line) || reference_footnote(line) {
            continue;
        }
        for later in later_line_labels(prev, line, idx, recovered) {
            recent = [Some(later), recent[0]];
            anchored = true;
            if later == label {
                return Some(true);
            }
            if series_moved_past(current, label, later) {
                return Some(false);
            }
        }
    }
    None
}

/// True when `label` appears on a later page in the same series (before front-matter reset,
/// a deleted-text or appendix heading, or a series change/restart/advance), either at a plain
/// start or recovered. Ignores footnotes, wrapped lines, table rows and bold-reproduced starts.
fn appears_later_in_series(
    pages_after: &[Page],
    recovered_after: &[Vec<(usize, usize, &str)>],
    current: Option<&str>,
    label: &str,
) -> bool {
    pages_after
        .iter()
        .zip(recovered_after)
        .find_map(|(page, recovered)| scan_later_page(page, recovered, current, label))
        .unwrap_or(false)
}

/// A later appendix can reuse the number of an inline paragraph. Require one
/// start on this physical page with the same label and opening words.
fn confirms_start(reading: &str, label: &str, text: &str) -> bool {
    let lines: Vec<_> = reading.lines().collect();
    let mut matches = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| label_at(line) == Some(label));
    let Some((index, line)) = matches.next() else {
        return false;
    };
    if matches.next().is_some() {
        return false;
    }
    // A list introduction can occupy a whole line of fewer than six words.
    // Require the complete labelled line in both readings.
    if label.starts_with("AusCF") && text.ends_with(':') && text == line.trim() {
        return true;
    }
    // Both label parsers have already isolated this exact prefix.
    let start = line.len() - plain_start(line).len() + label.len();
    let words = first_words(&[plain_start(text)], 0, label.len(), RECOVERY_WORDS);
    words.len() == RECOVERY_WORDS && first_words(&lines, index, start, RECOVERY_WORDS) == words
}

struct PageTail<'a, 'b, 'c> {
    reading: Option<&'a str>,
    texts: &'b [&'a str],
    recovered: &'b [(usize, usize, &'a str)],
    pages_after: &'a [Page],
    recovered_after: &'b [Vec<(usize, usize, &'a str)>],
    occurrences: &'b HashMap<&'c str, Starts>,
}

impl<'a> PageTail<'a, '_, '_> {
    fn restored(
        &self,
        index: usize,
        start: usize,
        anchored: bool,
        cur: Option<&str>,
    ) -> Option<&'a str> {
        restored_at(self.recovered, index, start, cur).filter(|label| {
            !(at_page_foot(anchored, self.texts, index, start, label)
                && appears_later_in_series(self.pages_after, self.recovered_after, cur, label))
        })
    }

    fn split_at(&self, rest: &str, index: usize, start: usize, cur: Option<&str>) -> Option<usize> {
        after_deleted_marker(rest)
            .or_else(|| following(rest, cur?, self.occurrences, self.reading))
            .into_iter()
            .chain(next_restored(self.recovered, index, start, cur))
            .min()
    }
}

fn append_line_parts<'a>(
    page: &'a Page,
    index: usize,
    skip: bool,
    tail: &PageTail<'a, '_, '_>,
    anchored_here: &mut bool,
    recent: &mut [Option<&'a str>; 2],
    lines: &mut Vec<Line<'a>>,
) {
    let full = tail.texts[index];
    let mut start = 0;
    loop {
        let rest = &full[start..];
        let restored = (!skip)
            .then(|| tail.restored(index, start, *anchored_here, recent[0]))
            .flatten();
        // Table rows can split on recovered labels, whilst a row's own label is at start == 0.
        let row = row_anchor(full, recent[0], tail.occurrences).filter(|_| !skip && start == 0);
        if let Some(label) = label_at(rest).filter(|_| !skip).or(row).or(restored) {
            *recent = [Some(label), recent[0]];
            *anchored_here = true;
        }
        let split = (!skip)
            .then(|| tail.split_at(rest, index, start, recent[0]))
            .flatten();
        let end = split.map_or(full.len(), |split| full[..start + split].trim_end().len());
        let text = &full[start..end];
        let anchor = row.or_else(|| label_at(text).filter(|_| !skip));
        lines.push(Line {
            page,
            number: index + 1,
            full,
            start,
            text,
            skip,
            anchor: anchor.or(restored),
            recovered: anchor.is_none() && restored.is_some(),
            repeated: start > 0
                && anchor
                    .and_then(|l| tail.occurrences.get(l))
                    .is_some_and(|(plain, rows, marked)| plain + rows + marked > 1),
        });
        let Some(split) = split else { break };
        start += split;
    }
}

fn append_page_lines<'a>(
    page_idx: usize,
    pages: &'a [Page],
    all_recovered: &[Vec<(usize, usize, &'a str)>],
    readings: Option<&'a [String]>,
    occurrences: &HashMap<&str, Starts>,
    recent: &mut [Option<&'a str>; 2],
    lines: &mut Vec<Line<'a>>,
) {
    let page = &pages[page_idx];
    let skip_page = front_matter(page);
    let texts: Vec<&str> = page.text.lines().collect();
    let tail = PageTail {
        reading: page_reading(page, readings),
        texts: &texts,
        recovered: &all_recovered[page_idx],
        pages_after: &pages[page_idx + 1..],
        recovered_after: &all_recovered[page_idx + 1..],
        occurrences,
    };
    // Successive lettered examples restart their numbering. Require the two
    // leading labels in the second reading and a section heading above them.
    if let [(first, 0, "1"), (_, _, "2"), ..] = tail.recovered
        && texts[..*first].iter().any(|line| {
            line.strip_prefix("# ")
                .and_then(|s| s.split_once(' '))
                .is_some_and(|(letter, _)| {
                    letter.len() == 1 && letter.as_bytes()[0].is_ascii_uppercase()
                })
        })
    {
        *recent = [None, None];
    }
    let (mut anchored_here, mut in_footnote) = (false, false);
    for index in 0..texts.len() {
        in_footnote =
            in_footnote || (!skip_page && anchored_here && footnote_at(*recent, &texts, index));
        let skip = skip_page
            || in_footnote
            || not_text(&texts, index, tail.recovered)
            || running_section(&texts, index);
        append_line_parts(page, index, skip, &tail, &mut anchored_here, recent, lines);
    }
}

fn lines_with<'a>(
    pages: &'a [Page],
    occurrences: &HashMap<&str, Starts>,
    all_recovered: &[Vec<(usize, usize, &'a str)>],
    readings: Option<&'a [String]>,
) -> Vec<Line<'a>> {
    let mut lines = Vec::new();
    // The last two anchored labels, the current one first.
    let mut recent: [Option<&str>; 2] = [None, None];
    for page_idx in 0..pages.len() {
        append_page_lines(
            page_idx,
            pages,
            all_recovered,
            readings,
            occurrences,
            &mut recent,
            &mut lines,
        );
    }
    lines
}

/// True when a label that would follow `label` starts inside `text` after a sentence end.
fn label_inside(label: &str, text: &str) -> bool {
    sentence_ends(text)
        .filter_map(|(at, _)| label_at(&text[at..]))
        .any(|inner| follows(label, inner))
}

/// The candidate `lookup` reports and the text a paragraph search matches, which an
/// oversized candidate keeps although its output withholds it.
fn candidate(
    lines: &[Line<'_>],
    label: &str,
    start: usize,
    next: Option<&(usize, &str)>,
) -> (Value, String) {
    let mut end = next.map_or(lines.len(), |(index, _)| *index);
    let mut reasons = Vec::new();
    if !next.is_some_and(|(i, next_label)| !lines[*i].repeated && follows(label, next_label)) {
        reasons.push("No adjacent numbered paragraph confirms the ending.");
    }
    let section = |i: usize| section_heading(&lines[start..i], &lines[i]);
    let mut interior = start + 1..end;
    if let Some(index) = interior.find(|i| !lines[*i].skip && section(*i)) {
        if interior.any(|i| !lines[i].skip && !lines[i].text.trim().is_empty() && !section(i)) {
            reasons.push("A section heading interrupts text before the next paragraph anchor.");
        }
        end = index;
    }
    let selected = &lines[start..end];
    reasons.extend(span_reasons(selected));
    if selected
        .iter()
        .any(|line| !line.skip && label_inside(label, line.text))
    {
        reasons.push(
            "A following paragraph label appears inside a line of this candidate; read the source page for where it ends.",
        );
    }
    let mut fragments = fragments(selected);
    let mut footnotes: Vec<_> = selected
        .iter()
        .filter(|line| reference_footnote(line.text))
        .map(|line| {
            json!({"pdf_page":line.page.page,"line":line.number,"text":line.text,
            "provenance":line.page.provenance,"needs_review":line.page.needs_review})
        })
        .collect();
    let bytes: usize = fragments
        .iter()
        .chain(&footnotes)
        .map(|f| f["text"].as_str().map_or(0, str::len))
        .sum();
    let search = joined(&fragments);
    if bytes > 65_536 {
        reasons.push("The candidate exceeds 64 KiB; read the cited pages for its text.");
        for fragment in fragments.iter_mut().chain(&mut footnotes) {
            fragment["text"] = Value::Null;
        }
    }
    let candidate = json!({"needs_review":!reasons.is_empty(),"review_reasons":reasons,
    "next_paragraph":next.map(|(_, label)| *label),"fragments":fragments,"reference_footnotes":footnotes});
    (candidate, search)
}

/// PDF typography sometimes promotes a wrapped sentence to a heading.
fn section_heading(previous: &[Line<'_>], line: &Line<'_>) -> bool {
    let text = line.text;
    let plain = plain_start(text).trim_end_matches('*');
    deleted_range(text).is_some()
        || heading(text)
            && !introduced_caption(previous, text)
            && !(text.starts_with("## ")
                && (plain.starts_with(char::is_lowercase)
                    || (line.page.page == previous[0].page.page
                        && plain.ends_with(['.', ',', ';']))))
}

fn span_reasons(selected: &[Line<'_>]) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    if selected.first().is_some_and(|line| line.recovered) {
        reasons.push(
            "Extraction lost this label; the second reader places it. Read the source page to confirm.",
        );
    }
    if selected.iter().skip(1).any(|line| {
        heading(line.text)
            && !footer(line.text)
            && (!line.skip
                || ["APPENDIX ", "STANDARD", "BASIS FOR CONCLUSIONS"]
                    .iter()
                    .any(|s| plain_start(line.text).starts_with(s)))
    }) {
        reasons
            .push("Check the continuation across a running caption or a line marked as a heading.");
    }
    if selected.windows(2).any(|pair| {
        pair[0].page.page != pair[1].page.page
            && pair[0].page.page.checked_add(1) != Some(pair[1].page.page)
    }) {
        reasons.push("A physical page is missing within the candidate span.");
    }
    if selected
        .iter()
        .any(|line| !line.skip && (line.page.needs_review || line.page.provenance != "native"))
    {
        reasons.push("The source span includes OCR or a page flagged for review.");
    }
    // A row holding only the candidate's own label and text is a paragraph, not a table.
    let own_row = |line: &Line<'_>| {
        table_label(line.text).is_some_and(|(label, alone)| alone && line.anchor == Some(label))
    };
    if selected.iter().any(|line| {
        !line.skip
            && !own_row(line)
            && (line.text.trim_start().starts_with('|') || line.text.contains("<table"))
    }) {
        reasons.push("The candidate includes a table whose layout requires source review.");
    }
    reasons
}

fn fragments(selected: &[Line<'_>]) -> Vec<Value> {
    let mut fragments = Vec::new();
    let mut chunk = Vec::<&Line<'_>>::new();
    let flush = |chunk: &mut Vec<&Line<'_>>, fragments: &mut Vec<Value>| {
        while chunk.last().is_some_and(|line| line.text.trim().is_empty()) {
            chunk.pop();
        }
        if let (Some(first), Some(last)) = (chunk.first(), chunk.last()) {
            let text = chunk
                .iter()
                .map(|line| line.text)
                .collect::<Vec<_>>()
                .join("\n");
            let mut fragment = json!({"pdf_page":first.page.page,"start_line":first.number,"end_line":last.number,
                "text":text,"page_text_sha256":hash(first.page.text.as_bytes()),
                "provenance":first.page.provenance,"needs_review":first.page.needs_review});
            // Columns are one-based characters, present only when a line is split.
            if first.start > 0 {
                fragment["start_column"] = json!(first.full[..first.start].chars().count() + 1);
            }
            let end = last.start + last.text.len();
            if end < last.full.len() {
                fragment["end_column"] = json!(last.full[..end].chars().count());
            }
            fragments.push(fragment);
        }
        chunk.clear();
    };
    for line in selected {
        if line.skip {
            flush(&mut chunk, &mut fragments);
            continue;
        }
        if chunk
            .last()
            .is_some_and(|previous| previous.page.page != line.page.page)
        {
            flush(&mut chunk, &mut fragments);
        }
        if !chunk.is_empty() || !line.text.trim().is_empty() {
            chunk.push(line);
        }
    }
    flush(&mut chunk, &mut fragments);
    fragments
}

pub(crate) fn check_label(label: &str) -> Result<()> {
    if label.len() > 32 || !label.is_ascii() || !valid_label(label) {
        return Err("use an exact paragraph label such as 35, B19, Aus25.1 or BC1; request the parent paragraph for lettered subparagraphs".into());
    }
    Ok(())
}

/// One anchored paragraph: its label, the physical page of its anchor, its candidate and
/// its search text.
pub(crate) struct Anchored {
    pub label: String,
    pub pdf_page: u32,
    pub candidate: Value,
    pub text: String,
}

/// Every anchored paragraph of one PDF in reading order, delimited as `lookup` delimits it.
/// `readings` holds the second reader's text of each page, if the snapshot has it.
pub(crate) fn index(pages: &[Page], readings: Option<&[String]>) -> Vec<Anchored> {
    let lines = page_lines(pages, readings);
    let anchors: Vec<_> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| line.anchor.map(|label| (i, label)))
        .collect();
    anchors
        .iter()
        .enumerate()
        .map(|(position, (start, label))| {
            let (candidate, text) = candidate(&lines, label, *start, anchors.get(position + 1));
            Anchored {
                label: (*label).to_owned(),
                pdf_page: lines[*start].page.page,
                candidate,
                text,
            }
        })
        .collect()
}

/// The lookup result for `label` from every candidate in reading order.
pub(crate) fn resolve(label: &str, candidates: Vec<Value>) -> Value {
    let count = candidates.len();
    let status = match count {
        0 => "not_found",
        1 if candidates[0]["needs_review"] == false => "found",
        1 => "needs_review",
        _ => "ambiguous",
    };
    let candidates: Vec<_> = candidates.into_iter().take(20).collect();
    json!({"paragraph":label,"status":status,"candidate_count":count,"candidates":candidates,
    "candidates_truncated":count > 20,
    "boundary":"Lookup uses extracted line anchors in the selected PDF, not a substring search or applicability decision. Repeated labels remain ambiguous. Read physical PDF pages for missing labels, layout or uncertain boundaries."})
}

pub(crate) fn lookup(pages: &[Page], label: &str) -> Result<Value> {
    check_label(label)?;
    let candidates = index(pages, None)
        .into_iter()
        .filter(|anchored| anchored.label == label)
        .map(|anchored| anchored.candidate)
        .collect();
    Ok(resolve(label, candidates))
}

fn tokens(text: &str) -> Vec<String> {
    crate::literal(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// True when the fragment's words appear contiguously in `reading`, starting and ending on
/// reading word boundaries. Case is kept and markup and punctuation are ignored. The reader
/// may split one fragment word into adjacent pieces (for example at a kerning gap), but no
/// reading word may be skipped, joined across fragment words or matched in part.
fn contiguous(fragment: &str, reading: &str) -> bool {
    let (fragment, reading) = (tokens(fragment), tokens(reading));
    let matches_at = |mut next: usize| {
        fragment.iter().all(|word| {
            let mut rest = word.as_str();
            while !rest.is_empty() {
                match reading
                    .get(next)
                    .and_then(|piece| rest.strip_prefix(piece.as_str()))
                {
                    Some(remaining) => (rest, next) = (remaining, next + 1),
                    None => return false,
                }
            }
            true
        })
    };
    !fragment.is_empty() && (0..reading.len()).any(matches_at)
}

fn found_fragments(result: &Value) -> Result<Vec<(String, u64)>> {
    let mut fragments = Vec::new();
    for fragment in result["candidates"][0]["fragments"]
        .as_array()
        .into_iter()
        .flatten()
    {
        match (fragment["text"].as_str(), fragment["pdf_page"].as_u64()) {
            (Some(text), Some(page)) if page > 0 => fragments.push((text.to_owned(), page)),
            _ => return Err("found paragraph has a fragment without text or a page".into()),
        }
    }
    if fragments.is_empty() {
        return Err("found paragraph has no fragments".into());
    }
    Ok(fragments)
}

fn flag_for_review(result: &mut Value, reason: &str) {
    let candidate = &mut result["candidates"][0];
    candidate["needs_review"] = json!(true);
    if let Some(reasons) = candidate["review_reasons"].as_array_mut() {
        reasons.push(json!(reason));
    }
    result["status"] = json!("needs_review");
}

/// Confirms a `found` paragraph against an independent reading of the same PDF pages.
/// Without that reading the status becomes `found_unconfirmed`; a mismatch or a fragment
/// without words needs review.
/// A found result without fragments, fragment text or physical pages is an error.
pub(crate) fn confirm(result: &mut Value, reading: Option<&(String, Vec<String>)>) -> Result<()> {
    if result["status"] != "found" {
        result["second_reader"] = json!({"status":"not_checked"});
        return Ok(());
    }
    let fragments = found_fragments(result)?;
    if fragments.iter().any(|(text, _)| tokens(text).is_empty()) {
        flag_for_review(
            result,
            "A fragment has no words for a second reader to confirm.",
        );
        result["second_reader"] = json!({"status":"not_checked"});
        return Ok(());
    }
    let Some((reader, pages)) = reading else {
        result["status"] = json!("found_unconfirmed");
        result["second_reader"] = json!({"status":"unavailable"});
        return Ok(());
    };
    let mut unconfirmed: Vec<u64> = fragments
        .iter()
        .filter(|(text, page)| {
            !usize::try_from(*page - 1)
                .ok()
                .and_then(|index| pages.get(index))
                .is_some_and(|reading| contiguous(text, reading))
        })
        .map(|(_, page)| *page)
        .collect();
    unconfirmed.dedup();
    if unconfirmed.is_empty() {
        result["second_reader"] = json!({"status":"confirmed","reader":reader});
        return Ok(());
    }
    flag_for_review(
        result,
        "A second reader did not confirm the fragment's words in order on its page.",
    );
    result["second_reader"] =
        json!({"status":"mismatch","reader":reader,"unconfirmed_pages":unconfirmed});
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn page(number: u32, text: &str) -> Page {
        Page {
            page: number,
            text: text.into(),
            provenance: "native".into(),
            needs_review: false,
        }
    }

    #[test]
    fn second_reader_words_must_appear_contiguously_on_the_page() {
        let fragment = "**35** A fabricated requirement applies.";
        assert!(contiguous(
            fragment,
            "Header\n35 A fabri cated require-\nment\napplies. 36"
        ));
        assert!(!contiguous(fragment, "35 A fabricated requirement."));
        assert!(!contiguous(
            fragment,
            "35 A requirement applies fabricated."
        ));
        assert!(!contiguous(
            fragment,
            "35 a fabricated requirement applies."
        ));
        // No match inside longer words, across skipped words or across joined words.
        assert!(!contiguous("one cat", "stone category"));
        assert!(!contiguous("alpha beta", "alpha unrelated beta"));
        assert!(!contiguous(
            "fabricated re-\nquirement",
            "fabricated requirement"
        ));
        assert!(!contiguous("--", "-- text"));
    }

    #[test]
    fn found_paragraphs_need_an_independent_reading_of_their_pages() {
        let pages = [page(
            1,
            "35 A fabricated requirement.\n36 Next requirement.",
        )];
        let checked = |reading: Option<&(String, Vec<String>)>| {
            let mut result = lookup(&pages, "35").unwrap();
            assert_eq!(result["status"], "found");
            confirm(&mut result, reading).unwrap();
            result
        };
        let reader = |text: &str| ("fabricated 1".to_owned(), vec![text.to_owned()]);
        let confirmed = checked(Some(&reader("35 A fabricated requirement. 36 Next")));
        assert_eq!(confirmed["status"], "found");
        assert_eq!(confirmed["second_reader"]["status"], "confirmed");
        assert_eq!(confirmed["second_reader"]["reader"], "fabricated 1");
        let mismatch = checked(Some(&reader("35 A requirement. 36 Next")));
        assert_eq!(mismatch["status"], "needs_review");
        assert_eq!(mismatch["second_reader"]["status"], "mismatch");
        assert_eq!(mismatch["second_reader"]["unconfirmed_pages"], json!([1]));
        assert_eq!(mismatch["candidates"][0]["needs_review"], true);
        let missing_page = checked(Some(&("fabricated 1".to_owned(), vec![])));
        assert_eq!(missing_page["status"], "needs_review");
        let unavailable = checked(None);
        assert_eq!(unavailable["status"], "found_unconfirmed");
        assert_eq!(unavailable["second_reader"]["status"], "unavailable");
        let repeated = [pages[0].text.as_str(), "35 Again.\n36 Next."];
        let repeated: Vec<_> = (1..).zip(repeated).map(|(n, t)| page(n, t)).collect();
        let mut ambiguous = lookup(&repeated, "35").unwrap();
        confirm(&mut ambiguous, None).unwrap();
        assert_eq!(ambiguous["status"], "ambiguous");
        assert_eq!(ambiguous["second_reader"]["status"], "not_checked");
    }

    #[test]
    fn malformed_found_results_cannot_be_confirmed() {
        let mut found = lookup(&[page(1, "35 A fabricated requirement.\n36 Next.")], "35").unwrap();
        // A second valid fragment ensures a malformed one cannot simply be skipped.
        let valid = found["candidates"][0]["fragments"][0].clone();
        found["candidates"][0]["fragments"]
            .as_array_mut()
            .unwrap()
            .push(valid);
        let reading = (
            "fabricated 1".to_owned(),
            vec!["35 A fabricated requirement.".to_owned()],
        );
        let fragment = "/candidates/0/fragments/0";
        let mutations: [(&str, Value); 4] = [
            ("/candidates/0/fragments", json!([])),
            ("/candidates/0/fragments", Value::Null),
            (&format!("{fragment}/text"), Value::Null),
            (&format!("{fragment}/pdf_page"), Value::Null),
        ];
        for (pointer, value) in mutations {
            let mut result = found.clone();
            *result.pointer_mut(pointer).unwrap() = value;
            assert!(confirm(&mut result, Some(&reading)).is_err(), "{pointer}");
            assert!(confirm(&mut result, None).is_err(), "{pointer}");
        }
        let mut blank = found.clone();
        blank["candidates"][0]["fragments"][0]["text"] = json!("--");
        confirm(&mut blank, Some(&reading)).unwrap();
        assert_eq!(blank["status"], "needs_review");
    }

    #[test]
    fn wordless_fragments_need_review_without_a_reading() {
        let mut blank = lookup(&[page(1, "35 A fabricated requirement.\n36 Next.")], "35").unwrap();
        blank["candidates"][0]["fragments"][0]["text"] = json!("--");
        confirm(&mut blank, None).unwrap();
        assert_eq!(blank["status"], "needs_review");
        assert_eq!(blank["candidates"][0]["needs_review"], true);
    }

    #[test]
    fn exact_labels_do_not_match_references_contents_or_longer_labels() {
        let pages = [
            page(1, "# CONTENTS\n35 Reference heading 9\n36 Other heading 10"),
            page(
                2,
                "34 A fabricated reference to paragraph 35.\n\n350 A separate fabricated paragraph.\n\n**35** A fabricated requirement.\n(a) A condition.\n\n36 The next requirement.",
            ),
        ];
        let found = lookup(&pages, "35").unwrap();
        assert_eq!(found["status"], "found");
        assert_eq!(found["candidate_count"], 1);
        let fragment = &found["candidates"][0]["fragments"][0];
        assert_eq!(fragment["pdf_page"], 2);
        assert_eq!(fragment["start_line"], 5);
        assert_eq!(fragment["end_line"], 6);
        assert!(fragment["text"].as_str().unwrap().ends_with("A condition."));
        assert!(
            lookup(&pages, "35(a)")
                .unwrap_err()
                .to_string()
                .contains("parent")
        );
    }

    #[test]
    fn paragraphs_continue_across_pages_with_exact_source_spans() {
        let pages = [
            page(
                8,
                "B18 Previous requirement.\n\nB19 A fabricated requirement begins.\n(a) First condition.\n\n## AASB 15-compiled APPENDIX B\nAuthorised Version F123 registered 01/01/2026",
            ),
            page(
                9,
                "## AASB 15-compiled APPENDIX B\nContinuation of the first condition.\n(b) Second condition.\n\nB20 Next requirement.",
            ),
        ];
        let found = lookup(&pages, "B19").unwrap();
        assert_eq!(found["status"], "found");
        let fragments = found["candidates"][0]["fragments"].as_array().unwrap();
        assert_eq!(fragments.len(), 2);
        assert_eq!(fragments[0]["start_line"], 3);
        assert_eq!(fragments[1]["start_line"], 2);
        assert_eq!(fragments[1]["end_line"], 3);
        for fragment in fragments {
            let p = &pages[fragment["pdf_page"].as_u64().unwrap() as usize - 8];
            let start = fragment["start_line"].as_u64().unwrap() as usize - 1;
            let end = fragment["end_line"].as_u64().unwrap() as usize;
            assert_eq!(
                fragment["text"],
                p.text
                    .lines()
                    .skip(start)
                    .take(end - start)
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            assert_eq!(fragment["page_text_sha256"], hash(p.text.as_bytes()));
        }
    }

    #[test]
    fn aus_and_appendix_labels_are_distinct() {
        let pages = [page(
            1,
            "25 Base requirement.\nAus25.1 Australian requirement.\nAus25.2 Following requirement.\n26 Another requirement.\nB19 Appendix requirement.\nB20 Another appendix requirement.",
        )];
        assert_eq!(lookup(&pages, "Aus25.1").unwrap()["status"], "found");
        assert_eq!(lookup(&pages, "B19").unwrap()["status"], "found");
        assert_eq!(lookup(&pages, "19").unwrap()["status"], "not_found");
        for label in ["", "35 OR 36", "../35", "é35", "B", "1..2"] {
            assert!(lookup(&pages, label).is_err());
        }
    }

    #[test]
    fn boundary_confirmation_checks_dotted_and_lettered_sequences() {
        for (a, b) in [
            ("B19", "B20"),
            ("25", "Aus25.1"),
            ("Aus25.1", "Aus25.2"),
            ("Aus25.2", "26"),
            ("35", "35A"),
            ("35A", "35B"),
        ] {
            assert!(follows(a, b), "{a} -> {b}");
        }
        for (a, b) in [
            ("Aus25.1", "Aus25.9"),
            ("B19", "B21"),
            ("35", "35C"),
            ("35A", "35A"),
            ("B19", "BC20"),
        ] {
            assert!(!follows(a, b), "{a} -> {b}");
        }
    }

    #[test]
    fn duplicate_ocr_and_uncertain_spans_are_never_silently_resolved() {
        let mut ocr = page(2, "35 Another fabricated occurrence.\n36 Next requirement.");
        ocr.needs_review = true;
        ocr.provenance = "ocr".into();
        let pages = [
            page(1, "35 A fabricated occurrence.\n36 Next requirement."),
            ocr,
        ];
        assert_eq!(lookup(&pages, "35").unwrap()["status"], "ambiguous");
        assert_eq!(lookup(&pages[1..], "35").unwrap()["status"], "needs_review");
        for text in [
            "35 Final unbounded text.",
            "35 Text.\n# New section\nUnanchored content.\n36 Next.",
            "35 Text.\n39 Gap.",
            "35 Text.\n| Column | Value |\n36 Next.",
        ] {
            assert_eq!(
                lookup(&[page(1, text)], "35").unwrap()["status"],
                "needs_review"
            );
        }
        assert_eq!(
            lookup(
                &[page(1, "35 Begins here."), page(3, "Continues.\n36 Next.")],
                "35"
            )
            .unwrap()["status"],
            "needs_review"
        );
    }

    #[test]
    fn heading_markup_on_subparagraphs_keeps_the_parent_complete() {
        for text in [
            "## 67 Fabricated requirement:\n\n## (a) First condition\n\n## (b) Second condition\n\n68 Next requirement.",
            "67 Fabricated requirement:\n**(a) First condition**\n**(b) Second condition**\n**(iv) Nested condition**\n68 Next requirement.",
        ] {
            let found = lookup(&[page(1, text)], "67").unwrap();
            assert_eq!(found["status"], "found");
            assert_eq!(found["candidates"][0]["next_paragraph"], "68");
            let retained = found["candidates"][0]["fragments"][0]["text"]
                .as_str()
                .unwrap();
            assert_eq!(
                retained,
                text.split("\n68 Next requirement.")
                    .next()
                    .unwrap()
                    .trim_end()
            );
        }
    }

    #[test]
    fn headings_and_correspondence_footnotes_are_separate_from_paragraph_text() {
        let pages = [page(
            1,
            "157 A fabricated requirement.\n21 Corresponding AASB Standard: AASB 15.\n# Following section\n\n158 The next requirement.",
        )];
        let found = lookup(&pages, "157").unwrap();
        assert_eq!(found["status"], "found");
        assert_eq!(
            found["candidates"][0]["fragments"][0]["text"],
            "157 A fabricated requirement."
        );
        assert_eq!(found["candidates"][0]["reference_footnotes"][0]["line"], 2);
        assert_eq!(lookup(&pages, "21").unwrap()["status"], "not_found");
    }

    #[test]
    fn copyright_notice_clauses_are_not_paragraphs() {
        let pages = [
            page(
                2,
                "COPYRIGHT\n1 Fabricated notice clause.\n2 Fabricated notice clause.\n3 Fabricated notice clause.",
            ),
            page(3, "4 Fabricated notice clause.\n**AASB 99 COPYRIGHT**"),
            page(5, "3 Fabricated scope paragraph.\n4 Next paragraph."),
        ];
        let found = lookup(&pages, "3").unwrap();
        assert_eq!(found["status"], "found");
        assert_eq!(found["candidates"][0]["fragments"][0]["pdf_page"], 5);
        assert_eq!(lookup(&pages, "4").unwrap()["candidate_count"], 1);
        assert_eq!(lookup(&pages, "1").unwrap()["status"], "not_found");
    }

    #[test]
    fn a_label_after_a_deleted_marker_anchors_on_the_same_line() {
        let line = "C1 [Deleted by the AASB] AusC1.1 A fabricated effective date of 1 January";
        let pages = [page(
            1,
            &format!("{line}\n\n2025. Fabricated earlier application.\nC1A Next paragraph."),
        )];
        let found = lookup(&pages, "AusC1.1").unwrap();
        assert_eq!(found["status"], "found");
        let fragment = &found["candidates"][0]["fragments"][0];
        assert_eq!(
            (fragment["start_line"].clone(), fragment["end_line"].clone()),
            (json!(1), json!(3))
        );
        assert_eq!(fragment["start_column"], 26);
        assert!(fragment.get("end_column").is_none());
        assert_eq!(
            fragment["text"],
            format!("{}\n\n2025. Fabricated earlier application.", &line[25..])
        );
        let deleted = lookup(&pages, "C1").unwrap();
        assert_eq!(deleted["status"], "found");
        let fragment = &deleted["candidates"][0]["fragments"][0];
        assert_eq!(fragment["text"], "C1 [Deleted by the AASB]");
        assert_eq!(fragment["end_column"], 24);
        assert!(fragment.get("start_column").is_none());
        // Text after a marker that is not a label stays with the deleted paragraph.
        let plain = [page(
            1,
            "5 [Deleted by the AASB] Fabricated heading\n6 Next.",
        )];
        assert_eq!(lookup(&plain, "5").unwrap()["status"], "found");
        assert!(
            lookup(&plain, "5").unwrap()["candidates"][0]["fragments"][0]
                .get("end_column")
                .is_none()
        );
    }

    #[test]
    fn a_following_label_after_a_sentence_end_anchors_mid_line() {
        let first = "C1B Fabricated text. It ends here. C2 For the fabricated purposes.";
        let pages = [page(
            1,
            &format!(
                "{first}\n\nC3 Fabricated relief. C4 In the first fabricated period.\n(a) A condition.\nC5 Next."
            ),
        )];
        let c1b = lookup(&pages, "C1B").unwrap();
        assert_eq!(c1b["status"], "found");
        let fragment = &c1b["candidates"][0]["fragments"][0];
        assert_eq!(fragment["text"], "C1B Fabricated text. It ends here.");
        assert_eq!(fragment["end_column"], 34);
        let c2 = lookup(&pages, "C2").unwrap();
        assert_eq!(c2["status"], "found");
        let fragment = &c2["candidates"][0]["fragments"][0];
        assert_eq!(fragment["text"], &first[35..]);
        assert_eq!(fragment["start_column"], 36);
        assert_eq!(lookup(&pages, "C3").unwrap()["status"], "found");
        let c4 = lookup(&pages, "C4").unwrap();
        assert_eq!(c4["status"], "found");
        assert_eq!(
            c4["candidates"][0]["fragments"][0]["text"],
            "C4 In the first fabricated period.\n(a) A condition."
        );
    }

    #[test]
    fn a_sentence_end_inside_bold_or_after_a_footnote_marker_anchors_mid_line() {
        let first =
            "**1 Fabricated aim for a test entity.¹** 2 This rule asks for fabricated words.";
        let third = "**3 Fabricated scope words.** 4 To meet it, an entity shall add words.";
        // A page-foot footnote numbered like a paragraph does not stop it anchoring mid-line.
        let pages = [
            page(
                1,
                &format!(
                    "## Objective\n\n{first}\n\n## Scope\n\n{third}\n5 Next.\n1 Fabricated footnote words."
                ),
            ),
            page(
                2,
                "B1 Fabricated guidance words.\n\n2 Fabricated footnote words.\n\n**AASB S2-compiled APPENDIX B**",
            ),
        ];
        for (label, text) in [
            ("1", "**1 Fabricated aim for a test entity.¹**"),
            ("2", "2 This rule asks for fabricated words."),
            ("3", "**3 Fabricated scope words.**"),
            ("4", "4 To meet it, an entity shall add words."),
        ] {
            let found = lookup(&pages, label).unwrap();
            assert_eq!(found["status"], "found", "{label}");
            assert_eq!(found["candidates"][0]["fragments"][0]["text"], text);
        }
    }

    #[test]
    fn mid_line_references_and_numbers_do_not_anchor() {
        for text in [
            // The same after a sentence end inside bold or after a footnote marker.
            "C3 Fabricated text.** C4 and C5 also apply.\nC4 Next.",
            "C3 Fabricated text.¹** C9 Applies instead.\nC4 Next.",
            // A reference that ends a sentence, then an unrelated number.
            "C3 See paragraph C4. 2025 was a year.\nC4 Next.",
            // The next label begins a sentence but is a reference: lower case follows it.
            "C3 Fabricated text. C4 and C5 also apply.\nC4 Next.",
            // A label out of sequence is a reference, not the next paragraph.
            "C3 Fabricated text. C9 Applies instead.\nC4 Next.",
            "C3 Fabricated text.\n| Cell ends. C4 In a table. |\nC4 Next.",
            // A label repeated elsewhere in the PDF, as reproduced text repeats it, stays
            // inside its line so that it cannot make a lookup ambiguous.
            "C3 Fabricated text. C4 In the main text.\nC5 Next.\n## Reproduced\nC4 Copy.\nC5 Next.",
            // A copy after bold leaves the main text's label its anchor.
            "C3 Fabricated text. C4 In the main text.\nC5 Next.\n## Reproduced\nC3 Copy.** C4 Copy.\nC5 Next.",
        ] {
            let pages = [page(1, text)];
            assert_eq!(
                lookup(&pages, "C4").unwrap()["candidate_count"],
                1,
                "{text}"
            );
            assert_eq!(
                lookup(&pages, "C9").unwrap()["status"],
                "not_found",
                "{text}"
            );
        }
        // A following label with lower case after it is still flagged for review.
        let flagged = lookup(
            &[page(
                1,
                "C3 Fabricated text. C4 and C5 also apply.\nC4 Next.",
            )],
            "C3",
        )
        .unwrap();
        let reasons = flagged["candidates"][0]["review_reasons"].to_string();
        assert!(reasons.contains("inside a line"), "{reasons}");
        // So is one after bold that reproduced text repeats.
        let copy = lookup(
            &[page(
                1,
                "C3 Fabricated text. C4 In the main text.\nC5 Next.\n## Reproduced\nC3 Copy.** C4 Copy.\nC5 Next.",
            )],
            "C3",
        )
        .unwrap();
        let reasons = copy["candidates"][1]["review_reasons"].to_string();
        assert!(reasons.contains("inside a line"), "{reasons}");
    }

    #[test]
    fn out_of_sequence_footnotes_at_a_page_foot_are_not_paragraphs() {
        let pages = [
            page(5, "3 Fabricated scope paragraph.\n4 Next paragraph."),
            page(
                9,
                "BC28 Fabricated basis.\nBC29 Fabricated feedback.\n\n3 *Fabricated Act 2001*, section 1. Fabricated\nconvention continues.\n\n**AASB 99-compiled BASIS FOR CONCLUSIONS**",
            ),
            page(10, "BC30 Next basis."),
        ];
        let found = lookup(&pages, "3").unwrap();
        assert_eq!(found["status"], "found");
        assert_eq!(found["candidates"][0]["fragments"][0]["pdf_page"], 5);
        let bc29 = lookup(&pages, "BC29").unwrap();
        assert_eq!(bc29["status"], "found");
        assert_eq!(bc29["candidates"][0]["next_paragraph"], "BC30");
        let text = bc29["candidates"][0]["fragments"].to_string();
        assert!(
            !text.contains("Fabricated Act") && !text.contains("convention"),
            "{text}"
        );
    }

    #[test]
    fn paragraphs_at_a_page_foot_that_are_not_footnotes_still_anchor() {
        for (text, label) in [
            // A gap in the sequence: a later number is not a footnote.
            (
                "12 Fabricated text.\n13 Fabricated text.\n\n15 Fabricated later paragraph.",
                "15",
            ),
            // A series that restarts after a heading.
            (
                "BC29 Fabricated basis.\n\n## Fabricated heading\n\n1 Fabricated objective.",
                "1",
            ),
            // A footnote is not followed by a lettered paragraph on its page.
            (
                "BC29 Fabricated basis.\n3 Fabricated text.\nB1 Fabricated guidance.",
                "3",
            ),
        ] {
            let found = lookup(&[page(1, text)], label).unwrap();
            assert_eq!(found["candidate_count"], 1, "{text}");
        }
        // A page of numbered paragraphs with no anchor above them holds no footnote.
        let pages = [
            page(1, "C9 Fabricated transition."),
            page(
                2,
                "# Fabricated deleted text\n*Fabricated note.*\n47 Fabricated text.\n48 Fabricated text.",
            ),
        ];
        assert_eq!(lookup(&pages, "47").unwrap()["status"], "found");
        // An amending standard numbers its instructions between reproduced paragraphs; an
        // instruction followed by an underlined inserted paragraph is not a footnote.
        let pages = [
            page(
                5,
                "5 Paragraph 93 is amended.\n28 Fabricated reproduced text.",
            ),
            page(
                6,
                "93 Fabricated reproduced text.\n\n6 Paragraph AusC6.1 is added.\n\n<u>AusC6.1 Fabricated inserted text.</u>\n\n## AASB 9999-9 STANDARD",
            ),
            page(7, "7 Paragraph 99 is deleted."),
        ];
        assert_eq!(lookup(&pages, "6").unwrap()["status"], "found");
    }

    #[test]
    fn footnote_continuations_and_embedded_paragraph_labels_are_distinguished() {
        let wrapped = ["Body text.", "91 Fabricated footnote.", "Continuation."];
        assert!(at_page_foot(true, &wrapped, 1, 0, "91"));
        let followed_by_label = [wrapped[0], wrapped[1], "92 Next paragraph."];
        assert!(!at_page_foot(true, &followed_by_label, 1, 0, "91"));
        assert_eq!(
            later_line_labels(None, "Body text. C4 Next paragraph.", 0, &[]),
            ["C4"]
        );
        assert!(later_line_labels(None, "Body text.** C4 Next paragraph.", 0, &[]).is_empty());
    }

    #[test]
    fn review_flag_accepts_legacy_candidates_without_a_reason_list() {
        let mut result = json!({"status":"found","candidates":[{"needs_review":false}]});
        flag_for_review(&mut result, "Fragment has no words.");
        assert_eq!(result["status"], "needs_review");
        assert_eq!(result["candidates"][0]["needs_review"], true);
    }

    #[test]
    fn a_label_alone_in_a_table_rows_first_cell_anchors_in_sequence() {
        // The shape extraction gives a paragraph laid out beside a table's last row.
        let text = "**3 This Standard applies to:**\n\n**(a) fabricated risks, which are:**\n\n|||(i)|fabricated physical risks; and|\n|---|---|---|---|\n||(b)|(ii) fabricated opportunities.|fabricated transition risks; and|\n|4|Fabricated risks that cannot affect prospects are outside its scope.|||\n\n## Fabricated heading\n\n**5 The fabricated objective.**";
        let pages = [page(7, text)];
        let four = lookup(&pages, "4").unwrap();
        assert_eq!(four["status"], "found");
        assert_eq!(
            four["candidates"][0]["fragments"][0]["text"],
            "|4|Fabricated risks that cannot affect prospects are outside its scope.|||"
        );
        // Paragraph 3 now ends at 4, but its own garbled table rows still need review.
        let three = &lookup(&pages, "3").unwrap()["candidates"][0];
        assert_eq!(three["next_paragraph"], "4");
        let reasons = three["review_reasons"].to_string();
        assert!(!reasons.contains("No adjacent"), "{reasons}");
        assert!(reasons.contains("table"), "{reasons}");
        // A Basis for Conclusions table listing a paragraph does not stop the paragraph
        // anchoring inside a line.
        let pages = [
            page(
                9,
                "Aus1.15 Fabricated text. Aus1.15.1 In respect of fabricated entities.\nAus1.16 Next.",
            ),
            page(
                57,
                "BC5 Fabricated basis.\n|Aus1.15.1|To clarify fabricated text.|",
            ),
        ];
        assert_eq!(lookup(&pages, "Aus1.15.1").unwrap()["status"], "found");
        // A row whose other cells hold text anchors but stays a review item.
        let row = "3 Fabricated text.\n|4|Fabricated cell.|Other cell.|\n5 Next.";
        assert_eq!(
            lookup(&[page(1, row)], "4").unwrap()["status"],
            "needs_review"
        );
    }

    #[test]
    fn ordinary_numbered_table_rows_do_not_anchor() {
        for text in [
            // Out of sequence with the current paragraph.
            "12 Fabricated text.\n|1|Revenue|100|\n|2|Expenses|50|\n13 Next.",
            // Lower case after the number: a quantity, not a paragraph.
            "3 Fabricated text.\n|4|units sold|\n5 Next.",
            // The label also starts a line elsewhere, so the row would make it ambiguous.
            "3 Fabricated text.\n|4|Fabricated cell.|\n4 Fabricated paragraph.\n5 Next.",
            // The same when it starts a sentence after closing bold.
            "3 Fabricated text.\n|4|Fabricated cell.|\n## Reproduced\n**3 Fabricated rule.** 4 Fabricated paragraph.\n5 Next.",
            // The first cell holds more than a label.
            "3 Fabricated text.\n|4 and 5|Fabricated cell.|\n6 Next.",
        ] {
            let pages = [page(1, text)];
            for label in ["1", "2", "4"] {
                let found = lookup(&pages, label).unwrap();
                let expected = u64::from(label == "4" && text.contains("\n4 Fabricated"));
                assert_eq!(found["candidate_count"], expected, "{label} in {text}");
            }
        }
    }

    #[test]
    fn series_continue_until_the_label_prefix_changes_or_restarts() {
        for (a, b) in [
            ("25", "Aus25.1"),
            ("Aus25.1", "27"),
            ("B1", "B9"),
            ("C1", "AusC1.1"),
        ] {
            assert!(same_series(a, b), "{a} -> {b}");
        }
        for (a, b) in [("105", "B1"), ("C6", "C1"), ("5", "1"), ("BC9", "B10")] {
            assert!(!same_series(a, b), "{a} -> {b}");
        }
    }

    #[test]
    fn oversized_and_repeated_candidates_keep_references_without_unbounded_text() {
        let text = format!(
            "35 A fabricated requirement.\n21 Corresponding AASB Standard: {}.\n36 Next.",
            "a".repeat(66_000)
        );
        let found = lookup(&[page(1, &text)], "35").unwrap();
        assert_eq!(found["status"], "needs_review");
        assert_eq!(found["candidates"][0]["fragments"][0]["text"], Value::Null);
        assert_eq!(
            found["candidates"][0]["reference_footnotes"][0]["text"],
            Value::Null
        );
        let pages: Vec<_> = (1..=21)
            .map(|n| page(n, "35 A fabricated requirement.\n36 Next."))
            .collect();
        let found = lookup(&pages, "35").unwrap();
        assert_eq!(found["candidate_count"], 21);
        assert_eq!(found["candidates"].as_array().unwrap().len(), 20);
        assert_eq!(found["candidates_truncated"], true);
        assert_eq!(found["status"], "ambiguous");
    }

    fn recovered(pages: &[Page], readings: &[String], label: &str) -> Value {
        resolve(
            label,
            index(pages, Some(readings))
                .into_iter()
                .filter(|anchored| anchored.label == label)
                .map(|anchored| anchored.candidate)
                .collect(),
        )
    }

    const LOST: &str =
        "Extraction lost this label; the second reader places it. Read the source page to confirm.";

    #[test]
    fn second_reader_places_a_margin_label_extraction_dropped() {
        // As AASB S2 (September 2024) paragraphs 22 and 29: the margin number is missing.
        let pages = [
            page(
                1,
                "21 An entity shall state the fabricated first requirement.\n",
            ),
            page(
                2,
                "# Fabricated resilience\n\nAn entity shall disclose fabricated resilience information for users.\n\n(a) the first part; and\n(b) the second part for the year ended 30 June 2025 fabricated words appear here.\n",
            ),
            page(3, "23 Fabricated next paragraph text here.\n"),
        ];
        let readings: Vec<String> = [
            "AASB S2 1 STANDARD\n21 An entity shall state the fabricated first requirement.\n",
            "AASB S2 2 STANDARD\nFabricated resilience\n22 An entity shall disclose fabricated resilience\ninformation for users.\n(a) the first part; and\n(b) the second part for the year ended\n30 June 2025 fabricated words appear here.\n",
            "AASB S2 3 STANDARD\n23 Fabricated next paragraph text here.\n",
        ]
        .map(String::from)
        .into();
        assert_eq!(lookup(&pages, "22").unwrap()["status"], "not_found");
        let found = recovered(&pages, &readings, "22");
        assert_eq!(found["status"], "needs_review");
        let candidate = &found["candidates"][0];
        assert_eq!(candidate["review_reasons"], json!([LOST]));
        assert_eq!(candidate["next_paragraph"], "23");
        assert_eq!(candidate["fragments"][0]["pdf_page"], 2);
        assert_eq!(candidate["fragments"][0]["start_line"], 3);
        assert!(
            candidate["fragments"][0]["text"]
                .as_str()
                .unwrap()
                .ends_with("fabricated words appear here.")
        );
        let earlier = recovered(&pages, &readings, "21");
        assert_eq!(earlier["status"], "found");
        assert_eq!(earlier["candidates"][0]["next_paragraph"], "22");
        // A date the reader wraps to a line start is not a paragraph.
        assert_eq!(recovered(&pages, &readings, "30")["status"], "not_found");
    }

    /// As AASB S2 (December 2025) B20 to B31: the labels come first, the bodies after, and a
    /// page-foot footnote's number is lost too.
    fn column() -> ([Page; 3], Vec<String>) {
        let pages = [
            page(1, "B24 Fabricated earlier text applies.
"),
            page(
                2,
                "B25

B26

B27

In some fabricated circumstances an entity discloses more.

## Fabricated heading

Paragraph 29(a) requires an entity to disclose the fabricated approach.
**The fabricated approach set out** The Fabricated Protocol includes several approaches an entity might use.
This is a fabricated footnote the reader numbers.
",
            ),
            page(3, "B28 Fabricated later text applies.
"),
        ];
        let readings = [
            "B24 Fabricated earlier text applies.
",
            "B25 In some fabricated circumstances an entity
discloses more.
Fabricated heading
B26 Paragraph 29(a) requires an entity to disclose the fabricated approach.
The fabricated approach set out
B27 The Fabricated Protocol includes several approaches an entity
might use.
4 This is a fabricated footnote the reader numbers.
",
            "B28 Fabricated later text applies.
",
        ]
        .map(String::from)
        .into();
        (pages, readings)
    }

    #[test]
    fn a_repeated_number_with_an_explicit_deletion_still_ends_the_previous_paragraph() {
        let pages = [
            page(
                1,
                "A fabricated disclosure is required here. 23 [Deleted by the AASB] Aus23.1 Replacement.\n24 Next.",
            ),
            page(2, "# Appendix D\n23 Reproduced wording."),
        ];
        let readings = ["22 A fabricated disclosure is required here.\n23 [Deleted by the AASB]\nAus23.1 Replacement.\n24 Next.".to_owned()];
        let found = recovered(&pages, &readings, "22");
        assert_eq!(found["status"], "needs_review");
        let candidate = &found["candidates"][0];
        assert_eq!(candidate["next_paragraph"], "23");
        assert_eq!(
            candidate["fragments"][0]["text"],
            "A fabricated disclosure is required here."
        );
        assert_eq!(candidate["fragments"][0]["end_column"], 41);
        let repeated = recovered(&pages, &readings, "23");
        assert_eq!(repeated["status"], "ambiguous");
        assert_eq!(candidate["needs_review"], true);
        assert_eq!(
            repeated["candidates"][0]["fragments"][0]["text"],
            "23 [Deleted by the AASB]"
        );
        assert_eq!(repeated["candidates"][1]["fragments"][0]["pdf_page"], 2);
        assert_eq!(
            recovered(&pages, &readings, "Aus23.1")["candidates"][0]["fragments"][0]["text"],
            "Aus23.1 Replacement."
        );
    }

    #[test]
    fn inline_headings_before_restored_labels_leave_exact_unicode_columns() {
        let pages = [page(
            1,
            "B26\nB27\nB28\nB29\nThe café has six fabricated items here. **First heading** Another six fabricated items go here. **Second heading** The third fabricated sentence is here. **Third heading** A fourth fabricated sentence goes here.",
        )];
        let readings = ["B26 The café has six fabricated items here.\nFirst heading\nB27 Another six fabricated items go here.\nSecond heading\nB28 The third fabricated sentence is here.\nThird heading\nB29 A fourth fabricated sentence goes here.".to_owned()];
        let entries = index(&pages, Some(&readings));
        assert_eq!(entries.len(), 4);
        for (entry, expected) in entries.iter().zip([
            "The café has six fabricated items here.",
            "Another six fabricated items go here.",
            "The third fabricated sentence is here.",
            "A fourth fabricated sentence goes here.",
        ]) {
            assert_eq!(entry.text, expected);
            let reasons = entry.candidate["review_reasons"]
                .as_array()
                .expect("review reasons");
            assert!(reasons.iter().any(|reason| reason == LOST), "{reasons:?}");
            let fragment = &entry.candidate["fragments"][0];
            let start = fragment["start_column"].as_u64().unwrap_or(1) - 1;
            let line = pages[0].text.lines().nth(4).expect("fabricated body");
            let end = fragment["end_column"]
                .as_u64()
                .unwrap_or(line.chars().count() as u64);
            let span: String = line
                .chars()
                .skip(start as usize)
                .take((end - start) as usize)
                .collect();
            assert_eq!(span, expected);
        }
    }

    #[test]
    fn a_reader_can_distinguish_a_reproduced_sentence_without_resolving_the_ambiguity() {
        let pages = [
            page(
                1,
                "B9 Earlier paragraph. B10 These fabricated opening words apply here.\nB11 Next.",
            ),
            page(2, "B10 Reproduction."),
        ];
        let reading = [
            "B9 Earlier paragraph.\nB10 These fabricated opening words apply here.\nB11 Next."
                .to_owned(),
        ];
        let found = recovered(&pages, &reading, "B10");
        assert_eq!(found["status"], "ambiguous");
        assert_eq!(recovered(&pages, &reading, "B9")["status"], "needs_review");
        assert_eq!(
            found["candidates"][0]["fragments"][0]["text"],
            "B10 These fabricated opening words apply here."
        );
        assert_eq!(lookup(&pages, "B10").expect("lookup")["candidate_count"], 1);
        for bad in [
            "B10 These words do not match the same opening.",
            "B10 These fabricated opening words apply here.\nB10 Another start.",
            "No matching start.",
        ] {
            assert_eq!(
                recovered(&pages, &[bad.to_owned()], "B10")["candidate_count"],
                1
            );
        }
        let pages = [page(
            1,
            "20 [Not included] **Aus20.1 The fabricated requirement applies.**\n21 Next.",
        )];
        assert_eq!(index(&pages, None)[0].text, "20 [Not included]");
    }

    #[test]
    fn a_reader_prefix_stops_at_the_requested_word_across_line_breaks() {
        let lines = [
            "label First two",
            "then three words",
            "and these extra words",
        ];
        assert_eq!(
            first_words(&lines, 0, 6, 6),
            ["First", "two", "then", "three", "words", "and"]
        );
        let shifted = ["omit", "take", "six words only from these lines"];
        assert_eq!(
            first_words(&shifted, 1, 0, 6),
            ["take", "six", "words", "only", "from", "these"]
        );
        let shared = "These first eight words repeat in both versions";
        let a = format!("{shared} and then diverge immediately.");
        let b = format!("{shared} followed by different words.");
        let texts = [a.as_str(), b.as_str()];
        assert_eq!(
            unique_opening(&texts, &paragraph_starts(&texts), &[&b], 0, 0),
            Some((1, 0))
        );
    }

    #[test]
    fn a_repeated_deletion_and_an_indented_reader_start_keep_their_positions() {
        let repeated = HashMap::from([("3", (2, 0, 0))]);
        for marker in ["[Deleted]", "[Deleted by the AASB]", "[Not included]"] {
            let text = format!("2 Done. 3 {marker}");
            assert_eq!(following(&text, "2", &repeated, None), Some(8));
        }
        let opening = "B10 The first six words are identical.";
        let reading = format!("    {opening}");
        assert!(
            confirms_start(&reading, "B10", opening),
            "reader indentation"
        );
        assert_eq!(deleted_range("B10 Ordinary text."), None);
        assert_eq!(after_deleted_marker("B10 Ordinary text."), None);
        assert_eq!(following(opening, "B10", &repeated, None), None);
        assert!(footer("## AASB 42 STANDARD"), "running imprint");
    }

    #[test]
    fn framework_additions_need_a_matching_start_on_the_same_page() {
        let text =
            "1 Finished. AusCF1 Some entities have additional reporting requirements.\n2 Later.";
        let pages = [page(1, text)];
        let reading = [text.replace(". AusCF1", ".\nAusCF1")];
        let entries = index(&pages, Some(&reading));
        assert_eq!(entries[0].text, "1 Finished.");
        assert_eq!(entries[1].label, "AusCF1");
        assert_eq!(index(&pages, None).len(), 2);
        assert_eq!(index(&pages, Some(&[text.to_owned()])).len(), 2);
        assert_eq!(
            index(&pages, Some(&[reading[0].replace("entities", "others")])).len(),
            2
        );
    }

    #[test]
    fn a_complete_framework_list_lead_requires_an_exact_unique_line() {
        let lead = "AusCF1 The groups are:";
        let pages = [page(1, &format!("1 Finished. {lead}\n(a) First\n2 Next."))];
        let reading = [format!("1 Finished.\n{lead}\n(a) First\n2 Next.")];
        let entries = index(&pages, Some(&reading));
        assert_eq!(entries[0].text, "1 Finished.");
        assert_eq!(entries[1].text, "AusCF1 The groups are:\n(a) First");
        assert!(!confirms_start(&format!("{lead} more"), "AusCF1", lead));
        assert!(!confirms_start(&format!("{lead}\n{lead}"), "AusCF1", lead));
    }

    #[test]
    fn omitted_ranges_split_without_inventing_their_endpoints() {
        let pages = [page(
            1,
            "B2 Finished. B3– B7 [Not included] B8 Later. B9 [Not included] B10 Other.",
        )];
        let entries = index(&pages, None);
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.text.as_str())
                .collect::<Vec<_>>(),
            [
                "B2 Finished.",
                "B8 Later.",
                "B9 [Not included]",
                "B10 Other."
            ]
        );
    }

    #[test]
    fn table_cells_cannot_split_a_paragraph_at_a_deleted_range() {
        for table in [
            "| Cell. 2–3 [Deleted] 4 Next. |",
            "<table>Cell. 2–3 [Deleted] 4 Next.</table>",
        ] {
            assert_eq!(following(table, "1", &HashMap::new(), None), None);
        }
    }

    #[test]
    fn a_wrapped_heading_needs_review_but_a_normal_footer_does_not() {
        let pages = [page(
            1,
            "1 Earlier sentence.\n## A further sentence.\n2 Next.\n## AASB 99-compiled STANDARD\n3 Last.",
        )];
        let entries = index(&pages, None);
        assert_eq!(
            entries[0].text,
            "1 Earlier sentence.\n## A further sentence."
        );
        assert_eq!(entries[0].candidate["needs_review"], true);
        assert_eq!(entries[1].candidate["needs_review"], false);
        let pages = [
            page(1, "1 Earlier sentence.\n## AASB 99-compiled STANDARD"),
            page(2, "## A different section.\n2 Next."),
        ];
        assert_eq!(index(&pages, None)[0].text, "1 Earlier sentence.");
    }

    #[test]
    fn a_detached_label_needs_a_neighbour_in_the_same_series() {
        let restored = [(5, 0, "B7")];
        let column = ["B6", "", "B7", "", "B8", "Body of B7."];
        assert!(not_text(&column, 0, &restored), "unplaced before B7");
        assert!(not_text(&column, 4, &restored), "unplaced after B7");
        assert!(!not_text(&column, 0, &[]), "no reader support");
        assert!(!not_text(&["6", "B7"], 0, &restored), "other series");
        assert!(!not_text(&["B7", "B9"], 1, &restored), "non-adjacent");
        assert!(!not_text(&["B6", "Prose", "B7"], 0, &restored), "separated");
    }

    #[test]
    fn only_a_running_section_name_can_join_unfinished_text() {
        for title in [
            "## APPENDIX XY",
            "## APPENDIX a",
            "## APPENDIX ",
            "## OTHER",
        ] {
            let page = ["An unfinished clause", title, "## AASB 12-compiled"];
            assert!(!running_section(&page, 1), "{title}");
        }
        let pages = [page(
            1,
            "1 Fabricated sentence. **A heading**\n\n2 Next.\n\n**A genuine heading**\n\nInterrupted text.\n3 Last.",
        )];
        let reading = ["1 Fabricated sentence.\nA heading\n2 Next.\nA genuine heading\nInterrupted text.\n3 Last.".to_owned()];
        let entries = index(&pages, Some(&reading));
        assert_eq!(entries[0].text, "1 Fabricated sentence.");
        assert_eq!(entries[1].text, "2 Next.");
        assert_eq!(entries[1].candidate["needs_review"], true);
    }

    #[test]
    fn adjacent_footer_fields_require_unfinished_prose_in_either_order() {
        for imprint in [
            "## AASB 99-compiled\n## APPENDIX B",
            "## AASB 99-compiled\n## APPENDIX B\nAuthorised Version 1",
        ] {
            let pages = [
                page(1, &format!("B31 An unfinished clause\n{imprint}")),
                page(2, "continues here.\nB32 Next."),
            ];
            assert_eq!(
                index(&pages, None)[0].text,
                "B31 An unfinished clause\ncontinues here."
            );
            let finished = [
                "A finished clause.",
                "## AASB 99-compiled",
                "## APPENDIX B",
                "Authorised Version 1",
            ];
            assert!(
                !running_section(&finished, 2),
                "do not infer a continuation from the standard number"
            );
        }
    }

    #[test]
    fn a_prescribed_caption_is_not_a_heading_without_an_independent_line_break() {
        let body = "B1 The report must reproduce this exact caption. **Statement of cash flows**";
        let pages = [page(1, &format!("{body}\nB2 Another requirement."))];
        let reading = ["B1 The report must reproduce this exact caption. Statement of cash flows\nB2 Another requirement.".to_owned()];
        assert_eq!(index(&pages, None)[0].text, body);
        assert_eq!(index(&pages, Some(&reading))[0].text, body);
        assert!(
            !separate_title("Annual reports", "**Annual report**", None),
            "no partial match"
        );
        let repeated = [page(
            1,
            &format!(
                "{body}\nB2 Another requirement.\n## Statement of cash flows\nB3 Third requirement."
            ),
        )];
        let reading = ["B1 The report must reproduce this exact caption. Statement of cash\nflows\nB2 Another requirement.\nStatement of cash flows\nB3 Third requirement.".to_owned()];
        assert_eq!(index(&repeated, Some(&reading))[0].text, body);
        let heading = "**A longer heading** <u>continued on another line</u>";
        let pages = [page(1, &format!("1 First.\n{heading}\n2 Next."))];
        let reading = ["1 First.\nA longer heading\ncontinued on another line\n2 Next.".to_owned()];
        assert_eq!(index(&pages, Some(&reading))[0].text, "1 First.");
    }

    #[test]
    fn prescribed_captions_after_a_colon_remain_in_the_paragraph() {
        for caption in [
            "**Prepared under *AASB 101***",
            "**Prepared under *Example rules* for** <u>each entity</u>",
            "*First category*",
        ] {
            let body =
                format!("B1 Each report must contain the following line verbatim:\n\n{caption}");
            let text = format!("{body}\nB2 Another requirement.");
            let reading = [text.replace('*', "").replace("<u>", "").replace("</u>", "")];
            let pages = [page(1, &text)];
            assert!(index(&pages, Some(&reading))[0].text.ends_with(caption));
            assert!(index(&pages, None)[0].text.ends_with(caption));
        }
    }

    #[test]
    fn a_list_lead_does_not_turn_running_text_into_a_caption() {
        let pages = [page(
            1,
            "B1 The amounts are:\n**BASIS FOR CONCLUSIONS** <u>EXAMPLE</u>\nB2 Later.",
        )];
        let reading = ["B1 The amounts are:\nBASIS FOR CONCLUSIONS\nEXAMPLE\nB2 Later.".to_owned()];
        assert_eq!(index(&pages, Some(&reading))[0].text, "B1 The amounts are:");
        for imprint in [
            "**BASIS FOR CONCLUSIONS**",
            "**AASB 99 BASIS FOR CONCLUSIONS**",
            "**13**",
        ] {
            let pages = [page(
                1,
                &format!("B1 The amounts are:\n{imprint}\nB2 Later."),
            )];
            assert_eq!(index(&pages, None)[0].text, "B1 The amounts are:");
        }
    }

    #[test]
    fn titles_with_one_italic_work_need_the_printed_successor() {
        for (marked, text) in [
            (
                "**Issue of *An example publication***",
                "Issue of An example publication",
            ),
            (
                "**Options using *A guide* as** <u>the basis?</u>",
                "Options using A guide as\nthe basis?",
            ),
        ] {
            let pages = [page(1, &format!("BC1 Finished.\n{marked}\nBC2 Next."))];
            let reading = [format!("BC1 Finished.\n{text}\nBC2 Next.")];
            assert_eq!(index(&pages, Some(&reading))[0].text, "BC1 Finished.");
            assert!(!separate_title(&reading[0], marked, Some("BC3")));
        }
        assert!(!nested_title("**Plain ordinary wording.**"));
        assert!(!nested_title("**Keep *the title* in this sentence.**"));
        assert!(!nested_title("**Issue of *A guide*** <u>unclosed"));
        assert!(!nested_title("**Issue of *A guide*** missing start</u>"));
    }

    #[test]
    fn a_repeated_title_needs_its_own_line_and_the_same_unique_successor() {
        let pages = [page(
            1,
            "1 Finished. **Annual totals**\n2 Annual totals include grants.\n\n*Other income*\n3 Other income is separate.",
        )];
        let reading = ["1 Finished.\nAnnual totals\n\n2 Annual totals include grants.\nOther income\n3 Other income is separate.".to_owned()];
        let entries = index(&pages, Some(&reading));
        assert_eq!(entries[0].text, "1 Finished.");
        assert_eq!(entries[1].text, "2 Annual totals include grants.");
        let pages = [page(
            1,
            "## Annual totals\nB1 Earlier.\nB2 Finished. **Annual totals**\nB3 Later.",
        )];
        let reading =
            ["Annual totals\nB1 Earlier.\nB2 Finished.\nAnnual totals\nB3 Later.".to_owned()];
        assert_eq!(index(&pages, Some(&reading))[1].text, "B2 Finished.");
        assert!(!separate_title(
            "Annual totals\n2 Annual totals here.\n2 Duplicate.",
            "**Annual totals**",
            Some("2")
        ));
        assert!(separate_title(
            "Non-\nfinancial   assets\n3 New.",
            "**Non-financial assets**",
            None
        ));
        assert!(!separate_title(
            "Non\nfinancial assets",
            "**Nonfinancial assets**",
            None
        ));
    }

    #[test]
    fn italic_titles_and_unplaced_column_numbers_stay_out_of_the_text() {
        let pages = [
            page(1, "B41 Earlier paragraph."),
            page(
                2,
                "B42\nB43\nB44\nB45\nA fabricated earlier paragraph starts right here. *New section* ‘Quoted text’ starts the next fabricated paragraph.\n*Another heading*\nA third fabricated paragraph is here.",
            ),
        ];
        let reading = [String::new(), "B42 A fabricated earlier paragraph starts right here.\nNew section\nB43 ‘Quoted text’ starts the next fabricated paragraph.\nAnother heading\nB44 A third fabricated paragraph is here.".to_owned()];
        let entries = index(&pages, Some(&reading));
        assert_eq!(entries[0].text, "B41 Earlier paragraph.");
        assert_eq!(
            entries[1].text,
            "A fabricated earlier paragraph starts right here."
        );
        assert_eq!(
            entries[2].text,
            "‘Quoted text’ starts the next fabricated paragraph."
        );
        assert_eq!(entries[3].label, "B44");
    }

    #[test]
    fn successive_lettered_examples_restart_only_on_two_reader_labels() {
        let first = page(
            1,
            "1 Earlier. 2 The first example contains these words here.",
        );
        let second = page(
            2,
            "# C Example\nA following example starts right here. The second example contains these words here.",
        );
        let readings = [
            "1 Earlier.\n2 The first example contains these words here.".to_owned(),
            "1 A following example starts right here.\n2 The second example contains these words here.".to_owned(),
        ];
        let mut pages = [first, second];
        let entries = index(&pages, Some(&readings));
        assert_eq!(
            entries
                .iter()
                .map(|e| (e.pdf_page, e.label.as_str()))
                .collect::<Vec<_>>(),
            [(1, "1"), (1, "2"), (2, "1"), (2, "2")]
        );
        assert_eq!(entries[2].candidate["needs_review"], true);
        for heading in ["# Chapter Example", "# c Example"] {
            pages[1] = page(
                2,
                &format!(
                    "{heading}\nA following example starts right here. The second example contains these words here."
                ),
            );
            assert_eq!(index(&pages, Some(&readings)).len(), 2);
        }
    }

    #[test]
    fn only_a_unique_longer_opening_breaks_a_tie() {
        let common = "This fabricated example includes enough repeated words for both paragraphs to begin with the same wording";
        let a = format!("{common} before they give the first set of distinct details.");
        let b = format!("{common} before they give the second set of distinct details.");
        let texts = [a.as_str(), b.as_str()];
        let starts = paragraph_starts(&texts);
        assert_eq!(unique_opening(&texts, &starts, &[&b], 0, 0), Some((1, 0)));
        let duplicate = [a.as_str(), a.as_str()];
        assert_eq!(
            unique_opening(&duplicate, &paragraph_starts(&duplicate), &[&a], 0, 0),
            None
        );
        let short = [
            "This fabricated example includes enough repeated words",
            "2 Another label and the rest.",
        ];
        assert_eq!(unique_opening(&texts, &starts, &short, 0, 0), None);
    }

    #[test]
    fn ambiguous_openings_and_bold_body_text_stay_intact() {
        let repeated = "These fabricated words start both passages in exactly the same way today.";
        let page = page(1, &format!("B2\n{repeated}\n\n{repeated}"));
        let reading = [format!("B2 {repeated}")];
        assert!(
            recovered_labels(&page, Some(&reading)).is_empty(),
            "the longer match still ties"
        );
        for body in [
            "An earlier sentence. **The following sentence stays.**",
            "A requirement with **Defined terms**",
            "A sentence. **Defined** terms **elsewhere**",
            "A sentence. **(b) A labelled condition**",
            "A sentence. **Part of a list; and**",
        ] {
            assert_eq!(split_inline_heading(body), None);
        }
        assert_eq!(
            split_inline_heading("**A complete sentence.** **Another heading (paragraph 3)**"),
            Some((
                "**A complete sentence.**",
                " **Another heading (paragraph 3)**"
            ))
        );
    }

    #[test]
    fn an_imprint_does_not_attach_a_note_or_displaced_numbers_to_a_finished_paragraph() {
        let pages = [
            page(1, "B1 Finished.\nB2\n## APPENDIX B\nAuthorised Version 1"),
            page(
                2,
                "B3\nContinuation belongs elsewhere.\nB4 Open\n## STANDARD\nAuthorised Version 1\nNote.",
            ),
            page(3, "More unrelated text.\nB5 Next."),
        ];
        let entries = index(&pages, None);
        assert_eq!(entries[0].text, "B1 Finished.\nB2");
        assert_eq!(entries[1].text, "B4 Open");
        assert_eq!(entries[1].candidate["needs_review"], true);
    }

    #[test]
    fn a_deleted_range_does_not_create_single_paragraphs_or_hide_its_successor() {
        let pages = [page(
            1,
            "58 A complete sentence. 58A– 60A [Deleted by the AASB] 60B Replacement. 60C [Deleted] 60D–60F [Deleted] 60G Later.\n60H Last.",
        )];
        let entries = index(&pages, None);
        let texts: Vec<_> = entries.iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "58 A complete sentence.",
                "60B Replacement.",
                "60C [Deleted]",
                "60G Later.",
                "60H Last."
            ]
        );
        assert_eq!(entries[0].candidate["needs_review"], true);
        assert_eq!(entries[2].candidate["needs_review"], true);
        for line in [
            "9–7 [Deleted]",
            "B4–C5 [Deleted]",
            "2–4 [Revised]",
            "2–4 [Deleted] 7 Other.",
            "5–x [Deleted]",
        ] {
            assert_eq!(deleted_range(line), None, "{line}");
        }
        let page = page(1, "1 Plain. 2–4 [Deleted]\n5 Next.");
        assert_eq!(index(&[page], None)[0].text, "1 Plain.");
    }

    #[test]
    fn a_compilation_number_on_the_cover_does_not_hide_a_body_label() {
        let pages = [
            page(
                1,
                "## Compiled AASB Standard 99\nCompilation no. 3 Compilation date: April.",
            ),
            page(
                2,
                "2 Fabricated body. 3 Fabricated follow-up. 4 [Deleted] 5 Final.",
            ),
        ];
        let entries = index(&pages, None);
        assert_eq!(entries[0].text, "2 Fabricated body.");
        assert_eq!(entries[1].text, "3 Fabricated follow-up.");
        assert_eq!(entries[2].text, "4 [Deleted]");
        assert_eq!(entries[3].text, "5 Final.");
    }

    #[test]
    fn a_running_caption_and_misformatted_sentence_do_not_end_body_text() {
        for caption in ["## APPENDIX C", "**BASIS FOR CONCLUSIONS**", "## STANDARD"] {
            let pages = [
                page(
                    1,
                    &format!("B6 A requirement that\n\n{caption}\nAuthorised Version 1"),
                ),
                page(
                    2,
                    "## continues here and\n## ends on this page.\n## Next section\nB7 A different requirement.",
                ),
            ];
            let entries = index(&pages, None);
            assert_eq!(
                entries[0].text,
                "B6 A requirement that\n## continues here and\n## ends on this page."
            );
        }
        let pages = [page(
            1,
            "2 Genuine text.\n## APPENDIX A\nAdditional material.\n3 Next.",
        )];
        assert_eq!(index(&pages, None)[0].text, "2 Genuine text.");
    }

    #[test]
    fn a_reversed_running_footer_does_not_cut_a_continuation_before_a_repeated_opening() {
        let pages = [
            page(
                1,
                "B31\nA fabricated sentence continues onto the next page\n**APPENDIX B** **AASB 99-compiled**",
            ),
            page(
                2,
                "B32\nB33\n(with further details).\n## Scope\nIn accordance with paragraph 9(a)(i), an entity provides more detail. In accordance with paragraph 9(a)(i), the entity discloses another item.\nA later fabricated paragraph is here.",
            ),
        ];
        let readings = [
            "B31 A fabricated sentence continues onto the next page".to_owned(),
            "(with further details).\nScope\nB32 In accordance with paragraph 9(a)(i), an entity provides more detail. In accordance with paragraph 9(a)(i), the entity discloses another item.\nB33 A later fabricated paragraph is here.".to_owned(),
        ];
        let entries = index(&pages, Some(&readings));
        let first = &entries[0];
        assert_eq!(first.label, "B31");
        assert_eq!(
            first.text,
            "A fabricated sentence continues onto the next page\n(with further details)."
        );
        assert_eq!(first.candidate["fragments"][1]["pdf_page"], 2);
        assert_eq!(first.candidate["review_reasons"][0], LOST);
        assert_eq!(first.candidate["next_paragraph"], "B32");
        assert_eq!(entries[1].candidate["review_reasons"][0], LOST);
        assert_eq!(entries[2].label, "B33");
    }

    #[test]
    fn second_reader_places_labels_extraction_gave_as_a_column() {
        let (pages, readings) = column();
        let text = |label| {
            let found = recovered(&pages, &readings, label);
            assert_eq!(found["candidates"][0]["review_reasons"][0], LOST);
            found["candidates"][0]["fragments"][0].clone()
        };
        assert_eq!(
            text("B25")["text"],
            "In some fabricated circumstances an entity discloses more."
        );
        assert_eq!(
            text("B26")["text"],
            "Paragraph 29(a) requires an entity to disclose the fabricated approach."
        );
        let b27 = text("B27");
        assert_eq!(b27["start_column"], 37);
        assert_eq!(
            b27["text"],
            "The Fabricated Protocol includes several approaches an entity might use.
This is a fabricated footnote the reader numbers."
        );
    }

    #[test]
    fn a_label_column_is_skipped_and_a_lost_footnote_number_does_not_anchor() {
        let (pages, readings) = column();
        let labels = |readings| -> Vec<String> {
            index(&pages, readings)
                .into_iter()
                .map(|anchored| anchored.label)
                .collect()
        };
        assert_eq!(labels(Some(&readings)), ["B24", "B25", "B26", "B27", "B28"]);
        // The column lines are skipped, so B24 keeps one fragment on its own page.
        let earlier = recovered(&pages, &readings, "B24");
        assert_eq!(earlier["status"], "found");
        let fragments = earlier["candidates"][0]["fragments"].as_array().unwrap();
        assert_eq!(fragments.len(), 1);
        // Without the reading nothing is placed and the column stays text.
        assert_eq!(labels(None), ["B24", "B28"]);
    }

    #[test]
    fn wrapped_text_and_nonunique_labels_cannot_supply_a_missing_start() {
        let words = "These six fabricated words begin the sentence.";
        let wrapped = page(1, &format!("A sentence wraps after a comma,\n{words}"));
        let reading = [format!("B4 {words}")];
        assert!(recovered_labels(&wrapped, Some(&reading)).is_empty());
        let only = page(1, words);
        let repeated = [format!("B4 {words}\nB4 Another label starts elsewhere.")];
        assert!(recovered_labels(&only, Some(&repeated)).is_empty());
        let lowercase = ["B4 these six fabricated words begin the sentence.".to_owned()];
        let lower = page(1, &words.to_lowercase());
        assert!(recovered_labels(&lower, Some(&lowercase)).is_empty());
        let present = page(1, &format!("B4 A separate body.\n{words}"));
        assert!(recovered_labels(&present, Some(&reading)).is_empty());
    }

    #[test]
    fn only_the_repeated_inline_start_is_flagged() {
        let pages = [page(
            1,
            "**1 Finished.** 2 [Deleted]\n2 Another use.\n3 Later.",
        )];
        let flags: Vec<_> = page_lines(&pages, None)
            .iter()
            .filter(|line| line.anchor == Some("2"))
            .map(|line| line.repeated)
            .collect();
        assert_eq!(flags, [true, false]);
        let table = [page(
            1,
            "1 Finished. 2 [Deleted]\n|2|A second use.|\n3 Later.",
        )];
        let lines = page_lines(&table, None);
        let inline = lines
            .iter()
            .find(|line| line.text == "2 [Deleted]")
            .unwrap();
        assert!(inline.repeated);
    }

    #[test]
    fn a_split_must_advance_past_the_complete_marker() {
        let text = "AusCF1   [Deleted]    AusCF2 Next.";
        let tail = PageTail {
            reading: None,
            texts: &[text],
            recovered: &[],
            pages_after: &[],
            recovered_after: &[],
            occurrences: &HashMap::new(),
        };
        let offset = text.find("AusCF2");
        assert_eq!(tail.split_at(text, 0, 0, Some("AusCF1")), offset);
        assert_eq!(
            tail.split_at("AusCF1 Plain text.", 0, 0, Some("AusCF1")),
            None
        );
        assert_eq!(after_deleted_marker("AusCF1   [Deleted]"), None);
        assert_eq!(after_deleted_marker("AusCF1   [Deleted"), None);
        assert_eq!(deleted_range(text), None);
        assert_eq!(following("Plain text.", "1", &HashMap::new(), None), None);
    }

    #[test]
    fn a_label_already_on_the_page_or_an_ambiguous_start_is_not_recovered() {
        let pages = [page(
            1,
            "5 Fabricated text one applies here today.\n\nFabricated repeated words start this line now.\n\nFabricated repeated words start this line now.\n",
        )];
        let readings: Vec<String> = vec![
            "5 Fabricated text one applies here today.\n5 Fabricated text one applies here today.\n6 Fabricated repeated words start this line now.\n".into(),
        ];
        let labels: Vec<_> = index(&pages, Some(&readings))
            .into_iter()
            .map(|anchored| anchored.label)
            .collect();
        assert_eq!(labels, ["5"]);
    }

    #[test]
    fn labels_that_do_not_parse_never_follow_or_continue_a_series() {
        assert!(!follows("B", "B1"));
        assert!(!follows("B1", "B"));
        assert!(!same_series("B", "B1"));
        assert!(!same_series("B1", "B"));
        assert!(recovery_series(None, "1"));
        assert!(!recovery_series(Some("B"), "B1"));
        assert!(!recovery_series(Some("B1"), "B"));
    }

    #[test]
    fn a_marker_that_is_not_a_deletion_places_no_label_after_it() {
        let line = "C1 [Revised by the AASB] AusC1.1 A fabricated effective date";
        assert_eq!(after_deleted_marker(line), None);
    }

    #[test]
    fn footers_are_not_paragraph_starts() {
        assert!(paragraph_starts(&["AASB 16 STANDARD"]).is_empty());
    }

    #[test]
    fn a_label_is_recovered_only_from_a_reading_of_this_page_with_enough_words() {
        let short = page(1, "Fabricated short.\n");
        let readings: Vec<String> = vec!["5 Fabricated short.\n".into()];
        assert!(recovered_labels(&short, Some(&readings)).is_empty());
        assert!(recovered_labels(&short, None).is_empty());
        assert!(recovered_labels(&page(2, "Fabricated short.\n"), Some(&readings)).is_empty());
        assert!(recovered_labels(&page(0, "Fabricated short.\n"), Some(&readings)).is_empty());
        let front = page(1, "CONTENTS\n5 Fabricated short.\n");
        assert!(recovered_labels(&front, Some(&readings)).is_empty());
    }

    #[test]
    fn lost_label_after_bold_sentence_end_recovers_without_duplicate_offsets() {
        let pages = [
            page(
                1,
                "24 **Fabricated earlier sentence.** The fabricated lost paragraph starts right here.\n",
            ),
            page(2, "26 Fabricated next paragraph.\n"),
        ];
        let readings: Vec<String> = vec![
            "24 Fabricated earlier sentence.\n25 The fabricated lost paragraph starts right here.\n".into(),
            "26 Fabricated next paragraph.\n".into(),
        ];
        let found = recovered(&pages, &readings, "25");
        assert_eq!(found["status"], "needs_review");
        assert_eq!(found["candidates"][0]["next_paragraph"], "26");
        assert_eq!(
            found["candidates"][0]["fragments"][0]["text"],
            "The fabricated lost paragraph starts right here."
        );
    }

    #[test]
    fn colliding_reading_labels_for_one_start_are_both_rejected() {
        let pages = [page(
            1,
            "24 First paragraph.\n\nFabricated identical opening words appear here.\n",
        )];
        let readings: Vec<String> = vec![
            "24 First paragraph.\n25 Fabricated identical opening words appear here.\n26 Fabricated identical opening words appear here.\n".into(),
        ];
        let labels: Vec<_> = index(&pages, Some(&readings))
            .into_iter()
            .map(|anchored| anchored.label)
            .collect();
        assert_eq!(labels, ["24"]);
    }

    #[test]
    fn table_row_does_not_anchor_after_a_split_inside_the_row() {
        let pages = [page(
            1,
            "2 Fabricated earlier text.\n|4|Cell text **first** Lost paragraph three starts right here.** Lost paragraph three A starts right here.|\n",
        )];
        let readings: Vec<String> = vec![
            "2 Fabricated earlier text.\n3 Lost paragraph three starts right here.\n3A Lost paragraph three A starts right here.\n"
                .into(),
        ];
        let labels: Vec<_> = index(&pages, Some(&readings))
            .into_iter()
            .map(|anchored| anchored.label)
            .collect();
        assert_eq!(labels, ["2", "3", "3A"]);
    }

    #[test]
    fn lost_footnote_and_wrapped_numbers_do_not_anchor_whilst_new_series_recover() {
        let pages = [
            page(
                1,
                "3 Fabricated paragraph three applies here.\nThis is a fabricated footnote the reader numbers.\n",
            ),
            page(
                2,
                "4 Fabricated real paragraph four applies for the 2025\nAmendments to AASB fabricated text continue here.\n5 Fabricated fifth paragraph.\n105 Fabricated last main paragraph.\n",
            ),
            page(
                3,
                "# Appendix B\n\nFabricated appendix opening paragraph text applies here.\nB2 Fabricated second appendix paragraph.\n",
            ),
            page(
                4,
                "B31 Fabricated last B paragraph.\n\nFabricated appendix C opening text applies here.\nC2 Fabricated second C paragraph.\n",
            ),
        ];
        let readings: Vec<String> = vec![
            "3 Fabricated paragraph three applies here.\n4 This is a fabricated footnote the reader numbers.\n".into(),
            "4 Fabricated real paragraph four applies for the\n2025 Amendments to AASB fabricated text continue here.\n5 Fabricated fifth paragraph.\n105 Fabricated last main paragraph.\n".into(),
            "Appendix B\nB1 Fabricated appendix opening paragraph text applies here.\nB2 Fabricated second appendix paragraph.\n".into(),
            "B31 Fabricated last B paragraph.\nC1 Fabricated appendix C opening text applies here.\nC2 Fabricated second C paragraph.\n".into(),
        ];
        let labels: Vec<_> = index(&pages, Some(&readings))
            .into_iter()
            .map(|anchored| anchored.label)
            .collect();
        assert_eq!(
            labels,
            ["3", "4", "5", "105", "B1", "B2", "B31", "C1", "C2"]
        );
        assert_eq!(recovered(&pages, &readings, "4")["status"], "found");
        assert_eq!(recovered(&pages, &readings, "2025")["status"], "not_found");
        assert_eq!(
            recovered(&pages, &readings, "B1")["candidates"][0]["next_paragraph"],
            "B2"
        );
        assert_eq!(
            recovered(&pages, &readings, "C1")["candidates"][0]["next_paragraph"],
            "C2"
        );
    }

    #[test]
    fn lost_footnote_is_suppressed_even_when_next_page_also_lost_its_label() {
        let pages = [
            page(
                1,
                "3 Fabricated paragraph three applies here.\nThis is a fabricated footnote the reader numbers.\n",
            ),
            page(
                2,
                "Fabricated real paragraph four continues on page two.\n5 Fabricated fifth paragraph.\n",
            ),
        ];
        let readings: Vec<String> = vec![
            "3 Fabricated paragraph three applies here.\n4 This is a fabricated footnote the reader numbers.\n".into(),
            "4 Fabricated real paragraph four continues on page two.\n5 Fabricated fifth paragraph.\n".into(),
        ];
        let labels: Vec<_> = index(&pages, Some(&readings))
            .into_iter()
            .map(|anchored| anchored.label)
            .collect();
        assert_eq!(labels, ["3", "4", "5"]);
        let four = recovered(&pages, &readings, "4");
        assert_eq!(four["candidate_count"], 1);
        assert_eq!(four["candidates"][0]["fragments"][0]["pdf_page"], 2);
    }

    #[test]
    fn reused_labels_in_tables_bold_and_deleted_text_do_not_suppress_recovery() {
        let p22 = "21 Fabricated earlier paragraph.\n\nFabricated lost paragraph twenty-two at page foot.\n";
        let r22 = "21 Fabricated earlier paragraph.\n22 Fabricated lost paragraph twenty-two at page foot.\n";
        let pages = [
            page(1, p22),
            page(
                2,
                "AASB S2 STANDARD\n|22|Fabricated BC table row.|\n## Deleted IFRS 16 text\n22 Deleted IFRS 16 paragraph.\n",
            ),
        ];
        let readings = [
            r22.into(),
            "Deleted IFRS 16 text\n22 Deleted IFRS 16 paragraph.\n".into(),
        ];
        let found = recovered(&pages, &readings, "22");
        assert_eq!(found["candidates"][0]["fragments"][0]["pdf_page"], 1);
        assert_eq!(found["candidates"][0]["review_reasons"][1], LOST);

        let copyright_pages = [page(1, p22), page(2, "COPYRIGHT\n22 Notice clause.\n")];
        let copyright_readings = [r22.into(), "COPYRIGHT\n22 Notice clause.\n".into()];
        assert_eq!(
            recovered(&copyright_pages, &copyright_readings, "22")["candidates"][0]["fragments"][0]
                ["pdf_page"],
            1
        );

        let footer_only = [page(1, p22), page(2, "AASB 16 STANDARD\n")];
        let footer_readings = [r22.into(), "AASB 16 STANDARD\n".into()];
        assert_eq!(
            recovered(&footer_only, &footer_readings, "22")["status"],
            "needs_review"
        );
    }

    #[test]
    fn appendix_footnotes_and_wrapped_numbers_do_not_suppress_earlier_recovery() {
        let pages = [
            page(
                1,
                "1 Fabricated first paragraph.\n\nFabricated lost paragraph two at the foot of page one.\n",
            ),
            page(
                2,
                "3 Fabricated third.\n4 Fabricated fourth.\n5 Fabricated fifth.** 2 Reproduced bold label. This applies from\n22 January 2027.\n2 This is footnote two.\n",
            ),
            page(3, "# Appendix D\n2 Appendix reuse.\n"),
            page(4, "## Deleted IFRS 16 text\n2 Deleted reuse.\n"),
        ];
        let readings = [
            "1 Fabricated first paragraph.\n2 Fabricated lost paragraph two at the foot of page one.\n".into(),
            "3 Fabricated third.\n4 Fabricated fourth.\n5 Fabricated fifth applies from 22 January 2027.\n2 This is footnote two.\n".into(),
            "Appendix D\n2 Appendix reuse.\n".into(),
            "Deleted IFRS 16 text\n2 Deleted reuse.\n".into(),
        ];
        let two = recovered(&pages, &readings, "2");
        assert_eq!(two["candidates"][0]["fragments"][0]["pdf_page"], 1);
        assert_eq!(two["candidates"][0]["review_reasons"][0], LOST);
        assert_eq!(two["candidates"][0]["next_paragraph"], "3");

        let app_pages = [
            page(1, "21 Earlier.\n\nLost twenty-two at page foot.\n"),
            page(2, "# Appendix D\n22 Appendix reuse.\n"),
        ];
        let app_readings = [
            "21 Earlier.\n22 Lost twenty-two at page foot.\n".into(),
            "Appendix D\n22 Appendix reuse.\n".into(),
        ];
        assert_eq!(
            recovered(&app_pages, &app_readings, "22")["candidates"][0]["fragments"][0]["pdf_page"],
            1
        );
    }

    #[test]
    fn plus_two_jump_still_suppresses_lost_footnote_after_intervening_labels() {
        let pages = [
            page(
                1,
                "2 Fabricated paragraph two applies here.\nThis is a fabricated footnote the reader numbers.\n",
            ),
            page(
                2,
                "AASB 16 STANDARD\n1 January 2027.\nAppendix B sets out the requirements.\nAus2.1 Fabricated Aus paragraph.\n3 Fabricated paragraph three.\n4 Fabricated real paragraph four.\n5 Fabricated fifth.\n",
            ),
        ];
        let readings = [
            "2 Fabricated paragraph two applies here.\n4 This is a fabricated footnote the reader numbers.\n".into(),
            "AASB 16 STANDARD\n1 January 2027.\nAppendix B sets out the requirements.\nAus2.1 Fabricated Aus paragraph.\n3 Fabricated paragraph three.\n4 Fabricated real paragraph four.\n5 Fabricated fifth.\n".into(),
        ];
        let labels: Vec<_> = index(&pages, Some(&readings))
            .into_iter()
            .map(|anchored| anchored.label)
            .collect();
        assert_eq!(labels, ["2", "1", "Aus2.1", "3", "4", "5"]);
        assert_eq!(recovered(&pages, &readings, "4")["status"], "found");
    }
}
