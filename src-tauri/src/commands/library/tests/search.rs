use super::*;
use crate::commands::library::search_library;
use crate::models::Album;
use std::collections::BTreeMap;
use std::path::Path;

fn searchable_track(id: &str, album: &str, album_artist: &str) -> Track {
    let mut track = test_track(Path::new(&format!("/music/{id}.mp3")));
    track.id = id.to_string();
    track.title = "Searchable Song".to_string();
    track.artist = album_artist.to_string();
    track.album = album.to_string();
    track.album_artist = album_artist.to_string();
    track
}

fn album_groups(albums: impl IntoIterator<Item = Album>) -> BTreeMap<(String, String), u32> {
    albums
        .into_iter()
        .map(|album| ((album.name, album.artist), album.track_count))
        .collect()
}

#[test]
fn search_album_grouping_matches_get_albums_for_pipe_and_duplicate_names() {
    let db = Database::open(":memory:").unwrap();
    let tracks = vec![
        searchable_track("pipe-album", "A|B", "C"),
        searchable_track("pipe-artist", "A", "B|C"),
        searchable_track("shared-one-a", "Shared", "Artist One"),
        searchable_track("shared-one-b", "Shared", "Artist One"),
        searchable_track("shared-two", "Shared", "Artist Two"),
    ];
    for track in &tracks {
        db.upsert_track(track).unwrap();
    }

    let results = search_library(&db, "song").unwrap();
    assert_eq!(results.tracks.len(), tracks.len());

    let expected = BTreeMap::from([
        (("A".to_string(), "B|C".to_string()), 1),
        (("A|B".to_string(), "C".to_string()), 1),
        (("Shared".to_string(), "Artist One".to_string()), 2),
        (("Shared".to_string(), "Artist Two".to_string()), 1),
    ]);
    assert_eq!(album_groups(results.albums), expected);
    assert_eq!(
        album_groups(db.get_albums().unwrap()),
        expected,
        "search aggregation must group albums by the same name and album artist as Database::get_albums"
    );
}

#[test]
fn artist_on_same_named_albums_from_different_owners_counts_two_albums() {
    let db = Database::open(":memory:").unwrap();
    // One featured artist appears on two different owners' albums that
    // share the name "Live"; a third track repeats the first album.
    let mut tracks = vec![
        searchable_track("live-owner-one-a", "Live", "Owner One"),
        searchable_track("live-owner-one-b", "Live", "Owner One"),
        searchable_track("live-owner-two", "Live", "Owner Two"),
    ];
    for track in &mut tracks {
        track.artist = "Featured Artist".to_string();
    }
    for track in &tracks {
        db.upsert_track(track).unwrap();
    }

    let db_artist = db
        .get_artists()
        .unwrap()
        .into_iter()
        .find(|artist| artist.name == "Featured Artist")
        .unwrap();
    assert_eq!(db_artist.album_count, 2);
    assert_eq!(db_artist.track_count, 3);

    let results = search_library(&db, "song").unwrap();
    let search_artist = results
        .artists
        .iter()
        .find(|artist| artist.name == "Featured Artist")
        .unwrap();
    assert_eq!(search_artist.album_count, 2);
    assert_eq!(search_artist.track_count, 3);
}
