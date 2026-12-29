use std::os::unix::fs::PermissionsExt;

use super::*;

fn login() -> Value {
    json!({"action":"login","username":"user","password":"secret"})
}

#[test]
fn explicit_login_resumes_setup_without_minting_even_with_opt_in() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut tv = kodi::scripted(server.tv(&dir));
    let start = json!({"action":"start"});
    assert_eq!(tv(start.clone()), json!({"screen":"login"}));
    server.json(json!({"error":"bad password"}));
    assert_eq!(tv(login()), json!({"screen":"login","error":"login"}));
    drop(tv);
    let mut tv = kodi::scripted(server.tv(&dir));
    assert_eq!(tv(start.clone())["screen"], "login");
    assert_eq!(server.count(), 1);
    server.login();
    server.reply(Response::builder().status(503).body(vec![]).unwrap());
    assert_eq!(tv(login()), json!({"screen":"retry","error":"status"}));
    drop(tv);

    fs::write(dir.path().join("settings.json"), r#"{"create_backup":true}"#)
        .unwrap();
    let mut tv = kodi::scripted(server.tv(&dir));
    server.json(json!({"data":[]}));
    assert_eq!(tv(start.clone()), json!({"screen":"retry","error":"backup"}));
    assert_eq!(server.count(), 5);
    drop(tv);
    let mut tv = kodi::scripted(server.tv(&dir));
    server.backup(TOKEN);
    server.json(json!({}));
    assert_eq!(tv(start), json!({"screen":"profiles","profiles":[]}));
    assert_eq!(server.count(), 9);
}

#[test]
fn new_shelves_follow_returned_links_and_never_serialize_private_routes() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut tv = kodi::scripted(server.tv(&dir));
    server.approve();
    tv(login());
    tv(json!({"action":"add","name":"Alex"}));
    let select = json!({"action":"select","index":0});
    assert_eq!(tv(select), json!({"screen":"catalog","viewer":"Alex"}));
    assert_eq!(server.count(), 6);

    server.json(json!({"menu":[
        {"type":"dir","url":"/FMovies?ge=1","title":"Films"},
        {"type":"dir","url":"/FTVShows","title":"TV"}
    ]}));
    server.json(json!({"menu":[{"type":"dir","url":"/FMovies/latest?ge=1","title":"Films"}]}));
    server.json(json!({"menu":[
        {"type":"video","title":"Movie (2020)","info":{"year":2020},"url":"/Play/1","art":{"poster":"https://img.stream-cinema.online/test"}},
        {"type":"next","url":"/movies/page2"}
    ]}));
    let movies = json!({"action":"load","tab":"movies"});
    let cards = tv(movies.clone());
    assert_eq!(cards["items"][0]["title"], "Movie");
    assert_eq!(cards["items"][0]["details"], "2020");
    assert_eq!(cards["items"][0]["summary"], "");
    assert_eq!(cards["items"][1]["next"], true);
    for route in ["/Play/1", "/movies/page2", "https:", TOKEN] {
        assert!(!cards.to_string().contains(route));
    }
    assert_eq!(cards, tv(movies));
    assert_eq!(server.count(), 9);
    server.reply(Response::new(
        include_bytes!("../../../../fixtures/art/bunny.jpg").to_vec(),
    ));
    let poster = tv(json!({"action":"poster","index":0}));
    let path = Path::new(poster["poster"].as_str().unwrap());
    let wash = tv(json!({"action":"poster","index":0,"wash":true}));
    let backdrop = Path::new(wash["wash"].as_str().unwrap());
    assert_eq!(
        image::load_from_memory(&fs::read(backdrop).unwrap()).unwrap().width(),
        40
    );
    assert_eq!(wash, tv(json!({"action":"poster","index":0,"wash":true})));
    assert_eq!(server.count(), 10);
    assert!(path.starts_with(dir.path()) && path.is_file());

    server.json(
        json!({"menu":[{"type":"dir","url":"/shows","title":"Nové seriály"}]}),
    );
    server
        .json(json!({"menu":[{"type":"dir","url":"/FGet/1","title":"Show"}]}));
    let shows = json!({"action":"load","tab":"series"});
    assert_eq!(tv(shows)["items"][0]["title"], "Show");
    assert_eq!(
        tv(json!({"action":"load","tab":"library"}))["items"],
        json!([])
    );
    assert_eq!(server.count(), 12);
    tv(json!({"action":"leave"}));
    assert_eq!(tv(json!({"action":"poster","index":0})), json!({}));
}

fn command(dir: &TempDir, legacy: &TempDir, request: &str) -> Value {
    let mut output = Vec::new();
    serve(dir.path(), Some(legacy.path()), request.as_bytes(), &mut output)
        .unwrap();
    serde_json::from_slice(&output).unwrap()
}

#[test]
fn import_is_private_atomic_and_does_not_restore_after_sign_out() {
    let legacy = tempdir().unwrap();
    let dir = tempdir().unwrap();
    let db = "stream-cinema.sqlite";
    let start = r#"{"action":"start"}"#;
    let server = Server::default();
    let mut c = server.tv(&legacy);
    server.approve();
    c.sign_in("user", "old".into()).unwrap();
    c.add_profile("A").unwrap();
    c.select_profile(0).unwrap();
    c.library().unwrap().name(Some(0), "Mine").unwrap();
    c.remember_remotes(&[([1; 32], 900)], &[]).unwrap();
    c.db.save("wait", &999_999_999_999u64).unwrap();
    let uid = c.state.uid.clone();
    assert_eq!(command(&dir, &legacy, start)["error"], "busy");
    assert!(!dir.path().join(db).exists());
    drop(c);

    settings(&legacy, "old-password", true);
    let before = fs::read(legacy.path().join(db)).unwrap();
    let first = command(&dir, &legacy, start);
    assert_eq!(first["screen"], "profiles");
    assert_eq!(first["profiles"][0]["name"], "A");
    assert_eq!(first, command(&dir, &legacy, start));
    assert!(!dir.path().join("settings.json").exists());
    let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(dir.path().to_owned()), 0o700);
    assert_eq!(mode(dir.path().join(db)), 0o600);
    let mut c = server.tv(&dir);
    assert!(c.state.uid == uid && c.state.token == TOKEN);
    assert_eq!(c.blocked_until, 999_999_999_999);
    assert!(c.remembered_remotes().unwrap().is_empty());
    c.select_profile(0).unwrap();
    assert_eq!(c.library().unwrap().names().next(), Some("Mine"));
    c.sign_out().unwrap();
    drop(c);
    assert_eq!(command(&dir, &legacy, start), json!({"screen":"login"}));
    assert!(fs::read(legacy.path().join(db)).unwrap() == before);
}

#[test]
fn unreadable_import_never_publishes_a_partial_database() {
    let legacy = tempdir().unwrap();
    let dir = tempdir().unwrap();
    let db = "stream-cinema.sqlite";
    fs::write(legacy.path().join(db), b"corrupt").unwrap();
    assert_eq!(
        command(&dir, &legacy, r#"{"action":"start"}"#),
        json!({"screen":"error","error":"profile"})
    );
    assert!(!dir.path().join(db).exists());
    fs::remove_file(legacy.path().join(db)).unwrap();
    assert_eq!(
        command(&dir, &legacy, r#"{"action":"start"}"#),
        json!({"screen":"login"})
    );
}

#[test]
fn malformed_messages_are_redacted_and_do_not_desynchronize_the_pipe() {
    let dir = tempdir().unwrap();
    let input = b"secret\n{\"action\":\"start\"}\n{\"action\":\"login\",\"username\":\"\",\"password\":\"secret\"}\n";
    let mut replies = Vec::new();
    serve(dir.path(), None, &input[..], &mut replies).unwrap();
    let replies = String::from_utf8(replies).unwrap();
    assert!(!replies.contains("secret"));
    let rows = replies
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        [
            json!({"screen":"error","error":"unsupported"}),
            json!({"screen":"login"}),
            json!({"screen":"login","error":"credentials"}),
        ]
    );
}

#[test]
fn broken_ready_record_requires_the_original_backup() {
    for broken in ["", "damaged"] {
        let server = Server::default();
        let dir = tempdir().unwrap();
        let mut c = server.tv(&dir);
        server.approve();
        c.sign_in("user", "pw".into()).unwrap();
        c.state.token = broken.into();
        assert!(!c.ready());
        c.db.save("auth", &c.state).unwrap();
        drop(c);
        fs::write(
            dir.path().join("settings.json"),
            r#"{"create_backup":true}"#,
        )
        .unwrap();
        let mut tv = kodi::scripted(server.tv(&dir));
        for action in ["start", "retry"] {
            server.json(json!({"data":[]}));
            assert_eq!(
                tv(json!({"action":action})),
                json!({"screen":"retry","error":"backup"})
            );
        }
        server.backup(TOKEN);
        assert_eq!(tv(json!({"action":"retry"}))["screen"], "profiles");
        assert_eq!(server.count(), 11);
    }
}

#[test]
fn inactive_and_expired_during_catalog_load_require_user_action() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut client = server.tv(&dir);
    server.approve();
    client.sign_in("user", "pw".into()).unwrap();
    client.add_profile("A").unwrap();
    drop(client);
    server.time(4000);
    let mut tv = kodi::scripted(server.tv(&dir));
    assert_eq!(tv(json!({"action":"start"}))["screen"], "profiles");
    tv(json!({"action":"select","index":0}));
    server.json(json!({"data":{"subscribed_until":null}}));
    let load = json!({"action":"load","tab":"movies"});
    assert_eq!(tv(load.clone()), json!({"screen":"retry","error":"inactive"}));
    assert_eq!(tv(json!({"action":"start"}))["error"], "inactive");
    server.active();
    assert_eq!(tv(json!({"action":"retry"}))["screen"], "catalog");
    server.json(json!({"error":401}));
    assert_eq!(tv(load), json!({"screen":"login","error":"expired"}));
    drop(tv);
    let mut tv = kodi::scripted(server.tv(&dir));
    assert_eq!(tv(json!({"action":"start"})), json!({"screen":"login"}));
    assert_eq!(server.count(), 9);
}

#[test]
fn destination_links_never_expose_the_legacy_database_to_writes() {
    let legacy = tempdir().unwrap();
    let dir = tempdir().unwrap();
    let db = "stream-cinema.sqlite";
    drop(Server::default().tv(&legacy));
    let source = legacy.path().join(db);
    let target = dir.path().join(db);
    for hard in [true, false] {
        if hard {
            fs::hard_link(&source, &target).unwrap();
        } else {
            std::os::unix::fs::symlink(&source, &target).unwrap();
        }
        assert_eq!(
            command(&dir, &legacy, r#"{"action":"start"}"#),
            json!({"screen":"error","error":"profile"})
        );
        fs::remove_file(&target).unwrap();
    }
}

fn viewer(server: &Server, dir: &TempDir) -> Client {
    let mut c = server.tv(dir);
    server.approve();
    c.sign_in("user", "pw".into()).unwrap();
    c.add_profile("A").unwrap();
    c.add_profile("B").unwrap();
    c.select_profile(0).unwrap();
    c
}

#[test]
fn preview_loads_only_next_row_and_stale_refresh_keeps_the_snapshot() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut tv = kodi::scripted(viewer(&server, &dir));
    server.json(page());
    server.json(json!({"menu":[
        {"type":"dir","url":"/FMovies/latest","title":"New"},
        {"type":"dir","url":"/FMovies/picks?group=3","title":"Obľúbené"},
        {"type":"dir","url":"/FMovies/trending?kind=day","title":"Trending"}
    ]}));
    let movies = json!({"action":"load","tab":"movies"});
    server.json(json!({"menu":[
        {"type":"video","title":"First","url":"/Play/1"},
        {"type":"next","url":"/FMovies/latest?page=2"}
    ],"system":{"TTL":90}}));
    let first = tv(movies.clone());
    assert_eq!(server.count(), 9);
    assert_eq!(
        first["rows"],
        json!(["Nové filmy", "Obľúbené filmy", "Filmy v kurze"])
    );
    server.json(json!({"menu":(0..10).map(|i|json!({
        "type":"video","title":format!("Popular {i}"),"url":format!("/Play/{i}")
    })).collect::<Vec<_>>()}));
    let preview = tv(json!({"action":"preview"}));
    assert_eq!(preview["items"].as_array().unwrap().len(), 6);
    assert_eq!(preview["items"][0]["title"], "Popular 0");
    assert_eq!(tv(json!({"action":"current"})), first);
    assert_eq!(server.count(), 10);
    server.json(
        json!({"menu":[{"type":"video","title":"Second","url":"/Play/5"}]}),
    );
    let second = tv(json!({"action":"open","index":1}));
    assert_eq!(second["items"][0]["title"], "Second");
    assert_eq!(second["nested"], true);
    assert_eq!(tv(json!({"action":"back"}))["selected"], 1);
    let popular = tv(json!({"action":"load","tab":"movies","row":1}));
    assert_eq!(popular["items"].as_array().unwrap().len(), 10);
    assert_eq!(server.count(), 11);
    server.reply(Response::builder().status(503).body(vec![]).unwrap());
    assert_eq!(tv(json!({"action":"preview"})), json!({"items":[]}));
    assert_eq!(tv(json!({"action":"current"})), popular);
    server.json(
        json!({"menu":[{"type":"video","title":"Trending","url":"/Play/21"}]}),
    );
    let trending = tv(json!({"action":"load","tab":"movies","row":2}));
    assert_eq!(trending["items"][0]["title"], "Trending");
    assert_eq!(tv(json!({"action":"preview"})), json!({"items":[]}));
    assert_eq!(server.count(), 13);
    drop(tv);

    server.time(310);
    let mut c = server.tv(&dir);
    c.select_profile(0).unwrap();
    let mut tv = kodi::scripted(c);
    let stale = tv(movies);
    assert_eq!(stale["items"], first["items"]);
    assert_eq!(stale["stale"], true);
    assert_eq!(server.count(), 13);
    server.reply(Response::builder().status(503).body(vec![]).unwrap());
    let refresh = json!({"action":"load","tab":"movies","refresh":true});
    let failed = tv(refresh.clone());
    assert_eq!(failed["error"], "status");
    assert_eq!(failed["items"], first["items"]);
    server.json(
        json!({"menu":[{"type":"video","title":"Updated","url":"/Play/2"}]}),
    );
    let latest = tv(refresh);
    assert_eq!(latest["stale"], false);
    assert_eq!(latest["items"][0]["title"], "Updated");
}

#[test]
fn series_switch_is_atomic_and_keeps_search_and_private_routes() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut tv = kodi::scripted(viewer(&server, &dir));
    server.json(json!({"menu":[
        {"type":"dir","url":"/FGet/1","title":"One"},
        {"type":"dir","url":"/FGet/2","title":"Two","info":{"plot":"Show synopsis."}}
    ]}));
    let results = tv(json!({"action":"search","query":"Find","series":true}));
    server.json(json!({"menu":[
        {"type":"dir","url":"/FGet/2/0","info":{"season":0}},
        {"type":"dir","url":"/FGet/2/1","info":{"season":1}},
        {"type":"dir","url":"/FGet/2/2","title":"Season 02 - EN"}
    ]}));
    server.json(json!({"menu":[
        {"type":"video","url":"/Play/2/1/1","title":"Pilot","info":{"duration":2450,"plot":"First."}}
    ]}));
    let first = tv(json!({"action":"open","index":1}));
    assert_eq!(first["screen"], "series");
    assert_eq!(first["show"]["summary"], "Show synopsis.");
    assert_eq!(first["season"], 1);
    assert_eq!(first["seasons"][0]["title"], "Špeciály");
    assert_eq!(first["seasons"][2]["title"], "Séria 02");
    assert_eq!(first["items"][0]["code"], "S01E01");
    assert_eq!(first["items"][0]["name"], "Pilot");
    assert_eq!(first["items"][0]["runtime"], "41 min");
    assert_eq!(first["items"][0]["summary"], "First.");
    for private in ["/FGet", "/Play", TOKEN] {
        assert!(!first.to_string().contains(private));
    }
    let count = server.count();
    assert_eq!(tv(json!({"action":"season","index":1})), first);
    assert_eq!(server.count(), count);
    server.reply(Response::builder().status(503).body(vec![]).unwrap());
    let switch = json!({"action":"season","index":2});
    let failure = tv(switch.clone());
    assert_eq!(failure["error"], "status");
    assert_eq!(failure["items"], first["items"]);
    assert_eq!(failure["season"], 1);
    server.json(json!({"menu":[
        {"type":"video","url":"/Play/2/2/1","title":"New"},
        {"type":"video","url":"/Play/2/2/2","title":"Finale"}
    ]}));
    let next = tv(switch);
    assert_eq!(next["season"], 2);
    assert_eq!(next["items"][1]["code"], "S02E02");
    assert_eq!(next["seasons"][2]["details"], "2 epizódy");
    let back = tv(json!({"action":"back"}));
    assert_eq!(back["items"], results["items"]);
    assert_eq!(back["query"], "Find");
    assert_eq!(back["selected"], 1);

    // Direct episodes need no synthetic provider route.
    server.json(json!({"menu":[
        {"type":"video","url":"/Play/1/3/7","title":"S03E07"}
    ]}));
    let direct = tv(json!({"action":"open","index":0}));
    assert_eq!(direct["seasons"][0]["title"], "Séria 03");
    assert_eq!(direct["items"][0]["name"], "Epizóda 7");
    assert_eq!(tv(json!({"action":"back"}))["items"], results["items"]);
    assert_eq!(server.count(), count + 3);
}

#[test]
fn series_restores_the_confirmed_episode_and_keeps_other_seasons_reachable() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let client = viewer(&server, &dir);
    let menu = json!({"menu":[{"type":"dir","url":"/FGet/4","title":"Four"}]});
    let episodes = json!({"menu":[
        {"type":"video","url":"/Play/4/2/1","title":"Start"},
        {"type":"video","url":"/Play/4/2/2","title":"Finish"}
    ]});
    let show = menu::parse(&menu, &client).unwrap().remove(0);
    let items = menu::parse(&episodes, &client).unwrap();
    let episode = items[1].clone().with_show(&show, &items);
    client
        .save_progress(SearchKind::Series, &episode, Some((15_000, 60_000)))
        .unwrap();
    let mut tv = kodi::scripted(client);
    server.json(menu);
    tv(json!({"action":"search","query":"Four","series":true}));
    server.json(json!({"menu":[
        {"type":"dir","url":"/FGet/4/1","info":{"season":1}},
        {"type":"dir","url":"/FGet/4/2","info":{"season":2}}
    ]}));
    server.reply(Response::builder().status(503).body(vec![]).unwrap());
    let missing = tv(json!({"action":"open","index":0}));
    assert_eq!(missing["screen"], "series");
    assert_eq!(missing["season"], 1);
    assert_eq!(missing["error"], "status");
    assert_eq!(missing["items"], json!([]));
    server.json(json!({"menu":[
        {"type":"video","url":"/Play/4/1/1","title":"Pilot"}
    ]}));
    assert_eq!(
        tv(json!({"action":"season","index":0}))["items"][0]["name"],
        "Pilot"
    );
    server.json(episodes);
    let resumed = tv(json!({"action":"season","index":1}));
    assert_eq!(resumed["selected"], 1);
    assert_eq!(resumed["items"][1]["progress"], 25);
    tv(json!({"action":"back"}));
    let reopened = tv(json!({"action":"open","index":0}));
    assert_eq!(reopened["season"], 1);
    assert_eq!(reopened["selected"], 1);
    assert_eq!(reopened["items"], resumed["items"]);
}

#[test]
fn nested_series_sources_and_resume_use_only_the_confirmed_original() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut tv = kodi::scripted(viewer(&server, &dir));
    server.json(
        json!({"menu":[{"type":"dir","url":"/FSeries","title":"Series"}]}),
    );
    server.json(
        json!({"menu":[{"type":"dir","url":"/FSeries/latest","title":"New"}]}),
    );
    server
        .json(json!({"menu":[{"type":"dir","url":"/FGet/a","title":"One"}]}));
    let series = json!({"action":"load","tab":"series"});
    tv(series.clone());
    server.json(
        json!({"menu":[{"type":"dir","url":"/FGet/a/1","info":{"season":1}}]}),
    );
    let open = json!({"action":"open","index":0});
    let pilot = json!({"type":"video","url":"/Play/a/1/1","title":"Pilot"});
    let second = json!({"type":"video","url":"/Play/a/1/2","title":"Second"});
    server.json(json!({"menu":[pilot,second]}));
    let episodes = tv(open.clone());
    assert_eq!(episodes["screen"], "series");
    assert_eq!(episodes["heading"], "One");
    assert_eq!(episodes["season"], 0);
    assert_eq!(episodes["seasons"][0]["title"], "Séria 01");
    assert_eq!(episodes["seasons"][0]["details"], "2 epizódy");
    assert_eq!(episodes["items"][0]["title"], "S01E01  ·  Pilot");
    server.json(json!({"menu":[second,pilot]}));
    assert_eq!(tv(json!({"action":"refresh","index":0}))["selected"], 1);
    assert_eq!(server.count(), 12);
    let hd = json!({"provider":"kraska","url":"/source-1","quality":"1080p"});
    let uhd = json!({"provider":"kraska","url":"/source-2","quality":"2160p","vinfo":"DV","linfo":["sk","cs"],"ainfo":"TrueHD"});
    server.json(json!({"strms":[hd,uhd,{"provider":"kraska","url":"/source-3","transcoded":true}]}));
    let play = json!({"action":"play","index":0});
    let pick = json!({"action":"open","index":1});
    let sources = tv(pick.clone());
    assert_eq!(sources["screen"], "sources");
    assert_eq!(sources["items"].as_array().unwrap().len(), 2);
    assert_eq!(sources["items"][1]["title"], "4K DV");
    assert!(!sources.to_string().contains("/source"));
    assert_eq!(tv(json!({"action":"back"}))["selected"], 1);
    assert_eq!(tv(pick), sources);
    assert_eq!(server.count(), 13);
    server.json(json!({"strms":[uhd,hd]}));
    assert_eq!(tv(json!({"action":"refresh","index":1}))["selected"], 0);
    server.reply(Response::builder().status(503).body(vec![]).unwrap());
    let failure = tv(play.clone());
    assert_eq!(failure["screen"], "sources");
    assert_eq!(failure["error"], "status");
    let descriptor =
        json!({"url":"https://s01.kra.sk/example.mkv?sig=private"});
    server.json(descriptor.clone());
    let playback = tv(play.clone());
    assert_eq!(playback["screen"], "playback");
    assert!(
        playback["url"].as_str().unwrap().starts_with("http://127.0.0.1:")
    );
    assert!(!playback.to_string().contains("private"));
    assert_eq!(server.count(), 16);
    assert_eq!(
        server.0.lock().unwrap().calls[15].uri().path(),
        "/kodi/source-2"
    );
    let stop = json!({"action":"progress","position":15,"duration":60,"ended":false,"stop":true});
    assert_eq!(tv(stop.clone()), json!({}));
    let current = tv(json!({"action":"current"}));
    assert_eq!(current["nested"], true);
    assert_eq!(current["row"], 1);
    assert_eq!(current["selected"], 1);
    assert_eq!(current["items"][1]["progress"], 25);
    let resume = tv(series.clone());
    assert_eq!(resume["heading"], "Pokračovať v sledovaní");
    assert_eq!(resume["items"][0]["progress"], 25);
    assert!(resume["items"][0]["title"].as_str().unwrap().contains("One"));
    tv(json!({"action":"leave"}));
    tv(json!({"action":"select","index":1}));
    assert_eq!(tv(series.clone())["heading"], "Nové seriály");
    tv(json!({"action":"leave"}));
    tv(json!({"action":"select","index":0}));
    tv(series);
    tv(open);
    server.json(descriptor);
    assert_eq!(tv(play)["resume"], 15);
    tv(
        json!({"action":"progress","position":60,"duration":60,"ended":true,"stop":true}),
    );
    let returned = tv(json!({"action":"current"}));
    assert_eq!(returned["heading"], "Nové seriály");
    assert_eq!(server.count(), 17);
    drop(tv);
    let bytes = fs::read(dir.path().join("stream-cinema.sqlite")).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("sig=private"));
}

#[test]
fn library_rows_and_preview_stay_local_and_viewer_scoped() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let c = viewer(&server, &dir);
    let first = menu::parse(
        &json!({"menu":[{"type":"video","title":"Saved","url":"/Play/8"}]}),
        &c,
    )
    .unwrap()
    .remove(0);
    c.library().unwrap().toggle(0, &first).unwrap();
    c.library().unwrap().name(None, "Family").unwrap();
    let mut tv = kodi::scripted(c);
    let library = json!({"action":"load","tab":"library"});
    let first = tv(library.clone());
    assert_eq!(first["rows"], json!(["Family", "Watch later"]));
    assert_eq!(first["items"], json!([]));
    let preview = tv(json!({"action":"preview"}));
    assert_eq!(preview["items"][0]["title"], "Saved");
    let saved = tv(json!({"action":"load","tab":"library","row":1}));
    assert_eq!(preview["items"], saved["items"]);
    tv(json!({"action":"select","index":1}));
    assert_eq!(tv(library)["items"], json!([]));
    assert_eq!(server.count(), 6);
}

#[test]
fn source_refresh_withdrawal_and_preview_expiry_revoke_old_actions() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut tv = kodi::scripted(viewer(&server, &dir));
    server.json(page());
    server.json(json!({"menu":[
        {"type":"dir","url":"/FMovies/latest","title":"New"},
        {"type":"dir","url":"/FMovies/popular","title":"Popular"}
    ]}));
    server.json(
        json!({"menu":[{"type":"video","title":"First","url":"/Play/1"}]}),
    );
    tv(json!({"action":"load","tab":"movies"}));
    server.json(json!({"strms":[{"provider":"kraska","url":"/original","quality":"1080p"}]}));
    let open = json!({"action":"open","index":0});
    assert_eq!(tv(open.clone())["screen"], "sources");
    server.json(json!({"strms":[]}));
    let refresh = tv(json!({"action":"refresh","index":0}));
    assert_eq!(refresh["screen"], "catalog");
    assert_eq!(refresh["error"], "no_stream");
    assert_eq!(tv(json!({"action":"play","index":0}))["error"], "unsupported");
    server.json(json!({"error":403}));
    assert_eq!(
        tv(json!({"action":"preview"})),
        json!({"screen":"login","error":"expired"})
    );
    assert_eq!(tv(open)["screen"], "login");
    assert_eq!(server.count(), 12);
}

#[test]
fn search_is_explicit_paged_and_scoped_to_the_viewer() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut tv = kodi::scripted(viewer(&server, &dir));
    let search =
        |q: &str, series| json!({"action":"search","query":q,"series":series});
    let tab = json!({"action":"load","tab":"search"});
    let initial = tv(tab.clone());
    assert_eq!(initial["recent"], json!([]));
    assert_eq!(initial["items"], json!([]));
    assert_eq!(tv(search("  ", true))["series"], true);
    assert_eq!(tv(search(&"a".repeat(101), false))["error"], "unsupported");
    assert_eq!(server.count(), 6);

    server.json(json!({"menu":[
        {"type":"video","title":"A film","url":"/Play/1"},
        {"type":"next","url":"/Search/search-movies?page=2"}
    ],"system":{"TTL":90}}));
    let first = tv(search("  Šíp & tieň  ", false));
    assert_eq!(first["query"], "Šíp & tieň");
    assert_eq!(first["heading"], "Filmy · Šíp & tieň");
    assert_eq!(first["recent"], json!(["Šíp & tieň"]));
    assert_eq!(first["items"][0]["title"], "A film");
    assert!(!first.to_string().contains("/Search"));
    assert!(!first.to_string().contains("/Play"));
    assert_eq!(tv(search("Šíp & tieň", false)), first);
    assert_eq!(server.count(), 7);

    server.json(json!({"menu":[
        {"type":"video","title":"Second film","url":"/Play/2"}
    ]}));
    let second = tv(json!({"action":"open","index":1}));
    assert_eq!(second["nested"], true);
    assert_eq!(second["items"][0]["title"], "Second film");
    assert_eq!(second["recent"], first["recent"]);
    assert_eq!(tv(json!({"action":"back"}))["selected"], 1);

    server.reply(Response::builder().status(503).body(vec![]).unwrap());
    let failed = tv(search("Missing", true));
    assert_eq!(failed["error"], "status");
    assert_eq!(failed["items"], first["items"]);
    assert_eq!(failed["series"], false);
    assert_eq!(failed["recent"], first["recent"]);

    server.json(json!({"menu":[
        {"type":"dir","title":"A series","url":"/FGet/a"}
    ]}));
    let shows = tv(search("Drama", true));
    assert_eq!(shows["series"], true);
    assert_eq!(shows["items"][0]["folder"], true);
    assert_eq!(shows["recent"], json!(["Drama", "Šíp & tieň"]));
    assert_eq!(
        server.0.lock().unwrap().calls[9].uri().path(),
        "/kodi/Search/search-series"
    );
    server.json(json!({"menu":[
        {"type":"video","title":"Pilot","url":"/Play/a/1/1"}
    ]}));
    let episodes = tv(json!({"action":"open","index":0}));
    assert_eq!(episodes["screen"], "series");
    assert_eq!(episodes["show"]["title"], "A series");
    assert_eq!(episodes["items"][0]["code"], "S01E01");
    assert_eq!(tv(json!({"action":"back"})), shows);
    let other = tv(json!({"action":"load","tab":"library"}));
    assert!(other.get("query").is_none());
    assert_eq!(tv(tab.clone()), shows);
    let cleared = tv(search("", false));
    assert_eq!(cleared["recent"], shows["recent"]);
    assert_eq!(cleared["items"], json!([]));
    assert_eq!(server.count(), 11);
    tv(json!({"action":"leave"}));
    tv(json!({"action":"select","index":1}));
    assert_eq!(tv(tab.clone())["recent"], json!([]));
    tv(json!({"action":"leave"}));
    tv(json!({"action":"select","index":0}));
    assert_eq!(tv(tab)["recent"], shows["recent"]);
}

#[test]
fn bookmarks_use_the_displayed_key_and_keep_library_rows_and_focus() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut tv = kodi::scripted(viewer(&server, &dir));
    let library = json!({"action":"load","tab":"library"});
    let collections = |key: &Value| json!({"action":"collections","key":key});
    let toggle = |key: &Value, revision, index| json!({"action":"bookmark","key":key,"revision":revision,"index":index});
    server.json(json!({"menu":[
        {"type":"video","title":"One","url":"/Play/1"},
        {"type":"video","title":"Two","url":"/Play/2"},
        {"type":"next","url":"/Search/search-movies?page=2"}
    ]}));
    let page = tv(json!({"action":"search","query":"Test","series":false}));
    let first = &page["items"][0]["key"];
    let second = &page["items"][1]["key"];
    assert_eq!(page["items"][1]["canBookmark"], true);
    assert_eq!(page["items"][1]["saved"], false);
    assert_eq!(page["items"][2]["canBookmark"], false);
    assert_eq!(
        tv(collections(&page["items"][2]["key"]))["error"],
        "unsupported"
    );
    let picker = tv(collections(second));
    assert_eq!(picker["membership"], json!([false]));
    assert_eq!(picker["revision"], 0);
    assert_eq!(picker["title"], "Two");
    assert!(!picker.to_string().contains("/Play"));
    let saved = tv(toggle(second, 0, 0));
    assert_eq!(saved["selected"], 1);
    assert_eq!(saved["items"][1]["saved"], true);
    assert_eq!(tv(toggle(first, 0, 0))["error"], "library_changed");
    assert_eq!(tv(toggle(&json!("gone"), 1, 0))["error"], "library_changed");
    assert_eq!(tv(toggle(first, 1, 0))["items"][0]["saved"], true);
    let list = tv(library.clone());
    assert_eq!(list["collectionCount"], 2);
    assert_eq!(&list["items"][1]["key"], first);
    let create = |name: &str, revision| json!({"action":"bookmark","key":first,"revision":revision,"name":name});
    let inserted = tv(create("  Relax  ", 2));
    assert_eq!(inserted["row"], 1);
    assert_eq!(inserted["selected"], 1);
    assert_eq!(inserted["collection"], list["collection"]);
    assert_eq!(inserted["rows"][0], "Relax");
    assert_eq!(tv(collections(first))["membership"], json!([true, true]));
    assert_eq!(tv(create("relax", 3))["error"], "collection_name");
    let removed = tv(toggle(first, 3, 1));
    assert_eq!(removed["collectionCount"], 1);
    assert_eq!(removed["selected"], 0);
    assert_eq!(&removed["items"][0]["key"], second);
    let search = tv(json!({"action":"load","tab":"search"}));
    assert_eq!(search["items"][0]["saved"], true);
    assert_eq!(tv(toggle(first, 4, 0))["items"][0]["saved"], false);
    tv(json!({"action":"leave"}));
    tv(json!({"action":"select","index":1}));
    assert_eq!(tv(library)["collectionCount"], 0);
    assert_eq!(server.count(), 7);
}

#[test]
fn split_view_bookmarks_the_show_and_updates_the_parent_collection() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut tv = kodi::scripted(viewer(&server, &dir));
    server.json(json!({"menu":[
        {"type":"dir","title":"Show","url":"/FGet/a"}
    ]}));
    let page = tv(json!({"action":"search","query":"Show","series":true}));
    let key = &page["items"][0]["key"];
    let toggle = |revision| json!({"action":"bookmark","key":key,"revision":revision,"index":0});
    let pilot = json!({"menu":[
        {"type":"video","title":"Pilot","url":"/Play/a/1/1"}
    ]});
    let open = json!({"action":"open","index":0});
    server.json(pilot.clone());
    let split = tv(open.clone());
    assert_eq!(&split["show"]["key"], key);
    assert_eq!(split["show"]["canBookmark"], true);
    assert_eq!(split["items"][0]["canBookmark"], false);
    let wrong =
        tv(json!({"action":"collections","key":split["items"][0]["key"]}));
    assert_eq!(wrong["error"], "library_changed");
    let saved = tv(toggle(0));
    assert_eq!(saved["show"]["saved"], true);
    assert_eq!(saved["screen"], "series");
    assert_eq!(tv(json!({"action":"back"}))["items"][0]["saved"], true);
    let library = tv(json!({"action":"load","tab":"library"}));
    assert_eq!(library["collectionCount"], 1);
    assert_eq!(library["items"][0]["title"], "Show");
    server.json(pilot);
    assert_eq!(tv(open)["screen"], "series");
    let removed = tv(toggle(1));
    assert_eq!(removed["screen"], "series");
    assert_eq!(removed["show"]["saved"], false);
    assert_eq!(removed["collectionCount"], 0);
    assert_eq!(tv(json!({"action":"back"}))["items"], json!([]));
}
