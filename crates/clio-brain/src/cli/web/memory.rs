//! The memory explorer's API (`/api/memory/…`): the map of what Clio remembers, one memory whole,
//! and the person's edits. Everything goes through `memory_link`, as `clio memory` does, and every
//! change is signed by the person (`persona`), never by the agent: the page is the person's. The
//! engine's refusals (a text that looks like a secret, a block past its size…) come back as 422
//! with its words.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clio_brain::memory_link::{
    BLOCK_ENTRY_CHARS, BLOCK_NAMES, EmbedModel, MemoryLink, Place, clean_text, explain, kind_label,
    origin_label,
};
use clio_memory::{
    Category, Error, MemoryId, MemoryRow, OpId, OpKind, Relation, Sector, SectorId, State,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tiny_http::Method;

use super::super::home::Dirs;
use super::Reply;

/// Nearest neighbours per memory for the map's «near» edges.
const NEAR_K: usize = 5;
/// The most time the «near» edges may take: past it, the map gets those found so far.
const NEAR_BUDGET: Duration = Duration::from_secs(4);
/// What a node carries of its text, for the search and the hover card.
const NODE_TEXT: usize = 280;

/// The explorer's state between requests: the embedding model (loaded once, when first needed)
/// and the last «near» edges, kept while the memory does not change.
pub(crate) struct Explorer {
    model: Arc<EmbedModel>,
    near: Option<(i64, Vec<Value>, bool)>,
}

impl Explorer {
    pub(crate) fn new(model: Arc<EmbedModel>) -> Self {
        Self { model, near: None }
    }

    /// `path` is under `/api/memory`; `query` is what follows `?`.
    pub(crate) fn answer(
        &mut self,
        dirs: &Dirs,
        method: &Method,
        path: &str,
        query: &str,
        body: &[u8],
    ) -> Reply {
        let rest = path.strip_prefix("/api/memory").unwrap_or_default();
        let out = match (method, rest) {
            (Method::Get, "/graph") => {
                let near = query.split('&').any(|p| p == "near=1");
                self.graph(dirs, near)
            }
            (Method::Get, "/blocks") => match open_read(dirs, &EmbedModel::none()) {
                Ok(Some(l)) => blocks(&l).map_err(Fail::Refused),
                Ok(None) => Ok(
                    json!({"blocks": BLOCK_NAMES.map(|name| json!({"name": name, "entries": []})), "entry_chars": BLOCK_ENTRY_CHARS}),
                ),
                Err(e) => Err(e),
            },
            (Method::Patch, "/blocks") => parse(body).and_then(|e| block_edit(dirs, &e)),
            (Method::Post, "/revert") => parse::<Revert>(body).and_then(|r| {
                write(dirs, |l| {
                    let op = l.revert(OpId(r.op))?;
                    Ok(json!({"ok": true, "op": op.0}))
                })
            }),
            (Method::Post, "/relations") => parse::<Link>(body).and_then(|r| {
                let relation = r.relation().ok_or_else(|| {
                    Fail::Bad(
                        crate::cli::words::pick(
                            "type: related, compatible, scoped o conflicts_with",
                            "type: related, compatible, scoped or conflicts_with",
                        )
                        .into(),
                    )
                })?;
                write(dirs, |l| {
                    l.relate_as_person(MemoryId(r.source), MemoryId(r.target), relation)?;
                    Ok(json!({"ok": true}))
                })
            }),
            (Method::Delete, "/relations") => parse::<Link>(body).and_then(|r| {
                write(dirs, |l| {
                    l.unrelate_as_person(MemoryId(r.source), MemoryId(r.target))?;
                    Ok(json!({"ok": true}))
                })
            }),
            _ => match rest.strip_prefix("/sectors") {
                Some(more) if more.is_empty() || more.starts_with('/') => {
                    sectors(dirs, method, more, body)
                }
                _ => self.one(dirs, method, rest, body),
            },
        };
        match out {
            Ok(v) => Reply::json(200, &v),
            Err(Fail::Bad(why)) => Reply::error(400, &why),
            Err(Fail::Missing) => {
                Reply::error(404, crate::cli::words::pick("no existe", "not found"))
            }
            Err(Fail::Refused(why)) if why == explain(&Error::NotFound) => Reply::error(404, &why),
            Err(Fail::Refused(why)) => Reply::error(422, &why),
        }
    }

    /// `/{id}`, `/{id}/pin` and `/{id}/forget`.
    fn one(&self, dirs: &Dirs, method: &Method, rest: &str, body: &[u8]) -> Out {
        let mut parts = rest.trim_start_matches('/').splitn(2, '/');
        let id = parts
            .next()
            .and_then(|s| s.trim_start_matches('m').parse::<i64>().ok())
            .map(MemoryId)
            .ok_or(Fail::Missing)?;
        match (method, parts.next()) {
            (Method::Get, None) => self.detail(dirs, id),
            (Method::Patch, None) => parse::<Edit>(body).and_then(|e| edit(dirs, id, &e)),
            (Method::Post, Some("pin")) => parse::<Pin>(body).and_then(|p| {
                write(dirs, |l| {
                    if p.pinned {
                        l.pin(id)?
                    } else {
                        l.unpin(id)?
                    }
                    Ok(json!({"ok": true}))
                })
            }),
            (Method::Post, Some("forget")) => write(dirs, |l| {
                if let Some(block) = l.block_of(id)? {
                    return Err(crate::tr!(
                        "esa memoria está en tu bloque '{block}': sácala de ahí",
                        "that memory is in your block '{block}': take it out there"
                    ));
                }
                let op = l.forget_as_person(id)?;
                Ok(json!({"ok": true, "op": op.0}))
            }),
            _ => Err(Fail::Missing),
        }
    }

    /// `GET /api/memory/graph`: every active memory the person can see, and the relations
    /// between them; with `near`, each one's nearest by meaning too (only with a model).
    fn graph(&mut self, dirs: &Dirs, near: bool) -> Out {
        let none = EmbedModel::none();
        let model = if near { &self.model } else { &none };
        let Some(link) = open_read(dirs, model)? else {
            return Ok(json!({
                "nodes": [], "edges": [], "near": [], "sectors": [],
                "capabilities": {"sectors": false, "near": false},
            }));
        };
        let g = graph_of(&link)?;
        let near_edges = if near && link.has_embeddings() {
            let mark = link.engine().last_op().map_err(|e| explain(&e))?;
            match &self.near {
                Some((m, edges, partial)) if *m == mark => (edges.clone(), *partial),
                _ => {
                    let (edges, partial) = near_of(&link, &g.ids);
                    self.near = Some((mark, edges.clone(), partial));
                    (edges, partial)
                }
            }
        } else {
            (Vec::new(), false)
        };
        Ok(json!({
            "nodes": g.nodes,
            "edges": g.edges,
            "near": near_edges.0,
            "near_partial": near_edges.1,
            "sectors": g.sectors,
            "capabilities": {"sectors": true, "near": link.has_embeddings()},
        }))
    }

    /// `GET /api/memory/{id}`: the whole memory, cleaned, with its relations, its nearest, what
    /// was saved around it and its history.
    fn detail(&self, dirs: &Dirs, id: MemoryId) -> Out {
        let link = open_read(dirs, &self.model)?.ok_or(Fail::Missing)?;
        let row = link.get(id)?;
        if row.state != State::Active {
            return Err(Fail::Missing);
        }
        let title = |id: MemoryId| link.get(id).ok().map(|r| title_of(&r));
        let relations: Vec<Value> = link
            .engine()
            .relations(id)
            .map_err(|e| explain(&e))?
            .into_iter()
            .filter(|r| r.relation != Relation::NotConflict)
            .filter_map(|r| {
                let out = r.source == id;
                let other = if out { r.target } else { r.source };
                let o = link.get(other).ok().filter(|o| o.state == State::Active)?;
                Some(json!({
                    "source": r.source.0, "target": r.target.0, "id": other.0,
                    "title": title_of(&o), "type": r.relation.label(),
                    "by": clean_text(&r.by), "weight": r.confidence,
                }))
            })
            .collect();
        let near: Vec<Value> = link
            .engine()
            .neighbors(id, &link.reading_scopes(), 6)
            .unwrap_or_default()
            .into_iter()
            .map(|(r, s)| json!({"id": r.id.0, "title": title_of(&r), "score": s}))
            .collect();
        let timeline: Vec<Value> = link
            .timeline(id, 3, 3)
            .unwrap_or_default()
            .iter()
            .map(|r| json!({"id": r.id.0, "title": title_of(r), "at": r.known_since}))
            .collect();
        let history: Vec<Value> = link
            .history(id)?
            .into_iter()
            .map(|o| {
                json!({
                    "op": o.id.0, "kind": format!("{:?}", o.kind).to_lowercase(),
                    "actor": clean_text(&link.actor_name(o.actor)), "at": o.at,
                    "reverts": o.reverts.map(|r| r.0),
                    "memory": o.memory.map(|m| m.0),
                    "other": o.memory.filter(|m| *m != id).and_then(title),
                })
            })
            .collect();
        let pinned = link.is_pinned(&row);
        let uses = link
            .engine()
            .uses(&[id])
            .map_err(|e| explain(&e))?
            .get(&id)
            .copied()
            .unwrap_or(0);
        let sectors: Vec<i64> = link
            .engine()
            .sectors_of(id)
            .map_err(|e| explain(&e))?
            .iter()
            .map(|s| s.id.0)
            .collect();
        let mut memory = node(&link, &row, pinned, uses, link.block_of(id)?, &sectors);
        memory["text"] = clean_text(&row.content).into();
        memory["source"] = row.source.as_deref().map(clean_text).into();
        memory["actor_name"] = clean_text(&link.actor_name(row.actor)).into();
        memory["valid_from"] = row.valid_from.into();
        Ok(json!({
            "memory": memory,
            "relations": relations,
            "near": near,
            "timeline": timeline,
            "history": history,
        }))
    }
}

/// Why a request did not go through.
enum Fail {
    Bad(String),
    Missing,
    /// The memory's own refusal, in its words.
    Refused(String),
}

impl From<String> for Fail {
    fn from(why: String) -> Self {
        Self::Refused(why)
    }
}

type Out = Result<Value, Fail>;

fn parse<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, Fail> {
    serde_json::from_slice(body).map_err(|e| Fail::Bad(e.to_string()))
}

/// The memory as the person sees it (every place), for reading; `None` before it exists.
fn open_read(dirs: &Dirs, model: &EmbedModel) -> Result<Option<MemoryLink>, Fail> {
    Ok(MemoryLink::open_read(&dirs.data, model)?.map(MemoryLink::for_person))
}

/// For writing, as the person; it waits a little for another writer, as `clio memory` does.
fn open_write(dirs: &Dirs) -> Result<MemoryLink, Fail> {
    Ok(MemoryLink::open_write(&dirs.data, &EmbedModel::none())?.for_person())
}

fn write(dirs: &Dirs, f: impl FnOnce(&MemoryLink) -> Result<Value, String>) -> Out {
    Ok(f(&open_write(dirs)?)?)
}

/// A memory's short name: its title, else the start of its text.
fn title_of(r: &MemoryRow) -> String {
    let t = r.title.as_deref().map(clean_text).filter(|t| !t.is_empty());
    t.unwrap_or_else(|| clip(&clean_text(&r.content), 80))
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let head: String = s.chars().take(max - 1).collect();
    format!("{head}…")
}

/// A node of the map.
fn node(
    link: &MemoryLink,
    r: &MemoryRow,
    pinned: bool,
    uses: u32,
    block: Option<&str>,
    sectors: &[i64],
) -> Value {
    let (place, project) = match link.place_of(r.scope) {
        Some(Place::Personal) => ("personal", None),
        Some(Place::Lessons) => ("lessons", MemoryLink::learned_in(r).map(clean_text)),
        _ => (
            "project",
            link.place_label(r).strip_prefix("project ").map(clean_text),
        ),
    };
    json!({
        "id": r.id.0,
        "title": r.title.as_deref().map(clean_text),
        "text": clip(&clean_text(&r.content), NODE_TEXT),
        "category": r.category.map(Category::label),
        "kind": kind_label(r.kind),
        "place": place,
        "project": project,
        "actor": origin_label(r.origin),
        "pinned": pinned,
        "uses": uses,
        "at": r.known_since,
        "block": block,
        "sectors": sectors,
    })
}

struct Graph {
    ids: Vec<MemoryId>,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    /// Each sector with how many of its memories are on the map.
    sectors: Vec<Value>,
}

fn graph_of(link: &MemoryLink) -> Result<Graph, Fail> {
    let m = |e: Error| Fail::Refused(explain(&e));
    let engine = link.engine();
    let mut rows = Vec::new();
    for scope in link.reading_scopes() {
        rows.extend(engine.list(scope, Some(State::Active), None).map_err(m)?);
    }
    rows.sort_by_key(|r| r.id);
    let ids: Vec<MemoryId> = rows.iter().map(|r| r.id).collect();
    let known: HashSet<MemoryId> = ids.iter().copied().collect();
    let (pinned, uses, relations) = tables(link)?;
    let mut blocks: HashMap<MemoryId, &str> = HashMap::new();
    for name in BLOCK_NAMES {
        blocks.extend(link.block_rows(name)?.into_iter().map(|r| (r.id, name)));
    }
    let mut in_sectors: HashMap<MemoryId, Vec<i64>> = HashMap::new();
    let mut sectors = Vec::new();
    for s in link.sectors()? {
        let on: Vec<MemoryId> = s
            .members
            .into_iter()
            .filter(|m| known.contains(m))
            .collect();
        for m in &on {
            in_sectors.entry(*m).or_default().push(s.id.0);
        }
        sectors.push(json!({
            "id": s.id.0, "name": clean_text(&s.name), "color": s.color, "size": on.len(),
        }));
    }
    let nodes = rows
        .iter()
        .map(|r| {
            let uses = uses.get(&r.id).copied().unwrap_or(0);
            node(
                link,
                r,
                pinned.contains(&r.id),
                uses,
                blocks.get(&r.id).copied(),
                in_sectors.get(&r.id).map_or(&[], Vec::as_slice),
            )
        })
        .collect();
    let edges = relations
        .into_iter()
        .filter(|(s, t, r, _, _)| {
            *r != Relation::NotConflict && known.contains(s) && known.contains(t)
        })
        .map(|(s, t, r, by, weight)| {
            json!({
                "source": s.0, "target": t.0, "type": r.label(),
                "by": clean_text(&by), "weight": weight,
            })
        })
        .collect();
    Ok(Graph {
        ids,
        nodes,
        edges,
        sectors,
    })
}

type Relations = Vec<(MemoryId, MemoryId, Relation, String, f64)>;
/// The pinned memories, how often each was recalled, and every relation.
type Tables = (HashSet<MemoryId>, HashMap<MemoryId, u32>, Relations);

/// The pins, the recall counts and every relation, read at once: the engine reads its small
/// tables in one snapshot for an export without its log, where a read per memory would open the
/// file once per memory.
fn tables(link: &MemoryLink) -> Result<Tables, Fail> {
    let mut out = Vec::new();
    link.engine()
        .export_since(i64::MAX, i64::MAX, &mut out)
        .map_err(|e| explain(&e))?;
    let (mut pinned, mut uses, mut relations) = (HashSet::new(), HashMap::new(), Vec::new());
    let id = |v: &Value| v.as_i64().map(MemoryId);
    for line in out.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("pin") => pinned.extend(id(&v["memory"])),
            Some("usage") => {
                if let (Some(m), Some(n)) = (id(&v["memory"]), v["uses"].as_u64()) {
                    uses.insert(m, u32::try_from(n).unwrap_or(u32::MAX));
                }
            }
            Some("relation") => {
                let rel = serde_json::from_value::<Relation>(v["relation"].clone()).ok();
                if let (Some(s), Some(t), Some(r)) = (id(&v["source"]), id(&v["target"]), rel) {
                    let by = v["by"].as_str().unwrap_or_default().to_owned();
                    relations.push((s, t, r, by, v["confidence"].as_f64().unwrap_or(1.0)));
                }
            }
            _ => {}
        }
    }
    Ok((pinned, uses, relations))
}

/// Each memory's nearest by meaning (those with a vector), each pair once, within the budget;
/// and whether the budget cut it short.
fn near_of(link: &MemoryLink, ids: &[MemoryId]) -> (Vec<Value>, bool) {
    let start = Instant::now();
    let scopes = link.reading_scopes();
    let mut seen = HashSet::new();
    let mut edges = Vec::new();
    for id in ids {
        if start.elapsed() > NEAR_BUDGET {
            return (edges, true);
        }
        if !link.engine().has_vector(*id).unwrap_or(false) {
            continue;
        }
        for (r, score) in link
            .engine()
            .neighbors(*id, &scopes, NEAR_K)
            .unwrap_or_default()
        {
            let pair = if *id < r.id { (*id, r.id) } else { (r.id, *id) };
            if seen.insert(pair) {
                edges.push(json!({"source": pair.0.0, "target": pair.1.0, "type": "near", "weight": score}));
            }
        }
    }
    (edges, false)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    text: String,
    title: Option<String>,
    category: Option<String>,
}

/// `PATCH /api/memory/{id}`: the person's correction. A memory of a fixed block is corrected in
/// its block, where it keeps its place.
fn edit(dirs: &Dirs, id: MemoryId, e: &Edit) -> Out {
    let category =
        match e.category.as_deref().filter(|c| !c.is_empty()) {
            Some(c) => Some(Category::parse(c).ok_or_else(|| {
                Fail::Bad(crate::tr!("no hay categoría {c:?}", "no category {c:?}"))
            })?),
            None => None,
        };
    write(dirs, |l| {
        if let Some(block) = l.block_of(id)? {
            let row = l.block_replace(block, id, &e.text)?;
            return Ok(json!({"ok": true, "id": row.id.0, "op": null}));
        }
        let o = l.update_as_person(id, &e.text, e.title.as_deref(), category)?;
        if o.kind != OpKind::Update {
            return Err(if o.memory == id {
                crate::cli::words::pick(
                    "no cambió nada: la memoria guarda un título y una categoría con su texto, así que cambia también el texto",
                    "nothing changed: the memory keeps a title and a category with its text, so change the text too",
                )
                .into()
            } else {
                crate::tr!(
                    "ese texto ya es la memoria m{}",
                    "that text is already memory m{}",
                    o.memory.0
                )
            });
        }
        Ok(json!({"ok": true, "id": o.memory.0, "op": o.op.0}))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    pinned: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revert {
    op: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    source: i64,
    target: i64,
    #[serde(rename = "type", default)]
    kind: Option<String>,
}

impl Link {
    /// What the person may say of a pair (`not_conflict` is how a relation is taken away).
    fn relation(&self) -> Option<Relation> {
        Relation::parse(self.kind.as_deref().unwrap_or("related"))
            .filter(|r| *r != Relation::NotConflict)
    }
}

/// The person's blocks, each with its entries in order.
fn blocks(link: &MemoryLink) -> Result<Value, String> {
    let mut out = Vec::new();
    for name in BLOCK_NAMES {
        let entries: Vec<Value> = link
            .block_rows(name)?
            .iter()
            .map(|r| json!({"id": r.id.0, "text": clean_text(&r.content)}))
            .collect();
        out.push(json!({"name": name, "entries": entries}));
    }
    Ok(json!({"blocks": out, "entry_chars": BLOCK_ENTRY_CHARS}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "op", rename_all = "lowercase")]
enum BlockEdit {
    Add {
        block: String,
        text: String,
    },
    Replace {
        block: String,
        id: i64,
        text: String,
    },
    Remove {
        block: String,
        id: i64,
    },
}

/// `PATCH /api/memory/blocks`: one entry added, replaced or taken out, as the person; the blocks
/// as they stand after it.
fn block_edit(dirs: &Dirs, e: &BlockEdit) -> Out {
    write(dirs, |l| {
        match e {
            BlockEdit::Add { block, text } => l.block_add(block, text).map(|_| ())?,
            BlockEdit::Replace { block, id, text } => {
                l.block_replace(block, MemoryId(*id), text).map(|_| ())?;
            }
            BlockEdit::Remove { block, id } => l.block_remove(block, MemoryId(*id))?,
        }
        blocks(l)
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewSector {
    name: String,
    color: String,
    #[serde(default)]
    memories: Vec<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SectorEdit {
    name: String,
    color: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SectorChange {
    #[serde(default)]
    add: Vec<i64>,
    #[serde(default)]
    remove: Vec<i64>,
}

fn memory_ids(v: &[i64]) -> Vec<MemoryId> {
    v.iter().copied().map(MemoryId).collect()
}

fn sector_json(s: &Sector) -> Value {
    json!({
        "id": s.id.0, "name": clean_text(&s.name), "color": s.color, "at": s.at,
        "members": s.members.iter().map(|m| m.0).collect::<Vec<_>>(),
    })
}

/// `/api/memory/sectors` (list, make), `/sectors/{id}` (rename and recolor, delete) and
/// `/sectors/{id}/memories` (put in, take out), as the person. `rest` follows `/sectors`.
fn sectors(dirs: &Dirs, method: &Method, rest: &str, body: &[u8]) -> Out {
    let mut parts = rest.trim_start_matches('/').splitn(2, '/');
    let id = match parts.next().filter(|s| !s.is_empty()) {
        Some(s) => Some(SectorId(s.parse().map_err(|_| Fail::Missing)?)),
        None => None,
    };
    let ok = || Ok(json!({"ok": true}));
    let out = match (method, id, parts.next()) {
        (Method::Get, None, None) => match open_read(dirs, &EmbedModel::none())? {
            Some(l) => {
                Ok(json!({"sectors": l.sectors()?.iter().map(sector_json).collect::<Vec<_>>()}))
            }
            None => Ok(json!({"sectors": []})),
        },
        (Method::Post, None, None) => parse::<NewSector>(body).and_then(|n| {
            write(dirs, |l| {
                let id = l.create_sector_as_person(&n.name, &n.color)?;
                if let Err(why) = l.change_sector_as_person(id, &memory_ids(&n.memories), &[]) {
                    // Made whole or not at all: a refused memory leaves no empty sector behind.
                    let _ = l.delete_sector_as_person(id);
                    return Err(why);
                }
                Ok(json!({"ok": true, "id": id.0}))
            })
        }),
        (Method::Patch, Some(id), None) => parse::<SectorEdit>(body).and_then(|e| {
            write(dirs, |l| {
                l.update_sector_as_person(id, &e.name, &e.color)?;
                ok()
            })
        }),
        (Method::Delete, Some(id), None) => write(dirs, |l| {
            l.delete_sector_as_person(id)?;
            ok()
        }),
        (Method::Post, Some(id), Some("memories")) => parse::<SectorChange>(body).and_then(|c| {
            write(dirs, |l| {
                l.change_sector_as_person(id, &memory_ids(&c.add), &memory_ids(&c.remove))?;
                ok()
            })
        }),
        _ => Err(Fail::Missing),
    };
    // A sector (or a memory) that is not there is a 404; the rest in the person's language.
    out.map_err(|f| match f {
        Fail::Refused(why) if why == explain(&Error::NotFound) => Fail::Missing,
        Fail::Refused(why) => Fail::Refused(said(why)),
        f => f,
    })
}

/// The engine's refusals of a sector, which it words in English, in the person's language.
pub(super) fn said(why: String) -> String {
    const ES: [(&str, &str); 9] = [
        (
            "a sector needs a name, without spaces around it",
            "un sector necesita un nombre",
        ),
        (
            "a sector name is at most 60 characters, on one line",
            "el nombre de un sector tiene como mucho 60 caracteres, en una sola línea",
        ),
        (
            "the sector name looks like a key or token",
            "el nombre del sector parece una llave o un token",
        ),
        (
            "a sector color is #rrggbb",
            "el color de un sector es #rrggbb",
        ),
        ("there are already 100 sectors", "ya hay 100 sectores"),
        (
            "a sector holds at most 10000 memories",
            "un sector tiene como mucho 10 000 memorias",
        ),
        (
            "another sector has that name",
            "ya hay un sector con ese nombre",
        ),
        (
            "the memory is not in a state that allows it",
            "esa memoria no está activa: no entra en un sector",
        ),
        ("not allowed for this actor", "solo tú cambias los sectores"),
    ];
    if crate::cli::words::lang() != crate::cli::setup::text::Lang::Es {
        return why;
    }
    ES.iter()
        .find(|(en, _)| *en == why)
        .map_or(why, |(_, es)| (*es).to_owned())
}
