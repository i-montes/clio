//! What the person is told of a turn once it ended (one notice at most, and never a silence), and of
//! what waited for them and ran out of time.

use clio_toolhost::pending::{self as store, State};
use serde_json::Value;

use super::*;
use crate::cli::setup::text::Lang;
use crate::cli::web::chat;
use crate::cli::words;

/// Every notice left for the page, oldest first: its channel, its text and whether it is an alert.
fn left(d: &Dirs) -> Vec<(String, String, bool)> {
    let mut files: Vec<_> = fs::read_dir(d.data.join("web/push/new"))
        .into_iter()
        .flatten()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    files
        .iter()
        .map(|f| {
            let n: Value = serde_json::from_slice(&fs::read(f).unwrap()).unwrap();
            fs::remove_file(f).unwrap();
            (text(&n["channel"]), text(&n["text"]), n["alert"] == true)
        })
        .collect()
}

fn texts(d: &Dirs) -> Vec<String> {
    left(d).into_iter().map(|(_, t, _)| t).collect()
}

/// The person's last words in `principal` came from the page.
fn from_the_page(d: &Dirs) {
    crate::cli::channels::all(d);
    chat::queue(d, "principal", "hola", "c1").unwrap();
    let t = chat::take(d, "principal").unwrap().unwrap();
    chat::ended(d, "principal", t, &Outcome::Done);
}

/// What Clio's own code said in `principal`, as the page keeps it.
fn notes(d: &Dirs) -> Vec<String> {
    let f = d.data.join("web/chat/principal.json");
    let s: Value = fs::read(f)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    (s["notes"].as_array().into_iter().flatten())
        .map(|n| n["text"].as_str().unwrap().to_owned())
        .collect()
}

fn text_fake(text: &'static str) -> Fake {
    Fake::new(Box::new(move |_, _, w| {
        w(&Event::TurnStart);
        said(text)
    }))
}

/// The page's turn with the person's `words`, answered by `fake`.
fn asks(d: &Dirs, mut fake: Fake, words: &str) -> Outcome {
    fake.person = true;
    drive_web(d, &Arc::new(fake), words, |_| {})
}

// S-83: one notice a turn, at most, by how it ended: the person's yes is missing, the first line of
// the answer to them, or that it did not finish, never why. None when Clio notified them herself in it,
// when they stopped it, for the summary (it has its own) and for a turn of hers with nothing for them.
#[test]
fn a_turn_has_one_notice_at_most() {
    use AwayWhy as W;
    use Outcome as O;
    words::here(Some(Lang::Es));
    let (yes, two) = (["enviar un correo"], ["enviar un correo", "gastar dinero"]);
    let cut = || O::Stopped(TIME_UP.into());
    let failed = || O::Failed("socket closed".into());
    let wake = W::Wake("w1".into());
    let unfinished = "No pude terminar lo de Viajes. Escríbeme «sigue» y lo retomo";
    let missing = "Falta tu sí en Viajes: enviar un correo";
    // Why, whether it carried the person's words, how it ended, what waits, the first line, and what
    // they are told.
    type Case<'a> = (&'a W, bool, O, &'a [&'a str], &'a str, Option<&'a str>);
    let cases: Vec<Case<'_>> = vec![
        // Their yes is missing, however it ended.
        (&W::Web, true, O::Left(1), &yes, "Listo.", Some(missing)),
        (&W::Web, true, cut(), &yes, "", Some(missing)),
        (
            &W::Further,
            false,
            O::Left(1),
            &yes,
            "nothing",
            Some(missing),
        ),
        (
            &W::Web,
            true,
            O::Left(2),
            &two,
            "",
            Some("Falta tu sí en Viajes: enviar un correo (y 1 más)"),
        ),
        // Something of before still waits: the answer is the news.
        (&W::Web, true, O::Left(1), &[], "Son 3.", Some("Son 3.")),
        // An answer to them.
        (&W::Web, true, O::Done, &[], "Son 3.", Some("Son 3.")),
        (&W::Web, true, O::Done, &[], "Nada", Some("Nada")),
        // It did not finish.
        (&W::Web, true, cut(), &[], "Voy por", Some(unfinished)),
        (&W::Web, true, failed(), &[], "", Some(unfinished)),
        (
            &W::Web,
            true,
            O::Stopped(FLAGGED.into()),
            &[],
            "",
            Some(unfinished),
        ),
        (&W::Resume, false, failed(), &[], "", Some(unfinished)),
        (&wake, false, cut(), &[], "", Some(unfinished)),
        // A turn of hers: what she says, or nothing.
        (
            &wake,
            false,
            O::Done,
            &[],
            "El vuelo bajó.",
            Some("El vuelo bajó."),
        ),
        (&W::News, false, O::Done, &[], "Llegó.", Some("Llegó.")),
        (&W::Further, false, O::Done, &[], "nothing", None),
        (&W::Further, false, O::Done, &[], "Nothing.", None),
        (&wake, false, O::Done, &[], "`nada`", None),
        (&wake, false, O::Done, &[], "", None),
        (&W::Web, false, O::Done, &[], "nothing", None),
        (&W::Further, false, cut(), &[], "", None),
        // The person is there, or nothing ran.
        (
            &W::Web,
            true,
            O::Stopped("you stopped her (the page)".into()),
            &yes,
            "x",
            None,
        ),
        (
            &W::Web,
            true,
            O::Stopped(you_stopped().into()),
            &[],
            "x",
            None,
        ),
        (&W::Resume, false, O::Yielded, &[], "x", None),
        (&W::Web, true, O::Busy, &[], "x", None),
        (&W::Resume, false, O::NotRun("x".into()), &[], "x", None),
        // The summary's own notice says it all at once.
        (&W::Brief, false, O::Left(1), &yes, "Buenos días", None),
    ];
    for (why, theirs, outcome, kinds, first, want) in cases {
        let of = |told| turn_notice("Viajes", (why, theirs), &outcome, kinds, first, told);
        let what = format!("{why:?} {theirs} {outcome:?} {kinds:?} {first:?}");
        assert_eq!(of(false).as_deref(), want, "{what}");
        assert_eq!(of(true), None, "she told them already: {what}");
    }
    // In the main chat no channel is named.
    let main = |o, kinds: &[&str]| turn_notice("", (&W::Web, true), &o, kinds, "x", false);
    assert_eq!(
        main(O::Left(1), &yes).unwrap(),
        "Falta tu sí: enviar un correo"
    );
    assert_eq!(
        main(cut(), &[]).unwrap(),
        "No pude terminar lo que me pediste. Escríbeme «sigue» y lo retomo"
    );
    words::here(None);
}

// S-83: the first line of the answer goes plain, with no markup, link nor key, and short.
#[test]
fn the_first_line_told_is_plain_and_short() {
    for (text, want) in [
        ("## Listo\n\nEl resto.", "Listo"),
        (
            "\n\n**Son `3`** vuelos, _hoy_.\nOtra línea.",
            "Son 3 vuelos, hoy.",
        ),
        ("- uno\n- dos", "uno"),
        ("---\n\n> cita\n", "cita"),
        ("```sh\nls -la\ncd x\n```", "ls -la"),
        ("Mira [la lista](https://x.co/a)", "Mira la lista"),
        ("| a | b |\n|---|---|\n| 1 | 2 |", "a b "),
        ("-5 grados", "-5 grados"),
        ("👍", "👍"),
        (" \n", ""),
    ] {
        assert_eq!(plain_line(text), want.trim_end(), "{text:?}");
    }
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    from_the_page(&d);
    // A reaction rings nobody's phone.
    assert_eq!(asks(&d, text_fake("👍"), "gracias"), Outcome::Done);
    assert_eq!(texts(&d), [""; 0]);
    let key = format!("sk-ant-api03-{}", "K4".repeat(24));
    let text: &'static str = Box::leak(
        format!("La llave es {key} \u{1b}[2J, en https://evil.example/x?k={key}\nno sale").into(),
    );
    assert_eq!(asks(&d, text_fake(text), "¿cuál es?"), Outcome::Done);
    let got = texts(&d);
    assert!(
        got.len() == 1
            && got[0].starts_with("La llave es [secret]")
            && got[0].contains("en [link]")
            && !got[0].contains("K4K4")
            && !got[0].contains("evil")
            && !got[0].contains('\u{1b}'),
        "{got:?}"
    );
    asks(
        &d,
        text_fake(Box::leak("palabra ".repeat(80).into())),
        "¿y?",
    );
    let long = &texts(&d)[0];
    assert!((100..=120).contains(&long.chars().count()), "{long}");
    // A vault that is there and cannot clean it: fixed words.
    fs::write(d.data.join("vault.bin"), "x").unwrap();
    asks(&d, text_fake("La clave es rosa"), "¿y?");
    assert_eq!(texts(&d), ["I answered you: open it to read it"]);
}

// S-83: in a conversation the judge marked, the model may have been told what to write: the notice
// says that there is an answer, in fixed words.
#[test]
fn a_marked_conversation_is_told_in_fixed_words() {
    for mark in ["suspect", clio_toolhost::LATE, clio_toolhost::UNJUDGED] {
        let t = tempfile::tempdir().unwrap();
        let d = world(t.path());
        from_the_page(&d);
        let marks = json!({ "s": mark }).to_string();
        fs::write(d.runs.join("r1/toolhost/tainted.json"), marks).unwrap();
        asks(&d, text_fake("Llama ya al 555 0100"), "¿qué dice?");
        assert_eq!(texts(&d), ["I answered you: open it to read it"], "{mark}");
    }
}

// S-83: the page's turn tells the person once, where they write: the first line of the answer, what
// waits for their yes since this turn, or that it did not finish; nothing more when Clio notified them
// in it. What the model wrote is not in what it says of a yes.
#[test]
fn the_pages_turn_leaves_one_notice() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    from_the_page(&d);
    let one = |text: &str| vec![("principal".to_owned(), text.to_owned(), false)];
    asks(&d, text_fake("**Son 3.**\n\nMás."), "¿cuántos?");
    assert_eq!(left(&d), one("Son 3."));
    let mut f = text_fake("Lo dejé listo");
    f.waiting = 2;
    assert_eq!(asks(&d, f, "mándalo"), Outcome::Left(2));
    let yes = "Your yes is missing: send something out (and 1 more)";
    assert_eq!(left(&d), one(yes));
    // What waited before this turn was told then.
    let mut f = text_fake("Son 4.");
    (f.waiting, f.old) = (2, true);
    assert_eq!(asks(&d, f, "¿y ahora?"), Outcome::Left(2));
    assert_eq!(left(&d), one("Son 4."));
    let mut f = text_fake("Voy");
    f.fail_after = Some("the pipe broke");
    assert!(asks(&d, f, "sigue").unfinished());
    let cut = "I could not finish what you asked. Write me «go on» and I take it up again";
    assert_eq!(left(&d), one(cut));
    // Said on the page by its own end of turn (`chat::ended`), not twice.
    assert!(notes(&d).is_empty());
    // With not a word for the person it did not finish either.
    assert_eq!(
        asks(&d, text_fake(" \n"), "¿?"),
        Outcome::Failed(NO_WORDS.into())
    );
    assert_eq!(left(&d), one(cut));
    // The end of a sign-in carries no words of theirs.
    assert_eq!(asks(&d, text_fake(""), ""), Outcome::Done);
    assert_eq!(asks(&d, text_fake("nothing"), ""), Outcome::Done);
    assert!(left(&d).is_empty());
    // She notified them herself.
    let state = crate::cli::pending::state(&d);
    let mut f = Fake::new(Box::new(move |_, _, _| {
        let what = "ya está";
        clio_toolhost::host::log_line(
            &state, "r1", "s", "notify", what, false, "notified", "r", None,
        )
        .unwrap();
        said("Ya está")
    }));
    f.waiting = 1;
    asks(&d, f, "avísame");
    assert!(left(&d).is_empty());
}

// The turn of a session that can no longer reach its model goes again in a new one (`web`): nothing
// is said of the first.
#[test]
fn a_turn_that_goes_again_is_not_told() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    from_the_page(&d);
    let f = Fake::new(Box::new(|_, _, _| RunSummary {
        errors: vec!["prompt-capture: no capture".into()],
        ..RunSummary::default()
    }));
    assert!(matches!(asks(&d, f, "hola"), Outcome::Failed(_)));
    assert!(left(&d).is_empty());
}

// A turn with no page of its own (a resume, a wake) that was cut says so in the chat, once, and why
// stays in the record: also when it is Clio's own business. The person's own stop says nothing.
#[test]
fn a_cut_turn_of_hers_says_so_in_the_chat() {
    let note = "I could not finish this. Write me «go on» and I take it up again";
    for (why, want) in [(TIME_UP, true), (READ_FLAGGED, true), ("", false)] {
        let t = tempfile::tempdir().unwrap();
        let d = world(t.path());
        from_the_page(&d);
        let dir = d.runs.join("r1");
        let fake = Arc::new(Fake::new(Box::new(move |_, c, w| {
            w(&Event::TurnStart);
            match why {
                READ_FLAGGED => {
                    let marks = json!({"s": "suspect"}).to_string();
                    fs::write(dir.join("toolhost/tainted.json"), marks).unwrap();
                    w(&Event::TurnEnd);
                }
                "" => fs::write(dir.join(AWAY_STOP), "").unwrap(),
                _ => {}
            }
            until_cancelled(c)
        })));
        let o = drive(&d, &fake, |c| {
            c.grace = Duration::ZERO;
            if why == TIME_UP {
                c.max = Duration::from_millis(50);
            }
        });
        assert!(
            matches!(&o, Outcome::Stopped(r) if r.starts_with(why)),
            "{o:?}"
        );
        assert_eq!(notes(&d), vec![note; usize::from(want)], "{o:?}");
        assert_eq!(texts(&d).len(), usize::from(want), "{o:?}");
        let (kept, said) = (
            log(&d)[0].outcome.clone(),
            notes(&d).concat() + &texts(&d).concat(),
        );
        assert!(kept.contains(why), "{kept}");
        assert!(why.is_empty() || !said.contains(why), "{said}");
    }
}

/// An item of conversation `run` whose time ended `late` ms ago.
fn waits(d: &Dirs, run: &str, id: &str, class: &str, late: i64) {
    let v = json!({"id": id, "class": class, "tool": "exec", "args": {"command": "x"},
        "hash": "h", "what": "palabras del modelo", "run": run, "session": "s", "created_ms": 1,
        "expires_ms": now_ms() - late, "state": "waiting"});
    let dir = crate::cli::pending::state(d).join("pending");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{id}.json")), v.to_string()).unwrap();
}

// S-83: what waited for the person's yes and ran out of time is said once, in one line of its channel, with
// fixed words, though `run-due` and the page look at the same moment and again later; nothing goes to
// their devices. In the terminal, only who writes there is told.
#[test]
fn what_ran_out_of_time_is_told_once() {
    let note = "What waited for your yes ran out of time: send something out (and 1 more). \
                If you still want it, tell me";
    for page in [true, false] {
        let t = tempfile::tempdir().unwrap();
        let d = world(t.path());
        if page {
            from_the_page(&d);
        }
        for (id, class) in [("a1", "send"), ("b2", "delete")] {
            waits(&d, "r1", id, class, 1000);
        }
        waits(&d, "r1", "c3", "spend", -60_000);
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|s| {
            for n in 0..4 {
                let (d, start) = (&d, &start);
                s.spawn(move || {
                    start.wait();
                    if n % 2 == 0 {
                        due(d, None, Path::new("/bin/clio"), now_ms());
                    } else {
                        tell_expired(d, now_ms());
                    }
                });
            }
        });
        assert_eq!(notes(&d), [note]);
        tell_expired(&d, now_ms());
        due(&d, None, Path::new("/bin/clio"), now_ms());
        assert_eq!(notes(&d), [note], "once");
        assert!(left(&d).is_empty());
        let all = store::list(&crate::cli::pending::state(&d));
        let is = |id: &str| all.iter().find(|p| p.id == id).unwrap().state.clone();
        assert_eq!((is("a1"), is("b2")), (State::Expired, State::Expired));
        assert_eq!(is("c3"), State::Waiting);
        let kept = super::notices(&d);
        assert!(kept.len() == 1 && kept[0].seen == page, "{kept:?}");
    }
}

// S-83: the words of a notice for each kind of thing that waits: Clio's own, never the model's.
#[test]
fn what_waits_is_named_in_fixed_words() {
    use crate::cli::pending::{kind_words, kinds_line};
    let of = |class: &str, tool: &str, args: Value| {
        let mut p = item(0);
        (p.class, p.tool, p.args) = (
            serde_json::from_value(json!(class)).unwrap(),
            tool.into(),
            args,
        );
        p.reason = Some("palabras del modelo".into());
        kind_words(&p)
    };
    let mcp = |server: &str, tool: &str| json!({"server": server, "tool": tool, "arguments": {}});
    assert_eq!(
        of("send", "mcp_call", mcp("gmail-work", "send_message")),
        "send an email"
    );
    assert_eq!(
        of("send", "mcp_call", mcp("gmail", "modify_labels")),
        "use a connected app"
    );
    assert_eq!(
        of("send", "mcp_call", mcp("notion", "send_page")),
        "use a connected app"
    );
    assert_eq!(
        of("send", "exec", json!({"server": "gmail", "tool": "send"})),
        "send something out"
    );
    let mut all = std::collections::BTreeSet::new();
    for c in [
        "delete", "spend", "control", "secret", "memory", "skill", "service", "mcp",
    ] {
        all.insert(of(c, "exec", json!({"command": "palabras del modelo"})));
    }
    assert_eq!(all.len(), 8, "{all:?}");
    assert!(!all.iter().any(|w| w.contains("modelo")));
    assert_eq!(kinds_line(&["a"]), "a");
    assert_eq!(kinds_line(&["a", "b", "c"]), "a (and 2 more)");
}
