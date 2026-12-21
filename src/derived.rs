//! Facts the build derives from the snapshot's own sources: paragraph citations in page
//! text, reporting tiers stated in catalogue titles and the period text of each version.
//! Anything a source does not state stays empty.
use crate::Page;
use serde_json::{Value, json};

/// One paragraph cited as `paragraph LABEL of AASB N` in a page's text.
#[derive(Debug, PartialEq)]
pub(crate) struct Citation {
    pub pdf_page: u32,
    pub line: usize,
    pub standard: String,
    pub label: String,
}

/// Strips markup and trailing punctuation from one word.
fn clean(word: &str) -> &str {
    word.trim_matches(['*', '_'])
        .trim_end_matches([',', ';', ':', '.', ')', ']', '*', '_'])
}

/// A parenthesised subparagraph tail such as `(c)` or `(ii)` after `clean` stripped `)`.
fn subparagraph(word: &str) -> bool {
    word.strip_prefix('(').is_some_and(|rest| {
        (1..=3).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_lowercase())
    })
}

/// `AASB N` when `words` start with it; N is digits or `S` and digits.
fn standard(words: &[(usize, &str)]) -> Option<String> {
    let [(_, of), (_, aasb), (_, number), ..] = words else {
        return None;
    };
    let number = clean(number);
    let digits = number.strip_prefix('S').unwrap_or(number);
    (clean(of) == "of"
        && clean(aasb) == "AASB"
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit()))
    .then(|| format!("AASB {number}"))
}

/// The labels listed from the start of `words`, and how many words they use. A range cites
/// its endpoints only; a lettered subparagraph such as `35(a)` or `35(a)–(c)` cites its parent.
fn labels<'a>(words: &[(usize, &'a str)]) -> (Vec<&'a str>, usize) {
    let mut labels = Vec::new();
    let mut used = 0;
    for (_, word) in words {
        let word = clean(word);
        if matches!(word, "and" | "or" | "to") || (!labels.is_empty() && subparagraph(word)) {
            used += 1;
            continue;
        }
        let parts: Vec<&str> = word
            .split(['–', '-'])
            .enumerate()
            .filter(|(index, part)| *index == 0 || !subparagraph(part))
            .map(|(_, part)| part.split('(').next().unwrap_or_default())
            .collect();
        if !parts
            .iter()
            .all(|part| crate::paragraphs::valid_label(part))
        {
            break;
        }
        labels.extend(parts);
        used += 1;
    }
    (labels, used)
}

/// Every `paragraph(s) LABEL[, LABEL and LABEL] of AASB N` in the pages' text.
pub(crate) fn citations(pages: &[Page]) -> Vec<Citation> {
    let mut found = Vec::new();
    for page in pages {
        let words: Vec<(usize, &str)> = page
            .text
            .lines()
            .enumerate()
            .flat_map(|(index, line)| line.split_whitespace().map(move |w| (index + 1, w)))
            .collect();
        for (start, (line, word)) in words.iter().enumerate() {
            let word = clean(word)
                .trim_start_matches(['(', '['])
                .to_ascii_lowercase();
            if !matches!(word.as_str(), "paragraph" | "paragraphs") {
                continue;
            }
            let (listed, used) = labels(&words[start + 1..]);
            let Some(standard) = standard(&words[start + 1 + used..]) else {
                continue;
            };
            found.extend(listed.into_iter().map(|label| Citation {
                pdf_page: page.page,
                line: *line,
                standard: standard.clone(),
                label: label.to_owned(),
            }));
        }
    }
    found
}

fn names(metadata: &[Value]) -> impl Iterator<Item = &str> {
    metadata
        .iter()
        .flat_map(|row| [&row["standard"], &row["title"]])
        .filter_map(Value::as_str)
}

/// What kind of document cites: from its catalogue rows only.
pub(crate) fn kind(metadata: &[Value]) -> &'static str {
    let named = |test: &dyn Fn(&str) -> bool| names(metadata).any(test);
    if named(&|name| {
        name.strip_prefix("AASB ")
            .unwrap_or(name)
            .starts_with("Interpretation")
    }) {
        "interpretation"
    } else if named(&|name| name.contains("Agenda Decision")) {
        "agenda_decision"
    } else if metadata.iter().any(|row| row["standard"].is_string()) {
        "standard"
    } else if named(&|name| name.contains("Amendments")) {
        "amending_standard"
    } else {
        "other"
    }
}

/// The tier a title states: `Tier N Entities` or a closing `Tier N Disclosures`.
fn stated_tier(title: &str) -> Option<u64> {
    let (_, rest) = title.split_once("Tier ")?;
    let (number, rest) = rest.split_once(' ')?;
    let tier = number.parse().ok()?;
    (rest.starts_with("Entities") || rest.trim_end() == "Disclosures").then_some(tier)
}

/// The reporting tier a document's catalogue title states, with that title; else null.
pub(crate) fn reporting_tier(catalogue: &Value, metadata: &[Value]) -> Value {
    let standards: Vec<&str> = metadata
        .iter()
        .filter_map(|row| row["standard"].as_str())
        .collect();
    let listed = catalogue["listings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| {
            row["standard"]
                .as_str()
                .is_some_and(|s| standards.contains(&s))
        })
        .filter_map(|row| row["title"].as_str());
    let own = metadata.iter().filter_map(|row| row["title"].as_str());
    let tiers: Vec<(u64, &str)> = listed
        .chain(own)
        .filter_map(|title| Some((stated_tier(title)?, title)))
        .collect();
    match tiers.first() {
        Some((tier, title)) if tiers.iter().all(|(other, _)| other == tier) => {
            json!({"tier":tier,"basis":title})
        }
        _ => json!({"tier":null,"basis":null}),
    }
}

pub(crate) const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Number of calendar days in `month` (1..=12) of `year`.
pub(crate) fn days_in_month(year: u32, month: usize) -> u32 {
    match month {
        2 if year.is_multiple_of(400) || (year.is_multiple_of(4) && !year.is_multiple_of(100)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The ISO date written as `1 January 2027` straight after `marker`.
fn date_after(text: &str, marker: &str) -> Option<String> {
    let (_, rest) = text.split_once(marker)?;
    let mut words = rest.split_whitespace();
    let day: u32 = words.next()?.parse().ok()?;
    let name = words.next()?;
    let month = MONTHS.iter().position(|m| *m == name)? + 1;
    let year: u32 = clean(words.next()?).parse().ok()?;
    ((1000..=9999).contains(&year) && (1..=days_in_month(year, month)).contains(&day))
        .then(|| format!("{year:04}-{month:02}-{day:02}"))
}

/// The period bounds one catalogue text states, as ISO dates. `complete` is false when the
/// text names a date in a way not read here.
#[derive(Clone, Default, PartialEq)]
struct Periods {
    from: Option<String>,
    before: Option<String>,
    ends_before: Option<String>,
    ends_from: Option<String>,
    complete: bool,
}

/// Reads the mandatory periods; an early-application sentence is optional and not read.
fn periods(text: &str) -> Periods {
    let text = ["Early application", "Earlier application"]
        .iter()
        .fold(text, |text, marker| {
            text.split(marker).next().unwrap_or_default()
        });
    // 'but before' bounds whichever clause it follows: period beginnings or period ends.
    let ends_clause = text.find("but before ").is_some_and(|at| {
        text[..at].rfind("end on or after ") > text[..at].rfind("beginning on or after ")
    });
    let but_before = date_after(text, "but before ");
    let (but_before, ends_but_before) = if ends_clause {
        (None, but_before)
    } else {
        (but_before, None)
    };
    let found = Periods {
        from: date_after(text, "beginning on or after "),
        before: but_before.or_else(|| date_after(text, "beginning before ")),
        ends_before: ends_but_before.or_else(|| date_after(text, "end before ")),
        ends_from: date_after(text, "end on or after "),
        complete: false,
    };
    let read = [
        &found.from,
        &found.before,
        &found.ends_before,
        &found.ends_from,
    ]
    .iter()
    .filter(|date| date.is_some())
    .count();
    let stated = text
        .split_whitespace()
        .filter(|word| MONTHS.contains(&clean(word)))
        .count();
    Periods {
        complete: read == stated,
        ..found
    }
}

/// One text's status on `day`, or `None` when the text is not fully read.
fn status(periods: &Periods, day: &str) -> Option<&'static str> {
    let passed = |date: &Option<String>| date.as_deref().is_some_and(|d| d <= day);
    if !periods.complete {
        None
    } else if periods.from.as_deref().is_some_and(|f| f > day) {
        Some("not_yet_effective")
    } else if passed(&periods.before) || passed(&periods.ends_before) {
        Some("superseded")
    } else {
        periods.from.is_some().then_some("current")
    }
}

/// Whether `day` is a valid calendar ISO date `YYYY-MM-DD`.
pub(crate) fn valid_iso_date(day: &str) -> bool {
    let b = day.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || ![0, 1, 2, 3, 5, 6, 8, 9]
            .into_iter()
            .all(|i| b[i].is_ascii_digit())
    {
        return false;
    }
    let digit = |i: usize| u32::from(b[i] - b'0');
    let year = digit(0) * 1000 + digit(1) * 100 + digit(2) * 10 + digit(3);
    let month = (digit(5) * 10 + digit(6)) as usize;
    let date = digit(8) * 10 + digit(9);
    (1000..=9999).contains(&year)
        && (1..=12).contains(&month)
        && (1..=days_in_month(year, month)).contains(&date)
}

/// Whether `validity` establishes that the document is superseded at `as_at`:
/// `Some(true)` for `superseded`, `Some(false)` for `current` or
/// `not_yet_effective`, and `None` when the source is silent or unread.
pub(crate) fn superseded_flag(validity: &Value) -> Option<bool> {
    validity["status"]
        .as_str()
        .map(|status| status == "superseded")
}

/// The periods a document's catalogue rows state, and its status at `as_at`:
/// `not_yet_effective` before its first period may begin, `superseded` once
/// no period beginning on that date is covered, else `current`. The status needs every row
/// fully read and agreeing; the dates need every row to state the same periods. `superseded_by` is filled once every document is
/// known.
pub(crate) fn validity_at(as_at: Option<&str>, metadata: &[Value]) -> Value {
    let texts: Vec<&str> = metadata
        .iter()
        .filter_map(|row| row["applies_to_periods_text"].as_str())
        .collect();
    let stated: Vec<Periods> = texts.iter().map(|text| periods(text)).collect();
    let agreed = stated
        .first()
        .filter(|first| stated.iter().all(|p| p == *first))
        .cloned()
        .unwrap_or_default();
    let statuses: Vec<_> = stated
        .iter()
        .map(|p| as_at.and_then(|day| status(p, day)))
        .collect();
    let status = statuses
        .first()
        .filter(|first| statuses.iter().all(|s| s == *first))
        .copied()
        .flatten();
    json!({"status":status,"as_at":as_at,"applies_from":agreed.from,
        "applies_before":agreed.before,"periods_ending_before":agreed.ends_before,
        "periods_ending_on_or_after":agreed.ends_from,"superseded_by":[],"source_text":texts})
}

/// The periods a document's catalogue rows state, and its status at the catalogue's
/// retrieval date.
pub(crate) fn validity(catalogue: &Value, metadata: &[Value]) -> Value {
    validity_at(catalogue["retrieved_date"].as_str(), metadata)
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

    fn cited(text: &str) -> Vec<(String, String)> {
        citations(&[page(1, text)])
            .into_iter()
            .map(|c| (c.standard, c.label))
            .collect()
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(s, l)| ((*s).to_owned(), (*l).to_owned()))
            .collect()
    }

    #[test]
    fn citations_name_a_standard_and_each_listed_label() {
        assert_eq!(
            cited("as required by paragraph 26 of AASB 16."),
            pairs(&[("AASB 16", "26")])
        );
        assert_eq!(
            cited("paragraphs 26, 27 and Aus27.1 of\n**AASB 16** Leases"),
            pairs(&[("AASB 16", "26"), ("AASB 16", "27"), ("AASB 16", "Aus27.1")])
        );
        // A range cites its endpoints only; a subparagraph cites its parent.
        assert_eq!(
            cited("paragraphs B19–B21 of AASB 3 and paragraph 35(a) of AASB S2,"),
            pairs(&[("AASB 3", "B19"), ("AASB 3", "B21"), ("AASB S2", "35")])
        );
        assert_eq!(
            cited("Paragraph 9 of AASB 10 is amended."),
            pairs(&[("AASB 10", "9")])
        );
        assert!(cited("paragraph 26 of this Standard").is_empty());
        assert!(cited("paragraph 5 and Appendix B of AASB 3").is_empty());
        assert!(cited("paragraphs of AASB 16").is_empty());
        let found = citations(&[
            page(1, "Intro.\n"),
            page(2, "x\nsee paragraph 9 of AASB 10"),
        ]);
        assert_eq!((found[0].pdf_page, found[0].line), (2, 2));
    }

    #[test]
    fn kinds_come_from_catalogue_rows() {
        assert_eq!(kind(&[json!({"standard":"AASB 16"})]), "standard");
        assert_eq!(
            kind(&[json!({"title":"AASB 2026-1 Amendments to Australian Accounting Standards"})]),
            "amending_standard"
        );
        assert_eq!(
            kind(&[json!({"standard":"AASB Interpretation 12"})]),
            "interpretation"
        );
        assert_eq!(
            kind(&[json!({"title":"Agenda Decision: Fabricated topic"})]),
            "agenda_decision"
        );
        assert_eq!(kind(&[]), "other");
    }

    fn catalogue() -> Value {
        json!({"retrieved_date":"2026-10-15","listings":[
            {"standard":"AASB 1060","title":"General Purpose Financial Statements – Simplified Disclosures for For-Profit and Not-for-Profit Tier 2 Entities"},
            {"standard":"AASB 1061","title":"General Purpose Financial Statements – Not-for-Profit Private Sector Tier 3 Entities"},
            {"standard":"AASB 16","title":"Leases"}]})
    }

    #[test]
    fn tiers_are_read_from_titles_and_otherwise_left_empty() {
        let tier = |row: Value| reporting_tier(&catalogue(), &[row])["tier"].clone();
        assert_eq!(tier(json!({"standard":"AASB 1060"})), 2);
        assert_eq!(tier(json!({"standard":"AASB 1061"})), 3);
        assert_eq!(
            tier(
                json!({"title":"AASB 2024-1 Amendments – Supplier Finance Arrangements: Tier 2 Disclosures"})
            ),
            2
        );
        assert_eq!(tier(json!({"standard":"AASB 16"})), Value::Null);
        assert_eq!(
            tier(
                json!({"title":"AASB 2021-6 Amendments – Disclosure of Accounting Policies: Tier 2 and Other Australian Accounting Standards"})
            ),
            Value::Null
        );
        assert_eq!(
            reporting_tier(&catalogue(), &[json!({"standard":"AASB 1060"})])["basis"],
            "General Purpose Financial Statements – Simplified Disclosures for For-Profit and Not-for-Profit Tier 2 Entities"
        );
    }

    fn status(text: Option<&str>) -> Value {
        validity(&catalogue(), &[json!({"applies_to_periods_text":text})])
    }

    #[test]
    fn validity_restates_catalogue_periods_at_the_retrieval_date() {
        let current = status(Some(
            "Applies to periods beginning on or after 1 July 2026 but before 1 January 2027",
        ));
        assert_eq!(current["status"], "current");
        assert_eq!(current["applies_from"], "2026-07-01");
        assert_eq!(current["applies_before"], "2027-01-01");
        assert_eq!(current["as_at"], "2026-10-15");
        let future = status(Some(
            "Applies to periods beginning on or after 1 January 2027",
        ));
        assert_eq!(future["status"], "not_yet_effective");
        assert_eq!(future["applies_before"], Value::Null);
        let old = status(Some(
            "Applies to periods beginning on or after 1 January 2025 but before 1 July 2026",
        ));
        assert_eq!(old["status"], "superseded");
        let amendment = status(Some(
            "beginning on or after 1 July 2025 that end on or after 28 February 2026",
        ));
        assert_eq!(amendment["applies_from"], "2025-07-01");
        assert_eq!(amendment["status"], "current");
        assert_eq!(amendment["periods_ending_on_or_after"], "2026-02-28");
    }

    #[test]
    fn but_before_bounds_the_clause_it_follows() {
        // After an end-date clause it bounds period ends, not beginnings.
        let ends = status(Some(
            "Applies to periods beginning on or after 1 January 2023 that end on or after 30 June 2023 but before 30 September 2023",
        ));
        assert_eq!(ends["applies_before"], Value::Null);
        assert_eq!(ends["periods_ending_on_or_after"], "2023-06-30");
        assert_eq!(ends["periods_ending_before"], "2023-09-30");
        assert_eq!(ends["status"], "superseded");
        let both = status(Some(
            "Applies to periods beginning on or after 1 July 2021 but before 1 January 2022 that end before 30 June 2022",
        ));
        assert_eq!(both["applies_before"], "2022-01-01");
        assert_eq!(both["periods_ending_before"], "2022-06-30");
    }

    #[test]
    fn period_end_bounds_count_and_unread_dates_leave_the_status_empty() {
        // A version for periods that end before a past date no longer applies to new periods.
        let ended = status(Some(
            "Applies to periods beginning on or after 1 January 2024 that end before 30 June 2024",
        ));
        assert_eq!(ended["status"], "superseded");
        assert_eq!(ended["periods_ending_before"], "2024-06-30");
        // Any date the text states in a way not read here leaves the status empty.
        // Early application is optional, so only the mandatory periods count.
        let early = status(Some(
            "Annual reporting periods beginning on or after 1 July 2021 but before 1 January 2027. Early application is permitted for periods beginning on or after 1 January 2020.",
        ));
        assert_eq!(early["status"], "current");
        // Rows for one PDF that state different periods but the same status keep it.
        let rows = validity(
            &catalogue(),
            &[
                json!({"applies_to_periods_text":"beginning on or after 1 January 2027"}),
                json!({"applies_to_periods_text":"beginning on or after 1 January 2028"}),
            ],
        );
        assert_eq!(rows["status"], "not_yet_effective");
        assert_eq!(rows["applies_from"], Value::Null);
        let unread = status(Some(
            "Applies to periods beginning on or after 1 January 2024 unless deferred to 1 July 2028",
        ));
        assert_eq!(unread["status"], Value::Null);
        assert_eq!(unread["applies_from"], "2024-01-01");
        for unstated in [
            status(None),
            status(Some("Voluntary for entities that elect to apply it.")),
        ] {
            assert_eq!(unstated["status"], Value::Null);
        }
        let disagree = validity(
            &catalogue(),
            &[
                json!({"applies_to_periods_text":"beginning on or after 1 January 2027"}),
                json!({"applies_to_periods_text":"beginning on or after 1 January 2025"}),
            ],
        );
        assert_eq!(disagree["status"], Value::Null);
        let undated = validity(
            &json!({}),
            &[json!({"applies_to_periods_text":"beginning on or after 1 January 2027"})],
        );
        assert_eq!(undated["status"], Value::Null);
        assert_eq!(undated["applies_from"], "2027-01-01");
    }

    #[test]
    fn citations_read_bracketed_clauses_and_subparagraph_ranges() {
        assert_eq!(
            cited("(paragraph 26 of AASB 16) and [paragraphs 27 and 28 of AASB 16]"),
            pairs(&[("AASB 16", "26"), ("AASB 16", "27"), ("AASB 16", "28")])
        );
        assert_eq!(
            cited("paragraphs 26, 27(a)–(c) and 35(a) and (b) of AASB S2"),
            pairs(&[("AASB S2", "26"), ("AASB S2", "27"), ("AASB S2", "35")])
        );
        assert!(cited("paragraph (a) of AASB 16").is_empty());
        assert!(cited("paragraph (1) of AASB 16").is_empty());
    }

    #[test]
    fn invalid_calendar_dates_are_refused_and_earlier_application_is_ignored() {
        for bad in [
            "beginning on or after 31 February 2027",
            "beginning on or after 29 February 2026",
            "beginning on or after 29 February 1900",
            "beginning on or after 31 April 2027",
            "beginning on or after 1 January 25",
        ] {
            let found = status(Some(bad));
            assert_eq!(found["applies_from"], Value::Null, "{bad}");
            assert_eq!(found["status"], Value::Null, "{bad}");
        }
        assert_eq!(
            status(Some("beginning on or after 29 February 2024"))["applies_from"],
            "2024-02-29"
        );
        assert_eq!(
            status(Some("beginning on or after 29 February 2000"))["applies_from"],
            "2000-02-29"
        );
        let earlier = status(Some(
            "Applies to periods beginning on or after 1 July 2026. Earlier application is permitted for periods beginning on or after 1 January 2025.",
        ));
        assert_eq!(earlier["status"], "current");
        assert_eq!(earlier["applies_from"], "2026-07-01");
    }

    #[test]
    fn valid_iso_date_and_superseded_flag_preserve_calendar_and_unknown_bounds() {
        for ok in ["2026-10-15", "2024-02-29", "2000-02-29", "1000-01-01"] {
            assert!(valid_iso_date(ok), "{ok}");
        }
        for bad in [
            "2026-02-29",
            "1900-02-29",
            "2026-04-31",
            "2026-13-01",
            "2026-00-10",
            "2026-01-00",
            "0999-01-01",
            "2026/10/15",
            "2026-10/15",
            "2026-10-1",
            "2026-+1-01",
            "2026-10-é",
        ] {
            assert!(!valid_iso_date(bad), "{bad}");
        }
        assert_eq!(
            superseded_flag(&json!({"status": "superseded"})),
            Some(true)
        );
        assert_eq!(superseded_flag(&json!({"status": "current"})), Some(false));
        assert_eq!(
            superseded_flag(&json!({"status": "not_yet_effective"})),
            Some(false)
        );
        assert_eq!(superseded_flag(&json!({"status": null})), None);
    }

    #[test]
    fn validity_at_treats_expiry_boundaries_as_exclusive() {
        let boundary = [json!({"applies_to_periods_text":
            "Applies to periods beginning on or after 1 July 2026 but before 1 January 2027"})];
        assert_eq!(
            validity_at(Some("2026-06-30"), &boundary)["status"],
            "not_yet_effective"
        );
        assert_eq!(
            validity_at(Some("2026-07-01"), &boundary)["status"],
            "current"
        );
        assert_eq!(
            validity_at(Some("2026-12-31"), &boundary)["status"],
            "current"
        );
        assert_eq!(
            validity_at(Some("2027-01-01"), &boundary)["status"],
            "superseded"
        );
        let end_bound = [json!({"applies_to_periods_text":
            "Applies to periods beginning on or after 1 January 2024 that end before 30 June 2024"})];
        assert_eq!(
            validity_at(Some("2024-06-29"), &end_bound)["status"],
            "current"
        );
        assert_eq!(
            validity_at(Some("2024-06-30"), &end_bound)["status"],
            "superseded"
        );
    }
}
