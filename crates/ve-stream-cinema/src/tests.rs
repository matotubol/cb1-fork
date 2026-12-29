//! Scripted exchanges. No DNS, sockets, real identities or service calls.
use std::{
    collections::VecDeque,
    fs,
    sync::{Arc, Mutex},
};

use serde_json::json;
use tempfile::{TempDir, tempdir};
use ureq::http::{Request, Response};

use super::*;

mod service;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const UA: &str = "Kodi/22.0 (X11; Linux x86_64) VideoEngine App_Bitness/64 Version/22.0-test";

#[derive(Default)]
struct Script {
    now: u64,
    replies: VecDeque<Response<Vec<u8>>>,
    calls: Vec<Request<Vec<u8>>>,
}

#[derive(Clone, Default)]
struct Server(Arc<Mutex<Script>>);

impl http::Transport for Server {
    fn now(&self) -> u64 {
        self.0.lock().unwrap().now
    }

    fn exchange(
        &mut self,
        req: Request<Vec<u8>>,
    ) -> Result<Response<Vec<u8>>> {
        let mut script = self.0.lock().unwrap();
        script.calls.push(req);
        Ok(script.replies.pop_front().expect("unexpected network request"))
    }
}

impl Server {
    fn client(&self, dir: &TempDir) -> Client {
        let mut client = Client::open(dir.path()).unwrap();
        client.transport = Box::new(self.clone());
        client
    }

    fn time(&self, now: u64) {
        self.0.lock().unwrap().now = now;
    }

    fn reply(&self, response: Response<Vec<u8>>) {
        self.0.lock().unwrap().replies.push_back(response);
    }

    fn json(&self, value: Value) {
        self.reply(Response::new(value.to_string().into_bytes()));
    }

    fn count(&self) -> usize {
        self.0.lock().unwrap().calls.len()
    }

    fn login(&self) {
        self.json(json!({"session_id":"session+id"}));
        self.active();
    }

    fn active(&self) {
        self.json(
            json!({"data":{"subscribed_until":"valid","days_left":"14"}}),
        );
    }

    fn backup(&self, contents: &str) {
        self.json(json!({"data":[{"name":"old-sc.json","ident":"wrong"},{"name":"sc.json","ident":"file"}]}));
        self.json(
            json!({"data":{"link":"https://s02.kra.sk/private?q=secret"}}),
        );
        self.reply(Response::new(contents.as_bytes().to_vec()));
    }
}

fn settings(dir: &TempDir, password: &str, create: bool) {
    fs::write(dir.path().join("settings.json"), json!({
        "username":"test-account", "password":password, "kodi_user_agent":UA,
        "requests_version":"2.32.3", "create_backup":create
    }).to_string()).unwrap();
}

fn page() -> Value {
    json!({"menu":[{"title":"Films","type":"dir","url":"/FMovies?ge=1&co=2"}]})
}

#[test]
fn history_is_private_persistent_and_independent_of_cached_shelves() {
    use SearchKind::{Movies, Series};
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    let items = menu::parse(
        &json!({"menu":[
            {"type":"video","title":"First","url":"/Play/1"},
            {"type":"video","title":"Second","url":"/Play/2"},
            {"type":"dir","title":"Show","url":"/FGet/4",
             "art":{"poster":"https://img.stream-cinema.online/show.jpg"}},
            {"type":"video","title":"Pilot","url":"/Play/4/1/1"},
            {"type":"video","title":"Finale","url":"/Play/opaque",
             "info":{"season":"1","episode":2}}
        ]}),
        &c,
    )
    .unwrap();
    let first = &items[0];
    let time = Some((12_345, 90_000));
    let remote = [([31; 32], 2470000000), ([32; 32], 2470000001)];
    let names = [(remote[0].0, "Mato’s iPhone".to_owned())];
    assert_eq!(c.remember_remotes(&remote, &names), Err(Error::Login));
    assert_eq!(c.save_progress(Movies, first, time), Err(Error::Login));
    server.login();
    c.subscription().unwrap();
    assert!(!c.has_progress(Movies).unwrap());
    c.db.save("remote", &Some((c.owner().unwrap(), remote[0].0, remote[0].1)))
        .unwrap();
    assert_eq!(c.remembered_remotes().unwrap(), &remote[..1]);
    assert!(c.remote_names().unwrap().is_empty());
    c.remember_remotes(&remote, &names).unwrap();
    assert_eq!(
        c.save_progress(Movies, first, Some((5, 5))),
        Err(Error::Unsupported)
    );
    c.save_progress(Movies, first, time).unwrap();
    c.save_progress(Movies, &items[1], time).unwrap();
    c.save_progress(Movies, first, Some((33_333, 90_000))).unwrap();
    assert!(!c.has_progress(Series).unwrap());
    let episode =
        |i: usize| items[i].clone().with_show(&items[2], &items[3..]);
    c.save_progress(Series, &episode(3), time).unwrap();
    assert_eq!(c.episode_progress(&items[2], &items[4..]).unwrap(), None);
    let (index, progress) =
        c.episode_progress(&items[2], &items[3..]).unwrap().unwrap();
    assert_eq!(index, 0);
    assert_eq!(progress.position_ms, 12_345);
    drop(c);
    let c = server.client(&dir);
    let movies = c.continue_watching(Movies).unwrap();
    assert_eq!(c.remembered_remotes().unwrap(), remote);
    assert_eq!(c.remote_names().unwrap(), names);
    assert_eq!(movies.len(), 2);
    assert!(movies[0].same_entry(first));
    assert_eq!(movies[0].progress().unwrap().position_ms, 33_333);
    let shows = c.continue_watching(Series).unwrap();
    let pilot = &shows[0];
    assert_eq!(pilot.labels().name, "Show");
    assert_eq!(pilot.artwork_key(), items[2].artwork_key());
    assert!(pilot.same_entry(&items[3]));
    assert!(pilot.progress().unwrap().more_episodes);
    assert_eq!(pilot.progress().unwrap().episode, Some((1, 1)));
    let history = c.history().unwrap();
    assert_eq!(
        history.resume_points(&items).unwrap(),
        [
            movies[0].progress(),
            movies[1].progress(),
            pilot.progress(),
            None,
            None
        ]
    );
    assert_eq!(history.resume(&items[2]).unwrap().as_ref(), Some(pilot));
    assert_eq!(history.resume_points(&shows).unwrap(), [None]);
    let mut sparse = items[2].clone();
    sparse.cached_poster_key = sparse.artwork_key();
    sparse.poster = None;
    let resumed = items[3].clone().with_show(&sparse, &items[3..]);
    c.save_progress(Series, &resumed, time).unwrap();
    let saved = c.continue_watching(Series).unwrap();
    assert!(saved[0].poster.is_none());
    assert_eq!(saved[0].artwork_key(), items[2].artwork_key());
    c.save_progress(Series, &episode(4), time).unwrap();
    let shows = c.continue_watching(Series).unwrap();
    assert_eq!(shows.len(), 1);
    assert!(!shows[0].progress().unwrap().more_episodes);
    assert_eq!(shows[0].progress().unwrap().episode, Some((1, 2)));
    c.save_progress(Series, &shows[0], None).unwrap();
    assert_eq!(c.episode_progress(&items[2], &items[3..]).unwrap(), None);
    assert!(!c.has_progress(Series).unwrap());
    assert_eq!(server.count(), 2);
    drop(c);
    fs::write(
        dir.path().join("settings.json"),
        r#"{"username":"other","password":"pw"}"#,
    )
    .unwrap();
    let mut c = server.client(&dir);
    server.login();
    c.subscription().unwrap();
    assert!(c.continue_watching(Movies).unwrap().is_empty());
    assert!(c.remembered_remotes().unwrap().is_empty());
    assert!(c.remote_names().unwrap().is_empty());
    drop(c);
    settings(&dir, "changed", false);
    let mut c = server.client(&dir);
    assert!(c.continue_watching(Movies).unwrap().is_empty());
    server.login();
    c.subscription().unwrap();
    assert_eq!(c.continue_watching(Movies).unwrap(), movies);
    assert_eq!(c.remembered_remotes().unwrap(), remote);
    assert_eq!(c.remote_names().unwrap(), names);
    c.remember_remotes(&[], &[]).unwrap();
    assert!(c.remote_names().unwrap().is_empty());
    assert!(c.remembered_remotes().unwrap().is_empty());
}

#[test]
fn confirmed_search_uses_kodi_ids_headers_and_server_ttl() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    assert!(c.search(SearchKind::Movies, " \n ").unwrap().is_empty());
    assert_eq!(server.count(), 0);

    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    let query = "Ž &+?#%/A=1";
    server.json(json!({"system":{"TTL":"20"},"menu":[
        {"type":"video","title":"A film","url":"/Play/1"}
    ]}));
    let movies = c.search(SearchKind::Movies, query).unwrap();
    assert_eq!(movies[0].title(), "A film");
    assert!(!movies[0].is_folder());
    assert!(movies[0].temporary_art);
    let first = server.count();
    server.time(19);
    c.search(SearchKind::Movies, query).unwrap();
    assert_eq!(server.count(), first);

    server.json(json!({"menu":[
        {"type":"dir","title":"A show","url":"/FGet/4"},
        {"type":"next","url":"/Search/search-series?page=2"}
    ]}));
    let series = c.search(SearchKind::Series, query).unwrap();
    assert_eq!(server.count(), first + 1);
    assert_eq!(series.len(), 2);
    assert!(series[0].is_folder() && series[1].is_next());
    assert!(series.iter().all(|i| i.temporary_art));
    {
        let script = server.0.lock().unwrap();
        for (request, id) in script.calls[first - 1..]
            .iter()
            .zip(["search-movies", "search-series"])
        {
            assert_eq!(request.method(), "GET");
            assert_eq!(request.uri().path(), format!("/kodi/Search/{id}"));
            assert_eq!(
                request.uri().query().unwrap(),
                format!(
                    "DV=1&HDR=1&id={id}&lang=sk&old=1&pro=kraska&search=%C5%BD+%26%2B%3F%23%25%2FA%3D1&skin=skin.estuary&uid={}&ver=2.0",
                    c.state.uid
                )
            );
            assert_eq!(
                request.headers()["User-Agent"],
                format!("{UA} (sk; ver{VERSION})")
            );
            assert_eq!(request.headers()["X-Uuid"], c.state.uid);
            assert_eq!(request.headers()["X-AUTH-TOKEN"], TOKEN);
        }
    }

    // The prepared-menu window must not override a short search TTL.
    server.time(20);
    server.json(json!({"menu":[]}));
    assert!(c.search(SearchKind::Movies, query).unwrap().is_empty());
    assert_eq!(server.count(), first + 2);
    c.search(SearchKind::Series, query).unwrap();
    assert_eq!(server.count(), first + 2);
    server.json(
        json!({"menu":[{"type":"dir","url":"/FGet/8","title":"Other show"}]}),
    );
    let next = c.enter(&series[1]).unwrap();
    assert_eq!(next[0].title(), "Other show");
    assert!(next[0].temporary_art);
    assert_eq!(server.count(), first + 3);
}

#[test]
fn single_season_redirect_is_cached_under_the_selected_show() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    c.static_menu = json!({
        "/Search/search-series?id=search-series&search=Silent+Night":
            {"menu":[{"type":"dir","title":"Silent Night","url":"/FGet/abc123"}]}
    });
    let shows = c.search(SearchKind::Series, "Silent Night").unwrap();
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    c.authorize().unwrap();
    let before = server.count();
    let season = c.prepare("/FGet/abc123/1", &[]).unwrap();
    server.reply(
        Response::builder()
            .status(302)
            .header("Location", &season)
            .body(vec![])
            .unwrap(),
    );
    let rows = (1..=6).map(|n| json!({
        "type":"video", "url":format!("/Play/abc123/1/{n}"),
        "info":{"season":1,"episode":n,"duration":2500,"mediatype":"episode"}
    })).collect::<Vec<_>>();
    server.json(json!({"menu":rows}));
    let episodes = c.enter(&shows[0]).unwrap();
    assert_eq!(episodes.len(), 6);
    assert_eq!(episodes[5].episode(), Some((1, 6)));
    assert!(episodes.iter().all(|i| !i.is_folder()));
    assert_eq!(c.enter(&shows[0]).unwrap(), episodes);
    let script = server.0.lock().unwrap();
    let requests = &script.calls[before..];
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].uri().path(), "/kodi/FGet/abc123");
    assert_eq!(requests[1].uri().path(), "/kodi/FGet/abc123/1");
    assert!(requests[0].uri().query() == requests[1].uri().query());
    assert!(requests[0].headers() == requests[1].headers());
    assert!(requests[1].headers().contains_key("X-AUTH-TOKEN"));
}

#[test]
fn season_redirect_cannot_change_origin_show_or_query_or_chain() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    c.authorize().unwrap();
    let url = c.prepare("/FGet/abc123", &[]).unwrap();
    let target = c.prepare("/FGet/abc123/1", &[]).unwrap();
    let redirect = |location: &str| {
        server.reply(
            Response::builder()
                .status(302)
                .header("Location", location)
                .body(Vec::new())
                .unwrap(),
        );
    };
    for location in [
        target.replace(BASE, "https://other.invalid/kodi"),
        target.replace("https:", "http:"),
        target.replace("abc123", "other"),
        target.replace("FGet", "Play"),
        format!("{target}&other=1"),
        url.clone(),
    ] {
        let before = server.count();
        redirect(&location);
        assert_eq!(c.request_api(&url, true), Err(Error::Status(302)));
        assert_eq!(server.count(), before + 1);
    }
    let before = server.count();
    redirect(&target);
    assert_eq!(c.request_api(&url, false), Err(Error::Status(302)));
    assert_eq!(server.count(), before + 1);
    redirect(
        target
            .strip_prefix(BASE)
            .map(|path| format!("/kodi{path}"))
            .unwrap()
            .as_str(),
    );
    redirect(&target);
    assert_eq!(c.request_api(&url, true), Err(Error::Status(302)));
    assert_eq!(server.count(), before + 3);
}

#[test]
fn series_bookmarks_ignore_release_numbers_on_show_folders() {
    let dir = tempdir().unwrap();
    let c = Server::default().client(&dir);
    let items = menu::parse(
        &json!({"menu":[
            {"type":"dir","title":"Stars","url":"/FGet/2",
             "info":{"mediatype":"tvshow","season":2,"episode":3}},
            {"type":"hpdir","title":"Stars","url":"/FGet/2/?sort=latest",
             "season":"2","episode":3},
            {"type":"dir","title":"Stars","url":"/show",
             "mediatype":"series","season":1},
            {"type":"dir","title":"Specials","url":"/FGet/2/0","season":0},
            {"type":"dir","title":"Season 1","url":"/FGet/2/1"},
            {"type":"dir","title":"Season 2","url":"/seasons",
             "info":{"mediatype":"season"}},
            {"type":"video","title":"Pilot","url":"/Play/2/1/1"},
            {"type":"video","title":"Extra","url":"/Play/opaque",
             "info":{"mediatype":"episode"}}
        ]}),
        &c,
    )
    .unwrap();
    assert_eq!(items.len(), 8);
    for show in &items[..3] {
        assert!(show.can_bookmark());
        assert_eq!(show.season(), None);
        assert_eq!(show.episode_count(), None);
    }
    assert!(items[3..].iter().all(|i| !i.can_bookmark()));
}

#[test]
fn series_folders_preserve_specials_and_temporary_artwork() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut c = server.client(&dir);
    c.static_menu = json!({
        "/":{"menu":[
            {"type":"dir","title":"New shows","url":"/FSeries/Latest/?sort=popular"},
            {"type":"next","url":"/FSeries/latest?page=2"}
        ]},
        "/Search/search-series?id=search-series&search=Example":
            {"menu":[{"type":"dir","title":"Example","url":"/FGet/22"}]},
        "/FSeries/Latest/?sort=popular":
            {"menu":[{"type":"dir","title":"Example","url":"/FGet/22"}]},
        "/FGet/22":{"menu":[
            {"type":"dir","url":"/FGet/22/0","mediatype":"season","season":0,
             "info":{"season":0,"episode":5}}
        ]},
        "/FGet/22/0":{"menu":[
            {"type":"video","url":"/Play/22/0/1","info":{"season":"0","episode":1}}
        ]}
    });
    let root = c.home().unwrap();
    assert!(root[0].is_collection("latest"));
    assert!(!root[0].is_collection("popular"));
    assert!(!root[1].is_collection("latest"));
    let plain_next = &root[1];
    assert!(!plain_next.temporary_art);
    for shows in [
        c.search(SearchKind::Series, "Example").unwrap(),
        c.collection(&root[0]).unwrap(),
    ] {
        let mut seasons = c.enter(&shows[0]).unwrap();
        assert!(seasons[0].is_folder() && seasons[0].temporary_art);
        assert_eq!(seasons[0].title(), "Season 0");
        assert_eq!(seasons[0].episode_count(), Some(5));
        seasons[0].remember_episode_count(std::slice::from_ref(plain_next));
        assert_eq!(seasons[0].episode_count(), Some(5));
        let episodes = c.enter(&seasons[0]).unwrap();
        assert_eq!(episodes[0].episode_count(), None);
        assert!(!episodes[0].is_folder());
        assert!(episodes[0].temporary_art);
        assert_eq!(episodes[0].title(), "S00E01");
    }
    assert_eq!(server.count(), 0);
}

#[test]
fn login_backup_headers_and_reopen_from_sqlite() {
    let dir = tempdir().unwrap();
    settings(&dir, "private-password", false);
    let server = Server::default();
    let mut client = server.client(&dir);
    assert_eq!(Client::open(dir.path()).unwrap_err(), Error::Busy);
    assert_eq!(server.count(), 0);
    server.login();
    server.backup(&format!(" {TOKEN}\n"));
    server.json(json!({"ok":true}));
    server.json(page());
    let root = client.home().unwrap();
    let uid = client.state.uid.clone();
    assert_eq!(client.subscription(), Ok(Subscription::Active(Some(14))));
    assert_eq!(root[0].title(), "Films");
    assert_eq!(server.count(), 7);
    {
        let calls = &server.0.lock().unwrap().calls;
        let routes: Vec<_> = calls
            .iter()
            .map(|r| (r.method().as_str(), r.uri().path()))
            .collect();
        assert_eq!(
            routes,
            [
                ("POST", "/api/user/login"),
                ("POST", "/api/user/info"),
                ("POST", "/api/file/list"),
                ("POST", "/api/file/download"),
                ("GET", "/private"),
                ("POST", "/kodi/auth/token/update"),
                ("GET", "/kodi/"),
            ]
        );
        for req in calls {
            assert_eq!(req.headers()["Accept"], "*/*");
            assert_eq!(req.headers()["Accept-Encoding"], "gzip, deflate");
            assert_eq!(req.headers()["Connection"], "keep-alive");
        }
        for req in &calls[..5] {
            assert_eq!(req.headers()["user-agent"], "python-requests/2.32.3");
            assert!(!req.headers().contains_key("X-AUTH-TOKEN"));
            assert!(!req.headers().contains_key("X-Uuid"));
        }
        let body = |i: usize| {
            serde_json::from_slice::<Value>(calls[i].body()).unwrap()
        };
        assert_eq!(calls[0].headers()["Content-Type"], "application/json");
        assert_eq!(
            body(0),
            json!({"data":{"username":"test-account","password":"private-password"}})
        );
        assert_eq!(body(1), json!({"session_id":"session+id"}));
        assert_eq!(
            body(2),
            json!({"session_id":"session+id","data":{"parent":null,"filter":"sc.json"}})
        );
        assert_eq!(
            body(3),
            json!({"session_id":"session+id","data":{"ident":"file"}})
        );
        assert_eq!(calls[4].uri(), "https://s02.kra.sk/private?q=secret");
        for req in &calls[5..] {
            assert_eq!(
                req.headers()["User-Agent"],
                format!("{UA} (sk; ver2.6.10.3+k19)")
            );
            assert_eq!(req.headers()["X-Uuid"], uid);
            assert!(req.body().is_empty());
        }
        assert!(!calls[5].headers().contains_key("X-AUTH-TOKEN"));
        assert_eq!(
            calls[5].uri().query().unwrap(),
            format!(
                "DV=1&HDR=1&krt=session%2Bid&lang=sk&old=1&pro=kraska&skin=skin.estuary&token={TOKEN}&uid={uid}&ver=2.0"
            )
        );
        assert_eq!(calls[6].headers()["X-AUTH-TOKEN"], TOKEN);
        assert_eq!(
            calls[6].uri().query().unwrap(),
            format!(
                "DV=1&HDR=1&lang=sk&old=1&pro=kraska&skin=skin.estuary&uid={uid}&ver=2.0"
            )
        );
    }
    assert_eq!(format!("{client:?}"), "Client { .. }");
    drop(client);
    let db = fs::read(dir.path().join("stream-cinema.sqlite")).unwrap();
    assert!(!String::from_utf8_lossy(&db).contains("private-password"));
    let mut reopened = server.client(&dir);
    assert_eq!(reopened.state.uid, uid);
    server.time(301);
    let cached = reopened.home().unwrap();
    assert_eq!(server.count(), 7);
    server.json(page());
    reopened.enter(&cached[0]).unwrap();
    assert_eq!(server.count(), 8);
    assert_eq!(
        server.0.lock().unwrap().calls[7].headers()["X-AUTH-TOKEN"],
        TOKEN
    );
    drop(reopened);
    settings(&dir, "changed", false);
    let mut changed = server.client(&dir);
    server.json(json!({"error":"bad password"}));
    assert_eq!(changed.home().unwrap_err(), Error::Login);
    assert_eq!(changed.home().unwrap_err(), Error::Login);
    assert_eq!(server.count(), 9);
}

#[test]
fn prepared_window_and_api_ttl_have_independent_boundaries() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    server.json(page());
    c.home().unwrap();
    server.time(300);
    c.home().unwrap();
    server.time(301);
    c.home().unwrap();
    server.time(3600);
    let mut short = page();
    short["system"] = json!({"TTL":"10"});
    server.json(short);
    c.home().unwrap();
    server.time(3900);
    c.home().unwrap();
    assert_eq!(server.count(), 8);
    server.time(3901);
    server.json(json!({"menu":[],"system":{"TTL":2}}));
    assert!(c.home().unwrap().is_empty());
    server.time(3902);
    c.home().unwrap();
    server.time(3903);
    server.json(page());
    c.home().unwrap();
    assert_eq!(server.count(), 10);
    server.time(7502);
    c.home().unwrap();
    server.time(7503);
    c.home().unwrap();
    assert_eq!(server.count(), 10);
}

#[test]
fn prepared_cache_checks_the_first_visible_row_and_keeps_stale_bytes() {
    let dir = tempdir().unwrap();
    let c = Client::open(dir.path()).unwrap();
    let mut data = json!({"system":{"TTL":1},"menu":[
        {"type":"video","title":"Hidden","url":"/Play/1","visible":false},
        {"type":"dir","title":"Invalid","url":"/../bad"}
    ]});
    assert!(!menu::has_items(&data, &c).unwrap());
    data["menu"].as_array_mut().unwrap().push(json!({
        "type":"next","url":"/more"
    }));
    assert!(menu::has_items(&data, &c).unwrap());
    assert_eq!(
        menu::has_items(&json!({"error":true}), &c),
        Err(Error::Access)
    );
    assert_eq!(menu::has_items(&json!({}), &c), Err(Error::Response));

    c.db.store(&[1], 0, &data, true, false).unwrap();
    assert_eq!(c.db.page(&[1], 300, false).unwrap().as_ref(), Some(&data));
    assert!(c.db.page(&[1], 301, false).unwrap().is_none());
    let snapshot = c.db.snapshot(&[1], 301, false).unwrap().unwrap();
    assert!(snapshot.stale);
    assert_eq!(snapshot.decode().unwrap(), data);
}

#[test]
fn reopening_new_reuses_the_whole_page_without_loading_streams_or_next() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    server.json(page());
    server.json(json!({
        "system":{"TTL":3600},
        "menu":[{"title":"New","type":"dir","url":"/new"}]
    }));
    // Same page shape and lifetimes as the TV, with synthetic titles.
    let mut rows: Vec<_> = (1..=100)
        .map(|id| {
            json!({
                "type":"video", "title":format!("Movie {id}"),
                "url":format!("/Play/{id}")
            })
        })
        .collect();
    rows.push(json!({"type":"next","title":"Next","url":"/new?page=2"}));
    let first = json!({"system":{"TTL":331},"menu":rows});
    server.json(first.clone());

    let reopen = |client: &mut Client| {
        let home = client.home().unwrap();
        let movies = client.enter(&home[0]).unwrap();
        let grid = client.enter(&movies[0]).unwrap();
        assert_eq!(grid.len(), 101);
        assert_eq!(grid[99].title(), "Movie 100");
        assert!(grid[100].is_next());
        grid
    };
    let mut client = server.client(&dir);
    reopen(&mut client);
    let loaded = server.count();
    server.time(60);
    let grid = reopen(&mut client);
    assert_eq!(server.count(), loaded);
    let choices = json!({"strms":[{"provider":"kraska","url":"/source/100"}]});
    server.json(choices.clone());
    assert_eq!(client.streams(&grid[99]).unwrap().len(), 1);
    drop(client);

    let mut client = server.client(&dir);
    // Stream lists live only for this process. The first selection after
    // reopening requires a fresh list even though the shelf is still fresh.
    // At 301 the prepared menu is rebuilt locally from the 331-second
    // response. Opening it again during that window cannot slide it.
    for (i, now) in [120, 300, 301, 331, 601].into_iter().enumerate() {
        server.time(now);
        let grid = reopen(&mut client);
        // The stream window is independent of the prepared menu.
        if i != 2 {
            server.json(choices.clone());
        }
        assert_eq!(client.streams(&grid[99]).unwrap().len(), 1);
    }
    server.time(602);
    server.json(first);
    reopen(&mut client);
    let calls = &server.0.lock().unwrap().calls;
    let paths: Vec<_> =
        calls[loaded..].iter().map(|r| r.uri().path()).collect();
    assert_eq!(
        paths,
        [
            "/kodi/Play/100",
            "/kodi/Play/100",
            "/kodi/Play/100",
            "/kodi/Play/100",
            "/kodi/Play/100",
            "/kodi/new"
        ]
    );
}

#[test]
fn series_and_stream_lists_expire_without_sliding_and_can_refresh_early() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut client = server.client(&dir);
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    server.json(json!({"menu":[
        {"type":"dir","title":"Show","url":"/FGet/4"},
        {"type":"video","title":"Movie","url":"/Play/2"}
    ]}));
    let items = client.home().unwrap();
    let show = &items[0];
    let movie = &items[1];
    let episodes = |count| {
        json!({"menu":(1..=count).map(|n| json!({
        "type":"video","title":format!("Episode {n}"),"url":format!("/Play/4/1/{n}")
    })).collect::<Vec<_>>()})
    };
    let streams = |quality| {
        json!({"strms":[
            {"provider":"kraska","url":"/original","quality":quality}
        ]})
    };
    server.json(episodes(1));
    let pilot = client.series_list(show, false).unwrap().rows.remove(0);
    server.json(streams("720p"));
    server.json(streams("1080p"));
    client.streams(movie).unwrap();
    client.streams(&pilot).unwrap();
    let loaded = server.count();
    server.time(29);
    assert_eq!(client.series_list(show, false).unwrap().age_seconds, 29);
    client.streams(movie).unwrap();
    client.streams(&pilot).unwrap();
    assert_eq!(server.count(), loaded);

    server.time(30);
    server.json(episodes(2));
    server.json(streams("4K"));
    server.json(streams("4K"));
    assert_eq!(client.series_list(show, false).unwrap().rows.len(), 2);
    assert_eq!(client.streams(movie).unwrap()[0].labels().quality, "4K");
    assert_eq!(client.streams(&pilot).unwrap()[0].labels().quality, "4K");
    assert_eq!(server.count(), loaded + 3);

    server.time(31);
    server.json(episodes(3));
    server.json(streams("1080p"));
    assert_eq!(client.series_list(show, true).unwrap().rows.len(), 3);
    assert_eq!(
        client.stream_list(movie, true).unwrap().rows[0].labels().quality,
        "1080p"
    );
    assert_eq!(server.count(), loaded + 5);
    server.time(60);
    assert_eq!(client.series_list(show, false).unwrap().rows.len(), 3);
    assert_eq!(client.streams(movie).unwrap()[0].labels().quality, "1080p");
    assert_eq!(server.count(), loaded + 5);

    server.time(61);
    server.json(json!({"menu":"invalid"}));
    let old = client.series_list(show, false).unwrap();
    assert_eq!(old.warning, Some(Error::Response));
    assert_eq!(old.age_seconds, 30);
    assert_eq!(old.rows.len(), 3);
    server.json(json!({"strms":"invalid"}));
    let old = client.stream_list(movie, true).unwrap();
    assert_eq!(old.warning, Some(Error::Response));
    assert_eq!(old.age_seconds, 30);
    assert_eq!(old.rows[0].labels().quality, "1080p");
    let mut short = episodes(4);
    short["system"] = json!({"TTL":5});
    server.json(short);
    assert_eq!(client.series_list(show, false).unwrap().rows.len(), 4);
    server.time(66);
    server.json(episodes(5));
    assert_eq!(client.series_list(show, false).unwrap().rows.len(), 5);

    server.json(streams("4K"));
    client.streams(movie).unwrap();
    server.json(json!({"strms":[
        {"provider":"kraska","transcoded":true,"url":"/converted"}
    ]}));
    assert_eq!(client.stream_list(movie, true).unwrap_err(), Error::NoStream);
    server.json(streams("720p"));
    assert_eq!(client.streams(movie).unwrap()[0].labels().quality, "720p");
}

#[test]
fn shelf_search_and_resume_use_the_same_temporary_list_in_either_order() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    let film = json!({"title":"Film","url":"/Play/123","type":"video"});
    c.static_menu = json!({
        "/":{"menu":[{"title":"New","url":"/new","type":"dir"}]},
        "/Search/search-movies?id=search-movies&search=Film":{"menu":[film.clone()]}
    });
    let home = c.home().unwrap();
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    server.json(json!({"menu":[film]}));
    let shelf = c.enter_shelf(Shelf::NewMovies, &home[0]).unwrap();
    c.save_progress(SearchKind::Movies, &shelf[0], Some((6500, 90000)))
        .unwrap();
    let resume = c.continue_watching(SearchKind::Movies).unwrap();
    let search = c.search(SearchKind::Movies, "Film").unwrap();
    let start = server.count();
    let choices = json!({
        "strms":[{"provider":"kraska","url":"/source"}],"system":{"TTL":15}
    });
    server.json(choices.clone());
    for items in [&shelf, &resume, &search, &shelf] {
        assert_eq!(c.streams(&items[0]).unwrap().len(), 1);
    }
    assert_eq!(server.count(), start + 1);
    server.time(15);
    server.json(choices.clone());
    c.streams(&search[0]).unwrap();
    c.streams(&shelf[0]).unwrap();
    assert_eq!(server.count(), start + 2);
    c.set_filters(Filters { hdr: false, dolby_vision: false }).unwrap();
    server.json(choices);
    c.streams(&resume[0]).unwrap();
    c.streams(&shelf[0]).unwrap();
    assert_eq!(server.count(), start + 3);
    let count =
        |sql| c.db.0.query_row::<usize, _, _>(sql, [], |r| r.get(0)).unwrap();
    assert_eq!(count("PRAGMA temp_store"), 2);
    assert_eq!(count("SELECT count(*) FROM later_pages"), 2);
    assert_eq!(count("SELECT count(*) FROM pages WHERE prepared IS NULL"), 0);
}

#[test]
fn each_selection_fetches_a_new_identifier_and_never_stores_it() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    c.static_menu = json!({
        "/":{"menu":[{"type":"video","title":"One","url":"/Play/1"}]},
        "/Play/1":{"strms":[{"provider":"kraska","url":"/source"}]}
    });
    let film = c.home().unwrap().remove(0);
    let stream = c.streams(&film).unwrap().remove(0);
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    for id in ["first", "second"] {
        server.json(json!({"version":1,"v1":id,"system":{"TTL":3600}}));
        server.json(json!({"url":"http://127.0.0.1:49123/session/film.mkv"}));
        c.resolve_with(&stream, || Some(49123)).unwrap();
        let script = server.0.lock().unwrap();
        let req = script.calls.last().unwrap();
        assert_eq!(req.uri().path(), "/play");
        assert!(
            req.uri().query().unwrap().contains(&format!("ident=v1%3A{id}"))
        );
    }
    let lists: usize =
        c.db.0
            .query_row(
                "SELECT (SELECT count(*) FROM pages)
              + (SELECT count(*) FROM later_pages)",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(lists, 0);
}

#[test]
fn legacy_identifiers_and_stream_lists_are_removed_without_losing_menus() {
    let dir = tempdir().unwrap();
    let db = cache::Database::open(dir.path()).unwrap();
    db.0.execute("DELETE FROM profile WHERE name='streams_pruned'", [])
        .unwrap();
    let empty = json!({"version":1,"menu":[]});
    for (key, response) in [
        (1, json!({"strms":[{"url":"/source"}]})),
        (2, json!({"version":3,"v3":"opaque"})),
        (3, empty.clone()),
    ] {
        db.store(&[key], 0, &response, false, false).unwrap();
    }
    drop(db);
    let db = cache::Database::open(dir.path()).unwrap();
    assert!(db.page(&[1], 1, false).unwrap().is_none());
    assert!(db.page(&[2], 1, false).unwrap().is_none());
    assert_eq!(db.page(&[3], 1, false).unwrap(), Some(empty));
}

#[test]
fn restricted_menu_navigation_and_filters_are_offline() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("menu.1.json"), json!({
        "/":{"menu":[
            {"type":"next","title":"Next","url":"/more"},
            {"type":"dir","title":"Ignore","url":"/Play/1"},
            {"type":"dir","title":"Ignore","url":"//other"},
            {"type":"dir","title":"Ignore","url":"/auth/token"},
            {"type":"dir","title":"Ignore","url":"/IP"},
            {"type":"dir","title":"Ignore","visible":false,"url":"/hidden"},
            {"type":"cmd","title":"Ignore","cmd":"test"},
            {"type":"dir","title":"Ignore","url":"/a","i18n_info":{"cs":{"title":"[B]Filmy[/B]"}}}
        ]},
        "/a":{"menu":[{"type":"video","info":{"title":"A film"},"url":"/Play/1"}]}
    }).to_string()).unwrap();
    let server = Server::default();
    let mut client = server.client(&dir);
    let items = client.home().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].title(), "Filmy");
    assert_eq!(items[1].title(), "Next");
    let video = client.enter(&items[0]).unwrap();
    assert_eq!(client.enter(&video[0]).unwrap_err(), Error::Unsupported);
    assert_eq!(client.enter(&items[1]).unwrap_err(), Error::Credentials);
    assert_eq!(client.subscription(), Err(Error::Credentials));
    client.set_filters(Filters { hdr: false, dolby_vision: true }).unwrap();
    drop(client);
    let c = server.client(&dir);
    let url = c
        .prepare(
            "/Test?HDR=1&uid=bad&mu=7&co=x&ca=y&ge=z&t=1&t=2&skip=&q=*~+a",
            &[],
        )
        .unwrap();
    assert_eq!(
        url,
        format!(
            "{BASE}/Test?DV=1&HDR=1&ca%5B%5D=y&co%5B%5D=x&ge%5B%5D=z&lang=sk&mu%5B%5D=7&old=1&pro=kraska&q=%2A~+a&skin=skin.estuary&t%5B%5D=1&t%5B%5D=2&uid={}&ver=2.0",
            c.state.uid
        )
    );
    assert_eq!(server.count(), 0);
}

#[test]
fn retry_after_persists_and_no_login_is_repeated_automatically() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", true);
    let server = Server::default();
    let mut c = server.client(&dir);
    server.reply(
        Response::builder()
            .status(429)
            .header("Retry-After", "600")
            .body(Vec::new())
            .unwrap(),
    );
    assert_eq!(c.home().unwrap_err(), Error::Wait(600));
    drop(c);
    server.time(599);
    let mut c = server.client(&dir);
    assert_eq!(c.subscription(), Err(Error::Wait(1)));
    assert_eq!(server.count(), 1);
    server.time(600);
    assert_eq!(c.home().unwrap_err(), Error::Login);
    assert!(c.needs_sign_in());
    assert_eq!(server.count(), 1);
    server.json(json!({"session_id":"id"}));
    server.json(json!({"data":{"subscribed_until":null, "days_left":0}}));
    assert_eq!(c.sign_in_again(), Ok(Subscription::Inactive));
    assert_eq!(c.home().unwrap_err(), Error::Inactive);
    assert_eq!(c.subscription(), Ok(Subscription::Inactive));
    assert_eq!(server.count(), 3);
}

#[test]
fn invalid_backup_is_never_deleted_or_replaced() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", true);
    let server = Server::default();
    let mut c = server.client(&dir);
    server.login();
    server.backup("broken");
    assert_eq!(c.home().unwrap_err(), Error::Backup);
    assert_eq!(server.count(), 5);
}

#[test]
fn opt_in_creation_only_after_confirmed_absence() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", true);
    let server = Server::default();
    let mut c = server.client(&dir);
    server.login();
    server.json(json!({"data":[]}));
    server.json(json!({"token":TOKEN}));
    server.json(
        json!({"data":{"link":"https://upload.kra.sk/start","ident":"id"}}),
    );
    server.reply(
        Response::builder()
            .status(201)
            .header("Location", "/upload")
            .body(Vec::new())
            .unwrap(),
    );
    server.reply(Response::builder().status(204).body(Vec::new()).unwrap());
    server.json(page());
    c.home().unwrap();
    let calls = &server.0.lock().unwrap().calls;
    assert_eq!(calls[3].uri().path(), "/kodi/auth/token");
    assert!(!calls[3].headers().contains_key("X-AUTH-TOKEN"));
    assert_eq!(calls[5].headers()["Upload-Metadata"], "ident aWQ=");
    assert_eq!(calls[6].method(), "PATCH");
    assert_eq!(calls[6].body(), TOKEN.as_bytes());
    assert_eq!(calls[7].headers()["X-AUTH-TOKEN"], TOKEN);
}

#[test]
fn one_folder_per_click_99_movies_then_next_and_only_the_chosen_stream() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    c.settings.helper_port = Some(49123);
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    server.json(
        json!({"menu":[{"title":"Movies","type":"dir","url":"/FMovies"}]}),
    );
    let root = c.home().unwrap();
    assert_eq!(server.count(), 7);
    server.json(
        json!({"menu":[{"title":"New","type":"dir","url":"/new?of=added"}]}),
    );
    let movies = c.enter(&root[0]).unwrap();
    assert_eq!(server.count(), 8);

    let mut rows: Vec<_> = (1..=99).map(|id|json!({
        "title":format!("Movie {id}"),"type":"video","url":format!("/Play/{id}"),
        "info":{"plot":"The synopsis","year":2026}
    })).collect();
    rows.push(json!({"title":"More","type":"next","url":"/new?cursor=abc"}));
    server.json(json!({"menu":rows}));
    let grid = c.enter(&movies[0]).unwrap();
    assert_eq!(grid.len(), 100);
    assert_eq!(grid[98].title(), "Movie 99");
    assert!(grid[98].summary().contains("The synopsis"));
    assert!(grid[99].is_next());
    assert_eq!(server.count(), 9);
    let choices = json!({"system":{"TTL":15}, "strms":[
        {"provider":"kraska","url":"/source/a","quality":"720p"},
        {"provider":"kraska","url":"/source/b","quality":"1080p","lang":"EN",
            "vinfo":"H.264 SDR","ainfo":"[EAC3]","size":"4.87 GB","bitrate":7740000,"linfo":["EN"]},
        {"provider":"kraska","url":"/source/c","transcoded":true},
        {"provider":"kraska","url":"https://other.invalid/private"}
    ]});
    server.json(choices.clone());
    let streams = c.streams(&grid[98]).unwrap();
    assert_eq!(streams.len(), 2);
    assert!(streams[1].label().contains("1080p"));
    assert!(streams[1].details().contains("7.74 Mbps"));
    assert_eq!(server.count(), 10);
    server.time(14);
    c.streams(&grid[98]).unwrap();
    assert_eq!(server.count(), 10);
    server.time(15);
    server.json(choices);
    c.streams(&grid[98]).unwrap();
    assert_eq!(server.count(), 11);
    server.json(json!({"version":3,"v3":"opaque+source"}));
    let link = "http://127.0.0.1:49123/stream/example/movie.mkv";
    server.json(json!({"url":link}));
    let result = c.resolve(&streams[1]).unwrap();
    assert!(!format!("{result:?}").contains(link));
    assert_eq!(result.into_url(), link);
    assert_eq!(server.count(), 13);
    server.json(json!({"menu":[]}));
    c.enter(&grid[99]).unwrap();
    let calls = &server.0.lock().unwrap().calls;
    let paths = calls[6..].iter().map(|r| r.uri().path()).collect::<Vec<_>>();
    assert_eq!(
        paths,
        [
            "/kodi/",
            "/kodi/FMovies",
            "/kodi/new",
            "/kodi/Play/99",
            "/kodi/Play/99",
            "/kodi/source/b",
            "/play",
            "/kodi/new"
        ]
    );
    assert_eq!(
        calls[12].uri().query(),
        Some("ident=v3%3Aopaque%2Bsource&token=session%2Bid")
    );
    assert!(!calls[12].headers().contains_key("X-AUTH-TOKEN"));
    assert!(calls[13].uri().query().unwrap().contains("cursor=abc"));
}

#[test]
fn missing_helper_or_untrusted_response_never_probes_another_route() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    c.static_menu = json!({
        "/":{"menu":[{"type":"video","title":"One","url":"/Play/1"}]},
        "/Play/1":{"strms":[{"provider":"kraska","url":"/file/opaque"}]},
        "/file/opaque":{"version":"1","v1":"opaque"}
    });
    let home = c.home().unwrap();
    let streams = c.streams(&home[0]).unwrap();
    assert_eq!(streams.len(), 1);
    assert_eq!(c.resolve(&streams[0]).unwrap_err(), Error::Helper);
    assert_eq!(server.count(), 0);
    c.settings.helper_port = Some(40000);
    server.login();
    server.json(json!({"url":"http://127.0.0.1:40001/wrong"}));
    assert_eq!(c.resolve(&streams[0]).unwrap_err(), Error::Helper);
    assert_eq!(server.count(), 3);
}

#[test]
fn missing_agent_stops_before_auth_and_failed_listing_cannot_mint() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", true);
    let server = Server::default();
    let mut c = server.client(&dir);
    c.settings.kodi_user_agent.clear();
    assert_eq!(c.home().unwrap_err(), Error::Agent);
    assert_eq!(server.count(), 0);
    c.settings.kodi_user_agent = UA.into();
    server.login();
    server.json(json!({"error":100,"data":[]}));
    assert_eq!(c.home().unwrap_err(), Error::Backup);
    assert!(c.check_wait().is_ok());
    assert_eq!(server.count(), 3);
}

#[test]
fn rejected_session_requires_manual_sign_in_and_preserves_sc_approval() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    server.json(page());
    c.home().unwrap();
    drop(c);
    server.time(4000);
    let mut c = server.client(&dir);
    server.reply(Response::builder().status(401).body(Vec::new()).unwrap());
    assert_eq!(c.home().unwrap_err(), Error::Login);
    assert!(c.needs_sign_in());
    drop(c);
    server.time(4300);
    let mut c = server.client(&dir);
    assert!(c.needs_sign_in());
    assert_eq!(c.home().unwrap_err(), Error::Login);
    assert_eq!(server.count(), 8);
    server.login();
    c.sign_in_again().unwrap();
    server.json(page());
    c.home().unwrap();
    assert_eq!(server.count(), 11);
    assert_eq!(
        server.0.lock().unwrap().calls[10].headers()["X-AUTH-TOKEN"],
        TOKEN
    );
}

#[test]
fn temporary_errors_are_not_a_password_failure_or_payment_notice() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    server.json(json!({"session_id":"id"}));
    server.json(json!({"error":429,"retry_after":"901"}));
    assert_eq!(c.subscription(), Err(Error::Wait(901)));
    drop(c);
    let mut c = server.client(&dir);
    server.time(900);
    assert_eq!(c.subscription(), Err(Error::Wait(1)));
    server.time(901);
    server.json(json!({"error":"backend busy"}));
    assert_eq!(c.subscription(), Err(Error::Response));
    assert!(!c.needs_sign_in());
    server.time(1201);
    server.reply(Response::new(b"<html>temporary error</html>".to_vec()));
    assert_eq!(c.subscription(), Err(Error::Response));
    assert!(c.check_wait().is_ok());
    server.time(1501);
    server.active();
    c.subscription().unwrap();
    let calls = &server.0.lock().unwrap().calls;
    assert_eq!(calls.len(), 5);
    assert!(calls[1..].iter().all(|r| r.uri().path() == "/api/user/info"));
}

#[test]
fn rate_limited_token_update_is_never_replayed_or_replaced() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", true);
    let server = Server::default();
    let mut c = server.client(&dir);
    server.login();
    server.backup(TOKEN);
    server.reply(
        Response::builder()
            .status(429)
            .header("Retry-After", "600")
            .body(Vec::new())
            .unwrap(),
    );
    assert_eq!(c.home().unwrap_err(), Error::Wait(600));
    drop(c);
    let mut c = server.client(&dir);
    assert_eq!(c.home().unwrap_err(), Error::Wait(600));
    server.time(600);
    server.json(page());
    let root = c.home().unwrap();
    server.reply(Response::builder().status(403).body(Vec::new()).unwrap());
    assert_eq!(c.enter(&root[0]).unwrap_err(), Error::Status(403));
    assert!(c.check_wait().is_ok());
    assert_eq!(c.home().unwrap().len(), 1);
    let calls = &server.0.lock().unwrap().calls;
    assert_eq!(calls.len(), 8);
    assert_eq!(calls[5].uri().path(), "/kodi/auth/token/update");
    assert_eq!(calls[6].headers()["X-AUTH-TOKEN"], TOKEN);
    assert_eq!(calls[7].headers()["X-AUTH-TOKEN"], TOKEN);
}

#[test]
fn ambiguous_creation_does_not_repeat_and_a_racing_backup_wins() {
    for race in [false, true] {
        let dir = tempdir().unwrap();
        settings(&dir, "pw", true);
        let server = Server::default();
        let mut c = server.client(&dir);
        server.login();
        server.json(json!({"data":[]}));
        if race {
            server.json(json!({"token":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}));
            server.json(json!({"error":1205}));
            server.backup(TOKEN);
            server.json(page());
            c.home().unwrap();
            assert_eq!(
                server.0.lock().unwrap().calls.last().unwrap().headers()["X-AUTH-TOKEN"],
                TOKEN
            );
        } else {
            server.reply(
                Response::builder().status(503).body(Vec::new()).unwrap(),
            );
            assert_eq!(c.home().unwrap_err(), Error::Status(503));
            drop(c);
            server.time(301);
            let mut c = server.client(&dir);
            server.json(json!({"data":[]}));
            assert_eq!(c.home().unwrap_err(), Error::Backup);
        }
        let calls = &server.0.lock().unwrap().calls;
        assert_eq!(
            calls
                .iter()
                .filter(|r| r.uri().path() == "/kodi/auth/token")
                .count(),
            1
        );
        assert!(calls.iter().all(|r| !r.uri().path().contains("delete")));
    }
}

#[test]
fn cached_menu_isolated_by_filter_and_explicit_zero_ttl() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    server.json(page());
    c.home().unwrap();
    c.set_filters(Filters { dolby_vision: false, hdr: true }).unwrap();
    assert_eq!(server.count(), 7);
    server.json(json!({"system":{"TTL":0},"menu":[]}));
    c.home().unwrap();
    server.json(page());
    c.home().unwrap();
    c.set_filters(Filters::default()).unwrap();
    c.home().unwrap();
    assert_eq!(server.count(), 9);
    assert!(
        server.0.lock().unwrap().calls[8]
            .uri()
            .query()
            .unwrap()
            .starts_with("DV=0&HDR=1")
    );
}
#[test]
fn explicit_retry_delay_survives_restart_without_a_five_minute_floor() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    server.reply(
        Response::builder()
            .status(429)
            .header("Retry-After", "8")
            .body(Vec::new())
            .unwrap(),
    );
    assert_eq!(c.subscription(), Err(Error::Wait(8)));
    drop(c);
    let c = server.client(&dir);
    server.time(7);
    assert_eq!(c.check_wait(), Err(Error::Wait(1)));
    server.time(8);
    assert!(c.check_wait().is_ok());
    assert_eq!(server.count(), 1);
}

fn art_page(start: usize) -> Value {
    let mut rows: Vec<_> = (start..start+101).map(|id|json!({
        "type":"video", "url":format!("/Play/{id}"), "id":id,
        "info":{"duration":6376, "year":2026},
        "i18n_info":{"cs":{"title":format!("Movie {id} - [B]EN[/B] (2026)"),"plot":"Synopsis"}},
        "i18n_art":{"cs":{
            "poster":format!("https://img.stream-cinema.online/p/{id}.jpg"),
            "fanart":if id<=2 {None} else {Some("https://img.stream-cinema.online/shared.jpg")}
        }},
        "stream_info":{"video":{"width":1920,"height":1080,"codec":"h264","ratio":"16:9"},
                       "audio":{"codec":"eac3","channels":6}}
    })).collect();
    rows.push(json!({"type":"next","title":"More","url":"/new?page=2"}));
    json!({"menu":rows,"system":{"TTL":331}})
}

#[test]
fn all_six_shelves_resume_and_only_the_changed_image_downloads() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    let shelves = [
        Shelf::NewMovies,
        Shelf::PopularMovies,
        Shelf::TrendingMovies,
        Shelf::NewSeries,
        Shelf::PopularSeries,
        Shelf::TrendingSeries,
    ];
    let folders: Vec<_> = (0..6).map(|i| json!({
        "type":"dir","title":format!("Shelf {i}"),"url":format!("/list/{i}")
    })).collect();
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    server.json(json!({"menu":folders}));
    let folders = c.home().unwrap();
    let response = |slot: usize, first: usize| {
        let mut rows: Vec<_> = (first..first+101).map(|i| {
            let path = if slot < 3 { "/Play" } else { "/FGet" };
            let id = if i == 1 { 1 } else { 1000 * slot + i };
            json!({
                "type":if slot < 3 { "video" } else { "dir" },
                "title":format!("Title {id}"),"url":format!("{path}/{id}"),
                "art":{"poster":format!("https://img.stream-cinema.online/{id}.png"),
                "fanart":"https://img.stream-cinema.online/ignored.jpg"}
            })
        }).collect();
        rows.insert(1, rows[0].clone());
        rows.insert(1,json!({"type":"video","title":"Hidden","visible":false,"url":"/Play/hidden"}));
        rows.push(json!({"type":"next","url":format!("/list/{slot}?page=2")}));
        json!({"menu":rows,"system":{"TTL":30}})
    };
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 2)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let image = || server.reply(Response::new(png.get_ref().clone()));
    for (slot, shelf) in shelves.into_iter().enumerate() {
        server.json(response(slot, 1));
        let items = c.enter_shelf(shelf, &folders[slot]).unwrap();
        assert_eq!(items.len(), 101);
        assert!(items[100].is_next());
        assert_eq!(
            c.missing_artwork(&items).unwrap().len(),
            if slot == 0 { 100 } else { 99 }
        );
        for (i, item) in items[..100].iter().enumerate() {
            let missing = i != 0 || slot == 0;
            if missing {
                image();
            }
            assert_eq!(
                c.cache_artwork(item, Artwork::Poster).unwrap().is_some(),
                missing
            );
        }
    }
    let calls = server.count();
    drop(c);
    let mut c = server.client(&dir);
    server.time(300);
    for shelf in shelves {
        let (items, stale) = c.cached_shelf(shelf).unwrap().unwrap();
        assert!(!stale);
        assert!(
            c.cached_artwork(&items[99], Artwork::Poster).unwrap().is_some()
        );
        assert_eq!(items[0].is_folder(), shelf as i64 >= 3);
    }
    assert_eq!(server.count(), calls);
    c.set_filters(Filters { hdr: false, dolby_vision: false }).unwrap();
    assert!(c.cached_shelf(Shelf::PopularSeries).unwrap().is_none());
    c.set_filters(Filters::default()).unwrap();
    server.time(301);
    let slot = 4;
    let shelf = shelves[slot];
    let (old, stale) = c.cached_shelf(shelf).unwrap().unwrap();
    assert!(stale);
    assert_eq!(server.count(), calls);
    server.json(json!({"menu":[{"type":"dir","url":"//bad"}]}));
    assert_eq!(
        c.enter_shelf(shelf, &folders[slot]).unwrap_err(),
        Error::Response
    );
    assert_eq!(c.cached_shelf(shelf).unwrap().unwrap().0, old);
    server.json(response(slot, 2));
    let updated = c.enter_shelf(shelf, &folders[slot]).unwrap();
    assert_eq!(updated[0], old[1]);
    assert_eq!(
        c.missing_artwork(&updated).unwrap(),
        [(updated[99].clone(), Artwork::Poster)]
    );
    // The title that left Popular Series still belongs to the other shelves.
    assert!(c.cached_artwork(&old[0], Artwork::Poster).unwrap().is_some());
    image();
    let calls = server.count();
    for item in &updated[..100] {
        c.cache_artwork(item, Artwork::Poster).unwrap();
    }
    assert_eq!(server.count(), calls + 1);
    for shelf in shelves {
        assert!(c.cached_shelf(shelf).unwrap().is_some());
        let counts: (usize, usize) =
            c.db.0
                .query_row(
                    "SELECT count(*),count(data) FROM shelf_members
            LEFT JOIN artwork ON art=key WHERE slot=?",
                    [shelf as i64],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
        assert_eq!(counts, (100, 0));
    }
    server.time(602);
    server.json(response(slot, 3));
    let latest = c.enter_shelf(shelf, &folders[slot]).unwrap();
    assert!(c.cached_artwork(&updated[0], Artwork::Poster).unwrap().is_some());
    image();
    c.cache_artwork(&latest[99], Artwork::Poster).unwrap().unwrap();
    server.time(903);
    server.json(response(slot, 3));
    assert_eq!(c.enter_shelf(shelf, &folders[slot]).unwrap(), latest);
    assert!(c.missing_artwork(&latest).unwrap().is_empty());
    // Revisiting Next always requires an explicit new request.
    let calls = server.count();
    for _ in 0..2 {
        server.json(response(slot, 103));
        c.enter(&latest[100]).unwrap();
    }
    assert_eq!(server.count(), calls + 2);
    assert_eq!(c.cached_shelf(shelf).unwrap().unwrap().0, latest);
    let pages: usize =
        c.db.0
            .query_row("SELECT count(*) FROM later_pages", [], |r| r.get(0))
            .unwrap();
    assert_eq!(pages, 0);
}

#[test]
fn refresh_keeps_100_labels_and_all_downloaded_posters_across_restart() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    c.static_menu =
        json!({"/":{"menu":[{"title":"New","type":"dir","url":"/new"}]}});
    let folder = c.home().unwrap().remove(0);
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    server.json(art_page(1));
    let first = c.enter_new(&folder).unwrap();
    assert_eq!(first.len(), 101);
    assert!(first[100].is_next());
    assert_eq!(first[0].title(), "Movie 1 - EN (2026)");
    assert_eq!(first[0].summary(), "Synopsis");
    assert_eq!(
        first[0].details(),
        "1:46:16   ·   H.264   ·   1920×1080   ·   16:9   ·   Dolby Digital Plus   ·   5.1"
    );
    let requests = server.count();
    let picture = include_bytes!("../../../fixtures/art/bunny.jpg");
    for item in &first[..3] {
        server.reply(Response::new(picture.to_vec()));
        let pixels = c.cache_artwork(item, Artwork::Poster).unwrap().unwrap();
        assert!(pixels.width() <= 560 && pixels.height() <= 800);
    }
    assert!(c.cache_artwork(&first[3], Artwork::Fanart).unwrap().is_none());
    assert!(c.cached_artwork(&first[2], Artwork::Poster).unwrap().is_some());
    assert_eq!(server.count(), requests + 3);
    {
        let calls = &server.0.lock().unwrap().calls;
        for r in &calls[requests..] {
            assert_eq!(r.method(), "GET");
            assert_eq!(r.uri().host(), Some("img.stream-cinema.online"));
            assert_eq!(r.headers()["User-Agent"], UA);
            assert!(!r.headers().contains_key("X-Uuid"));
            assert!(!r.headers().contains_key("X-AUTH-TOKEN"));
            assert!(r.body().is_empty());
        }
    }
    server.json(json!({"strms":[{"provider":"kraska","url":"/file/opaque"}]}));
    c.streams(&first[0]).unwrap();
    drop(c);

    let mut c = server.client(&dir);
    let cached = c.enter_new(&folder).unwrap();
    assert!(c.cached_artwork(&cached[0], Artwork::Poster).unwrap().is_some());
    assert!(c.cache_artwork(&cached[0], Artwork::Poster).unwrap().is_none());
    server.json(art_page(101));
    let next = c.enter(&cached[100]).unwrap();
    server.reply(Response::new(picture.to_vec()));
    assert!(c.cache_artwork(&next[0], Artwork::Poster).unwrap().is_some());
    assert_eq!(server.count(), requests + 6);
    server.time(331);
    server.reply(Response::builder().status(503).body(Vec::new()).unwrap());
    assert_eq!(c.enter_new(&folder).unwrap_err(), Error::Status(503));
    assert!(c.cached_artwork(&cached[0], Artwork::Poster).unwrap().is_some());
    server.json(art_page(2));
    let refreshed = c.enter_new(&folder).unwrap();
    assert_eq!(refreshed[0].title(), "Movie 2 - EN (2026)");
    assert!(c.cached_artwork(&cached[0], Artwork::Poster).unwrap().is_some());
    assert!(c.cache_artwork(&cached[0], Artwork::Poster).unwrap().is_none());
    assert!(
        c.cached_artwork(&refreshed[0], Artwork::Poster).unwrap().is_some()
    );
    assert!(
        c.cached_artwork(&refreshed[1], Artwork::Poster).unwrap().is_some()
    );
    let count =
        |sql| c.db.0.query_row::<usize, _, _>(sql, [], |r| r.get(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM shelf_members WHERE slot=0"), 100);
    assert_eq!(count("SELECT count(*) FROM artwork"), 100);
    assert_eq!(
        count("SELECT count(*) FROM artwork WHERE data IS NOT NULL"),
        0
    );
    assert_eq!(count("SELECT count(*) FROM pages"), 1);
    let body: Vec<u8> =
        c.db.0
            .query_row("SELECT response FROM pages", [], |row| row.get(0))
            .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["menu"]
            .as_array()
            .unwrap()
            .len(),
        101
    );
    drop(c);
    let before = server.count();
    let mut c = server.client(&dir);
    for item in [&cached[0], &next[0]] {
        assert!(c.cached_artwork(item, Artwork::Poster).unwrap().is_some());
        assert!(c.cache_artwork(item, Artwork::Poster).unwrap().is_none());
    }
    assert_eq!(server.count(), before);
}

#[test]
fn temporary_search_posters_are_shared_until_explicit_clear() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    c.static_menu = json!({
        "/Search/search-movies?id=search-movies&search=Example":
            {"menu":[{"title":"A","type":"video","url":"/Play/1",
                "art":{"poster":"https://img.stream-cinema.online/shared.jpg"}}]}
    });
    let movie = c.search(SearchKind::Movies, "Example").unwrap().remove(0);
    let picture = include_bytes!("../../../fixtures/art/bunny.jpg");
    server.reply(Response::new(picture.to_vec()));
    c.cache_artwork(&movie, Artwork::Poster).unwrap().unwrap();
    let mut sparse = movie.clone();
    sparse.cached_poster_key = sparse.artwork_key();
    sparse.poster = None;
    assert_eq!(sparse.artwork_key(), movie.artwork_key());
    assert_eq!(server.count(), 1);
    drop(c);
    let public = dir.path().join("public/stream_cinema");
    let other = tempdir().unwrap();
    let mut other_client =
        Client::open_with_storage(other.path(), &public, b"{}").unwrap();
    assert!(
        other_client
            .cached_artwork(&sparse, Artwork::Poster)
            .unwrap()
            .is_some()
    );
    assert!(
        other_client.cache_artwork(&movie, Artwork::Poster).unwrap().is_none()
    );
    other_client.clear_posters().unwrap();
    assert!(
        other_client
            .cached_artwork(&sparse, Artwork::Poster)
            .unwrap()
            .is_none()
    );
    drop(other_client);
    let mut c = server.client(&dir);
    server.reply(Response::new(b"corrupt".to_vec()));
    assert_eq!(c.cache_artwork(&movie, Artwork::Poster), Err(Error::Response));
    assert!(c.cache_artwork(&movie, Artwork::Poster).unwrap().is_none());
    assert_eq!(server.count(), 2);
    c.clear_posters().unwrap();
    server.reply(Response::new(picture.to_vec()));
    assert!(c.cache_artwork(&movie, Artwork::Poster).unwrap().is_some());
    assert_eq!(server.count(), 3);
}

#[test]
fn invalid_art_and_throttling_do_not_cause_a_download_loop() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    c.static_menu = json!({
        "/":{"menu":[{"title":"New","type":"dir","url":"/new"}]},
        "/new":{"menu":[
            {"type":"video","title":"A","url":"/Play/1","art":{
                "poster":"https://img.stream-cinema.online.other.invalid/a.jpg",
                "fanart":"https://img.stream-cinema.online/a.jpg"}},
            {"type":"video","title":"B","url":"/Play/2","art":{
                "poster":"https://img.stream-cinema.online/b.jpg",
                "fanart":"https://img.stream-cinema.online/c.jpg"}},
            {"type":"video","title":"C","url":"/Play/3","art":{"poster":"https://img.stream-cinema.online/d.jpg"}},
            {"type":"video","title":"D","url":"/Play/4","art":{"poster":"https://img.stream-cinema.online/e.jpg"}}
        ]}
    });
    let home = c.home().unwrap();
    let rows = c.enter_new(&home[0]).unwrap();
    assert!(c.cache_artwork(&rows[0], Artwork::Poster).unwrap().is_none());
    assert_eq!(server.count(), 0);
    server.reply(Response::new(b"not an image".to_vec()));
    assert_eq!(
        c.cache_artwork(&rows[3], Artwork::Poster).unwrap_err(),
        Error::Response
    );
    assert!(c.cache_artwork(&rows[3], Artwork::Poster).unwrap().is_none());
    server.reply(
        Response::builder()
            .status(429)
            .header("Retry-After", "90")
            .body(Vec::new())
            .unwrap(),
    );
    assert_eq!(
        c.cache_artwork(&rows[2], Artwork::Poster).unwrap_err(),
        Error::Wait(90)
    );
    assert_eq!(
        c.cache_artwork(&rows[1], Artwork::Poster).unwrap_err(),
        Error::Wait(90)
    );
    assert_eq!(server.count(), 2);
}

#[test]
fn original_signed_urls_skip_the_helper_even_with_a_version() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    let link = "https://s01.kra.sk/movie.mkv?sig=a%2Bb&seq=1";
    c.static_menu = json!({
        "/":{"menu":[{"type":"video","title":"One","url":"/Play/1"}]},
        "/Play/1":{"strms":[{"provider":"kraska","url":"/source"}]},
    });
    let home = c.home().unwrap();
    let streams = c.streams(&home[0]).unwrap();
    server.login();
    for data in [
        json!({"url":link}),
        json!({"version":1,"v1":"opaque","link":link}),
        json!({"data":{"link":link}}),
    ] {
        c.static_menu["/source"] = data;
        let movie = c
            .resolve_with(&streams[0], || panic!("unexpected helper"))
            .unwrap();
        assert_eq!(movie.into_url(), link);
    }
    for data in [
        json!({"data":{"link":link,"transcoded":true}}),
        json!({"url":link,"headers":{"Authorization":"private"}}),
        json!({"link":"https://kra.sk.invalid/example.mp4"}),
    ] {
        c.static_menu["/source"] = data;
        assert!(c.resolve(&streams[0]).is_err());
    }
    assert_eq!(server.count(), 2);
}

#[test]
fn helper_port_is_obtained_only_on_selection_and_signed_media_is_preserved() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    c.static_menu = json!({
        "/":{"menu":[{"type":"video","title":"One","url":"/Play/1"}]},
        "/Play/1":{"strms":[{"provider":"kraska","url":"/ws2/opaque/1"}]},
        "/ws2/opaque/1":{"version":1,"v1":"opaque"}
    });
    let home = c.home().unwrap();
    let streams = c.streams(&home[0]).unwrap();
    assert_eq!(server.count(), 0);
    server.login();
    let link = "https://s01.kra.sk/test.mkv?sig=a%2Bb";
    server.json(json!({"url":link}));
    assert_eq!(
        c.resolve_with(&streams[0], || Some(49123)).unwrap().into_url(),
        link
    );
    server.json(json!({"url":"https://s01.kra.sk.evil.invalid/test.mkv"}));
    assert_eq!(
        c.resolve_with(&streams[0], || Some(49124)).unwrap_err(),
        Error::Helper
    );
    server.json(json!({"url":link,"transcoded":true}));
    assert!(c.resolve_with(&streams[0], || Some(49125)).is_err());
    let calls = &server.0.lock().unwrap().calls;
    assert_eq!(calls.len(), 5);
    assert_eq!(calls[3].uri().port_u16(), Some(49124));
}
#[test]
fn upgrade_reuses_saved_posters_and_releases_fanart() {
    let dir = tempdir().unwrap();
    settings(&dir, "pw", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    server.login();
    server.backup(TOKEN);
    server.json(json!({}));
    server.json(page());
    let home = c.home().unwrap();
    server.json(json!({"menu":[{"type":"video","title":"A","url":"/Play/1",
        "art":{"poster":"https://img.stream-cinema.online/a.jpg",
               "fanart":"https://img.stream-cinema.online/b.jpg"}}]}));
    let items = c.enter_new(&home[0]).unwrap();
    assert_eq!(items[0].artwork(), Some(Artwork::Poster));
    let jpg = include_bytes!("../../../fixtures/art/bunny.jpg");
    c.db.0.execute("UPDATE artwork SET data=?", [jpg.as_slice()]).unwrap();
    // Simulate the old two-image layout, with fanart as the primary key.
    c.db.0
        .execute_batch(
            "INSERT INTO shelf_posters SELECT slot,art FROM shelf_members;
         UPDATE shelf_members SET art=X'1234';
         INSERT INTO artwork (key,data) VALUES (X'1234',zeroblob(524288));",
        )
        .unwrap();
    drop(c);
    let size = || {
        fs::metadata(dir.path().join("stream-cinema.sqlite")).unwrap().len()
    };
    let old = size();
    let calls = server.count();
    let c = server.client(&dir);
    assert!(size() < old);
    let (page, stale) = c.cached_shelf(Shelf::NewMovies).unwrap().unwrap();
    assert!(!stale);
    assert!(c.cached_artwork(&page[0], Artwork::Poster).unwrap().is_some());
    assert!(c.missing_artwork(&page).unwrap().is_empty());
    assert_eq!(
        c.db.0
            .query_row("SELECT count(data) FROM artwork", [], |row| row
                .get::<_, usize>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        c.db.0
            .query_row("SELECT count(*) FROM artwork", [], |row| row
                .get::<_, usize>(0))
            .unwrap(),
        1
    );
    assert_eq!(server.count(), calls);
}

impl Server {
    fn tv(&self, dir: &TempDir) -> Client {
        let mut c = Client::open_tv(
            dir.path(),
            &dir.path().join("public/stream_cinema"),
        )
        .unwrap();
        c.transport = Box::new(self.clone());
        c
    }

    fn approve(&self) {
        self.login();
        self.backup(TOKEN);
        self.json(json!({}));
    }
}

#[test]
fn recent_searches_are_bounded_and_private_after_restart() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut client = server.tv(&dir);
    server.approve();
    client.sign_in("viewer", "password".into()).unwrap();
    client.add_profile("A").unwrap();
    client.add_profile("B").unwrap();
    client.select_profile(0).unwrap();
    let history = client.history().unwrap();
    history.remember_search("  ").unwrap();
    assert!(history.recent_searches().unwrap().is_empty());
    for i in 0..=100 {
        history.remember_search(&format!("Film {i}")).unwrap();
    }
    let recent = history.recent_searches().unwrap();
    assert_eq!(recent.len(), 100);
    assert_eq!(recent[0], "Film 100");
    assert_eq!(recent[99], "Film 1");
    history.remember_search("  FILM 1  ").unwrap();
    history.remember_search("FILM 1").unwrap();
    drop(client);

    let mut client = server.tv(&dir);
    client.select_profile(1).unwrap();
    assert!(client.history().unwrap().recent_searches().unwrap().is_empty());
    client.select_profile(0).unwrap();
    let saved = client.history().unwrap().recent_searches().unwrap();
    assert_eq!(saved[0], "FILM 1");
    assert_eq!(saved[1..], recent[..99]);
}

#[test]
fn ordered_bookmarks_survive_restart_and_cache_clear_per_viewer() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut c = server.tv(&dir);
    server.approve();
    c.sign_in("viewer", "pw".into()).unwrap();
    c.add_profile("A").unwrap();
    c.add_profile("B").unwrap();
    assert_eq!(c.library().unwrap_err(), Error::Login);
    c.select_profile(0).unwrap();
    let items = menu::parse(&json!({"menu":[
        {"type":"video","title":"Night","url":"/Play/1"},
        {"type":"dir","title":"Stars","url":"/FGet/2"},
        {"type":"video","title":"Pilot","url":"/Play/2/1/1","info":{"season":1,"episode":1}},
        {"type":"next","url":"/more"}
    ]}),&c).unwrap();
    let movie = &items[0];
    let show = &items[1];
    let episode = items[2].clone().with_show(show, &items[2..3]);
    let cards = [movie.clone(), show.clone(), episode.clone()];
    assert_eq!(
        c.history().unwrap().saved(&cards).unwrap(),
        [false, false, false]
    );
    assert_eq!(
        c.library().unwrap().create_with("Broken", &items[3]),
        Err(Error::Unsupported)
    );
    assert_eq!(c.library().unwrap().names().len(), 1);
    assert_eq!(
        c.library().unwrap().toggle(0, &items[3]),
        Err(Error::Unsupported)
    );
    assert_eq!(
        c.library().unwrap().name(None, " "),
        Err(Error::CollectionName)
    );
    assert_eq!(
        c.library().unwrap().name(None, "WATCH later"),
        Err(Error::CollectionName)
    );
    assert_eq!(
        c.library().unwrap().reorder(None, 0, 1),
        Err(Error::LibraryChanged)
    );
    let old = c.library().unwrap();
    c.library().unwrap().name(None, "Evening").unwrap();
    assert_eq!(old.delete(0), Err(Error::LibraryChanged));
    c.library().unwrap().toggle(0, movie).unwrap();
    c.library().unwrap().toggle(0, &episode).unwrap();
    assert_eq!(
        c.history().unwrap().saved(&cards).unwrap(),
        [true, true, true]
    );
    let profiles = c.profiles().unwrap();
    assert_eq!(
        c.history_for(&profiles[1]).unwrap().saved(&cards).unwrap(),
        [false, false, false]
    );
    assert_eq!(
        c.history().unwrap().saved(&cards).unwrap(),
        [true, true, true]
    );
    c.library().unwrap().toggle(1, movie).unwrap();
    c.library().unwrap().reorder(Some(0), 1, 0).unwrap();
    c.library().unwrap().reorder(None, 1, 0).unwrap();
    c.library().unwrap().name(Some(1), "Weekend").unwrap();
    assert_eq!(c.library().unwrap().membership(movie).unwrap(), [true, true]);
    c.library().unwrap().toggle(0, movie).unwrap();
    c.clear_catalog(SearchKind::Movies).unwrap();
    c.clear_catalog(SearchKind::Series).unwrap();
    drop(c);
    let mut c = server.tv(&dir);
    c.select_profile(1).unwrap();
    assert!(c.library().unwrap().items(0).unwrap().is_empty());
    let profiles = c.profiles().unwrap();
    let library = c.library_for(&profiles[0]).unwrap();
    assert_eq!(
        library.names().collect::<Vec<_>>(),
        ["Watch later", "Weekend"]
    );
    assert_eq!(library.membership(movie).unwrap(), [false, true]);
    let saved = library.items(1).unwrap();
    assert!(saved[0].is_folder() && saved[0].same_entry(show));
    assert!(saved[1].is_video() && saved[1].same_entry(movie));
    assert!(saved.iter().all(|i| i.progress().is_none()));
    library.delete(1).unwrap();
    c.sign_out().unwrap();
    assert!(c.library_for(&profiles[0]).is_err());
}

#[test]
fn tv_shares_one_session_but_keeps_libraries_separate() {
    use SearchKind::{Movies, Series};
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut c = server.tv(&dir);
    assert!(!c.signed_in());
    assert_eq!(c.sign_in("   ", "a".into()), Err(Error::Credentials));
    assert_eq!(server.count(), 0);
    server.approve();
    c.sign_in(" viewer ", "never-on-disk".into()).unwrap();
    assert!(c.ready());
    assert_eq!(c.username(), Some("viewer"));
    assert!(c.settings.password.is_empty());
    assert_eq!(server.count(), 6);
    assert_eq!(c.add_profile(" "), Err(Error::ProfileName));
    c.add_profile(" Mara ").unwrap();
    assert_eq!(c.add_profile("mara"), Err(Error::ProfileName));
    c.add_profile("Žan").unwrap();
    let profiles = c.profiles().unwrap();
    assert_ne!(profiles[0].color(), profiles[1].color());
    let items = menu::parse(
        &json!({"menu":[
            {"type":"video", "url":"/Play/1", "title":"One"},
            {"type":"video", "url":"/Play/2/1/1", "title":"Pilot"}
        ]}),
        &c,
    )
    .unwrap();
    c.select_profile(0).unwrap();
    c.save_progress(Movies, &items[0], Some((10000, 30000))).unwrap();
    c.save_progress(Series, &items[1], None).unwrap();
    c.leave_profile();
    assert_eq!(c.save_progress(Movies, &items[0], None), Err(Error::Login));
    c.select_profile(1).unwrap();
    assert!(!c.has_progress(Movies).unwrap());
    assert_eq!(c.seen(&items).unwrap(), [false, false]);
    c.save_progress(Movies, &items[0], None).unwrap();
    drop(c);
    let db = fs::read(dir.path().join("stream-cinema.sqlite")).unwrap();
    assert!(!String::from_utf8_lossy(&db).contains("never-on-disk"));
    let mut c = server.tv(&dir);
    assert!(c.ready());
    assert!(c.profile().is_none());
    assert_eq!(c.profiles().unwrap(), profiles);
    c.select_profile(0).unwrap();
    assert_eq!(
        c.continue_watching(Movies).unwrap()[0]
            .progress()
            .unwrap()
            .position_ms,
        10000
    );
    assert_eq!(c.seen(&items).unwrap(), [false, true]);
    c.select_profile(1).unwrap();
    assert_eq!(c.seen(&items).unwrap(), [true, false]);
    assert_eq!(server.count(), 6);
    server.json(page());
    c.home().unwrap();
    assert_eq!(server.count(), 7);
    {
        let calls = &server.0.lock().unwrap().calls;
        assert_eq!(calls[6].headers()["X-AUTH-TOKEN"], TOKEN);
        assert!(calls[6].uri().query().unwrap().starts_with("DV=1&HDR=1"));
    }
    c.sign_out().unwrap();
    drop(c);
    let mut c = server.tv(&dir);
    assert!(!c.signed_in());
    assert!(c.state.token.is_empty() && c.state.session.is_empty());
    assert_eq!(c.profiles(), Err(Error::Login));
    assert_eq!(c.home().unwrap_err(), Error::Credentials);
    assert_eq!(server.count(), 7);
    server.approve();
    c.sign_in("another", "pw".into()).unwrap();
    assert!(c.profiles().unwrap().is_empty());
    c.sign_out().unwrap();
    server.approve();
    c.sign_in("viewer", "pw".into()).unwrap();
    assert_eq!(c.profiles().unwrap(), profiles);
}

#[test]
fn tv_renewal_retains_approval_and_never_retries_password_on_its_own() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut c = server.tv(&dir);
    server.json(json!({"error":"bad password"}));
    assert_eq!(c.sign_in("viewer", "bad".into()), Err(Error::Login));
    assert!(!c.signed_in());
    assert!(c.settings.password.is_empty());
    assert_eq!(server.count(), 1);
    server.approve();
    c.sign_in("viewer", "good".into()).unwrap();
    c.add_profile("Elena").unwrap();
    c.select_profile(0).unwrap();
    drop(c);
    server.time(4000);
    let mut c = server.tv(&dir);
    c.select_profile(0).unwrap();
    server.reply(Response::builder().status(401).body(vec![]).unwrap());
    assert_eq!(c.home().unwrap_err(), Error::Login);
    assert!(c.profile().is_none());
    assert!(!c.signed_in());
    drop(c);
    let mut c = server.tv(&dir);
    assert_eq!(server.count(), 8);
    server.login();
    c.sign_in("viewer", "changed".into()).unwrap();
    assert_eq!(server.count(), 10);
    assert_eq!(c.state.token, TOKEN);
    server.reply(Response::builder().status(503).body(vec![]).unwrap());
    assert_eq!(c.home().unwrap_err(), Error::Status(503));
    assert!(c.ready());
    server.json(json!({"error":401}));
    assert_eq!(c.home().unwrap_err(), Error::Login);
    assert!(!c.ready());
    assert!(c.state.token.is_empty());
}

#[test]
fn tv_upgrade_only_clears_legacy_history_once() {
    let dir = tempdir().unwrap();
    settings(&dir, "old-password", false);
    let server = Server::default();
    let mut c = server.client(&dir);
    server.approve();
    c.authorize().unwrap();
    let items = menu::parse(
        &json!({"menu":[{"type":"video","title":"Old","url":"/Play/1"}]}),
        &c,
    )
    .unwrap();
    c.save_progress(SearchKind::Movies, &items[0], Some((1000, 2000)))
        .unwrap();
    drop(c);
    let mut c = server.tv(&dir);
    assert!(c.ready());
    assert_eq!(c.username(), Some("test-account"));
    assert!(c.settings.password.is_empty());
    assert_eq!(
        c.db.0
            .query_row("SELECT COUNT(*) FROM watching", [], |r| r
                .get::<_, usize>(0))
            .unwrap(),
        0
    );
    c.add_profile("Alex").unwrap();
    c.select_profile(0).unwrap();
    c.save_progress(SearchKind::Movies, &items[0], Some((1100, 2000)))
        .unwrap();
    drop(c);
    let mut c = server.tv(&dir);
    c.select_profile(0).unwrap();
    assert!(c.has_progress(SearchKind::Movies).unwrap());
    c.sign_out().unwrap();
    drop(c);
    assert!(!server.tv(&dir).signed_in());
    assert_eq!(server.count(), 6);
}

#[test]
fn old_embedded_login_can_be_matched_without_a_network_request() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    settings(&dir, "old-secret", false);
    let mut c = server.client(&dir);
    server.approve();
    c.authorize().unwrap();
    drop(c);
    // A replacement client-only build no longer contains the old settings.
    fs::remove_file(dir.path().join("settings.json")).unwrap();
    let mut c = server.tv(&dir);
    assert!(!c.signed_in());
    assert_eq!(c.username(), None);
    assert_eq!(c.subscription(), Err(Error::Credentials));
    c.sign_in("test-account", "old-secret".into()).unwrap();
    assert!(c.ready());
    assert_eq!(server.count(), 6);
    c.sign_out().unwrap();
    drop(c);
    let mut c = server.tv(&dir);
    assert!(!c.signed_in());
    server.approve();
    c.sign_in("test-account", "old-secret".into()).unwrap();
    assert_eq!(server.count(), 12);
}

#[test]
fn tv_setup_retries_only_the_unfinished_part() {
    let dir = tempdir().unwrap();
    let server = Server::default();
    let mut c = server.tv(&dir);
    server.login();
    server.reply(Response::builder().status(503).body(vec![]).unwrap());
    assert_eq!(c.sign_in("new", "pw".into()), Err(Error::Status(503)));
    assert!(c.signed_in() && !c.ready());
    drop(c);
    let mut c = server.tv(&dir);
    server.backup(TOKEN);
    server.json(json!({}));
    c.finish_sign_in().unwrap();
    assert!(c.ready());
    let calls = &server.0.lock().unwrap().calls;
    assert_eq!(calls.len(), 7);
    assert_eq!(calls[3].uri().path(), "/api/file/list");
}
