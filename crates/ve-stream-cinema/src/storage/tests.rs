use crate::{
    Artwork, Client,
    SearchKind::{Movies, Series},
    Shelf,
};
use serde_json::json;

#[test]
fn temporary_response_budget_leaves_catalog_and_shelf_pages_intact() {
    let dir = tempfile::tempdir().unwrap();
    let c = Client::open(dir.path()).unwrap();
    let data =
        json!({"menu":[{"title":"Test","type":"video","url":"/Play/1"}]});
    c.catalog.ingest(&data, &c).unwrap();
    c.db.store(&[42], 100, &data, true, false).unwrap();
    // A previous response body alone fills the byte budget.
    c.db.0.execute("INSERT INTO later_pages VALUES (X'01',1000,NULL,zeroblob(33554432))",[]).unwrap();
    c.db.store(&[2], 100, &data, true, true).unwrap();
    assert!(c.db.page(&[1], 101, true).unwrap().is_none());
    assert!(c.db.page(&[2], 101, true).unwrap().is_some());
    assert_eq!(c.catalog_count(Movies).unwrap(), 1);
    assert_eq!(c.db.page(&[42], 101, false).unwrap(), Some(data));
}
#[test]
fn explicit_clears_are_scoped_and_leave_private_progress_alone() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let public = dir.path().join("public/stream_cinema");
    let settings = br#"{"username":"fixture","password":"fixture"}"#;
    let mut c =
        Client::open_with_storage(&profile, &public, settings).unwrap();
    c.state.session = "fake local login".into();
    c.db.save("auth", &c.state).unwrap();
    let movie = json!({"title":"Film","type":"video","id":11,
        "url":"/Play/abc","art":{"poster":"https://img.stream-cinema.online/movie.jpg"}});
    let show = json!({"title":"Show","type":"dir","id":22,"url":"/FGet/def"});
    let episode =
        json!({"title":"Pilot","type":"video","id":22,"url":"/Play/def/1/1"});
    c.static_menu = json!({
        "/":{"menu":[{"title":"Films","type":"dir","url":"/films"},
                     {"title":"Shows","type":"dir","url":"/shows"}]},
        "/films":{"menu":[movie.clone()]},"/shows":{"menu":[show.clone()]},
        "/FGet/def":{"menu":[episode.clone()]}
    });
    let home = c.home().unwrap();
    let films = c.enter_shelf(Shelf::PopularMovies, &home[0]).unwrap();
    let shows = c.enter_shelf(Shelf::NewSeries, &home[1]).unwrap();
    let episodes = c.enter(&shows[0]).unwrap();
    c.save_progress(Movies, &films[0], Some((1000, 90_000))).unwrap();
    c.save_progress(
        Series,
        &episodes[0].clone().with_show(&shows[0], &episodes),
        Some((2000, 80_000)),
    )
    .unwrap();
    let cached = films[0].artwork_key().unwrap();
    c.posters
        .store(cached, include_bytes!("../../../../fixtures/art/bunny.jpg"))
        .unwrap();
    for (key, row) in [(1, movie), (2, show), (3, episode)] {
        c.db.store(&[key], 100, &json!({"menu":[row]}), true, true).unwrap();
    }
    assert_eq!(c.catalog_count(Movies).unwrap(), 1);
    assert_eq!(c.catalog_count(Series).unwrap(), 2);
    c.clear_catalog(Movies).unwrap();
    assert_eq!(c.catalog_count(Movies).unwrap(), 0);
    assert_eq!(c.catalog_count(Series).unwrap(), 2);
    assert!(c.cached_artwork(&films[0], Artwork::Poster).unwrap().is_some());
    assert!(c.db.page(&[1], 101, true).unwrap().is_none());
    assert!(c.db.page(&[3], 101, true).unwrap().is_some());
    let slots = || {
        c.db.0
            .query_row("SELECT count(*) FROM shelf_pages", [], |r| {
                r.get::<_, usize>(0)
            })
            .unwrap()
    };
    assert_eq!(slots(), 1);
    c.clear_posters().unwrap();
    assert!(!c.posters.contains(cached).unwrap());
    assert_eq!(c.catalog_count(Series).unwrap(), 2);
    c.clear_catalog(Series).unwrap();
    assert_eq!(slots(), 0);
    assert!(c.db.page(&[2], 101, true).unwrap().is_none());
    assert!(c.db.page(&[3], 101, true).unwrap().is_none());
    drop(c);
    let reopened =
        Client::open_with_storage(&profile, &public, settings).unwrap();
    assert!(reopened.signed_in());
    for kind in [Movies, Series] {
        assert_eq!(reopened.catalog_count(kind).unwrap(), 0);
        assert!(reopened.has_progress(kind).unwrap());
    }
}

#[test]
fn catalog_grows_beyond_the_visible_row_and_reuses_entries_in_another_profile()
{
    let dir = tempfile::tempdir().unwrap();
    let public = dir.path().join("shared");
    let mut c =
        Client::open_with_storage(&dir.path().join("one"), &public, b"{}")
            .unwrap();
    let mut rows:Vec<_>=(1..=125).map(|id|json!({
        "type":"video","title":format!("Film {id}"),"id":id,"url":format!("/Play/{id}")
    })).collect();
    rows.push(json!({"type":"next","url":"/further"}));
    c.static_menu = json!({
        "/":{"menu":[{"type":"dir","url":"/movies","title":"Movies"}]},
        "/movies":{"menu":rows},
        "/further":{"menu":[{"type":"video","title":"From Next","id":126,"url":"/Play/126"}]}
    });
    let folder = c.home().unwrap().remove(0);
    let shelf = c.enter_new(&folder).unwrap();
    assert_eq!(shelf.len(), 101);
    assert_eq!(c.catalog_count(Movies).unwrap(), 125);
    c.enter(shelf.last().unwrap()).unwrap();
    drop(c);
    let mut second =
        Client::open_with_storage(&dir.path().join("two"), &public, b"{}")
            .unwrap();
    assert_eq!(second.catalog_count(Movies).unwrap(), 126);
    second.static_menu = json!({"/Search/search-movies?id=search-movies&search=Test":{
        "menu":[{"type":"video","url":"/Play/126","unique_ids":{"sc":"126"}}]
    }});
    let search = second.search(Movies, "Test").unwrap();
    assert_eq!(search[0].title(), "From Next");
    assert_eq!(second.catalog_count(Movies).unwrap(), 126);
    assert!(!second.signed_in());
}
