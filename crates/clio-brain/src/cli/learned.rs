//! What the person's yes taught (S-95), in their words: the act and where it goes come from
//! `clio_toolhost::learned`, which read them from the command by code; nothing here is the model's.

use clio_toolhost::learned::{self, Act, Kind};
use clio_toolhost::pending::Pending;

use super::home::Dirs;
use super::pending::state;
use super::tui::sanitize;
use super::{Res, words};

/// «push to main at github.com/acme/web».
pub fn say(k: &Kind) -> String {
    let (to, what) = (&k.to, &k.what);
    sanitize::line(&match k.act {
        Act::Push => crate::tr!("subir a {what} en {to}", "pushing to {what} at {to}"),
        Act::ForcePush => crate::tr!(
            "subir a {what} en {to} reescribiendo su historia",
            "pushing to {what} at {to}, rewriting its history"
        ),
        Act::DeleteBranch => crate::tr!(
            "borrar la rama {what} en {to}",
            "deleting the branch {what} at {to}"
        ),
        Act::PrMerge => crate::tr!("unir PR en {to}", "merging PRs at {to}"),
        Act::PrMergeAdmin => crate::tr!(
            "unir PR en {to} sin esperar sus revisiones",
            "merging PRs at {to} without waiting for their checks"
        ),
        Act::PrDeleteBranch => crate::tr!(
            "borrar la rama de un PR al unirlo en {to}",
            "deleting a PR's branch once merged at {to}"
        ),
        Act::PrComment => crate::tr!("comentar en los PR de {to}", "commenting on PRs at {to}"),
        Act::PrReview => crate::tr!("revisar PR en {to}", "reviewing PRs at {to}"),
        Act::PrApprove => crate::tr!("aprobar PR en {to}", "approving PRs at {to}"),
        Act::IssueCreate => crate::tr!("abrir issues en {to}", "opening issues at {to}"),
        Act::IssueComment => {
            crate::tr!(
                "comentar en los issues de {to}",
                "commenting on issues at {to}"
            )
        }
        Act::Release => crate::tr!("publicar versiones en {to}", "publishing releases at {to}"),
        Act::Look => crate::tr!(
            "mirar cómo está {to} por ssh",
            "looking at how {to} is over ssh"
        ),
        Act::Work => crate::tr!(
            "traer código y reiniciar contenedores en {to} por ssh",
            "pulling code and restarting containers on {to} over ssh"
        ),
        Act::CopyTo => crate::tr!("copiar archivos a {to}", "copying files to {to}"),
        Act::MirrorTo => crate::tr!(
            "copiar a {to} y borrar allá lo que sobre",
            "copying to {to} and deleting what is extra there"
        ),
        Act::CopyFrom => crate::tr!("traer {to}", "fetching {to}"),
        Act::Post => crate::tr!("enviar datos a {to}", "sending data to {to}"),
        Act::PostDelete => crate::tr!("borrar datos en {to}", "deleting data at {to}"),
        Act::ImagePush => crate::tr!("publicar la imagen {to}", "publishing the image {to}"),
        Act::VolumeDelete => crate::tr!(
            "borrar el volumen de Docker {to}",
            "deleting the Docker volume {to}"
        ),
        Act::Tool => crate::tr!("usar {what} de {to}", "using {what} of {to}"),
    })
}

pub fn say_all(kinds: &[Kind]) -> String {
    let all: Vec<String> = kinds.iter().map(say).collect();
    all.join(words::pick(" y ", " and "))
}

/// The person's own yes ran `p`: what the chat says when it taught something. `always`: they
/// said «and ask no more for this».
pub fn after(d: &Dirs, p: &Pending, always: bool) -> Option<String> {
    let st = state(d);
    if always && let Err(e) = learned::always(&st, p) {
        eprintln!("clio: {e}");
        return Some(
            words::pick(
                "Corrió, pero te volveré a preguntar: cambió a dónde va desde que lo viste.",
                "It ran, but I will ask again: where it goes changed since you saw it.",
            )
            .to_owned(),
        );
    }
    let taught = learned::taught(&st, &p.id);
    (!taught.is_empty()).then(|| {
        crate::tr!(
            "Ya no te pregunto por: {}.",
            "I no longer ask before {}.",
            say_all(&taught)
        )
    })
}

/// The person takes kind `id` off the list: it asks again.
pub fn forget(d: &Dirs, id: &str) -> Res<String> {
    let st = state(d);
    let k = learned::list(&st)
        .into_iter()
        .find(|k| k.id() == id)
        .ok_or_else(|| {
            words::pick(
                "eso ya no está en la lista",
                "that is not on the list any more",
            )
            .to_owned()
        })?;
    let said = crate::tr!(
        "Vuelvo a preguntarte por: {}",
        "I ask again before {}",
        say(&k)
    );
    learned::forget(&st, &[k])?;
    Ok(said)
}
