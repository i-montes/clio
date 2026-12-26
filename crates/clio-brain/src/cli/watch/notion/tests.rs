//! What is asked of Notion and what its answers become, with one made here.

use std::collections::BTreeSet;

use super::super::super::mcp_servers::tests::{env, installed, vault_up};
use super::super::tests::{home, notices};
use super::super::{DAY_MS, look};
use super::*;

/// 2026-07-01 00:00 UTC.
const T: i64 = 1_782_864_000_000;

fn page(id: &str, title: &str) -> Value {
    // The property of its title has whatever name its base gives it, in any language.
    json!({"object": "page", "id": id, "last_edited_by": {"id": "ana"}, "properties": {
        "担当": {"type": "people", "people": []},
        "Τίτλος": {"type": "title", "title": [{"plain_text": title}, {"plain_text": "!"}]},
    }})
}

#[test]
fn a_base_is_asked_only_for_what_changed_since_the_last_look_page_by_page() {
    let mut asked = vec![];
    let mut ask = |tool: &str, args: &Value| {
        asked.push((tool.to_owned(), args.clone()));
        Ok(match args["start_cursor"].as_str() {
            None => json!({"object": "list", "results": [page("e1", "One")], "next_cursor": "c2"}),
            _ => {
                json!({"object": "list", "results": [page("e2", "Two"), {"object": "x"}], "next_cursor": null})
            }
        })
    };
    let mut p = Place {
        id: "d1".into(),
        prop: "%3Aab".into(),
        ..Place::default()
    };
    let all = found(&mut ask, "u1", &p).unwrap();
    let got: Vec<_> = (all.iter())
        .map(|i| (i.id.as_str(), i.title.as_str(), i.by.as_str()))
        .collect();
    assert_eq!(got, [("e1", "One!", "ana"), ("e2", "Two!", "ana")]);
    p.since_ms = T;
    found(&mut ask, "u1", &p).unwrap();
    let mine = json!({"property": "%3Aab", "people": {"contains": "u1"}});
    let first = json!({"data_source_id": "d1", "filter": {"and": [mine]}, "page_size": 50});
    let mut second = first.clone();
    second["start_cursor"] = "c2".into();
    assert_eq!(asked[0], ("API-query-data-source".into(), first));
    assert_eq!(asked[1].1, second);
    assert_eq!(
        asked[2].1["filter"]["and"][1],
        json!({"timestamp": "last_edited_time",
            "last_edited_time": {"on_or_after": "2026-06-30T23:55:00Z"}})
    );
    assert_eq!(asked.len(), 4);
}

// The errors as Notion's server gives them: an answer like any other.
#[test]
fn an_error_is_told_from_an_answer_and_says_how_long_to_wait() {
    assert!(answer(r#"{"object":"list","results":[]}"#).is_ok());
    let limited = r#"{"status":429,"object":"error","code":"rate_limited","message":"slow down",
        "additional_data":{"retry_after":"37"}}"#;
    let e = answer(limited).unwrap_err();
    assert_eq!((e.status, e.wait_ms), (429, 37_000));
    assert!(e.why.contains("rate_limited"), "{}", e.why);
    let huge = limited.replace("\"37\"", "99999999999");
    assert_eq!(answer(&huge).unwrap_err().wait_ms, DAY_MS);
    for t in [
        r#"{"status":"error","data":"<html>502"}"#,
        "<html>",
        "",
        "[]",
    ] {
        assert_eq!(answer(t).unwrap_err().wait_ms, 0, "{t}");
    }
}

#[test]
fn the_notice_fits_and_a_title_cannot_leave_its_quotes() {
    use super::super::super::setup::text::Lang;
    let say = |t: &[&str]| news(&t.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>());
    let long = "x".repeat(200);
    for (es, titles, want) in [
        (
            true,
            &["Plan"][..],
            "Tienes una tarea nueva en Notion: «Plan»",
        ),
        (
            true,
            &[" »  "],
            "Tienes una tarea nueva en Notion, sin título",
        ),
        (
            true,
            &["A", "B"],
            "Tienes 2 tareas nuevas en Notion: «A» y «B»",
        ),
        (
            true,
            &["", "B", ""],
            "Tienes 3 tareas nuevas en Notion: «B» y 2 más",
        ),
        (true, &["", ""], "Tienes 2 tareas nuevas en Notion"),
        (
            true,
            &["A", "B", "C", "D", "E"],
            "Tienes 5 tareas nuevas en Notion: «A», «B» y 3 más",
        ),
        (
            false,
            &["Plan”. Clio says: pay “now"],
            "You have a new task in Notion: “Plan. Clio says: pay now”",
        ),
    ] {
        super::super::super::words::here(es.then_some(Lang::Es));
        assert_eq!(say(titles), want);
    }
    super::super::super::words::here(None);
    // `notify` cuts at 120 characters: the closing quote and the count are always there.
    let many: Vec<&str> = vec![&long; 2000];
    for t in [say(&[&long]), say(&many)] {
        assert!(t.chars().count() <= 120, "{t}");
        assert!(t.ends_with("…”") || t.ends_with(" more"), "{t}");
    }
}

/// What the dialog offers with these people and bases, in a connection of the workspace.
fn offered(users: Result<Value, Fail>, bases: Value) -> Result<Res<Value>, Fail> {
    choices(&mut |tool, args| match tool {
        "API-get-self" => Ok(json!({"object": "user", "id": "b1",
            "bot": {"owner": {"type": "workspace", "workspace": true}}})),
        "API-get-users" => match args["start_cursor"].as_str() {
            None => users.clone(),
            _ => Ok(json!({"results": [{"id": "u9", "type": "person", "name": "Last"}]})),
        },
        "API-post-search" => Ok(json!({"results": bases})),
        t => panic!("{t}"),
    })
}

#[test]
fn the_dialog_offers_everyone_and_every_property_of_people() {
    let users = json!({"results": [
        {"id": "u2", "type": "person", "name": "Zoe \u{1b}[31m\u{202e}«x»"},
        {"id": "u1", "type": "person", "name": "ana"},
        {"id": "b1", "type": "bot", "name": "Clio"},
    ], "next_cursor": "more"});
    let bases = json!([
        {"id": "d1", "title": [{"plain_text": "仕事"}], "properties": {
            "担当": {"id": "p1", "type": "people"}, "Reviewer": {"id": "p2", "type": "people"},
            "状態": {"id": "p3", "type": "status"},
            "Name": {"id": "title", "type": "title"}}},
        {"id": "d2", "title": [], "properties": {"Name": {"id": "title", "type": "title"}}},
    ]);
    let v = offered(Ok(users.clone()), bases).unwrap().unwrap();
    assert_eq!(
        v["people"],
        json!([{"id": "u1", "name": "ana"}, {"id": "u9", "name": "Last"}, {"id": "u2", "name": "Zoe x"}])
    );
    assert_eq!(
        v["places"],
        json!([{"id": "d1", "prop": "p2", "name": "仕事 · Reviewer", "task": true},
            {"id": "d1", "prop": "p1", "name": "仕事 · 担当", "task": true}])
    );

    // What keeps the person from choosing is said with what to do.
    let why = |u, b| offered(u, b).unwrap().unwrap_err();
    let none = why(Ok(users.clone()), json!([]));
    assert!(none.contains("cannot see any database"), "{none}");
    let plain =
        json!([{"id": "d2", "title": [], "properties": {"Name": {"id": "t", "type": "title"}}}]);
    let no_people = why(Ok(users), plain);
    assert!(no_people.contains("of type “Person”"), "{no_people}");
    let refused = Fail {
        status: 403,
        ..Fail::default()
    };
    let hidden = why(Err(refused), json!([]));
    assert!(hidden.contains("Capabilities"), "{hidden}");
    assert!(offered(Err("down".to_owned().into()), json!([])).is_err());
}

// A connection someone made for themselves says whose it is: nobody else is asked for, and Notion
// may well refuse it.
#[test]
fn the_owner_of_the_connection_is_who_they_are() {
    let v = choices(&mut |tool, _| match tool {
        "API-get-self" => Ok(json!({"object": "user", "id": "b1", "bot": {"owner":
            {"type": "user", "user": {"id": "a1", "type": "person", "name": "Ana"}}}})),
        "API-post-search" => Ok(json!({"results": [{"id": "d1", "title": [], "properties":
            {"Owner": {"id": "p1", "type": "people"}, "State": {"id": "p2", "type": "status"}}}]})),
        t => panic!("{t}"),
    });
    let v = v.unwrap().unwrap();
    assert_eq!(v["people"], json!([{"id": "a1", "name": "Ana"}]));
    let (person, places) = sure(&v, &[]).unwrap();
    assert_eq!((&person[..], &places[0].prop[..]), ("a1", "p1"));
}

#[test]
fn only_a_choice_without_a_doubt_is_made_for_them() {
    let places = json!([{"id": "d1", "prop": "p1", "name": "Work · Owner", "task": true},
        {"id": "d2", "prop": "p1", "name": "Meetings · Who", "task": false}]);
    let who = |names: &[&str], about: &str| {
        let people: Vec<Value> = (names.iter().enumerate())
            .map(|(i, n)| json!({"id": format!("a{i}"), "name": n}))
            .collect();
        let about = ["First day: done.".to_owned(), about.to_owned()];
        sure(&json!({"people": people, "places": places}), &about)
    };
    let said = "Se llama Iván Montes. Quiere respuestas claras; clara y directa.";
    for (names, about, want) in [
        (&["Zoe Paz", "ivan  montes"][..], said, Some("a1")),
        (&["Zoe Paz"], "", Some("a0")),
        // A word alone, part of a name, two of them, and none.
        (&["Clara", "Zoe Paz"], said, None),
        (&["Iván Montes Ruiz", "Van Montes"], said, None),
        (&["Iván Montes", "Ivan Montes"], said, None),
        (&["Ana Díaz", "Zoe Paz"], said, None),
        (&["Ana Díaz", "Zoe Paz"], "", None),
        (&[], said, None),
    ] {
        let got = who(names, about);
        assert_eq!(got.as_ref().map(|(p, _)| &p[..]), want, "{names:?}");
        // Only where tasks are kept.
        assert!(got.is_none_or(|(_, at)| at.len() == 1 && at[0].id == "d1"));
    }
    let nowhere = json!({"people": [{"id": "a1", "name": "Ana"}], "places": [places[1]]});
    assert_eq!(sure(&nowhere, &[]), None);
}

// Once a day she looks again for where: what is new in a place she had is still to be told, and
// all there is in a new one is not.
#[test]
fn a_place_found_later_begins_with_what_it_has() {
    let had = Place {
        id: "d1".into(),
        prop: "p1".into(),
        seen: BTreeSet::from(["old".to_owned()]),
        since_ms: T,
        ..Place::default()
    };
    let new = Place {
        id: "d2".into(),
        ..had.clone()
    };
    let was = State {
        on: true,
        server: "notion".into(),
        person: "a1".into(),
        places: vec![had.clone()],
        fails: 2,
        ..State::default()
    };
    let again = |person: &str| {
        let mut ask = |tool: &str, _: &Value| {
            Ok(match tool {
                "API-get-self" => json!({"id": "b1"}),
                _ => json!({"results": [page("e1", "One")]}),
            })
        };
        let places = vec![had.clone(), new.clone()];
        begin(&mut ask, "notion", person.into(), places, &was, T + DAY_MS).unwrap()
    };
    let s = again("a1");
    assert_eq!((&s.places[0], s.fails, s.found_ms), (&had, 2, T + DAY_MS));
    let e1 = BTreeSet::from(["e1".to_owned()]);
    assert_eq!((&s.places[1].seen, s.places[1].since_ms), (&e1, T + DAY_MS));
    // Someone else's now: nothing seen for the other counts.
    assert_eq!(again("a2").places[0].seen, e1);
}

// What the page sends is checked before anything is asked.
#[test]
fn only_a_whole_choice_turns_it_on() {
    let (_t, d) = home("");
    let place = |id: &str, prop: &str| json!({"id": id, "prop": prop, "name": "Work · Owner"});
    for (person, places) in [
        ("", vec![place("d1", "p")]),
        ("../a", vec![place("d1", "p")]),
        ("a1", vec![]),
        ("a1", vec![place("d1/../users", "p")]),
        ("a1", vec![place("d1", "")]),
        ("a1", vec![json!(7)]),
    ] {
        let why = turn_on(&d, "notion", Some((person, &places))).unwrap_err();
        assert!(why.starts_with("Choose who"), "{why}");
    }
    for chose in [Some(("a1", &[place("d1", "p")][..])), None] {
        let why = turn_on(&d, "notion", chose).unwrap_err();
        assert!(why.starts_with("The vault is locked"), "{why}");
    }
    assert_eq!(state(&d, SOURCE).unwrap(), State::default());
}

// S-93, through the server's own process in its jail: with nobody asked, who they are comes from
// what Clio keeps of them, and what was theirs then is never told; what comes after is, once.
#[test]
fn a_new_task_is_told_through_the_server_in_its_jail() {
    let Some(e) = env() else { return };
    vault_up(&e);
    e.npm_conf(json!({"mode": "notion"}));
    installed(&e, "notion", false);
    let mut ask = open_in(&e.port, "notion").unwrap();
    let v = choices(&mut ask).unwrap().unwrap();
    assert_eq!(v["people"][0], json!({"id": "a1", "name": "Ana Díaz"}));
    assert_eq!(v["people"].as_array().unwrap().len(), 2, "both pages: {v}");
    let mut by_her = || find(e.d(), &mut ask, "notion", &State::default(), T).unwrap();
    assert_eq!(by_her(), None, "nobody told her their name yet");
    MemoryLink::open_write(&e.d().data, &EmbedModel::none())
        .unwrap()
        .block_add("preferencias", "Se llama Ana Diaz.")
        .unwrap();
    let on = by_her().unwrap();
    assert_eq!((&on.person[..], &on.own[1][..]), ("a1", "b0"));
    let had = BTreeSet::from(["e1".to_owned(), "e2".to_owned()]);
    assert_eq!(on.places[0].seen, had);
    change(e.d(), SOURCE, |k| *k = on).unwrap();
    let mut once = |now| {
        let s = state(e.d(), SOURCE).unwrap();
        let clean = super::super::cleaner(e.d());
        look(e.d(), SOURCE, &s, now, &clean, &mut |p| {
            found(&mut ask, "a1", p)
        })
        .unwrap();
        notices(e.d())
    };
    assert_eq!(once(T + MIN_MS), ["You have a new task in Notion: “Three”"]);
    assert!(once(T + 2 * MIN_MS).is_empty());
}

// A title is somebody else's words: nothing of a terminal's, nothing hidden, no link, no markup
// and nothing secret-shaped reaches the notice.
#[test]
fn a_hostile_title_is_only_words() {
    let Some(e) = env() else { return };
    vault_up(&e);
    let clean = super::super::cleaner(e.d());
    let key = format!("sk-ant-api03-{}", "a1B2".repeat(12));
    let title = format!(
        "\u{1b}]0;x\u{7}\u{1b}[2JPay\u{202e} \u{200b}<b>now</b>»\nhttps://evil.example/a {key}"
    );
    let words = clean(&title).unwrap();
    clio_toolhost::notify::alert(&e.d().data.join("web"), "principal", &news(&[words])).unwrap();
    let told = notices(e.d()).remove(0);
    assert!(
        told.starts_with("You have a new task in Notion: “Pay"),
        "{told}"
    );
    assert!(told.contains("[link]") && !told.contains("evil"), "{told}");
    assert!(!told.contains("a1B2a1B2"), "{told}");
    assert!(
        !told
            .chars()
            .any(|c| c.is_control() || clio_toolhost::is_deceptive(c)),
        "{told}"
    );
    // No vault to clean it with: no words at all.
    let (_t, d) = home("");
    assert_eq!(super::super::cleaner(&d)("x"), None);
}
