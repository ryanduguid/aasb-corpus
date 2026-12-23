use crate::{Page, Result, hash};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

/// Australian conceptual framework amendments also prefix Australian labels,
/// for example `AusCFAus136.1`. Keep their full spelling for lookup.
fn label_prefix(label: &str) -> (&str, &str) {
    if let Some(number) = label.strip_prefix("AusCFAus") {
        return ("", number);
    }
    let value = label.strip_prefix("Aus").unwrap_or(label);
    let prefix = value.bytes().take_while(u8::is_ascii_uppercase).count();
    value.split_at(prefix)
}

// Labels identify extracted text; uncertain boundaries must remain review items.
pub(crate) fn valid_label(label: &str) -> bool {
    let (prefix, number) = label_prefix(label);
    prefix.len() <= 3
        && number.split('.').all(|part| {
            let digits = part.bytes().take_while(u8::is_ascii_digit).count();
            digits > 0
                && part.len() - digits <= 2
                && part.as_bytes()[digits..].iter().all(u8::is_ascii_uppercase)
        })
}

// A wrapped insertion may be promoted to a subheading. Preserve the
// distinction from underlined chapter titles such as "# <u>5.5 Scope</u>".
fn before_underline(line: &str) -> &str {
    let line = line.trim_start_matches([' ', '\t']);
    if line.starts_with("##") {
        line.trim_start_matches('#').trim_start_matches([' ', '\t'])
    } else {
        line
    }
}

fn plain_start(line: &str) -> &str {
    before_underline(line)
        .trim_start_matches("<u>")
        .trim_start_matches([' ', '\t', '#', '*', '_'])
}

fn unstrike(label: &str) -> &str {
    label
        .strip_prefix("<s>")
        .and_then(|s| s.strip_suffix("</s>"))
        .unwrap_or(label)
}

fn label_at(raw: &str) -> Option<&str> {
    let line = plain_start(raw);
    let end = line.find(char::is_whitespace)?;
    let label = line[..end].trim_end_matches(['*', '_']);
    let label = label
        .strip_suffix("</u>")
        .filter(|_| before_underline(raw).starts_with("<u>"))
        .unwrap_or(label);
    let label = unstrike(label);
    let body = plain_start(&line[end..]);
    if valid_label(label)
        && !calendar_date(label, body)
        && !(label == "CO2" && body.trim_end_matches('*') == "equivalent")
        && !(label.starts_with("CU") && (body.starts_with("and CU") || body.starts_with("CU")))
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
fn running_section(lines: &[&str], index: usize, next: Option<&Page>) -> bool {
    let plain = plain_start(lines[index]).trim_end_matches('*');
    let (section, number) = plain.split_once("** **AASB ").unwrap_or((plain, ""));
    let appendix = section
        .strip_prefix("APPENDIX ")
        .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_uppercase());
    if !appendix
        && !matches!(section, "STANDARD" | "BASIS FOR CONCLUSIONS")
        && !(section.starts_with("DELETED ") && section.ends_with(" TEXT"))
    {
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
                    || continues_list(line, next)
            })
}

/// A full stop can end a clause without ending its numbered paragraph.
fn continues_list(line: &str, next: Option<&Page>) -> bool {
    let clause = |text: &str| match plain_start(text).as_bytes() {
        [b'(', letter @ b'a'..=b'z', b')', b' ', ..] => Some(*letter),
        _ => None,
    };
    clause(line).is_some_and(|letter| {
        next.and_then(|page| page.text.trim().lines().next())
            .and_then(clause)
            == Some(letter + 1)
    })
}

fn reference_footnote(line: &str) -> bool {
    // In a layout-preserving extraction the full note can occupy one
    // Markdown definition line. Keep the text and location with the citation.
    if let Some((number, body)) = line
        .trim()
        .strip_prefix("[^")
        .and_then(|s| s.split_once("]: "))
        && !body.trim().is_empty()
    {
        // A note marker may be both inserted and struck out, in either order.
        let bare = unstrike(number);
        let number = bare
            .strip_prefix("<u>")
            .and_then(|s| s.strip_suffix("</u>"))
            .map_or(bare, unstrike);
        return matches!(number, "*" | "†" | "‡") || check_label(number).is_ok();
    }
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
type Parts<'a> = (&'a str, Vec<(u32, u16)>);

fn parts(value: &str) -> Option<Parts<'_>> {
    let (prefix, number) = label_prefix(value);
    let numbers: Option<Vec<_>> = number
        .split('.')
        .map(|part| {
            let digits = part.trim_end_matches(|c: char| c.is_ascii_uppercase());
            // The suffix sequence continues from 39Z to 39AA, then 39AB.
            let suffix = part[digits.len()..]
                .bytes()
                .try_fold(0u16, |rank, letter| {
                    rank.checked_mul(26)?
                        .checked_add(u16::from(letter - b'A' + 1))
                })?;
            Some((digits.parse::<u32>().ok()?, suffix))
        })
        .collect();
    Some((prefix, numbers?))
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
            && following.last() == Some(&(1, 0));
    }
    let last = following.len() - 1;
    let (number, suffix) = current[last];
    let (next_number, next_suffix) = following[last];
    current[..last] == following[..last]
        && ((number.checked_add(1) == Some(next_number) && next_suffix == 0)
            || (number == next_number && suffix.checked_add(1) == Some(next_suffix)))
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
    /// The source explicitly marks this passage as an amendment or deleted text.
    amendment: bool,
    /// A repeated inline number cannot confirm the preceding boundary on its own.
    repeated: bool,
}

const OMISSIONS: [&str; 4] = [
    "[Deleted]",
    "[Deleted by the AASB]",
    "[Not included]",
    "[Repealed]",
];

fn after_omission(text: &str) -> Option<&str> {
    OMISSIONS
        .iter()
        .find_map(|marker| text.strip_prefix(marker))
}

fn starts_omission(text: &str) -> bool {
    text.starts_with("[Deleted") || after_omission(text).is_some()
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
    if !starts_omission(body) {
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
            || (plain.trim_end_matches('|').ends_with("COMPILATION DETAILS")
                && footer(line.trim_matches('|')))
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
    // A numbered instruction can introduce an extract whose numbering
    // restarts at a lower value, including at the foot of a page.
    if let Some(intro) = lines[..index].iter().rev().find(|s| !s.trim().is_empty())
        && intro.ends_with("as follows:")
        && let Some((_, text)) = intro.split_once(char::is_whitespace)
        && text
            .strip_prefix("Paragraphs ")
            .or_else(|| text.strip_prefix("Paragraph "))
            .and_then(|labels| labels.strip_prefix(label))
            .is_some_and(|rest| rest.starts_with([' ', ',', '–']))
    {
        return false;
    }
    // Several quoted clauses can separate consecutive amending paragraphs.
    let instruction = plain_start(lines[index]);
    if (instruction
        .strip_prefix(label)
        .is_some_and(|body| body.starts_with(" Appendix ") && body.contains(" is added"))
        || (numbered_instruction(instruction, label) && instruction.ends_with(':')))
        && lines[..index]
            .iter()
            .filter_map(|s| label_at(s))
            .any(|earlier| follows(earlier, label))
    {
        return false;
    }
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
                    && label_at(line).is_none_or(|later| {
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
        let rest = rest
            .strip_prefix("**")
            .or_else(|| rest.strip_prefix("</u>"))
            .unwrap_or(rest);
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
                && (after.starts_with(char::is_uppercase) || starts_omission(after)))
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
    (valid_label(label) && (body.starts_with(char::is_uppercase) || starts_omission(body)))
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
    for page in lines.chunk_by_mut(|a, b| a.page.page == b.page.page) {
        if let Some(reading) = page_reading(page[0].page, readings) {
            restore_table_tail(page, reading);
            trim_final_notes(page, reading);
        }
    }
    trim_confirmed_headings(&mut lines, readings);
    lines
}

/// The first cell of a final table row can hold the first line of the
/// paragraph below it. The rest of the row and displaced notes can appear
/// between that cell and the continuation. Require the complete printed
/// paragraph, earlier table text and every word and number in the notes.
fn restore_table_tail(lines: &mut [Line<'_>], reading: &str) {
    let Some(i) = lines.iter().rposition(|l| l.text.starts_with('|')) else {
        return;
    };
    let (prior, row) = lines.split_at_mut(i);
    let (first, tail) = row.split_first_mut().unwrap();
    let Some((cell, others)) = first.text[1..].split_once('|') else {
        return;
    };
    let Some(label) = label_at(cell) else { return };
    if first.skip || first.anchor.is_some() || cell.split_whitespace().count() < RECOVERY_WORDS {
        return;
    }
    let Some(at) = table_continuation(prior, tail, reading, cell, label, others) else {
        return;
    };
    first.start += 1;
    first.text = cell;
    first.anchor = Some(label);
    for (j, line) in tail.iter_mut().enumerate() {
        line.skip = j != at;
        line.anchor = None;
    }
}

fn table_continuation(
    prior: &[Line<'_>],
    tail: &[Line<'_>],
    reading: &str,
    cell: &str,
    label: &str,
    others: &str,
) -> Option<usize> {
    let (before, after) = reading.split_once(&format!("\n{label} "))?;
    let mut rows = after.lines();
    if note_words(rows.next()?) != note_words(cell.strip_prefix(label)?)
        || others
            .split('|')
            .any(|s| !s.trim().is_empty() && !contiguous(s, before))
    {
        return None;
    }
    let body = note_words(
        &rows
            .by_ref()
            .take_while(|s| !s.trim().is_empty())
            .collect::<String>(),
    );
    let notes: Vec<_> = rows.take_while(|s| !footer(s)).collect();
    if notes.len() < 2
        || !notes.iter().all(|row| {
            label_at(row).and_then(plain_number).is_some_and(|number| {
                let mark = format!("<sup>{number}</sup>");
                prior.iter().any(|line| line.text.contains(&mark))
            })
        })
    {
        return None;
    }
    let mut continuation = None;
    let mut displaced = Vec::new();
    for (at, line) in tail.iter().enumerate() {
        if line.skip || line.text.trim().is_empty() || heading(line.text) {
            continue;
        }
        if line.anchor.and_then(plain_number).is_some() {
            displaced.extend(tokens(line.text));
        } else if line.text.split_whitespace().count() >= RECOVERY_WORDS
            && note_words(line.text) == body
        {
            if continuation.replace(at).is_some() {
                return None;
            }
        } else if continuation.is_some() || !contiguous(line.text, before) {
            return None;
        }
    }
    let mut printed = tokens(&notes.join(" "));
    printed.sort_unstable();
    displaced.sort_unstable();
    continuation.filter(|_| displaced == printed)
}

fn note_words(text: &str) -> String {
    // A Markdown link may repeat its printed URL as the destination.
    let mut cleaned = String::new();
    let mut rest = text;
    while let Some((front, after)) = rest.split_once("](")
        && let Some((target, tail)) = after.split_once(')')
        && target.starts_with("http")
        && front.ends_with(target)
    {
        cleaned.push_str(front);
        rest = tail;
    }
    cleaned.push_str(rest);
    cleaned.nfkc().filter(|c| c.is_alphanumeric()).collect()
}

/// When notes share an extracted line, only their consecutive printed
/// numbers can be absent. Retain dates and numbers within sentences.
fn printed_note<'a>(label: &str, body: &str, rows: impl Iterator<Item = &'a str>) -> String {
    let mut number = label.parse::<u32>().ok();
    let mut note = note_words(body);
    for line in rows {
        let mut text = line;
        if let Some((first, rest)) = line.split_once(' ')
            && let Some(next) = number.and_then(|n| n.checked_add(1))
            && first.parse::<u32>() == Ok(next)
            && !date_start(line)
        {
            number = Some(next);
            text = rest;
        }
        note.push_str(&note_words(text));
    }
    note
}

/// A detached column can carry a number and a few words from the footnote
/// below it. Remove both pieces only when they reproduce the entire note.
fn trim_displaced_note(lines: &mut [Line<'_>], reading: &str) {
    let Some(first) = lines.iter().position(|line| line.anchor.is_some()) else {
        return;
    };
    let (marker, tail) = lines[first..].split_first_mut().unwrap();
    let Some((label, part)) = marker.text.split_once(' ') else {
        return;
    };
    if label.len() > 2
        || !label.bytes().all(|c| c.is_ascii_digit())
        || part.split_whitespace().count() > 2
        || !tail.iter().any(|line| line.recovered)
    {
        return;
    }
    let Some((_, note)) = reading.rsplit_once(&format!("\n{label} ")) else {
        return;
    };
    let Some(last) = tail
        .iter_mut()
        .rev()
        .find(|line| !line.skip && !line.text.trim().is_empty() && !heading(line.text))
    else {
        return;
    };
    let body = note
        .lines()
        .take_while(|line| !footer(line))
        .collect::<String>();
    if body.split_whitespace().count() < RECOVERY_WORDS {
        return;
    }
    let printed = note_words(&body);
    let part = note_words(part);
    if last.anchor.is_none() && note_words(last.text) + &part == printed {
        last.skip = true;
    } else if last.text.contains(&format!("<sup>{label}</sup>"))
        && let Some((at, _)) = last.text.match_indices(" *").find(|(at, _)| {
            printed
                .strip_prefix(&part)
                .is_some_and(|rest| note_words(&last.text[*at..]) == rest)
        })
    {
        last.text = &last.text[..at];
    } else {
        return;
    }
    marker.skip = true;
    marker.anchor = None;
}

const NOTE_DIGITS: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];

fn note_mark(number: &str) -> String {
    number
        .bytes()
        .map(|b| NOTE_DIGITS[usize::from(b - b'0')])
        .collect()
}

/// Without a visible rule, require a number attached to a wrapped sentence,
/// a joined or separately verified note, or a split title and link.
fn trim_unruled_note(lines: &mut [Line<'_>], reading: &str) {
    let content =
        |line: &Line<'_>| !line.skip && !line.text.trim().is_empty() && !heading(line.text);
    let Some(index) = lines.iter().rposition(content) else {
        return;
    };
    let (prior, rest) = lines.split_at_mut(index);
    let last = &mut rest[0];
    let rows: Vec<_> = reading.lines().rev().take(6).map(str::trim).collect();
    for (i, row) in rows.iter().enumerate() {
        let body = row.trim_start_matches(|c: char| c.is_ascii_digit());
        let number = &row[..row.len() - body.len()];
        if number.is_empty()
            || number.len() > 2
            || date_start(row)
            || !body.trim_start().starts_with(char::is_uppercase)
            || first_words(&[body], 0, 0, RECOVERY_WORDS).len() < RECOVERY_WORDS
        {
            continue;
        }
        let tail = rows[..i].iter().rev().take_while(|s| !footer(s)).copied();
        let note = printed_note(number, body, tail);
        if let Some((prefix, text)) = last.text.rsplit_once(&format!(" {number} "))
            && prefix.ends_with(char::is_lowercase)
            && note_words(text) == note
        {
            last.text = prefix;
        } else if last.anchor.is_none()
            && (!body.starts_with(char::is_whitespace) || {
                let mark = note_mark(number);
                prior.iter().any(|line| line.text.contains(&mark))
            })
            && note_words(last.text) == note
        {
            last.skip = true;
        } else if last.anchor.is_none()
            && let Some((publisher, _)) = last.text.split_once(", [https://")
            && let Some(title) = prior.iter_mut().rev().find(|line| content(line))
            && title.anchor.is_none()
            && title.text.starts_with('*')
            && let Some(link) =
                note.strip_prefix(&(note_words(publisher) + &note_words(title.text)))
            && (link.is_empty() || link == note_words(&last.text[publisher.len()..]))
        {
            last.skip = true;
            title.skip = true;
        } else {
            continue;
        }
        break;
    }
}

/// Some pages place the last line of a footnote above its opening. Match
/// both pieces against the complete printed note before removing either.
fn trim_reversed_note(lines: &mut [Line<'_>], rows: &[&str], preceding: &str) {
    let Some((label, text)) = rows.first().and_then(|s| s.split_once(' ')) else {
        return;
    };
    if !label.bytes().all(|b| b.is_ascii_digit())
        || text.split_whitespace().count() < RECOVERY_WORDS
    {
        return;
    }
    let Some(i) = lines
        .iter()
        .rposition(|l| !l.skip && !heading(l.text) && !l.text.trim().is_empty())
    else {
        return;
    };
    let (prior, last) = lines.split_at_mut(i);
    let last = &mut last[0];
    let prefix = note_words(last.text);
    let note = printed_note(label, text, rows[1..].iter().copied());
    let Some(rest) = note.strip_prefix(&prefix).filter(|rest| {
        rest.len() >= 12
            && prefix.len() >= 24
            && !preceding.contains(rest)
            && !preceding.contains(&prefix)
    }) else {
        return;
    };
    let mut parts = prior
        .iter_mut()
        .filter(|l| !l.skip && l.anchor.is_none() && note_words(l.text) == rest);
    if let Some(part) = parts.next()
        && parts.next().is_none()
    {
        part.skip = true;
        last.anchor = None;
        last.skip = true;
    }
}

/// The independent reader renders the footnote rule as a long row of spaces.
/// Match a numbered note only at the foot of the page. The other reader may
/// have lost the number or joined it to the paragraph above.
fn trim_final_notes(lines: &mut [Line<'_>], reading: &str) {
    trim_displaced_note(lines, reading);
    let mut rows = reading.lines();
    let Some(index) = rows.position(|s| s.len() >= 32 && s.bytes().all(|b| b == b' ')) else {
        trim_unruled_note(lines, reading);
        return;
    };
    let rows: Vec<_> = rows
        .map(str::trim)
        .take_while(|line| !footer(line))
        .collect();
    let preceding = note_words(&reading.lines().take(index).collect::<String>());
    trim_reversed_note(lines, &rows, &preceding);
    trim_ruled_notes(lines, &rows, &preceding);
}

/// The next numbered note may already have been identified on its own line.
/// Compare either the complete first note or the full sequence of notes.
fn ruled_note_matches(label: &str, body: &str, rest: &[&str], text: &str) -> bool {
    let complete = printed_note(label, body, rest.iter().copied());
    if text == complete {
        return true;
    }
    let Some(next) = label.parse::<u32>().ok().and_then(|n| n.checked_add(1)) else {
        return false;
    };
    let marker = format!("{next} ");
    let Some(i) = rest
        .iter()
        .position(|s| s.starts_with(&marker) && !date_start(s))
    else {
        return false;
    };
    text == printed_note(label, body, rest[..i].iter().copied())
}

fn trim_ruled_notes(lines: &mut [Line<'_>], rows: &[&str], preceding: &str) {
    let mut tail = lines
        .iter_mut()
        .rev()
        .filter(|line| !line.skip && !line.text.trim().is_empty())
        .skip_while(|line| line.anchor.is_none() && heading(line.text));
    let Some(mut last) = tail.next() else {
        return;
    };
    let mut end = rows.len();
    for (i, row) in rows.iter().enumerate().rev() {
        let Some((label, body)) = row.split_once(' ') else {
            continue;
        };
        if !label.bytes().all(|b| b.is_ascii_digit()) || date_start(row) {
            continue;
        }
        if first_words(&[body], 0, 0, RECOVERY_WORDS).len() != RECOVERY_WORDS {
            continue;
        }
        let same = |text: &str| {
            let raw = note_words(text);
            ruled_note_matches(label, body, &rows[i + 1..end], &raw) && !preceding.contains(&raw)
        };
        let marker = format!(" {label} ");
        if last.anchor.is_none_or(|anchor| anchor == label)
            && same(last.text.strip_prefix(&marker[1..]).unwrap_or(last.text))
        {
            last.anchor = None;
            last.skip = true;
            let Some(previous) = tail.next() else { break };
            last = previous;
        } else if let Some((at, _)) = last
            .text
            .rmatch_indices(&marker)
            .find(|(at, _)| same(&last.text[*at + marker.len()..]))
        {
            last.text = &last.text[..at];
        } else {
            continue;
        }
        end = i;
    }
}

/// Walk backwards so a title can be checked against the next printed label.
fn trim_confirmed_headings(lines: &mut [Line<'_>], readings: Option<&[String]>) {
    let mut next_heading = None;
    let mut next_anchor = None;
    for index in (0..lines.len()).rev() {
        let (previous, rest) = lines.split_at_mut(index);
        let line = &mut rest[0];
        if line.skip || line.text.trim().is_empty() {
            continue;
        }
        // A lower-case continuation across a page break can be marked as a heading.
        let before_anchor = next_anchor.is_some()
            || next_heading.is_some_and(|(page, standalone)| page == line.page.page || standalone);
        if before_anchor && let Some(reading) = page_reading(line.page, readings) {
            let next_label =
                next_anchor.and_then(|(page, next)| (page == line.page.page).then_some(next));
            trim_diagram_label(previous, line, reading, next_label);
            wrapped_heading(previous, line, reading);
            if let Some((body, title)) = split_inline_heading(line.text)
                && separate_title(reading, title, next_label)
            {
                line.text = body;
            } else if let Some(next) = next_label
                && let Some(body) = before_table_title(line.text, reading, next)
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
        next_anchor = line.anchor.map(|label| {
            let next = if label_at(line.text) == Some(label) {
                line.text
            } else {
                label
            };
            (line.page.page, next)
        });
        next_heading = heading(line.text).then(|| {
            (
                line.page.page,
                !plain_start(line.text).starts_with(char::is_lowercase),
            )
        });
    }
}

/// Diagrams in examples can leave a short label between the paragraph
/// and a caption. Check the complete paragraph up to its printed successor
/// and find every diagram label on short lines after the successor.
fn trim_diagram_label(
    previous: &mut [Line<'_>],
    line: &Line<'_>,
    reading: &str,
    next: Option<&str>,
) {
    let (Some(title), Some(next)) = (line.text.strip_prefix("## "), next.and_then(label_at)) else {
        return;
    };
    let mut prior = previous
        .iter_mut()
        .rev()
        .filter(|l| !l.skip && !l.text.trim().is_empty());
    let (Some(label), Some(body)) = (prior.next(), prior.next()) else {
        return;
    };
    if label.anchor.is_some()
        || line.page.page != label.page.page
        || label.page.page != body.page.page
        || label.text.split_whitespace().count() > 2
        || !label.text.ends_with(|c: char| c.is_ascii_uppercase())
        || !body.text.ends_with('.')
        || !body.anchor.is_some_and(|a| follows(a, next))
    {
        return;
    }
    let Some((before, after)) = reading.split_once(&format!("\n{next} ")) else {
        return;
    };
    if !note_words(before).ends_with(&note_words(body.text)) {
        return;
    }
    let diagram: Vec<_> = after
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let caption = diagram.contains(&title)
        || diagram.windows(2).any(|pair| {
            title
                .strip_prefix(pair[0])
                .and_then(|s| s.strip_prefix(' '))
                == Some(pair[1])
        });
    let named = diagram.contains(&label.text)
        || label
            .text
            .split_whitespace()
            .all(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_uppercase() && diagram.contains(&s));
    if caption && named {
        label.skip = true;
    }
}

/// A single paragraph in a table row can absorb the following heading.
/// Require a separate title immediately above the next printed number.
fn before_table_title<'a>(text: &'a str, reading: &str, next: &str) -> Option<&'a str> {
    let (_, true) = table_label(text)? else {
        return None;
    };
    let (body, title) = text.trim_end_matches('|').rsplit_once(". ")?;
    if !title.starts_with(char::is_uppercase)
        || !matches!(title.split_whitespace().count(), 2..=12)
        || title.ends_with(['.', ';', ':', ']'])
    {
        return None;
    }
    let mut lines = reading
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    lines.find(|line| *line == title)?;
    (printed_successor(lines.next()?, next) && lines.all(|line| line != title))
        .then_some(&text[..body.len() + 1])
}

/// A colon can introduce a required caption on a separate, emphasised line.
fn introduced_caption(previous: &[Line<'_>], text: &str) -> bool {
    // Page numbers and all-capital running headings also occur after a colon.
    (text.starts_with('*') || text.starts_with("<u>"))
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
    for (at, _) in text.rmatch_indices(" *").chain(text.rmatch_indices(" <u>")) {
        let title = &text[at + 1..];
        if text[..at]
            .trim_end_matches('*')
            .trim_end_matches("</u>")
            .ends_with(['.', ']'])
            && (marked_title(title) || nested_title(title))
        {
            return Some(text.split_at(at));
        }
    }
    None
}

/// A reader can mark only the last line of a long bold heading with '#'.
/// Require the whole title on separate lines in the independent reading.
fn wrapped_heading(previous: &mut [Line<'_>], line: &Line<'_>, reading: &str) {
    let Some(tail) = line.text.strip_prefix("# ") else {
        return;
    };
    let mut parts = vec![tail];
    for i in (0..previous.len()).rev() {
        let earlier = &previous[i];
        if earlier.skip || earlier.page.page != line.page.page {
            return;
        }
        if earlier.text.trim().is_empty() {
            continue;
        }
        let (body, title) = split_inline_heading(earlier.text).unwrap_or(("", earlier.text));
        if body.is_empty() && earlier.anchor.is_some() {
            return;
        }
        let title = title.trim();
        if !title.starts_with("**")
            || !title.ends_with("**")
            || title
                .trim_end_matches('*')
                .ends_with(['.', ';', ':', '!', '?'])
        {
            return;
        }
        parts.push(title);
        if title
            .trim_start_matches('*')
            .starts_with(char::is_lowercase)
        {
            continue;
        }
        if !nested_title(title) && (parts.len() == 2 || !marked_title(title))
            || introduced_caption(&previous[..i], title)
        {
            return;
        }
        parts.reverse();
        if separate_title(reading, &parts.join(" ").replace('*', ""), None) {
            previous[i].text = body;
            for part in &mut previous[i + 1..] {
                part.skip = true;
            }
        }
        return;
    }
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
        let line = if line.contains("  ") || line.contains(" -") {
            let spaced = line.split_whitespace().collect::<Vec<_>>().join(" ");
            normalised = spaced.replace(" -", "-");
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
                || next.is_some_and(|next| {
                    lines
                        .peek()
                        .is_some_and(|line| printed_successor(line, next))
                        && reading
                            .lines()
                            .filter(|s| printed_successor(s.trim(), next))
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

/// Some readers put a margin label at the end of the first line. In that
/// case require the same opening words to exclude a trailing reference.
fn printed_successor(line: &str, next: &str) -> bool {
    let label = label_at(next).unwrap_or(next);
    if label_at(line) == Some(label) {
        return true;
    }
    let Some(body) = line.strip_suffix(label).and_then(|s| s.strip_suffix(' ')) else {
        return false;
    };
    let words = first_words(&[plain_start(next)], 0, label.len(), RECOVERY_WORDS);
    words.len() == RECOVERY_WORDS && words == first_words(&[body], 0, 0, RECOVERY_WORDS)
}

/// A bold heading can italicise a publication or begin with an underlined amendment.
/// Require a separately confirmed successor for this mixed typography.
fn nested_title(text: &str) -> bool {
    if let Some((start, end)) = text
        .strip_prefix("<u>")
        .and_then(|s| s.split_once("</u> **"))
    {
        return start.starts_with(char::is_uppercase)
            && end.starts_with(char::is_lowercase)
            && end
                .strip_suffix("**")
                .is_some_and(|s| !s.ends_with(['.', ',', ':', ';', '!', '?']));
    }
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
    if let Some(title) = text.strip_prefix("<u>") {
        return title.starts_with(char::is_uppercase)
            && title.contains("(paragraph ")
            && title.ends_with(")</u>");
    }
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

fn opening_chars<'a>(
    lines: &'a [&str],
    index: usize,
    at: usize,
) -> impl Iterator<Item = char> + 'a {
    let rest = std::iter::once(&lines[index][at..]).chain(lines[index + 1..].iter().copied());
    rest.flat_map(|line| {
        line.split("</u>")
            .flat_map(|part| part.split("<u>"))
            .flat_map(str::chars)
            .nfkc()
            .chain([' '])
    })
}

/// Compare the same number of normalised characters even if a word was split.
fn matches_opening(lines: &[&str], index: usize, at: usize, prefix: &str) -> bool {
    let mut chars = opening_chars(lines, index, at).filter(|c| c.is_alphanumeric());
    prefix.chars().all(|c| chars.next() == Some(c))
}

/// Read a bounded number of words from a byte offset, continuing across line breaks.
fn first_words(lines: &[&str], index: usize, at: usize, count: usize) -> Vec<String> {
    let mut words = Vec::with_capacity(count);
    if count == 0 {
        return words;
    }
    let mut word = String::new();
    for c in opening_chars(lines, index, at) {
        if c.is_alphanumeric() {
            word.push(c);
        } else if !word.is_empty() {
            words.push(std::mem::take(&mut word));
            if words.len() == count {
                break;
            }
        }
    }
    words
}

/// A wrapped citation can leave a number at the start of a new line.
/// Keep 'paragraphs 5.2–' and '5.4 apply' in the same body.
fn wrapped_reference(previous: &str, text: &str) -> bool {
    let Some((_, body)) = plain_start(text).split_once(char::is_whitespace) else {
        return false;
    };
    if !plain_start(body).starts_with(char::is_lowercase) && !body.starts_with("(see paragraph ") {
        return false;
    }
    let previous = previous
        .trim_end_matches("</u>")
        .trim_end_matches(['*', '_']);
    let mut words = previous.split_whitespace().rev();
    let Some(last) = words.next() else {
        return false;
    };
    let paragraph = |s: &str| {
        let term = plain_start(s);
        term.eq_ignore_ascii_case("paragraph") || term.eq_ignore_ascii_case("paragraphs")
    };
    if paragraph(last) || (last == "NZ" && words.next().is_some_and(paragraph)) {
        return true;
    }
    let number = if matches!(last, "and" | "or" | "to") {
        words.next().unwrap_or_default()
    } else if let Some(start) = last.strip_suffix(['–', ',']) {
        start.rsplit('–').next().unwrap_or_default()
    } else {
        return false;
    };
    (valid_label(number) && words.any(paragraph))
        || number.strip_prefix("paragraphs").is_some_and(valid_label)
}

fn continuation(lines: &[&str], index: usize) -> bool {
    // A numbered title can be followed by its first subparagraph, with
    // an optional subtitle between them. Keep explicit omission markers.
    let text = lines[index];
    if text.starts_with("##")
        && before_underline(text).starts_with("<u>")
        && let Some((number, body)) = plain_start(text).split_once(char::is_whitespace)
        && valid_label(number)
        && !starts_omission(body.trim_start())
        && !body.trim_end_matches("</u>").ends_with(['.', ':'])
        && lines[index + 1..]
            .iter()
            .find(|s| !s.trim().is_empty() && !s.starts_with("### "))
            .and_then(|s| label_at(s))
            .is_some_and(|next| next.strip_prefix(number) == Some(".1"))
    {
        return true;
    }
    lines[..index]
        .iter()
        .rev()
        .find(|s| !s.trim().is_empty())
        .is_some_and(|prev| wrapped_reference(prev, lines[index]))
}

/// Every label that starts a line, a sentence or a table row in `lines`.
fn page_labels<'a>(lines: &[&'a str]) -> HashSet<&'a str> {
    lines
        .iter()
        .enumerate()
        .flat_map(|(index, line)| {
            label_at(line)
                .filter(|label| !paired_numbers(line, label) && !continuation(lines, index))
                .into_iter()
                .chain(sentence_labels(line).map(|(_, label, _)| label))
                .chain(table_label(line).map(|(label, _)| label))
        })
        .collect()
}

fn paired_numbers(line: &str, label: &str) -> bool {
    plain_start(line).split_once(' ').is_some_and(|(_, other)| {
        let other = plain_start(other).trim_end_matches('*');
        valid_label(other) && (follows(label, other) || other.strip_prefix("AusCF") == Some(label))
    })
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
    if later.strip_prefix("AusCF") == Some(current)
        || current
            .strip_prefix("AusCF")
            .is_some_and(|parent| follows(parent, later))
    {
        return true;
    }
    if p1 == p2 {
        // An insertion can sit within a lettered sequence (C20B, C20BA
        // to C20BC, C20C) as well as after its end (39Z, 39AA).
        (n2 > n1 && n2[0].0.saturating_sub(n1[0].0) <= 2)
            || current
                .strip_suffix(|c: char| c.is_ascii_uppercase())
                .is_some_and(|parent| {
                    parent.ends_with(|c: char| c.is_ascii_uppercase()) && follows(parent, later)
                })
    } else {
        !p2.is_empty() && n2 == [(1, 0)]
    }
}

/// Where unlabelled paragraph text can start on a page: a line start after a block or sentence
/// end, after a sentence end inside a line, or after closing bold, with no label there.
fn can_precede_paragraph(prev: &str) -> bool {
    let prev = prev.trim_end().trim_end_matches("</u>");
    let end =
        prev.trim_end_matches(|c: char| c.is_whitespace() || "*_\"”'’)]¹²³⁴⁵⁶⁷⁸⁹⁰".contains(c));
    prev.trim().is_empty()
        || footer(prev)
        || reference_footnote(prev)
        || heading(prev)
        || marked_title(prev)
        || valid_label(plain_start(prev).trim_end_matches(['*', '_']).trim())
        || label_at(prev).is_some_and(|label| paired_numbers(prev, label))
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
            .chain(
                line.match_indices(".” ")
                    .map(|(at, marker)| at + marker.len()),
            )
            .chain(line.match_indices("] ").filter_map(|(at, _)| {
                OMISSIONS
                    .iter()
                    .any(|marker| line[..=at].ends_with(marker))
                    .then_some(at + 2)
            }))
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
    let detached = || {
        let label = reading[index][..after].trim();
        valid_label(label) && texts.contains(&label)
    };
    if let Some((line, at, _)) = starts.iter().find(|(_, _, start)| *start == words) {
        let prefix = words.concat();
        if !starts.iter().any(|(other, offset, _)| {
            (other, offset) != (line, at) && matches_opening(texts, *other, *offset, &prefix)
        }) {
            return Some((*line, *at));
        }
    } else if !detached() {
        return None;
    }
    let rest = &reading[index..];
    let limit = rest[1..]
        .iter()
        .position(|s| label_at(s).is_some())
        .map_or(rest.len(), |next| next + 1);
    for count in [2 * RECOVERY_WORDS, 4 * RECOVERY_WORDS, 8 * RECOVERY_WORDS] {
        let long = first_words(&rest[..limit], 0, after, count);
        if long.len() != count {
            return None;
        }
        // Compare the longer prefix without spaces. Require a unique match.
        let prefix = long.concat();
        let mut exact = starts
            .iter()
            .filter(|(line, at, _)| matches_opening(texts, *line, *at, &prefix));
        let (line, at, start) = exact.next()?;
        if exact.next().is_none() {
            // A split in the winning opening needs its own detached label.
            return (*start == words || detached()).then_some((*line, *at));
        }
    }
    None
}

fn page_reading<'a>(page: &Page, readings: Option<&'a [String]>) -> Option<&'a str> {
    readings?
        .get((page.page as usize).checked_sub(1)?)
        .map(String::as_str)
}

/// A column of numbers may end on the same line as the first body. Headings
/// can interrupt the column and a local insertion can share a line with its parent.
fn joined_column<'a>(texts: &[&'a str]) -> Option<(usize, usize, Vec<&'a str>)> {
    let mut labels = Vec::new();
    for (index, line) in texts.iter().enumerate() {
        let bare = plain_start(line).trim_end_matches(['*', '_']).trim();
        if valid_label(bare) {
            labels.push(bare);
        } else if let Some((parent, local)) = bare.split_once(' ')
            && valid_label(parent)
            && paired_numbers(bare, parent)
        {
            labels.extend([parent, plain_start(local).trim_end_matches('*')]);
        } else if !bare.is_empty() && !heading(line) && !bare.ends_with("</u>") {
            if let Some(last) = label_at(line)
                && let Some(previous) = labels.last()
                && follows(previous, last)
            {
                labels.push(last);
                let (_, body) = plain_start(line).split_once(char::is_whitespace)?;
                return Some((index, line.len() - body.trim_start().len(), labels));
            }
            labels.clear();
        }
    }
    None
}

/// The other reader sometimes inserts a space inside a word. For a complete
/// column only, accept a unique longer prefix ignoring these spaces.
fn column_opening(
    texts: &[&str],
    starts: &[(usize, usize, Vec<String>)],
    body: &str,
) -> Option<(usize, usize)> {
    let words = first_words(&[body], 0, 0, 12);
    let prefix: String = words.concat().chars().take(48).collect();
    if words.len() < RECOVERY_WORDS || prefix.chars().count() < 32 {
        return None;
    }
    let mut matches = starts
        .iter()
        .filter(|(line, at, _)| matches_opening(texts, *line, *at, &prefix));
    let (line, at, _) = matches.next()?;
    matches.next().is_none().then_some((*line, *at))
}

/// Require every printed number exactly once in the other reading, in order,
/// with a unique opening in the same order. Never move just part of a column.
fn displaced_column<'a>(
    texts: &[&'a str],
    reading: &[&str],
) -> Option<Vec<(usize, usize, &'a str)>> {
    let (line, at, labels) = joined_column(texts)?;
    let mut starts = paragraph_starts(texts);
    starts.push((line, at, first_words(texts, line, at, RECOVERY_WORDS)));
    for (i, text) in texts.iter().enumerate().skip(line) {
        let deleted = text
            .match_indices("] [")
            .filter_map(|(end, _)| starts_omission(&text[end + 2..]).then_some(end + 2));
        let citation = text.match_indices(".) ").map(|(end, _)| end + 3);
        for offset in deleted.chain(citation) {
            starts.push((i, offset, first_words(texts, i, offset, RECOVERY_WORDS)));
        }
    }
    let mut found = Vec::new();
    let mut previous = None;
    for label in labels {
        let mut matches = reading
            .iter()
            .enumerate()
            .filter(|(_, s)| label_at(s) == Some(label));
        let (index, text) = matches.next()?;
        let after = text.find(label)? + label.len();
        // A section number can sit in the same margin. It has an exact,
        // separate title in the extraction rather than a paragraph body.
        if label.bytes().all(|c| c.is_ascii_digit())
            && texts
                .iter()
                .any(|s| s.strip_prefix("# ") == Some(text[after..].trim()))
        {
            if matches.next().is_some() {
                return None;
            }
            continue;
        }
        let pos = unique_opening(texts, &starts, reading, index, after)
            .or_else(|| column_opening(texts, &starts, &text[after..]))?;
        if matches.next().is_some() || previous.is_some_and(|(i, p)| index <= i || pos <= p) {
            return None;
        }
        // The first words may continue the previous page before any new body.
        if previous.is_none() && pos != (line, at) {
            let opening = first_words(texts, line, at, RECOVERY_WORDS);
            if pos < (line, at)
                || !reading[..index]
                    .iter()
                    .any(|s| first_words(&[s], 0, 0, RECOVERY_WORDS) == opening)
            {
                return None;
            }
        }
        found.push((pos.0, pos.1, label));
        previous = Some((index, pos));
    }
    Some(found)
}

/// A detached range like '45– 48 49' supplies no text for either endpoint.
/// It can explain a jump to an independently placed successor.
fn omitted_before(line: &str, label: &str) -> bool {
    let Some((first, rest)) = line.trim().split_once("– ") else {
        return false;
    };
    let (last, next) = rest.split_once(' ').unwrap_or((rest, label));
    next == label
        && valid_label(first)
        && same_series(first, last)
        && parts(first) < parts(last)
        && follows(last, label)
}

/// A single omitted paragraph has a marker of its own. Require a paired
/// number in the margin, the next body and an explicit omission in the reading.
fn omitted_number<'a>(
    texts: &[&'a str],
    reading: &[&str],
    line: usize,
    at: usize,
    label: &str,
) -> Option<(usize, usize, &'a str)> {
    let ending = texts[line][..at].strip_suffix(' ')?;
    let marker = OMISSIONS.into_iter().find(|m| ending.ends_with(m))?;
    let (first, _) = texts
        .iter()
        .filter_map(|s| s.split_once(' '))
        .find(|(a, b)| *b == label && valid_label(a) && follows(a, b))?;
    reading
        .iter()
        .any(|s| s.trim().split_once(' ') == Some((first, marker)))
        .then_some((line, ending.len() - marker.len(), first))
}

/// A number in a wrapped reference does not count as a duplicate paragraph opening.
/// The second reading can join a lettered number to the first word.
/// Only split a unique number printed separately in the other margin.
fn joined_opening<'a>(line: &str, texts: &[&'a str]) -> Option<&'a str> {
    if !line.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let mut matching = texts.iter().copied().filter(|s| {
        s.ends_with(|c: char| c.is_ascii_uppercase())
            && line
                .strip_prefix(s)
                .is_some_and(|rest| rest.starts_with(char::is_uppercase))
            && valid_label(s)
    });
    let label = matching.next()?;
    matching.next().is_none().then_some(label)
}

fn reading_labels<'a>(lines: &[&'a str], texts: &[&'a str]) -> Vec<(usize, &'a str)> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            label_at(line)
                .or_else(|| joined_opening(line, texts))
                .filter(|_| !continuation(lines, i))
                .map(|label| (i, label))
        })
        .collect()
}

/// A table can lose part of its first row to a line above it. Keep that
/// line with the table in extraction order, marked for source review.
fn table_start(texts: &[&str], line: usize, at: usize, opening: &str) -> usize {
    if at == 0
        && let Some(cell) = texts[line]
            .strip_prefix('|')
            .and_then(|s| s.split('|').next())
        && cell.split_whitespace().count() >= RECOVERY_WORDS
        && let Some(earlier) = texts[..line].iter().position(|s| !s.trim().is_empty())
        && texts[earlier + 1..line].iter().all(|s| s.trim().is_empty())
        && label_at(texts[earlier]).is_none()
        && !heading(texts[earlier])
        && texts[earlier].split_whitespace().count() >= 3
        && note_words(opening).starts_with(&(note_words(cell) + &note_words(texts[earlier])))
    {
        return earlier;
    }
    line
}

/// Recover a missing margin label or a detached column only where the second reader
/// identifies a unique opening. Each result gives the line index, byte offset and label.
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
    let reading_lines: Vec<&str> = reading.lines().collect();
    if let Some(column) = displaced_column(&texts, &reading_lines) {
        return column;
    }
    let present = page_labels(&texts);
    let mut starts = None;
    let labels = reading_labels(&reading_lines, &texts);
    let mut found = Vec::new();
    for &(index, label) in &labels {
        let line = reading_lines[index];
        let after = line.find(label).unwrap_or(0) + label.len();
        if present.contains(label)
            || labels
                .iter()
                .any(|&(i, other)| i != index && other == label)
            || !plain_start(&line[after..])
                .trim_start_matches(['‘', '“'])
                .starts_with(char::is_uppercase)
        {
            continue;
        }
        let starts = starts.get_or_insert_with(|| paragraph_starts(&texts));
        let position = unique_opening(&texts, starts, &reading_lines, index, after).or_else(|| {
            texts
                .iter()
                .any(|s| plain_start(s).trim_end_matches(['*', '_']) == label)
                .then(|| column_opening(&texts, starts, &line[after..]))
                .flatten()
        });
        if let Some((line, at)) = position {
            found.extend(omitted_number(&texts, &reading_lines, line, at, label));
            let line = table_start(&texts, line, at, &reading_lines[index][after..]);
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
    if footer(line) || reference_footnote(line) {
        return true;
    }
    if recovered.is_empty() {
        return false;
    }
    let bare = plain_start(line).trim_end_matches(['*', '_']).trim();
    let placed = |label: &str| recovered.iter().any(|(_, _, l)| *l == label);
    let section = |number: &str| {
        valid_label(number)
            && recovered
                .iter()
                .any(|(_, _, l)| l.strip_prefix(number) == Some(".1"))
    };
    if placed(bare.trim_end_matches("</u>"))
        || line.trim_start().starts_with("<u>") && bare.strip_suffix("</u>").is_some_and(section)
        || (bare.contains("– ") && recovered.iter().any(|(_, _, l)| omitted_before(bare, l)))
        || bare.split_once(' ').is_some_and(|(a, b)| {
            placed(a) && (placed(plain_start(b)) || b.strip_prefix("**").is_some_and(section))
        })
    {
        return true;
    }
    // When one number in a detached column cannot be placed, do not append
    // that number to the previous page's paragraph.
    let neighbour = |other: &&str| recovered.iter().any(|(_, _, l)| l == other);
    valid_label(bare)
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

fn numbered_instruction(next: &str, label: &str) -> bool {
    let Some((number, body)) = next.split_once(' ') else {
        return false;
    };
    number == label
        && number.bytes().all(|b| b.is_ascii_digit())
        && (amendment_instruction(body)
            || body.starts_with("A heading is added ")
            || (body.starts_with("The paragraph references ")
                && body
                    .split(". ")
                    .next()
                    .is_some_and(|s| s.contains(" are amended "))))
}

/// A printed instruction can resume a numbered series after a quotation.
/// Reject note markers and require an adjacent instruction, not just a number.
fn resumes_instruction(next: &str, label: &str, reading: Option<&str>, lines: &[&str]) -> bool {
    if !numbered_instruction(next, label) {
        return false;
    }
    let mark = note_mark(label);
    let html = format!("<sup>{label}</sup>");
    let marked = |line: &str| {
        line.contains(&html) || line.split(|c| !NOTE_DIGITS.contains(&c)).any(|n| n == mark)
    };
    lines.split_last().is_some_and(|(line, prior)| {
        line.strip_suffix(next)
            .is_some_and(|prefix| !marked(prefix))
            && !prior.iter().any(|line| marked(line))
    }) && reading.is_some_and(|page| {
        confirms_start(page, label, next)
            && page.lines().any(|line| {
                label_at(line).is_some_and(|other| {
                    numbered_instruction(line, other)
                        && (follows(label, other) || follows(other, label))
                })
            })
    })
}

/// The byte offset in `text` of the first sentence label that follows `current` and anchors.
fn following(
    text: &str,
    current: &str,
    occurrences: &HashMap<&str, Starts>,
    reading: Option<&str>,
    lines: &[&str],
) -> Option<usize> {
    if text.trim_start().starts_with('|') || text.contains("<table") {
        return None;
    }
    // The reference after a sentence can share its line with the next
    // paragraph. Require the new label and opening words in the other reading.
    let bracket = reading.and_then(|page| {
        text.match_indices("] ").find_map(|(at, _)| {
            let next = &text[at + 2..];
            let label = label_at(next)?;
            // After a reference allow one word split by the second reader.
            (follows(current, label) && confirms_opening(page, label, next, true)).then_some(at + 2)
        })
    });
    let single = sentence_labels(text)
        .find(|(at, inner, plain)| {
            // An Australian framework paragraph can repeat the preceding
            // number. Require an independent start, even for a unique label.
            if inner.strip_prefix("AusCF") == Some(current) {
                return reading.is_some_and(|page| confirms_start(page, inner, &text[*at..]));
            }
            if !follows(current, inner) {
                if *plain && resumes_instruction(&text[*at..], inner, reading, lines) {
                    return true;
                }
                // An amendment can skip a letter within the same number.
                // Require the printed opening, even for a unique inline label.
                let suffix = |c: char| c.is_ascii_uppercase();
                return inner.ends_with(suffix)
                    && current.trim_end_matches(suffix) == inner.trim_end_matches(suffix)
                    && recovery_series(Some(current), inner)
                    && reading.is_some_and(|page| confirms_start(page, inner, &text[*at..]));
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
    let single = single.into_iter().chain(bracket).min();
    if !text.contains('–') {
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

fn deleted_heading(lower: &str) -> bool {
    lower.ends_with(" text")
        && (lower.starts_with("deleted ")
            || (lower.starts_with("aasb ") && lower.contains("deleted ")))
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
    let appendix = plain
        .get(..9)
        .is_some_and(|p| p.eq_ignore_ascii_case("appendix "))
        && (marked
            || plain[9..]
                .split_whitespace()
                .nth(1)
                .is_none_or(|w| !w.starts_with(char::is_lowercase)));
    is_heading && (deleted_heading(&lower) || appendix)
}

/// A wrapped effective date, table caption or publication date is not a
/// numbered paragraph. Worked examples also use years such as 20X2.
fn calendar_date(label: &str, body: &str) -> bool {
    if !matches!(label.parse::<u8>(), Ok(1..=31)) {
        return false;
    }
    let mut words = body.split_whitespace();
    words
        .next()
        .is_some_and(|month| crate::derived::MONTHS.contains(&month))
        && words.next().is_some_and(|word| {
            word.bytes().take_while(u8::is_ascii_digit).count() == 4
                || matches!(
                    word.trim_end_matches(['.', ',', ';', ':', ')']).as_bytes(),
                    [b'2', b'0', b'X', b'0'..=b'9']
                )
        })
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
    confirms_opening(reading, label, text, false)
}

fn confirms_opening(reading: &str, label: &str, text: &str, allow_split: bool) -> bool {
    let lines: Vec<_> = reading.lines().collect();
    let mut matches = lines
        .iter()
        .enumerate()
        .filter(|(i, line)| label_at(line) == Some(label) && !continuation(&lines, *i));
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
    if words.len() != RECOVERY_WORDS {
        return false;
    }
    if first_words(&lines, index, start, RECOVERY_WORDS) == words {
        return true;
    }
    // Never consume the next line's label or join two numbers. Require the
    // entire opening, including the one split word, on this printed line.
    if !allow_split {
        return false;
    }
    let pieces = first_words(&[line], 0, start, RECOVERY_WORDS + 1);
    if pieces.len() != RECOVERY_WORDS + 1 {
        return false;
    }
    words
        .iter()
        .zip(&pieces)
        .position(|(a, b)| a != b)
        .is_some_and(|i| {
            words[i].chars().all(char::is_alphabetic)
                && words[i].strip_prefix(&pieces[i]) == Some(pieces[i + 1].as_str())
                && words[i + 1..] == pieces[i + 2..]
        })
}

struct PageTail<'a, 'b, 'c> {
    reading: Option<&'a str>,
    deleted: bool,
    texts: &'b [&'a str],
    recovered: &'b [(usize, usize, &'a str)],
    pages_after: &'a [Page],
    recovered_after: &'b [Vec<(usize, usize, &'a str)>],
    occurrences: &'b HashMap<&'c str, Starts>,
}

impl<'a> PageTail<'a, '_, '_> {
    /// Require both margin numbers in reading order. One detached number
    /// alone could be a footnote, particularly after a gap in numbering.
    fn in_column(&self, i: usize) -> bool {
        let (line, _, label) = self.recovered[i];
        let Some(&(_, _, next)) = self.recovered.get(i + 1) else {
            return false;
        };
        let mut margin = self.texts[..line].iter().map(|s| s.trim());
        recovery_series(Some(label), next)
            && margin.any(|s| s == label)
            && margin.any(|s| s == next)
    }

    /// Two independently placed openings may share a line with the
    /// preceding series. Match the same position when splitting and anchoring.
    fn opening(
        &self,
        index: usize,
        start: usize,
        current: Option<&str>,
    ) -> Option<(usize, &'a str)> {
        self.recovered
            .iter()
            .enumerate()
            .find_map(|(i, &(line, at, label))| {
                (line == index
                    && at >= start
                    && (recovery_series(current, label)
                        || (at > 0
                            && !label.bytes().all(|b| b.is_ascii_digit())
                            && self.in_column(i))))
                .then_some((at, label))
            })
    }

    /// After a gap, require a numbered amendment, a deletion range or two
    /// independently placed openings with both numbers in the detached margin.
    fn starts_series(&self, index: usize, current: Option<&str>) -> bool {
        if self.texts[index].starts_with("# Amendments to AASB ") {
            return true;
        }
        let prior = &self.texts[..index];
        self.recovered
            .iter()
            .enumerate()
            .any(|(i, &(line, at, label))| {
                if line != index || recovery_series(current, label) {
                    return false;
                }
                if prior.iter().any(|s| omitted_before(s, label)) {
                    return true;
                }
                if at != 0 {
                    return false;
                }
                if label.bytes().all(|b| b.is_ascii_digit()) {
                    return amendment_instruction(self.texts[index]);
                }
                self.in_column(i)
            })
    }

    fn body_start(&self, index: usize) -> usize {
        let full = self.texts[index];
        if let Some(rest) = full
            .strip_prefix("... ")
            .or_else(|| full.strip_prefix("… "))
            && let Some(label) = label_at(rest)
            && self
                .reading
                .is_some_and(|page| confirms_start(page, label, rest))
        {
            return full.len() - rest.len();
        }
        if let [(first, _, _), .., (_, _, last)] = self.recovered
            && *first >= index
            && label_at(full) == Some(last)
            && let Some((_, body)) = plain_start(full).split_once(char::is_whitespace)
        {
            return full.len() - body.trim_start().len();
        }
        if let Some(tail) = after_omission(full)
            && let Some((_, at, label)) = self.recovered.iter().find(|(line, _, _)| *line == index)
            && *at == full.len() - tail.trim_start().len()
            && self.texts[..index].iter().any(|s| omitted_before(s, label))
        {
            return *at;
        }
        0
    }

    fn restored(
        &self,
        index: usize,
        start: usize,
        anchored: bool,
        cur: Option<&str>,
    ) -> Option<&'a str> {
        let (at, label) = self.opening(index, start, cur)?;
        (at == start).then_some(label).filter(|label| {
            !(at_page_foot(anchored, self.texts, index, start, label)
                && appears_later_in_series(self.pages_after, self.recovered_after, cur, label))
        })
    }

    fn split_at(&self, rest: &str, index: usize, start: usize, cur: Option<&str>) -> Option<usize> {
        // A quotation may jump to another label or return to the amendment.
        // A number immediately after a superscript can instead be a footnote.
        let quoted = self.deleted
            || self.texts[index].starts_with("… ")
            || self.texts[index].starts_with("... ");
        let excerpt = self
            .reading
            .filter(|_| quoted || rest.contains(".</u> "))
            .and_then(|page| {
                sentence_labels(rest).find_map(|(at, label, plain)| {
                    let next = &rest[at..];
                    let instruction = rest[..at].ends_with("</u> ")
                        && matches!(
                            next.split_whitespace().nth(1),
                            Some("Paragraph" | "Paragraphs" | "Footnote" | "Footnotes")
                        );
                    ((quoted && plain || instruction) && confirms_start(page, label, next))
                        .then_some(at)
                })
            });
        after_deleted_marker(rest)
            .or_else(|| {
                following(
                    rest,
                    cur?,
                    self.occurrences,
                    self.reading,
                    &self.texts[..=index],
                )
            })
            .into_iter()
            .chain(excerpt)
            .chain(
                self.opening(index, start + 1, cur)
                    .map(|(at, _)| at - start),
            )
            .min()
    }
}

/// Different amendments on a page can quote the same label. Use the
/// instruction number and the new opening together to distinguish them.
fn confirms_insertion(reading: &str, previous: &str, label: &str, text: &str) -> bool {
    if !previous.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let prefix = format!("{previous} Paragraph {label} is added ");
    let mut entries = reading
        .lines()
        .zip(reading.lines().skip(1))
        .filter(|(intro, _)| {
            intro.trim_start().starts_with(&prefix) && intro.trim_end().ends_with(" as follows:")
        });
    let Some((_, opening)) = entries.next() else {
        return false;
    };
    entries.next().is_none() && confirms_start(opening, label, text)
}

/// An underlined insertion may belong to an amendment instruction. Split it
/// out only in sequence or when the other reading confirms its opening.
fn printed_label<'a>(
    text: &'a str,
    previous: Option<&str>,
    reading: Option<&str>,
) -> Option<&'a str> {
    let label = label_at(text)?;
    (!before_underline(text).starts_with("<u>")
        || previous.is_some_and(|prev| follows(prev, label))
        || reading.is_some_and(|page| {
            confirms_opening(page, label, text, true)
                || previous.is_some_and(|prev| confirms_insertion(page, prev, label, text))
        }))
    .then_some(label)
}

/// A reference can end one page with a range dash and resume on the next.
fn continues_range(lines: &[Line<'_>], page: u32, text: &str, label: &str) -> bool {
    lines
        .iter()
        .rev()
        .find(|line| !line.skip && !line.text.trim().is_empty())
        .is_some_and(|prev| {
            let preceding = prev.text.trim_end().trim_end_matches("</u>").trim_end();
            prev.page.page.checked_add(1) == Some(page)
                && preceding
                    .strip_suffix('–')
                    .and_then(|s| s.split_whitespace().next_back())
                    .is_some_and(|from| same_series(from, label))
                && wrapped_reference(preceding, text)
        })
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
    let mut start = tail.body_start(index);
    loop {
        let rest = &full[start..];
        let restored = (!skip)
            .then(|| tail.restored(index, start, *anchored_here, recent[0]))
            .flatten();
        // Table rows can split on recovered labels, whilst a row's own label is at start == 0.
        let row = row_anchor(full, recent[0], tail.occurrences).filter(|_| !skip && start == 0);
        let printed = printed_label(rest, recent[0], tail.reading)
            .filter(|_| !skip && (start != 0 || !continuation(tail.texts, index)))
            .filter(|label| {
                *anchored_here || start != 0 || !continues_range(lines, page.page, rest, label)
            });
        if let Some(label) = printed.or(row).or(restored) {
            *recent = [Some(label), recent[0]];
            *anchored_here = true;
        }
        let split = (!skip)
            .then(|| tail.split_at(rest, index, start, recent[0]))
            .flatten();
        let end = split.map_or(full.len(), |split| full[..start + split].trim_end().len());
        let text = &full[start..end];
        let anchor = row.or_else(|| printed.and_then(|_| label_at(text)));
        lines.push(Line {
            page,
            number: index + 1,
            full,
            start,
            text,
            skip,
            anchor: anchor.or(restored),
            recovered: anchor.is_none() && restored.is_some(),
            amendment: tail.deleted
                || text.starts_with("<s>")
                || (start > 0 && anchor.is_some_and(|label| numbered_instruction(text, label)))
                || matches!(&full[..start], "... " | "… "),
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
        deleted: texts.iter().any(|s| {
            (s.contains("Deleted ") || s.contains("DELETED "))
                && deleted_heading(&plain_start(s).trim_end_matches('*').to_ascii_lowercase())
        }),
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
            || running_section(&texts, index, pages.get(page_idx + 1));
        if !skip && tail.starts_series(index, recent[0]) {
            *recent = [None, None];
        }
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

/// A complete omission has no continuation. The next page can put the
/// introduction to an appendix before its heading in extracted text.
fn complete_omission(label: &str, line: &str) -> bool {
    plain_start(line).strip_prefix(label).is_some_and(|body| {
        OMISSIONS.contains(
            &plain_start(body)
                .trim_end_matches("</u>")
                .trim_end_matches('*'),
        )
    })
}

/// Extraction can mark every row of an illustrative table as a heading. Keep
/// the rows only from repeated currency units through a printed total.
fn amount_table(
    previous: &[Line<'_>],
    rows: &[Line<'_>],
    reasons: &mut Vec<&'static str>,
) -> Option<usize> {
    let units = rows[0].text.strip_prefix("## CU ")?;
    if units.split(' ').any(|unit| unit != "CU") {
        return None;
    }
    let last = previous
        .iter()
        .rposition(|line| !line.skip && !line.text.trim().is_empty())?;
    let lead = previous[last].text;
    if !lead.trim_end_matches('*').ends_with(':') && !introduced_caption(&previous[..last], lead) {
        return None;
    }
    reasons.push("Currency columns follow the introduction. Check the rows and amounts in the printed table.");
    let mut has_data = false;
    for (i, line) in rows.iter().enumerate().skip(1) {
        if line.skip || line.page.page != rows[0].page.page {
            return None;
        }
        if line.text.is_empty() {
            continue;
        }
        let (label, amounts) = line.text.strip_prefix("## ")?.split_once(' ')?;
        let cells = amounts.trim_start_matches("<u>").trim_end_matches("</u>");
        if !cells.ends_with(|c: char| c.is_ascii_digit())
            || !cells
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b',' | b' '))
        {
            return None;
        }
        if label == "Total" {
            return has_data.then_some(i + 1);
        }
        has_data = true;
    }
    None
}

/// A deleted range can start above a table and finish in its first row.
fn starts_deleted_table(label: &str, lines: &[Line<'_>]) -> bool {
    let Some(first) = lines[0].text.strip_suffix('–') else {
        return false;
    };
    if !valid_label(first) || !follows(label, first) {
        return false;
    }
    let Some(row) = lines[1..].iter().find(|line| !line.text.trim().is_empty()) else {
        return false;
    };
    let Some((last, marker)) = row
        .text
        .strip_prefix('|')
        .and_then(|s| s.strip_suffix('|'))
        .and_then(|s| s.split_once('|'))
    else {
        return false;
    };
    row.page.page == lines[0].page.page
        && OMISSIONS.contains(&marker)
        && valid_label(last)
        && same_series(first, last)
        && parts(first) < parts(last)
}

fn candidate_end(
    lines: &[Line<'_>],
    label: &str,
    start: usize,
    next: Option<&(usize, &str)>,
    reasons: &mut Vec<&'static str>,
) -> usize {
    let mut end = next.map_or(lines.len(), |(index, _)| *index);
    if complete_omission(label, lines[start].text) {
        end = start + 1;
    }
    if !next.is_some_and(|(i, next_label)| !lines[*i].repeated && follows(label, next_label)) {
        reasons.push("No adjacent numbered paragraph confirms the ending.");
    }
    let section = |i: usize| {
        section_heading(&lines[start..i], &lines[i]) || starts_deleted_table(label, &lines[i..end])
    };
    let mut interior = start + 1..end;
    if let Some(index) = interior.find(|i| !lines[*i].skip && section(*i)) {
        if interior.any(|i| !lines[i].skip && !lines[i].text.trim().is_empty() && !section(i)) {
            reasons.push("A section heading interrupts text before the next paragraph anchor.");
        }
        end = index
            + amount_table(&lines[start..index], &lines[index..end], reasons).unwrap_or_default();
    }
    end
}

/// A complete sentence can introduce a diagram whose branches lose their layout.
fn introduction_warning(text: &str) -> Option<&'static str> {
    if text
        .trim_end_matches('*')
        .trim_end_matches("</u>")
        .ends_with(':')
    {
        return Some(
            "The passage ends with an introduction. Check the page for a list, table or diagram.",
        );
    }
    if !text.contains("flow") && !text.contains("diagram") {
        return None;
    }
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    [
        "following flowchart",
        "following flow chart",
        "following diagram",
        "diagram below",
    ]
    .iter()
    .any(|lead| words.contains(lead))
    .then_some(
        "This passage introduces a diagram. Check the printed layout before following a branch.",
    )
}

/// The candidate `lookup` reports and the text a paragraph search matches, which an
/// oversized candidate keeps although its output withholds it.
fn candidate(
    lines: &[Line<'_>],
    label: &str,
    start: usize,
    next: Option<&(usize, &str)>,
) -> (Value, String) {
    let mut reasons = Vec::new();
    let end = candidate_end(lines, label, start, next, &mut reasons);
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
    reasons.extend(introduction_warning(&search));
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

/// Amending standards print instructions between excerpts, sometimes on the
/// same page as the last clause of the preceding requirement.
fn amendment_instruction(text: &str) -> bool {
    let Some(rest) = text
        .strip_prefix("Paragraph ")
        .or_else(|| text.strip_prefix("Paragraphs "))
    else {
        return false;
    };
    let first = rest
        .split([' ', '(', ',', '–', '-'])
        .next()
        .unwrap_or_default();
    let sentence = rest.split(". ").next().unwrap_or_default();
    valid_label(first)
        && [" is ", " are "].iter().any(|verb| {
            sentence.split_once(verb).is_some_and(|(_, change)| {
                matches!(
                    change.split([' ', '.', ',']).next(),
                    Some("added" | "amended" | "deleted" | "replaced" | "renumbered")
                )
            })
        })
}

/// PDF typography sometimes promotes a wrapped sentence to a heading.
fn section_heading(previous: &[Line<'_>], line: &Line<'_>) -> bool {
    let text = line.text;
    let plain = plain_start(text)
        .trim_end_matches("</u>")
        .trim_end_matches('*');
    deleted_range(text).is_some()
        || (amendment_instruction(plain)
            && previous
                .iter()
                .rev()
                .find(|line| !line.skip && !line.text.trim().is_empty())
                .is_some_and(|line| {
                    line.text
                        .trim_end()
                        .ends_with(['.', '…', '>', '*', '|', ']'])
                }))
        || (previous[0].amendment && plain.starts_with("A footnote is added to "))
        || (line.anchor.is_none() && OMISSIONS.contains(&plain) && previous[0].recovered)
        || heading(text)
            && !plain.starts_with("(See paragraph")
            && !(line.anchor.is_none()
                && label_at(text).is_some()
                && previous
                    .iter()
                    .rev()
                    .find(|prev| !prev.text.trim().is_empty())
                    .is_some_and(|prev| wrapped_reference(prev.text, text)))
            && !introduced_caption(previous, text)
            && !(text.starts_with("##")
                && (plain.starts_with(char::is_lowercase)
                    || (plain.ends_with(['.', ',', ';'])
                        && (plain.starts_with("Paragraph ")
                            || plain.starts_with("Paragraphs ")
                            || previous
                                .iter()
                                .rev()
                                .take_while(|l| l.page.page == line.page.page)
                                .any(|l| !l.skip && !l.text.trim().is_empty())))))
}

fn span_reasons(selected: &[Line<'_>]) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    if selected[0].amendment {
        reasons.push("This passage is marked as an extract, an amendment or deleted text. Check the source before relying on it.");
    }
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
            && (line.full.trim_start().starts_with('|') || line.text.contains("<table"))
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
        // A fragment must describe one contiguous slice of the physical page.
        if chunk.last().is_some_and(|previous| {
            previous.page.page != line.page.page
                || line.start != 0
                || previous.start + previous.text.len() != previous.full.len()
        }) {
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
            ("39Z", "39AA"),
            ("39AA", "39AB"),
            ("AusCFAus136.1", "AusCFAus136.2"),
        ] {
            assert!(follows(a, b), "{a} -> {b}");
        }
        for (a, b) in [
            ("Aus25.1", "Aus25.9"),
            ("B19", "B21"),
            ("35", "35C"),
            ("35A", "35A"),
            ("44AA", "44BB"),
            ("39Z", "39AB"),
            ("B19", "BC20"),
        ] {
            assert!(!follows(a, b), "{a} -> {b}");
        }
    }

    #[test]
    fn compound_suffixes_are_searchable_and_bound_distinct_requirements() {
        let pages = [page(
            1,
            "C1A [Deleted by the AASB]\nC1AA First insertion.\nC1AB Second insertion.\nAusCFAus136.1 Local text.\nAusCFAus136.2 Next.",
        )];
        let spans = index(&pages, None);
        assert_eq!(spans.len(), 5);
        for (i, label) in ["C1A", "C1AA", "C1AB", "AusCFAus136.1", "AusCFAus136.2"]
            .iter()
            .enumerate()
        {
            assert_eq!(spans[i].label, *label);
            assert_eq!(lookup(&pages, label).unwrap()["candidate_count"], 1);
        }
        for bad in ["1AAA", "1Ab", "1A2", "AusCFAus", "AusCFAusX1", "CFAus136.1"] {
            assert!(!valid_label(bad));
        }
    }

    #[test]
    fn an_inserted_suffix_can_return_to_the_parent_series() {
        assert!(recovery_series(Some("C20BC"), "C20C"));
        assert!(recovery_series(Some("39Z"), "39AA"));
        assert!(!recovery_series(Some("C20BC"), "C20B"));
        assert!(!recovery_series(Some("C20BC"), "C20D"));
        assert!(!recovery_series(Some("C20B"), "C20A"));
        let pages = [page(
            1,
            "AusCFAus136.1 First. Aus136.2 [Deleted by the AASB] AusCFAus136.2 Local alternative.",
        )];
        let spans = index(&pages, None);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[1].text, "Aus136.2 [Deleted by the AASB]");
    }

    #[test]
    fn a_pair_of_notes_cannot_restart_the_amendment_sequence() {
        let note = "6 Paragraph SP1.5 is amended as follows:";
        for (mark, neighbour) in [
            ("⁶", "7 See the worked example for further detail."),
            ("", "7 See the worked example for further detail."),
            ("⁶", "7 Paragraph 14 is added for the new year."),
            ("<sup>6</sup>", "7 Paragraph 14 is added for the new year."),
            (
                "⁶.\nThis continues",
                "7 Paragraph 14 is added for the new year.",
            ),
            (
                "<sup>6</sup>.\nThis continues",
                "7 Paragraph 14 is added for the new year.",
            ),
        ] {
            let first = format!("IG3 The example stops here{mark}.");
            let pages = [page(1, &format!("{first} {note}"))];
            let reading = format!("{first}\n{note}\n{neighbour}");
            assert!(
                index(&pages, Some(&[reading]))
                    .iter()
                    .all(|s| s.label != "6")
            );
        }
    }

    #[test]
    fn a_later_or_longer_note_marker_does_not_hide_an_instruction() {
        for (earlier, later) in [("¹⁶", "⁶"), ("⁶⁰", "<sup>6</sup>"), ("", "⁶")] {
            let first = format!("IG3 The example stops here{earlier}.");
            let change = "6 Paragraph SP1.5 is amended as follows:";
            let clause = format!("SP1.5 A new requirement applies to this example{later}.");
            let last = "7 Paragraph 14 is added for the new year.";
            let text = format!("{first} {change} {clause}\n{last}");
            let reading = format!("{first}\n{change}\n{clause}\n{last}");
            let found = index(&[page(1, &text)], Some(&[reading]));
            assert_eq!(found[1].text, format!("{change} {clause}"));
        }
    }

    #[test]
    fn an_amendment_resumes_at_a_confirmed_number_and_keeps_its_quoted_clause() {
        let first = "IG3 The example stops here.";
        let change = "6 Paragraph SP1.5 is amended as follows:";
        let clause = "SP1.5 A new requirement applies to this example.";
        let later = "7 Paragraph 14 is added for the new year.";
        let text = format!("{first} {change} {clause}\n{later}");
        let pages = [page(1, &text)];
        let reading = format!("{first}\n{change}\n{clause}\n{later}");
        let found = index(&pages, Some(&[reading]));
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].text, first);
        assert_eq!(found[1].text, format!("{change} {clause}"));
        assert_eq!(found[1].candidate["needs_review"], true);
        assert_eq!(found[2].text, later);
        assert_eq!(index(&pages, None)[0].text, text.lines().next().unwrap());
        for lead in [
            "6 A heading is added above the following paragraph.",
            "6 The paragraph references in the chart are amended to read as follows:",
        ] {
            let pages = [page(1, &format!("{first} {lead}\n{later}"))];
            let reading = format!("{first}\n{lead}\n{later}");
            assert_eq!(index(&pages, Some(&[reading]))[0].text, first);
            let isolated = format!("{first}\n{lead}");
            assert!(index(&pages, Some(&[isolated]))[0].text.ends_with(lead));
        }
        for lead in [
            "6 Paragraph SP1.5 is relevant in these cases:",
            "6 In paragraph 7, footnote SP1.5 is amended as follows:",
            "IG6 Paragraph SP1.5 is added as follows:",
            "6 The paragraph references are unchanged. Other paragraphs are amended below.",
        ] {
            let text = format!("{first} {lead}\n{later}");
            let reading = format!("{first}\n{lead}\n{later}");
            assert!(
                index(&[page(1, &text)], Some(&[reading]))[0]
                    .text
                    .ends_with(lead)
            );
        }
        assert!(!numbered_instruction("Heading", "6"));
    }

    #[test]
    fn a_return_to_numbered_instructions_after_an_insertion_requires_confirmation() {
        let first = "AusCFAus18.1 An extract. <u>End of quotation.</u>";
        for (word, split) in [
            ("Paragraph", true),
            ("Paragraphs", true),
            ("Footnote", true),
            ("Footnotes", true),
            ("Another", false),
        ] {
            let next = format!("73 {word} apply here under the new rules.");
            let pages = [page(1, &format!("{first} {next}"))];
            assert_eq!(index(&pages, None).len(), 1);
            let spans = index(&pages, Some(&[next]));
            assert_eq!(spans.len(), if split { 2 } else { 1 });
        }
    }

    #[test]
    fn a_detached_pair_confirms_a_new_series_after_a_gap_in_numbering() {
        let a = "An independent opening starts after a gap.";
        let b = "The next opening keeps the printed position.";
        let reading = [String::new(), format!("BC67 {a}\nBC68 {b}")];
        for (column, count) in [("BC67\nBC68", 3), ("BC67", 1), ("BC68\nBC67", 1), ("", 1)] {
            let pages = [
                page(1, "BC22 Finished."),
                page(2, &format!("{column}\n{a}\n{b}")),
            ];
            let found = index(&pages, Some(&reading));
            assert_eq!(found.len(), count, "{column}");
            if count == 3 {
                assert_eq!(found[1].text, a);
                assert_eq!(found[2].text, b);
                assert_eq!(found[1].candidate["needs_review"], true);
            }
        }
    }

    #[test]
    fn a_last_note_without_a_rule_requires_the_whole_note_and_an_earlier_marker() {
        let body = "The report includes all known financial commitments.";
        let note = "Supplementary information covers all outstanding commitments.";
        let reading = [format!("Earlier.8\nBC98 {body}\n \n8 {note}")];
        for (marker, tail, keep) in [
            ("⁸", note, false),
            ("⁷", note, true),
            (
                "⁸",
                "Supplementary information covers all outstanding commitments elsewhere.",
                true,
            ),
        ] {
            let raw = format!("BC97 Earlier.{marker}\nBC98 {body}\n\n{tail}");
            let found = index(&[page(1, &raw)], Some(&reading));
            assert_eq!(found[1].text.contains(tail), keep);
        }
    }

    #[test]
    fn a_table_heading_requires_a_separate_line_and_its_printed_successor() {
        let body = "|BC94|The board considered its options.";
        let line = format!("{body} Later proposals||");
        let print =
            "BC94 The board considered its options.\nLater proposals\nBC95 The board decided.";
        assert_eq!(before_table_title(&line, print, "BC95"), Some(body));
        assert_eq!(before_table_title(&line, print, "BC96"), None);
        for ending in ["Later", "later proposals", "Later proposals."] {
            let row = format!("{body} {ending}||");
            assert!(before_table_title(&row, &format!("{ending}\nBC95 Later."), "BC95").is_none());
        }
        assert_eq!(
            before_table_title(&line, &format!("{print}\nLater proposals"), "BC95"),
            None
        );
        assert_eq!(
            before_table_title(&format!("{line}Note|"), print, "BC95"),
            None
        );
        let raw = format!("BC93 First.\n{line}\nBC95 The board decided.");
        let found = index(&[page(1, &raw)], Some(&[print.into()]));
        assert_eq!(found[1].text, body);
    }

    #[test]
    fn a_reordered_table_run_does_not_extend_the_preceding_paragraph() {
        let start = "The following terms are defined in paragraph 4 of";
        let moved = "AASB 127 *Separate Statements* and in";
        let reading = format!(
            "4 {start} AASB 127 Separate Statements and in\nAppendix A of another Standard.\n5 Later."
        );
        let raw = format!(
            "{moved}\n\n|{start}||\n|---|---|\n|Appendix A of another Standard.||\n5 Later."
        );
        let pages = [page(1, "3 Earlier."), page(2, &raw)];
        let found = index(&pages, Some(&[String::new(), reading]));
        assert_eq!(found[0].text, "3 Earlier.");
        assert_eq!(found[1].label, "4");
        assert!(found[1].text.starts_with(moved));
        assert_eq!(found[1].candidate["needs_review"], true);
        assert_eq!(
            table_start(
                &[
                    moved,
                    "|The following terms are defined in paragraph 4 of||"
                ],
                1,
                0,
                "The following terms are defined in paragraph 4 of something else."
            ),
            1
        );
    }

    #[test]
    fn an_inline_gap_in_lettered_amendments_needs_the_printed_opening() {
        let first = "39AI The first change takes effect now.";
        let second = "39AK A separate change applies to the next period.";
        let pages = [page(1, &format!("{first} {second}"))];
        for reading in [
            "",
            "39AK A different change applies here.",
            "39AK A separate change applies to the next period.\n39AK Duplicate.",
        ] {
            assert_eq!(index(&pages, Some(&[reading.into()])).len(), 1);
        }
        let found = index(&pages, Some(&[format!("{first}\n{second}")]));
        assert_eq!(found[0].text, first);
        assert_eq!(found[0].candidate["needs_review"], true);
        assert_eq!(found[1].text, second);
    }

    #[test]
    fn a_wrapped_date_keeps_its_year_with_the_previous_paragraph() {
        let pages = [
            page(
                1,
                "39AH This applies on or after\n**STANDARD** **AASB 1-compiled**",
            ),
            page(
                2,
                "1 January 2023. Earlier application is permitted. 39AI A new provision.",
            ),
        ];
        let found = index(&pages, None);
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0].text,
            "39AH This applies on or after\n1 January 2023. Earlier application is permitted."
        );
        assert_eq!(found[1].label, "39AI");
        assert_eq!(label_at("## 14 April 2005."), None);
        assert_eq!(label_at("1 July invoices close."), Some("1"));
        assert_eq!(label_at("31 May 20262."), Some("31"));
        assert_eq!(label_at("32 May 2026."), Some("32"));
        assert_eq!(label_at("31 January 20X2, Debit Cash"), None);
        assert_eq!(label_at("1 February 20X0"), None);
        assert_eq!(label_at("1 February 20X22 balances"), Some("1"));
        assert_eq!(label_at("31 May 20XX amounts"), Some("31"));
    }

    #[test]
    fn separately_underlined_numbers_still_need_a_confirmed_start() {
        let text = "<u>117A</u> <u>A separate provision applies here.</u>";
        assert_eq!(printed_label(text, Some("117"), None), Some("117A"));
        assert_eq!(printed_label(text, None, None), None);
        assert_eq!(label_at("<u>117AXY</u> Other words."), None);
        assert_eq!(label_at("117A</u> Other words."), None);
    }

    #[test]
    fn a_markdown_note_does_not_break_a_continuation() {
        assert!(reference_footnote("[^*]: A separate note."));
        assert!(reference_footnote("[^<u>4A</u>]: An added note."));
        assert!(reference_footnote("[^<s>2</s>]: A deleted note."));
        assert!(reference_footnote("[^<u><s>1</s></u>]: A changed note."));
        assert!(reference_footnote("[^<s><u>2</u></s>]: A changed note."));
        assert!(reference_footnote("[^†]: A separate note."));
        assert!(reference_footnote("[^‡]: A separate note."));
        let pages = [
            page(
                1,
                "5 The first condition is\n[^AusCF3]: A note. 6 Inside the note.",
            ),
            page(2, "met on this page.\n6 The next condition."),
        ];
        let found = index(&pages, None);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].text, "5 The first condition is\nmet on this page.");
        assert_eq!(found[0].candidate["reference_footnotes"][0]["line"], 2);
        for line in [
            "[^x]: Lowercase.",
            "[^<u>2]: Unclosed.",
            "[^1</s>]: Mismatched.",
            "[^1]: ",
            "[^2]:no space",
            "[^3] is a reference.",
        ] {
            assert!(!reference_footnote(line));
        }
    }

    #[test]
    fn a_printed_range_can_wrap_over_a_page() {
        let first = page(1, "BC10 Read paragraphs B12 and F20–\n## AASB 1 STANDARD");
        let pages = [first, page(2, "F27 require an explanation.\nBC11 Next.")];
        let found = index(&pages, None);
        assert_eq!(found.len(), 2);
        assert!(found[0].text.ends_with("F27 require an explanation."));
        for end in ["F20–</u>", "F20–  "] {
            let first = page(1, &format!("BC10 Read <u>paragraphs B12 and {end}"));
            let second = page(
                2,
                "## AASB 1 STANDARD\n\nF27 require an explanation.\nBC11 Next.",
            );
            let found = index(&[first, second], None);
            assert_eq!(found.len(), 2);
            assert!(found[0].text.ends_with("F27 require an explanation."));
        }
        for (before, after) in [
            ("B1 See paragraphs F20–", "G27 other words."),
            ("B1 See paragraphs F20–", "F27 This starts here."),
            ("B1 See trade items F20–", "F27 another matter."),
        ] {
            assert_eq!(index(&[page(1, before), page(2, after)], None).len(), 2);
        }
        assert!(wrapped_reference(
            "In paragraph",
            "5.7.5 (see paragraph 6.5.8)."
        ));
    }

    #[test]
    fn an_amendment_can_introduce_a_lower_number_at_the_page_foot() {
        for intro in [
            "5 Paragraphs 2, 9C and 9D are added as follows:",
            "5 Paragraphs 2 and 9C are added as follows:",
            "5 Paragraph 2 is added as follows:",
            "5 Paragraphs 2–9 are amended as follows:",
        ] {
            let lines = [intro, "", "2 This table applies."];
            assert!(!footnote_at([Some("5"), Some("4")], &lines, 2));
        }
        let lines = [
            "5 Paragraphs 20, 21 and 22 are added as follows:",
            "2 A note.",
        ];
        assert!(footnote_at([Some("5"), Some("4")], &lines, 1));
        assert!(!heading("# *(a) IFRS 9 applies to contracts that*"));
        assert!(!heading("# *(a) the first condition*"));
        assert!(!heading("# *(a) Cash is transferred.*"));
        assert!(!heading("# *(a) the first condition"));
        assert!(!heading("## (a) the first condition"));
    }

    #[test]
    fn running_compilation_details_identify_history_pages_only() {
        assert!(front_matter(&page(
            23,
            "|AASB 134-compiled||COMPILATION DETAILS|"
        )));
        assert!(front_matter(&page(
            68,
            "Aus4.1 Amended.\n## AASB 15-compiled 68 COMPILATION DETAILS"
        )));
        assert!(!front_matter(&page(
            2,
            "## COMPILATION DETAILS\n4 A substantive clause."
        )));
    }

    #[test]
    fn repeated_insertions_need_the_exact_numbered_instruction_and_opening() {
        let text = "<u>AusCF1 These entities must disclose their annual revenue.</u>";
        let intro = "46 Paragraph AusCF1 is added before paragraph 1 as follows:";
        let reading = format!(
            "AusCF1 Earlier entities:\n{intro}\nAusCF1 These entities must disclose their annual revenue."
        );
        assert_eq!(
            printed_label(text, Some("46"), Some(&reading)),
            Some("AusCF1")
        );
        for earlier in ["45", "BC46"] {
            assert_eq!(printed_label(text, Some(earlier), Some(&reading)), None);
        }
        for other in [
            reading.replace("annual", "monthly"),
            reading.replace("AusCF1 is", "AusCF10 is"),
            format!("{reading}\n{intro}\nAusCF1 Other."),
        ] {
            assert_eq!(printed_label(text, Some("46"), Some(&other)), None);
        }
    }

    #[test]
    fn underlined_amendments_allow_one_split_word_in_a_unique_reading() {
        let text = "<u>20A Items may be produced during installation.</u>";
        let printed =
            "20A Items may be produced dur ing installation.\nSee paragraph\n20A for the detail.";
        assert_eq!(printed_label(text, Some("17"), Some(printed)), Some("20A"));
        for other in [
            printed.replace("dur ing", "du ring X"),
            printed.replace("See paragraph", "Another heading"),
            printed.replace("dur ing", "dur\ning"),
        ] {
            assert_eq!(printed_label(text, Some("17"), Some(&other)), None);
        }
    }

    #[test]
    fn a_deleted_text_running_title_does_not_break_a_citation() {
        let pages = [
            page(
                1,
                "39P Follow the rules in *Accounting Policies, Changes in*\n## DELETED IFRS 1 TEXT\n## AASB 1-compiled",
            ),
            page(
                2,
                "*Accounting Estimates and Errors* when applying the change.\n39Q Later.",
            ),
        ];
        let found = index(&pages, None);
        assert_eq!(
            found[0].text,
            "39P Follow the rules in *Accounting Policies, Changes in*\n*Accounting Estimates and Errors* when applying the change."
        );
    }

    #[test]
    fn an_attached_word_requires_an_unambiguous_detached_margin_label() {
        let a = "Improvements to the guidance apply prospectively.";
        let b = "Earlier application is permitted for all entities.";
        let reading = [format!("39E{a}\n39F {b}")];
        let raw = format!("39E\n39F\n{a} {b}");
        let found = index(&[page(1, &raw)], Some(&reading));
        assert_eq!(found[0].label, "39E");
        assert_eq!(found[0].text, a);
        assert_eq!(found[0].candidate["needs_review"], true);
        assert!(joined_opening("39EIFRS", &["39E", "39EI"]).is_none());
        assert!(joined_opening("39EImprovements", &["39"]).is_none());
        assert!(joined_opening("39Eimprovements", &["39E"]).is_none());
    }

    #[test]
    fn a_detached_pair_can_resume_after_a_gap_within_a_line() {
        let a = "This amendment applies to the following reporting periods.";
        let b = "Another adjustment takes effect in the following year.";
        let earlier = "103R Earlier provisions continue to apply.";
        let reading = [format!("{earlier}\n108C {a}\n108D {b}")];
        for (column, count) in [("108C\n108D", 3), ("108C", 1), ("108D\n108C", 1), ("", 1)] {
            let raw = format!("{column}\n{earlier} {a} {b}");
            let spans = index(&[page(1, &raw)], Some(&reading));
            assert_eq!(spans.len(), count, "{column}");
            if count == 3 {
                assert_eq!(spans[0].text, earlier);
                assert_eq!(spans[1].label, "108C");
                assert_eq!(spans[1].text, a);
                assert_eq!(spans[2].text, b);
                assert_eq!(spans[1].candidate["needs_review"], true);
            }
        }
    }

    #[test]
    fn quoted_clauses_do_not_turn_a_later_amendment_into_a_note() {
        let start = "Paragraph AusC9A.1 is added to the appendix.";
        let text = format!(
            "{start}\n14 Next amendment.\nAusC34.1 First quotation.\nAusC34.2 Second quotation.\n15 Appendix E is added as set out below."
        );
        let pages = [page(1, "B121 Earlier."), page(2, &text)];
        let reading = [String::new(), format!("13 {text}")];
        let spans = index(&pages, Some(&reading));
        assert_eq!(spans[1].label, "13");
        assert_eq!(spans[1].text, start);
        assert_eq!(spans.last().unwrap().label, "15");
        assert!(footnote_at(
            [Some("B121"), None],
            &["Body.", "15 Appendix E is added."],
            1
        ));
    }

    #[test]
    fn an_instruction_after_two_extracts_can_introduce_the_next_page() {
        for intro in [
            "7 Paragraphs Aus1.2.1 and Aus1.3.1 are added. Other text is included for ease of reference:",
            "7 Paragraphs Aus1.2.1 and Aus1.3.1 are added. For ease of reference. Notes are omitted:",
        ] {
            let text = format!(
                "6 Paragraph 12 is amended.\nSP1.5 First quotation.\nAusSP1.5.1 Second quotation.\n{intro}\n## AASB 1 STANDARD"
            );
            let found = index(&[page(1, &text), page(2, "1.2 Another extract.")], None);
            assert_eq!(found[3].label, "7");
            assert_eq!(found[3].text, intro);
            assert!(footnote_at([Some("SP1.5"), None], &["Body.", intro], 1));
        }
    }

    #[test]
    fn separate_amendment_instructions_do_not_extend_a_requirement() {
        for notice in [
            "Paragraphs B21–B22, B24 and B28 are amended. New text is underlined.",
            "Paragraphs C1A–C1B and C6 and its subheading are added.",
            "Paragraph Aus1.2(a) is deleted, and the heading changes.",
            "Paragraph 2 is replaced.",
            "Paragraphs 8 and 9 are renumbered.",
        ] {
            let pages = [
                page(1, "B63A An inserted provision"),
                page(
                    2,
                    &format!("<u>continues here.</u>\n{notice}\n## Appendix C\nC1A Next."),
                ),
            ];
            let spans = index(&pages, None);
            assert_eq!(
                spans[0].text,
                "B63A An inserted provision\n<u>continues here.</u>"
            );
            assert_eq!(spans[0].candidate["needs_review"], true);
        }
        for body in [
            "Paragraph 12 is applied as follows.",
            "Paragraphs 3 and 4 are not amended.",
            "Paragraph headings are amended.",
            "Paragraph 4 is retained. Other requirements are amended.",
        ] {
            let pages = [page(1, &format!("3 A requirement.\n{body}\n4 Next."))];
            assert!(index(&pages, None)[0].text.ends_with(body));
        }
        let pages = [page(
            1,
            "3 This also applies when\nParagraph 2 is amended.\n4 Next.",
        )];
        assert!(index(&pages, None)[0].text.contains("Paragraph 2"));
    }

    #[test]
    fn a_repeal_ends_before_an_out_of_order_appendix_preface() {
        for marker in OMISSIONS {
            let first = format!("## Aus37.2 {marker}");
            let pages = [
                page(1, &first),
                page(
                    2,
                    "*This appendix is an integral part of a standard.*\n## Appendix A\nA1 Next.",
                ),
            ];
            let spans = index(&pages, None);
            assert_eq!(spans[0].text, first);
            assert_eq!(spans[0].candidate["needs_review"], true);
        }
        let pages = [page(
            1,
            "8 [Repealed] in part.\nThe rest still applies.\n9 Next.",
        )];
        assert!(
            index(&pages, None)[0]
                .text
                .contains("The rest still applies.")
        );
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
            "67 The requirement includes:\n## <u>(a) First condition</u>\n## <u>(b) Second condition.</u>\n68 Next requirement.",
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
    fn heading_markup_does_not_hide_an_underlined_number() {
        let pages = [page(
            1,
            "24 The first statement.\n## <u>25 The short statement.</u>\n26 The next statement.",
        )];
        let spans = index(&pages, None);
        assert_eq!(spans[0].text, "24 The first statement.");
        assert_eq!(spans[1].label, "25");
        assert_eq!(spans[1].text, "## <u>25 The short statement.</u>");
        assert_eq!(spans[2].label, "26");
        let pages = [page(
            1,
            "3.1.1 End.\n## <u>3.2 A new section with six or more words</u>\n\n### A subtitle\n3.2.1 Start.\n## <u>Rules in paragraphs16A–</u>\n\n## <u>16B or paragraphs 16C to 16D in a title</u>\n3.2.2 End.",
        )];
        let reading = ["3.2 A new section with six or more words\n3.2.1 Start.\n16B or paragraphs 16C to 16D in a title".to_owned()];
        let spans = index(&pages, Some(&reading));
        assert_eq!(
            spans.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(),
            ["3.1.1", "3.2.1", "3.2.2"]
        );
        assert_eq!(
            printed_label("## <u>3.1 Initial recognition</u>", None, None),
            None
        );
    }

    #[test]
    fn a_numbered_omission_is_a_paragraph_even_before_a_local_insertion() {
        for marker in OMISSIONS {
            let omitted = format!("## <u>25 {marker}</u>");
            for gap in ["", "Other content.\n"] {
                let pages = [page(
                    1,
                    &format!(
                        "24 Earlier.\n{omitted}\n{gap}25.1 A local replacement starts here.\n26 Later."
                    ),
                )];
                let spans = index(&pages, None);
                assert_eq!(spans[1].label, "25");
                assert_eq!(spans[1].text, omitted);
                assert_eq!(spans[2].label, "25.1");
            }
        }
    }

    #[test]
    fn a_numbered_clause_can_start_with_a_lowercase_identifier() {
        let pages = [page(
            1,
            "24 Earlier.\n## <u>25 iXBRL reports must include all declared periods.</u>\n26 Later.",
        )];
        let spans = index(&pages, None);
        assert_eq!(spans[1].label, "25");
        assert_eq!(
            spans[1].text,
            "## <u>25 iXBRL reports must include all declared periods.</u>"
        );
    }

    #[test]
    fn continued_sentences_survive_heading_markup_across_pages() {
        for (first, rest) in [
            (
                "53A A statement in its",
                "## <u>original form must include</u>\n## <u>the amounts shown.</u>",
            ),
            (
                "53A An arrangement",
                "### acting as an example continues here.",
            ),
            (
                "53A Apply the conditions.",
                "## Paragraph B42 provides further guidance.",
            ),
            (
                "53A The following terms apply:",
                "**(d) the final condition.**\n## An entity shall disclose all other items.",
            ),
        ] {
            let pages = [
                page(1, first),
                page(2, &format!("{rest}\n# Another section\n53B Next.")),
            ];
            let spans = index(&pages, None);
            assert_eq!(spans[0].text, format!("{first}\n{rest}"));
            assert_eq!(spans[0].candidate["needs_review"], true);
            assert_eq!(spans[1].label, "53B");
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
    fn recovery_reads_only_the_requested_normalised_words() {
        let lines = ["skip", "4 oﬃce‐fit e\u{301}", "１０ next term", "another"];
        assert_eq!(first_words(&lines, 1, 2, 4), ["office", "fit", "é", "10"]);
        assert!(first_words(&lines, 0, 0, 0).is_empty());
        assert_eq!(
            first_words(&["<u>Indi</u>vidual <u>clauses</u> continue."], 0, 0, 3),
            ["Individual", "clauses", "continue"]
        );
    }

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
            assert_eq!(following(&text, "2", &repeated, None, &[]), Some(8));
        }
        let opening = "B10 The first six words are identical.";
        let reading = format!("    {opening}");
        assert!(
            confirms_start(&reading, "B10", opening),
            "reader indentation"
        );
        assert_eq!(deleted_range("B10 Ordinary text."), None);
        assert_eq!(after_deleted_marker("B10 Ordinary text."), None);
        assert_eq!(following(opening, "B10", &repeated, None, &[]), None);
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
    fn headings_distinguish_blank_lines_from_wrapped_references() {
        for (text, expected) in [
            ("3 Applies.\n\nParagraph 4 is amended.", true),
            ("3 See paragraph\n\n## 4 of the Standard", false),
            ("3 Applies.\n\n## 4 Other provisions", true),
        ] {
            let pages = [page(1, text)];
            let mut lines = page_lines(&pages, None);
            let (last, prior) = lines.split_last_mut().unwrap();
            last.anchor = None;
            assert_eq!(section_heading(prior, last), expected, "{text}");
        }
        let pages = [page(1, "3 First."), page(2, "\n## Further rules.")];
        let mut lines = page_lines(&pages, None);
        let (last, prior) = lines.split_last_mut().unwrap();
        assert!(section_heading(prior, last));
    }

    #[test]
    fn an_editorial_footnote_needs_an_amendment_context() {
        let intro = "A footnote is added to explain the calculation.";
        let pages = [page(1, &format!("1 Body.\n{intro}\n2 Later."))];
        let mut lines = page_lines(&pages, None);
        assert!(!section_heading(&lines[..1], &lines[1]));
        lines[0].amendment = true;
        assert!(section_heading(&lines[..1], &lines[1]));
        assert!(!section_heading(&lines[..1], &lines[2]));
    }

    #[test]
    fn a_deleted_range_can_finish_in_the_first_table_row() {
        for (label, range, end) in [("3", "4–", "7A"), ("8C", "8D–", "8E")] {
            let first = format!("{label} End here.");
            let text = format!("{first}\n{range}\n\n|{end}|[Deleted by the AASB]|\n|---|---|");
            let result = index(&[page(1, &text)], None);
            assert_eq!(result[0].text, first);
            assert_eq!(result[0].candidate["needs_review"], true);
        }
        for extra in [
            "4–",
            "4–\n|7|New text|",
            "4–\n|7|[Deleted]|Note|",
            "4–\n|7|[Deleted]||",
            "4–\n|B7|[Deleted]|",
            "4–\n|3|[Deleted]|",
            "4–\n|7|[Deleted]",
            "4–\n|7|",
            "4–\nother text",
            "4–\n|x|[Deleted]|",
            "8–\n|9|[Deleted]|",
            "x–\n|7|[Deleted]|",
        ] {
            let text = format!("3 End here.\n{extra}");
            assert_eq!(index(&[page(1, &text)], None)[0].text, text);
        }
        for next in ["|4|[Deleted]|", "7 [Deleted]"] {
            let text = format!("3 End here.\n4–\n{next}");
            let entries = index(&[page(1, &text)], None);
            assert_eq!(entries[0].text, "3 End here.\n4–");
            assert_eq!(entries[1].text, next);
        }
        let pages = [page(1, "3 End here.\n4–"), page(2, "|7|[Deleted]|")];
        assert!(index(&pages, None)[0].text.ends_with("|7|[Deleted]|"));
    }

    #[test]
    fn table_cells_cannot_split_a_paragraph_at_a_deleted_range() {
        for table in [
            "| Cell. 2–3 [Deleted] 4 Next. |",
            "<table>Cell. 2–3 [Deleted] 4 Next.</table>",
        ] {
            assert_eq!(following(table, "1", &HashMap::new(), None, &[]), None);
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
            assert!(!running_section(&page, 1, None), "{title}");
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
                !running_section(&finished, 2, None),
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
    fn an_introduced_currency_table_stops_at_its_total_and_requires_review() {
        let first = "IE9 The figures are:\n\n*Carrying amounts*";
        let table = "## CU CU\n\n## A 300\n\n## B 900 1,000\n\n## Total <u>1,200 1,000</u>";
        let pages = [page(
            1,
            &format!("{first}\n\n{table}\n\n## Next example\nIE10 Later."),
        )];
        let result = index(&pages, None);
        assert_eq!(result[0].text, format!("{first}\n\n{table}"));
        assert_eq!(result[0].candidate["needs_review"], true);
        assert_eq!(result[1].text, "IE10 Later.");
        let plain = "IE9 The figures are:";
        let pages = [page(1, &format!("{plain}\n{table}\nIE10 Later."))];
        assert_eq!(index(&pages, None)[0].text, format!("{plain}\n{table}"));
        for extra in [
            "## CU CU\n## Assets 30",
            "## CU CU\n## Policy\n## Total 30 10",
            "## Example 20\n## Total 30 10",
            "## CU CU\n## Total return",
            "## CU Notes\n## A 20\n## Total 20",
            "## CU CU\n## Total 20",
            "## CU CU\n## A Note2\n## Total 20",
            "## CU CU\n## A 25,\n## Total 25",
        ] {
            let pages = [page(1, &format!("{first}\n{extra}\nIE10 Later."))];
            assert_eq!(index(&pages, None)[0].text, first);
        }
        let lead = "IE9 Unrelated sentence.";
        let pages = [page(1, &format!("{lead}\n{table}\nIE10 Later."))];
        assert_eq!(index(&pages, None)[0].text, lead);
        let pages = [
            page(1, &format!("{first}\n## CU CU\n## A 20")),
            page(2, "## Total 20\nIE10 Later."),
        ];
        let interrupted = index(&pages, None);
        assert_eq!(interrupted[0].text, first);
        assert_eq!(interrupted[0].candidate["needs_review"], true);
    }

    #[test]
    fn a_dangling_introduction_requires_review() {
        let pages = [page(
            1,
            "BC4 The following diagram shows the outcomes:\nBC5 Later.",
        )];
        let result = lookup(&pages, "BC4").unwrap();
        assert_eq!(result["status"], "needs_review");
        assert!(
            result["candidates"][0]["review_reasons"][0]
                .as_str()
                .unwrap()
                .contains("diagram")
        );
        let complete = [page(1, "BC4 The figures are:\n(a) five.\nBC5 Later.")];
        assert_eq!(lookup(&complete, "BC4").unwrap()["status"], "found");
    }

    #[test]
    fn diagram_branches_are_searchable_but_require_the_printed_layout() {
        for lead in [
            "The following flowchart",
            "The following\nflowchart",
            "The following flow\tchart",
            "The diagram  below",
            "The following flow chart",
            "The following diagram",
            "The diagram below",
        ] {
            let text = format!("BC4 {lead} shows the choices.\nApprove?\nYes No");
            let pages = [page(1, &format!("{text}\nBC5 Later."))];
            let result = index(&pages, None);
            assert_eq!(result[0].text, text);
            assert_eq!(result[0].candidate["needs_review"], true);
            assert!(
                result[0].candidate["review_reasons"][0]
                    .as_str()
                    .unwrap()
                    .contains("printed layout")
            );
        }
        let pages = [page(
            1,
            "BC4 The previous diagram shows both choices.\nBC5 Later.",
        )];
        assert_eq!(lookup(&pages, "BC4").unwrap()["status"], "found");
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
    fn a_label_after_a_reference_needs_a_matching_printed_start() {
        let start = "4 Café example. [Based on paragraph 8]";
        let next = "4A Another example with six words appears here.";
        let text = format!("{start} {next}");
        let pages = [page(1, &text)];
        let reading = [format!("{start}\n{next}")];
        let entries = index(&pages, Some(&reading));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].text, start);
        assert_eq!(entries[1].text, next);
        assert_eq!(index(&pages, None)[0].text, text);
        let off = [format!(
            "{start}\n4A A different example with six words here."
        )];
        assert_eq!(index(&pages, Some(&off))[0].text, text);
        let unrelated = [page(1, &format!("2 Example. [Reference] {next}"))];
        assert_eq!(index(&unrelated, Some(&reading)).len(), 1);
    }

    #[test]
    fn a_split_word_cannot_absorb_the_next_label_or_join_numbers() {
        let text = "28 Because reporting requirements apply from 2029 onward.";
        for printed in [
            "28 Because reporting requirements apply from 20\n29 A separate requirement.",
            "28 Because reporting requirements apply from 20 29 onward.",
        ] {
            let line = format!("27 Earlier. [Reference] {text}");
            assert_eq!(
                following(&line, "27", &HashMap::new(), Some(printed), &[]),
                None
            );
        }
    }

    #[test]
    fn a_split_word_must_match_at_the_printed_opening_after_a_reference() {
        let first = "27 Earlier statement. [Reference 1]";
        let second =
            "28 Because paragraph 12 requires comparative amounts, provide both. [Reference 2]";
        let third = "29 Present each item with equal prominence.";
        let text = format!("{first} {second} {third}");
        let pages = [page(1, &text)];
        let printed = second.replace("paragraph", "par agraph");
        let reading = [format!("{first}\n{printed}\n{third}")];
        assert!(!confirms_start(&reading[0], "28", second));
        let found = index(&pages, Some(&reading));
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].text, first);
        assert_eq!(found[1].text, second);
        assert_eq!(found[2].text, third);
        for other in [
            printed.replace("requires", "re quires"),
            printed.replace("par agraph", "par\nagraph"),
            printed.replace("Because", "Also Because"),
            printed.replace("par agraph", "par unrelated agraph"),
            printed.replace("12 requires", "12requires"),
            printed.replace("amounts", "amountsX"),
            format!("{printed}\n{printed}"),
        ] {
            let reading = [format!("{first}\n{other}\n{third}")];
            assert_eq!(index(&pages, Some(&reading))[0].text, text, "{other}");
        }
    }

    #[test]
    fn underlined_amendments_and_reference_headings_keep_their_boundaries() {
        let text = "1 Finished.\n<u>Timing (paragraph 1(a)) or</u> <u>scope (paragraph 1(b))</u>\n<u>1A New text.</u>\n2 Done. <u>Scope (paragraph 2(a))</u>\n<u>2A More.</u>";
        let pages = [page(1, text)];
        let reading = ["1 Finished.\nTiming (paragraph 1(a)) or\nscope (paragraph 1(b))\n1A New text.\n2 Done.\nScope (paragraph 2(a))\n2A More.".to_owned()];
        let entries = index(&pages, Some(&reading));
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].text, "1 Finished.");
        assert_eq!(entries[1].text, "<u>1A New text.</u>");
        assert_eq!(entries[2].text, "2 Done.");
        assert_eq!(entries[3].text, "<u>2A More.</u>");
        assert!(!marked_title("<u>in the table (paragraph 2)</u>"));
        assert!(!marked_title("<u>Amounts in the table</u>"));
        assert!(!marked_title("<u>See also (paragraph 2).</u>"));
    }

    #[test]
    fn wrapped_titles_need_balanced_emphasis_on_the_same_page() {
        for title in [
            "**Opening words**",
            "**Opening words",
            "Opening words**",
            "**A *closed* sentence.**",
            "**Title; and**\n**lower case**",
            "**Issue of A**\n**guide for readers",
            "**Issue of A**\nguide for readers**",
            "**Issue of A**\n**guide for readers.**",
        ] {
            let text = format!("BC1 Earlier.\n{title}\n# Part two");
            let plain = title.replace('*', "");
            let pages = [page(1, &text)];
            let mut lines = page_lines(&pages, None);
            let (last, prior) = lines.split_last_mut().unwrap();
            wrapped_heading(prior, last, &format!("{plain}\nPart two"));
            assert_eq!(prior[1].text, title.lines().next().unwrap());
            assert!(!prior.last().unwrap().skip);
        }
        let start = "BC1 Earlier.\n**Issue of *A Guide***";
        let pages = [page(1, start), page(2, "# Part two")];
        let mut lines = page_lines(&pages, None);
        let (last, prior) = lines.split_last_mut().unwrap();
        wrapped_heading(prior, last, "Issue of A Guide\nPart two");
        assert_eq!(prior[1].text, "**Issue of *A Guide***");
    }

    #[test]
    fn wrapped_titles_need_the_whole_heading_in_both_readings() {
        for title in [
            "**Issue of *A Guide***\n# <u>Part one</u>",
            "**Issue of A**\n\n**guide for readers**\n# Part one",
        ] {
            let text = format!("BC1 Finished.\n{title}\nBC2 Next.");
            let plain = title
                .replace(['*', '#'], "")
                .replace("<u>", "")
                .replace("</u>", "");
            let reading = [format!("BC1 Finished.\n{plain}\nBC2 Next.")];
            let entries = index(&[page(1, &text)], Some(&reading));
            assert_eq!(entries[0].text, "BC1 Finished.");
        }
        let text = "BC1 Finished. **A *Non-profit guide***\n# Part two\nBC2 Next.";
        let pages = [page(1, text)];
        let reading = ["BC1 Finished.\nA Non -profit guide\nPart two\nBC2 Next.".to_owned()];
        assert_eq!(index(&pages, Some(&reading))[0].text, "BC1 Finished.");
        let changed = ["BC1 Finished.\nA Non-profit guide\nDifferent words\nBC2 Next.".to_owned()];
        assert!(index(&pages, Some(&changed))[0].text.contains("guide"));
        let text = "1 Use this caption:\n**Example *Publication***\n# Part one\n2 Next.";
        let reading = ["1 Use this caption:\nExample Publication\nPart one\n2 Next.".to_owned()];
        assert!(
            index(&[page(1, text)], Some(&reading))[0]
                .text
                .contains("Publication")
        );
    }

    #[test]
    fn a_bold_sentence_can_continue_after_a_page_break() {
        let first = "**28 Complete.** **However, a half-yearly report includes the**";
        let pages = [
            page(1, first),
            page(2, "## remaining information.\n29 Next."),
        ];
        let reading = [
            "28 Complete.\nHowever, a half -yearly report includes the".to_owned(),
            "remaining information.\n29 Next.".to_owned(),
        ];
        let entries = index(&pages, Some(&reading));
        assert_eq!(
            entries[0].text,
            format!("{first}\n## remaining information.")
        );
    }

    #[test]
    fn a_lower_case_heading_tail_on_the_same_page_still_marks_a_break() {
        let title = "**A longer title about the effect of the first application of a rule on a reporting entity’s statements of financial**";
        let pages = [page(
            1,
            &format!("26 Finished.\n{title}\n**position**\n27 Next."),
        )];
        let reading = [pages[0].text.replace('*', "")];
        assert_eq!(index(&pages, Some(&reading))[0].text, "26 Finished.");
    }

    #[test]
    fn a_shared_opening_does_not_make_a_continuation_a_note() {
        let clause = "The entity shall recognise an asset under these conditions.";
        let note = "The entity shall recognise an asset only in this example.";
        let text = format!("8 Earlier.\n{clause}");
        let gap = " ".repeat(59);
        let reading = [format!("{text}\n{gap}\n1 {note}")];
        let found = index(&[page(1, &text)], Some(&reading));
        assert_eq!(found[0].text, text);
        let wrapped = [format!(
            "8 Earlier.\n{gap}\n1 The entity shall recognise an asset\nunder these conditions."
        )];
        assert_eq!(
            index(&[page(1, &text)], Some(&wrapped))[0].text,
            "8 Earlier."
        );
        let repeated = [format!("{text}\n{gap}\n1 {clause}")];
        assert_eq!(index(&[page(1, &text)], Some(&repeated))[0].text, text);
    }

    #[test]
    fn wrapped_headings_cannot_consume_their_own_anchor() {
        let start = "**BC1 Using *Example book* as a guide**";
        let continuation = "then apply the additional restrictions";
        let text = format!("{start}\n# {continuation}\nBC2 Later.");
        let reading = [format!(
            "BC1 Using Example book as a guide\n{continuation}\nBC2 Later."
        )];
        let found = index(&[page(1, &text)], Some(&reading));
        assert_eq!(found[0].label, "BC1");
        assert!(found[0].text.starts_with(start));
        assert!(
            found[0].candidate["fragments"]
                .as_array()
                .is_some_and(|parts| !parts.is_empty())
        );
    }

    #[test]
    fn every_omission_marker_can_separate_two_inline_paragraphs() {
        for marker in OMISSIONS.into_iter().chain(["[Deleted in this edition]"]) {
            let text = format!("1 Finished. 2 {marker} 3 Later.");
            let found = index(&[page(1, &text)], None);
            assert_eq!(found.len(), 3, "{marker}");
            assert_eq!(found[0].text, "1 Finished.");
            assert_eq!(found[1].text, format!("2 {marker}"));
            assert_eq!(found[2].text, "3 Later.");
            assert_eq!(table_label(&format!("|2|{marker}|")), Some(("2", true)));
        }
    }

    #[test]
    fn a_footnote_rule_needs_a_number_and_the_same_opening_at_the_page_foot() {
        let note = "A separate note has its own words.";
        let reading = [format!("8 Earlier.\n{}\n1 {note}", " ".repeat(59))];
        for end in [
            format!(" 1 {note}"),
            format!("\n1 {note}"),
            format!("\n{note}"),
        ] {
            let pages = [page(1, &format!("8 Earlier.{end}"))];
            let found = index(&pages, Some(&reading));
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].text, "8 Earlier.");
        }
        let text = format!("8 Earlier. 1 {note}");
        let pages = [page(1, &text)];
        for row in [
            format!("{}\n1 {note}", " ".repeat(31)),
            format!("{}\n1", " ".repeat(59)),
            format!("{}\n1 Short.", " ".repeat(59)),
            format!("{}\n1A {note}", " ".repeat(59)),
            format!("{}\n1 A different note has its own words.", " ".repeat(59)),
        ] {
            assert_eq!(index(&pages, Some(&[row]))[0].text, text);
        }
        let pages = [page(1, &format!("{text}\n9 Next."))];
        assert_eq!(index(&pages, Some(&reading))[0].text, text);
    }

    #[test]
    fn repeated_link_targets_are_ignored_only_when_the_url_is_already_printed() {
        let url = "https://example.org/entry";
        assert_eq!(
            note_words(&format!("A [{url}]({url}) and [{url}]({url}) link.")),
            note_words(&format!("A {url} and {url} link."))
        );
        assert_ne!(note_words(&format!("[Title]({url})")), note_words("Title"));
        assert_eq!(note_words("[word](word)"), "wordword");
    }

    #[test]
    fn incomplete_table_rows_and_duplicate_continuations_stay_intact() {
        let start = "BC8 The opening starts in the table";
        let rest = "with this longer continuation on the following line.";
        let notes = "1 These words describe the first note.\n2 These words describe the next note.";
        let reading = [format!("BC7 Prior.\nAnother\n{start}\n{rest}\n \n{notes}")];
        for cell in [
            format!("|{start}"),
            "|BC8 Short.|Another|".into(),
            format!("|{start}|Another|"),
        ] {
            let pages = [page(
                1,
                &format!("BC7 Prior.<sup>1</sup><sup>2</sup>\n{cell}\n{rest}\n{rest}\n{notes}"),
            )];
            let found = index(&pages, Some(&reading));
            assert!(found[0].text.contains(&cell));
            assert_eq!(found[0].text.matches(rest).count(), 2);
        }
    }

    #[test]
    fn diagram_labels_need_a_complete_sentence_and_adjacent_successor() {
        for (end, caption, next) in [
            ("", "X", "IE2"),
            (".", "X", "IE3"),
            (".", "X Y Z", "IE2"),
            (".", "Entity a", "IE2"),
        ] {
            let first = format!("IE1 First sentence{end}");
            let text = format!("{first}\n{caption}\n## Entities\n{next} Later.");
            let reader = [format!("{first}\n{next} Later.\nEntities\n{caption}")];
            assert!(
                index(&[page(1, &text)], Some(&reader))[0]
                    .text
                    .ends_with(caption)
            );
        }
        let pages = [page(1, "IE1 First.\nX\n## Entities")];
        let other = page(2, "Other.");
        for detached in 0..=3 {
            let mut lines = page_lines(&pages, None);
            if detached == 3 {
                lines[1].anchor = Some("X");
            } else {
                lines[detached].page = &other;
            }
            let (prior, rest) = lines.split_at_mut(2);
            trim_diagram_label(
                prior,
                &rest[0],
                "IE1 First.\nIE2 Later.\nEntities\nX",
                Some("IE2 Later."),
            );
            assert!(!prior[1].skip);
        }
    }

    #[test]
    fn diagram_labels_move_after_the_successor_in_the_independent_reading() {
        let first = "IE1 X owns an interest in Entity A and Entity B.";
        let next = "IE2 Further details.";
        for caption in ["X", "X Y", "Entity A"] {
            let text = format!("{first}\n\n{caption}\n\n## Entity A Entity B\n\n{next}");
            let pages = [page(1, &text)];
            let diagram = "X\nEntity A Entity B\nY\nEntity A";
            let reading = [format!("{first}\n \n{next}\n \n{diagram}")];
            assert_eq!(index(&pages, Some(&reading))[0].text, first);
            let split = [format!("{first}\n{next}\nX\nEntity A\n \nEntity B\nY")];
            assert_eq!(index(&pages, Some(&split))[0].text, first);
            for other in [
                format!("{first}\n{next}\nX\nEntity A\nCompany C\nEntity B\nY"),
                format!("{first}\n{caption}\n{next}\n{diagram}"),
                format!("{first}\n{next}\nUnrelated heading"),
                format!("{first}\n{next}\nEntity C reports A\nEntity D reports B"),
                format!("{first}\n{next}\nX Y are separate\nEntity A Entity B"),
                format!("{first}\nIE3 Further details.\n{diagram}"),
            ] {
                assert!(index(&pages, Some(&[other]))[0].text.ends_with(caption));
            }
        }
    }

    #[test]
    fn a_table_must_not_swallow_numbered_clauses_without_note_references() {
        let start = "BC8 The opening starts in the table";
        let rest = "with this longer continuation on the following line.";
        let clauses = "1 An entity shall recognise each qualifying asset.\n2 An entity shall disclose each recognised asset.";
        let reading = [format!(
            "BC7 Prior.\nAnother\n{start}\n{rest}\n \n{clauses}"
        )];
        for marks in ["", "<sup>1</sup>", "<sup>2</sup>"] {
            let text = format!(
                "BC7 Prior.{marks}\n|{start}|Another|\n{rest}\n{clauses}\n## BASIS FOR CONCLUSIONS"
            );
            let found = index(&[page(1, &text)], Some(&reading));
            assert!(found.iter().any(|p| p.label == "1"));
            assert!(found.iter().any(|p| p.label == "2"));
        }
    }

    #[test]
    fn a_table_cell_needs_six_words_and_no_existing_anchor() {
        let rest = "with enough words to confirm the continuation.";
        let notes = "Notes on tables and examples.";
        for (start, skip, anchor, restored) in [
            ("BC8 Five words open this", false, None, false),
            ("BC8 Six words open this sentence", true, None, false),
            (
                "BC8 Six words open this sentence",
                false,
                Some("BC7"),
                false,
            ),
            ("BC8 Six words open this sentence", false, None, true),
        ] {
            let text = format!(
                "BC7 Earlier.<sup>1</sup><sup>2</sup>\n|{start}|Heading|\n{rest}\n1 {notes} 2 More details.\n## BASIS FOR CONCLUSIONS"
            );
            let printed =
                format!("BC7 Earlier.\nHeading\n{start}\n{rest}\n \n1 {notes}\n2 More details.");
            let pages = [page(1, &text)];
            let mut lines = page_lines(&pages, None);
            lines[1].skip = skip;
            lines[1].anchor = anchor;
            restore_table_tail(&mut lines, &printed);
            assert_eq!(lines[1].anchor, if restored { Some("BC8") } else { anchor });
            assert_eq!(lines[1].text == start, restored);
        }
    }

    #[test]
    fn a_paragraph_can_start_in_the_last_table_cell_above_displaced_notes() {
        let start = "BC8 These illustrative terms belong to the final paragraph";
        let rest = "that continues below the table into the next page.";
        let note = "See the separate examples in the complete guide.";
        let other = "This row belongs to the preceding table.";
        for (early, late) in [
            (
                "2 3 Book 8",
                format!("1 {note} Notes on tables. Other examples."),
            ),
            (
                "",
                format!("1 {note} 2 Notes on tables. 3 Book 8 Other examples."),
            ),
        ] {
            let text = format!(
                "BC7 Earlier.<sup>1</sup><sup>2</sup><sup>3</sup>\n|{start}|Table heading|\n{early}\n{other}\n{rest}\n{late}\n## BASIS FOR CONCLUSIONS"
            );
            let printed = format!(
                "BC7 Earlier.\nTable heading\n{other}\n{start}\n{rest}\n \n1 {note}\n2 Notes on tables.\n3 Book 8 Other examples."
            );
            let pages = [page(1, &text), page(2, "BC9 Next.")];
            let found = index(&pages, Some(&[printed.clone(), "BC9 Next.".into()]));
            assert_eq!(found[1].label, "BC8");
            assert_eq!(found[1].text, format!("{start}\n{rest}"));
            assert_eq!(found[1].candidate["needs_review"], true);
            assert_eq!(found[1].candidate["fragments"][0]["start_column"], 2);
            assert_eq!(found[1].candidate["fragments"][1]["start_line"], 5);
            assert_eq!(found[2].label, "BC9");
            for missing in [
                other,
                rest,
                "Book 8",
                "Notes on tables.",
                "illustrative",
                "Table heading",
            ] {
                let reading = [printed.replace(missing, ""), "BC9 Next.".into()];
                let spans = index(&pages, Some(&reading));
                assert!(spans.iter().all(|p| p.label != "BC8"), "{missing}");
            }
        }
    }

    #[test]
    fn a_reversed_note_needs_a_unique_tail_outside_the_printed_body() {
        let title = "2015 The improved standard for annual statements";
        let tail = ", paragraph BC210-BC212";
        let gap = " ".repeat(59);
        let text = format!("BC8 Earlier.\n{tail}\n# BASIS FOR CONCLUSIONS\n*{title}*");
        let pages = [page(1, &text)];
        let printed = format!("BC8 Earlier.\n{gap}\n11 {title}{tail}");
        assert_eq!(
            index(&pages, Some(std::slice::from_ref(&printed)))[0].text,
            "BC8 Earlier."
        );
        let repeated = [format!("{tail}\n{printed}")];
        assert!(index(&pages, Some(&repeated))[0].text.contains(tail));
        let prefix_repeated = [format!("{title}\n{printed}")];
        assert!(index(&pages, Some(&prefix_repeated))[0].text.contains(tail));
        let duplicate = [page(1, &format!("BC8 Earlier.\n{tail}\n{tail}\n*{title}*"))];
        assert!(index(&duplicate, Some(&[printed]))[0].text.contains(tail));
    }

    #[test]
    fn a_sequence_of_footnotes_can_include_its_own_number_in_the_body() {
        let note = "The words in note 1 include a number.";
        let next = "Other words in the last note.";
        let gap = " ".repeat(59);
        let reading = [format!(
            "8 Earlier.\n{gap}\n1  {note}\n2  {next}\nAuthorised Version 8"
        )];
        for text in [
            format!("{note} {next}"),
            format!("1 {note} 2 {next}"),
            format!("{note}\n2 {next}"),
            format!("1 {note}\n2 {next}\n## Closing section"),
        ] {
            let pages = [page(1, &format!("8 Earlier.\n{text}"))];
            let found = index(&pages, Some(&reading));
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].text, "8 Earlier.");
        }
        let pages = [page(1, &format!("1 {note}\n2 {next}"))];
        assert!(index(&pages, Some(&reading)).is_empty());
        assert!(!ruled_note_matches(
            "4294967295",
            note,
            &["0 Other."],
            "partial"
        ));
        assert!(index(&[page(1, "# Section")], Some(&reading)).is_empty());
        let text = format!("8 Earlier. 1 {note}");
        let no_rule = [format!("8 Earlier.\n{gap}x\n1 {note}")];
        assert_eq!(index(&[page(1, &text)], Some(&no_rule))[0].text, text);
    }

    #[test]
    fn an_amended_sentence_may_end_before_an_italic_title() {
        let pages = [page(1, "B62A <u>Final words.</u> *Insurance*\nB63 Next.")];
        let reading = ["B62A Final words.\nInsurance\nB63 Next.".to_owned()];
        let found = index(&pages, Some(&reading));
        assert_eq!(found[0].text, "B62A <u>Final words.</u>");
        assert_eq!(found[1].text, "B63 Next.");
        assert!(!nested_title("<u>Start</u> **new sentence.**"));
        assert!(!nested_title("<u>Start</u> **new line"));
        assert!(!nested_title("<u>start</u> **new line**"));
        assert!(!nested_title("<u>Start</u> **New line**"));
    }

    #[test]
    fn consecutive_underlined_insertions_can_share_a_line() {
        let text = "<u>7A Earlier.</u> <u>7B Later.</u>\n8 Next.";
        let reading = ["7A Earlier.\n7B Later.\n8 Next.".to_owned()];
        let pages = [page(1, &format!("7 Original.\n{text}"))];
        let entries = index(&pages, Some(&reading));
        assert_eq!(entries[1].text, "<u>7A Earlier.</u>");
        assert_eq!(entries[2].text, "<u>7B Later.</u>");
    }

    #[test]
    fn a_moved_margin_label_needs_the_same_next_sentence() {
        let next = "BC7 The next six words start this sentence.";
        let title = "**Opening *A new guide***";
        let pages = [page(1, &format!("BC6 Earlier.\n{title}\n{next}"))];
        let reading = [
            "BC6 Earlier.\nOpening A new guide\nThe next six words start this sentence. BC7"
                .to_owned(),
        ];
        assert_eq!(index(&pages, Some(&reading))[0].text, "BC6 Earlier.");
        assert!(!printed_successor(
            "A reference at the very end of BC7",
            next
        ));
        assert!(!printed_successor("An unrelated endingBC7", next));
        assert!(!printed_successor("A short example BC7", "BC7 Short."));
        assert_eq!(label_at("# <u>5.5 Scope</u>"), None);
    }

    #[test]
    fn a_new_amended_standard_can_restart_a_detached_series() {
        let pages = [page(
            1,
            "Aus5.1 Previous.\n# Amendments to AASB 9999\n# Scope\nThe next six words start this sentence.\n4 Another example.",
        )];
        let reading = ["Aus5.1 Previous.\nAmendments to AASB 9999\nScope\n3 The next six words start this sentence.\n4 Another example.".to_owned()];
        let entries = index(&pages, Some(&reading));
        assert_eq!(entries[1].label, "3");
        assert_eq!(entries[1].text, "The next six words start this sentence.");
        assert!(entries[1].candidate["needs_review"].as_bool().unwrap());
    }

    #[test]
    fn mixed_titles_need_the_printed_successor() {
        for (marked, text) in [
            (
                "<u>Amended title</u> **with another line**",
                "Amended title\nwith another line",
            ),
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
    fn quoted_sentence_endings_and_deleted_international_text_remain_boundaries() {
        let lines = ["The source says “First.” A second passage begins here."];
        let starts = paragraph_starts(&lines);
        assert_eq!(starts.len(), 2);
        assert_eq!(&lines[0][starts[1].1..], "A second passage begins here.");
        assert!(deleted_heading("aasb 1 deleted ifrs 1 text"));
        assert!(!deleted_heading("aasb 1 original text"));
    }

    #[test]
    fn shared_openings_separate_at_a_change_in_the_underlined_text() {
        let common =
            "An entity that first applies the new requirements in the current reporting period";
        let first = format!(
            "{common} before adopting the standard shall apply the old provisions to all eligible assets."
        );
        let next = format!(
            "{common} after adopting the standard shall apply the new provisions to all eligible assets."
        );
        let marked = |s: &str| {
            format!(
                "<u>{}</u>",
                s.replace("the standard", "the</u> <u>standard")
            )
        };
        let raw = format!(
            "<u>7.2.37</u>\n<u>7.2.38</u>\n{}\n{}",
            marked(&first),
            marked(&next)
        );
        let reading = [format!("7.2.37 {first}\n7.2.38 {next}")];
        let spans = index(&[page(1, &raw)], Some(&reading));
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].text, marked(&first));
        assert_eq!(spans[1].text, marked(&next));
    }

    #[test]
    fn a_detached_underlined_number_starts_at_its_original_tag() {
        let body = "An entity shall disclose its material accounting policies.";
        let raw = format!("<u>27G</u>\n27F Prior requirement. <u>{body}</u>\n27H Next.");
        let spans = index(
            &[page(1, &raw)],
            Some(&[format!("27F Prior requirement.\n27G {body}\n27H Next.")]),
        );
        assert_eq!(spans[0].text, "27F Prior requirement.");
        assert_eq!(spans[1].label, "27G");
        assert_eq!(spans[1].text, format!("<u>{body}</u>"));
    }

    #[test]
    fn only_a_unique_longer_opening_breaks_a_tie() {
        let common = "This fabricated example includes enough repeated words for both paragraphs to begin with the same wording";
        let a = format!("{common} before they give the first set of distinct details.");
        let b = format!("{common} before they give the second set of distinct details.");
        let texts = [a.as_str(), b.as_str()];
        let starts = paragraph_starts(&texts);
        assert_eq!(unique_opening(&texts, &starts, &[&b], 0, 0), Some((1, 0)));
        let split = b.replace("paragraphs", "para graphs");
        assert_eq!(
            unique_opening(&texts, &starts, &[&split], 0, 0),
            Some((1, 0))
        );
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
    fn a_split_word_cannot_break_an_otherwise_identical_tie() {
        for repeats in [0, 1, 3, 6] {
            let shared = "Shared words appear before the account calculation ".repeat(repeats)
                + "reviewed under the";
            let a = format!("{shared} Ultra sound final condition applies.");
            let b = format!("{shared} Ultrasound final condition applies.");
            let lines = [a.as_str(), b.as_str()];
            let starts = paragraph_starts(&lines);
            for reading in lines {
                assert_eq!(unique_opening(&lines, &starts, &[reading], 0, 0), None);
            }
        }
    }

    #[test]
    fn a_short_match_cannot_authorise_a_different_split_opening() {
        let a = "A fabricated finan cial statement contains unrelated instructions for the next reporting period.";
        let b = "A fabricated financial statement contains specific disclosures for the following reporting period.";
        let reader = "B1 A fabricated finan cial statement contains specific disclosures for the following reporting period.";
        let lines = [a, b];
        assert_eq!(
            unique_opening(&lines, &paragraph_starts(&lines), &[reader], 0, 2),
            None
        );
        let marked = ["B1", a, b];
        assert_eq!(
            unique_opening(&marked, &paragraph_starts(&marked), &[reader], 0, 2),
            Some((2, 0))
        );
    }

    #[test]
    fn detached_labels_can_share_the_first_twenty_seven_words() {
        let common = "Shared text before the opening citation ".repeat(4) + "refers to section";
        let ending = " after the printed date".repeat(6);
        let a = format!("{common} 7{ending}.");
        let b = format!("{common} 19{ending}.");
        let lines = ["C4B", "C4C", &a, &b];
        let starts = paragraph_starts(&lines);
        let reading = [format!("C4B {a}"), format!("C4C {b}")];
        let text = [reading[0].as_str(), reading[1].as_str()];
        assert_eq!(unique_opening(&lines, &starts, &text, 0, 3), Some((2, 0)));
        assert_eq!(unique_opening(&lines, &starts, &text, 1, 3), Some((3, 0)));
        let split = format!("C4C {}", b.replacen("opening", "open ing", 1));
        assert_eq!(
            unique_opening(&lines, &starts, &[&split], 0, 3),
            Some((3, 0))
        );
        let no_label = ["C4B", "C4D", &a, &b];
        assert_eq!(unique_opening(&no_label, &starts, &[&split], 0, 3), None);
        let same = ["C4B", "C4C", &a, &a];
        assert_eq!(
            unique_opening(&same, &paragraph_starts(&same), &text, 0, 3),
            None
        );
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
    fn wrapped_citations_keep_their_numbers_in_the_body() {
        assert!(!wrapped_reference("See paragraph", "17"));
        for (first, second) in [
            ("For guidance see paragraph", "7.2.6 of this Standard."),
            ("See paragraphs 7.2.3–", "## 7.2.6 of this Standard."),
            ("**Paragraphs 7.2.3 and**", "**7.2.6 apply here.**"),
            ("Refer to paragraph NZ", "7.2.6 in the other guidance."),
        ] {
            let raw = format!("7.2.5 {first}\n\n{second}\n7.2.6 Separate body.");
            let spans = index(&[page(1, &raw)], None);
            assert_eq!(spans.len(), 2, "{raw}");
            assert!(spans[0].text.ends_with(second), "{}", spans[0].text);
            assert_eq!(spans[1].text, "7.2.6 Separate body.");
        }
        for previous in [
            "",
            "An amount of 10–",
            "The paragraph.",
            "The preceding year",
        ] {
            assert!(!wrapped_reference(previous, "7.2.6 of this Standard."));
        }
        assert!(!wrapped_reference(
            "See paragraph",
            "7.2.6 The new requirement."
        ));
    }

    #[test]
    fn a_wrapped_reference_cannot_hide_a_real_number_on_the_same_page() {
        let pages = [page(
            1,
            "19.16 Earlier paragraph.\n## Disclosure\nThe entity provides a full account here.\n19.18 Information under paragraphs 19.12 or\n19.17 can be useful.",
        )];
        let readings = ["19.16 Earlier paragraph.\n19.17 The entity provides a full account here.\n19.18 Information under paragraphs 19.12 or\n19.17 can be useful.".into()];
        let items = index(&pages, Some(&readings));
        assert_eq!(items[1].label, "19.17");
        assert_eq!(items[1].text, "The entity provides a full account here.");
        assert_eq!(items.len(), 3);
        assert!(not_text(&["<u>6</u>"], 0, &[(1, 0, "6.1")]));
        assert!(!not_text(&["<u>6</u>"], 0, &[(1, 0, "6.2")]));
    }

    #[test]
    fn omission_points_require_independent_evidence_and_retain_the_printed_column() {
        for prefix in ["... ", "… "] {
            let raw = format!(
                "{prefix}<u>C1A A fabricated amendment applies to all registered entities.</u>"
            );
            let pages = [page(1, &raw)];
            assert!(index(&pages, None).is_empty());
            let reading = ["C1A A fabricated amendment applies to all registered entities.".into()];
            let found = index(&pages, Some(&reading));
            assert_eq!(found[0].label, "C1A");
            assert_eq!(found[0].candidate["needs_review"], true);
            assert_eq!(
                found[0].candidate["fragments"][0]["start_column"],
                prefix.chars().count() + 1
            );
        }
    }

    #[test]
    fn deleted_extracts_split_only_at_confirmed_openings_and_require_review() {
        let pages = [page(
            1,
            "30 An amendment.\n… 129 This quotation contains an amended requirement. 31 The following amendment adds a separate disclosure.\n32 Later.",
        )];
        let reading = ["129 This quotation contains an amended requirement.\n31 The following amendment adds a separate disclosure.".into()];
        let spans = index(&pages, Some(&reading));
        assert_eq!(spans[2].label, "31");
        let page_with_note = page(
            1,
            "## Deleted IFRS 1 text\n44G Earlier requirement.¹ 1 The note describes an editorial correction.",
        );
        let note =
            ["44G Earlier requirement.\n1 The note describes an editorial correction.".into()];
        assert_eq!(index(&[page_with_note], Some(&note)).len(), 1);
        let raw = "## Deleted IFRS 2 text\n2 First extract. 7 A fabricated provision applies to all entities. 10 Another illustration ends here.";
        let pages = [page(1, raw)];
        assert_eq!(index(&pages, None).len(), 1);
        let reading =
            ["2 First extract.\n7 A fabricated provision applies to all entities.".into()];
        let found = index(&pages, Some(&reading));
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].text, "2 First extract.");
        assert!(found.iter().all(|p| {
            p.candidate["needs_review"] == true
                && p.candidate["review_reasons"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|reason| reason.as_str().unwrap().contains("deleted text"))
        }));
        let pages = [page(
            1,
            "4 Earlier text.\n<s>5</s> Struck provision.\n6 Later text.",
        )];
        let found = index(&pages, None);
        assert_eq!(found[1].label, "5");
        assert_eq!(found[1].text, "<s>5</s> Struck provision.");
        assert_eq!(found[1].candidate["needs_review"], true);
        assert!(label_at("**CO2 equivalent**").is_none());
        assert!(label_at("CU35 and CU40 are payable.").is_none());
    }

    #[test]
    fn an_incomplete_column_or_short_note_keeps_the_apparent_marker() {
        for (first, tail, note) in [
            (
                "1\tReference.",
                "A provision can continue on another page.",
                "Some long words about a separate reference.",
            ),
            (
                "1 Reference.",
                "# A heading can cover an entire line",
                "Some long words about a separate reference.",
            ),
            (
                "1 Reference.",
                "A provision can continue on another page.",
                "Short reference.",
            ),
        ] {
            let pages = [page(1, &format!("{first}\n{tail}"))];
            let mut lines = lines_with(&pages, &HashMap::new(), &[vec![(1, 0, "2")]], None);
            assert_eq!(lines[0].anchor, Some("1"));
            assert!(lines[1].recovered);
            trim_displaced_note(&mut lines, &format!("Earlier.\n1 {note}"));
            assert_eq!(lines[0].anchor, Some("1"));
            assert!(!lines[0].skip);
            assert_eq!(lines[1].text, tail);
        }
    }

    #[test]
    fn a_note_split_between_the_margin_and_the_page_foot_needs_every_word() {
        let body = "A provision that continues on the following page";
        let note = "These words are part of a separate";
        let raw = format!("BC1\n1 note.\n{body}\n\n{note}");
        for (ending, count) in [("note.", 1), ("requirement.", 2)] {
            let reading = [format!(
                "BC1 {body}\n1 {note} {ending}\nAuthorised Version F123"
            )];
            let spans = index(&[page(1, &raw)], Some(&reading));
            assert_eq!(spans.len(), count);
            if count == 1 {
                assert_eq!(spans[0].text, body);
            }
        }
        let raw = format!("BC1\n1 ED 111\n\n{body}<sup>1</sup>. *Title of a separate note.*");
        let reading = [format!("BC1 {body}\n1 ED 111 Title of a separate note.")];
        let spans = index(&[page(1, &raw)], Some(&reading));
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].text, format!("{body}<sup>1</sup>."));
    }

    #[test]
    fn an_unruled_note_ignores_skipped_lines_and_keeps_a_different_link() {
        let lead = "7 The passage ends in the";
        let note = "18 These six words complete the note.";
        let pages = [page(1, &format!("{lead} {note}\n## A title\nSkipped text"))];
        let mut lines = page_lines(&pages, None);
        lines[2].skip = true;
        trim_unruled_note(&mut lines, note);
        assert_eq!(lines[0].text, lead);

        let title = "The complete guide to a fabricated transaction";
        for (domain, remove) in [("example.org", true), ("example.com", false)] {
            let text = format!("7 Earlier.\n*{title}*\nPublisher, [https://example.org]");
            let pages = [page(1, &text)];
            let mut lines = page_lines(&pages, None);
            trim_unruled_note(&mut lines, &format!("8 Publisher {title} https://{domain}"));
            assert_eq!((lines[1].skip, lines[2].skip), (remove, remove));
        }
    }

    #[test]
    fn footnote_numbers_and_body_lengths_have_independent_limits() {
        for (number, body, removed) in [
            ("18", "These six words complete the note.", true),
            ("123", "These six words complete the note.", false),
            ("18", "These five words stay here.", false),
        ] {
            let text = format!("7 The passage ends in the {number} {body}");
            let pages = [page(1, &text)];
            let mut lines = page_lines(&pages, None);
            trim_unruled_note(
                &mut lines,
                &format!("{number} {body}\n## AASB 99-compiled STANDARD"),
            );
            assert_eq!(
                lines[0].text,
                if removed {
                    "7 The passage ends in the"
                } else {
                    &text
                }
            );
        }
    }

    #[test]
    fn a_note_without_a_rule_needs_an_independent_number_and_matching_words() {
        for (extracted, reading, expected) in [
            (
                "7 A sentence ending in the 3 The chart illustrates a single fictional transaction.",
                "7 A sentence ending in the\n3 The chart illustrates a single fictional transaction.",
                "7 A sentence ending in the",
            ),
            (
                "7 A sentence ending in the\n*Illustrative schedule of fabricated assets and liabilities*",
                "7 A sentence ending in the\n3Illustrative schedule of fabricated assets and liabilities",
                "7 A sentence ending in the",
            ),
            (
                "7 Earlier.\n*A guide to the illustrative amounts in a fabricated transaction*, published in July\nPublisher name, [https://example.org]",
                "7 Earlier.\n8 Publisher name, A guide to the illustrative amounts in a fabricated transaction, published in July",
                "7 Earlier.",
            ),
            (
                "7 Applies after 1 July 2026 to every reporting entity.",
                "7 Applies after\n1 July 2026 to every reporting entity.",
                "7 Applies after 1 July 2026 to every reporting entity.",
            ),
        ] {
            let found = index(&[page(1, extracted)], Some(&[reading.into()]));
            assert_eq!(found[0].text, expected);
        }
    }

    #[test]
    fn a_detached_number_after_a_deletion_keeps_the_marker_separate() {
        let pages = [page(
            1,
            "D9\nD9A D9B\nThe first disclosure includes the following words. [Deleted] The last disclosure concerns a fabricated annual report.\nD10 Other.",
        )];
        let readings = ["D9 The first disclosure includes the following words.\nD9A [Deleted]\nD9B The last disclosure concerns a fabricated annual report.\nD10 Other.".into()];
        let found = index(&pages, Some(&readings));
        assert_eq!(
            found
                .iter()
                .map(|item| item.label.as_str())
                .collect::<Vec<_>>(),
            ["D9", "D9A", "D9B", "D10"]
        );
        assert_eq!(found[1].label, "D9A");
        assert_eq!(found[1].text, "[Deleted]");
        assert_eq!(
            found[2].text,
            "The last disclosure concerns a fabricated annual report."
        );
    }

    #[test]
    fn only_a_printed_margin_number_allows_a_word_split_in_the_other_reading() {
        let raw = "A fabricated financial statement contains specific disclosures.";
        let reading =
            ["BC1 A fabricated finan cial statement contains specific disclosures.".into()];
        assert!(index(&[page(1, raw)], Some(&reading)).is_empty());
        let text = format!("BC1\n{raw}\n[Not included]\nBC3 Other.");
        let found = index(&[page(1, &text)], Some(&reading));
        assert_eq!(found[0].label, "BC1");
        assert_eq!(found[0].text, raw);
    }

    #[test]
    fn detached_omissions_distinguish_ranges_from_single_numbers() {
        let pages = [page(
            1,
            "24 Earlier paragraph.\n## Heading\n25– 30 31\n45– 48 49\n[Not included] The first stated disclosure has six words.\n[Not included] The next disclosure applies to all claimants. Another disclosure describes any remaining financial uncertainty. [Not included] A final disclosure addresses the reporting period.\n51 52\n53 Next paragraph.",
        )];
        let readings = ["24 Earlier paragraph.\n25–\n30 [Not included]\n31 The first stated disclosure has six words.\n45–\n48 [Not included]\n49 The next disclosure applies to all claimants.\n50 Another disclosure describes any remaining financial uncertainty.\n51 [Not included]\n52 A final disclosure addresses the reporting period.\n53 Next paragraph.".into()];
        let spans = index(&pages, Some(&readings));
        let labels: Vec<_> = spans.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["24", "31", "49", "50", "51", "52", "53"]);
        assert_eq!(spans[1].text, "The first stated disclosure has six words.");
        assert_eq!(spans[4].text, "[Not included]");
        assert!(!omitted_before("54– 59 63", "60"));
        assert!(!omitted_before("54– 50", "51"));
    }

    #[test]
    fn a_joined_label_can_precede_the_previous_pages_conclusion() {
        let pages = [
            page(
                1,
                "B1 Costs are measured at the\n## STANDARD\n## AASB 11-compiled",
            ),
            page(
                2,
                "B2\nB3 end of the first reporting period (see paragraph 7.) An entity uses the remaining amount first. An entity expenses each subsequent change separately.",
            ),
        ];
        let readings = ["B1 Costs are measured at the".into(), "end of the first reporting period (see paragraph 7.)\nB2 An entity uses the remaining amount first.\nB3 An entity expenses each subsequent change separately.".into()];
        let found = recovered(&pages, &readings, "B1");
        let continuation = &found["candidates"][0]["fragments"][1];
        assert_eq!(continuation["start_column"], 4);
        assert_eq!(
            continuation["text"],
            "end of the first reporting period (see paragraph 7.)"
        );
        let lines: Vec<_> = pages[1].text.lines().collect();
        assert!(
            displaced_column(&lines, &readings[1].lines().skip(1).collect::<Vec<_>>()).is_none()
        );
    }

    #[test]
    fn a_running_section_between_successive_clauses_keeps_both() {
        let pages = [
            page(
                1,
                "8 The entity shall:\n(a) measure the asset.\n## STANDARD\n## AASB 12-compiled",
            ),
            page(2, "(b) disclose the basis.\n9 Subsequent changes."),
        ];
        let spans = index(&pages, None);
        let body = &spans[0].candidate["fragments"];
        assert_eq!(body[1]["text"], "(b) disclose the basis.");
        assert!(!continues_list("(a) One.", Some(&page(2, "(c) Three."))));
    }

    #[test]
    fn two_consecutive_numbers_can_share_a_detached_line() {
        let pages = [page(
            1,
            "D17\nD18 D19\nD20\nThe entity lists its current financial commitments. The next disclosure explains any material changes. The remaining information includes the reporting date. This requirement applies to every reporting period.",
        )];
        let readings = ["D17 The entity lists its current financial commitments.\nD18 The next disclosure explains any material changes.\nD19 The remaining information includes the reporting date.\nD20 This requirement applies to every reporting period.".into()];
        let spans = index(&pages, Some(&readings));
        let labels: Vec<_> = spans.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["D17", "D18", "D19", "D20"]);
    }

    #[test]
    fn partial_lines_keep_a_contiguous_source_range_for_each_fragment() {
        let pages = [page(1, "α first\ná second\nthird tail\nfourth")];
        let mut lines = lines_with(&pages, &HashMap::new(), &[Vec::new()], None);
        lines[1].start = "á ".len();
        lines[1].text = "second";
        lines[2].text = "third";
        let parts = fragments(&lines);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0]["text"], "α first");
        assert_eq!(parts[1]["text"], "second\nthird");
        assert_eq!(parts[1]["start_column"], 3);
        assert_eq!(parts[1]["end_column"], 5);
        assert_eq!(parts[2]["text"], "fourth");
    }

    #[test]
    fn a_numbered_heading_can_share_the_margin_with_a_bold_displaced_label() {
        let a = "First text begins on a separate line.";
        let b = "Another provision starts below the title.";
        let lead = "remaining words that complete the preceding page.";
        let raw = format!("7.1.1 **8**\n**8.1** {lead}\n\n{a}\n# New section\n{b}");
        let prior = "7.1 The following provision includes the";
        let reading = [
            prior.into(),
            format!("{lead}\n7.1.1 {a}\n8 New section\n8.1 {b}"),
        ];
        let spans = index(&[page(1, prior), page(2, &raw)], Some(&reading));
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].text, format!("{prior}\n{lead}"));
        let continuation = &spans[0].candidate["fragments"][1];
        assert_eq!(continuation["start_line"], 2);
        assert_eq!(continuation["start_column"], 9);
        assert_eq!(continuation["text"], lead);
        let duplicate = format!("{}\n8 New section", reading[1]);
        assert!(
            displaced_column(
                &raw.lines().collect::<Vec<_>>(),
                &duplicate.lines().collect::<Vec<_>>()
            )
            .is_none()
        );
        let spans = &spans[1..];
        assert_eq!(
            (spans[0].label.as_str(), spans[0].text.as_str()),
            ("7.1.1", a)
        );
        assert_eq!(
            (spans[1].label.as_str(), spans[1].text.as_str()),
            ("8.1", b)
        );
        assert!(
            spans
                .iter()
                .all(|entry| entry.candidate["needs_review"] == true)
        );
    }

    #[test]
    fn a_framework_insertion_can_share_its_parent_number_in_a_column() {
        let a = "The original test applies to commercial entities.";
        let b = "The local insertion applies to other entities.";
        let raw =
            format!("17.6.4 AusCF17.6.4\n17.6.5\n\n{a}\n{b}\nThe next rule applies to everyone.");
        let reading = [format!(
            "17.6.4 {a}\nAusCF17.6.4 {b}\n17.6.5 The next rule applies to everyone."
        )];
        let spans = index(&[page(1, &raw)], Some(&reading));
        let labels: Vec<_> = spans.iter().map(|span| span.label.as_str()).collect();
        assert_eq!(labels, ["17.6.4", "AusCF17.6.4", "17.6.5"]);
        assert_eq!(spans[1].text, b);
    }

    #[test]
    fn a_column_ending_on_the_first_body_moves_as_a_unit() {
        let pages = [page(
            1,
            "4.1\n## 4.2\n4.3 An entity with a disputed claim discloses its estimate. An entity holds a different amount under appeal.\nAny remaining difference goes to the reserve.",
        )];
        let reading = "4.1 An entity with a disputed claim discloses its estimate.\n4.2 An entity holds a different amount under appeal.\n4.3 Any remaining differ ence goes to the reserve.";
        let first = recovered(&pages, &[reading.into()], "4.1");
        let start = &first["candidates"][0];
        assert_eq!(start["review_reasons"][0], LOST);
        assert_eq!(start["fragments"][0]["start_column"], 5);
        assert_eq!(
            start["fragments"][0]["text"],
            "An entity with a disputed claim discloses its estimate."
        );
        let last = recovered(&pages, &[reading.into()], "4.3");
        assert_eq!(
            last["candidates"][0]["fragments"][0]["text"],
            "Any remaining difference goes to the reserve."
        );
        let lines: Vec<_> = pages[0].text.lines().collect();
        for changed in [
            reading.replace("4.2 ", "4.3 "),
            reading.replace("4.2 ", "5.2 "),
            reading.replace("disputed", "settled"),
            reading.replace(
                "Any remaining differ ence goes to the reserve.",
                "Any remaining.",
            ),
            format!("{reading}\n4.3 Another heading."),
        ] {
            assert_eq!(
                displaced_column(&lines, &changed.lines().collect::<Vec<_>>()),
                None
            );
        }
    }

    #[test]
    fn a_column_can_include_a_local_insertion_and_adjacent_deleted_bodies() {
        let pages = [page(
            1,
            "7.1 Aus7.1.1\n7.2\n7.3 The first case applies in every jurisdiction.\nThe added case applies to domestic contracts only. [Deleted by the AASB – see paragraph Aus1.5] [Deleted by the AASB – see paragraph Aus1.4]",
        )];
        let reading = ["7.1 The first case applies in every jurisdiction.\nAus7.1.1 The added case applies to domestic contracts only.\n7.2 [Deleted by the AASB – see paragraph Aus1.5]\n7.3 [Deleted by the AASB – see paragraph Aus1.4]".into()];
        let found: Vec<_> = index(&pages, Some(&reading))
            .into_iter()
            .map(|p| p.label)
            .collect();
        assert_eq!(found, ["7.1", "Aus7.1.1", "7.2", "7.3"]);
        let last = recovered(&pages, &reading, "7.3");
        assert_eq!(
            last["candidates"][0]["fragments"][0]["text"],
            "[Deleted by the AASB – see paragraph Aus1.4]"
        );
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
        let cited = "3 A clause. [See paragraph 8] 4 The next paragraph begins with this sentence.";
        let printed =
            "3 A clause. [See paragraph 8]\n4 The next paragraph begins with this sentence.";
        assert_eq!(
            following(cited, "3", &HashMap::new(), Some(printed), &[]),
            cited.find("4 The")
        );
        let text = "AusCF1   [Deleted]    AusCF2 Next.";
        let tail = PageTail {
            reading: None,
            deleted: false,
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
        assert_eq!(
            following("Plain text.", "1", &HashMap::new(), None, &[]),
            None
        );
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
        assert_eq!(labels, ["2", "Aus2.1", "3", "4", "5"]);
        assert_eq!(recovered(&pages, &readings, "1")["status"], "not_found");
        assert_eq!(recovered(&pages, &readings, "4")["status"], "found");
    }
}
