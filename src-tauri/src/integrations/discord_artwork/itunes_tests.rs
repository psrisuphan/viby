use super::*;
use serde_json::json;
use std::{cell::Cell, future::ready};
use tauri::async_runtime::block_on;

fn lookup(country: &str) -> AlbumLookup {
    AlbumLookup::new("YOASOBI", "", "THE BOOK", country.into()).unwrap()
}

fn response(artist: &str, album: &str) -> ItunesResponse {
    serde_json::from_value(json!({"results": [{
        "artistName": artist, "collectionName": album,
        "artworkUrl100": "https://example.com/100x100bb.jpg",
        "artistViewUrl": "https://music.apple.com/artist",
        "collectionViewUrl": "https://music.apple.com/album",
        "trackViewUrl": "https://music.apple.com/wrong-song"
    }]}))
    .unwrap()
}

#[test]
fn regional_search_skips_wrong_artists_and_similar_albums() {
    let mut calls = Vec::new();
    let lookup = lookup("JP");
    let info = block_on(fetch_itunes_attempts(
        &lookup,
        || true,
        |country| {
            calls.push(country);
            let mut candidates = response("YOASOBI", "THE BOOK 3");
            candidates
                .results
                .extend(response("Other", "THE BOOK").results);
            candidates
                .results
                .extend(response("Yoasobi", "The Book - EP").results);
            candidates.results[0].artwork_url100 = Some("wrong".into());
            candidates.results[1].artist_view_url = Some("wrong".into());
            ready(Ok(candidates))
        },
    ))
    .unwrap()
    .unwrap();
    assert_eq!(calls, ["JP"]);
    assert_eq!(
        info.art_url.as_deref(),
        Some("https://example.com/1024x1024bb.jpg")
    );
    assert_eq!(
        info.collection_url.as_deref(),
        Some("https://music.apple.com/album")
    );
    assert_eq!(
        info.artist_url.as_deref(),
        Some("https://music.apple.com/artist")
    );
    assert!(info.track_url.is_none());
}

#[test]
fn requests_use_album_artist_and_only_album_search_parameters() {
    let lookup = AlbumLookup::new("Singer feat. Guest", "Singer", "My Album", "TH".into()).unwrap();
    let request = album_request(&reqwest::Client::new(), &lookup.term, &lookup.country)
        .build()
        .unwrap();
    let query: HashMap<_, _> = request.url().query_pairs().collect();
    assert_eq!(query.len(), 4);
    assert_eq!(query["term"], "Singer My Album");
    assert_eq!(query["country"], "TH");
    assert_eq!(query["entity"], "album");
    assert_eq!(query["limit"], "25");
    for artist in ["Singer", "Singer feat Guest"] {
        assert!(lookup.select(response(artist, "My Album")).is_some());
    }
}

#[test]
fn normalized_names_preserve_thai_marks_and_japanese_voicing() {
    let thai = AlbumLookup::new("ศิลปิน", "Unknown Artist", "ป่า", "TH".into()).unwrap();
    assert_eq!(thai.term, "ศิลปิน ป่า");
    assert!(thai.select(response("ศิลปิน", "ป่า - Single")).is_some());
    assert!(thai.select(response("ศิลปิน", "ปา")).is_none());
    assert!(thai.select(response("ศลปิน", "ป่า")).is_none());
    let jp = AlbumLookup::new("がく", "", "夜・空", "JP".into()).unwrap();
    assert!(jp.select(response("か\u{3099}く", "夜 空")).is_some());
    assert!(jp.select(response("かく", "夜空")).is_none());
    assert_eq!(normalized("Café"), normalized("CAFE\u{301}"));
}

#[test]
fn insufficient_tags_never_produce_a_lookup() {
    for (artist, album_artist, album) in [
        ("", "", "Album"),
        (" Unknown Artist ", "unknown", "Album"),
        ("Artist", "", "unknown album"),
        ("Artist", "", " "),
        ("...", "", "Album"),
    ] {
        assert!(AlbumLookup::new(artist, album_artist, album, "US".into()).is_none());
    }
}

#[test]
fn us_fallback_can_match_after_a_regional_miss_or_error() {
    for local in [
        Ok(response("Other", "THE BOOK")),
        Err(ArtworkFetchError::Failed),
    ] {
        let lookup = lookup("TH");
        let mut calls = Vec::new();
        let mut results = [local, Ok(response("YOASOBI", "THE BOOK"))].into_iter();
        let info = block_on(fetch_itunes_attempts(
            &lookup,
            || true,
            |country| {
                calls.push(country);
                ready(results.next().unwrap())
            },
        ))
        .unwrap();
        assert!(info.is_some());
        assert_eq!(calls, ["TH", "US"]);
    }
}

#[test]
fn only_complete_misses_are_cacheable_and_us_is_never_repeated() {
    for (region, failed_store, expected) in [
        ("US", "", vec!["US"]),
        ("JP", "", vec!["JP", "US"]),
        ("TH", "TH", vec!["TH", "US"]),
        ("TH", "US", vec!["TH", "US"]),
    ] {
        let lookup = lookup(region);
        let mut calls = Vec::new();
        let result = block_on(fetch_itunes_attempts(
            &lookup,
            || true,
            |country| {
                calls.push(country);
                ready(if country == failed_store {
                    Err(ArtworkFetchError::Failed)
                } else {
                    Ok(response("YOASOBI", "THE BOOK 3"))
                })
            },
        ));
        assert_eq!(calls, expected);
        if failed_store.is_empty() {
            assert!(matches!(result, Ok(None)));
        } else {
            assert!(matches!(result, Err(ArtworkFetchError::Failed)));
        }
    }
}

#[test]
fn revocation_stops_either_request() {
    for enabled in [false, true] {
        let consent = Cell::new(enabled);
        let mut calls = 0;
        let result = block_on(fetch_itunes_attempts(
            &lookup("TH"),
            || consent.get(),
            |_| {
                calls += 1;
                consent.set(false);
                ready(Ok(ItunesResponse { results: vec![] }))
            },
        ));
        assert_eq!(calls, usize::from(enabled));
        assert!(matches!(result, Err(ArtworkFetchError::Cancelled)));
    }
}

#[test]
fn compilation_prefers_usable_album_credit_over_track_credit() {
    let lookup = AlbumLookup::new("Singer", "Various Artists", "Hits", "US".into()).unwrap();
    let mut candidates = response("Singer", "Hits");
    candidates.results[0].artwork_url100 = Some("solo".into());
    candidates
        .results
        .extend(response("Various Artists", "Hits").results);
    candidates.results[1].artwork_url100 = None;
    candidates
        .results
        .extend(response("Various Artists", "Hits").results);
    candidates.results[2].artwork_url100 = Some("compilation".into());
    assert_eq!(
        lookup.select(candidates).unwrap().art_url.as_deref(),
        Some("compilation")
    );
}
