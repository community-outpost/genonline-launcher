//! The website's patch notes feed (`updates.json`): the note of the release the selected channel
//! installed, else the newest note, shown on the home.

#[cfg(not(test))]
use crate::ui::{App, FeedNote, NoteRow};
use crate::{Language, online::api::USER_AGENT};
use chrono::{DateTime, Datelike};
use reqwest::Client;
use serde::Deserialize;
#[cfg(not(test))]
use slint::{ModelRc, VecModel};
use std::time::Duration;
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ChangeType {
    New,
    Improved,
    Fixed,
    Changed,
    /// A type this launcher does not know: shown without a badge.
    #[serde(other)]
    Other,
}

impl ChangeType {
    /// The row kind the UI maps to a translated badge.
    pub fn kind(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Improved => "improved",
            Self::Fixed => "fixed",
            Self::Changed => "changed",
            Self::Other => "other",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Change {
    #[serde(rename = "type")]
    pub kind: ChangeType,
    pub text: String,
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Section {
    pub heading: String,
    #[serde(default)]
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Note {
    pub date: String,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub intro: Option<String>,
    #[serde(default)]
    pub sections: Vec<Section>,
    /// The client release the note describes, as its pointer or its exe names it. A release on
    /// Live and Test shows the same note on both channels.
    #[serde(default)]
    pub release: Option<String>,
    /// The community patch release the note describes, matched against the release the selected
    /// channel's pack feed installed.
    #[serde(default)]
    pub community_patch: Option<String>,
}

#[derive(Deserialize)]
struct Feed {
    notes: Vec<Note>,
}

/// One line of the card: `kind` is `heading`, `code` or a [`ChangeType::kind`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: &'static str,
    pub text: String,
}

/// Every note, newest first. An empty or malformed feed has none.
pub fn parse_notes(body: &[u8]) -> Vec<Note> {
    serde_json::from_slice::<Feed>(body).map_or_else(|_| Vec::new(), |feed| feed.notes)
}

/// The newest note of one of `releases` or of the community patch release `patch`, else the
/// newest client note, as a community patch note only concerns players who use that patch.
/// A date that does not parse counts as the oldest, and a tie keeps the feed order.
pub fn pick<'a>(notes: &'a [Note], releases: &[&str], patch: Option<&str>) -> Option<&'a Note> {
    let same = |own: &Option<String>, wanted: &str| {
        own.as_deref()
            .is_some_and(|own| own.trim().eq_ignore_ascii_case(wanted.trim()))
    };
    notes
        .iter()
        .enumerate()
        .filter(|(_, note)| {
            releases.iter().any(|release| same(&note.release, release))
                || patch.is_some_and(|patch| same(&note.community_patch, patch))
        })
        .min_by_key(|(at, note)| {
            (
                std::cmp::Reverse(DateTime::parse_from_rfc3339(&note.date).ok()),
                *at,
            )
        })
        .map(|(_, note)| note)
        .or_else(|| notes.iter().find(|note| note.community_patch.is_none()))
}

impl Note {
    pub fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for section in &self.sections {
            rows.push(Row {
                kind: "heading",
                text: section.heading.clone(),
            });
            for change in &section.changes {
                rows.push(Row {
                    kind: change.kind.kind(),
                    text: change.text.clone(),
                });
                if let Some(code) = change.code.as_ref().filter(|c| !c.is_empty()) {
                    rows.push(Row {
                        kind: "code",
                        text: code.clone(),
                    });
                }
            }
        }
        rows
    }

    /// The rows the home card shows: the first `count` changes under their headings, without
    /// code, so the card needs no scrolling; "All patch notes" opens the rest.
    pub fn highlights(&self, count: usize) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut changes = 0;
        for row in self.rows() {
            match row.kind {
                "code" => continue,
                "heading" if changes == count => break,
                "heading" => {}
                _ if changes == count => break,
                _ => changes += 1,
            }
            rows.push(row);
        }
        rows
    }

    pub fn intro(&self) -> &str {
        self.intro.as_deref().unwrap_or_default()
    }

    /// A short numeric date: day first for German and Russian, year first otherwise. Empty when
    /// the feed date does not parse.
    pub fn short_date(&self, language: Language) -> String {
        let Ok(date) = DateTime::parse_from_rfc3339(&self.date) else {
            return String::new();
        };
        let (y, m, d) = (date.year(), date.month(), date.day());
        match language {
            Language::German | Language::Russian => format!("{d:02}.{m:02}.{y}"),
            _ => format!("{y}-{m:02}-{d:02}"),
        }
    }
}

/// How many changes of the newest note the home card shows.
#[cfg(not(test))]
const HOME_CHANGES: usize = 4;

/// Puts the note on the home card (the generated UI is not built for the unit tests), or clears it (the card keeps its link-only form).
#[cfg(not(test))]
pub fn apply(app: &App, note: Option<&Note>, language: Language) {
    let feed = note.map_or_else(FeedNote::default, |note| FeedNote {
        title: note.title.as_str().into(),
        date: note.short_date(language).into(),
        intro: note.intro().into(),
        url: note.url.as_str().into(),
        rows: ModelRc::new(VecModel::from(
            note.highlights(HOME_CHANGES)
                .into_iter()
                .map(|row| NoteRow {
                    kind: row.kind.into(),
                    text: row.text.into(),
                })
                .collect::<Vec<_>>(),
        )),
    });
    app.set_feed_note(feed);
}

/// The feed address with the translation parameter: only Arabic, German and Russian have one.
pub fn feed_url(base: &str, language: Language) -> Option<Url> {
    let mut url = Url::parse(base).ok()?;
    if matches!(
        language,
        Language::Arabic | Language::German | Language::Russian
    ) {
        url.query_pairs_mut().append_pair("lang", language.code());
    }
    Some(url)
}

/// Fetches the notes. Every failure is `None`: the card then keeps its link-only form.
pub async fn fetch_notes(url: Url) -> Option<Vec<Note>> {
    crate::platform::tls::ensure_provider();
    let client = Client::builder()
        .no_proxy()
        .connect_timeout(TIMEOUT)
        .timeout(TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
        .ok()?;
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    Some(parse_notes(&response.bytes().await.ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"{ "notes": [
      { "id": "100126", "date": "2026-10-01T00:00:00.000Z", "title": "Patch 100126",
        "url": "https://www.generals.online/updates/100126", "intro": "Hello.",
        "sections": [ { "heading": "Gameplay", "changes": [
          { "type": "new", "text": "A thing", "code": "a\nb" },
          { "type": "fixed", "text": "Another" },
          { "type": "mystery", "text": "Unknown" } ] } ] },
      { "id": "1", "date": "2020-01-01T00:00:00.000Z", "title": "Old", "url": "https://x/1" } ] }"#;

    fn parse_newest(body: &[u8]) -> Option<Note> {
        parse_notes(body).into_iter().next()
    }

    #[test]
    fn the_note_of_the_installed_release_wins_and_the_newest_is_the_fallback() {
        let body = r#"{"notes":[
          {"date":"x","title":"Test only","url":"https://x/3","release":"2026.12.2"},
          {"date":"x","title":"Both","url":"https://x/2","release":"2026.12.1"},
          {"date":"x","title":"Untagged","url":"https://x/1"}]}"#;
        let notes = parse_notes(body.as_bytes());
        let title = |releases: &[&str]| pick(&notes, releases, None).map(|n| n.title.as_str());
        assert_eq!(title(&["2026.12.1"]), Some("Both"));
        assert_eq!(title(&["r7", " 2026.12.2 "]), Some("Test only"));
        assert_eq!(
            title(&["2025.1.1"]),
            Some("Test only"),
            "no match: the newest"
        );
        assert_eq!(title(&[]), Some("Test only"));
        assert_eq!(pick(&[], &["2026.12.1"], Some("1.1.0")), None);
    }

    #[test]
    fn the_newest_of_the_client_and_community_patch_notes_wins() {
        let body = r#"{"notes":[
          {"date":"2026-12-20T00:00:00.000Z","title":"Newest","url":"https://x/4"},
          {"date":"2026-12-16T00:00:00.000Z","title":"Client","url":"https://x/3","release":"2026.12.5"},
          {"date":"2026-12-18T00:00:00.000Z","title":"Patch","url":"https://x/2","community_patch":"1.1.0"},
          {"date":"2026-08-24T00:00:00.000Z","title":"Old patch","url":"https://x/1","community_patch":"1.0.1"}]}"#;
        let notes = parse_notes(body.as_bytes());
        let title =
            |releases: &[&str], patch| pick(&notes, releases, patch).map(|n| n.title.as_str());
        assert_eq!(
            title(&["2026.12.5"], Some(" 1.1.0 ")),
            Some("Patch"),
            "the newer match, not the feed order"
        );
        assert_eq!(title(&["2026.12.5"], Some("1.0.1")), Some("Client"));
        assert_eq!(title(&[], Some("1.0.1")), Some("Old patch"));
        assert_eq!(
            title(&["2026.12.5"], None),
            Some("Client"),
            "no patch: the client note"
        );
        assert_eq!(
            title(&["2025.1.1"], Some("0.9")),
            Some("Newest"),
            "no match: the newest"
        );
        assert_eq!(
            pick(&notes[1..], &[], None).map(|n| n.title.as_str()),
            Some("Client"),
            "no match: the newest client note, never a community patch note"
        );
    }

    #[test]
    fn the_highlights_are_the_first_changes_under_their_headings_without_code() {
        let body = r#"{"notes":[{"date":"x","title":"T","url":"https://x/1","sections":[
          {"heading":"A","changes":[{"type":"new","text":"1","code":"c"},{"type":"fixed","text":"2"}]},
          {"heading":"B","changes":[{"type":"new","text":"3"}]},
          {"heading":"C","changes":[{"type":"new","text":"4"}]}]}]}"#;
        let note = parse_newest(body.as_bytes()).unwrap();
        let texts =
            |count| -> Vec<String> { note.highlights(count).into_iter().map(|r| r.text).collect() };
        assert_eq!(texts(2), ["A", "1", "2"], "no heading without its changes");
        assert_eq!(texts(3), ["A", "1", "2", "B", "3"]);
        assert_eq!(
            texts(9).len(),
            7,
            "a short note shows whole, without its code"
        );
    }

    #[test]
    fn parses_the_newest_note_with_intro_and_code() {
        let note = parse_newest(FULL.as_bytes()).unwrap();
        assert_eq!(note.title, "Patch 100126");
        assert_eq!(note.intro(), "Hello.");
        let kinds: Vec<_> = note.rows().iter().map(|r| r.kind).collect();
        assert_eq!(kinds, ["heading", "new", "code", "fixed", "other"]);
        assert_eq!(note.rows()[2].text, "a\nb");
    }

    #[test]
    fn intro_code_and_sections_may_be_missing() {
        let body = r#"{"notes":[{"id":"1","date":"x","title":"T","url":"https://x/1"}]}"#;
        let note = parse_newest(body.as_bytes()).unwrap();
        assert_eq!(note.intro(), "");
        assert!(note.rows().is_empty());
        assert_eq!(note.short_date(Language::English), "");
    }

    #[test]
    fn empty_or_malformed_feeds_give_nothing() {
        assert!(parse_newest(br#"{"notes":[]}"#).is_none());
        assert!(parse_newest(b"not json").is_none());
        assert!(parse_newest(br#"{"error":"not_found"}"#).is_none());
    }

    #[test]
    fn dates_follow_the_language() {
        let note = parse_newest(FULL.as_bytes()).unwrap();
        assert_eq!(note.short_date(Language::English), "2026-10-01");
        assert_eq!(note.short_date(Language::German), "01.10.2026");
    }

    #[test]
    fn only_arabic_german_and_russian_get_the_lang_parameter() {
        let base = "https://www.generals.online/updates.json";
        let query = |l| feed_url(base, l).unwrap().query().map(str::to_owned);
        assert_eq!(query(Language::English), None);
        assert_eq!(query(Language::German).as_deref(), Some("lang=de"));
        assert_eq!(query(Language::Russian).as_deref(), Some("lang=ru"));
        assert_eq!(query(Language::Arabic).as_deref(), Some("lang=ar"));
        assert!(feed_url("nonsense", Language::German).is_none());
    }
}
